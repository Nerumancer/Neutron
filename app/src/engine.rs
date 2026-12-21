//! Drives the NEUTRINO command line engine (label converter + neutrino renderer).

use crate::model::{LyricTable, Project, TrackKind};
use crate::musicxml;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

#[derive(Debug)]
pub enum Msg {
    Log(String),
    Stage(String, f32),
    F0(usize, Vec<f32>),
    TrackWav(usize, PathBuf),
    Preview(PathBuf),
    Done,
    Failed(String),
    /// One re-rendered phrase, ready to play at `start_secs` in the song.
    LivePreview {
        track: usize,
        path: PathBuf,
        start_secs: f64,
        dur: f64,
        f0: Vec<f32>,
        label: String,
    },
    LiveFailed(String),
}

type Cache = Arc<Mutex<HashMap<u64, (PathBuf, Vec<f32>, f64, f64, String)>>>;

/// What kind of voice a folder in models/ holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceKind {
    /// a neural voice rendered by the engine: a NEUTRINO voice library
    /// (`p.bin`) or a packed NNSVS model folder
    Neural,
    /// a UTAU/OpenUtau unit bank (`oto.ini` + wavs) — rendered by the singer
    Bank,
}

/// Where the engine should run, chosen in the settings window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Device {
    /// GPU while enough video memory is free, CPU otherwise
    #[default]
    Auto,
    /// always the GPU
    Gpu,
    /// always the CPU
    Cpu,
}

#[derive(Clone)]
pub struct Engine {
    pub root: PathBuf,
    /// folder that holds the engine programs: neutrino, musicXMLtoLabel
    pub bin_dir: PathBuf,
    /// extra folders that hold voicebanks, searched after models/
    pub voice_dirs: Vec<PathBuf>,
    cache: Cache,
    /// the syllables the engine dictionary understands
    lyrics: Arc<LyricTable>,
    pub device: Device,
    /// how much free video memory the GPU render needs in Auto mode
    pub min_free_mb: u64,
    /// worker threads for the engine, 0 = one per core
    pub threads: usize,
    /// how many beats after the edit a live preview renders
    pub live_after: f64,
    /// external UTAU resampler for unit banks: a program path, a folder, a
    /// resampler name, "builtin" or empty (auto-detect)
    pub resampler_choice: String,
}

pub struct Phrase {
    pub index: usize,
    pub start_ms: f64,
    pub voiced: bool,
}

impl Engine {
    pub fn new(root: PathBuf) -> Self {
        let bin_dir = root.join("bin");
        let lyrics = Arc::new(LyricTable::load(&root.join("settings/dic")));
        Engine {
            root,
            bin_dir,
            voice_dirs: Vec::new(),
            cache: Arc::new(Mutex::new(HashMap::new())),
            lyrics,
            device: Device::Auto,
            min_free_mb: GPU_MIN_FREE_MB,
            threads: 0,
            live_after: LIVE_AFTER,
            resampler_choice: String::new(),
        }
    }

    /// `-n` argument for the engine.
    pub fn thread_arg(&self) -> String {
        if self.threads == 0 {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .to_string()
        } else {
            self.threads.to_string()
        }
    }

    /// Drop cached preview renders.
    pub fn clear_cache(&self) {
        self.cache.lock().unwrap().clear();
    }

    /// Folder with the engine dictionary: the distribution keeps it in
    /// settings/dic next to bin/.
    pub fn dic_dir(&self) -> PathBuf {
        if let Some(parent) = self.bin_dir.parent() {
            let d = parent.join("settings/dic");
            if d.join("japanese.utf_8.table").exists() {
                return d;
            }
        }
        self.root.join("settings/dic")
    }

    /// Point the engine at an engine folder and extra voice folders. `None`
    /// uses the built-in bin/ next to the editor.
    pub fn set_locations(&mut self, bin_dir: Option<&std::path::Path>, voice_dirs: &[String]) {
        self.bin_dir = bin_dir
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| self.root.join("bin"));
        self.voice_dirs = voice_dirs.iter().map(PathBuf::from).collect();
        self.lyrics = Arc::new(LyricTable::load(&self.dic_dir()));
    }

    /// True when both engine programs are in the engine folder.
    pub fn engine_found(&self) -> bool {
        has_engine(&self.bin_dir)
    }

    /// External UTAU resampler for unit banks, when one is chosen or found.
    pub fn resampler(&self) -> Result<Option<crate::resampler::Resampler>, String> {
        crate::resampler::resolve(&self.root, &self.resampler_choice)
    }

    /// Sing a unit bank: with the chosen external resampler when there is one,
    /// otherwise with Neutron's own singer. Also returns the singer's name for
    /// the log (None = plain built-in). A missing or failing resampler must
    /// not cost the user the track, so the built-in singer takes over and the
    /// name says why.
    pub fn sing_unit_bank(
        &self,
        bank: &mut crate::sing::Bank,
        notes: &[crate::model::Note],
        spb: f64,
        transpose: i32,
        out: &Path,
    ) -> Result<(crate::sing::Sung, Option<String>), String> {
        let why = match self.resampler() {
            Ok(Some(r)) => {
                let cache = self.root.join("work").join("resampler");
                match crate::resampler::sing(&r, bank, notes, spb, transpose, &cache, out) {
                    Ok(s) => return Ok((s, Some(r.name))),
                    Err(e) => Some(format!("{}: {e}", r.name)),
                }
            }
            Err(e) => Some(e),
            Ok(None) => None,
        };
        let s = crate::sing::sing_notes(bank, notes, spb, transpose, out)?;
        Ok((
            s,
            why.map(|w| {
                let line = w.lines().next().unwrap_or("").trim();
                let short: String = line.chars().take(140).collect();
                format!("Neutron's own singer ({short})")
            }),
        ))
    }

    /// Re-render the beats around `focus_secs` and hand the audio back for playback.
    /// A whole-song render takes ~15 s, so a live edit renders a short window: no
    /// planning pass, one label conversion, one engine call, no padding silence.
    pub fn live_preview(&self, project: &Project, focus_secs: f64, tx: Sender<Msg>) {
        match self.live_preview_inner(project, focus_secs, &tx) {
            Ok(()) => {}
            Err(e) => {
                let _ = tx.send(Msg::LiveFailed(e));
            }
        }
    }

    fn live_preview_inner(
        &self,
        project: &Project,
        focus_secs: f64,
        tx: &Sender<Msg>,
    ) -> Result<(), String> {
        let ti = project
            .tracks
            .iter()
            .position(|t| matches!(t.kind, TrackKind::Vocal) && !t.notes.is_empty())
            .ok_or_else(|| "nothing to preview".to_string())?;
        let track = &project.tracks[ti];
        let voices = self.voices();
        let voice = if self.voice_usable(&track.voice) {
            track.voice.clone()
        } else {
            voices.first().cloned().unwrap_or_default()
        };
        if voice.is_empty() {
            return Err("no voice library".into());
        }

        let spb = project.secs_per_beat();
        let focus_beat = (focus_secs / spb).max(0.0);
        let (focus_w0, focus_picked) = live_region(&track.notes, focus_beat, self.live_after);
        // the playhead can sit in silence, or past the end of the score: a track
        // with notes must still preview, so fall back to the start of its first
        // note instead of refusing with "add a note first"
        let (w0, picked) = if focus_picked.is_empty() {
            let first = track
                .notes
                .iter()
                .map(|n| n.start)
                .fold(f64::INFINITY, f64::min)
                .max(0.0);
            live_region(&track.notes, first, self.live_after)
        } else {
            (focus_w0, focus_picked)
        };
        if picked.is_empty() {
            return Err("add a note first".into());
        }
        // one kana mora per note; repair romaji / katakana / blank lyrics
        let (notes, fixed) = crate::model::prepare_notes(&picked, Some(&self.lyrics));

        let work = self.root.join("work");
        std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
        let threads = self.thread_arg();

        let xml = musicxml::write_score(
            &notes,
            project.tempo,
            project.beats_per_bar,
            project.beat_unit,
            track.transpose,
        );

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        use std::hash::{Hash, Hasher};
        xml.hash(&mut hasher);
        voice.hash(&mut hasher);
        self.resampler_choice.hash(&mut hasher);
        // the score carries no curve, so a bend edit would otherwise reuse the
        // audio rendered before it
        for n in &notes {
            n.pitch.hash(&mut hasher);
            for b in &n.bends {
                b.at.to_bits().hash(&mut hasher);
                b.semitones.to_bits().hash(&mut hasher);
            }
        }
        let key = hasher.finish();
        let label = if fixed > 0 {
            format!(
                "beats {:.0}–{:.0} ({} lyric fix)",
                w0,
                w0 + self.live_after,
                fixed
            )
        } else {
            format!("beats {:.0}–{:.0}", w0, w0 + self.live_after)
        };

        if let Some((path, f0, s, d, lab)) = self.cache.lock().unwrap().get(&key).cloned() {
            if path.exists() {
                let _ = tx.send(Msg::LivePreview {
                    track: ti,
                    path,
                    start_secs: s,
                    dur: d,
                    f0,
                    label: lab,
                });
                return Ok(());
            }
        }

        let Some(vdir) = self.voice_dir(&voice) else {
            return Err(format!("voicebank {voice} was not found; add it in Settings"));
        };
        // A unit bank needs no engine and no labels: sing the window directly.
        if !is_neural_voice(&vdir) {
            let out = work.join(format!("live_{:x}.wav", key));
            let _ = std::fs::remove_file(&out);
            let mut bk = crate::sing::Bank::load(&vdir)?;
            let mut shifted = notes.clone();
            for n in shifted.iter_mut() {
                n.start = (n.start - w0).max(0.0);
            }
            self.sing_unit_bank(&mut bk, &shifted, spb, track.transpose, &out)?;
            let dur = std::fs::metadata(&out)
                .map(|m| m.len() as f64 / 2.0 / 48_000.0)
                .unwrap_or(0.0);
            let start_secs = w0 * spb;
            let f0: Vec<f32> = Vec::new();
            self.cache.lock().unwrap().insert(
                key,
                (out.clone(), f0.clone(), start_secs, dur, label.clone()),
            );
            let _ = tx.send(Msg::LivePreview {
                track: ti,
                path: out,
                start_secs,
                dur,
                f0,
                label,
            });
            return Ok(());
        }

        let model = vdir;
        let xml_path = work.join("live.musicxml");
        let full_lab = work.join("live.full.lab");
        let mono_lab = work.join("live.mono.lab");
        let timing = work.join("live.timing.lab");
        let pf0 = work.join("live.f0");
        let pmel = work.join("live.melspec");
        std::fs::write(&xml_path, &xml).map_err(|e| e.to_string())?;
        self.run(
            &self.bin("musicXMLtoLabel"),
            &[
                xml_path.to_string_lossy().to_string(),
                full_lab.to_string_lossy().to_string(),
                mono_lab.to_string_lossy().to_string(),
                "-x".into(),
                self.dic_dir().to_string_lossy().to_string(),
            ],
        )?;

        let out = work.join(format!("live_{:x}.wav", key));
        let _ = std::fs::remove_file(&out);
        let args: Vec<String> = vec![
            full_lab.to_string_lossy().to_string(),
            timing.to_string_lossy().to_string(),
            pf0.to_string_lossy().to_string(),
            pmel.to_string_lossy().to_string(),
            out.to_string_lossy().to_string(),
            model.to_string_lossy().to_string(),
            "-n".into(),
            threads,
            "-m".into(),
        ];
        self.run_neutrino(&args, Some(tx), "preview")?;
        if !out.exists() {
            return Err("preview render produced no audio".into());
        }

        // the score writer pads a lead-in bar and the engine keeps it; cut it so
        // the clip is exactly the window and playback starts right away
        let mut samples = crate::audio::read_wav_mono(&out, 48000).unwrap_or_default();
        let mut f0 = crate::audio::read_f0(&pf0).unwrap_or_default();
        let lead_frames = ((Self::lead_secs(&timing) - 0.05).max(0.0) * 48000.0) as usize;
        if lead_frames > 4800 && samples.len() > lead_frames + 4800 {
            samples.drain(..lead_frames);
            if f0.len() > lead_frames / 480 {
                f0.drain(..lead_frames / 480);
            }
            crate::audio::write_wav(&out, &samples, 48000)?;
        }
        // the neural engine renders its own flat pitch; bend it along the
        // curve so the line drawn in the roll is heard in the preview too
        crate::sing::bend_rendered(&mut samples, &notes, spb, 48000);
        crate::sing::bend_f0(&mut f0, &notes, spb);
        crate::audio::write_wav(&out, &samples, 48000)?;
        if !f0.is_empty() {
            crate::audio::gate_f0(&mut f0, &out);
        }
        let _ = std::fs::remove_file(&pf0);
        let _ = std::fs::remove_file(&pmel);

        let start_secs = w0 * spb;
        let dur = samples.len() as f64 / 48000.0;
        self.cache.lock().unwrap().insert(
            key,
            (out.clone(), f0.clone(), start_secs, dur, label.clone()),
        );
        let _ = tx.send(Msg::LivePreview {
            track: ti,
            path: out,
            start_secs,
            dur,
            f0,
            label,
        });
        Ok(())
    }

    pub fn bin(&self, name: &str) -> PathBuf {
        let p = self.bin_dir.join(name);
        #[cfg(windows)]
        {
            // NEUTRINO ships .exe files; the NNSVS engine uses .cmd launchers.
            for ext in ["exe", "cmd", "bat"] {
                if !p.exists() {
                    let alt = self.bin_dir.join(format!("{name}.{ext}"));
                    if alt.exists() {
                        return alt;
                    }
                }
            }
        }
        p
    }

    pub fn models_dir(&self) -> PathBuf {
        self.root.join("models")
    }

    /// Every folder that holds voicebanks: models/ first, then the extra ones
    /// the user added in Settings.
    fn all_voice_dirs(&self) -> Vec<PathBuf> {
        let mut v = vec![self.models_dir()];
        v.extend(self.voice_dirs.iter().cloned());
        v
    }

    /// Folder of a voicebank the user added, or None when it is not there.
    pub fn voice_dir(&self, name: &str) -> Option<PathBuf> {
        if name.is_empty() {
            return None;
        }
        for d in self.all_voice_dirs() {
            let v = d.join(name);
            if voice_kind(&v).is_some() {
                return Some(v);
            }
        }
        None
    }

    /// A name in models/ that can actually sing: a neural model or a unit bank.
    fn voice_usable(&self, name: &str) -> bool {
        self.voice_dir(name).is_some()
    }

    /// Every folder in models/ that can sing: neural voices (NEUTRINO
    /// libraries with `p.bin` and packed NNSVS models) and UTAU/OpenUtau
    /// unit banks (`oto.ini` + wavs) alike.  Dropping either into models/
    /// is all it takes to make it selectable.
    pub fn singers(&self) -> Vec<(String, VoiceKind)> {
        let mut v: Vec<(String, VoiceKind)> = Vec::new();
        for dir in self.all_voice_dirs() {
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in rd.flatten() {
                let p = e.path();
                if !p.is_dir() {
                    continue;
                }
                let Some(n) = e.file_name().to_str().map(|n| n.to_string()) else {
                    continue;
                };
                // hidden folders are install staging areas (the manager copies
                // and unpacks into .installing-… / .unpacking-… before renaming)
                if n.starts_with('.') {
                    continue;
                }
                // a name found in models/ wins over the same name in an extra folder
                if v.iter().any(|(seen, _)| seen == &n) {
                    continue;
                }
                if let Some(kind) = voice_kind(&p) {
                    v.push((n, kind));
                }
            }
        }
        // neural libraries first, so adding a bank never changes the default
        // voice an existing project falls back to
        v.sort_by(|a, b| {
            let rank = |k: VoiceKind| matches!(k, VoiceKind::Bank) as u8;
            rank(a.1).cmp(&rank(b.1)).then_with(|| a.0.cmp(&b.0))
        });
        v
    }

    /// Names of everything in models/ that can sing, in menu order.
    pub fn voice_names(&self) -> Vec<String> {
        self.singers().into_iter().map(|(n, _)| n).collect()
    }

    pub fn voices(&self) -> Vec<String> {
        self.voice_names()
    }

    /// Free video memory in MB, or None when there is no NVIDIA driver to ask.
    fn gpu_free_mb() -> Option<u64> {
        let out = Command::new("nvidia-smi")
            .args(["--query-gpu=memory.free", "--format=csv,noheader,nounits"])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.trim().parse::<u64>().ok())
            .max()
    }

    /// Run the engine on the GPU when it fits in free video memory, otherwise on
    /// the CPU. Nothing is kept resident: the engine is a fresh process per call
    /// and gives the VRAM back when it exits.
    fn run_neutrino(
        &self,
        args: &[String],
        tx: Option<&Sender<Msg>>,
        what: &str,
    ) -> Result<String, String> {
        let wants_gpu = args.iter().any(|a| a == "-m");
        let free = if wants_gpu && self.device == Device::Auto {
            Self::gpu_free_mb()
        } else {
            None
        };
        let use_gpu = match self.device {
            Device::Cpu => false,
            Device::Gpu => true,
            Device::Auto => match free {
                Some(mb) => mb >= self.min_free_mb,
                // no nvidia-smi: let the engine try, it picks its own device
                None => true,
            },
        };
        if wants_gpu && !use_gpu {
            if let Some(tx) = tx {
                let _ = tx.send(Msg::Log(format!(
                    "{what}: only {} MB VRAM free (engine needs ~{} MB), rendering on the CPU",
                    free.unwrap_or(0),
                    self.min_free_mb
                )));
            }
        }
        if use_gpu {
            match self.run(&self.bin("neutrino"), args) {
                Ok(log) => return Ok(log),
                Err(e) => {
                    if let Some(tx) = tx {
                        let _ = tx.send(Msg::Log(format!(
                            "{what}: GPU render failed ({}), retrying on the CPU",
                            first_line(&e)
                        )));
                    }
                }
            }
        }
        let cpu: Vec<String> = args
            .iter()
            .filter(|a| a.as_str() != "-m")
            .cloned()
            .collect();
        self.run(&self.bin("neutrino"), &cpu)
    }

    fn run(&self, prog: &Path, args: &[String]) -> Result<String, String> {
        let mut cmd = command_for(prog, args);
        cmd.current_dir(&self.root);
        // the engine loads its shared libraries from its own folder
        #[cfg(unix)]
        {
            let mut libs = vec![self.bin_dir.clone()];
            if let Some(old) = std::env::var_os("LD_LIBRARY_PATH") {
                libs.push(PathBuf::from(old));
            }
            let joined = std::env::join_paths(libs).unwrap_or_default();
            cmd.env("LD_LIBRARY_PATH", joined);
        }
        #[cfg(windows)]
        {
            let old = std::env::var_os("PATH").unwrap_or_default();
            let joined = std::env::join_paths(
                std::iter::once(self.bin_dir.clone()).chain(std::env::split_paths(&old)),
            )
            .unwrap_or_default();
            cmd.env("PATH", joined);
        }
        let out = cmd
            .output()
            .map_err(|e| format!("failed to start {}: {e}", prog.display()))?;
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        if !out.status.success() {
            return Err(format!(
                "{} failed ({}).\n{}{}",
                prog.display(),
                out.status,
                tail(&stdout, 800),
                tail(&stderr, 800)
            ));
        }
        Ok(format!("{stdout}{stderr}"))
    }

    /// End time in seconds of a label file (times are in 100 ns units).
    fn label_end_secs(path: &Path) -> f64 {
        let Ok(txt) = std::fs::read_to_string(path) else {
            return 0.0;
        };
        for line in txt.lines().rev() {
            let f: Vec<&str> = line.split_whitespace().collect();
            if let Some(end) = f.get(1).and_then(|s| s.parse::<f64>().ok()) {
                return end / 1e7;
            }
        }
        0.0
    }

    /// Time of the first sung phoneme in a NEUTRINO timing label, which counts in
    /// 100 ns units and opens with the lead-in `pau`.
    fn lead_secs(timing: &Path) -> f64 {
        let Ok(txt) = std::fs::read_to_string(timing) else {
            return 0.0;
        };
        for line in txt.lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 3 || f[2] == "pau" {
                continue;
            }
            if let Ok(t) = f[0].parse::<f64>() {
                return t / 1e7;
            }
        }
        0.0
    }

    /// Parse the phrase table written by `neutrino -i`.
    fn read_phrases(path: &Path) -> Vec<Phrase> {
        let mut v = Vec::new();
        if let Ok(txt) = std::fs::read_to_string(path) {
            for line in txt.lines() {
                let mut it = line.split_whitespace();
                let idx = it.next().and_then(|s| s.parse::<usize>().ok());
                let start = it.next().and_then(|s| s.parse::<f64>().ok());
                let voiced = it.next().map(|s| s == "1").unwrap_or(false);
                if let (Some(index), Some(start_ms)) = (idx, start) {
                    v.push(Phrase {
                        index,
                        start_ms,
                        voiced,
                    });
                }
            }
        }
        v
    }

    /// Render every vocal track, mix them with the backing audio tracks and
    /// write output/<name>_mix.wav. Runs on a worker thread.
    pub fn render(&self, project: Project, tx: Sender<Msg>) {
        match self.render_inner(&project, &tx) {
            Ok(preview) => {
                let _ = tx.send(Msg::Preview(preview));
                let _ = tx.send(Msg::Done);
            }
            Err(e) => {
                let _ = tx.send(Msg::Failed(e));
            }
        }
    }

    /// Apply the drawn curves to audio a neural engine produced, and to the f0
    /// it reported, so what is heard matches the line in the roll.
    fn bend_track(path: &Path, notes: &[crate::model::Note], spb: f64, f0: Option<&mut Vec<f32>>) {
        if let Some(mut buf) = crate::audio::read_wav_mono(path, 48000) {
            crate::sing::bend_rendered(&mut buf, notes, spb, 48000);
            let _ = crate::audio::write_wav(path, &buf, 48000);
        }
        if let Some(f) = f0 {
            crate::sing::bend_f0(f, notes, spb);
        }
    }

    fn render_inner(&self, project: &Project, tx: &Sender<Msg>) -> Result<PathBuf, String> {
        let work = self.root.join("work");
        std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(self.root.join("output")).map_err(|e| e.to_string())?;

        let voices = self.voices();
        let threads = self.thread_arg();

        let vocal_count = project
            .tracks
            .iter()
            .filter(|t| matches!(t.kind, TrackKind::Vocal) && !t.notes.is_empty())
            .count()
            .max(1);
        let mut done_tracks = 0usize;

        let mut render_paths: Vec<(usize, PathBuf, f32, bool)> = Vec::new();

        for (ti, track) in project.tracks.iter().enumerate() {
            let (notes, fixed) = match &track.kind {
                TrackKind::Vocal => crate::model::prepare_notes(&track.notes, Some(&self.lyrics)),
                TrackKind::Audio(_) => continue,
            };
            if notes.is_empty() {
                continue;
            }
            let voice = if self.voice_usable(&track.voice) {
                track.voice.clone()
            } else {
                voices.first().cloned().unwrap_or_default()
            };
            if voice.is_empty() {
                return Err("no voice library found in models/".into());
            }
            let model = self
                .voice_dir(&voice)
                .ok_or_else(|| format!("voicebank {voice} was not found; add it in Settings"))?;
            let neural = is_neural_voice(&model);
            // Only the neural engine needs lyrics/timing fixed up; a unit bank
            // takes the notes as written, so do not blame it for the engine.
            if neural && fixed > 0 {
                let _ = tx.send(Msg::Log(format!(
                    "{}: adjusted {} note(s) for the engine (lyrics/timing)",
                    track.name, fixed
                )));
            }

            let base = done_tracks as f32 / vocal_count as f32;
            let span = 1.0 / vocal_count as f32;
            let stage = |f: f32, what: &str| {
                let _ = tx.send(Msg::Stage(what.to_string(), base + span * f));
            };

            // No neural model behind this name: it is a unit bank, so sing it
            // with the concatenative singer and feed the result into the mix.
            if !neural {
                stage(0.05, &format!("{}: singing with {}", track.name, voice));
                let joined = work.join(format!("track{ti}.joined.wav"));
                match crate::sing::Bank::load(&model) {
                    Ok(mut bk) => match self.sing_unit_bank(
                        &mut bk,
                        &notes,
                        project.secs_per_beat(),
                        track.transpose,
                        &joined,
                    ) {
                        Ok((sung, engine)) => {
                            let _ = tx.send(Msg::Log(format!(
                                "{}: {} note(s) sung by {}{}{}",
                                track.name,
                                sung.notes,
                                voice,
                                match &engine {
                                    Some(e) => format!(" with {e}"),
                                    None => String::new(),
                                },
                                if sung.missing.is_empty() {
                                    String::new()
                                } else {
                                    format!(" — no unit for: {}", sung.missing.join(" "))
                                }
                            )));
                            let _ = tx.send(Msg::TrackWav(ti, joined.clone()));
                            render_paths.push((ti, joined, track.gain_db, track.muted));
                        }
                        Err(e) => {
                            let _ = tx.send(Msg::Log(format!(
                                "{}: singing failed, skipping track — {}",
                                track.name,
                                first_line(&e)
                            )));
                        }
                    },
                    Err(e) => {
                        let _ = tx.send(Msg::Log(format!(
                            "{}: {} is not a usable unit bank — {}",
                            track.name,
                            voice,
                            first_line(&e)
                        )));
                    }
                }
                done_tracks += 1;
                continue;
            }

            stage(0.02, &format!("{}: writing score", track.name));
            let xml = musicxml::write_score(
                &notes,
                project.tempo,
                project.beats_per_bar,
                project.beat_unit,
                track.transpose,
            );
            let stem = format!("track{ti}");
            let xml_path = work.join(format!("{stem}.musicxml"));
            std::fs::write(&xml_path, xml).map_err(|e| e.to_string())?;

            stage(0.06, &format!("{}: converting score to labels", track.name));
            let full_lab = work.join(format!("{stem}.full.lab"));
            let mono_lab = work.join(format!("{stem}.mono.lab"));
            let _ = std::fs::remove_file(&full_lab);
            if let Err(e) = self.run(
                &self.bin("musicXMLtoLabel"),
                &[
                    xml_path.to_string_lossy().to_string(),
                    full_lab.to_string_lossy().to_string(),
                    mono_lab.to_string_lossy().to_string(),
                    "-x".into(),
                    self.dic_dir().to_string_lossy().to_string(),
                ],
            ) {
                let _ = tx.send(Msg::Log(format!(
                    "{}: score conversion failed, skipping track — {}",
                    track.name,
                    first_line(&e)
                )));
                continue;
            }
            if !full_lab.exists() {
                let _ = tx.send(Msg::Log(format!(
                    "{}: score conversion produced no label file, skipping track",
                    track.name
                )));
                continue;
            }
            // a corrupt note time would make the engine allocate hours of audio
            // and abort; refuse that track instead of crashing the whole render
            let label_secs = Self::label_end_secs(&full_lab);
            if label_secs > 1800.0 {
                let _ = tx.send(Msg::Log(format!(
                    "{}: score is {:.0} min long (corrupt note timing?), skipping track",
                    track.name,
                    label_secs / 60.0
                )));
                continue;
            }

            let timing = work.join(format!("{stem}.timing.lab"));
            let f0p = work.join(format!("{stem}.f0"));
            let melp = work.join(format!("{stem}.melspec"));
            let wavp = work.join(format!("{stem}.wav"));
            let phrases_txt = work.join(format!("{stem}.phrases.txt"));
            let _ = std::fs::remove_file(&phrases_txt);

            stage(0.10, &format!("{}: analysing phrases", track.name));
            let mut _plan_args: Vec<String> = vec![
                full_lab.to_string_lossy().to_string(),
                timing.to_string_lossy().to_string(),
                f0p.to_string_lossy().to_string(),
                melp.to_string_lossy().to_string(),
                wavp.to_string_lossy().to_string(),
                model.to_string_lossy().to_string(),
                "-n".into(),
                threads.clone(),
                "-m".into(),
                "-i".into(),
                phrases_txt.to_string_lossy().to_string(),
                "--skip-f0".into(),
                "--skip-melspec".into(),
                "--skip-wav".into(),
            ];
            // transpose is already baked into the written score: passing -f too
            // would shift the pitch twice
            let phrases = match self.run_neutrino(&_plan_args, Some(tx), &track.name) {
                Ok(plan_log) => {
                    for l in plan_log.lines().filter(|l| !l.trim().is_empty()).take(3) {
                        let _ = tx.send(Msg::Log(l.to_string()));
                    }
                    Self::read_phrases(&phrases_txt)
                }
                Err(e) => {
                    // the engine may bail out on a single odd phrase; a one-pass
                    // render still gives the track audio
                    let _ = tx.send(Msg::Log(format!(
                        "{}: phrase analysis failed, rendering in one pass — {}",
                        track.name,
                        first_line(&e)
                    )));
                    Vec::new()
                }
            };
            let _ = std::fs::remove_file(&wavp);
            // the planning pass may leave a placeholder f0 behind; always rebuild it
            let _ = std::fs::remove_file(&f0p);

            let joined = work.join(format!("{stem}.joined.wav"));
            let mut samples: Vec<f32> = Vec::new();
            let mut f0_out: Vec<f32> = Vec::new();
            let mut f0: Option<Vec<f32>> = None;

            if phrases.is_empty() {
                // no phrase table: one-shot render
                stage(0.15, &format!("{}: rendering", track.name));
                let args: Vec<String> = vec![
                    full_lab.to_string_lossy().to_string(),
                    timing.to_string_lossy().to_string(),
                    f0p.to_string_lossy().to_string(),
                    melp.to_string_lossy().to_string(),
                    wavp.to_string_lossy().to_string(),
                    model.to_string_lossy().to_string(),
                    "-n".into(),
                    threads.clone(),
                    "-m".into(),
                ];
                match self.run_neutrino(&args, Some(tx), &track.name) {
                    Ok(log) => {
                        for l in log.lines().filter(|l| l.contains("wav length")).take(2) {
                            let _ = tx.send(Msg::Log(l.to_string()));
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Msg::Log(format!(
                            "{}: render failed, skipping track — {}",
                            track.name,
                            first_line(&e)
                        )));
                        continue;
                    }
                }
                std::fs::copy(&wavp, &joined).map_err(|e| e.to_string())?;
                f0 = crate::audio::read_f0(&f0p);
            } else {
                let total = phrases.len();
                let _ = tx.send(Msg::Log(format!(
                    "{}: {} phrases",
                    track.name, total
                )));
                for (k, ph) in phrases.iter().enumerate() {
                    let out = work.join(format!("{stem}.p{}.wav", ph.index));
                    let _ = std::fs::remove_file(&out);
                    let args: Vec<String> = vec![
                        full_lab.to_string_lossy().to_string(),
                        timing.to_string_lossy().to_string(),
                        work.join(format!("{stem}.p{}.f0", ph.index))
                            .to_string_lossy()
                            .to_string(),
                        work.join(format!("{stem}.p{}.melspec", ph.index))
                            .to_string_lossy()
                            .to_string(),
                        out.to_string_lossy().to_string(),
                        model.to_string_lossy().to_string(),
                        "-n".into(),
                        threads.clone(),
                        "-m".into(),
                        "-p".into(),
                        ph.index.to_string(),
                    ];
                    if let Err(e) = self.run_neutrino(&args, Some(tx), &track.name) {
                        // keep the rest of the song renderable even when the
                        // engine dies on one phrase
                        let _ = tx.send(Msg::Log(format!(
                            "{}: phrase {} failed, inserting silence — {}",
                            track.name,
                            ph.index,
                            first_line(&e)
                        )));
                        let next_ms = phrases
                            .get(k + 1)
                            .map(|p| p.start_ms)
                            .unwrap_or(ph.start_ms + 1000.0);
                        let pad = (((next_ms - ph.start_ms) / 1000.0).clamp(0.0, 30.0)
                            * 48000.0) as usize;
                        samples.extend(std::iter::repeat(0.0).take(pad));
                        f0_out.extend(std::iter::repeat(0.0).take(pad / 480 + 1));
                        let frac = 0.12 + 0.86 * ((k + 1) as f32 / total as f32);
                        stage(
                            frac,
                            &format!("{}: phrase {}/{}", track.name, k + 1, total),
                        );
                        continue;
                    }
                    let pf = work.join(format!("{stem}.p{}.f0", ph.index));
                    let seg = crate::audio::read_wav_mono(&out, 48000);
                    let curve = crate::audio::read_f0(&pf);
                    let _ = std::fs::remove_file(&out);
                    let _ = std::fs::remove_file(&pf);
                    if let Some(seg) = seg {
                        let frames = seg.len() / 480; // 10 ms frames
                        if ph.voiced {
                            samples.extend_from_slice(&seg);
                            match curve {
                                Some(mut c) => {
                                    // drop onset/tail glitches at phrase boundaries
                                    for f in c.iter_mut().take(3) {
                                        *f = 0.0;
                                    }
                                    let len = c.len();
                                    for f in c.iter_mut().skip(len.saturating_sub(3)) {
                                        *f = 0.0;
                                    }
                                    f0_out.extend_from_slice(&c);
                                    while f0_out.len() < samples.len() / 480 {
                                        f0_out.push(0.0);
                                    }
                                }
                                None => f0_out.extend(std::iter::repeat(0.0).take(frames)),
                            }
                        } else {
                            // the engine invents a hum during rests; keep real silence
                            samples.extend(std::iter::repeat(0.0).take(seg.len()));
                            f0_out.extend(std::iter::repeat(0.0).take(frames));
                        }
                    }
                    let frac = 0.12 + 0.86 * ((k + 1) as f32 / total as f32);
                    stage(
                        frac,
                        &format!("{}: phrase {}/{}", track.name, k + 1, total),
                    );
                }
                stage(0.98, &format!("{}: joining phrases", track.name));
                crate::audio::write_wav(&joined, &samples, 48000)?;
                f0 = Some(f0_out);
            }

            // the render keeps the score's lead-in bar; drop it so the mix, the
            // f0 curve and the playhead all start at the first beat of the song
            let lead_frames = ((Self::lead_secs(&timing) - 0.05).max(0.0) * 48000.0) as usize;
            if lead_frames > 0 {
                if let Some(mut s) = crate::audio::read_wav_mono(&joined, 48000) {
                    if s.len() > lead_frames + 24000 {
                        s.drain(..lead_frames);
                        // the engine still ramps in for a few tens of ms after
                        // the score's lead: take that too, so the first sung
                        // syllable starts exactly on its beat
                        let rest = crate::audio::leading_silence(&s, 48000);
                        s.drain(..rest);
                        crate::audio::write_wav(&joined, &s, 48000)?;
                        if let Some(f) = f0.as_mut() {
                            let cut = (lead_frames + rest) / 480;
                            if f.len() > cut {
                                f.drain(..cut);
                            }
                        }
                    }
                }
            }

            // a neural voice renders its own pitch contour: bend the audio and
            // the f0 it reported along the drawn curves, now that the clip
            // starts on the song's first beat
            Self::bend_track(&joined, &notes, project.secs_per_beat(), f0.as_mut());

            if let Some(mut f0) = f0 {
                if !f0.is_empty() {
                    crate::audio::gate_f0(&mut f0, &joined);
                    let bytes: Vec<u8> = f0.iter().flat_map(|f| f.to_le_bytes()).collect();
                    let _ = std::fs::write(&f0p, bytes);
                    let _ = tx.send(Msg::F0(ti, f0));
                }
            }
            let _ = tx.send(Msg::TrackWav(ti, joined.clone()));
            render_paths.push((ti, joined, track.gain_db, track.muted));
            done_tracks += 1;
        }

        // backing audio tracks
        let mut audio_tracks: Vec<(PathBuf, f32, bool)> = Vec::new();
        for t in &project.tracks {
            if let TrackKind::Audio(path) = &t.kind {
                audio_tracks.push((PathBuf::from(path), t.gain_db, t.muted));
            }
        }

        let _ = tx.send(Msg::Stage("mixing".into(), 1.0));
        let mix_name = format!(
            "{}_mix.wav",
            project
                .name
                .chars()
                .map(|c| if c.is_alphanumeric() { c } else { '_' })
                .collect::<String>()
                .trim_matches('_')
        );
        let out_mix = self.root.join("output").join(if mix_name.trim_matches('_').is_empty() {
            "mix.wav".to_string()
        } else {
            mix_name
        });

        let mut mix: Vec<f32> = Vec::new();
        for (_, path, gain, muted) in &render_paths {
            if *muted {
                continue;
            }
            let s = crate::audio::read_wav_mono(path, 48000).unwrap_or_default();
            add_into(&mut mix, &s, db_to_gain(*gain));
        }
        for (path, gain, muted) in &audio_tracks {
            if *muted {
                continue;
            }
            let s = if path.extension().and_then(|e| e.to_str()) == Some("wav") {
                crate::audio::read_wav_mono(path, 48000).unwrap_or_default()
            } else {
                let tmp = work.join("backing.wav");
                crate::audio::decode_via_ffmpeg(path, &tmp).unwrap_or_default();
                crate::audio::read_wav_mono(&tmp, 48000).unwrap_or_default()
            };
            add_into(&mut mix, &s, db_to_gain(*gain));
        }

        if mix.is_empty() {
            return Err("nothing rendered".into());
        }
        crate::audio::write_wav(&out_mix, &mix, 48000)?;
        let preview = work.join("preview.wav");
        let _ = std::fs::copy(&out_mix, &preview);
        let _ = tx.send(Msg::Log(format!("wrote {}", out_mix.display())));
        Ok(preview)
    }
}

/// Beats of the score that a live preview renders: one beat of lead-in and the
/// notes the edit is heard against. Narrow enough to come back in about a second.
/// The engine builds its CUDA session up front and aborts instead of falling back
/// when the allocation fails; at ~1.6 GB it does not fit in a nearly full card.
const GPU_MIN_FREE_MB: u64 = 2600;

const LIVE_BEFORE: f64 = 1.0;
const LIVE_AFTER: f64 = 4.0;

/// Window of the score to re-render around `focus_beat`, plus its notes rebased
/// so the window starts at beat 0.
fn live_region(
    notes: &[crate::model::Note],
    focus_beat: f64,
    after: f64,
) -> (f64, Vec<crate::model::Note>) {
    let after = after.clamp(LIVE_AFTER, 32.0);
    let mut w0 = (focus_beat - LIVE_BEFORE).floor().max(0.0);
    let mut w1 = (focus_beat + after).ceil();
    // never stop a beat before a note that follows closely: the curve would
    // just end in the middle of the phrase and the next note would look
    // unrendered
    for _ in 0..8 {
        let next = notes
            .iter()
            .filter(|n| n.start >= w1 - 0.01 && n.start <= w1 + 2.0)
            .map(|n| n.end())
            .fold(None::<f64>, |acc, e| Some(acc.map_or(e, |a| a.max(e))));
        match next {
            Some(e) if e + 0.5 > w1 => w1 = e + 0.5,
            _ => break,
        }
    }
    // a long note under the edit is heard to its end (but a corrupt duration must
    // not turn the window, and the engine's buffers, into hours of audio)
    for n in notes {
        if n.start <= focus_beat && n.end() > focus_beat {
            w1 = w1.max(n.end().min(n.start + 64.0));
        }
    }
    w1 = w1.min(w0 + LIVE_BEFORE + after + 16.0);
    loop {
        let picked: Vec<crate::model::Note> = notes
            .iter()
            .filter_map(|n| {
                let s = n.start.max(w0);
                let e = n.end().min(w1);
                if e - s < 0.02 {
                    return None;
                }
                Some(crate::model::Note { bends: Vec::new(), vibrato: None,
                    start: s - w0,
                    dur: e - s,
                    pitch: n.pitch,
                    lyric: n.lyric.clone(),
                })
            })
            .collect();
        if !picked.is_empty() || w0 <= 0.0 {
            return (w0, picked);
        }
        // the edit sits past the last note: step back until something is in range
        w0 = (w0 - 1.0).max(0.0);
        w1 = w1.max(w0 + after);
    }
}

/// Rebuild the mix from the stems of the last render with the current track
/// gains, so moving a volume slider is heard without singing every track again.
pub fn remix_stems(stems: &[(PathBuf, f32, bool)], out: &Path) -> Result<(), String> {
    let mut mix: Vec<f32> = Vec::new();
    for (path, gain, muted) in stems {
        if *muted {
            continue;
        }
        let s = crate::audio::read_wav_mono(path, 48000).unwrap_or_default();
        add_into(&mut mix, &s, db_to_gain(*gain));
    }
    if mix.is_empty() {
        return Err("nothing to mix: every track is muted or empty".into());
    }
    crate::audio::write_wav(out, &mix, 48000)
}

fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

fn add_into(dst: &mut Vec<f32>, src: &[f32], gain: f32) {
    if dst.len() < src.len() {
        dst.resize(src.len(), 0.0);
    }
    for (i, s) in src.iter().enumerate() {
        dst[i] += s * gain;
    }
}

fn first_line(s: &str) -> String {
    s.lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
        .chars()
        .take(220)
        .collect()
}

fn tail(s: &str, n: usize) -> String {
    if s.len() <= n {
        s.to_string()
    } else {
        s[s.len() - n..].to_string()
    }
}

/// Concatenate RIFF PCM wavs that share the same format.
fn join_wavs(paths: &[PathBuf], out: &Path) -> Result<(), String> {
    let mut all: Vec<f32> = Vec::new();
    for p in paths {
        let s = crate::audio::read_wav_mono(p, 48000)
            .ok_or_else(|| format!("cannot read {}", p.display()))?;
        all.extend_from_slice(&s);
    }
    crate::audio::write_wav(out, &all, 48000)
}

/// Command for running an engine program.  On Windows the NNSVS engine's
/// launchers are .cmd scripts, which have to go through cmd.exe.
fn command_for(prog: &Path, args: &[String]) -> Command {
    #[cfg(windows)]
    {
        let batch = prog
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
            .unwrap_or(false);
        if batch {
            let mut c = Command::new("cmd");
            c.arg("/C").arg(prog).args(args);
            return c;
        }
    }
    let mut c = Command::new(prog);
    c.args(args);
    c
}

/// True when the folder holds both engine programs.  The NNSVS engine ships
/// shell launchers on Unix and .cmd launchers on Windows; NEUTRINO ships
/// native programs (with .exe on Windows).
pub fn has_engine(bin_dir: &Path) -> bool {
    let has = |names: &[&str]| names.iter().any(|n| bin_dir.join(n).exists());
    has(&["neutrino", "neutrino.exe", "neutrino.cmd"])
        && has(&[
            "musicXMLtoLabel",
            "musicXMLtoLabel.exe",
            "musicXMLtoLabel.cmd",
        ])
}

/// True when `dir` holds a packed NNSVS model: the folder an NNSVS recipe
/// writes at stage 99 (config.yaml, qst.hed and the model checkpoints).
pub fn is_nnsvs_model(dir: &Path) -> bool {
    dir.join("config.yaml").is_file()
        && dir.join("qst.hed").is_file()
        && dir.join("acoustic_model.pth").is_file()
}

/// True when `dir` is a voice the neural engine can render: a NEUTRINO voice
/// library (`p.bin`) or a packed NNSVS model folder.
pub fn is_neural_voice(dir: &Path) -> bool {
    dir.join("p.bin").exists() || is_nnsvs_model(dir)
}

/// What kind of voicebank `dir` holds, or None when it is not one.
pub fn voice_kind(dir: &Path) -> Option<VoiceKind> {
    if is_neural_voice(dir) {
        Some(VoiceKind::Neural)
    } else if crate::sing::find_oto(dir).is_some() {
        Some(VoiceKind::Bank)
    } else {
        None
    }
}

/// True when `dir` takes new files. Trying it is the one check that holds
/// for normal users, root, ACLs and read-only mounts alike.
pub fn dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".neutron-write-test-{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Per-user data folder, used when the program lives where a normal user
/// cannot write (an RPM install in /usr/bin, Program Files, /Applications).
fn user_data_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        return std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(|v| PathBuf::from(v).join("neutron"));
    }
    #[cfg(target_os = "macos")]
    {
        return std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|v| PathBuf::from(v).join("Library/Application Support/neutron"));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let base = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(|v| PathBuf::from(v).join(".local/share"))
            });
        return base.map(|b| b.join("neutron"));
    }
}

/// Find the folder that holds (or will hold) bin/, models/, work/ and output/.
pub fn app_root() -> PathBuf {
    // walk up from the executable until a bin/ with the engine is found
    if let Ok(exe) = std::env::current_exe() {
        let exe = exe.canonicalize().unwrap_or(exe);
        let mut p = exe.as_path();
        for _ in 0..6 {
            if let Some(dir) = p.parent() {
                if has_engine(&dir.join("bin")) && dir_writable(dir) {
                    return dir.to_path_buf();
                }
                p = dir;
            } else {
                break;
            }
        }
        // No engine next to the app: the binary's folder is home. A debug or
        // release build inside app/target still belongs to its project folder.
        if let Some(dir) = exe.parent() {
            let mut home = dir.to_path_buf();
            if let Some(target) = dir.parent() {
                if target.file_name().and_then(|n| n.to_str()) == Some("target") {
                    if let Some(proj) = target.parent() {
                        home = proj.to_path_buf();
                    }
                }
            }
            // A program installed for the whole system cannot keep settings,
            // models, work and output next to itself: use the user's folder.
            if !dir_writable(&home) {
                if let Some(data) = user_data_dir() {
                    let _ = std::fs::create_dir_all(&data);
                    return data;
                }
            }
            return home;
        }
    }
    // fall back to the current directory and its parents
    if let Ok(cwd) = std::env::current_dir() {
        let mut d: &Path = &cwd;
        for _ in 0..6 {
            if has_engine(&d.join("bin")) {
                return d.to_path_buf();
            }
            match d.parent() {
                Some(par) => d = par,
                None => break,
            }
        }
        return cwd;
    }
    PathBuf::from(".")
}

pub fn write_log(path: &Path, txt: &str) {
    if let Ok(mut f) = std::fs::File::create(path) {
        let _ = f.write_all(txt.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Note;

    /// an install under /usr/bin cannot take new files, which is how the app
    /// notices it must use the user's data folder instead. The probe must not
    /// leave anything behind.
    #[test]
    fn a_writable_folder_is_recognised() {
        let dir = std::env::temp_dir().join(format!("neutron_writable_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(dir_writable(&dir));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        assert!(!dir_writable(&dir.join("missing")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn note(start: f64, dur: f64) -> Note {
        Note {
            start,
            dur,
            pitch: 60,
            lyric: "ら".into(),
            bends: Vec::new(), vibrato: None,
        }
    }

    /// a note that follows the edit shortly after the normal window must still
    /// be rendered, otherwise it shows up in the roll with no pitch curve and
    /// no sound
    #[test]
    fn the_preview_window_reaches_the_next_note() {
        let notes = vec![note(4.0, 1.0), note(10.5, 2.0)];
        let (w0, picked) = live_region(&notes, 4.5, 4.0);
        assert!(w0 <= 3.5, "window starts before the edit, got {w0}");
        assert_eq!(
            picked.len(),
            2,
            "the far note must be inside the preview window"
        );
        assert!((picked[1].start + w0 - 10.5).abs() < 1e-6);
        assert!(picked[1].start + picked[1].dur + w0 >= 12.4);
    }

    /// the live gain path sums the rendered stems at the gains it is given
    #[test]
    fn stems_are_mixed_at_the_gains_that_are_passed_in() {
        let dir = std::env::temp_dir().join("neutron_remix_test");
        let _ = std::fs::create_dir_all(&dir);
        let a = dir.join("a.wav");
        let b = dir.join("b.wav");
        let out = dir.join("mix.wav");
        crate::audio::write_synth_note(&a, 60, 1.0).unwrap();
        crate::audio::write_synth_note(&b, 67, 1.0).unwrap();

        // both at 0 dB, then the second one muted
        let stems = vec![(a.clone(), 0.0, false), (b.clone(), 0.0, false)];
        remix_stems(&stems, &out).unwrap();
        let both = crate::audio::read_wav_mono(&out, 48000).unwrap();
        let stems = vec![(a.clone(), 0.0, false), (b.clone(), 0.0, true)];
        remix_stems(&stems, &out).unwrap();
        let alone = crate::audio::read_wav_mono(&out, 48000).unwrap();
        assert!(!both.is_empty() && both.len() == alone.len());
        let peak = |v: &[f32]| v.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(
            peak(&both) > peak(&alone),
            "muting a track must change the mix, got {} vs {}",
            peak(&both),
            peak(&alone)
        );

        // quieter gain gives a quieter stem
        let stems = vec![(a, -12.0, false), (b, 0.0, true)];
        remix_stems(&stems, &out).unwrap();
        let quiet = crate::audio::read_wav_mono(&out, 48000).unwrap();
        assert!(peak(&quiet) < peak(&alone));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nnsvs_models_count_as_neural_voices() {
        let dir = std::env::temp_dir().join(format!("neutron_nnsvs_voice_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // a unit bank or an empty folder is not a neural voice
        assert!(!is_neural_voice(&dir));
        // NEUTRINO library
        std::fs::write(dir.join("p.bin"), b"x").unwrap();
        assert!(is_neural_voice(&dir));
        std::fs::remove_file(dir.join("p.bin")).unwrap();
        // packed NNSVS model needs its config, question set and acoustic model
        std::fs::write(dir.join("config.yaml"), b"sample_rate: 48000").unwrap();
        assert!(!is_neural_voice(&dir));
        std::fs::write(dir.join("qst.hed"), b"").unwrap();
        assert!(!is_neural_voice(&dir));
        std::fs::write(dir.join("acoustic_model.pth"), b"").unwrap();
        assert!(is_neural_voice(&dir));
        assert!(is_nnsvs_model(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lone_note_still_gets_a_short_window() {
        let notes = vec![note(100.0, 1.0)];
        let (w0, picked) = live_region(&notes, 100.2, 6.0);
        assert_eq!(picked.len(), 1);
        assert!(w0 <= 100.0);
    }
}
