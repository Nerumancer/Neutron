//! External UTAU resamplers for unit banks.
//!
//! Any program that speaks the UTAU resampler command line works:
//! `moresampler.exe` (run through Wine on Linux and macOS), a native
//! `moresampler2`, or any other UTAU resampler. Neutron picks the unit for each
//! note (VCV context included), works out the UTAU timing and the 5 ms pitch
//! curve, runs the program per note, then places and envelopes the results the
//! way a UTAU wavtool does.
//!
//! Protocol, as UTAU and OpenUtau send it:
//! `resampler <in.wav> <out.wav> <tone> <velocity> <flags> <offset> <length>
//!  <consonant> <cutoff> <volume> <modulation> !<tempo> <base64 pitch curve>`
//! (offset, length, consonant and cutoff are milliseconds; pitch is 5 ms
//! steps of 12-bit values in cents from the note's tone).

use crate::audio;
use crate::model::Note;
use crate::sing::{self, env_gain, Bank, Sung, RATE};
use std::collections::{BTreeMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

#[derive(Clone, Debug)]
pub struct Resampler {
    pub path: PathBuf,
    pub name: String,
    /// Wine binary for a Windows `.exe` / `.bat` on a non-Windows host
    pub wine: Option<PathBuf>,
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn find_wine() -> Option<PathBuf> {
    if let Some(w) = std::env::var_os("NEUTRON_WINE") {
        let p = PathBuf::from(w);
        if p.is_file() {
            return Some(p);
        }
    }
    find_in_path("wine").or_else(|| find_in_path("wine64"))
}

fn ext_of(p: &Path) -> String {
    p.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn skip_ext(ext: &str) -> bool {
    matches!(
        ext,
        "yaml" | "yml" | "txt" | "md" | "json" | "ini" | "dll" | "so" | "dylib" | "log" | "toml"
    )
}

/// Preference order when several resamplers sit in one folder: moresampler
/// first (the original before the 2), then anything else by name.
fn priority(p: &Path) -> u8 {
    let n = p
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if n == "moresampler" {
        0
    } else if n.starts_with("moresampler") {
        1
    } else {
        2
    }
}

fn collect(dirs: &[PathBuf], files: &mut Vec<PathBuf>) {
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || !p.is_file() {
                continue;
            }
            let ext = ext_of(&p);
            if skip_ext(&ext) {
                continue;
            }
            files.push(p);
        }
    }
}

/// Make moresampler take the standard command line (OpenUtau does the same).
/// Once per program and run: the Settings window resolves the resampler on
/// every repaint.
fn fix_more_config(exe: &Path) {
    static FIXED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> =
        std::sync::OnceLock::new();
    let fixed = FIXED.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
    if !fixed.lock().unwrap().insert(exe.to_path_buf()) {
        return;
    }
    let Some(dir) = exe.parent() else { return };
    let p = dir.join("moreconfig.txt");
    let mut lines: Vec<String> = std::fs::read_to_string(&p)
        .map(|t| t.lines().map(|l| l.to_string()).collect())
        .unwrap_or_default();
    for l in lines.iter_mut() {
        if l.starts_with("resampler-compatibility") {
            if l.trim() == "resampler-compatibility on" {
                return;
            }
            *l = "resampler-compatibility on".to_string();
            let _ = std::fs::write(&p, lines.join("\n") + "\n");
            return;
        }
    }
    lines.push("resampler-compatibility on".to_string());
    let _ = std::fs::write(&p, lines.join("\n") + "\n");
}

fn open(path: &Path) -> Result<Resampler, String> {
    if !path.is_file() {
        return Err(format!("resampler not found: {}", path.display()));
    }
    let ext = ext_of(path);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("resampler")
        .to_string();
    let windows_program = matches!(ext.as_str(), "exe" | "bat" | "cmd");
    let wine = if cfg!(windows) || !windows_program {
        None
    } else {
        Some(find_wine().ok_or_else(|| {
            format!(
                "{} is a Windows program: install wine (or pick a native resampler such as moresampler2)",
                path.display()
            )
        })?)
    };
    #[cfg(unix)]
    if wine.is_none() && !cfg!(windows) {
        use std::os::unix::fs::PermissionsExt;
        let exec = std::fs::metadata(path)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false);
        if !exec {
            return Err(format!(
                "{} is not executable (run: chmod +x \"{}\")",
                path.display(),
                path.display()
            ));
        }
    }
    if cfg!(windows) && !windows_program {
        // not a script or .exe: assume it is runnable only if it is not a data file
        if skip_ext(&ext) {
            return Err(format!("{} is not a program", path.display()));
        }
    }
    if stem.eq_ignore_ascii_case("moresampler") {
        fix_more_config(path);
    }
    Ok(Resampler {
        path: path.to_path_buf(),
        name: stem,
        wine,
    })
}

/// Setting value that forces Neutron's own singer, even when an external
/// resampler is installed.
pub const BUILTIN_CHOICE: &str = "builtin";

/// True when the setting forces Neutron's own singer instead of an external
/// resampler: `"builtin"`, `"built-in"`, `"off"` or `"none"`.
pub fn is_builtin_choice(choice: &str) -> bool {
    let c = choice.trim().to_ascii_lowercase();
    c == BUILTIN_CHOICE || matches!(c.as_str(), "built-in" | "off" | "none")
}

/// Find the resampler to use. `choice` comes from settings: a program path, a
/// folder to search, "builtin" to force Neutron's singer, or empty to
/// auto-detect (`NEUTRON_RESAMPLER`, `resamplers/` next to the app, and
/// OpenUtau's Resamplers folder).
pub fn resolve(root: &Path, choice: &str) -> Result<Option<Resampler>, String> {
    let choice = choice.trim();
    if is_builtin_choice(choice) {
        return Ok(None);
    }
    let explicit: Option<PathBuf> = if !choice.is_empty() {
        Some(PathBuf::from(choice))
    } else {
        std::env::var_os("NEUTRON_RESAMPLER")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(p) = explicit {
        let mut files: Vec<PathBuf> = Vec::new();
        if p.is_file() {
            files.push(p.clone());
        } else if p.is_dir() {
            collect(&[p.clone()], &mut files);
            if files.is_empty() {
                return Err(format!("no resampler program in {}", p.display()));
            }
        } else {
            return Err(format!("resampler not found: {}", p.display()));
        }
        files.sort_by(|a, b| {
            (priority(a), a.to_string_lossy().to_lowercase())
                .cmp(&(priority(b), b.to_string_lossy().to_lowercase()))
        });
        let mut last_err = String::new();
        for f in files {
            match open(&f) {
                Ok(r) => return Ok(Some(r)),
                Err(e) => last_err = e,
            }
        }
        return Err(if last_err.is_empty() {
            format!("no runnable resampler program in {}", p.display())
        } else {
            last_err
        });
    }

    let mut dirs: Vec<PathBuf> = vec![root.join("resamplers")];
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        dirs.push(PathBuf::from(xdg).join("OpenUtau").join("Resamplers"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        let h = PathBuf::from(home);
        dirs.push(h.join(".local/share/OpenUtau/Resamplers"));
        dirs.push(h.join(".config/OpenUtau/Resamplers"));
        #[cfg(target_os = "macos")]
        dirs.push(h.join("Library/Application Support/OpenUtau/Resamplers"));
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        dirs.push(PathBuf::from(appdata).join("OpenUtau").join("Resamplers"));
    }
    let mut files: Vec<PathBuf> = Vec::new();
    collect(&dirs, &mut files);
    files.sort_by(|a, b| {
        (priority(a), a.to_string_lossy().to_lowercase())
            .cmp(&(priority(b), b.to_string_lossy().to_lowercase()))
    });
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for f in files {
        if !seen.insert(f.clone()) {
            continue;
        }
        if let Ok(r) = open(&f) {
            return Ok(Some(r));
        }
    }
    Ok(None)
}

/// MIDI note number to the tone name UTAU resamplers expect (`60` -> `C4`).
pub fn tone_name(midi: i32) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    format!(
        "{}{}",
        NAMES[midi.rem_euclid(12) as usize],
        midi.div_euclid(12) - 1
    )
}

/// Encode pitch points the way UTAU does: every value is 12 bits of cents,
/// signed, written as two base64 characters; runs of equal values become
/// `#count#` (the count does not include the first one).
pub fn encode_curve(data: &[i32]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let enc = |d: i32| -> [char; 2] {
        let v = d.rem_euclid(4096) as usize;
        [TABLE[(v >> 6) & 63] as char, TABLE[v & 63] as char]
    };
    let mut out = String::new();
    let mut last: Option<[char; 2]> = None;
    let mut dups = 0usize;
    for &d in data {
        let b = enc(d);
        if Some(b) == last {
            dups += 1;
        } else {
            if dups > 0 {
                out.push('#');
                out.push_str(&dups.to_string());
                out.push('#');
                dups = 0;
            }
            out.push(b[0]);
            out.push(b[1]);
            last = Some(b);
        }
    }
    if dups > 0 {
        out.push('#');
        out.push_str(&dups.to_string());
        out.push('#');
    }
    out
}

fn num(x: f64) -> String {
    if (x - x.round()).abs() < 1e-9 {
        format!("{}", x.round() as i64)
    } else {
        let s = format!("{:.3}", x);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// UTAU resamplers assume 44.1 kHz input (moresampler2 plays a 48 kHz file
/// 1.088 times sharp), so inputs for the resampler are written at 44.1 kHz.
/// Band-limited windowed-sinc conversion, run once per unit and cached.
fn resample_to_44k(src: &[f32], from: u32) -> Vec<f32> {
    audio::resample_sinc(src, from, 44_100)
}

/// One unit copy + the resampler call for one note.
struct Task {
    phone: usize,
    input: PathBuf,
    output: PathBuf,
    args: Vec<String>,
}

fn run_task(r: &Resampler, t: &Task, cwd: &Path) -> Result<(), String> {
    let mut cmd = match &r.wine {
        Some(w) => {
            let mut c = Command::new(w);
            c.arg(&r.path);
            c
        }
        None => Command::new(&r.path),
    };
    let out = cmd
        .args(&t.args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run {}: {e}", r.name))?;
    if !out.status.success() || !t.output.is_file() {
        let _ = std::fs::remove_file(&t.output);
        let mut msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if msg.is_empty() {
            msg = String::from_utf8_lossy(&out.stdout).trim().to_string();
        }
        let msg: String = msg.chars().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect();
        return Err(format!(
            "{} failed for a note ({}): {}",
            r.name,
            out.status,
            if msg.is_empty() { "no output".into() } else { msg }
        ));
    }
    Ok(())
}

/// Sing `notes` with an external resampler. `cache` is a work folder for the
/// wav copies, the resampled notes and the resampler's own analysis caches.
pub fn sing(
    r: &Resampler,
    bank: &mut Bank,
    notes: &[Note],
    spb: f64,
    transpose: i32,
    cache: &Path,
    out: &Path,
) -> Result<Sung, String> {
    let mut refs: Vec<&Note> = notes.iter().filter(|n| !n.lyric.trim().is_empty()).collect();
    refs.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
    let (phones, missing) = sing::plan(bank, &refs, spb, transpose);
    if phones.is_empty() {
        return Err(format!(
            "no note could be sung: bank has none of the needed morae ({})",
            missing.join(" ")
        ));
    }
    if spb <= 0.0 {
        return Err("the score has no valid tempo".into());
    }
    let tempo = 60.0 / spb;
    let mut bk = std::collections::hash_map::DefaultHasher::new();
    bank.dir.to_string_lossy().hash(&mut bk);
    "inputs-44k".hash(&mut bk); // bump when the input copy format changes
    let in_dir = cache.join("inputs").join(format!("{:016x}", bk.finish()));
    let out_dir = cache.join("out");
    std::fs::create_dir_all(&in_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;

    let tick_ms = 60_000.0 / (tempo * 480.0); // one USTX tick
    let mut tasks: Vec<Task> = Vec::with_capacity(phones.len());
    let mut max_shift = 0.0f32;

    for (pi, ph) in phones.iter().enumerate() {
        let note = refs[ph.note];
        let unit = &bank.units[ph.unit];
        let hz = 440.0 * 2f32.powf(((note.pitch + transpose) as f32 - 69.0) / 12.0);
        if unit.f0 > 0.0 {
            max_shift = max_shift.max((hz / unit.f0).log2().abs() * 12.0);
        }

        // Work on a copy so the bank folder is never written to (and the
        // resampler's analysis cache stays in our work folder).
        let meta = std::fs::metadata(&unit.path)
            .map_err(|e| format!("cannot read {}: {e}", unit.path.display()))?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let mut ih = std::collections::hash_map::DefaultHasher::new();
        unit.path.to_string_lossy().hash(&mut ih);
        mtime.hash(&mut ih);
        meta.len().hash(&mut ih);
        let input = in_dir.join(format!("{:016x}.wav", ih.finish()));
        if !input.is_file() {
            let (mono, rate) = audio::read_wav_native(&unit.path)
                .ok_or_else(|| format!("cannot read {}", unit.path.display()))?;
            let mono = resample_to_44k(&mono, rate);
            audio::write_wav(&input, &mono, 44_100).map_err(|e| {
                format!(
                    "cannot write the resampler input for {}: {e}",
                    unit.path.display()
                )
            })?;
        }

        let tone = note.pitch + transpose;
        let dur_required = (ph.dur_required / 50.0 + 0.5).ceil() * 50.0;
        let note_len_s = note.dur * spb;
        let note_start_s = ph.start_s;
        let note_end_s = note_start_s + note_len_s;
        let prev_note = if ph.note > 0 {
            refs.get(ph.note - 1).copied()
        } else {
            None
        };
        // Pitch points every 5 ticks, from the consonant lead to the tail, in
        // cents from this note's tone (OpenUtau's ResamplerItem).
        let count_ms = ph.envelope[4].0 + ph.pitch_leading;
        let count = ((count_ms / tick_ms) / 5.0).ceil().max(0.0) as usize;
        let start_ms = note_start_s * 1000.0 - ph.pitch_leading;
        let mut curve: Vec<i32> = Vec::with_capacity(count);
        for i in 0..count {
            let secs = (start_ms + i as f64 * 5.0 * tick_ms) / 1000.0;
            let cents: f64 = if secs < note_start_s - 1e-6 {
                // the lead is the previous note's vowel in a VCV bank: keep its pitch
                match prev_note {
                    Some(p) if note_len_s > 0.0 => {
                        let ps = p.start * spb;
                        let pe = ps + p.dur * spb;
                        if secs >= ps - 1e-6 && secs <= pe + 1e-6 {
                            let t = ((secs - ps) / (p.dur * spb)).clamp(0.0, 1.0) as f32;
                            ((p.pitch - note.pitch) as f32 + p.pitch_at(t, p.dur * spb)) as f64
                                * 100.0
                        } else {
                            note.pitch_at(0.0, note_len_s) as f64 * 100.0
                        }
                    }
                    _ => note.pitch_at(0.0, note_len_s) as f64 * 100.0,
                }
            } else if secs <= note_end_s + 1e-6 {
                let t = ((secs - note_start_s) / note_len_s).clamp(0.0, 1.0) as f32;
                note.pitch_at(t, note_len_s) as f64 * 100.0
            } else {
                note.pitch_at(1.0, note_len_s) as f64 * 100.0
            };
            curve.push(cents.round() as i32);
        }

        let mut args: Vec<String> = vec![
            input.to_string_lossy().to_string(),
            String::new(), // output, filled in after the cache key is known
            tone_name(tone),
            "100".into(), // velocity
            String::new(), // flags
            num(ph.offset_ms),
            num(dur_required),
            num(ph.consonant),
            num(ph.cutoff),
            "100".into(), // volume
            "0".into(),   // modulation
            format!("!{}", num(tempo)),
            encode_curve(&curve),
        ];
        let mut h = std::collections::hash_map::DefaultHasher::new();
        r.path.to_string_lossy().hash(&mut h);
        args[0].hash(&mut h);
        for a in &args[2..] {
            a.hash(&mut h);
        }
        let output = out_dir.join(format!("{:016x}.wav", h.finish()));
        args[1] = output.to_string_lossy().to_string();
        tasks.push(Task {
            phone: pi,
            input,
            output,
            args,
        });
    }

    // Run the resampler. Notes that share a wav run one after another (so the
    // resampler's per-file analysis cache is not written by two processes at
    // once); different wavs run in parallel.
    let mut groups: BTreeMap<PathBuf, Vec<usize>> = BTreeMap::new();
    for (ti, t) in tasks.iter().enumerate() {
        groups.entry(t.input.clone()).or_default().push(ti);
    }
    let groups: Vec<Vec<usize>> = groups.into_values().collect();
    let next = AtomicUsize::new(0);
    let err: Mutex<Option<String>> = Mutex::new(None);
    let nthreads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .min(groups.len())
        .max(1);
    std::thread::scope(|s| {
        for _ in 0..nthreads {
            s.spawn(|| loop {
                if err.lock().unwrap().is_some() {
                    break;
                }
                let g = next.fetch_add(1, Ordering::Relaxed);
                if g >= groups.len() {
                    break;
                }
                for &ti in &groups[g] {
                    if tasks[ti].output.is_file() {
                        continue;
                    }
                    if let Err(e) = run_task(r, &tasks[ti], cache) {
                        let mut slot = err.lock().unwrap();
                        if slot.is_none() {
                            *slot = Some(e);
                        }
                        break;
                    }
                }
            });
        }
    });
    if let Some(e) = err.into_inner().unwrap() {
        return Err(e);
    }

    // Wavtool: apply the 5-point envelope and lay each output back so sample 0
    // sits `pitch_leading` ms before its note, like UTAU's wavtool.
    let mut buf: Vec<f32> = Vec::new();
    let mut sung = 0usize;
    for t in &tasks {
        let ph = &phones[t.phone];
        let Some(wav) = audio::read_wav_mono(&t.output, RATE) else {
            return Err(format!("{} wrote an unreadable wav for a note", r.name));
        };
        let at = ((ph.start_s - ph.pitch_leading / 1000.0) * RATE as f64).round() as i64;
        let first = if at < 0 { (-at) as usize } else { 0 };
        if first >= wav.len() {
            sung += 1;
            continue;
        }
        let dest = at.max(0) as usize;
        let len = wav.len() - first;
        if buf.len() < dest + len {
            buf.resize(dest + len, 0.0);
        }
        for i in 0..len {
            let ms = ((first + i) as f64 / RATE as f64) * 1000.0 - ph.pitch_leading;
            buf[dest + i] += wav[first + i] * env_gain(&ph.envelope, ms) as f32;
        }
        sung += 1;
    }
    if sung == 0 {
        return Err("the resampler produced no usable notes".into());
    }
    crate::sing::finish_mix(buf, sung, missing, max_shift, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inputs_are_converted_to_44k_for_the_resampler() {
        let rate = 48_000u32;
        let x: Vec<f32> = (0..rate)
            .map(|i| (std::f32::consts::TAU * 220.0 * i as f32 / rate as f32).sin())
            .collect();
        let y = resample_to_44k(&x, rate);
        assert!((y.len() as i64 - 44_100).abs() <= 2, "len {}", y.len());
        let cross = (1..y.len()).filter(|&i| y[i - 1] <= 0.0 && y[i] > 0.0).count();
        assert!((cross as f64 - 220.0).abs() < 2.0, "{cross} Hz");
        let peak = y.iter().fold(0.0f32, |a, v| a.max(v.abs()));
        assert!((peak - 1.0).abs() < 0.05, "peak {peak}");
        assert_eq!(resample_to_44k(&[0.1, -0.2], 44_100), vec![0.1, -0.2]);
    }

    #[test]
    fn builtin_choice_always_picks_the_own_singer() {
        let root = std::env::temp_dir();
        for c in ["builtin", "Built-in", " off ", "none"] {
            assert!(is_builtin_choice(c), "{c:?}");
            assert!(resolve(&root, c).unwrap().is_none(), "{c:?}");
        }
        for c in ["", "moresampler2", "resamplers"] {
            assert!(!is_builtin_choice(c), "{c:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn builtin_beats_a_resampler_found_in_resamplers() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("neutron-builtin-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("resamplers");
        std::fs::create_dir_all(&bin).unwrap();
        let fake = bin.join("moresampler2");
        std::fs::write(&fake, "#!/bin/sh\nexit 0\n").unwrap();
        let mut perm = std::fs::metadata(&fake).unwrap().permissions();
        perm.set_mode(0o755);
        std::fs::set_permissions(&fake, perm).unwrap();
        // the program is usable, but the builtin choice never picks it up
        let found = resolve(&dir, &bin.to_string_lossy()).unwrap();
        assert!(found.is_some());
        assert!(resolve(&dir, BUILTIN_CHOICE).unwrap().is_none());
        assert!(resolve(&dir, " Built-in ").unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tone_names_follow_midi() {
        assert_eq!(tone_name(60), "C4");
        assert_eq!(tone_name(61), "C#4");
        assert_eq!(tone_name(56), "G#3");
        assert_eq!(tone_name(69), "A4");
        assert_eq!(tone_name(12), "C0");
    }

    #[test]
    fn curves_use_12_bit_values_and_run_lengths() {
        // 0 -> "AA"; 1200 cents -> 1200 = 0b010010110000 -> "S" "w"; -100 -> 3996
        assert_eq!(encode_curve(&[0]), "AA");
        assert_eq!(encode_curve(&[0, 0, 0]), "AA#2#");
        assert_eq!(encode_curve(&[0, 1200, 1200, -100]), "AASw#1#+c");
        // a 4096 offset is the same as 0
        assert_eq!(encode_curve(&[4096]), encode_curve(&[0]));
    }

    #[cfg(unix)]
    #[test]
    fn a_fake_resampler_gets_the_utau_arguments_and_its_audio_is_placed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("neutron-resampler-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bank = dir.join("bank");
        let work = dir.join("work");
        std::fs::create_dir_all(&bank).unwrap();
        // 0.6 s of 220 Hz sine as the unit, a UTAU CV oto line
        let sr = 48_000u32;
        let tone: Vec<f32> = (0..sr * 6 / 10)
            .map(|i| 0.5 * (std::f32::consts::TAU * 220.0 * i as f32 / sr as f32).sin())
            .collect();
        audio::write_wav(&bank.join("a.wav"), &tone, sr).unwrap();
        std::fs::write(
            bank.join("oto.ini"),
            "a.wav=あ,0,0,-500,25,10\n",
        )
        .unwrap();
        let script = dir.join("fake-resampler.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$(dirname \"$0\")/args.txt\"\ncp \"$1\" \"$2\"\n",
        )
        .unwrap();
        let mut perm = std::fs::metadata(&script).unwrap().permissions();
        perm.set_mode(0o755);
        std::fs::set_permissions(&script, perm).unwrap();

        let mut bk = Bank::load(&bank).unwrap();
        let notes = vec![Note {
            start: 0.0,
            dur: 0.5,
            pitch: 57, // A3
            lyric: "あ".into(),
            bends: Vec::new(),
            vibrato: None,
        }];
        let r = Resampler {
            path: script.clone(),
            name: "fake-resampler".into(),
            wine: None,
        };
        let out = dir.join("out.wav");
        let sung = sing(&r, &mut bk, &notes, 0.5, 0, &work, &out).unwrap();
        assert_eq!(sung.notes, 1);
        assert!(out.is_file());
        let args: Vec<String> = std::fs::read_to_string(dir.join("args.txt"))
            .unwrap()
            .lines()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(args.len(), 13);
        assert_eq!(args[2], "A3");
        assert_eq!(args[3], "100");
        assert_eq!(args[4], "");
        assert_eq!(args[5], "0"); // offset
        assert_eq!(args[6], "300"); // 250 ms note + 25 ms preutter, rounded up
        assert_eq!(args[7], "0"); // consonant
        assert_eq!(args[8], "-500"); // cutoff
        assert_eq!(args[9], "100");
        assert_eq!(args[10], "0");
        assert_eq!(args[11], "!120");
        assert!(!args[12].is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
