//! Minimal MusicXML 2.0 partwise writer.
//!
//! NEUTRINO's score converter (musicXMLtoLabel) wants monophonic, one-mora-per-note
//! input with explicit rests filling every gap, no overlapping notes, and measures
//! that each sum to exactly one bar.

use crate::model::Note;

const DIV: i32 = 960; // divisions per quarter note

fn beat_to_div(beats: f64) -> i32 {
    (beats * DIV as f64).round().max(1.0) as i32
}

fn pitch_xml(midi: i32) -> String {
    const NAMES: [(&str, i32); 12] = [
        ("C", 0),
        ("C", 1),
        ("D", 0),
        ("D", 1),
        ("E", 0),
        ("F", 0),
        ("F", 1),
        ("G", 0),
        ("G", 1),
        ("A", 0),
        ("A", 1),
        ("B", 0),
    ];
    let m = midi.clamp(0, 127);
    let octave = m / 12 - 1;
    let (step, alter) = NAMES[(m % 12) as usize];
    if alter != 0 {
        format!(
            "<pitch><step>{}</step><alter>{}</alter><octave>{}</octave></pitch>",
            step, alter, octave
        )
    } else {
        format!(
            "<pitch><step>{}</step><octave>{}</octave></pitch>",
            step, octave
        )
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn rest(dur: i32) -> String {
    format!(
        "<note><rest/><duration>{}</duration><voice>1</voice></note>",
        dur
    )
}

/// One piece of a note. Notes that cross a bar line are written as tied pieces
/// (Sinsy/NEUTRINO convention: `syllabic begin` carries the text, `end` is empty),
/// so the label converter still sees a single mora.
fn note_piece(n: &Note, transpose: i32, dur: i32, first: bool, last: bool, single: bool) -> String {
    let lyric = if n.lyric.trim().is_empty() {
        "ー".to_string()
    } else {
        n.lyric.trim().to_string()
    };
    let mut ties = String::new();
    let mut tied = String::new();
    if !single {
        if first {
            ties.push_str("<tie type=\"start\"/>");
            tied.push_str("<tied type=\"start\"/>");
        }
        if last {
            ties.push_str("<tie type=\"stop\"/>");
            tied.push_str("<tied type=\"stop\"/>");
        }
        if !first && !last {
            ties.push_str("<tie type=\"stop\"/><tie type=\"start\"/>");
            tied.push_str("<tied type=\"stop\"/><tied type=\"start\"/>");
        }
    }
    let notations = if tied.is_empty() {
        String::new()
    } else {
        format!("<notations>{}</notations>", tied)
    };
    let (syllabic, text) = if single {
        ("single", xml_escape(&lyric))
    } else if first {
        ("begin", xml_escape(&lyric))
    } else {
        ("end", String::new())
    };
    format!(
        "<note>{}<duration>{}</duration><voice>1</voice>{}<lyric><syllabic>{}</syllabic><text>{}</text></lyric>{}</note>",
        pitch_xml(n.pitch + transpose),
        dur,
        ties,
        syllabic,
        text,
        notations
    )
}

struct Writer {
    body: String,
    measure: i32,
    pos: i32,
    bar: i32,
    tempo: f64,
    beats: u32,
    beat_unit: u32,
    open: bool,
}

impl Writer {
    fn header(&self, first: bool) -> String {
        let mut s = format!("<measure number=\"{}\">", self.measure);
        if first {
            s.push_str(&format!(
                "<attributes><divisions>{}</divisions><key><fifths>0</fifths><mode>major</mode></key><time><beats>{}</beats><beat-type>{}</beat-type></time></attributes>",
                DIV, self.beats, self.beat_unit
            ));
            s.push_str(&format!("<sound tempo=\"{}\"/>", self.tempo));
        }
        s
    }

    /// Append one element, opening a measure if needed and closing it on a bar line.
    fn add(&mut self, xml: &str, dur: i32) {
        if !self.open {
            self.body.push_str(&self.header(false));
            self.open = true;
        }
        self.body.push_str(xml);
        self.pos += dur;
        if self.bar > 0 && self.pos % self.bar == 0 {
            self.body.push_str("</measure>\n");
            self.measure += 1;
            self.open = false;
        }
    }

    fn rest_to(&mut self, mut gap: i32) {
        while gap > 0 {
            let room = self.bar - self.pos % self.bar;
            let take = gap.min(room);
            self.add(&rest(take), take);
            gap -= take;
        }
    }

    /// Emit a note, splitting it into tied pieces at bar lines.
    fn note(&mut self, n: &Note, transpose: i32, dur: i32) {
        let mut pieces: Vec<i32> = Vec::new();
        let mut pos = self.pos;
        let mut left = dur;
        while left > 0 {
            let room = self.bar - pos % self.bar;
            let take = left.min(room);
            pieces.push(take);
            left -= take;
            pos += take;
        }
        let count = pieces.len();
        for (k, take) in pieces.into_iter().enumerate() {
            let xml = note_piece(n, transpose, take, k == 0, k + 1 == count, count == 1);
            self.add(&xml, take);
        }
    }
}

/// Build a complete score for one vocal track.
pub fn write_score(
    notes: &[Note],
    tempo: f64,
    beats_per_bar: u32,
    beat_unit: u32,
    transpose: i32,
) -> String {
    let tempo = tempo.clamp(20.0, 400.0);
    let transpose = transpose.clamp(-36, 36);
    let mut sorted: Vec<Note> = notes.to_vec();
    sorted.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap());

    let bar = ((beats_per_bar as f64 * DIV as f64 * 4.0 / beat_unit as f64).round() as i32).max(DIV);

    let mut w = Writer {
        body: String::new(),
        measure: 1,
        pos: 0,
        bar,
        tempo,
        beats: beats_per_bar,
        beat_unit,
        open: false,
    };
    w.body.push_str(&w.header(true));
    w.open = true;

    // one full bar of lead-in silence
    w.add(&rest(bar), bar);

    for n in &sorted {
        let mut start = beat_to_div(n.start) + bar;
        if start < w.pos {
            start = w.pos;
        }
        let mut dur = beat_to_div(n.dur).max(60);
        if start + dur <= w.pos {
            continue;
        }
        if start + dur - w.pos < 60 {
            dur = 60;
        }
        w.rest_to(start - w.pos);
        w.note(n, transpose, dur);
    }

    // tail silence, then close whatever is still open
    let tail = bar;
    w.add(&rest(tail), tail);
    if w.open {
        w.body.push_str("</measure>\n");
    }

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><!DOCTYPE score-partwise PUBLIC \"-//Recordare//DTD MusicXML 2.0 Partwise//EN\" \"http://www.musicxml.org/dtds/partwise.dtd\">\n<score-partwise version=\"2.0\"><identification><encoding><software>NEUTRON</software></encoding></identification><part-list><score-part id=\"P1\"><part-name>Vocal</part-name></score-part></part-list><part id=\"P1\">\n{}</part></score-partwise>",
        w.body
    )
}
