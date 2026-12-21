//! Concatenative singing from a unit bank: one recorded unit per mora, shifted
//! from the pitch it was actually sung at to the pitch the score asks for.
//!
//! The bank is read the way UTAU and OpenUtau read it: `oto.ini` offset,
//! consonant, cutoff, preutterance and overlap, and VCV aliases that pick their
//! context from the note before. This is not NEUTRINO's neural engine and does
//! not need a trained model.

use crate::audio;
use crate::bank;
use crate::model::Note;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};

pub const RATE: u32 = 48_000;
/// Rate a bank without `units.csv` is read at to measure pitch. Halved to
/// 8 kHz before analysis, which is plenty for 60–500 Hz and loads a whole bank
/// in a blink instead of half a minute.
const PITCH_RATE: u32 = 16_000;

#[derive(Clone, Debug)]
pub struct Unit {
    pub path: PathBuf,
    pub alias: String,
    /// the mora this unit covers (`a か` and `か` both give `か`)
    pub mora: String,
    /// frequency the unit was sung at, from `units.csv` or measured
    pub f0: f32,
    /// ms from the start of the file to the unit (`oto.ini` column 2)
    pub offset: f64,
    /// consonant length in ms (column 3)
    pub consonant: f64,
    /// column 4: below zero is the length used from the offset, above zero is
    /// the length cut off the end of the file
    pub cutoff: f64,
    /// ms of consonant before the vowel (column 5)
    pub preutter: f64,
    /// ms the unit overlaps the note before it (column 6)
    pub overlap: f64,
}

/// A bank is `oto.ini` + a folder of wavs + optional `units.csv` (source pitch).
pub struct Bank {
    pub dir: PathBuf,
    pub units: Vec<Unit>,
    /// true when the bank had no `units.csv` and the pitch was measured here
    pub measured: bool,
    /// normalised oto alias -> unit indices
    by_alias: HashMap<String, Vec<usize>>,
    cache: HashMap<PathBuf, Rc<Vec<f32>>>,
}

/// Case and spacing of an oto alias: `a  か` and `a　か` are the same alias.
fn alias_key(alias: &str) -> String {
    alias
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn is_kana(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF)
}

pub fn find_oto(dir: &Path) -> Option<PathBuf> {
    let direct = dir.join("oto.ini");
    if direct.is_file() {
        return Some(direct);
    }
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() {
            if let Some(f) = find_oto(&p) {
                return Some(f);
            }
        }
    }
    None
}

/// Pitch of one recorded mora: the sample from its `oto.ini` offset is halved
/// to 8 kHz and f0 is read around the middle, where the vowel is sustained.
/// Results are kept for the life of the process (keyed by file, size, mtime
/// and offset): the live preview reloads the bank on every edit, and a
/// 200-file UTAU bank must not be decoded again for one changed note.
fn measure_unit_pitch(path: &Path, offset: f64) -> Option<f32> {
    let meta = std::fs::metadata(path).ok();
    let mtime = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let key = (
        path.to_path_buf(),
        mtime,
        len,
        (offset.max(0.0) * 1000.0).round() as i64,
    );
    static CACHE: OnceLock<Mutex<HashMap<(PathBuf, u64, u64, i64), Option<f32>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(v) = cache.lock().unwrap().get(&key) {
        return *v;
    }
    let v = measure_unit_pitch_uncached(path, offset);
    cache.lock().unwrap().insert(key, v);
    v
}

fn measure_unit_pitch_uncached(path: &Path, offset: f64) -> Option<f32> {
    let v = audio::read_wav_mono(path, PITCH_RATE)?;
    let a = ((offset.max(0.0) / 1000.0) * PITCH_RATE as f64) as usize;
    let rest: &[f32] = if a < v.len() / 2 { &v[a..] } else { &v[..] };
    if rest.len() < 1024 {
        return None;
    }
    let dec = |s: &[f32]| -> Vec<f32> {
        s.chunks_exact(2).map(|c| 0.5 * (c[0] + c[1])).collect()
    };
    let mid = rest.len() / 2;
    let lo = mid.saturating_sub(4096);
    let hi = (mid + 4096).min(rest.len());
    let tail = dec(&rest[lo..hi]);
    bank::f0_of(&tail, PITCH_RATE / 2).or_else(|| bank::f0_of(&dec(rest), PITCH_RATE / 2))
}

impl Bank {
    pub fn load(dir: &Path) -> Result<Self, String> {
        let oto_path = find_oto(dir).ok_or_else(|| format!("no oto.ini in {}", dir.display()))?;
        let base = oto_path.parent().unwrap_or(dir).to_path_buf();
        let bytes = std::fs::read(&oto_path).map_err(|e| e.to_string())?;
        let entries = bank::parse_oto(&bank::read_oto_text(&bytes));
        if entries.is_empty() {
            return Err(format!("{} has no aliases", oto_path.display()));
        }

        // Source pitch: `units.csv` (file,alias,f0,key,src) where the bank
        // builder measured it. A plain UTAU bank has no such file, but every
        // sample is one recorded mora, so the vowel in it is the pitch the bank
        // was sung at — measure that instead of refusing the bank.
        let csv = base.join("units.csv");
        let mut f0s: HashMap<(String, String), f32> = HashMap::new();
        if let Ok(txt) = std::fs::read_to_string(&csv) {
            for line in txt.lines().skip(1) {
                let f: Vec<&str> = line.split(',').collect();
                if f.len() < 3 {
                    continue;
                }
                if let Ok(v) = f[2].trim().parse::<f32>() {
                    f0s.insert((f[0].trim().to_string(), f[1].trim().to_string()), v);
                }
            }
        }

        struct Raw {
            wav: String,
            alias: String,
            offset: f64,
            consonant: f64,
            cutoff: f64,
            preutter: f64,
            overlap: f64,
            f0: Option<f32>,
        }
        let mut raw: Vec<Raw> = Vec::new();
        let mut per_file: HashMap<String, Option<f32>> = HashMap::new();
        for e in entries {
            if !base.join(&e.wav).is_file() {
                continue;
            }
            let f0 = f0s
                .get(&(e.wav.clone(), e.alias.clone()))
                .copied()
                .or_else(|| {
                    f0s.iter()
                        .find(|((file, _), _)| *file == e.wav)
                        .map(|(_, v)| *v)
                })
                .or_else(|| {
                    *per_file
                        .entry(e.wav.clone())
                        .or_insert_with(|| measure_unit_pitch(&base.join(&e.wav), e.left))
                })
                .filter(|v| (60.0..=1200.0).contains(v));
            raw.push(Raw {
                wav: e.wav,
                alias: e.alias,
                offset: e.left,
                consonant: e.consonant,
                cutoff: e.cutoff,
                preutter: e.preutter,
                overlap: e.overlap,
                f0,
            });
        }
        // A few samples can be unvoiced or too short to read; give those the
        // bank's median pitch rather than dropping them.
        let mut known: Vec<f32> = raw.iter().filter_map(|r| r.f0).collect();
        known.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let median = known.get(known.len() / 2).copied();
        let measured = f0s.is_empty();
        let mut units = Vec::new();
        for r in raw {
            let Some(f0) = r.f0.or(median) else { continue };
            units.push(Unit {
                mora: bank::mora_of(&r.alias),
                path: base.join(&r.wav),
                alias: r.alias,
                f0,
                offset: r.offset,
                consonant: r.consonant,
                cutoff: r.cutoff,
                preutter: r.preutter,
                overlap: r.overlap,
            });
        }
        if units.is_empty() {
            return Err(format!("no usable units in {}", base.display()));
        }
        let mut by_alias: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, u) in units.iter().enumerate() {
            by_alias.entry(alias_key(&u.alias)).or_default().push(i);
        }
        Ok(Bank {
            dir: base,
            units,
            measured,
            by_alias,
            cache: HashMap::new(),
        })
    }

    /// Decoded samples of one wav at RATE, kept for the whole render.
    fn wav(&mut self, path: &Path) -> Option<Rc<Vec<f32>>> {
        if let Some(v) = self.cache.get(path) {
            return Some(v.clone());
        }
        let v = Rc::new(audio::read_wav_mono(path, RATE)?);
        self.cache.insert(path.to_path_buf(), v.clone());
        Some(v)
    }

    /// Unit among `indices` whose source pitch is nearest `hz` (log scale).
    fn nearest(&self, indices: &[usize], hz: f32) -> Option<usize> {
        indices.iter().copied().min_by(|&a, &b| {
            let da = (self.units[a].f0.max(1.0) / hz.max(1.0)).log2().abs();
            let db = (self.units[b].f0.max(1.0) / hz.max(1.0)).log2().abs();
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
    }

    /// Unit for a note: the UTAU alias for its context (`a か` after an `a`,
    /// `- か` at the start, `か` for a CV bank), nearest source pitch among
    /// that alias's takes.
    fn pick(&self, target: &str, mora: &str, prev_vowel: Option<char>, hz: f32) -> Option<usize> {
        for cand in alias_candidates(target, prev_vowel) {
            if let Some(list) = self.by_alias.get(&alias_key(&cand)) {
                if let Some(i) = self.nearest(list, hz) {
                    return Some(i);
                }
            }
        }
        // last resort: a unit that sings this mora under another spelling
        let list: Vec<usize> = self
            .units
            .iter()
            .enumerate()
            .filter(|(_, u)| u.mora == mora)
            .map(|(i, _)| i)
            .collect();
        self.nearest(&list, hz)
    }
}

/// What a note's lyric looks like to the bank: the alias text (kana when the
/// lyric is kana) and its romaji mora.
pub(crate) fn note_words(lyric: &str) -> (String, String) {
    let s = lyric.trim();
    let m = bank::mora_of(s);
    let mora = if m.is_empty() { s.to_lowercase() } else { m };
    let target = if s.chars().any(is_kana) { s.to_string() } else { mora.clone() };
    (target, mora)
}

/// The vowel a mora leaves for the next note in a VCV bank.
pub(crate) fn vowel_of(mora: &str) -> Option<char> {
    match mora.chars().last()? {
        c @ ('a' | 'i' | 'u' | 'e' | 'o') => Some(c),
        'n' => Some('n'),
        _ => None,
    }
}

/// oto aliases to try for a note, in UTAU VCV phonemizer order.
pub(crate) fn alias_candidates(target: &str, prev_vowel: Option<char>) -> Vec<String> {
    match prev_vowel {
        Some(v) => vec![
            format!("{v} {target}"),
            format!("* {target}"),
            target.to_string(),
            format!("- {target}"),
        ],
        None => vec![format!("- {target}"), target.to_string()],
    }
}

/// One planned phone: the unit, the note it sings, and the UTAU timing.
#[derive(Clone, Debug)]
pub struct Phone {
    /// index into the notes handed to `plan`
    pub note: usize,
    pub unit: usize,
    /// note start from the start of the phrase, seconds
    pub start_s: f64,
    /// 5-point envelope relative to the note start: (ms, gain %)
    pub envelope: [(f64, f64); 5],
    /// resampler inputs, ms
    pub offset_ms: f64,
    pub consonant: f64,
    pub cutoff: f64,
    /// ms from the note start back to the first sample of the resampled unit
    pub pitch_leading: f64,
    /// length to synthesize, ms (before the 50 ms resampler rounding)
    pub dur_required: f64,
}

/// Match notes to units and work out UTAU / OpenUtau timing for each.
/// `notes` must be sorted by start; unsingable notes are skipped and listed.
pub(crate) fn plan(bank: &Bank, notes: &[&Note], spb: f64, transpose: i32) -> (Vec<Phone>, Vec<String>) {
    let mut missing: Vec<String> = Vec::new();
    let mut picked: Vec<(usize, usize)> = Vec::new(); // (note index, unit index)
    let mut prev_vowel: Option<char> = None;
    let mut prev_end_s: Option<f64> = None;
    for (ni, n) in notes.iter().enumerate() {
        let (target, mora) = note_words(&n.lyric);
        if mora.is_empty() {
            continue;
        }
        // VCV context only exists while the previous note still sounds: after a
        // rest, UTAU and OpenUtau start again from the "- X" alias. Keeping the
        // old vowel there sang the previous phrase's vowel before the consonant.
        if let Some(end_s) = prev_end_s {
            if (n.start * spb - end_s) * 1000.0 > 0.01 {
                prev_vowel = None;
            }
        }
        let hz = 440.0 * 2f32.powf(((n.pitch + transpose) as f32 - 69.0) / 12.0);
        match bank.pick(&target, &mora, prev_vowel, hz) {
            Some(ui) => {
                picked.push((ni, ui));
                prev_vowel = vowel_of(&mora);
                prev_end_s = Some((n.start + n.dur) * spb);
            }
            None => {
                if !missing.contains(&mora) {
                    missing.push(mora);
                }
                prev_vowel = None;
                prev_end_s = None;
            }
        }
    }

    // how long each phone sounds: until the next sung note starts, or its own end
    let mut dur_ms: Vec<f64> = Vec::with_capacity(picked.len());
    let mut start_s: Vec<f64> = Vec::with_capacity(picked.len());
    for (k, &(ni, _)) in picked.iter().enumerate() {
        let n = notes[ni];
        let s = n.start * spb;
        let e = (n.start + n.dur) * spb;
        let end = match picked.get(k + 1) {
            Some(&(nj, _)) => e.min(notes[nj].start * spb),
            None => e,
        };
        start_s.push(s);
        dur_ms.push(((end - s) * 1000.0).max(1.0));
    }

    struct T {
        preutter: f64,
        overlap: f64,
        tail_intrude: f64,
        tail_overlap: f64,
        overlapped: bool,
    }
    let mut ts: Vec<T> = Vec::with_capacity(picked.len());
    for k in 0..picked.len() {
        let u = &bank.units[picked[k].1];
        let mut auto_pre = u.preutter.max(0.0);
        let mut auto_ov = u.overlap;
        let mut t = T {
            preutter: auto_pre,
            overlap: auto_ov,
            tail_intrude: 0.0,
            tail_overlap: 0.0,
            overlapped: false,
        };
        if k > 0 {
            let prev_dur = dur_ms[k - 1];
            let gap = (start_s[k] - (start_s[k - 1] + prev_dur / 1000.0)) * 1000.0;
            let mut adjacent = false;
            let mut max_pre = auto_pre;
            if gap <= 0.01 {
                adjacent = true;
                if auto_ov > 0.0 && auto_pre - auto_ov > prev_dur * 0.5 {
                    max_pre = prev_dur * 0.5 / (auto_pre - auto_ov) * auto_pre;
                }
                max_pre = max_pre.min(prev_dur);
                if ts[k - 1].preutter < 5.0 {
                    max_pre = max_pre.min(prev_dur + ts[k - 1].preutter - 5.0);
                }
            } else if gap < auto_pre {
                max_pre = gap.max(0.0);
            }
            if auto_pre > max_pre {
                let ratio = if auto_pre > 0.0 { max_pre / auto_pre } else { 0.0 };
                auto_pre = max_pre;
                auto_ov *= ratio;
            }
            if auto_ov < 0.0 {
                auto_ov = auto_ov.max((35.0 - prev_dur + auto_pre).min(0.0));
            }
            t.preutter = auto_pre.max(0.0);
            t.overlap = auto_ov;
            if prev_dur - t.preutter < 5.0 {
                t.overlap = t.overlap.max(5.0 - (prev_dur - t.preutter));
            }
            let prev = &mut ts[k - 1];
            prev.tail_intrude = if adjacent { t.preutter.max(t.preutter - t.overlap) } else { 0.0 };
            prev.tail_overlap = if adjacent { t.overlap.max(0.0) } else { 0.0 };
            prev.overlapped = adjacent && t.overlap > 0.0;
        }
        ts.push(t);
    }

    let mut phones = Vec::with_capacity(picked.len());
    for k in 0..picked.len() {
        let (ni, ui) = picked[k];
        let u = &bank.units[ui];
        let t = &ts[k];
        let next_overlapped = ts.get(k + 1).map_or(false, |n| n.overlapped);
        let fade_in = if t.overlapped { t.overlap } else { 5.0 };
        let fade_out = if next_overlapped { t.tail_overlap } else { 35.0 };
        let p0x = -t.preutter;
        let p1x = (p0x + 5.0).max(p0x + fade_in);
        let p2x = p1x.max(0.0);
        let p4x = dur_ms[k] - t.tail_intrude + t.tail_overlap;
        let p3x = p2x.max(p4x - fade_out);
        let envelope = [
            (p0x, 0.0),
            (p1x, 100.0),
            (p2x, 100.0),
            (p3x, 100.0),
            (p4x, 0.0),
        ];

        // UTAU resampler geometry (OpenUtau's ResamplerItem with velocity 100)
        let leading_ms = t.preutter;
        let mut pulled = ((leading_ms - u.preutter) * 1000.0).round() / 1000.0;
        pulled = pulled.clamp(0.0, u.offset.max(0.0));
        let offset_ms = u.offset - pulled;
        let pitch_leading = u.preutter + pulled;
        let skip_over = (pitch_leading - leading_ms).max(0.0);
        let consonant = u.consonant + pulled;
        let cutoff = if u.cutoff < 0.0 { u.cutoff - pulled } else { u.cutoff };
        let dur_corr = t.preutter - t.tail_intrude + t.tail_overlap;
        let dur_required = (dur_ms[k] + dur_corr + skip_over).max(consonant);
        phones.push(Phone {
            note: ni,
            unit: ui,
            start_s: start_s[k],
            envelope,
            offset_ms,
            consonant,
            cutoff,
            pitch_leading,
            dur_required,
        });
    }
    (phones, missing)
}

/// Gain of a 5-point envelope at `ms` from its first point, 0..1.
pub(crate) fn env_gain(env: &[(f64, f64); 5], ms: f64) -> f64 {
    if ms <= env[0].0 {
        return env[0].1 / 100.0;
    }
    for w in env.windows(2) {
        let (x0, y0) = w[0];
        let (x1, y1) = w[1];
        if ms <= x1 {
            if x1 <= x0 {
                return (y0 / 100.0).clamp(0.0, 2.0);
            }
            let g = y0 + (y1 - y0) * (ms - x0) / (x1 - x0);
            return (g / 100.0).clamp(0.0, 2.0);
        }
    }
    (env[4].1 / 100.0).clamp(0.0, 2.0)
}

/// Pitch marks and local pitch of one recorded unit region (from `oto.ini`
/// offset to cutoff). Kept for the life of the process, keyed by file, size,
/// mtime, region and fallback pitch: the live preview reloads the bank on
/// every edit.
struct Analysis {
    /// sample positions of glottal marks in the region, ascending
    marks: Vec<u32>,
    /// source period in samples at each mark
    periods: Vec<f32>,
    /// centres (region samples) of voiced analysis frames and their f0
    voiced: Vec<(f32, f32)>,
}

impl Analysis {
    /// Nearest glottal mark to a region sample position, and its period.
    fn at(&self, pos: f64) -> (usize, f32) {
        let i = self.marks.partition_point(|&m| (m as f64) < pos);
        let j = if i == 0 {
            0
        } else if i >= self.marks.len() {
            self.marks.len() - 1
        } else if pos - self.marks[i - 1] as f64 <= self.marks[i] as f64 - pos {
            i - 1
        } else {
            i
        };
        (self.marks[j] as usize, self.periods[j])
    }

    fn is_voiced(&self, pos: f64) -> bool {
        if self.voiced.is_empty() {
            return false;
        }
        let pos = pos as f32;
        let i = self.voiced.partition_point(|&(c, _)| c < pos);
        let near = if i == 0 {
            self.voiced[0].0
        } else if i >= self.voiced.len() {
            self.voiced[self.voiced.len() - 1].0
        } else if pos - self.voiced[i - 1].0 <= self.voiced[i].0 - pos {
            self.voiced[i - 1].0
        } else {
            self.voiced[i].0
        };
        (near - pos).abs() <= RATE as f32 * 0.015
    }
}

fn analyse_unit(
    path: &Path,
    mtime: u64,
    len: u64,
    a: usize,
    b: usize,
    src: &[f32],
    fallback: f32,
) -> Arc<Analysis> {
    type Key = (PathBuf, u64, u64, usize, usize, u32);
    static CACHE: OnceLock<Mutex<HashMap<Key, Arc<Analysis>>>> = OnceLock::new();
    // the fallback only matters for a region with no voiced frame, but it is
    // part of the result, so the cache key carries it as well
    let fkey = (if (55.0..=520.0).contains(&fallback) {
        fallback
    } else {
        200.0
    } * 10.0) as u32;
    let key = (path.to_path_buf(), mtime, len, a, b, fkey);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(v) = cache.lock().unwrap().get(&key) {
        return v.clone();
    }
    let v = Arc::new(analyse_uncached(src, fallback));
    cache.lock().unwrap().insert(key, v.clone());
    v
}

/// Read the local pitch of a recorded region and place a glottal mark on each
/// source period (the mark follows the waveform, so grains stay in phase).
fn analyse_uncached(src: &[f32], fallback: f32) -> Analysis {
    let n = src.len();
    let fallback = if (55.0..=520.0).contains(&fallback) {
        fallback
    } else {
        200.0
    };
    // local f0 every 10 ms on a 12 kHz copy; averaging four samples low-passes
    const ARATE: u32 = RATE / 4;
    const HOP: usize = 120;
    const WINN: usize = 480;
    let d: Vec<f32> = src
        .chunks_exact(4)
        .map(|c| 0.25 * (c[0] + c[1] + c[2] + c[3]))
        .collect();
    let mut voiced: Vec<(f32, f32)> = Vec::new();
    let mut s = 0usize;
    while s + WINN <= d.len() {
        if let Some(f) = bank::f0_of(&d[s..s + WINN], ARATE) {
            if (55.0..=520.0).contains(&f) {
                voiced.push((((s + WINN / 2) * 4) as f32, f));
            }
        }
        s += HOP;
    }
    // a frame an octave off its neighbours is an analysis slip, not a voice
    if voiced.len() >= 3 {
        let orig = voiced.clone();
        for k in 0..orig.len() {
            let lo = k.saturating_sub(1);
            let hi = (k + 2).min(orig.len());
            let mut near: Vec<f32> = orig[lo..hi].iter().map(|v| v.1).collect();
            near.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let med = near[near.len() / 2];
            if orig[k].1 > med * 1.18 || orig[k].1 < med / 1.18 {
                voiced[k].1 = med;
            }
        }
    }
    let f0_at = |pos: f32| -> f32 {
        if voiced.is_empty() {
            return fallback;
        }
        let i = voiced.partition_point(|&(c, _)| c < pos);
        if i == 0 {
            return voiced[0].1;
        }
        if i >= voiced.len() {
            return voiced[voiced.len() - 1].1;
        }
        let (c0, f0) = voiced[i - 1];
        let (c1, f1) = voiced[i];
        if c1 <= c0 {
            return f0;
        }
        let t = ((pos - c0) / (c1 - c0)).clamp(0.0, 1.0);
        f0 + (f1 - f0) * t
    };
    let is_voiced = |pos: f32| -> bool {
        if voiced.is_empty() {
            return false;
        }
        let i = voiced.partition_point(|&(c, _)| c < pos);
        let near = if i == 0 {
            voiced[0].0
        } else if i >= voiced.len() {
            voiced[voiced.len() - 1].0
        } else if pos - voiced[i - 1].0 <= voiced[i].0 - pos {
            voiced[i - 1].0
        } else {
            voiced[i].0
        };
        (near - pos).abs() <= RATE as f32 * 0.015
    };

    let mut marks: Vec<u32> = Vec::new();
    let mut periods: Vec<f32> = Vec::new();
    if n > 0 {
        let p0 = (RATE as f32 / f0_at(0.0)).clamp(16.0, 960.0);
        let span = (p0 as usize).clamp(1, n);
        // start on the strongest peak of the first source period
        let mut m = 0usize;
        let mut best = f32::MIN;
        for (i, &v) in src[..span].iter().enumerate() {
            if v > best {
                best = v;
                m = i;
            }
        }
        while m < n && marks.len() < 20_000 {
            let period = (RATE as f32 / f0_at(m as f32).clamp(55.0, 520.0)).clamp(16.0, 960.0);
            marks.push(m as u32);
            periods.push(period);
            let pred = m as f32 + period;
            if pred >= n as f32 {
                break;
            }
            let next = if is_voiced(m as f32) && n > period as usize + 2 {
                // keep the mark on the same point of the waveform: match the
                // period around this mark against positions near the prediction
                let w = (period.round() as usize).clamp(8, n);
                let halfw = w / 2;
                let tmpl = m.saturating_sub(halfw).min(n - w);
                let off = m - tmpl;
                // candidate windows are searched by their start so that the
                // matched mark (window start + off) lands near the prediction
                let c0 = pred.round() as i64 - off as i64;
                let quarter = (period * 0.25).round() as i64;
                let lo = (c0 - quarter).max(0);
                let hi = (c0 + quarter).min((n - w) as i64);
                if lo > hi {
                    pred.round() as usize
                } else {
                    let mut e_t = 0.0f32;
                    for &v in &src[tmpl..tmpl + w] {
                        e_t += v * v;
                    }
                    let mut best_c = lo;
                    let mut best_s = f32::MIN;
                    for c in lo..=hi {
                        let base = c as usize;
                        let (mut dot, mut e_c) = (0.0f32, 0.0f32);
                        for i in 0..w {
                            let b = src[base + i];
                            dot += src[tmpl + i] * b;
                            e_c += b * b;
                        }
                        let score = dot / (e_t * e_c).sqrt().max(1e-9);
                        if score > best_s {
                            best_s = score;
                            best_c = c;
                        }
                    }
                    best_c as usize + off
                }
            } else {
                pred.round() as usize
            };
            let next = next.max(m + 1).min(n - 1);
            if next <= m {
                break;
            }
            m = next;
        }
    }
    Analysis {
        marks,
        periods,
        voiced,
    }
}

/// TD-PSOLA render of one unit with Worldline's time map: the consonant part
/// plays at its recorded speed, the vowel part is only slowed down (stretched)
/// so it ends with the unit, and the pitch follows the score while the grains
/// keep the recorded formants. Voiced grains are placed at the target period
/// around source glottal marks; unvoiced stretches are read straight from the
/// recording so a consonant does not turn into a buzzy repeated grain.
fn psola_phone(
    src: &[f32],
    an: &Analysis,
    want: usize,
    cons_ms: f64,
    hz_at: &dyn Fn(f64) -> f64,
) -> Vec<f32> {
    if want == 0 || src.is_empty() || an.marks.is_empty() {
        return Vec::new();
    }
    let rate = RATE as f64;
    let src_len_ms = src.len() as f64 * 1000.0 / rate;
    let dst_len_ms = want as f64 * 1000.0 / rate;
    let cons = cons_ms.clamp(0.0, src_len_ms);
    let src_vowel = src_len_ms - cons;
    let dst_vowel = (dst_len_ms - cons).max(0.0);
    let vowel_speed = if dst_vowel > 0.0 {
        (src_vowel / dst_vowel).clamp(0.01, 1.0)
    } else {
        1.0
    };
    let map_src = |t_ms: f64| -> f64 {
        let s_ms = if t_ms < cons {
            t_ms
        } else {
            cons + (t_ms - cons) * vowel_speed
        };
        (s_ms.clamp(0.0, src_len_ms) * 0.001 * rate).min((src.len() - 1) as f64)
    };
    let hz = |t_ms: f64| -> f64 { hz_at(t_ms.max(0.0)).clamp(30.0, 1600.0) };

    // one grain per target period, plus grains before zero so sample 0 is covered
    let dt0 = 1000.0 / hz(0.0);
    let mut centers: Vec<f64> = Vec::new();
    let mut back: Vec<f64> = Vec::new();
    let mut t = 0.0f64;
    let (_, p_first) = an.at(map_src(0.0));
    let half_first = p_first as f64 / rate * 1000.0;
    while back.len() < 32 {
        t -= dt0;
        if t + half_first <= 0.0 {
            break;
        }
        back.push(t);
    }
    back.reverse();
    centers.extend(back);
    let limit_ms = (want as f64 + rate / 30.0) * 1000.0 / rate;
    let mut t = 0.0f64;
    while t <= limit_ms && centers.len() < 200_000 {
        centers.push(t);
        let dt = 1000.0 / hz(t);
        if !(dt.is_finite() && dt > 0.0) {
            break;
        }
        t += dt;
    }

    let mut acc = vec![0.0f32; want];
    let mut norm = vec![0.0f32; want];
    for &c_ms in &centers {
        let c = (c_ms * 0.001 * rate).round() as i64;
        let (m, p_src) = an.at(map_src(c_ms.max(0.0)));
        let m = m as i64;
        let p_out = (rate / hz(c_ms)) as f32;
        let half = ((p_src.max(p_out)).round() as i64).clamp(4, 4096);
        let lo = (c - half).max(0);
        let hi = (c + half).min(want as i64 - 1);
        if lo > hi {
            continue;
        }
        let hf = half as f32;
        for o in lo..=hi {
            let d = o - c;
            let w = 0.5 + 0.5 * (std::f32::consts::PI * (d as f32 / hf)).cos();
            let si = m + d;
            if si < 0 || si as usize >= src.len() {
                continue;
            }
            acc[o as usize] += src[si as usize] * w;
            norm[o as usize] += w;
        }
    }
    // The consonant region is mapped 1:1, so its unvoiced stretches (the noisy
    // part of a consonant) are read straight from the recording: repeating
    // noise grains at the sung pitch would turn an "s" or "k" into a buzz.
    // Everything else, including the whole vowel region and its tail, uses the
    // pitch-synchronous grains — reading the slowed vowel raw would drag its
    // pitch down into subsonic rumble at the end of the note.
    let mut grain = vec![0.0f32; want];
    for (i, g) in grain.iter_mut().enumerate() {
        let t_ms = i as f64 * 1000.0 / rate;
        *g = if t_ms >= cons || an.is_voiced(map_src(t_ms)) {
            1.0
        } else {
            0.0
        };
    }
    let sm = (RATE as usize * 6 / 1000).max(1);
    let mut pref = vec![0.0f32; want + 1];
    for i in 0..want {
        pref[i + 1] = pref[i] + grain[i];
    }
    let mut out = vec![0.0f32; want];
    let last = src.len() - 1;
    for i in 0..want {
        let t_ms = i as f64 * 1000.0 / rate;
        let raw = src[i.min(last)];
        let g = if norm[i] > 1e-3 {
            acc[i] / norm[i]
        } else if t_ms >= cons {
            0.0
        } else {
            raw
        };
        // once the vowel region starts, never let the raw read leak back in
        let wv = if t_ms >= cons {
            1.0
        } else {
            let lo = i.saturating_sub(sm / 2);
            let hi = (i + sm / 2 + 1).min(want);
            (pref[hi] - pref[lo]) / (hi - lo) as f32
        };
        out[i] = raw + (g - raw) * wv;
    }
    out
}

/// Pitch-bend audio that something else rendered — a NEUTRINO library sings its
/// own flat pitch — so a drawn curve is heard there as well. Each note's own
/// slice of `buf` is re-pitched in short, crossfaded grains read at the curve's
/// ratio, so the note keeps its length and position while the pitch inside it
/// follows the line.
pub fn bend_rendered(buf: &mut [f32], notes: &[Note], spb: f64, rate: u32) {
    if spb <= 0.0 {
        return;
    }
    for n in notes {
        if !n.has_curve() || n.dur <= 0.0 {
            continue;
        }
        let a = (n.start * spb * rate as f64).round().max(0.0) as usize;
        let z = (((n.start + n.dur) * spb * rate as f64).round().max(0.0) as usize).min(buf.len());
        if a >= buf.len() || z <= a {
            continue;
        }
        bend_slice(&mut buf[a..z], n, rate, None);
    }
}

/// Bend one already-rendered note in place: `seg` is the note's own audio, and
/// the curve is read over its whole length. Grains are pitch-synchronous when
/// the sung pitch is known (`hz`) and each one is slid to match the tail already
/// written, so the note keeps its length and position while its pitch follows the
/// line without the buzz a blind crossfade leaves behind.
pub fn bend_slice(seg: &mut [f32], note: &Note, rate: u32, hz: Option<f32>) {
    if !note.has_curve() {
        return;
    }
    let want = seg.len();
    // three periods of the sung pitch: a grain then holds whole glottal cycles,
    // so overlapping grains add in phase instead of fighting each other
    let period = match hz {
        Some(f) if f > 25.0 => (rate as f32 / f).clamp(4.0, rate as f32 / 25.0),
        _ => rate as f32 / 200.0,
    };
    let g = ((3.0 * period) as usize).max(24);
    let hop = (period as usize).max(1);
    if want < g * 2 {
        return;
    }
    let win: Vec<f32> = (0..g)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / g as f32).cos())
        .collect();
    let src: Vec<f32> = seg.to_vec();
    let read = |p: f64| -> f32 {
        let i0 = p.floor();
        let frac = (p - i0) as f32;
        let k = i0.clamp(0.0, (want - 1) as f64) as usize;
        let k1 = (k + 1).min(want - 1);
        src[k] + (src[k1] - src[k]) * frac
    };
    let mut acc = vec![0.0f32; want];
    let mut norm = vec![0.0f32; want];
    let search = hop; // one period either way
    let overlap = hop.min(g / 2);
    let mut o = 0usize;
    while o < want {
        // read the grain around its own centre, faster or slower as the curve
        // asks at that moment: the grain keeps its place, its pitch moves
        let t = ((o as f32 + g as f32 / 2.0) / want as f32).min(1.0);
        let secs = want as f64 / rate as f64;
        let r = 2f64.powf(note.pitch_at(t, secs) as f64 / 12.0);
        let mut centre = o as f64 + g as f64 / 2.0;
        // take the grain that continues the tail already written: matching it
        // keeps the waveform continuous through the overlap, which is what
        // separates a sung bend from a buzzy one
        if o > 0 {
            let (mut best, mut best_score) = (0i64, f32::MIN);
            let mut d = -(search as i64);
            while d <= search as i64 {
                let (mut num, mut den) = (0.0f32, 1e-9f32);
                let mut i = 0;
                while i < overlap && o + i < want {
                    let v = read(centre + d as f64 + (i as f64 - g as f64 / 2.0) * r);
                    num += v * acc[o + i];
                    den += v * v;
                    i += 2;
                }
                let score = num / den.sqrt();
                if score > best_score {
                    best_score = score;
                    best = d;
                }
                d += 1;
            }
            centre += best as f64;
        }
        for i in 0..g {
            if o + i >= want {
                break;
            }
            let v = read(centre + (i as f64 - g as f64 / 2.0) * r);
            acc[o + i] += v * win[i];
            norm[o + i] += win[i];
        }
        o += hop;
    }
    // a short blend at both ends keeps the seam with the next note clean
    let secs = want as f64 / rate as f64;
    let vib = note.vibrato.filter(|v| v.volume_link != 0.0);
    let fade = ((rate as usize / 400).max(1)).min(want / 2);
    for i in 0..want {
        let bent = if norm[i] > 1e-6 {
            acc[i] / norm[i]
        } else {
            src[i]
        };
        // Volume link moves the level with the same wave, so the vibrato is
        // heard as a swell as well as a swing
        let vol = match vib {
            Some(v) => v.volume_at(i as f32 / want as f32, v.period / (secs * 1000.0) as f32),
            None => 1.0,
        };
        let edge = if i < fade {
            i as f32 / fade as f32
        } else if i + fade >= want {
            (want - i) as f32 / fade as f32
        } else {
            1.0
        };
        seg[i] = (seg[i] * (1.0 - edge) + bent * edge) * vol;
    }
}

/// Move the f0 contour a neural engine reported along with the bent audio, so
/// the line the roll draws matches what is heard. Frames are 10 ms.
pub fn bend_f0(f0: &mut [f32], notes: &[Note], spb: f64) {
    if spb <= 0.0 {
        return;
    }
    for n in notes {
        if !n.has_curve() || n.dur <= 0.0 {
            continue;
        }
        let a = (n.start * spb * 100.0).floor().max(0.0) as usize;
        let z = (((n.start + n.dur) * spb * 100.0).ceil().max(0.0) as usize).min(f0.len());
        for (j, v) in f0.iter_mut().enumerate().take(z).skip(a) {
            if *v <= 0.0 {
                continue;
            }
            let t = (((j as f64 * 0.01) / spb - n.start) / n.dur);
            let t = t.clamp(0.0, 1.0) as f32;
            *v *= 2f32.powf(n.pitch_at(t, n.dur * spb) / 12.0);
        }
    }
}

pub struct Sung {
    pub wav: PathBuf,
    pub notes: usize,
    pub missing: Vec<String>,
    pub max_shift: f32,
}

/// Shared end of a unit-bank render: leave a little room, normalise the peak to
/// 0.89 and write the wav.
pub(crate) fn finish_mix(
    mut buf: Vec<f32>,
    sung: usize,
    missing: Vec<String>,
    max_shift: f32,
    out: &Path,
) -> Result<Sung, String> {
    buf.resize(buf.len() + RATE as usize / 4, 0.0);
    let peak = buf.iter().fold(0.0f32, |a, v| a.max(v.abs()));
    if peak > 0.0 {
        let g = 0.89 / peak;
        for v in buf.iter_mut() {
            *v *= g;
        }
    }
    if let Some(p) = out.parent() {
        std::fs::create_dir_all(p).ok();
    }
    audio::write_wav(out, &buf, RATE)?;
    Ok(Sung {
        wav: out.to_path_buf(),
        notes: sung,
        missing,
        max_shift,
    })
}

/// Sing `notes` (beats, `transpose` semitones applied on top of each pitch) with
/// `bank`. Used by both the CLI and the engine, so a unit bank in models/ sings
/// exactly like a track in a project file.
pub fn sing_notes(
    bank: &mut Bank,
    notes: &[Note],
    spb: f64,
    transpose: i32,
    out: &Path,
) -> Result<Sung, String> {
    let mut refs: Vec<&Note> = notes.iter().filter(|n| !n.lyric.trim().is_empty()).collect();
    refs.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));

    let (phones, missing) = plan(bank, &refs, spb, transpose);
    let mut buf: Vec<f32> = Vec::new();
    let mut sung = 0usize;
    let mut max_shift = 0.0f32;

    for (pi, p) in phones.iter().enumerate() {
        let n = refs[p.note];
        let unit = bank.units[p.unit].clone();
        let Some(wav) = bank.wav(&unit.path) else { continue };
        let file_ms = wav.len() as f64 / RATE as f64 * 1000.0;
        let a = (((p.offset_ms.max(0.0) / 1000.0) * RATE as f64) as usize).min(wav.len());
        let end_ms = if p.cutoff < 0.0 {
            p.offset_ms - p.cutoff
        } else {
            file_ms - p.cutoff
        };
        let b = (((end_ms.clamp(0.0, file_ms) / 1000.0) * RATE as f64) as usize)
            .min(wav.len())
            .max(a);
        if b <= a + 64 {
            continue;
        }
        let src = &wav[a..b];
        let hz = 440.0 * 2f32.powf(((n.pitch + transpose) as f32 - 69.0) / 12.0);
        max_shift = max_shift.max((hz / unit.f0).log2().abs() * 12.0);
        let want = ((p.dur_required / 1000.0) * RATE as f64).max(1.0) as usize;
        let meta = std::fs::metadata(&unit.path).ok();
        let mtime = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let flen = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let an = analyse_unit(&unit.path, mtime, flen, a, b, src, unit.f0);
        // Target pitch over the whole unit: the VCV lead (the previous vowel
        // before the consonant) keeps the previous note's pitch, the note's
        // own bends and vibrato act from the note start, and the tail holds
        // the last value. Without this the lead would jump to this note's
        // pitch early and two pitches would sound over each other.
        let cur_len_s = n.dur * spb;
        let cur_start_s = p.start_s;
        let body_start_s = cur_start_s - p.pitch_leading / 1000.0;
        let prev_touch = if pi > 0 {
            let q = &phones[pi - 1];
            let qn = refs[q.note];
            let q_len_s = qn.dur * spb;
            if ((qn.start + qn.dur - n.start) * spb).abs() < 0.005 && q.start_s < p.start_s - 1e-4 {
                Some((qn, q.start_s, q_len_s))
            } else {
                None
            }
        } else {
            None
        };
        let hz_at = |t_ms: f64| -> f64 {
            let t_s = body_start_s + t_ms / 1000.0;
            let semis: f32 = if t_s < cur_start_s - 1e-4 {
                match prev_touch {
                    Some((qn, qs, ql)) => {
                        let pt = if ql > 0.0 {
                            ((t_s - qs) / ql).clamp(0.0, 1.0) as f32
                        } else {
                            1.0
                        };
                        (qn.pitch - n.pitch) as f32 + qn.pitch_at(pt, ql)
                    }
                    None => n.pitch_at(0.0, cur_len_s),
                }
            } else if t_s <= cur_start_s + cur_len_s + 1e-4 {
                let t = ((t_s - cur_start_s) / cur_len_s.max(1e-6)).clamp(0.0, 1.0) as f32;
                n.pitch_at(t, cur_len_s)
            } else {
                n.pitch_at(1.0, cur_len_s)
            };
            440.0 * 2f64.powf(((n.pitch + transpose) as f64 + semis as f64 - 69.0) / 12.0)
        };
        let mut body = psola_phone(src, &an, want, p.consonant, &hz_at);
        // five-point envelope, its origin shifted to the pitch-leading time
        for (i, s) in body.iter_mut().enumerate() {
            let ms = i as f64 / RATE as f64 * 1000.0 - p.pitch_leading;
            *s *= env_gain(&p.envelope, ms) as f32;
        }
        // sample 0 of the unit lands `pitch_leading` ms before the note start
        let at = ((p.start_s - p.pitch_leading / 1000.0) * RATE as f64).round() as i64;
        let first = if at < 0 { (-at) as usize } else { 0 };
        if first >= body.len() {
            sung += 1;
            continue;
        }
        let dest = at.max(0) as usize;
        let len = body.len() - first;
        if buf.len() < dest + len {
            buf.resize(dest + len, 0.0);
        }
        for i in 0..len {
            buf[dest + i] += body[first + i];
        }
        sung += 1;
    }

    if sung == 0 {
        return Err(format!(
            "no note could be sung: bank has none of the needed morae ({})",
            missing.join(" ")
        ));
    }
    finish_mix(buf, sung, missing, max_shift, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Bend, Vibrato};

    /// Upward zero crossings are a cheap pitch measure: a curve that climbs an
    /// octave must cross more often at its end than at its start.
    fn crossings(v: &[f32]) -> usize {
        v.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count()
    }

    #[test]
    fn a_drawn_curve_bends_audio_rendered_elsewhere() {
        let rate = 48_000u32;
        let f = 220.0f32;
        let mut buf: Vec<f32> = (0..rate)
            .map(|i| (2.0 * std::f32::consts::PI * f * i as f32 / rate as f32).sin())
            .collect();
        let note = Note {
            bends: vec![
                Bend { at: 0.0, semitones: 0.0 },
                Bend { at: 1.0, semitones: 12.0 },
            ],
            vibrato: None,
            start: 0.0,
            dur: 1.0,
            pitch: 57,
            lyric: "ら".into(),
        };
        bend_rendered(&mut buf, &[note], 1.0, rate);
        let q = buf.len() / 4;
        let low = crossings(&buf[..q]);
        let high = crossings(&buf[3 * q..]);
        assert!(
            high >= low + 8,
            "the end of the note must sound higher: {low} then {high}"
        );
    }

    #[test]
    fn a_vibrato_moves_the_pitch_of_a_note_with_no_drawn_curve() {
        let rate = 48_000u32;
        let f = 220.0f32;
        let mut buf: Vec<f32> = (0..rate)
            .map(|i| (2.0 * std::f32::consts::PI * f * i as f32 / rate as f32).sin())
            .collect();
        let note = Note {
            bends: Vec::new(),
            vibrato: Some(Vibrato {
                length: 100.0,
                period: 400.0,
                depth: 200.0,
                fade_in: 0.0,
                fade_out: 0.0,
                shift: 0.0,
                drift: 0.0,
                volume_link: 0.0,
            }),
            start: 0.0,
            dur: 1.0,
            pitch: 57,
            lyric: "ら".into(),
        };
        bend_slice(&mut buf, &note, rate, Some(f));
        // a two-semitone swing changes how often the wave crosses zero; the
        // windows are a quarter of a cycle so each one hears a different phase
        let win = rate as usize / 10;
        let counts: Vec<usize> = buf.chunks(win).map(crossings).collect();
        let lo = *counts.iter().min().unwrap();
        let hi = *counts.iter().max().unwrap();
        assert!(hi > lo + 3, "the pitch must swing within the note: {counts:?}");
    }

    #[test]
    fn a_note_without_a_curve_stays_flat() {
        let note = Note {
            bends: Vec::new(), vibrato: None,
            start: 0.0,
            dur: 0.1,
            pitch: 60,
            lyric: "あ".into(),
        };
        let mut out: Vec<f32> = (0..8000)
            .map(|i| (i as f32 / 8000.0 * 100.0 * std::f32::consts::TAU).sin())
            .collect();
        bend_slice(&mut out, &note, 8000, Some(200.0));
        let q = out.len() / 4;
        let (a, b) = (crossings(&out[..q]), crossings(&out[3 * q..]));
        // a sample landing exactly on zero can count on either side of a cut
        assert!(
            (a as i32 - b as i32).abs() <= 1,
            "a flat note must stay flat: {a} then {b} crossings"
        );
    }

    fn note(start: f64, lyric: &str) -> Note {
        Note {
            start,
            dur: 0.5,
            pitch: 57,
            lyric: lyric.into(),
            bends: Vec::new(),
            vibrato: None,
        }
    }

    #[test]
    fn vcv_notes_pick_their_context_alias_and_utau_timing() {
        let dir = std::env::temp_dir().join(format!("neutron-sing-vcv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sr = 48_000u32;
        let x: Vec<f32> = (0..sr)
            .map(|i| 0.4 * (std::f32::consts::TAU * 220.0 * i as f32 / sr as f32).sin())
            .collect();
        audio::write_wav(&dir.join("v.wav"), &x, sr).unwrap();
        std::fs::write(
            dir.join("oto.ini"),
            "v.wav=- あ,0,100,-400,100,20\nv.wav=- い,0,100,-400,100,20\nv.wav=a か,300,100,-400,100,20\nv.wav=i か,600,100,-400,100,20\nv.wav=- か,0,100,-400,100,20\n",
        )
        .unwrap();
        let bk = Bank::load(&dir).unwrap();
        let notes = [note(0.0, "あ"), note(0.5, "か"), note(1.0, "い"), note(1.5, "か")];
        let refs: Vec<&Note> = notes.iter().collect();
        let (phones, missing) = plan(&bk, &refs, 0.5, 0);
        assert!(missing.is_empty(), "{missing:?}");
        let aliases: Vec<&str> = phones
            .iter()
            .map(|p| bk.units[p.unit].alias.as_str())
            .collect();
        assert_eq!(aliases, ["- あ", "a か", "- い", "i か"]);
        // every note is 250 ms; the oto preutterance is 100 ms, overlap 20 ms
        let ka = &phones[1];
        assert_eq!(ka.envelope[0], (-100.0, 0.0));
        assert_eq!(ka.envelope[1], (-80.0, 100.0));
        assert_eq!(ka.envelope[2], (0.0, 100.0));
        assert_eq!(ka.envelope[3], (150.0, 100.0));
        assert_eq!(ka.envelope[4], (170.0, 0.0));
        assert!((ka.dur_required - 270.0).abs() < 0.01);
        let last = &phones[3];
        assert_eq!(last.envelope[4], (250.0, 0.0));
        assert!((last.dur_required - 350.0).abs() < 0.01);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rest_starts_the_next_phrase_without_a_vcv_lead() {
        let dir = std::env::temp_dir().join(format!("neutron-sing-rest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sr = 48_000u32;
        let x: Vec<f32> = (0..sr)
            .map(|i| 0.4 * (std::f32::consts::TAU * 220.0 * i as f32 / sr as f32).sin())
            .collect();
        audio::write_wav(&dir.join("v.wav"), &x, sr).unwrap();
        std::fs::write(
            dir.join("oto.ini"),
            "v.wav=- あ,0,100,-400,100,20\nv.wav=- か,0,100,-400,100,20\nv.wav=a か,300,100,-400,100,20\n",
        )
        .unwrap();
        let bk = Bank::load(&dir).unwrap();
        // あ, a rest, then か and a touching か
        let notes = [note(0.0, "あ"), note(1.0, "か"), note(1.5, "か")];
        let refs: Vec<&Note> = notes.iter().collect();
        let (phones, _) = plan(&bk, &refs, 0.5, 0);
        let aliases: Vec<&str> = phones
            .iter()
            .map(|p| bk.units[p.unit].alias.as_str())
            .collect();
        assert_eq!(aliases, ["- あ", "- か", "a か"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A synthetic vowel: harmonics of `f0` weighted by two formant bumps.
    fn vowel(f0: f32, secs: f32) -> Vec<f32> {
        let n = (secs * RATE as f32) as usize;
        let mut x = vec![0.0f32; n];
        for h in 1..=16 {
            let f = h as f32 * f0;
            let amp = (-((f - 700.0) / 200.0).powi(2)).exp()
                + 0.6 * (-((f - 1200.0) / 250.0).powi(2)).exp()
                + 0.03;
            for (i, v) in x.iter_mut().enumerate() {
                *v += amp
                    * (std::f32::consts::TAU * f * i as f32 / RATE as f32 + 0.3 * h as f32).sin();
            }
        }
        x
    }

    /// Hann-windowed projection of the middle third of `x` at `f`.
    fn amp_at(x: &[f32], f: f32) -> f32 {
        let a = x.len() / 3;
        let b = x.len() * 2 / 3;
        let n = (b - a) as f32;
        let (mut re, mut im) = (0.0f32, 0.0f32);
        for (k, &v) in x[a..b].iter().enumerate() {
            let w = 0.5 - 0.5 * (std::f32::consts::TAU * k as f32 / n).cos();
            let ph = std::f32::consts::TAU * f * (a + k) as f32 / RATE as f32;
            re += v * w * ph.cos();
            im += v * w * ph.sin();
        }
        (re * re + im * im).sqrt() / n
    }

    #[test]
    fn psola_moves_pitch_and_keeps_the_formants() {
        let src = vowel(200.0, 0.4);
        let an = analyse_uncached(&src, 200.0);
        assert!(!an.marks.is_empty());
        // held at the recorded length but sung at 300 Hz: pitch up a fifth
        let up = psola_phone(&src, &an, src.len(), 0.0, &|_| 300.0);
        let hz = bank::f0_of(&up, RATE).expect("voiced");
        assert!(
            (hz - 300.0).abs() < 300.0 * 0.02,
            "pitch came out {hz} Hz, want 300"
        );
        // and down to 150 Hz
        let down = psola_phone(&src, &an, src.len(), 0.0, &|_| 150.0);
        let hz = bank::f0_of(&down, RATE).expect("voiced");
        assert!(
            (hz - 150.0).abs() < 150.0 * 0.02,
            "pitch came out {hz} Hz, want 150"
        );
        // the formant bumps must stay at 700 Hz and 1200 Hz, not move with the
        // pitch: the 600 / 1200 Hz harmonic ratio of the source envelope holds
        let want_ratio = amp_at(&src, 600.0) / amp_at(&src, 1200.0);
        let got_ratio = amp_at(&up, 600.0) / amp_at(&up, 1200.0);
        assert!(
            (got_ratio / want_ratio - 1.0).abs() < 0.25,
            "formants moved: ratio {got_ratio:.2} vs source {want_ratio:.2}"
        );
    }

    #[test]
    fn psola_keeps_the_consonant_at_recorded_speed_and_length() {
        // 100 ms of an unvoiced burst then 300 ms of vowel
        let mut src = vec![0.0f32; RATE as usize / 10];
        let mut rng = 12345u32;
        for v in src.iter_mut() {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            *v = ((rng >> 8) as f32 / 8388608.0 - 1.0) * 0.5;
        }
        src.extend(vowel(200.0, 0.3));
        let an = analyse_uncached(&src, 200.0);
        let want = RATE as usize * 8 / 10;
        let out = psola_phone(&src, &an, want, 100.0, &|_| 300.0);
        assert_eq!(out.len(), want);
        // the consonant part plays 1:1: its start matches the recording
        let head = RATE as usize * 6 / 100;
        let diff: f32 = src[..head]
            .iter()
            .zip(&out[..head])
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(diff < 0.02, "consonant changed: max diff {diff}");
        // slowed vowel: it fills the rest of the unit and is sung at 300 Hz
        let tail = &out[RATE as usize * 5 / 10..RATE as usize * 7 / 10];
        let hz = bank::f0_of(tail, RATE).expect("voiced vowel");
        assert!(
            (hz - 300.0).abs() < 300.0 * 0.03,
            "vowel pitch {hz} Hz, want 300"
        );
    }

    #[test]
    fn a_long_stretched_note_keeps_its_pitch_to_the_end() {
        // 40 ms of unvoiced burst then 300 ms of vowel, stretched over 2 s
        let mut src = vec![0.0f32; RATE as usize * 4 / 100];
        let mut rng = 777u32;
        for v in src.iter_mut() {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            *v = ((rng >> 8) as f32 / 8388608.0 - 1.0) * 0.4;
        }
        src.extend(vowel(200.0, 0.3));
        let an = analyse_uncached(&src, 200.0);
        let want = RATE as usize * 2;
        let out = psola_phone(&src, &an, want, 40.0, &|_| 261.63);
        // the end of the note still sings the note, not slowed raw rumble
        let tail = &out[want - RATE as usize * 4 / 100..];
        let hz = bank::f0_of(tail, RATE).expect("voiced tail");
        assert!(
            (hz - 261.63).abs() < 261.63 * 0.05,
            "tail pitch {hz} Hz, want 261.6"
        );
    }
}
