//! Measure an UTAU / OpenUtau voicebank, and slice it into training units.
//!
//! "Is this enough data?" is a measurable question, and answering it before
//! spending hours on a trainer is worth more than the trainer itself. This
//! reads `oto.ini` (Shift-JIS or UTF-8), works out what each alias actually
//! covers, decodes every recording once to measure level, noise floor and
//! pitch, and reports coverage per phoneme with an honest verdict.
//!
//! The same alias table can then be cut into one file per unit — the shape a
//! trainer (NNSVS, DiffSinger, or NEUTRON's own) wants: `wav/` + `lab/`.

use eframe::egui::{self, Color32};
use encoding_rs::SHIFT_JIS;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Analysis rate for level/noise/pitch: 8 kHz is plenty for f0 in 60–500 Hz.
const PROBE_RATE: u32 = 8_000;
/// 128 ms window, 100 ms hop.
const WIN: usize = 1024;
const HOP: usize = 800;
/// Phonemes a Japanese singing voice is expected to have.
const REQUIRED: &[&str] = &[
    "a", "i", "u", "e", "o", "n", "k", "g", "s", "sh", "z", "j", "t", "ch", "ts", "d", "h", "b",
    "p", "m", "y", "r", "w", "f", "v",
];

/// One `oto.ini` line: which file, which alias, and where the unit sits.
/// The five numbers are the UTAU columns: offset, consonant, cutoff,
/// preutterance and overlap (all milliseconds).
#[derive(Clone, Debug)]
pub struct Entry {
    pub wav: String,
    pub alias: String,
    /// ms from the start of the file to the unit (oto column 2)
    pub left: f64,
    /// consonant length in ms (oto column 3); 0 for vowel-only units
    pub consonant: f64,
    /// oto column 4: below zero is the length used from `left`, above zero
    /// is the length cut off the end of the file
    pub cutoff: f64,
    /// ms of consonant before the vowel (oto column 5)
    pub preutter: f64,
    /// ms the unit overlaps the note before it (oto column 6)
    pub overlap: f64,
}

impl Entry {
    /// End of the part of the file the unit uses, in ms. This is the UTAU rule:
    /// a negative cutoff gives the span from the offset, a positive one cuts
    /// that many ms off the end of the file.
    pub fn end_ms(&self, file_ms: f64) -> f64 {
        let end = if self.cutoff < 0.0 {
            self.left - self.cutoff
        } else {
            file_ms - self.cutoff
        };
        end.clamp(0.0, file_ms)
    }
}

pub fn parse_oto(text: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let Some((file, rest)) = line.split_once('=') else {
            continue;
        };
        let mut f = rest.split(',');
        let alias = f.next().unwrap_or("").trim().to_string();
        if alias.is_empty() {
            continue;
        }
        let num = |v: Option<&str>, d: f64| {
            v.map(|s| s.trim().parse::<f64>().unwrap_or(d))
                .unwrap_or(d)
        };
        out.push(Entry {
            wav: file.trim().to_string(),
            alias,
            left: num(f.next(), 0.0),
            consonant: num(f.next(), 0.0),
            cutoff: num(f.next(), 0.0),
            preutter: num(f.next(), 0.0),
            overlap: num(f.next(), 0.0),
        });
    }
    out
}

/// `oto.ini` is Shift-JIS in essentially every UTAU bank, but UTF-8 ones exist.
pub fn read_oto_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => SHIFT_JIS.decode(bytes).0.into_owned(),
    }
}

fn find_oto(dir: &Path) -> Option<PathBuf> {
    if let Ok(rd) = std::fs::read_dir(dir) {
        let mut sub = Vec::new();
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() && p.file_name().map(|n| n.eq_ignore_ascii_case("oto.ini")) == Some(true) {
                return Some(p);
            }
            if p.is_dir() {
                sub.push(p);
            }
        }
        for s in sub {
            if let Some(p) = find_oto(&s) {
                return Some(p);
            }
        }
    }
    None
}

const KANA: &[(&str, &str)] = &[
    ("あ", "a"), ("い", "i"), ("う", "u"), ("え", "e"), ("お", "o"),
    ("か", "ka"), ("き", "ki"), ("く", "ku"), ("け", "ke"), ("こ", "ko"),
    ("が", "ga"), ("ぎ", "gi"), ("ぐ", "gu"), ("げ", "ge"), ("ご", "go"),
    ("さ", "sa"), ("し", "shi"), ("す", "su"), ("せ", "se"), ("そ", "so"),
    ("ざ", "za"), ("じ", "ji"), ("ず", "zu"), ("ぜ", "ze"), ("ぞ", "zo"),
    ("た", "ta"), ("ち", "chi"), ("つ", "tsu"), ("て", "te"), ("と", "to"),
    ("だ", "da"), ("ぢ", "ji"), ("づ", "zu"), ("で", "de"), ("ど", "do"),
    ("な", "na"), ("に", "ni"), ("ぬ", "nu"), ("ね", "ne"), ("の", "no"),
    ("は", "ha"), ("ひ", "hi"), ("ふ", "fu"), ("へ", "he"), ("ほ", "ho"),
    ("ば", "ba"), ("び", "bi"), ("ぶ", "bu"), ("べ", "be"), ("ぼ", "bo"),
    ("ぱ", "pa"), ("ぴ", "pi"), ("ぷ", "pu"), ("ぺ", "pe"), ("ぽ", "po"),
    ("ま", "ma"), ("み", "mi"), ("む", "mu"), ("め", "me"), ("も", "mo"),
    ("や", "ya"), ("ゆ", "yu"), ("よ", "yo"),
    ("ら", "ra"), ("り", "ri"), ("る", "ru"), ("れ", "re"), ("ろ", "ro"),
    ("わ", "wa"), ("を", "wo"), ("ん", "n"), ("ゔ", "vu"),
    ("うぃ", "wi"), ("うぇ", "we"), ("うぉ", "wo"), ("いぇ", "ye"),
    ("ふぁ", "fa"), ("ふぃ", "fi"), ("ふぇ", "fe"), ("ふぉ", "fo"),
    ("てぃ", "ti"), ("でぃ", "di"), ("とぅ", "tu"), ("どぅ", "du"),
    ("つぁ", "tsa"), ("つぃ", "tsi"), ("つぇ", "tse"), ("つぉ", "tso"),
    ("すぃ", "si"), ("ずぃ", "zi"), ("しぇ", "she"), ("じぇ", "je"), ("ちぇ", "che"),
];

fn is_kana(c: char) -> bool {
    matches!(c as u32, 0x3041..=0x309F | 0x30A1..=0x30FF)
}

/// The mora an alias sings: the text after the last space, in romaji.
///
/// `"- あ"` and `"a か"` both give a mora; `"か"` alone gives `ka`. Unknown
/// kana are dropped rather than guessed at.
pub fn mora_of(alias: &str) -> String {
    let target = alias.rsplit(' ').next().unwrap_or(alias).trim();
    let target: String = target
        .chars()
        .map(|c| match c {
            '\u{30A1}'..='\u{30F6}' => char::from_u32(c as u32 - 0x60).unwrap_or(c),
            _ => c,
        })
        .collect();
    if !target.chars().any(is_kana) {
        return target.to_lowercase();
    }
    let chars: Vec<char> = target.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let base = chars[i].to_string();
        let small = chars.get(i + 1).copied();
        let base_romaji = KANA
            .iter()
            .find(|(k, _)| k.chars().count() == 1 && *k == base)
            .map(|(_, r)| *r);
        match (base_romaji, small) {
            (Some(b), Some(s)) if matches!(s, 'ゃ' | 'ゅ' | 'ょ') => {
                let vowel = match s {
                    'ゃ' => "a",
                    'ゅ' => "u",
                    _ => "o",
                };
                let onset = &b[..b.len() - 1];
                let onset = if matches!(base.as_str(), "し" | "じ" | "ち") {
                    onset.to_string()
                } else {
                    format!("{onset}y")
                };
                out.push_str(&onset);
                out.push_str(vowel);
                i += 2;
            }
            (Some(b), Some(s)) if matches!(s, 'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ') => {
                let vowel = match s {
                    'ぁ' => "a",
                    'ぃ' => "i",
                    'ぅ' => "u",
                    'ぇ' => "e",
                    _ => "o",
                };
                out.push_str(&b[..b.len() - 1]);
                out.push_str(vowel);
                i += 2;
            }
            (Some(b), _) => {
                out.push_str(b);
                i += 1;
            }
            (None, _) => i += 1,
        }
    }
    out
}

/// Onset and vowel of a mora: `"kya"` is (`ky`, `a`), `"n"` is (`n`, —).
pub fn phones_of(mora: &str) -> (Option<String>, Option<char>) {
    let m: String = mora
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_lowercase();
    if m.is_empty() {
        return (None, None);
    }
    if m == "n" {
        return (Some("n".into()), None);
    }
    let vowel = m.chars().last().filter(|c| "aiueo".contains(*c));
    let onset: String = m.chars().take_while(|c| !"aiueo".contains(*c)).collect();
    (Some(onset).filter(|s| !s.is_empty()), vowel)
}

pub struct Record {
    pub secs: f64,
    pub rate: u32,
    pub channels: u16,
    pub peak_db: f32,
    pub clipped: f64,
    /// level in the gaps between units; `None` when the file has no quiet stretches
    pub noise_db: Option<f32>,
    pub f0: Option<f32>,
}

/// One decode pass per file: peak, clipping, noise floor and median f0.
pub fn measure(path: &Path, header: (f64, u32, u16)) -> Option<Record> {
    let (secs, rate, channels) = header;
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-ac", "1", "-ar", &PROBE_RATE.to_string(), "-f", "f32le", "-"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let bytes = &out.stdout;
    let mut x = Vec::with_capacity(bytes.len() / 4);
    for c in bytes.chunks_exact(4) {
        x.push(f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
    }
    if x.is_empty() {
        return None;
    }
    let peak = x.iter().fold(0.0f32, |a, v| a.max(v.abs()));
    let clipped = x.iter().filter(|v| v.abs() > 0.999).count() as f64 / x.len() as f64;
    let mut levels: Vec<f32> = Vec::new();
    let mut f0s: Vec<f32> = Vec::new();
    let voiced_floor = (peak * 0.03).max(1e-6);
    let mut i = 0;
    while i + WIN <= x.len() {
        let w = &x[i..i + WIN];
        let rms = (w.iter().map(|v| v * v).sum::<f32>() / WIN as f32).sqrt();
        levels.push(rms);
        if rms > voiced_floor {
            if let Some(f) = f0_of(w, PROBE_RATE) {
                f0s.push(f);
            }
        }
        i += HOP;
    }
    // Room tone lives 40 dB below the loud frames; hard-gated UTAU banks have
    // nothing there at all, which is worth saying rather than measuring as 0.
    let mut sorted = levels.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let loud = if sorted.is_empty() {
        0.0
    } else {
        sorted[(sorted.len() * 9 / 10).min(sorted.len() - 1)]
    };
    let mut quiet: Vec<f32> = levels.iter().copied().filter(|v| *v < loud * 0.01).collect();
    let noise = if !quiet.is_empty() && quiet.len() * 20 >= levels.len() {
        quiet.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        Some(20.0 * quiet[quiet.len() / 2].max(1e-9).log10())
    } else {
        None
    };
    f0s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    Some(Record {
        secs,
        rate,
        channels,
        peak_db: 20.0 * peak.max(1e-6).log10(),
        clipped,
        noise_db: noise,
        f0: f0s.get(f0s.len() / 2).copied(),
    })
}

/// Normalised autocorrelation over 60–500 Hz; `None` when the window is noisy.
pub fn f0_of(w: &[f32], rate: u32) -> Option<f32> {
    let min_lag = (rate as f32 / 500.0) as usize;
    let max_lag = (rate as f32 / 60.0) as usize;
    let n = w.len() - max_lag;
    if n < 256 {
        return None;
    }
    let e0: f32 = w[..n].iter().map(|v| v * v).sum();
    if e0 <= 1e-9 {
        return None;
    }
    let mut curve: Vec<(f32, usize)> = Vec::with_capacity(max_lag - min_lag);
    for lag in min_lag..max_lag {
        let mut xy = 0.0;
        let mut e1 = 0.0;
        for i in 0..n {
            let a = w[i];
            let b = w[i + lag];
            xy += a * b;
            e1 += b * b;
        }
        curve.push((xy / (e0 * e1).sqrt().max(1e-9), lag));
    }
    let best = curve.iter().fold(0.0f32, |a, &(r, _)| a.max(r));
    if best < 0.55 {
        return None;
    }
    // An octave-down error correlates just as well at twice the lag, so take the
    // shortest local maximum that is nearly as good as the best one.
    for i in 0..curve.len() {
        let (r, lag) = curve[i];
        let prev = curve.get(i.wrapping_sub(1)).map(|x| x.0).unwrap_or(0.0);
        let next = curve.get(i + 1).map(|x| x.0).unwrap_or(0.0);
        if r >= 0.88 * best && r >= prev && r >= next {
            // Parabolic fit through the three points around the peak: the lag
            // grid alone rounds 208 Hz at 8 kHz to 210.5, about 20 cents sharp.
            let denom = prev - 2.0 * r + next;
            let shift = if denom.abs() > 1e-9 {
                (0.5 * (prev - next) / denom).clamp(-0.5, 0.5)
            } else {
                0.0
            };
            return Some(rate as f32 / (lag as f32 + shift));
        }
    }
    None
}

fn note_name(hz: f32) -> String {
    const NAMES: &[&str] = &["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    if hz <= 0.0 {
        return "—".into();
    }
    let midi = 69.0 + 12.0 * (hz / 440.0).log2();
    let idx = midi.round() as i32;
    format!(
        "{}·{}",
        NAMES[((idx % 12 + 12) % 12) as usize],
        idx / 12 - 1
    )
}

pub struct Report {
    pub text: String,
    /// enough to train on, as opposed to enough for a demo
    pub trainable: bool,
    pub minutes: f64,
    pub spread_st: f32,
}

/// The whole bank: files, aliases, coverage, pitch, level — plus a verdict.
pub fn audit(dir: &Path) -> Result<Report, String> {
    let oto = find_oto(dir).ok_or_else(|| format!("no oto.ini under {}", dir.display()))?;
    let bank_dir = oto.parent().unwrap_or(dir).to_path_buf();
    let bytes = std::fs::read(&oto).map_err(|e| e.to_string())?;
    let entries = parse_oto(&read_oto_text(&bytes));
    if entries.is_empty() {
        return Err("oto.ini has no usable aliases".into());
    }

    let mut files: Vec<PathBuf> = std::fs::read_dir(&bank_dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("wav"))
                == Some(true)
        })
        .collect();
    files.sort();
    if files.is_empty() {
        return Err(format!("no .wav files in {}", bank_dir.display()));
    }

    let mut headers: std::collections::HashMap<String, (f64, u32, u16)> = Default::default();
    for f in &files {
        if let Some(name) = f.file_name().map(|n| n.to_string_lossy().to_string()) {
            if let Some(h) = header(f) {
                headers.insert(name, h);
            }
        }
    }

    // Level, noise and pitch, one decode per file.
    let mut recs: Vec<Record> = Vec::new();
    for f in &files {
        let name = f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let Some(&h) = headers.get(&name) else {
            continue;
        };
        if let Some(r) = measure(f, h) {
            recs.push(r);
        }
    }
    if recs.is_empty() {
        return Err("could not read any recording (is ffmpeg installed?)".into());
    }

    let total_secs: f64 = recs.iter().map(|r| r.secs).sum();
    // Aliases in a VCV bank overlap heavily (every alias of one file covers part
    // of the same recording), so count each file's covered region once.
    let mut spans: std::collections::HashMap<&str, Vec<(f64, f64)>> = Default::default();
    for e in &entries {
        let Some(&(d, _, _)) = headers.get(&e.wav) else {
            continue;
        };
        let a = (e.left / 1000.0).clamp(0.0, d);
        let b = (e.end_ms(d * 1000.0) / 1000.0).clamp(0.0, d);
        if b > a {
            spans.entry(e.wav.as_str()).or_default().push((a, b));
        }
    }
    let mut labelled = 0.0;
    for (_, mut v) in spans {
        v.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let (mut lo, mut hi) = v[0];
        for (a, b) in v.into_iter().skip(1) {
            if a > hi {
                labelled += hi - lo;
                lo = a;
                hi = b;
            } else {
                hi = hi.max(b);
            }
        }
        labelled += hi - lo;
    }

    let mut units: std::collections::HashMap<String, usize> = Default::default();
    let mut onsets: std::collections::HashMap<String, usize> = Default::default();
    let mut vowels: std::collections::HashMap<String, usize> = Default::default();
    for e in &entries {
        let mora = mora_of(&e.alias);
        if mora.is_empty() {
            continue;
        }
        *units.entry(mora.clone()).or_default() += 1;
        let (onset, vowel) = phones_of(&mora);
        if let Some(o) = onset {
            *onsets.entry(o).or_default() += 1;
        }
        if let Some(v) = vowel {
            *vowels.entry(v.to_string()).or_default() += 1;
        }
    }
    let mut takes: Vec<usize> = units.values().copied().collect();
    takes.sort_unstable();
    let median_takes = takes.get(takes.len() / 2).copied().unwrap_or(0);

    let mut f0s: Vec<f32> = recs.iter().filter_map(|r| r.f0).collect();
    f0s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    // Percentiles rather than min/max: a couple of misframed files must not
    // masquerade as pitch range.
    let pct = |p: usize| -> f32 {
        if f0s.is_empty() {
            0.0
        } else {
            f0s[(f0s.len() * p / 100).min(f0s.len() - 1)]
        }
    };
    let (f_min, f_med, f_max) = (pct(10), pct(50), pct(90));
    let spread_st = if f_min > 0.0 {
        12.0 * (f_max / f_min).log2()
    } else {
        0.0
    };

    let rate = recs[0].rate;
    let channels = recs[0].channels;
    let peak_db = recs.iter().fold(-120.0f32, |a, r| a.max(r.peak_db));
    let mut noise: Option<f32> = None;
    for r in &recs {
        if let Some(n) = r.noise_db {
            noise = Some(noise.map_or(n, |m: f32| m.max(n)));
        }
    }
    let gaps = match noise {
        Some(db) if db > -95.0 => format!("{db:.0} dBFS room tone"),
        Some(_) => "digital silence (hard-gated)".to_string(),
        None => "no quiet stretches to measure".to_string(),
    };
    let clipped = if recs.iter().any(|r| r.clipped > 0.0) { "yes" } else { "none" };

    let mut present: Vec<&str> = Vec::new();
    let mut missing: Vec<&str> = Vec::new();
    for p in REQUIRED {
        let hit = match *p {
            "a" | "i" | "u" | "e" | "o" => vowels.contains_key(*p),
            _ => onsets.contains_key(*p),
        };
        if hit {
            present.push(p);
        } else {
            missing.push(p);
        }
    }

    let minutes = labelled / 60.0;
    let mut verdict = String::new();
    verdict.push_str(if minutes < 5.0 {
        "Not enough to train a voice: under five minutes of labelled audio can \
         overfit a model to a buzz. Enough to prove the pipeline end to end, and \
         to hear where it breaks — nothing more."
    } else if minutes < 20.0 {
        "Enough for a test, not for a voicebank. A small model trained on this \
         will be intelligible on the phonemes it has seen and smeared everywhere \
         else (breaths, joins, long vowels)."
    } else if minutes < 60.0 {
        "Enough for a usable single-pitch model: expect clear vowels, soft \
         consonants, and a narrow, somewhat synthetic timbre."
    } else {
        "Comfortable: a model trained on this much clean audio can hold its own \
         against small commercial voicebanks."
    });
    if f_min > 0.0 && spread_st < 1.5 {
        verdict.push_str(
            " All recordings sit at one pitch, so pitch range, vibrato and \
             dynamics have to be generated rather than learned: expect a flat, \
             steady voice and artefacts at the extremes of the range.",
        );
    } else if spread_st >= 1.5 {
        verdict.push_str(&format!(
            " Recordings span {:.1} semitones, which gives the model real pitch \
             variety to learn from.",
            spread_st
        ));
    }
    if median_takes < 3 {
        verdict.push_str(" Fewer than three takes of some units: those will be unstable.");
    }

    let mut text = String::new();
    text.push_str(&format!(
        "{}\n{}\n\n",
        bank_dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
        bank_dir.display()
    ));
    text.push_str(&format!(
        "audio      {} file(s) · {:.1} min · {} kHz {}\n",
        recs.len(),
        total_secs / 60.0,
        rate as f32 / 1000.0,
        if channels == 1 { "mono" } else { "stereo" }
    ));
    text.push_str(&format!(
        "usable     {:.1} min covered by oto.ini (overlapping aliases counted once)\n",
        labelled / 60.0
    ));
    text.push_str(&format!(
        "aliases    {} · {} unit(s) · {} take(s) of each\n",
        entries.len(),
        units.len(),
        median_takes
    ));
    text.push_str(&format!(
        "phones     {} of {} present{}\n",
        present.len(),
        REQUIRED.len(),
        if missing.is_empty() {
            String::new()
        } else {
            format!(" · missing: {}", missing.join(" "))
        }
    ));
    text.push_str(&format!(
        "level      {:+.1} dBFS peak · clipped: {clipped} · gaps: {gaps}\n",
        peak_db
    ));
    if f_med > 0.0 {
        text.push_str(&format!(
            "pitch      {} ({:.1} Hz) median · 10–90% {:.1}–{:.1} Hz · spread {:.1} st\n",
            note_name(f_med),
            f_med,
            f_min,
            f_max,
            spread_st
        ));
    } else {
        text.push_str("pitch      no stable pitch found (silence, or unpitched recordings)\n");
    }
    text.push_str(&format!("\nverdict    {verdict}\n"));

    Ok(Report {
        text,
        trainable: minutes >= 20.0,
        minutes,
        spread_st,
    })
}

fn header(path: &Path) -> Option<(f64, u32, u16)> {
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
    let (mut rate, mut channels, mut secs) = (0u32, 0u16, 0.0f64);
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
    (rate > 0 && secs > 0.0).then_some((secs, rate, channels.max(1)))
}

fn slug(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' })
        .collect();
    let t = out.trim_matches('_').to_string();
    if t.is_empty() {
        "unit".into()
    } else {
        t
    }
}

/// Cut one file per alias, with a `lab/` line per unit and `metadata.csv`.
pub fn slice_bank(dir: &Path, out: &Path) -> Result<String, String> {
    let oto = find_oto(dir).ok_or_else(|| format!("no oto.ini under {}", dir.display()))?;
    let bank_dir = oto.parent().unwrap_or(dir).to_path_buf();
    let entries = parse_oto(&read_oto_text(&std::fs::read(&oto).map_err(|e| e.to_string())?));
    let wav_dir = out.join("wav");
    let lab_dir = out.join("lab");
    std::fs::create_dir_all(&wav_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&lab_dir).map_err(|e| e.to_string())?;

    let mut meta = String::from("name,mora,audio\n");
    let mut headers: std::collections::HashMap<String, f64> = Default::default();
    let mut written = 0usize;
    let mut skipped = 0usize;
    let mut why: Vec<String> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let src = bank_dir.join(&e.wav);
        if !headers.contains_key(&e.wav) {
            let d = header(&src).map(|h| h.0).unwrap_or(0.0);
            headers.insert(e.wav.clone(), d);
        }
        let dur = headers[&e.wav];
        let start = (e.left / 1000.0).clamp(0.0, dur);
        let len = (e.end_ms(dur * 1000.0) / 1000.0 - start).max(0.0);
        if dur <= 0.0 || len < 0.05 {
            skipped += 1;
            if why.len() < 3 {
                why.push(format!("{}: {dur:.2}s long, {len:.2}s usable", e.wav));
            }
            continue;
        }
        let mora = mora_of(&e.alias);
        let name = format!(
            "{}__{:04}",
            slug(e.wav.trim_end_matches(".wav").trim_end_matches(".WAV")),
            i
        );
        let dst = wav_dir.join(format!("{name}.wav"));
        let run = Command::new("ffmpeg")
            .args(["-v", "error", "-y"])
            .args(["-ss", &format!("{start:.3}"), "-t", &format!("{len:.3}")])
            .arg("-i")
            .arg(&src)
            .args(["-ac", "1", "-ar", "48000"])
            .arg(&dst)
            .stdin(Stdio::null())
            .output();
        let ok = run.as_ref().map(|o| o.status.success()).unwrap_or(false);
        if !ok {
            skipped += 1;
            if why.len() < 3 {
                let msg = match &run {
                    Ok(o) => String::from_utf8_lossy(&o.stderr).trim().to_string(),
                    Err(e) => e.to_string(),
                };
                why.push(format!("{}: {msg}", e.wav));
            }
            continue;
        }
        let _ = std::fs::write(lab_dir.join(format!("{name}.lab")), format!("{mora}\n"));
        meta.push_str(&format!("{name},{mora},wav/{name}.wav\n"));
        written += 1;
    }
    std::fs::write(out.join("metadata.csv"), meta).map_err(|e| e.to_string())?;
    let mut msg = format!(
        "{written} unit(s) sliced to {} ({skipped} unusable alias(es) skipped)",
        wav_dir.display()
    );
    if !why.is_empty() {
        msg.push_str(&format!(" — {}", why.join("; ")));
    }
    Ok(msg)
}

// ---------------------------------------------------------------- the window

enum Msg {
    Report(Report),
    Done(String),
    Failed(String),
}

/// The "Voicebank" window: audit a bank, then optionally slice it into units.
pub struct Bank {
    pub open: bool,
    dir: PathBuf,
    out: PathBuf,
    report: Option<Report>,
    status: String,
    busy: bool,
    rx: Option<std::sync::mpsc::Receiver<Msg>>,
}

impl Bank {
    pub fn new(dir: PathBuf, out: PathBuf) -> Self {
        Bank {
            open: false,
            dir,
            out,
            report: None,
            status: "choose a voicebank folder (the one with oto.ini)".into(),
            busy: false,
            rx: None,
        }
    }

    fn pump(&mut self, ctx: &egui::Context) {
        let mut msgs = Vec::new();
        if let Some(rx) = &self.rx {
            while let Ok(m) = rx.try_recv() {
                msgs.push(m);
            }
        }
        for m in msgs {
            match m {
                Msg::Report(r) => self.report = Some(r),
                Msg::Done(s) => {
                    self.status = s;
                    self.busy = false;
                    self.rx = None;
                }
                Msg::Failed(e) => {
                    self.status = format!("failed: {e}");
                    self.busy = false;
                    self.rx = None;
                }
            }
        }
        if self.busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }
    }

    fn run_audit(&mut self) {
        let dir = self.dir.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.rx = Some(rx);
        self.busy = true;
        self.report = None;
        self.status = "reading the bank (one decode pass per file)…".into();
        std::thread::spawn(move || match audit(&dir) {
            Ok(r) => {
                let _ = tx.send(Msg::Report(r));
                let _ = tx.send(Msg::Done("audit complete".into()));
            }
            Err(e) => {
                let _ = tx.send(Msg::Failed(e));
            }
        });
    }

    fn run_slice(&mut self) {
        let (dir, out) = (self.dir.clone(), self.out.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        self.rx = Some(rx);
        self.busy = true;
        self.status = "slicing units…".into();
        std::thread::spawn(move || match slice_bank(&dir, &out) {
            Ok(s) => {
                let _ = tx.send(Msg::Done(s));
            }
            Err(e) => {
                let _ = tx.send(Msg::Failed(e));
            }
        });
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        self.pump(ctx);
        if !self.open {
            return;
        }
        let mut open = self.open;
        egui::Window::new("Voicebank")
            .open(&mut open)
            .default_width(760.0)
            .resizable(true)
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new(
                        "Measure what a voicebank actually contains before training on it: \
                         minutes, phoneme coverage, level, noise floor and pitch range.",
                    )
                    .size(11.0)
                    .weak(),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let mut dir = self.dir.to_string_lossy().to_string();
                    if ui
                        .add(egui::TextEdit::singleline(&mut dir).desired_width(430.0))
                        .changed()
                    {
                        self.dir = PathBuf::from(dir);
                    }
                    if ui.button("choose…").clicked() {
                        if let Some(d) = pick_dir("Pick the voicebank folder") {
                            self.dir = d;
                        }
                    }
                    if ui
                        .add_enabled(!self.busy, egui::Button::new("Audit"))
                        .on_hover_text("duration, phoneme coverage, pitch range, noise and a verdict")
                        .clicked()
                    {
                        self.run_audit();
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("units go to");
                    let mut out = self.out.to_string_lossy().to_string();
                    if ui
                        .add(egui::TextEdit::singleline(&mut out).desired_width(430.0))
                        .changed()
                    {
                        self.out = PathBuf::from(out);
                    }
                    if ui.button("choose…").clicked() {
                        if let Some(d) = pick_dir("Where should the sliced units go?") {
                            self.out = d;
                        }
                    }
                    if ui
                        .add_enabled(!self.busy, egui::Button::new("Slice into units"))
                        .on_hover_text("one wav + lab per alias, plus metadata.csv")
                        .clicked()
                    {
                        self.run_slice();
                    }
                });
                ui.add_space(6.0);

                if let Some(r) = &self.report {
                    ui.label(
                        egui::RichText::new(if r.trainable {
                            format!("enough to train on — {:.1} min, {:.1} st of pitch", r.minutes, r.spread_st)
                        } else {
                            format!("enough for a test only — {:.1} min, {:.1} st of pitch", r.minutes, r.spread_st)
                        })
                        .size(11.0)
                        .color(if r.trainable {
                            Color32::from_rgb(120, 190, 130)
                        } else {
                            Color32::from_rgb(220, 180, 100)
                        }),
                    );
                    egui::ScrollArea::vertical()
                        .max_height(360.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new(&r.text).monospace().size(12.0));
                        });
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if self.busy {
                        ui.spinner();
                    }
                    ui.label(egui::RichText::new(&self.status).size(11.0).weak());
                });
            });
        self.open = open;
    }
}

fn pick_dir(title: &str) -> Option<PathBuf> {
    crate::files::pick_dir(title)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OTO: &str = "_a_u_e_i_a_a.wav=- あ,338,100,3442,12,0\r\n_a_u_e_i_a_a.wav=a う,532,400,-600,300,100\r\n_ka_ku.wav=ka,100.5,250,0,0,0\r\n";

    #[test]
    fn oto_lines_keep_the_span() {
        let e = parse_oto(OTO);
        assert_eq!(e.len(), 3);
        assert_eq!(e[0].alias, "- あ");
        assert_eq!(e[0].wav, "_a_u_e_i_a_a.wav");
        assert!((e[1].left - 532.0).abs() < 0.01);
        assert!((e[2].left - 100.5).abs() < 0.01);
        assert!((e[1].consonant - 400.0).abs() < 0.01);
        assert!((e[1].cutoff + 600.0).abs() < 0.01);
        assert!((e[1].preutter - 300.0).abs() < 0.01);
        assert!((e[1].overlap - 100.0).abs() < 0.01);
    }

    #[test]
    fn pitch_reading_is_not_rounded_to_the_lag_grid() {
        // 208 Hz at 8 kHz has a lag of 38.46 samples: the nearest whole lag is
        // 22 cents off, so the peak has to be interpolated.
        let rate = 8000u32;
        let x: Vec<f32> = (0..4096)
            .map(|i| (std::f32::consts::TAU * 208.0 * i as f32 / rate as f32).sin())
            .collect();
        let f = f0_of(&x, rate).unwrap();
        let cents = 1200.0 * (f / 208.0).log2();
        assert!(
            cents.abs() < 3.0,
            "208 Hz read as {f:.2} Hz ({cents:+.1} cents)"
        );
    }

    #[test]
    fn oto_cutoff_ends_the_unit() {
        // negative cutoff: length from the offset; positive: cut from the file end
        let e = parse_oto("_a.wav=- あ,338,100,3442,12,0\n_a.wav=a う,532,400,-600,300,100\n");
        assert!((e[0].end_ms(3968.0) - 526.0).abs() < 0.01);
        assert!((e[1].end_ms(3968.0) - 1132.0).abs() < 0.01);
    }

    #[test]
    fn aliases_become_morae() {
        assert_eq!(mora_of("- あ"), "a");
        assert_eq!(mora_of("a か"), "ka");
        assert_eq!(mora_of("か"), "ka");
        assert_eq!(mora_of("きゃ"), "kya");
        assert_eq!(mora_of("しゃ"), "sha");
        assert_eq!(mora_of("にゃ"), "nya");
        assert_eq!(mora_of("てぃ"), "ti");
        assert_eq!(mora_of("ふぁ"), "fa");
        assert_eq!(mora_of("ツ"), "tsu");
        assert_eq!(mora_of("ん"), "n");
        assert_eq!(mora_of("u ka"), "ka");
        // ゔ (ヴ) is the /v/ of foreign words: ヴァ ヴィ ヴ ヴェ ヴォ
        assert_eq!(mora_of("ゔ"), "vu");
        assert_eq!(mora_of("ヴ"), "vu");
        assert_eq!(mora_of("ヴァ"), "va");
        assert_eq!(mora_of("ヴィ"), "vi");
        assert_eq!(mora_of("ヴェ"), "ve");
        assert_eq!(mora_of("ヴォ"), "vo");
    }

    #[test]
    fn morae_split_into_phones() {
        assert_eq!(phones_of("kya"), (Some("ky".into()), Some('a')));
        assert_eq!(phones_of("a"), (None, Some('a')));
        assert_eq!(phones_of("n"), (Some("n".into()), None));
        assert_eq!(phones_of("sho"), (Some("sh".into()), Some('o')));
        assert_eq!(phones_of("tsu"), (Some("ts".into()), Some('u')));
    }

    #[test]
    fn shift_jis_is_read() {
        let bytes = [0x5f, 0x61, 0x2e, 0x77, 0x61, 0x76, 0x3d, 0x2d, 0x20, 0x82, 0xa0];
        let text = read_oto_text(&bytes);
        assert!(text.contains('あ'));
        assert_eq!(mora_of(text.split_once('=').unwrap().1), "a");
    }

    #[test]
    fn note_names_round_out() {
        assert_eq!(note_name(440.0), "A·4");
        assert_eq!(note_name(261.63), "C·4");
    }
}
