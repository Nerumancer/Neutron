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
use std::sync::{Mutex, OnceLock};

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
    for (ni, n) in notes.iter().enumerate() {
        let (target, mora) = note_words(&n.lyric);
        if mora.is_empty() {
            continue;
        }
        let hz = 440.0 * 2f32.powf(((n.pitch + transpose) as f32 - 69.0) / 12.0);
        match bank.pick(&target, &mora, prev_vowel, hz) {
            Some(ui) => {
                picked.push((ni, ui));
                prev_vowel = vowel_of(&mora);
            }
            None => {
                if !missing.contains(&mora) {
                    missing.push(mora);
                }
                prev_vowel = None;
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

/// Linear resampling: both pitch and length scale by `ratio`.
fn shift(src: &[f32], ratio: f64) -> Vec<f32> {
    if src.is_empty() || ratio <= 0.0 {
        return Vec::new();
    }
    let n = (src.len() as f64 / ratio) as usize;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let pos = i as f64 * ratio;
        let i0 = pos.floor() as usize;
        let frac = (pos - i0 as f64) as f32;
        let a = src.get(i0).copied().unwrap_or(0.0);
        let b = src.get(i0 + 1).copied().unwrap_or(a);
        out.push(a + (b - a) * frac);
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

/// Stretch a sung vowel to `want` samples with overlap-add: grains are read from
/// the unit at a rate set by the stretch factor and crossfaded, which keeps the
/// pitch and avoids the periodic buzz of repeating one body verbatim. A note
/// longer than its unit loops the vowel tail, not the whole file (which would
/// sing the consonant again on every pass).
fn fit(v: Vec<f32>, want: usize) -> Vec<f32> {
    if want == 0 || v.is_empty() {
        return Vec::new();
    }
    if v.len() >= want {
        let mut out = v;
        out.truncate(want);
        let f = (want / 20).max(8).min(want);
        let n = out.len();
        for i in 0..f {
            out[n - f + i] *= 1.0 - i as f32 / f as f32;
        }
        return out;
    }
    let g = (RATE as usize / 33).min(v.len()).max(2); // 30 ms grains
    let hop_out = (g / 2).max(1);
    let stretch = want as f64 / v.len() as f64;
    let hop_in = ((hop_out as f64 / stretch) as usize).max(1);
    let win: Vec<f32> = (0..g)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / g as f32).cos())
        .collect();
    let loop_start = v.len() / 2;
    let loop_len = (v.len() - loop_start).max(1);
    let mut out = vec![0.0f32; want + g];
    let (mut idx, mut o) = (0usize, 0usize);
    while o < want {
        for i in 0..g {
            let mut j = idx + i;
            if j >= v.len() {
                j = loop_start + (j - loop_start) % loop_len;
            }
            out[o + i] += v[j] * win[i];
        }
        idx += hop_in;
        o += hop_out;
    }
    let mut out = out[..want].to_vec();
    let f = (want / 20).max(8).min(want);
    let n = out.len();
    for i in 0..f {
        out[n - f + i] *= 1.0 - i as f32 / f as f32;
    }
    out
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
        let ratio = hz / unit.f0;
        max_shift = max_shift.max((ratio as f32).log2().abs() * 12.0);
        let want = ((p.dur_required / 1000.0) * RATE as f64).max(1.0) as usize;
        let mut body = fit(shift(src, ratio as f64), want);
        // UTAU pitch curve over the whole unit: the VCV lead (the previous
        // vowel before the consonant) keeps the previous note's pitch, the
        // note's own bends and vibrato act from the note start, and the tail
        // holds the last value. Without this the lead would jump to this
        // note's pitch early and two pitches would sound over each other.
        let cur_len_s = n.dur * spb;
        let cur_start_s = p.start_s;
        let body_s = body.len() as f64 / RATE as f64;
        let body_start_s = cur_start_s - p.pitch_leading / 1000.0;
        let prev_touch = if pi > 0 {
            let q = &phones[pi - 1];
            let qn = refs[q.note];
            let q_len_s = qn.dur * spb;
            if ((qn.start + qn.dur - (n.start)) * spb).abs() < 0.005 && q.start_s < p.start_s - 1e-4 {
                Some((qn, q.start_s, q_len_s))
            } else {
                None
            }
        } else {
            None
        };
        let needs_curve = n.has_curve()
            || prev_touch.map_or(false, |(qn, _, ql)| {
                qn.has_curve()
                    || ((qn.pitch - n.pitch) as f32 + qn.pitch_at(1.0, ql)).abs() > 1e-4
            });
        if needs_curve && body_s > 0.0 {
            let steps = ((body_s * 100.0).ceil() as usize).clamp(2, 4000);
            let mut bends: Vec<crate::model::Bend> = Vec::with_capacity(steps + 1);
            for k in 0..=steps {
                let frac = k as f32 / steps as f32;
                let t_s = body_start_s + frac as f64 * body_s;
                let off = if t_s < cur_start_s - 1e-4 {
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
                bends.push(crate::model::Bend {
                    at: frac,
                    semitones: off,
                });
            }
            let curve_note = Note {
                start: 0.0,
                dur: 1.0,
                pitch: n.pitch,
                lyric: String::new(),
                bends,
                vibrato: None,
            };
            bend_slice(&mut body, &curve_note, RATE, Some(hz));
        }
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
}
