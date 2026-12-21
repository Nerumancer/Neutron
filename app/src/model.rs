use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// One point of a note's pitch curve, in the note's own coordinates so moving
/// or resizing the note keeps the shape the user drew.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Bend {
    /// where in the note the point sits: 0 at its start, 1 at its end
    pub at: f32,
    /// offset from the note's pitch, in semitones
    pub semitones: f32,
}

/// A sung vibrato on one note, described the way OpenUtau describes it so a
/// line shaped in either editor reads the same: the wave covers the last
/// `length` percent of the note, one cycle lasts `period` milliseconds, and it
/// swings `depth` cents either side of the note's pitch.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Vibrato {
    /// percent of the note the vibrato covers, counted back from its end
    #[serde(default = "vibrato_length")]
    pub length: f32,
    /// one full cycle, in milliseconds
    #[serde(default = "vibrato_period")]
    pub period: f32,
    /// peak deviation on each side of the note, in cents
    #[serde(default = "vibrato_depth")]
    pub depth: f32,
    /// percent of the vibrato's own length spent arriving
    #[serde(default = "vibrato_in")]
    pub fade_in: f32,
    /// percent of the vibrato's own length spent leaving
    #[serde(default = "vibrato_in")]
    pub fade_out: f32,
    /// percent of a cycle the wave is moved by
    #[serde(default)]
    pub shift: f32,
    /// percent of the depth added as a steady rise
    #[serde(default)]
    pub drift: f32,
    /// percent of volume carried along with the wave
    #[serde(default)]
    pub volume_link: f32,
}

fn vibrato_length() -> f32 {
    80.0
}
fn vibrato_period() -> f32 {
    150.0
}
fn vibrato_depth() -> f32 {
    40.0
}
fn vibrato_in() -> f32 {
    20.0
}

impl Default for Vibrato {
    fn default() -> Self {
        Vibrato {
            length: vibrato_length(),
            period: vibrato_period(),
            depth: vibrato_depth(),
            fade_in: vibrato_in(),
            fade_out: 10.0,
            shift: 0.0,
            drift: 0.0,
            volume_link: 0.0,
        }
    }
}

impl Vibrato {
    /// Where the wave begins, as a fraction of the note.
    fn start(&self) -> f32 {
        1.0 - (self.length / 100.0).clamp(0.0, 1.0)
    }

    /// The wave's value at `t`, -1..1. `n_period` is one cycle as a fraction of
    /// the note (the period in milliseconds over the note's own length), so the
    /// same note length always gives the same number of swings.
    fn wave(&self, t: f32, n_period: f32) -> f32 {
        if n_period <= 0.0 {
            return 0.0;
        }
        (std::f32::consts::TAU * ((t - self.start()) / n_period + self.shift / 100.0)).sin()
    }

    /// Fade shape over the wave: 0 before it starts, 1 inside, ramping at both
    /// ends as the fades ask.
    fn envelope(&self, t: f32) -> f32 {
        let start = self.start();
        if t < start {
            return 0.0;
        }
        let span = self.length / 100.0;
        let fade_in = span * self.fade_in.clamp(0.0, 100.0) / 100.0;
        let fade_out = span * self.fade_out.clamp(0.0, 100.0) / 100.0;
        if fade_in > 1e-5 && t < start + fade_in {
            ((t - start) / fade_in).clamp(0.0, 1.0)
        } else if fade_out > 1e-5 && t > 1.0 - fade_out {
            ((1.0 - t) / fade_out).clamp(0.0, 1.0)
        } else {
            1.0
        }
    }

    /// How far the wave pulls the pitch at `t`, in cents.
    pub fn cents_at(&self, t: f32, n_period: f32) -> f32 {
        if self.length <= 0.0 || t < self.start() {
            return 0.0;
        }
        let mut y = self.wave(t, n_period) * self.depth + self.depth / 100.0 * self.drift;
        y *= self.envelope(t);
        y
    }

    /// The volume multiplier at `t`: 1.0 leaves the note alone, and a non-zero
    /// Volume link moves it with the wave the way OpenUtau does.
    pub fn volume_at(&self, t: f32, n_period: f32) -> f32 {
        if self.volume_link == 0.0 || self.length <= 0.0 || t < self.start() || n_period <= 0.0
        {
            return 1.0;
        }
        let mut shift = self.shift.clamp(0.0, 100.0);
        let mut link = self.volume_link;
        if link < 0.0 {
            // the negative side sings against the wave instead of with it
            shift += 50.0;
            if shift > 100.0 {
                shift -= 100.0;
            }
            link = -link;
        }
        let phase = (t - self.start()) / n_period + shift / 100.0;
        let swing = -(std::f32::consts::TAU * phase).sin() / 2.0 + 0.3;
        let reduction = swing * link.clamp(-100.0, 100.0) / 100.0;
        (1.0 - reduction * self.envelope(t)).clamp(0.0, 2.0)
    }

    /// The part of this vibrato that falls inside `from..to` of a note, for a
    /// note whose lyric is sung as several morae. `None` when the window does
    /// not reach that part at all.
    pub fn slice(&self, from: f32, to: f32) -> Option<Vibrato> {
        let (from, to) = (from.clamp(0.0, 1.0), to.clamp(0.0, 1.0));
        if to - from < 1e-4 {
            return None;
        }
        let s = self.start().max(from);
        if s >= to - 1e-4 {
            return None;
        }
        let span = to - s;
        let mut v = *self;
        v.length = (1.0 - (s - from) / (to - from)) * 100.0;
        let fade_in = self.length / 100.0 * self.fade_in.clamp(0.0, 100.0) / 100.0;
        let fade_out = self.length / 100.0 * self.fade_out.clamp(0.0, 100.0) / 100.0;
        let in_left = (self.start() + fade_in - s).max(0.0);
        let out_left = (to - (1.0 - fade_out)).max(0.0);
        v.fade_in = (in_left / span * 100.0).clamp(0.0, 100.0);
        v.fade_out = (out_left / span * 100.0).clamp(0.0, 100.0);
        // the wave restarts with the mora rather than carrying its phase across:
        // a lyric of several morae on one note is a fallback, not the usual case
        Some(v)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Note {
    /// start position in quarter-note beats
    pub start: f64,
    /// length in quarter-note beats
    pub dur: f64,
    /// MIDI note number
    pub pitch: i32,
    /// one mora of Japanese text (kana)
    pub lyric: String,
    /// drawn pitch curve; empty means the note is sung at its own pitch
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bends: Vec<Bend>,
    /// sung vibrato over the end of the note; None sings it straight
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vibrato: Option<Vibrato>,
}

impl Note {
    pub fn end(&self) -> f64 {
        self.start + self.dur
    }

    /// The curve's offset in semitones at `t` (0 start … 1 end of the note).
    /// Ends are held flat, so a curve drawn in the middle does not drop the
    /// pitch of the parts it does not cover.
    pub fn bend_at(&self, t: f32) -> f32 {
        match (self.bends.first(), self.bends.last()) {
            (Some(a), Some(z)) => {
                if self.bends.len() == 1 || t <= a.at {
                    a.semitones
                } else if t >= z.at {
                    z.semitones
                } else {
                    let mut prev = *a;
                    for b in &self.bends[1..] {
                        if b.at >= t {
                            let span = (b.at - prev.at).max(1e-6);
                            let f = (t - prev.at) / span;
                            return prev.semitones + (b.semitones - prev.semitones) * f;
                        }
                        prev = *b;
                    }
                    z.semitones
                }
            }
            _ => 0.0,
        }
    }

    /// The vibrato's pull on the pitch at `t` (0 start … 1 end), in semitones.
    pub fn vibrato_at(&self, t: f32, dur_secs: f64) -> f32 {
        match self.vibrato {
            Some(v) if v.length > 0.0 && dur_secs > 0.0 => {
                v.cents_at(t, v.period / (dur_secs * 1000.0) as f32) / 100.0
            }
            _ => 0.0,
        }
    }

    /// Everything the note does to its own pitch at `t`: the drawn curve plus
    /// the vibrato riding on it, in semitones from `pitch`.
    pub fn pitch_at(&self, t: f32, dur_secs: f64) -> f32 {
        self.bend_at(t) + self.vibrato_at(t, dur_secs)
    }

    /// Whether the note's pitch moves at all: a drawn curve, a vibrato, or both.
    pub fn has_curve(&self) -> bool {
        !self.bends.is_empty() || self.vibrato.is_some()
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum TrackKind {
    /// rendered by NEUTRINO
    Vocal,
    /// backing audio file, played as-is
    Audio(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Track {
    pub name: String,
    pub kind: TrackKind,
    /// model directory name under models/ (e.g. "MERROW")
    pub voice: String,
    pub transpose: i32,
    pub gain_db: f32,
    pub muted: bool,
    pub notes: Vec<Note>,
    /// colour of this track's notes and card, chosen in the track's right-click
    /// menu; None keeps the default note colour
    pub color: Option<[u8; 3]>,
    /// draw this track faintly over the other tracks' piano roll, so
    /// its notes and peaks can be lined up without switching to it
    #[serde(default = "default_true")]
    pub show_ghost: bool,
}

fn default_true() -> bool {
    true
}

impl Track {
    pub fn is_vocal(&self) -> bool {
        matches!(self.kind, TrackKind::Vocal)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    pub tempo: f64,
    pub beats_per_bar: u32,
    pub beat_unit: u32,
    pub tracks: Vec<Track>,
    /// path of the project file, not serialized
    #[serde(skip)]
    pub path: Option<String>,
}

impl Default for Project {
    fn default() -> Self {
        Project {
            name: "Untitled".into(),
            tempo: 120.0,
            beats_per_bar: 4,
            beat_unit: 4,
            tracks: vec![Track {
                name: "Vocal".into(),
                kind: TrackKind::Vocal,
                voice: String::new(),
                transpose: 0,
                gain_db: 0.0,
                muted: false,
                notes: Vec::new(),
                color: None,
                show_ghost: true,
            }],
            path: None,
        }
    }
}

impl Project {
    pub fn secs_per_beat(&self) -> f64 {
        60.0 / self.tempo.max(1.0)
    }

    pub fn length_beats(&self) -> f64 {
        let mut end: f64 = 4.0;
        for t in &self.tracks {
            for n in &t.notes {
                end = end.max(n.end());
            }
        }
        end
    }

    /// Notes must not overlap inside one vocal track: the label writer emits strictly
    /// sequential notes. Newly created / dragged notes are clamped against neighbours.
    pub fn normalize_track(&mut self, track: usize) {
        if let Some(t) = self.tracks.get_mut(track) {
            t.notes.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap());
            let mut prev_end = -1.0;
            for n in t.notes.iter_mut() {
                if n.start < prev_end {
                    n.start = prev_end;
                }
                if n.dur < 0.05 {
                    n.dur = 0.05;
                }
                n.start = (n.start * 1000.0).round() / 1000.0;
                n.dur = (n.dur * 1000.0).round() / 1000.0;
                prev_end = n.start + n.dur;
            }
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn from_json(s: &str) -> Result<Project, String> {
        serde_json::from_str::<Project>(s).map_err(|e| e.to_string())
    }
}

pub const DEMO_NOTES: &[(&str, f64, i32)] = &[];

/// Small starting song so the editor is not an empty void on first launch.
pub fn demo_project(voice: &str) -> Project {
    // "ほしのかけら" opening motif, one mora per note
    let seq: &[(&str, i32, f64)] = &[
        ("ほ", 67, 1.0),
        ("し", 69, 0.5),
        ("の", 71, 0.5),
        ("か", 72, 1.0),
        ("け", 71, 0.5),
        ("ら", 69, 1.5),
        ("", 0, 2.0),
        ("そ", 69, 1.0),
        ("ら", 71, 0.5),
        ("に", 72, 0.5),
        ("ひ", 74, 2.0),
    ];
    let mut notes = Vec::new();
    let mut pos = 0.0;
    for (lyric, pitch, dur) in seq {
        if lyric.is_empty() {
            pos += dur;
            continue;
        }
        notes.push(Note { bends: Vec::new(), vibrato: None,
            start: pos,
            dur: *dur,
            pitch: *pitch,
            lyric: lyric.to_string(),
        });
        pos += dur;
    }
    let mut p = Project::default();
    p.name = "demo".into();
    p.tempo = 110.0;
    p.tracks[0].voice = voice.to_string();
    p.tracks[0].notes = notes;
    p
}

/// Convert romaji ("so ra") to hiragana so lyrics can be typed on a US keyboard.
pub fn romaji_to_kana(src: &str) -> String {
    let mut out = String::new();
    let s: Vec<char> = src.to_lowercase().chars().collect();
    let mut i = 0;
    // three-letter combos first, then two, then single
    const TRI: &[(&str, &str)] = &[
        ("kya", "きゃ"), ("kyu", "きゅ"), ("kyo", "きょ"),
        ("gya", "ぎゃ"), ("gyu", "ぎゅ"), ("gyo", "ぎょ"),
        ("sha", "しゃ"), ("shu", "しゅ"), ("sho", "しょ"),
        ("sya", "しゃ"), ("syu", "しゅ"), ("syo", "しょ"),
        ("cha", "ちゃ"), ("chu", "ちゅ"), ("cho", "ちょ"),
        ("tya", "ちゃ"), ("tyu", "ちゅ"), ("tyo", "ちょ"),
        ("nya", "にゃ"), ("nyu", "にゅ"), ("nyo", "にょ"),
        ("hya", "ひゃ"), ("hyu", "ひゅ"), ("hyo", "ひょ"),
        ("bya", "びゃ"), ("byu", "びゅ"), ("byo", "びょ"),
        ("pya", "ぴゃ"), ("pyu", "ぴゅ"), ("pyo", "ぴょ"),
        ("mya", "みゃ"), ("myu", "みゅ"), ("myo", "みょ"),
        ("rya", "りゃ"), ("ryu", "りゅ"), ("ryo", "りょ"),
        ("ja", "じゃ"), ("ju", "じゅ"), ("jo", "じょ"),
        ("dza", "じゃ"), ("dzu", "じゅ"), ("dzo", "じょ"),
        ("thi", "てぃ"), ("dhi", "でぃ"), ("tsu", "つ"),
        ("shi", "し"), ("chi", "ち"),
        ("she", "しぇ"), ("che", "ちぇ"), ("je", "じぇ"),
    ];
    const TWO: &[(&str, &str)] = &[
        ("ka", "か"), ("ki", "き"), ("ku", "く"), ("ke", "け"), ("ko", "こ"),
        ("ga", "が"), ("gi", "ぎ"), ("gu", "ぐ"), ("ge", "げ"), ("go", "ご"),
        ("sa", "さ"), ("si", "し"), ("su", "す"), ("se", "せ"), ("so", "そ"),
        ("za", "ざ"), ("zi", "じ"), ("zu", "ず"), ("ze", "ぜ"), ("zo", "ぞ"),
        ("ta", "た"), ("ti", "ち"), ("tu", "つ"), ("te", "て"), ("to", "と"),
        ("da", "だ"), ("di", "ぢ"), ("du", "づ"), ("de", "で"), ("do", "ど"),
        ("na", "な"), ("ni", "に"), ("nu", "ぬ"), ("ne", "ね"), ("no", "の"),
        ("ha", "は"), ("hi", "ひ"), ("hu", "ふ"), ("he", "へ"), ("ho", "ほ"),
        ("ba", "ば"), ("bi", "び"), ("bu", "ぶ"), ("be", "べ"), ("bo", "ぼ"),
        ("pa", "ぱ"), ("pi", "ぴ"), ("pu", "ぷ"), ("pe", "ぺ"), ("po", "ぽ"),
        ("ma", "ま"), ("mi", "み"), ("mu", "む"), ("me", "め"), ("mo", "も"),
        ("ya", "や"), ("yu", "ゆ"), ("yo", "よ"),
        ("ra", "ら"), ("ri", "り"), ("ru", "る"), ("re", "れ"), ("ro", "ろ"),
        ("wa", "わ"), ("wo", "を"), ("nn", "ん"),
        ("va", "ゔぁ"), ("vi", "ゔぃ"), ("vu", "ゔ"), ("ve", "ゔぇ"), ("vo", "ゔぉ"),
        ("ji", "じ"), ("fu", "ふ"),
        ("fa", "ふぁ"), ("fi", "ふぃ"), ("fe", "ふぇ"), ("fo", "ふぉ"),
        ("wi", "うぃ"), ("we", "うぇ"),
    ];
    const ONE: &[(&str, &str)] = &[
        ("a", "あ"), ("i", "い"), ("u", "う"), ("e", "え"), ("o", "お"),
        ("n", "ん"), ("-", "ー"),
    ];
    while i < s.len() {
        // vowel extenders / double consonants
        if i + 2 < s.len() && s[i] == s[i + 1] && !"aiueon".contains(s[i]) {
            out.push('っ');
            i += 1;
            continue;
        }
        let mut matched = false;
        for (len, table) in [(3usize, TRI), (2usize, TWO), (1usize, ONE)] {
            if i + len > s.len() {
                continue;
            }
            let chunk: String = s[i..i + len].iter().collect();
            if let Some((_, kana)) = table.iter().find(|(r, _)| *r == chunk) {
                out.push_str(kana);
                i += len;
                matched = true;
                break;
            }
        }
        if !matched {
            if s[i].is_ascii_whitespace() {
                out.push(' ');
            } else if !s[i].is_ascii() {
                out.push(s[i]);
            }
            i += 1;
        }
    }
    out
}

/// Rough mora count of a lyric token; NEUTRINO wants one mora per note.
pub fn mora_count(lyric: &str) -> usize {
    let mut n = 0;
    let mut chars = lyric.chars().peekable();
    while let Some(c) = chars.next() {
        if matches!(c, 'ゃ' | 'ゅ' | 'ょ' | 'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ' | 'ー') {
            continue;
        }
        if c.is_whitespace() {
            continue;
        }
        n += 1;
        let _ = chars.peek();
    }
    n
}

/// Katakana to hiragana. NEUTRINO understands both, but the editor keeps one form.
pub fn kata_to_hira(s: &str) -> String {
    s.chars()
        .map(|c| {
            if ('\u{30A1}'..='\u{30F6}').contains(&c) {
                char::from_u32(c as u32 - 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

/// Convert what the user typed into a single kana mora when possible.
/// `None` means the text is still half-typed romaji ("s") or empty.
pub fn lyric_from_input(s: &str) -> Option<String> {
    let t = s.trim();
    let mut out = if t.chars().any(|c| c.is_ascii_alphabetic()) {
        romaji_to_kana(t)
    } else {
        t.to_string()
    };
    out = kata_to_hira(&out);
    let cleaned: String = out
        .chars()
        .filter(|c| is_kana(*c) || *c == 'ー' || c.is_ascii_alphabetic())
        .collect();
    if cleaned.is_empty() || cleaned.chars().any(|c| c.is_ascii_alphabetic()) {
        None
    } else {
        Some(cleaned)
    }
}

/// The syllable table the engine actually understands, read from
/// settings/dic/japanese.utf_8.table. A lyric outside this table makes
/// musicXMLtoLabel stop with "There is undefined lyric" — notably the long-vowel
/// mark `ー` is *not* a lyric on its own.
pub struct LyricTable {
    valid: HashSet<String>,
    /// kana -> the vowel it ends on, used to turn `ー` into a real mora
    vowel: HashMap<char, char>,
}

impl LyricTable {
    pub fn empty() -> Self {
        LyricTable {
            valid: HashSet::new(),
            vowel: HashMap::new(),
        }
    }

    pub fn load(dic_dir: &Path) -> Self {
        let mut t = Self::empty();
        let Ok(txt) = std::fs::read_to_string(dic_dir.join("japanese.utf_8.table")) else {
            return t;
        };
        for line in txt.lines() {
            let mut it = line.split_whitespace();
            let Some(lyric) = it.next() else { continue };
            let phones: Vec<&str> = it.collect();
            if phones.is_empty() || lyric.trim().is_empty() {
                continue;
            }
            let hira = kata_to_hira(lyric);
            t.valid.insert(hira.clone());
            if hira.chars().count() == 1 {
                if let Some(v) = phones
                    .iter()
                    .rev()
                    .find(|p| matches!(**p, "a" | "i" | "u" | "e" | "o" | "N"))
                {
                    t.vowel.insert(
                        hira.chars().next().unwrap(),
                        match *v {
                            "a" => 'あ',
                            "i" => 'い',
                            "u" => 'う',
                            "e" => 'え',
                            "o" => 'お',
                            _ => 'ん',
                        },
                    );
                }
            }
        }
        t
    }

    /// One mora the engine can pronounce.
    pub fn knows(&self, mora: &str) -> bool {
        if !mora.chars().all(is_kana) || mora.is_empty() {
            return false;
        }
        self.valid.is_empty() || self.valid.contains(mora)
    }

    fn vowel_of(&self, kana: char) -> Option<char> {
        self.vowel.get(&kana).copied()
    }
}

/// Vowel of a kana from the gojuon rows, used when the dictionary is not loaded.
fn default_vowel(c: char) -> Option<char> {
    const A: &str = "あかさたなはまやらわがざだばぱぁゃゎ";
    const I: &str = "いきしちにひみりぎじぢびぴぃ";
    const U: &str = "うくすつぬふむゆるぐずづぶぷゔぅゅ";
    const E: &str = "えけせてねへめれげぜでべぺぇ";
    const O: &str = "おこそとのほもよろをごぞどぼぽぉょ";
    if A.contains(c) {
        Some('あ')
    } else if I.contains(c) {
        Some('い')
    } else if U.contains(c) {
        Some('う')
    } else if E.contains(c) {
        Some('え')
    } else if O.contains(c) {
        Some('お')
    } else if c == 'ん' {
        Some('ん')
    } else {
        None
    }
}

/// `ー` and `〜` repeat the previous vowel ("らー" is sung "らあ"), so they can
/// never reach the engine as a lyric of their own.
fn expand_long_vowels(s: &str, table: Option<&LyricTable>) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c == 'ー' || c == '〜' {
            let v = out
                .chars()
                .last()
                .and_then(|p| {
                    table
                        .and_then(|t| t.vowel_of(p))
                        .or_else(|| default_vowel(p))
                })
                .unwrap_or('あ');
            out.push(v);
        } else {
            out.push(c);
        }
    }
    out
}

/// Everything the user may type, reduced to pure hiragana (possibly empty).
fn normalize_core(s: &str, table: Option<&LyricTable>) -> String {
    let t = s.trim();
    if t.is_empty() {
        return String::new();
    }
    let out = if t.chars().any(|c| c.is_ascii_alphabetic()) {
        romaji_to_kana(t)
    } else {
        t.to_string()
    };
    let out = kata_to_hira(&out);
    let out = expand_long_vowels(&out, table);
    out.chars().filter(|c| is_kana(*c)).collect()
}

/// Force a lyric into one or more kana: romaji and katakana are converted, `ー`
/// becomes its vowel, stray characters are dropped and a blank lyric gets a
/// default syllable so the engine never refuses the score.
pub fn normalize_lyric_t(s: &str, table: Option<&LyricTable>) -> String {
    let cleaned = normalize_core(s, table);
    if cleaned.is_empty() {
        "ら".into()
    } else {
        cleaned
    }
}

pub fn normalize_lyric(s: &str) -> String {
    normalize_lyric_t(s, None)
}

/// Split a lyric into morae: a small ゃゅょ attaches to the kana before it.
pub fn split_morae(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in s.chars().filter(|c| !c.is_whitespace()) {
        if matches!(c, 'ゃ' | 'ゅ' | 'ょ' | 'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ') && !out.is_empty() {
            if let Some(last) = out.last_mut() {
                last.push(c);
            }
        } else {
            out.push(c.to_string());
        }
    }
    out
}

/// A single consonant such as `r` or `t`: NEUTRINO only sings syllables, so the
/// closest it can do is the short syllable that starts with that consonant
/// ("r" -> る). Returned only for a bare consonant cluster.
pub fn consonant_kana(s: &str) -> Option<String> {
    let l = s.trim().to_ascii_lowercase();
    let kana = match l.as_str() {
        "k" => "く",
        "g" => "ぐ",
        "s" => "す",
        "z" => "ず",
        "t" => "つ",
        "d" => "づ",
        "n" => "ん",
        "h" => "ふ",
        "b" => "ぶ",
        "p" => "ぷ",
        "m" => "む",
        "y" => "や",
        "r" => "る",
        "w" => "わ",
        "f" => "ふ",
        "j" => "じ",
        "v" => "ゔ",
        "sh" => "し",
        "ch" => "ち",
        "ts" => "つ",
        "ky" => "き",
        "gy" => "ぎ",
        "ny" => "に",
        "hy" => "ひ",
        "by" => "び",
        "py" => "ぴ",
        "my" => "み",
        "ry" => "り",
        "dj" => "ぢ",
        _ => return None,
    };
    Some(kana.to_string())
}

/// The lyric to store when the user presses Enter: romaji, katakana, a bare
/// consonant, or a fallback syllable for anything else.
pub fn commit_lyric(s: &str) -> String {
    let t = s.trim();
    if t.is_empty() {
        return "ら".into();
    }
    if let Some(kana) = lyric_from_input(t) {
        return kana;
    }
    if let Some(kana) = consonant_kana(t) {
        return kana;
    }
    normalize_lyric(t)
}

/// Make a note list renderable: one kana mora per note, every mora known to the
/// engine, timings finite and inside sane bounds. Multi-mora lyrics are split
/// across the note's length. Returns how many notes were repaired.
/// The part of a curve that covers `lo`..`hi` of the note, rescaled to that
/// piece, so a note split into several morae keeps the line drawn across it.
fn bends_between(note: &Note, lo: f32, hi: f32) -> Vec<Bend> {
    if note.bends.is_empty() {
        return Vec::new();
    }
    let steps = 12;
    let mut out: Vec<Bend> = Vec::with_capacity(steps + 1);
    for k in 0..=steps {
        let t = lo + (hi - lo) * k as f32 / steps as f32;
        out.push(Bend {
            at: k as f32 / steps as f32,
            semitones: note.bend_at(t),
        });
    }
    if out.iter().all(|b| b.semitones.abs() < 0.01) {
        out.clear();
    }
    out
}

pub fn prepare_notes(notes: &[Note], table: Option<&LyricTable>) -> (Vec<Note>, usize) {
    let mut out: Vec<Note> = Vec::with_capacity(notes.len());
    let mut fixed = 0;
    let mut fallback = "ら".to_string();
    for n in notes {
        if !n.start.is_finite() || !n.dur.is_finite() || n.dur <= 0.0 {
            fixed += 1;
            continue;
        }
        let start = n.start.clamp(0.0, 2000.0);
        let dur = n.dur.clamp(0.02, 64.0);
        let pitch = n.pitch.clamp(12, 108);
        let want = normalize_lyric_t(&n.lyric, table);
        if want != n.lyric.trim() {
            fixed += 1;
        }
        let mut morae = split_morae(&want);
        if morae.is_empty() {
            morae.push(fallback.clone());
        }
        if morae.len() > 1 {
            fixed += 1;
        }
        // a whole sentence on one note would otherwise explode into hundreds of
        // notes (and a label the engine cannot allocate)
        if morae.len() > 8 {
            morae.truncate(8);
            fixed += 1;
        }
        for m in morae.iter_mut() {
            let ok = match table {
                Some(t) => t.knows(m),
                None => m.chars().all(is_kana),
            };
            if !ok {
                *m = fallback.clone();
                fixed += 1;
            }
        }
        let per = dur / morae.len() as f64;
        for (k, m) in morae.iter().enumerate() {
            // the drawn curve belongs to the note as a whole: a note that is
            // sung as several morae keeps the section of the line over each of
            // them, so what the roll shows is what the engine sings
            let bends = if morae.len() == 1 {
                n.bends.clone()
            } else {
                let len = morae.len() as f32;
                bends_between(n, k as f32 / len, (k + 1) as f32 / len)
            };
            let vibrato = match (morae.len(), n.vibrato) {
                (1, v) => v,
                (len, Some(v)) => v.slice(k as f32 / len as f32, (k + 1) as f32 / len as f32),
                (_, None) => None,
            };
            out.push(Note {
                start: start + per * k as f64,
                dur: per,
                pitch,
                lyric: m.clone(),
                bends,
                vibrato,
            });
        }
        if let Some(last) = out.last() {
            fallback = last.lyric.clone();
        }
    }
    (out, fixed)
}

pub fn is_kana(c: char) -> bool {
    ('\u{3041}'..='\u{3096}').contains(&c) || ('\u{30A1}'..='\u{30FA}').contains(&c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vibrato_swings_the_end_of_a_note_and_leaves_its_head_straight() {
        let n = Note {
            bends: Vec::new(),
            vibrato: Some(Vibrato {
                length: 60.0,
                period: 100.0,
                depth: 50.0,
                fade_in: 0.0,
                fade_out: 0.0,
                shift: 0.0,
                drift: 0.0,
                volume_link: 0.0,
            }),
            start: 0.0,
            dur: 1.0,
            pitch: 60,
            lyric: "あ".into(),
        };
        // a one-second note with a 100 ms period swings ten times, over the last
        // 60 % of it: the head and the moment the wave starts stay on pitch
        assert_eq!(n.pitch_at(0.2, 1.0), 0.0, "the head stays on pitch");
        assert!(
            n.pitch_at(0.4, 1.0).abs() < 1e-4,
            "and so does the moment it starts: {}",
            n.pitch_at(0.4, 1.0)
        );
        // depth is in cents, so the swing is half a semitone each way
        assert!((n.pitch_at(0.425, 1.0) - 0.5).abs() < 0.02, "{}", n.pitch_at(0.425, 1.0));
        assert!((n.pitch_at(0.475, 1.0) + 0.5).abs() < 0.02);
        assert!((n.pitch_at(0.525, 1.0) - 0.5).abs() < 0.02, "and it keeps swinging");
    }

    #[test]
    fn the_fades_let_the_wave_arrive_and_leave() {
        let n = Note {
            bends: Vec::new(),
            vibrato: Some(Vibrato {
                length: 100.0,
                period: 100.0,
                depth: 40.0,
                fade_in: 25.0,
                fade_out: 25.0,
                shift: 0.0,
                drift: 0.0,
                volume_link: 0.0,
            }),
            start: 0.0,
            dur: 1.0,
            pitch: 60,
            lyric: "あ".into(),
        };
        let peak = |lo: usize, hi: usize| {
            (lo..hi)
                .map(|k| n.pitch_at(k as f32 / 1000.0, 1.0).abs())
                .fold(0.0f32, f32::max)
        };
        let (arrive, hold, leave) = (peak(1, 250), peak(250, 750), peak(750, 999));
        assert!(hold > 0.38, "full depth in the middle: {hold}");
        assert!(arrive < hold - 0.03, "the fade-in holds it back: {arrive}");
        assert!(leave < hold - 0.03, "so does the fade-out: {leave}");
        assert!(n.pitch_at(0.0, 1.0).abs() < 1e-6);
        assert!(n.pitch_at(1.0, 1.0).abs() < 1e-6);
    }

    #[test]
    fn volume_link_moves_the_level_with_the_wave() {
        let v = Vibrato {
            length: 100.0,
            period: 200.0,
            depth: 30.0,
            fade_in: 0.0,
            fade_out: 0.0,
            shift: 0.0,
            drift: 0.0,
            volume_link: 100.0,
        };
        // one cycle is a tenth of the note: a quarter into it is the crest
        assert!((v.volume_at(0.025, 0.1) - 1.2).abs() < 0.02);
        assert!((v.volume_at(0.075, 0.1) - 0.2).abs() < 0.02);
        let mut quiet = v;
        quiet.volume_link = 0.0;
        assert_eq!(quiet.volume_at(0.025, 0.1), 1.0, "off leaves the level alone");
    }

    #[test]
    fn a_vibrato_reaches_the_notes_the_engine_sings() {
        let plain = Note {
            bends: Vec::new(),
            vibrato: Some(Vibrato::default()),
            start: 0.0,
            dur: 1.0,
            pitch: 60,
            lyric: "あ".into(),
        };
        let (out, _) = prepare_notes(&[plain], None);
        assert_eq!(out.len(), 1);
        assert!(out[0].vibrato.is_some(), "one mora keeps its vibrato");

        let mut v = Vibrato::default();
        v.length = 40.0;
        let word = Note {
            bends: Vec::new(),
            vibrato: Some(v),
            start: 0.0,
            dur: 1.0,
            pitch: 60,
            lyric: "ほし".into(),
        };
        let (out, _) = prepare_notes(&[word], None);
        assert!(out.len() >= 2, "{:?}", out.len());
        assert!(out[0].vibrato.is_none(), "the first half is outside the window");
        assert!(out.last().unwrap().vibrato.is_some(), "the second half carries it");
    }

    #[test]
    fn a_pitch_curve_interpolates_and_holds_its_ends() {
        let mut n = Note {
            bends: Vec::new(), vibrato: None,
            start: 0.0,
            dur: 1.0,
            pitch: 60,
            lyric: "あ".into(),
        };
        assert_eq!(n.bend_at(0.5), 0.0, "no curve means the note's own pitch");
        n.bends = vec![
            Bend { at: 0.25, semitones: -2.0 },
            Bend { at: 0.75, semitones: 2.0 },
        ];
        assert_eq!(n.bend_at(0.0), -2.0, "the head is held flat");
        assert_eq!(n.bend_at(1.0), 2.0, "so is the tail");
        assert!((n.bend_at(0.5)).abs() < 1e-6, "and the middle interpolates");
        assert!((n.bend_at(0.75) - 2.0).abs() < 1e-6);
    }

    #[test]
    fn romaji_typing_becomes_kana_only_when_complete() {
        assert_eq!(lyric_from_input("s"), None);
        assert_eq!(lyric_from_input("so").as_deref(), Some("そ"));
        assert_eq!(lyric_from_input("shi").as_deref(), Some("し"));
        assert_eq!(lyric_from_input("chi").as_deref(), Some("ち"));
        assert_eq!(lyric_from_input("fu").as_deref(), Some("ふ"));
        assert_eq!(lyric_from_input("ji").as_deref(), Some("じ"));
        assert_eq!(lyric_from_input("kyo").as_deref(), Some("きょ"));
        assert_eq!(lyric_from_input("ラ").as_deref(), Some("ら"));
        assert_eq!(lyric_from_input("va").as_deref(), Some("ゔぁ"));
        assert_eq!(lyric_from_input("vi").as_deref(), Some("ゔぃ"));
        assert_eq!(lyric_from_input("vu").as_deref(), Some("ゔ"));
        assert_eq!(lyric_from_input("ve").as_deref(), Some("ゔぇ"));
        assert_eq!(lyric_from_input("vo").as_deref(), Some("ゔぉ"));
        assert_eq!(lyric_from_input("").as_deref(), None);
    }

    #[test]
    fn blank_and_odd_lyrics_get_a_mora() {
        assert_eq!(normalize_lyric(""), "ら");
        assert_eq!(normalize_lyric("  "), "ら");
        assert_eq!(normalize_lyric("!!"), "ら");
        assert_eq!(normalize_lyric("merrow"), "めっろ");
        assert_eq!(normalize_lyric("キョ"), "きょ");
        // the long-vowel mark is not a lyric on its own: repeat the vowel
        assert_eq!(normalize_lyric("ー"), "あ");
        assert_eq!(normalize_lyric("らー"), "らあ");
        assert_eq!(normalize_lyric("そー"), "そお");
    }

    #[test]
    fn bare_consonants_become_a_short_syllable() {
        assert_eq!(commit_lyric("r"), "る");
        assert_eq!(commit_lyric("t"), "つ");
        assert_eq!(commit_lyric("sh"), "し");
        assert_eq!(commit_lyric("ra"), "ら");
        assert_eq!(commit_lyric(""), "ら");
    }

    #[test]
    fn multi_mora_lyrics_are_split_across_the_note() {
        let notes = vec![Note { bends: Vec::new(), vibrato: None, start: 0.0, dur: 2.0, pitch: 60, lyric: "ほし".into() }];
        let (out, fixed) = prepare_notes(&notes, None);
        assert_eq!(fixed, 1);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].lyric, "ほ");
        assert_eq!(out[1].lyric, "し");
        assert!((out[1].start - 1.0).abs() < 1e-9);
    }

    #[test]
    fn unknown_lyrics_are_replaced_with_a_syllable_the_engine_knows() {
        let table = LyricTable::load(&Path::new("../settings/dic"));
        let notes = vec![
            Note { bends: Vec::new(), vibrato: None, start: 0.0, dur: 1.0, pitch: 60, lyric: "ー".into() },
            Note { bends: Vec::new(), vibrato: None, start: 1.0, dur: 1.0, pitch: 60, lyric: "" .into() },
        ];
        let (out, fixed) = prepare_notes(&notes, Some(&table));
        assert!(fixed >= 2);
        assert_eq!(out.len(), 2);
        for n in &out {
            assert!(table.knows(&n.lyric), "{} is not in the dictionary", n.lyric);
        }
    }

    #[test]
    fn a_curve_survives_into_the_notes_the_engine_sings() {
        let mut n = Note {
            bends: Vec::new(), vibrato: None,
            start: 0.0,
            dur: 2.0,
            pitch: 60,
            lyric: "ほし".into(),
        };
        n.bends = vec![
            Bend { at: 0.0, semitones: 0.0 },
            Bend { at: 1.0, semitones: 4.0 },
        ];
        let (out, _) = prepare_notes(std::slice::from_ref(&n), None);
        assert_eq!(out.len(), 2);
        // the line is split with the note: each mora keeps its own part of it
        assert!(out[0].bend_at(0.0).abs() < 0.2, "{:?}", out[0].bends);
        assert!(out[0].bend_at(1.0) > 1.5, "{:?}", out[0].bends);
        assert!(out[1].bend_at(1.0) > 3.5, "{:?}", out[1].bends);

        // a one-mora note keeps exactly the curve the roll drew
        let one = Note { lyric: "ほ".into(), dur: 1.0, ..n.clone() };
        let (out, _) = prepare_notes(&[one], None);
        assert_eq!(out[0].bends, n.bends);
    }

    #[test]
    fn silly_timings_are_clamped() {
        let notes = vec![Note { bends: Vec::new(), vibrato: None, start: -5.0, dur: 1e9, pitch: 300, lyric: "あ".into() }];
        let (out, _) = prepare_notes(&notes, None);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].start, 0.0);
        assert!(out[0].dur <= 64.0);
        assert_eq!(out[0].pitch, 108);
    }
}
