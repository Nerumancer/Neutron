//! Build a training dataset for a voice model, and hand it to an external
//! trainer.
//!
//! NEUTRON does not train models itself: NEUTRINO's training recipe is not
//! published, and the voice-library licences forbid deriving a model from an
//! existing one. What can be done well locally is the part every trainer needs
//! first — turn a pile of recordings into a clean, mono, level-matched,
//! transcribed dataset with a manifest, and document the layout precisely
//! enough that NNSVS, DiffSinger or a home-grown trainer can eat it.

use crate::model;
use eframe::egui::{self, Color32, RichText};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver};

/// Everything a trainer wants: 48 kHz mono, one clip per file.
const RATE: u32 = 48_000;
/// Leave a decibel of headroom so the trainer never sees a clipped file.
const TARGET_PEAK_DB: f32 = -1.0;
const MAX_BOOST_DB: f32 = 24.0;
const TRIM_THRESHOLD: &str = "-45dB";

#[derive(Clone)]
pub struct Clip {
    pub src: PathBuf,
    pub name: String,
    pub secs: f64,
    pub rate: u32,
    pub channels: u16,
    pub peak_db: f32,
    /// what the clip sings: kana, romaji or plain words
    pub text: String,
    pub include: bool,
}

enum Msg {
    Clip(Box<Clip>),
    Progress(String),
    Done(String),
    Failed(String),
}

pub struct Train {
    pub open: bool,
    clips: Vec<Clip>,
    out_dir: PathBuf,
    trim: bool,
    normalize: bool,
    status: String,
    busy: bool,
    rx: Option<Receiver<Msg>>,
    /// progress line while a worker is running
    work: String,
}

impl Train {
    pub fn new(default_out: PathBuf) -> Self {
        Train {
            open: false,
            clips: Vec::new(),
            out_dir: default_out,
            trim: true,
            normalize: true,
            status: "add recordings, give each one its lyric, then export".into(),
            busy: false,
            rx: None,
            work: String::new(),
        }
    }

    /// Drain whatever the analysis/export worker has finished.
    fn pump(&mut self, ctx: &egui::Context) {
        let mut msgs = Vec::new();
        if let Some(rx) = &self.rx {
            while let Ok(m) = rx.try_recv() {
                msgs.push(m);
            }
        }
        for m in msgs {
            match m {
                Msg::Clip(c) => {
                    self.clips.push(*c);
                }
                Msg::Progress(s) => self.work = s,
                Msg::Done(s) => {
                    self.status = s;
                    self.busy = false;
                    self.rx = None;
                    self.work.clear();
                }
                Msg::Failed(e) => {
                    self.status = format!("failed: {e}");
                    self.busy = false;
                    self.rx = None;
                    self.work.clear();
                }
            }
        }
        if self.busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
    }

    /// Analyse recordings in the background: they can be long, and the UI must
    /// stay responsive while ffmpeg reads them.
    fn add_paths(&mut self, paths: Vec<PathBuf>) {
        let paths: Vec<PathBuf> = paths
            .into_iter()
            .filter(|p| p.is_file())
            .filter(|p| !self.clips.iter().any(|c| c.src == *p))
            .collect();
        if paths.is_empty() {
            return;
        }
        let (tx, rx) = channel();
        let taken: Vec<String> = self.clips.iter().map(|c| c.name.clone()).collect();
        self.rx = Some(rx);
        self.busy = true;
        self.work = format!("reading {} file(s)…", paths.len());
        std::thread::spawn(move || {
            let mut names = taken;
            for p in paths {
                let _ = tx.send(Msg::Progress(format!(
                    "reading {}…",
                    p.file_name().unwrap_or_default().to_string_lossy()
                )));
                match analyze(&p) {
                    Some((secs, rate, channels, peak_db)) => {
                        let stem = p
                            .file_stem()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_else(|| "clip".into());
                        let name = unique_name(&names, &stem);
                        names.push(name.clone());
                        let _ = tx.send(Msg::Clip(Box::new(Clip {
                            src: p,
                            name,
                            secs,
                            rate,
                            channels,
                            peak_db,
                            text: String::new(),
                            include: true,
                        })));
                    }
                    None => {
                        let _ = tx.send(Msg::Progress(format!(
                            "{}: not readable audio, skipped",
                            p.display()
                        )));
                    }
                }
            }
            let _ = tx.send(Msg::Done(format!(
                "{} clip(s) ready — give each one its lyric",
                names.len()
            )));
        });
    }

    fn export(&mut self) {
        let clips: Vec<Clip> = self.clips.iter().filter(|c| c.include).cloned().collect();
        if clips.is_empty() {
            self.status = "nothing to export: tick at least one clip".into();
            return;
        }
        let (tx, rx) = channel();
        self.rx = Some(rx);
        self.busy = true;
        self.work = "writing dataset…".into();
        let out = self.out_dir.clone();
        let (trim, normalize) = (self.trim, self.normalize);
        std::thread::spawn(move || {
            match write_dataset(&out, &clips, trim, normalize, &tx) {
                Ok(s) => {
                    let _ = tx.send(Msg::Done(s));
                }
                Err(e) => {
                    let _ = tx.send(Msg::Failed(e));
                }
            }
        });
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        self.pump(ctx);
        if !self.open {
            return;
        }
        let mut open = self.open;
        egui::Window::new("Train a voice model")
            .open(&mut open)
            .default_width(780.0)
            .resizable(true)
            .show(ctx, |ui| {
                ui.label(
                    RichText::new(
                        "NEUTRON does not train models: this builds the dataset a trainer needs \
                         (NNSVS, DiffSinger, or your own) and writes a manifest it can read. \
                         NEUTRINO's own training recipe is not public, and its voice libraries \
                         may not be used as a base for another model.",
                    )
                    .size(11.0)
                    .weak(),
                );
                ui.add_space(6.0);

                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!self.busy, egui::Button::new("Add recordings…"))
                        .clicked()
                    {
                        if let Some(files) = pick_files() {
                            self.add_paths(files);
                        }
                    }
                    if ui
                        .add_enabled(!self.busy, egui::Button::new("Add folder…"))
                        .clicked()
                    {
                        if let Some(dir) = pick_dir("Add a folder of recordings") {
                            let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
                                .map(|rd| {
                                    rd.flatten()
                                        .map(|e| e.path())
                                        .filter(|p| is_audio(p))
                                        .collect()
                                })
                                .unwrap_or_default();
                            files.sort();
                            self.add_paths(files);
                        }
                    }
                    if ui
                        .add_enabled(
                            !self.busy && !self.clips.is_empty(),
                            egui::Button::new("Clear list"),
                        )
                        .clicked()
                    {
                        self.clips.clear();
                        self.status = "list cleared".into();
                    }
                    ui.separator();
                    ui.checkbox(&mut self.trim, "trim silence")
                        .on_hover_text("cut the quiet head and tail of every clip");
                    ui.checkbox(&mut self.normalize, "level match")
                        .on_hover_text("bring every clip to the same peak");
                });

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("dataset folder");
                    let mut dir = self.out_dir.to_string_lossy().to_string();
                    if ui
                        .add(egui::TextEdit::singleline(&mut dir).desired_width(420.0))
                        .changed()
                    {
                        self.out_dir = PathBuf::from(dir);
                    }
                    if ui.button("choose…").clicked() {
                        if let Some(d) = pick_dir("Where should the dataset go?") {
                            self.out_dir = d;
                        }
                    }
                });
                ui.add_space(6.0);

                if self.clips.is_empty() {
                    ui.label(
                        RichText::new(
                            "No recordings yet. Mono or stereo WAV/FLAC/MP3/OGG all work: every \
                             clip is converted to 48 kHz mono on export.",
                        )
                        .size(11.0)
                        .weak(),
                    );
                } else {
                    let included = self.clips.iter().filter(|c| c.include).count();
                    let secs: f64 = self
                        .clips
                        .iter()
                        .filter(|c| c.include)
                        .map(|c| c.secs)
                        .sum();
                    ui.label(
                        RichText::new(format!(
                            "{} of {} clip(s) — {:.1} min — {:.0} clip(s) without a lyric",
                            included,
                            self.clips.len(),
                            secs / 60.0,
                            self.clips
                                .iter()
                                .filter(|c| c.include && c.text.trim().is_empty())
                                .count()
                        ))
                        .size(11.0)
                        .color(Color32::from_rgb(150, 170, 190)),
                    );
                    ui.add_space(4.0);

                    let mut remove: Option<usize> = None;
                    egui::ScrollArea::vertical()
                        .max_height(300.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            egui::Grid::new("train-clips")
                                .striped(true)
                                .num_columns(5)
                                .spacing([10.0, 4.0])
                                .show(ui, |ui| {
                                    ui.label(RichText::new("use").size(11.0).weak());
                                    ui.label(RichText::new("clip").size(11.0).weak());
                                    ui.label(RichText::new("length").size(11.0).weak());
                                    ui.label(RichText::new("lyric (kana or romaji)").size(11.0).weak());
                                    ui.label("");
                                    ui.end_row();
                                    for (i, c) in self.clips.iter_mut().enumerate() {
                                        ui.checkbox(&mut c.include, "");
                                        ui.label(
                                            RichText::new(&c.name).size(12.0).monospace(),
                                        )
                                        .on_hover_text(c.src.to_string_lossy().to_string());
                                        ui.label(
                                            RichText::new(format!(
                                                "{:.1}s  {} kHz {}{}",
                                                c.secs,
                                                c.rate as f32 / 1000.0,
                                                if c.channels == 1 { "mono" } else { "stereo" },
                                                if c.peak_db > -0.1 { "  clipped!" } else { "" }
                                            ))
                                            .size(11.0)
                                            .weak(),
                                        );
                                        ui.add(
                                            egui::TextEdit::singleline(&mut c.text)
                                                .desired_width(280.0)
                                                .hint_text("ら / ラ / ra"),
                                        );
                                        if ui.small_button("×").on_hover_text("remove").clicked() {
                                            remove = Some(i);
                                        }
                                        ui.end_row();
                                    }
                                });
                        });
                    if let Some(i) = remove {
                        self.clips.remove(i);
                    }
                }

                ui.add_space(8.0);
                ui.separator();
                ui.horizontal(|ui| {
                    let ready = !self.clips.is_empty() && !self.busy;
                    if ui
                        .add_enabled(ready, egui::Button::new(RichText::new("Export dataset").strong()))
                        .on_hover_text("write wav/, lab/, metadata.csv, dataset.json and a README")
                        .clicked()
                    {
                        self.export();
                    }
                    if self.busy {
                        ui.spinner();
                        ui.label(RichText::new(&self.work).size(11.0).weak());
                    } else {
                        ui.label(RichText::new(&self.status).size(11.0).weak());
                    }
                });
            });
        self.open = open;
    }
}

fn is_audio(p: &Path) -> bool {
    matches!(
        p.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("wav" | "flac" | "mp3" | "ogg" | "opus" | "m4a" | "aiff" | "aif")
    )
}

fn sanitize(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    let t = out.trim_matches('_').to_string();
    if t.is_empty() {
        "clip".into()
    } else {
        t
    }
}

fn unique_name(taken: &[String], stem: &str) -> String {
    let base = sanitize(stem);
    if !taken.iter().any(|n| n == &base) {
        return base;
    }
    let mut i = 2;
    loop {
        let cand = format!("{base}-{i}");
        if !taken.iter().any(|n| n == &cand) {
            return cand;
        }
        i += 1;
    }
}

/// Sample rate, channels, duration and true sample peak, read with ffprobe and
/// ffmpeg (the one toolchain this app already depends on for audio).
fn analyze(path: &Path) -> Option<(f64, u32, u16, f32)> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "a:0"])
        .args(["-show_entries", "stream=sample_rate,channels"])
        .args(["-show_entries", "format=duration"])
        .args(["-of", "default=noprint_wrappers=1"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut rate = 0u32;
    let mut channels = 0u16;
    let mut secs = 0.0f64;
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k.trim() {
            "sample_rate" => rate = v.trim().parse().unwrap_or(0),
            "channels" => channels = v.trim().parse().unwrap_or(0),
            "duration" => secs = v.trim().parse().unwrap_or(0.0),
            _ => {}
        }
    }
    if rate == 0 || secs <= 0.0 {
        return None;
    }
    Some((secs, rate, channels.max(1), peak_db(path).unwrap_or(-60.0)))
}

/// Peak level, measured on a cheap mono decode: it only sets a gain.
fn peak_db(path: &Path) -> Option<f32> {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-ac", "1", "-ar", "16000", "-f", "f32le", "-"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() || out.stdout.is_empty() {
        return None;
    }
    let mut peak = 0.0f32;
    for c in out.stdout.chunks_exact(4) {
        let v = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
        peak = peak.max(v.abs());
    }
    Some(20.0 * peak.max(1e-6).log10())
}

/// ffmpeg filter chain for one exported clip.
fn filter_chain(trim: bool, gain_db: f32) -> String {
    let mut parts: Vec<String> = Vec::new();
    if trim {
        // cut silence at both ends by reversing the same filter
        parts.push(format!(
            "silenceremove=start_periods=1:start_duration=0.02:start_threshold={TRIM_THRESHOLD}:detection=peak"
        ));
        parts.push("areverse".into());
        parts.push(format!(
            "silenceremove=start_periods=1:start_duration=0.02:start_threshold={TRIM_THRESHOLD}:detection=peak"
        ));
        parts.push("areverse".into());
    }
    if gain_db.abs() >= 0.05 {
        parts.push(format!("volume={gain_db:.1}dB"));
    }
    parts.join(",")
}

fn gain_for(peak_db: f32) -> f32 {
    (TARGET_PEAK_DB - peak_db).clamp(-24.0, MAX_BOOST_DB)
}

fn manifest_csv(clips: &[Clip]) -> String {
    let mut s = String::from("file|text\n");
    for c in clips {
        s.push_str(&format!(
            "wav/{}.wav|{}\n",
            c.name,
            c.text.trim().replace('|', "/")
        ));
    }
    s
}

fn readme(project: &str, clips: &[Clip]) -> String {
    let secs: f64 = clips.iter().map(|c| c.secs).sum();
    format!(
        "# {project} — voice dataset\n\n\
         {} clip(s), {:.1} minute(s) of audio, 48 kHz mono 16-bit WAV.\n\n\
         ## Layout\n\n\
         - `wav/<name>.wav` — the audio, silence trimmed and level matched\n\
         - `lab/<name>.lab` — the lyric of that clip, one line, UTF-8 (kana)\n\
         - `metadata.csv` — `file|text`, the manifest most trainers read\n\
         - `dataset.json` — the same facts with timings, for scripting\n\n\
         ## Training\n\n\
         NEUTRON does not train the model. Point a trainer at this folder:\n\n\
         - NNSVS: build a `list` of `wav/<name>.wav` + its label, or feed the\n\
           `metadata.csv` through its own recipe for your language and phone set.\n\
         - DiffSinger: its preprocessing wants the same pairs (audio + transcript)\n\
           plus a phonemizer for the language you are training.\n\n\
         A model needs hours of one singer, not minutes: {} clips is a good\n\
         start only if the singer is consistent and the lyrics are correct.\n\
         NEUTRINO's own training recipe is not public; do not train on its\n\
         libraries, their licences forbid it.\n",
        clips.len(),
        secs / 60.0,
        clips.len()
    )
}

/// Write the dataset. Runs on a worker thread.
fn write_dataset(
    out: &Path,
    clips: &[Clip],
    trim: bool,
    normalize: bool,
    tx: &std::sync::mpsc::Sender<Msg>,
) -> Result<String, String> {
    let wav_dir = out.join("wav");
    let lab_dir = out.join("lab");
    std::fs::create_dir_all(&wav_dir).map_err(|e| format!("cannot create {}: {e}", wav_dir.display()))?;
    std::fs::create_dir_all(&lab_dir).map_err(|e| format!("cannot create {}: {e}", lab_dir.display()))?;

    let mut written = 0usize;
    let mut failed: Vec<String> = Vec::new();
    for (i, c) in clips.iter().enumerate() {
        let _ = tx.send(Msg::Progress(format!(
            "clip {} of {}: {}",
            i + 1,
            clips.len(),
            c.name
        )));
        let dst = wav_dir.join(format!("{}.wav", c.name));
        let gain = if normalize { gain_for(c.peak_db) } else { 0.0 };
        let chain = filter_chain(trim, gain);
        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-y", "-v", "error", "-i"]).arg(&c.src);
        if !chain.is_empty() {
            cmd.args(["-af", &chain]);
        }
        cmd.args(["-ac", "1", "-ar", &RATE.to_string(), "-c:a", "pcm_s16le"])
            .arg(&dst)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match cmd.status() {
            Ok(st) if st.success() && dst.exists() => written += 1,
            _ => failed.push(c.name.clone()),
        }
        // the lyric as the trainer should see it: kana when it converts
        let text = c.text.trim();
        let lab = model::lyric_from_input(text).unwrap_or_else(|| text.to_string());
        let _ = std::fs::write(lab_dir.join(format!("{}.lab", c.name)), format!("{lab}\n"));
    }

    let done: Vec<Clip> = clips.to_vec();
    std::fs::write(out.join("metadata.csv"), manifest_csv(&done))
        .map_err(|e| format!("cannot write metadata.csv: {e}"))?;

    let doc = serde_json::json!({
        "sample_rate": RATE,
        "channels": 1,
        "bits": 16,
        "trim_silence": trim,
        "level_matched": normalize,
        "clips": done
            .iter()
            .map(|c| serde_json::json!({
                "file": format!("wav/{}.wav", c.name),
                "label": format!("lab/{}.lab", c.name),
                "text": c.text,
                "seconds": c.secs,
                "source": c.src.to_string_lossy(),
            }))
            .collect::<Vec<_>>(),
    });
    std::fs::write(
        out.join("dataset.json"),
        serde_json::to_string_pretty(&doc).unwrap_or_default(),
    )
    .map_err(|e| format!("cannot write dataset.json: {e}"))?;

    let project = out
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "voice".into());
    std::fs::write(out.join("README.md"), readme(&project, &done))
        .map_err(|e| format!("cannot write README.md: {e}"))?;

    if failed.is_empty() {
        Ok(format!(
            "exported {written} clip(s) to {}",
            out.display()
        ))
    } else {
        Ok(format!(
            "exported {written} clip(s) to {} — failed: {}",
            out.display(),
            failed.join(", ")
        ))
    }
}

fn pick_files() -> Option<Vec<PathBuf>> {
    crate::files::pick_files(
        "Add recordings",
        &["wav", "flac", "mp3", "ogg", "opus", "m4a", "aiff"],
    )
}

fn pick_dir(title: &str) -> Option<PathBuf> {
    crate::files::pick_dir(title)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(name: &str, text: &str) -> Clip {
        Clip {
            src: PathBuf::from(format!("/tmp/{name}.wav")),
            name: name.into(),
            secs: 2.0,
            rate: 48000,
            channels: 1,
            peak_db: -12.0,
            text: text.into(),
            include: true,
        }
    }

    #[test]
    fn names_are_sanitised_and_kept_unique() {
        let mut taken = Vec::new();
        let a = unique_name(&taken, "my take 1");
        taken.push(a.clone());
        let b = unique_name(&taken, "my take 1");
        assert_eq!(a, "my_take_1");
        assert_eq!(b, "my_take_1-2");
    }

    #[test]
    fn a_quiet_clip_is_raised_to_the_target_and_a_loud_one_turned_down() {
        assert!((gain_for(-10.0) - 9.0).abs() < 0.01);
        assert!((gain_for(-0.5) + 0.5).abs() < 0.01);
        // never amplify beyond the cap, never attenuate beyond the floor
        assert_eq!(gain_for(-80.0), MAX_BOOST_DB);
        assert_eq!(gain_for(30.0), -24.0);
    }

    #[test]
    fn the_filter_chain_trims_both_ends_then_sets_the_level() {
        let chain = filter_chain(true, 3.0);
        assert_eq!(chain.matches("silenceremove").count(), 2);
        assert_eq!(chain.matches("areverse").count(), 2);
        assert!(chain.ends_with("volume=3.0dB"), "{chain}");
        assert!(filter_chain(false, 0.0).is_empty());
    }

    #[test]
    fn exporting_writes_trimmed_wavs_labels_and_the_manifest() {
        // the conversion is ffmpeg's job; a machine without it has nothing to test
        let has_ffmpeg = Command::new("ffmpeg")
            .arg("-version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !has_ffmpeg {
            return;
        }
        let dir = std::env::temp_dir().join("neutron_train_export_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("take.wav");
        // 0.1 s of silence, 0.4 s of a quiet tone, 0.1 s of silence
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(&src, spec).unwrap();
        for i in 0..26_460 {
            let t = i as f32 / 44_100.0;
            let s = if (0.1..0.5).contains(&t) {
                (0.1 * (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 32_767.0) as i16
            } else {
                0
            };
            w.write_sample(s).unwrap();
        }
        w.finalize().unwrap();

        let clip = Clip {
            src: src.clone(),
            name: "take".into(),
            secs: 0.6,
            rate: 44_100,
            channels: 1,
            peak_db: -20.0,
            text: "ら".into(),
            include: true,
        };
        let (tx, _rx) = channel();
        let out = dir.join("dataset");
        let summary = write_dataset(&out, &[clip], true, true, &tx).unwrap();
        assert!(summary.contains("exported 1"), "{summary}");

        let wav = out.join("wav/take.wav");
        assert!(wav.exists(), "no audio was written");
        let (secs, rate, channels, _) = analyze(&wav).expect("exported wav is readable");
        assert_eq!((rate, channels), (48_000, 1));
        assert!(secs > 0.2 && secs < 0.6, "silence was not trimmed: {secs}s");

        let lab = std::fs::read_to_string(out.join("lab/take.lab")).unwrap();
        assert_eq!(lab.trim(), "ら");
        let csv = std::fs::read_to_string(out.join("metadata.csv")).unwrap();
        assert!(csv.contains("wav/take.wav|ら"), "{csv}");
        assert!(out.join("dataset.json").exists());
        assert!(out.join("README.md").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_manifest_and_readme_describe_the_files_that_get_written() {
        let clips = vec![clip("a", "ら"), clip("b", "")];
        let csv = manifest_csv(&clips);
        assert!(csv.starts_with("file|text\n"), "{csv}");
        assert!(csv.contains("wav/a.wav|ら"), "{csv}");
        assert!(csv.contains("wav/b.wav|"), "{csv}");
        let doc = readme("voice", &clips);
        assert!(doc.contains("2 clip(s)"), "{doc}");
        assert!(doc.contains("metadata.csv"));
    }
}
