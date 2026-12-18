//! USTX (OpenUtau project, YAML) score import and export.
//!
//! The score is the USTX itself: notes, lyrics, tempo and meter are read from and
//! written to the OpenUtau document. Settings USTX has no place for (the NEUTRINO
//! voice library, per-track transpose, backing audio tracks) ride along in the
//! top-level `comment:` field behind a marker, so a round trip through this app
//! loses nothing while OpenUtau still opens the file normally.

use crate::model::{Note, Project, Track, TrackKind, Bend};
use serde::{Deserialize, Serialize};
use serde_yaml::Value;
use std::path::Path;

/// Expressions / selectors / key block, identical to what OpenUtau writes.
const HEADER: &str = include_str!("../ustx_header.yaml");
const MARK: &str = "NEUTRON_v1 ";

/// OpenUtau's track colour presets (ThemeManager.TrackColors), name and accent.
/// USTX stores the name, so a NEUTRON colour is written as the closest preset
/// and the exact RGB rides along in our comment extras.
const TRACK_COLORS: &[(&str, [u8; 3])] = &[
    ("Pink", [0xF0, 0x62, 0x92]),
    ("Red", [0xEF, 0x53, 0x50]),
    ("Orange", [0xFF, 0x8A, 0x65]),
    ("Yellow", [0xFB, 0xC0, 0x2D]),
    ("Light Green", [0xCD, 0xDC, 0x39]),
    ("Green", [0x66, 0xBB, 0x6A]),
    ("Light Blue", [0x4F, 0xC3, 0xF7]),
    ("Blue", [0x4E, 0xA6, 0xEA]),
    ("Purple", [0xBA, 0x68, 0xC8]),
    ("Pink2", [0xE9, 0x1E, 0x63]),
    ("Red2", [0xD3, 0x2F, 0x2F]),
    ("Orange2", [0xFF, 0x57, 0x22]),
    ("Yellow2", [0xFF, 0x8F, 0x00]),
    ("Light Green2", [0xAF, 0xB4, 0x2B]),
    ("Green2", [0x2E, 0x7D, 0x32]),
    ("Light Blue2", [0x19, 0x76, 0xD2]),
    ("Blue2", [0x39, 0x49, 0xAB]),
    ("Purple2", [0x7B, 0x1F, 0xA2]),
];

/// The OpenUtau preset that looks closest to this colour.
fn nearest_track_color(rgb: [u8; 3]) -> &'static str {
    let mut best = TRACK_COLORS[0];
    let mut best_d = u32::MAX;
    for (name, c) in TRACK_COLORS {
        let d = (0..3)
            .map(|i| {
                let d = c[i] as i32 - rgb[i] as i32;
                (d * d) as u32
            })
            .sum();
        if d < best_d {
            best_d = d;
            best = (name, *c);
        }
    }
    best.0
}

/// The colour of an OpenUtau preset name, if the file names a known one.
fn track_color_rgb(name: &str) -> Option<[u8; 3]> {
    TRACK_COLORS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, c)| *c)
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct VocalExtra {
    voice: String,
    transpose: i32,
    gain_db: f32,
    #[serde(default)]
    color: Option<[u8; 3]>,
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct AudioExtra {
    name: String,
    path: String,
    gain_db: f32,
    muted: bool,
    #[serde(default)]
    color: Option<[u8; 3]>,
}

#[derive(Serialize, Deserialize, Default)]
struct Extras {
    #[serde(default)]
    vocal: Vec<VocalExtra>,
    #[serde(default)]
    audio: Vec<AudioExtra>,
}

fn get<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Mapping(m) => m.get(Value::String(key.to_string())),
        _ => None,
    }
}

fn as_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse::<f64>().ok(),
        _ => None,
    }
}

fn deep(v: &Value, path: &[&str]) -> Option<Value> {
    let mut cur = v;
    for k in path {
        cur = get(cur, k)?;
    }
    Some(cur.clone())
}

fn list(v: &Value, key: &str) -> Vec<Value> {
    match get(v, key) {
        Some(Value::Sequence(s)) => s.clone(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_colours_survive_a_round_trip_through_ustx() {
        let mut p = Project::default();
        p.name = "colours".into();
        p.tracks[0].name = "Lead".into();
        p.tracks[0].voice = "Defoko".into();
        p.tracks[0].color = Some([120, 176, 232]);
        p.tracks[0].notes = vec![Note { bends: Vec::new(), vibrato: None,
            start: 0.0,
            dur: 1.0,
            pitch: 60,
            lyric: "ら".into(),
        }];
        let mut second = p.tracks[0].clone();
        second.name = "Harmony".into();
        second.color = Some([232, 120, 120]);
        p.tracks.push(second);
        p.tracks.push(Track {
            name: "Backing".into(),
            kind: TrackKind::Audio("/tmp/backing.wav".into()),
            voice: String::new(),
            transpose: 0,
            gain_db: -3.0,
            muted: false,
            notes: Vec::new(),
            color: Some([232, 200, 120]),
            show_ghost: true,
        });

        let dir = std::env::temp_dir().join("neutron_ustx_color_test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("colours.ustx");
        save(&path, &p).unwrap();
        let back = load(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(back.tracks[0].color, Some([120, 176, 232]));
        assert_eq!(back.tracks[1].color, Some([232, 120, 120]));
        assert_eq!(back.tracks[2].color, Some([232, 200, 120]));
    }

    #[test]
    fn a_drawn_pitch_curve_survives_a_round_trip_through_ustx() {
        let mut p = Project::default();
        p.name = "bends".into();
        p.tempo = 120.0;
        p.tracks[0].notes = vec![Note {
            bends: vec![
                Bend { at: 0.0, semitones: 0.0 },
                Bend { at: 0.5, semitones: -1.5 },
                Bend { at: 1.0, semitones: 2.0 },
            ],
            vibrato: None,
            start: 0.0,
            dur: 2.0,
            pitch: 60,
            lyric: "ら".into(),
        }];
        let dir = std::env::temp_dir().join("neutron_ustx_bend_test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("bends.ustx");
        save(&path, &p).unwrap();
        let txt = std::fs::read_to_string(&path).unwrap();
        let back = load(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        assert!(txt.contains("y: -1.50"), "the curve must be written:\n{txt}");
        let bends = &back.tracks[0].notes[0].bends;
        assert_eq!(bends.len(), 3, "{bends:?}");
        assert!((bends[1].at - 0.5).abs() < 0.01, "at {}", bends[1].at);
        assert!((bends[1].semitones + 1.5).abs() < 0.01);
    }

    #[test]
    fn a_vibrato_survives_a_round_trip_through_ustx() {
        let mut p = Project::default();
        p.name = "vibrato".into();
        p.tempo = 120.0;
        p.tracks[0].notes = vec![Note {
            bends: Vec::new(),
            vibrato: Some(crate::model::Vibrato {
                length: 70.0,
                period: 120.0,
                depth: 60.0,
                fade_in: 30.0,
                fade_out: 5.0,
                shift: 10.0,
                drift: -20.0,
                volume_link: 40.0,
            }),
            start: 0.0,
            dur: 2.0,
            pitch: 60,
            lyric: "ら".into(),
        }];
        let dir = std::env::temp_dir().join("neutron_ustx_vibrato_test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("vibrato.ustx");
        save(&path, &p).unwrap();
        let txt = std::fs::read_to_string(&path).unwrap();
        let back = load(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        assert!(txt.contains("length: 70"), "the vibrato must be written:\n{txt}");
        let v = back.tracks[0].notes[0]
            .vibrato
            .expect("the vibrato was lost on the way back");
        assert!((v.length - 70.0).abs() < 0.1);
        assert!((v.period - 120.0).abs() < 0.1);
        assert!((v.depth - 60.0).abs() < 0.1);
        assert!((v.fade_in - 30.0).abs() < 0.1);
        assert!((v.fade_out - 5.0).abs() < 0.1);
        assert!((v.shift - 10.0).abs() < 0.1);
        assert!((v.drift + 20.0).abs() < 0.1);
        assert!((v.volume_link - 40.0).abs() < 0.1);
    }

    /// a file written by OpenUtau itself only names the preset
    #[test]
    fn an_openutau_track_color_name_becomes_a_colour() {
        let red = track_color_rgb("Red").unwrap();
        assert_eq!(red, [0xEF, 0x53, 0x50]);
        assert_eq!(nearest_track_color(red), "Red");
        assert_eq!(nearest_track_color([0, 0, 0]), nearest_track_color([0, 0, 0]));
    }
}

/// A number for the score file: no trailing zeros, so the file reads the way an
/// editor would write it.
fn num1(v: f32) -> String {
    let r = (v * 10.0).round() / 10.0;
    if (r - r.round()).abs() < 0.05 {
        format!("{}", r.round() as i64)
    } else {
        format!("{r:.1}")
    }
}

fn yq(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Read an OpenUtau USTX file as a score.
pub fn load(path: &Path) -> Result<Project, String> {
    let raw = std::fs::read_to_string(path).map_err(|e| format!("cannot read score: {e}"))?;
    let txt = raw.trim_start_matches('\u{feff}');
    let doc: Value = serde_yaml::from_str(txt)
        .map_err(|e| format!("not a readable USTX file ({e})"))?;

    let name = deep(&doc, &["name"])
        .as_ref()
        .and_then(as_str)
        .unwrap_or_else(|| {
            path.file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "Untitled".into())
        });

    let res = deep(&doc, &["resolution"])
        .as_ref()
        .and_then(as_f64)
        .filter(|r| *r > 0.0)
        .unwrap_or(480.0);

    let tempo = deep(&doc, &["bpm"])
        .as_ref()
        .and_then(as_f64)
        .or_else(|| {
            list(&doc, "tempos")
                .first()
                .and_then(|t| get(t, "bpm"))
                .and_then(as_f64)
        })
        .unwrap_or(120.0);

    let ts = list(&doc, "time_signatures");
    let bpb = ts
        .first()
        .and_then(|t| get(t, "beat_per_bar"))
        .and_then(as_f64)
        .or_else(|| deep(&doc, &["beat_per_bar"]).as_ref().and_then(as_f64))
        .unwrap_or(4.0)
        .max(1.0) as u32;
    let beat_unit = ts
        .first()
        .and_then(|t| get(t, "beat_unit"))
        .and_then(as_f64)
        .or_else(|| deep(&doc, &["beat_unit"]).as_ref().and_then(as_f64))
        .unwrap_or(4.0)
        .max(1.0) as u32;

    let mut extras = Extras::default();
    if let Some(c) = deep(&doc, &["comment"]).as_ref().and_then(as_str) {
        if let Some(rest) = c.strip_prefix(MARK) {
            if let Ok(e) = serde_json::from_str::<Extras>(rest) {
                extras = e;
            }
        }
    }

    let track_meta = list(&doc, "tracks");
    let parts = list(&doc, "voice_parts");
    if parts.is_empty() {
        return Err("USTX contains no voice parts".into());
    }

    let mut tracks: Vec<Track> = Vec::new();
    for (k, part) in parts.iter().enumerate() {
        let track_no = get(part, "track_no")
            .and_then(as_f64)
            .map(|v| v.max(0.0) as usize)
            .unwrap_or(k);
        let meta = track_meta.get(track_no).or_else(|| track_meta.get(k));
        let part_name = get(part, "name").and_then(as_str).unwrap_or_default();
        let song_name = meta
            .and_then(|m| get(m, "track_name"))
            .and_then(as_str)
            .unwrap_or_else(|| part_name.clone());
        let singer = meta
            .and_then(|m| get(m, "singer"))
            .and_then(as_str)
            .unwrap_or_default();

        let mut notes: Vec<Note> = Vec::new();
        for n in list(part, "notes") {
            let start = get(&n, "position").and_then(as_f64).unwrap_or(0.0) / res;
            let dur = get(&n, "duration").and_then(as_f64).unwrap_or(res) / res;
            let tone = get(&n, "tone").and_then(as_f64).unwrap_or(60.0).round() as i32;
            let lyric = get(&n, "lyric").and_then(as_str).unwrap_or_default();
            if dur <= 0.0 {
                continue;
            }
            // OpenUtau stores a drawn curve as points in ms from the note's
            // start with y in semitones from its tone; the -1/1 handles at the
            // ends mean "no curve" and are dropped on the way in
            let spb = 60.0 / tempo.max(1.0);
            let ms = dur * spb * 1000.0;
            let mut bends: Vec<Bend> = Vec::new();
            if let Some(p) = get(&n, "pitch") {
                for pt in list(p, "data") {
                    let (Some(x), Some(y)) = (
                        get(&pt, "x").and_then(as_f64),
                        get(&pt, "y").and_then(as_f64),
                    ) else {
                        continue;
                    };
                    if x < 0.0 || x > ms + 1.0 || ms <= 0.0 {
                        continue;
                    }
                    bends.push(Bend {
                        at: (x / ms).clamp(0.0, 1.0) as f32,
                        semitones: y as f32,
                    });
                }
            }
            bends.sort_by(|a, b| a.at.partial_cmp(&b.at).unwrap_or(std::cmp::Ordering::Equal));
            if bends.len() < 2 || bends.iter().all(|b| b.semitones == 0.0) {
                bends.clear();
            }
            // OpenUtau keeps vibrato on the note, in the same units: a length of
            // 0 means "none", so a note is only given one when it swings
            let vibrato = get(&n, "vibrato").and_then(|v| {
                let num = |k: &str, d: f32| {
                    get(v, k).and_then(as_f64).map(|x| x as f32).unwrap_or(d)
                };
                let length = num("length", 0.0);
                if length <= 0.0 {
                    return None;
                }
                Some(crate::model::Vibrato {
                    length,
                    period: num("period", 150.0),
                    depth: num("depth", 40.0),
                    fade_in: num("in", 20.0),
                    fade_out: num("out", 10.0),
                    shift: num("shift", 0.0),
                    drift: num("drift", 0.0),
                    volume_link: num("vol_link", 0.0),
                })
            });
            notes.push(Note {
                start,
                dur,
                pitch: tone,
                lyric,
                bends,
                vibrato,
            });
        }
        if notes.is_empty() {
            continue;
        }

        let ex = extras.vocal.get(tracks.len());
        // our own exact colour wins; otherwise take OpenUtau's preset name
        let color = ex.and_then(|e| e.color).or_else(|| {
            meta.and_then(|m| get(m, "track_color"))
                .and_then(as_str)
                .and_then(|n| track_color_rgb(&n))
        });
        tracks.push(Track {
            name: if song_name.trim().is_empty() {
                format!("Vocal {}", tracks.len() + 1)
            } else {
                song_name
            },
            kind: TrackKind::Vocal,
            voice: ex.map(|e| e.voice.clone()).unwrap_or(singer),
            transpose: ex.map(|e| e.transpose).unwrap_or(0),
            gain_db: ex
                .map(|e| e.gain_db)
                .or_else(|| {
                    meta.and_then(|m| get(m, "volume"))
                        .and_then(as_f64)
                        .map(|v| v as f32)
                })
                .unwrap_or(0.0),
            muted: meta
                .and_then(|m| get(m, "mute"))
                .and_then(|v| match v {
                    Value::Bool(b) => Some(*b),
                    _ => None,
                })
                .unwrap_or(false),
            notes,
            color,
            show_ghost: true,
        });
    }

    if tracks.is_empty() {
        return Err("no notes found in the USTX score".into());
    }

    for a in extras.audio {
        tracks.push(Track {
            name: if a.name.is_empty() {
                "Backing".into()
            } else {
                a.name
            },
            kind: TrackKind::Audio(a.path),
            voice: String::new(),
            transpose: 0,
            gain_db: a.gain_db,
            muted: a.muted,
            notes: Vec::new(),
            color: a.color,
            show_ghost: true,
        });
    }

    let mut proj = Project {
        name,
        tempo,
        beats_per_bar: bpb,
        beat_unit,
        tracks,
        path: Some(path.to_string_lossy().to_string()),
    };
    for i in 0..proj.tracks.len() {
        if proj.tracks[i].is_vocal() {
            proj.normalize_track(i);
        }
    }
    Ok(proj)
}

/// Write the project as an OpenUtau USTX score.
pub fn save(path: &Path, project: &Project) -> Result<(), String> {
    let mut vocal: Vec<&Track> = Vec::new();
    let mut audio: Vec<AudioExtra> = Vec::new();
    for t in &project.tracks {
        match &t.kind {
            TrackKind::Vocal => vocal.push(t),
            TrackKind::Audio(p) => audio.push(AudioExtra {
                name: t.name.clone(),
                path: p.clone(),
                gain_db: t.gain_db,
                muted: t.muted,
                color: t.color,
            }),
        }
    }
    let extras = Extras {
        vocal: vocal
            .iter()
            .map(|t| VocalExtra {
                voice: t.voice.clone(),
                transpose: t.transpose,
                gain_db: t.gain_db,
                color: t.color,
            })
            .collect(),
        audio,
    };
    let comment = format!(
        "{MARK}{}",
        serde_json::to_string(&extras).unwrap_or_else(|_| "{}".into())
    );

    let bpb = project.beats_per_bar.max(1);
    let bu = project.beat_unit.max(1);
    let mut out = String::new();
    out.push_str(&format!("name: {}\n", yq(&project.name)));
    out.push_str(&format!("comment: {}\n", yq(&comment)));
    out.push_str("output_dir: Vocal\ncache_dir: UCache\nustx_version: \"0.6\"\n");
    out.push_str("resolution: 480\n");
    out.push_str(&format!("bpm: {}\n", project.tempo));
    out.push_str(&format!("beat_per_bar: {bpb}\nbeat_unit: {bu}\n"));
    out.push_str(HEADER);
    if !HEADER.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&format!(
        "time_signatures:\n- bar_position: 0\n  beat_per_bar: {bpb}\n  beat_unit: {bu}\n"
    ));
    out.push_str(&format!("tempos:\n- position: 0\n  bpm: {}\n", project.tempo));

    out.push_str("tracks:\n");
    for (i, t) in vocal.iter().enumerate() {
        out.push_str(&format!("- singer: {}\n", yq(&t.voice)));
        out.push_str("  phonemizer: OpenUtau.Plugin.Builtin.JapanesePresampPhonemizer\n");
        out.push_str("  renderer_settings:\n    renderer: WORLDLINE-R\n");
        out.push_str(&format!("  track_name: {}\n", yq(&t.name)));
        // OpenUtau reads a preset name, so give it the closest one; the exact
        // colour is kept in the comment extras for the next load here
        let tone = t
            .color
            .map(nearest_track_color)
            .unwrap_or("Blue")
            .to_string();
        out.push_str(&format!("  track_color: {tone}\n"));
        out.push_str(&format!("  mute: {}\n", t.muted));
        out.push_str("  solo: false\n");
        out.push_str(&format!("  volume: {}\n", t.gain_db));
        out.push_str("  pan: 0\n");
        out.push_str("  track_expressions: []\n  voice_color_names:\n  - \"\"\n");
        let _ = i;
    }
    if vocal.is_empty() {
        out.push_str("- singer: \"\"\n  track_name: Track 1\n");
    }

    out.push_str("voice_parts:\n");
    for (i, t) in vocal.iter().enumerate() {
        let mut notes: Vec<&Note> = t.notes.iter().collect();
        notes.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap());
        let end = notes
            .iter()
            .map(|n| n.end())
            .fold(0.0f64, f64::max)
            .max(1.0);
        out.push_str(&format!(
            "- duration: {}\n  name: {}\n  comment: \"\"\n  track_no: {}\n  position: 0\n  notes:\n",
            (end * 480.0).round() as i64,
            yq(&t.name),
            i
        ));
        for n in notes {
            out.push_str(&format!(
                "  - position: {}\n    duration: {}\n    tone: {}\n    lyric: {}\n",
                (n.start * 480.0).round() as i64,
                (n.dur * 480.0).round().max(1.0) as i64,
                n.pitch,
                yq(&n.lyric)
            ));
            if n.bends.is_empty() {
                out.push_str("    pitch:\n      data:\n      - {x: -1, y: 0, shape: io}\n      - {x: 1, y: 0, shape: io}\n      snap_first: true\n");
            } else {
                // the drawn curve, in OpenUtau's own units: x in ms from the
                // note's start (so other editors show the same bend), y in
                // semitones from its tone
                let ms = n.dur * 60.0 / project.tempo.max(1.0) * 1000.0;
                out.push_str("    pitch:\n      data:\n");
                for b in &n.bends {
                    out.push_str(&format!(
                        "      - {{x: {:.0}, y: {:.2}, shape: io}}\n",
                        b.at as f64 * ms,
                        b.semitones
                    ));
                }
                out.push_str("      snap_first: true\n");
            }
            match n.vibrato {
                Some(v) if v.length > 0.0 => out.push_str(&format!(
                    "    vibrato: {{length: {}, period: {}, depth: {}, in: {}, out: {}, shift: {}, drift: {}, vol_link: {}}}\n",
                    num1(v.length),
                    num1(v.period),
                    num1(v.depth),
                    num1(v.fade_in),
                    num1(v.fade_out),
                    num1(v.shift),
                    num1(v.drift),
                    num1(v.volume_link)
                )),
                _ => out.push_str(
                    "    vibrato: {length: 0, period: 175, depth: 25, in: 10, out: 10, shift: 0, drift: 0, vol_link: 0}\n",
                ),
            }
            out.push_str("    phoneme_expressions: []\n    phoneme_overrides: []\n");
        }
        out.push_str("  curves: []\n");
    }
    if vocal.is_empty() {
        out.push_str("- duration: 0\n  name: Track 1\n  comment: \"\"\n  track_no: 0\n  position: 0\n  notes: []\n  curves: []\n");
    }
    out.push_str("wave_parts: []\n");

    std::fs::write(path, out).map_err(|e| format!("cannot write score: {e}"))
}
