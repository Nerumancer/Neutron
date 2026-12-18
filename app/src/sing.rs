//! Concatenative singing from a unit bank: one recorded unit per mora, shifted
//! from the pitch it was actually sung at to the pitch the score asks for.
//!
//! This is not NEUTRINO's neural engine and does not need a trained model — it
//! answers "can this recording set sing at all?", which is the first question
//! to settle before spending hours training on it.

use crate::audio;
use crate::bank;
use crate::model::{Note, Project};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub const RATE: u32 = 48_000;

#[derive(Clone, Debug)]
pub struct Unit {
    pub path: PathBuf,
    pub alias: String,
    /// the mora this unit covers (`a か` and `か` both give `か`)
    pub mora: String,
    /// frequency the unit was sung at, from `units.csv`
    pub f0: f32,
    /// ms to skip at the front / cut from the end (`oto.ini` columns 2 and 3)
    pub left: f64,
    pub right: f64,
}

/// A bank is `oto.ini` + a folder of wavs + `units.csv` (source pitch).
pub struct Bank {
    pub dir: PathBuf,
    pub units: Vec<Unit>,
    /// true when the bank had no `units.csv` and the pitch was measured here
    pub measured: bool,
    cache: HashMap<PathBuf, Rc<Vec<f32>>>,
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

/// Pitch of one recorded mora: the sample is trimmed at its `oto.ini` offset and
/// f0 is read from the sustained vowel in its second half.
fn measure_unit_pitch(path: &Path, left: f64) -> Option<f32> {
    let mut v = audio::read_wav_mono(path, RATE)?;
    let a = ((left.max(0.0) / 1000.0) * RATE as f64) as usize;
    if a < v.len() / 2 {
        v = v[a..].to_vec();
    }
    if v.len() < 1024 {
        return None;
    }
    let tail = v[v.len() / 2..].to_vec();
    bank::f0_of(&tail, RATE).or_else(|| bank::f0_of(&v, RATE))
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
            left: f64,
            right: f64,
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
                left: e.left,
                right: e.right,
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
                left: r.left,
                right: r.right,
            });
        }
        if units.is_empty() {
            return Err(format!("no usable units in {}", base.display()));
        }
        Ok(Bank {
            dir: base,
            units,
            measured,
            cache: HashMap::new(),
        })
    }

    fn samples(&mut self, u: &Unit) -> Option<Rc<Vec<f32>>> {
        if let Some(v) = self.cache.get(&u.path) {
            return Some(v.clone());
        }
        let mut v = audio::read_wav_mono(&u.path, RATE)?;
        let a = (u.left / 1000.0 * RATE as f64) as usize;
        let b = v.len().saturating_sub((u.right / 1000.0 * RATE as f64) as usize);
        if a < b && a < v.len() {
            v = v[a..b.min(v.len())].to_vec();
        }
        let rc = Rc::new(v);
        self.cache.insert(u.path.clone(), rc.clone());
        Some(rc)
    }

    /// Best unit for `alias` nearest (in log pitch) to `hz`.
    fn pick(&self, alias: &str, hz: f32) -> Option<usize> {
        let mut best: Option<(f32, usize)> = None;
        for (i, u) in self.units.iter().enumerate() {
            if u.mora != alias {
                continue;
            }
            let d = (u.f0 / hz).log2().abs();
            if best.map_or(true, |(bd, _)| d < bd) {
                best = Some((d, i));
            }
        }
        best.map(|(_, i)| i)
    }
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
/// pitch and avoids the periodic buzz of repeating one body verbatim.
fn fit(mut v: Vec<f32>, want: usize) -> Vec<f32> {
    if want == 0 || v.is_empty() {
        return Vec::new();
    }
    if v.len() >= want {
        v.truncate(want);
        let f = (want / 20).max(8).min(want);
        let n = v.len();
        for i in 0..f {
            v[n - f + i] *= 1.0 - i as f32 / f as f32;
        }
        return v;
    }
    let g = (RATE as usize / 33).min(v.len()).max(2); // 30 ms grains
    let hop_out = (g / 2).max(1);
    let stretch = want as f64 / v.len() as f64;
    let hop_in = ((hop_out as f64 / stretch) as usize).max(1);
    let win: Vec<f32> = (0..g)
        .map(|i| {
            let t = i as f32 / g as f32;
            0.5 - 0.5 * (2.0 * std::f32::consts::PI * t).cos()
        })
        .collect();
    let mut out = vec![0.0f32; want + g];
    let (mut idx, mut o) = (0usize, 0usize);
    while o < want {
        for i in 0..g {
            // Wrap rather than run off the end: a note longer than its unit
            // keeps re-taking the vowel from the start, smoothly crossfaded.
            out[o + i] += v[(idx + i) % v.len()] * win[i];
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

/// Sing the first vocal track of `project` with `bank`.
pub fn sing(bank: &mut Bank, project: &Project, out: &Path) -> Result<Sung, String> {
    let track = project
        .tracks
        .iter()
        .find(|t| t.is_vocal())
        .ok_or("project has no vocal track")?;
    sing_notes(
        bank,
        &track.notes,
        project.secs_per_beat(),
        track.transpose,
        out,
    )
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
    let mut notes: Vec<&Note> = notes.iter().filter(|n| !n.lyric.trim().is_empty()).collect();
    notes.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));

    let mut buf: Vec<f32> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let mut sung = 0usize;
    let mut max_shift = 0.0f32;

    for n in notes {
        let alias = {
            let m = bank::mora_of(&n.lyric);
            if m.is_empty() {
                n.lyric.trim().to_lowercase()
            } else {
                m
            }
        };
        let hz = 440.0 * 2f32.powf(((n.pitch + transpose) as f32 - 69.0) / 12.0);
        let Some(ui) = bank.pick(&alias, hz) else {
            if !missing.contains(&alias) {
                missing.push(alias);
            }
            continue;
        };
        let unit = bank.units[ui].clone();
        let Some(src) = bank.samples(&unit) else { continue };
        let ratio = hz / unit.f0;
        max_shift = max_shift.max((ratio as f32).log2().abs() * 12.0);
        let want = ((n.dur * spb) * RATE as f64) as usize;
        // the recording opens with a short lead-in before the vowel; sing it
        // ahead of the beat so the vowel, not the silence, lands on the note
        let lead = audio::leading_silence(&src, RATE) as f64 / (ratio as f64).max(0.01);
        let mut body = fit(shift(&src, ratio as f64), want);
        // the drawn line is applied to the finished note, so a short recording
        // never limits how far the curve can reach
        bend_slice(&mut body, n, RATE, Some(hz));
        let start = (n.start * spb) * RATE as f64;
        // a note on the very first beat has nothing before it to hang the lead
        // on, so cut it instead of pushing the vowel late
        let (body, at) = if start >= lead {
            (body, (start - lead) as usize)
        } else {
            let cut = ((lead - start) as usize).min(body.len());
            (body.split_off(cut), 0)
        };
        if buf.len() < at + body.len() {
            buf.resize(at + body.len(), 0.0);
        }
        let fade = (RATE as usize / 200).min(body.len()).max(1); // 5 ms
        for (i, s) in body.iter().enumerate() {
            let mut a = 1.0;
            if i < fade {
                a = i as f32 / fade as f32;
            } else if i + fade > body.len() {
                a = (body.len() - i) as f32 / fade as f32;
            }
            buf[at + i] += s * a.min(1.0);
        }
        sung += 1;
    }

    if sung == 0 {
        return Err(format!(
            "no note could be sung: bank has none of the needed morae ({})",
            missing.join(" ")
        ));
    }
    // Leave a little room and keep the peak conversational.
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
}
