//! UST (UTAU project, `.ust`) score import and export.
//!
//! A UST is plain text made of `[#SECTION]` blocks. `[#VERSION]` and
//! `[#SETTING]` carry the tempo, the project name and the track count, and every
//! note is its own `[#TRACKnnnn]` block: `Length` in 480-per-beat ticks,
//! `Lyric` and `NoteNum`. Note positions are implied — each note starts where
//! the one before it in that track ended — so the blocks are read in note-number
//! order and laid out end to end.
//!
//! In multi-track files the thousands digit is the track: `[#TRACK1000]` is the
//! first note of the second track.
//!
//! UTAU writes Shift-JIS, so files that are not valid UTF-8 are decoded as such,
//! and a score whose lyrics fit Shift-JIS is written back that way (UTF-8 only
//! when it cannot be represented).

use crate::model::{Note, Project, Track};
use std::collections::BTreeMap;
use std::path::Path;

/// UST ticks: a quarter note is 480, like a USTX `resolution`.
const TICKS_PER_BEAT: f64 = 480.0;

fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.trim_start_matches('\u{feff}').to_string(),
        Err(_) => {
            let (cow, _, _) = encoding_rs::SHIFT_JIS.decode(bytes);
            cow.into_owned()
        }
    }
}

fn encode(text: &str) -> Vec<u8> {
    let (cow, _, had_errors) = encoding_rs::SHIFT_JIS.encode(text);
    if had_errors {
        text.as_bytes().to_vec()
    } else {
        cow.into_owned()
    }
}

fn number(v: &str) -> Option<f64> {
    v.trim().replace(',', ".").parse::<f64>().ok()
}

/// `[#HEADER]` and the `Key=Value` lines under it, in file order.
fn blocks(text: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut out: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.trim_start().strip_prefix("[#") {
            if let Some(end) = rest.find(']') {
                let head = rest[..end].trim().to_uppercase();
                out.push((head, Vec::new()));
                continue;
            }
        }
        if let Some((_, kv)) = out.last_mut() {
            if let Some((k, v)) = line.split_once('=') {
                kv.push((k.trim().to_uppercase(), v.trim().to_string()));
            }
        }
    }
    out
}

/// Read a UTAU project as a score.
pub fn load(path: &Path) -> Result<Project, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read score: {e}"))?;
    let text = decode(&bytes);

    let mut name = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "Untitled".into());
    let mut tempo = 120.0f64;
    // track -> (note number, note without its start)
    let mut tracks: BTreeMap<usize, Vec<(usize, Note)>> = BTreeMap::new();

    for (head, kv) in blocks(&text) {
        if head == "SETTING" {
            for (k, v) in kv {
                match k.as_str() {
                    "TEMPO" => {
                        if let Some(t) = number(&v) {
                            if t > 0.0 && t < 1000.0 {
                                tempo = t;
                            }
                        }
                    }
                    "PROJECTNAME" => {
                        if !v.is_empty() {
                            name = v;
                        }
                    }
                    _ => {}
                }
            }
            continue;
        }
        let Some(digits) = head.strip_prefix("TRACK") else {
            continue;
        };
        if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let n: usize = digits.parse().unwrap_or(0);
        // the thousands digit is the track in a multi-track file
        let (track, idx) = if digits.len() >= 4 {
            (n / 1000, n % 1000)
        } else {
            (0, n)
        };
        let mut len = TICKS_PER_BEAT;
        let mut lyric = String::new();
        let mut pitch = 60;
        for (k, v) in kv {
            match k.as_str() {
                "LENGTH" => len = number(&v).unwrap_or(TICKS_PER_BEAT),
                "LYRIC" => lyric = v,
                "NOTENUM" => pitch = number(&v).unwrap_or(60.0).round() as i32,
                _ => {}
            }
        }
        let dur = len / TICKS_PER_BEAT;
        if dur <= 0.0 {
            continue;
        }
        tracks.entry(track).or_default().push((
            idx,
            Note { bends: Vec::new(), vibrato: None,
                start: 0.0,
                dur,
                pitch: pitch.clamp(0, 127),
                lyric,
            },
        ));
    }

    if tracks.is_empty() {
        return Err("no notes found in the UST score".into());
    }

    let mut out: Vec<Track> = Vec::new();
    for (no, mut notes) in tracks {
        notes.sort_by_key(|(i, _)| *i);
        let mut at = 0.0f64;
        let mut laid = Vec::with_capacity(notes.len());
        for (_, mut n) in notes {
            n.start = (at * 1000.0).round() / 1000.0;
            at += n.dur;
            laid.push(n);
        }
        out.push(Track {
            name: format!("Vocal {}", no + 1),
            kind: crate::model::TrackKind::Vocal,
            voice: String::new(),
            transpose: 0,
            gain_db: 0.0,
            muted: false,
            notes: laid,
            color: None,
            show_ghost: true,
        });
    }

    let mut proj = Project {
        name,
        tempo,
        beats_per_bar: 4,
        beat_unit: 4,
        tracks: out,
        path: Some(path.to_string_lossy().to_string()),
    };
    for i in 0..proj.tracks.len() {
        proj.normalize_track(i);
    }
    Ok(proj)
}

/// Write the score as a UTAU project.
pub fn save(path: &Path, project: &Project) -> Result<(), String> {
    let vocal: Vec<&Track> = project.tracks.iter().filter(|t| t.is_vocal()).collect();
    let mut out = String::new();
    out.push_str("[#VERSION]\nUST Version1.2\n");
    out.push_str("[#SETTING]\n");
    out.push_str(&format!("Tempo={:.2}\n", project.tempo));
    out.push_str(&format!("Tracks={}\n", vocal.len().max(1)));
    out.push_str(&format!("ProjectName={}\n", project.name));
    out.push_str("VoiceDir=%VOICE%\nOutFile=\nCacheDir=\nMode2=True\n");

    for (t, track) in vocal.iter().enumerate() {
        let mut notes: Vec<&Note> = track.notes.iter().collect();
        notes.sort_by(|a, b| {
            a.start
                .partial_cmp(&b.start)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for (i, n) in notes.iter().enumerate() {
            let num = (t * 1000 + i) % 10_000;
            out.push_str(&format!("[#TRACK{num:04}]\n"));
            out.push_str(&format!(
                "Length={}\n",
                (n.dur * TICKS_PER_BEAT).round().max(1.0) as i64
            ));
            out.push_str(&format!("Lyric={}\n", n.lyric));
            out.push_str(&format!("NoteNum={}\n", n.pitch));
            out.push_str("PreUtterance=\n");
        }
    }
    out.push_str("[#TRACKEND]\n");

    std::fs::write(path, encode(&out)).map_err(|e| format!("cannot write score: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Project;

    fn temp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(name)
    }

    #[test]
    fn a_saved_ust_opens_with_the_same_notes() {
        let mut p = Project::default();
        p.name = "kimagure".into();
        p.tempo = 132.5;
        p.tracks[0].notes = vec![
            Note { bends: Vec::new(), vibrato: None,
                start: 0.0,
                dur: 0.5,
                pitch: 60,
                lyric: "ら".into(),
            },
            Note { bends: Vec::new(), vibrato: None,
                start: 0.5,
                dur: 1.0,
                pitch: 64,
                lyric: "り".into(),
            },
        ];
        let path = temp("neutron_ust_roundtrip.ust");
        save(&path, &p).unwrap();
        let back = load(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(back.name, "kimagure");
        assert!((back.tempo - 132.5).abs() < 1e-6);
        assert_eq!(back.tracks.len(), 1);
        let notes = &back.tracks[0].notes;
        assert_eq!(notes.len(), 2);
        assert_eq!((notes[0].pitch, notes[0].lyric.as_str()), (60, "ら"));
        assert_eq!(notes[1].pitch, 64);
        // UST has no note positions: they are the lengths of the notes before
        assert!((notes[1].start - 0.5).abs() < 1e-6, "start {}", notes[1].start);
        assert!((notes[1].dur - 1.0).abs() < 1e-6, "dur {}", notes[1].dur);
    }

    #[test]
    fn a_ust_is_read_in_utaus_shift_jis() {
        let text = "[#VERSION]\nUST Version1.2\n[#SETTING]\nTempo=90.00\nTracks=1\n\
                    ProjectName=うた\n[#TRACK0000]\nLength=240\nLyric=ほ\nNoteNum=67\n\
                    [#TRACKEND]\n";
        let (bytes, _, _) = encoding_rs::SHIFT_JIS.encode(text);
        let path = temp("neutron_ust_sjis.ust");
        std::fs::write(&path, bytes.as_ref()).unwrap();
        let p = load(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(p.name, "うた");
        assert_eq!(p.tracks[0].notes[0].lyric, "ほ");
        assert_eq!(p.tracks[0].notes[0].pitch, 67);
        assert!((p.tracks[0].notes[0].dur - 0.5).abs() < 1e-6);
    }

    #[test]
    fn the_thousands_digit_is_the_second_track() {
        let text = "[#SETTING]\nTempo=120.00\nTracks=2\n\
                    [#TRACK0000]\nLength=480\nLyric=あ\nNoteNum=60\n\
                    [#TRACK0001]\nLength=480\nLyric=い\nNoteNum=62\n\
                    [#TRACK1000]\nLength=960\nLyric=う\nNoteNum=48\n\
                    [#TRACKEND]\n";
        let path = temp("neutron_ust_tracks.ust");
        std::fs::write(&path, text).unwrap();
        let p = load(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(p.tracks.len(), 2);
        assert_eq!(p.tracks[0].notes.len(), 2);
        assert_eq!(p.tracks[0].notes[1].start, 1.0);
        assert_eq!(p.tracks[1].notes.len(), 1);
        assert_eq!(p.tracks[1].notes[0].pitch, 48);
        assert!((p.tracks[1].notes[0].dur - 2.0).abs() < 1e-6);
    }
}
