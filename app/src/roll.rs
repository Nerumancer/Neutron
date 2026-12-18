//! Piano-roll canvas: draws the grid and notes, handles note creation, dragging,
//! resizing, ruler seeking and the rendered F0 curve overlay.

use crate::audio;
use crate::model::{Bend, Note, Project, TrackKind};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2};

pub struct Roll {
    pub ppb: f32,
    pub scroll_beat: f64,
    /// lowest visible MIDI pitch
    pub scroll_pitch: f64,
    /// primary (last clicked) note: the one the lyric box edits
    pub selected: Option<usize>,
    /// every selected note, including the primary one
    pub multi: Vec<usize>,
    pub snap: f64,
    pub show_f0: bool,
    /// height of the ghost strip at the bottom of the roll, as a fraction
    /// of the roll height
    pub ghost_size: f32,
    /// how much of that strip hangs below the bottom edge: 0.5 shows
    /// half of it, 0 shows all of it, 1 hides it
    pub ghost_offset: f32,
    pub drag: Option<Drag>,
    pub tool: Tool,
    pub kb_w: f32,
    pub ruler_h: f32,
    pub row_h: f32,
    /// pitch of the last key that sounded, and when, for the press animation
    pub key_flash: Option<(i32, std::time::Instant)>,
    /// highlight colour for pressed keys, taken from the app accent
    pub accent: Color32,
    /// the theme colour, kept dark: it tints the canvas, the lanes and the ruler
    pub tint: Color32,
    /// a press has already been handled: holding the button must not repeat it
    press_handled: bool,
}

#[derive(Clone, Debug)]
enum Drag {
    /// move every selected note together
    Move {
        grab_beat: f64,
        grab_pitch: i32,
        orig: Vec<(usize, f64, i32)>,
    },
    Resize {
        note: usize,
        orig_start: f64,
    },
    /// one free stroke across the roll: `prev` is the beat and pitch the stroke
    /// last touched (so a quick drag still fills the gap) and `touched` are the
    /// notes it has entered, whose old curves were cleared on the way in
    Bend {
        prev: (f64, f64),
        touched: Vec<usize>,
    },
    Pan {
        last: Pos2,
        beat: f64,
        pitch: f64,
    },
    /// ctrl + middle drag: zoom both axes around the grabbed point
    Zoom {
        start: Pos2,
        ppb0: f32,
        row0: f32,
        beat0: f64,
        pitch0: f64,
    },
    /// left drag on empty grid: rubber-band selection
    Band {
        start: Pos2,
    },
    /// dragging the playhead (from the ruler or the line itself)
    Scrub,
    /// holding a piano key down: the press is already handled
    Key { pitch: i32 },
}

/// Which mouse gesture set the roll is in, OpenUtau style.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    /// click or drag on the empty grid to add a note
    #[default]
    Create,
    /// select, move and resize notes; a drag on empty grid box-selects
    Move,
    /// click a note to split it at that beat
    Cut,
    /// draw a note's pitch curve: drag to set it, right-click to reset
    Pitch,
}

#[derive(Default)]
pub struct Ev {
    pub changed: bool,
    pub seek: Option<f64>,
    pub commit_undo: bool,
    /// note the user just clicked (or created): play its pitch for auditioning
    pub audition: Option<usize>,
    /// pitch of the keyboard key that was pressed
    pub audition_pitch: Option<i32>,
}

impl Default for Roll {
    fn default() -> Self {
        Roll {
            ppb: 64.0,
            scroll_beat: -1.0,
            scroll_pitch: 45.0,
            selected: None,
            multi: Vec::new(),
            snap: 0.5,
            show_f0: true,
            ghost_size: 0.22,
            ghost_offset: 0.5,
            drag: None,
            tool: Tool::Create,
            kb_w: 56.0,
            ruler_h: 26.0,
            row_h: 15.0,
            key_flash: None,
            accent: Color32::from_rgb(118, 198, 255),
            tint: Color32::from_rgb(24, 25, 30),
            press_handled: false,
        }
    }
}

const BLACK: &[i32] = &[1, 3, 6, 8, 10];

fn is_black(p: i32) -> bool {
    BLACK.contains(&(p.rem_euclid(12)))
}

fn pitch_name(p: i32) -> String {
    const N: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    format!("{}{}", N[(p.rem_euclid(12)) as usize], p / 12 - 1)
}

/// Linear blend between two colours.
fn mix_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

pub fn snap_to(v: f64, step: f64) -> f64 {
    if step <= 0.0 {
        v
    } else {
        (v / step).round() * step
    }
}

struct Geo {
    grid_left: f32,
    grid_top: f32,
    grid_w: f32,
    right: f32,
    bottom: f32,
    top_pitch: f64,
    scroll_beat: f64,
    ppb: f32,
    row_h: f32,
}

impl Geo {
    fn x(&self, b: f64) -> f32 {
        self.grid_left + ((b - self.scroll_beat) as f32) * self.ppb
    }
    fn beat(&self, x: f32) -> f64 {
        self.scroll_beat + ((x - self.grid_left) / self.ppb) as f64
    }
    fn y(&self, p: f64) -> f32 {
        self.grid_top + (self.top_pitch - p) as f32 * self.row_h
    }
    fn pitch(&self, y: f32) -> f64 {
        self.top_pitch - ((y - self.grid_top) / self.row_h) as f64
    }
    fn rect(&self, n: &Note) -> Rect {
        let y = self.y(n.pitch as f64);
        Rect::from_min_max(
            Pos2::new(self.x(n.start), y),
            Pos2::new(self.x(n.end()).max(self.x(n.start) + 3.0), y + self.row_h - 2.0),
        )
    }
    fn hit(&self, project: &Project, track: usize, pos: Pos2) -> Option<usize> {
        let t = project.tracks.get(track)?;
        (0..t.notes.len()).rev().find(|&i| self.rect(&t.notes[i]).contains(pos))
    }
}

/// How close to a note's right edge a press counts as a resize. Scaled to the
/// note, so a short note is still mostly draggable instead of being all handle.
fn resize_zone(width: f32) -> f32 {
    if width < 20.0 {
        0.0
    } else {
        (width * 0.25).clamp(3.0, 7.0)
    }
}

impl Roll {
    pub fn clear_selection(&mut self) {
        self.selected = None;
        self.multi.clear();
    }

    /// Light up a key on the keyboard strip (also used when a note is clicked).
    pub fn flash_key(&mut self, pitch: i32) {
        self.key_flash = Some((pitch, std::time::Instant::now()));
    }

    pub fn select_one(&mut self, i: usize) {
        self.selected = Some(i);
        self.multi.clear();
        self.multi.push(i);
    }

    /// Add a note at the pointer, reusing the lyric of the current selection.
    fn add_note_at(
        &mut self,
        project: &mut Project,
        track_idx: usize,
        geo: &Geo,
        pos: Pos2,
    ) -> Option<usize> {
        let snap = self.snap;
        let mut start = snap_to(geo.beat(pos.x), snap).max(0.0);
        let pitch = (geo.pitch(pos.y).round() as i32).clamp(12, 108);
        // notes never overlap: the new one begins where the note under the
        // click ends. Doing that here (not in normalize_track) keeps the start
        // we look the note up by, so a held press cannot create it again
        if let Some(t) = project.tracks.get(track_idx) {
            let mut prev_end = -1.0f64;
            for n in t.notes.iter().filter(|n| n.start <= start + 1e-9) {
                prev_end = prev_end.max(n.end());
            }
            start = start.max(prev_end);
        }
        let lyric = self
            .selected
            .and_then(|i| project.tracks[track_idx].notes.get(i))
            .map(|n| n.lyric.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "ら".into());
        project.tracks[track_idx].notes.push(Note {
            start,
            dur: snap.max(0.25),
            pitch,
            lyric,
            bends: Vec::new(), vibrato: None,
        });
        project.normalize_track(track_idx);
        // rounding may move the start by a hair, so take the closest note of
        // that pitch: it can only be the one just added
        let i = project.tracks[track_idx]
            .notes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.pitch == pitch)
            .min_by(|a, b| {
                (a.1.start - start)
                    .abs()
                    .total_cmp(&(b.1.start - start).abs())
            })
            .map(|(i, _)| i)?;
        self.select_one(i);
        Some(i)
    }

    /// Paint one stroke of the pitch line: every note the stroke crosses gets
    /// the part of the line that lies over it, so a curve can be drawn across
    /// the whole roll in one gesture instead of note by note. A note is cleared
    /// the first time the stroke reaches it, so redrawing replaces the shape it
    /// had. Points are laid down every 1% of a note, which makes the result
    /// independent of how many mouse events the drag happened to produce.
    fn paint_bend(
        &mut self,
        project: &mut Project,
        track: usize,
        from: Pos2,
        to: Pos2,
        geo: &Geo,
        touched: &mut Vec<usize>,
    ) {
        let (b0, p0) = (geo.beat(from.x), geo.pitch(from.y));
        let (b1, p1) = (geo.beat(to.x), geo.pitch(to.y));
        let (lo, hi) = if b0 <= b1 { (b0, b1) } else { (b1, b0) };
        let count = project.tracks.get(track).map(|t| t.notes.len()).unwrap_or(0);
        for ni in 0..count {
            let (start, dur, pitch) = {
                let n = &project.tracks[track].notes[ni];
                (n.start, n.dur, n.pitch)
            };
            if dur <= 0.0 {
                continue;
            }
            let end = start + dur;
            if end < lo || start > hi {
                continue;
            }
            let note = &mut project.tracks[track].notes[ni];
            if !touched.contains(&ni) {
                touched.push(ni);
                note.bends.clear();
            }
            // the stretch of the stroke over this note
            let a = lo.max(start);
            let z = hi.min(end);
            let steps = ((((z - a) / dur) as f32).abs() * 100.0).ceil().max(1.0) as usize;
            for k in 0..=steps {
                let b = a + (z - a) * (k as f64 / steps as f64);
                let p = if (b1 - b0).abs() < 1e-9 {
                    p1
                } else {
                    p0 + (p1 - p0) * ((b - b0) / (b1 - b0))
                };
                let at = (((b - start) / dur) as f32).clamp(0.0, 1.0);
                let semitones = ((p - pitch as f64) as f32).clamp(-24.0, 24.0);
                note.bends.push(Bend { at, semitones });
            }
            note.bends
                .sort_by(|b, c| b.at.partial_cmp(&c.at).unwrap_or(std::cmp::Ordering::Equal));
            // one point per 1% of the note: a stroke that crosses itself or
            // comes back must not stack duplicates on top of each other
            let mut last = f32::NEG_INFINITY;
            note.bends.retain(|b| {
                let keep = (b.at - last).abs() > 0.01;
                last = b.at;
                keep
            });
        }
    }

    /// Split a note where the cut tool was clicked.
    fn split_note(
        &mut self,
        project: &mut Project,
        track_idx: usize,
        ni: usize,
        pos: Pos2,
        geo: &Geo,
    ) -> bool {
        // finer than the edit grid, so short notes can still be cut
        let at = snap_to(geo.beat(pos.x), self.snap.min(0.25));
        let Some(n) = project
            .tracks
            .get(track_idx)
            .and_then(|t| t.notes.get(ni))
            .cloned()
        else {
            return false;
        };
        let min = 0.0625;
        let end = n.end();
        if at <= n.start + min || at >= end - min {
            return false;
        }
        let mut left = n.clone();
        left.dur = at - n.start;
        let mut right = n;
        right.start = at;
        right.dur = end - at;
        project.tracks[track_idx].notes[ni] = left.clone();
        project.tracks[track_idx].notes.push(right);
        project.normalize_track(track_idx);
        let keys = [(left.start, left.pitch, left.dur, left.lyric.clone())];
        self.remap_selection(&project.tracks[track_idx].notes, &keys);
        true
    }

    /// After a sort/merge, point the selection at the same notes again.
    fn remap_selection(&mut self, notes: &[Note], keys: &[(f64, i32, f64, String)]) {
        let mut ids: Vec<usize> = keys
            .iter()
            .filter_map(|(s, p, d, l)| {
                notes.iter().position(|n| {
                    (n.start - s).abs() < 1e-6
                        && n.pitch == *p
                        && (n.dur - d).abs() < 1e-6
                        && &n.lyric == l
                })
            })
            .collect();
        ids.sort_unstable();
        ids.dedup();
        if !ids.is_empty() {
            self.selected = ids.last().copied();
            self.multi = ids;
        }
    }

    pub fn draw(
        &mut self,
        ui: &mut egui::Ui,
        project: &mut Project,
        track_idx: usize,
        f0: Option<&Vec<f32>>,
        tempo: f64,
        playhead_beat: Option<f64>,
        clips: &std::collections::HashMap<String, std::sync::Arc<Vec<f32>>>,
    ) -> Ev {
        let mut ev = Ev::default();
        let full = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(full, Sense::click_and_drag());
        let p = ui.painter_at(full);
        let origin = full.left_top();

        // local mutable copy of the view state, written back at the end
        let mut ppb = self.ppb;
        let mut scroll_beat = self.scroll_beat;
        let mut scroll_pitch = self.scroll_pitch;
        let mut row_h = self.row_h;
        let kb_w = self.kb_w;
        let ruler_h = self.ruler_h;
        let grid_top = origin.y + ruler_h;
        let rows = ((full.height() - ruler_h) / row_h).floor().max(1.0);

        let mut geo = Geo {
            grid_left: origin.x + kb_w,
            grid_top,
            grid_w: (full.width() - kb_w).max(1.0),
            right: full.right(),
            bottom: full.bottom(),
            top_pitch: scroll_pitch + rows as f64,
            scroll_beat,
            ppb,
            row_h,
        };

        // ---------- viewport input ----------
        if resp.hovered() {
            let (scroll, zoom, shift, alt) = ui.input(|i| {
                (
                    i.smooth_scroll_delta,
                    i.zoom_delta(),
                    i.modifiers.shift,
                    i.modifiers.alt,
                )
            });
            if zoom != 1.0 {
                // ctrl+wheel zooms both axes; shift or alt zooms only one, so
                // the time and pitch scales can be set independently
                if shift {
                    ppb = (ppb * zoom).clamp(6.0, 400.0);
                } else if alt {
                    row_h = (row_h * zoom).clamp(6.0, 32.0);
                } else {
                    ppb = (ppb * zoom).clamp(6.0, 400.0);
                    row_h = (row_h * zoom).clamp(6.0, 32.0);
                }
            } else if scroll.y != 0.0 || scroll.x != 0.0 {
                if shift && scroll.y != 0.0 {
                    scroll_beat -= (scroll.y / ppb) as f64;
                } else {
                    scroll_pitch += (scroll.y / row_h) as f64 * 0.6;
                    scroll_beat -= (scroll.x / ppb) as f64;
                }
            }
        }
        scroll_pitch = scroll_pitch.clamp(12.0, 100.0);
        scroll_beat = scroll_beat.clamp(-8.0, 2000.0);
        geo.scroll_beat = scroll_beat;
        geo.ppb = ppb;
        geo.top_pitch = scroll_pitch + rows as f64;

        // ---------- note interaction ----------
        let shift = ui.input(|i| i.modifiers.shift);
        let command = ui.input(|i| i.modifiers.command);
        // anchor the drag on the press itself, not on the first moved frame, so
        // a box selection or note drag starts exactly where the pointer went down
        let primary_down = ui.input(|i| i.pointer.primary_down());
        if !primary_down {
            self.press_handled = false;
        }
        if self.drag.is_none()
            && !self.press_handled
            && (resp.drag_started() || resp.is_pointer_button_down_on())
        {
            if let Some(pos) = resp.interact_pointer_pos() {
                // one press is one action, however long the button stays down
                self.press_handled = true;
                let middle = ui.input(|i| i.pointer.middle_down());
                // the playhead line can be grabbed anywhere it is not covered by a note
                let on_playhead = pos.y >= grid_top
                    && geo.hit(project, track_idx, pos).is_none()
                    && playhead_beat
                        .map(|pb| (geo.x(pb) - pos.x).abs() <= 5.0)
                        .unwrap_or(false);
                if !middle && pos.x < geo.grid_left && pos.y >= grid_top {
                    // the key strip is a piano: pressing a key sounds that pitch
                    let pitch = (geo.pitch(pos.y).round() as i32).clamp(12, 108);
                    ev.audition_pitch = Some(pitch);
                    self.flash_key(pitch);
                    self.drag = Some(Drag::Key { pitch });
                } else if middle {
                    if command {
                        self.drag = Some(Drag::Zoom {
                            start: pos,
                            ppb0: ppb,
                            row0: row_h,
                            beat0: geo.beat(pos.x),
                            pitch0: geo.pitch(pos.y),
                        });
                    } else {
                        self.drag = Some(Drag::Pan {
                            last: pos,
                            beat: scroll_beat,
                            pitch: scroll_pitch,
                        });
                    }
                } else if pos.y < grid_top || on_playhead {
                    // ruler / playhead: scrub instead of selecting anything
                    self.drag = Some(Drag::Scrub);
                    ev.seek = Some(geo.beat(pos.x).max(0.0));
                } else if self.tool != Tool::Move {
                    match self.tool {
                        Tool::Create => {
                            if let Some(ni) = geo.hit(project, track_idx, pos) {
                                // an existing note is selected and heard, so the
                                // lyric box can be typed into right away. A
                                // right press keeps the selection, because that
                                // deletes the whole of it
                                if primary_down {
                                    self.select_one(ni);
                                }
                                ev.audition = Some(ni);
                            } else if let Some(i) =
                                self.add_note_at(project, track_idx, &geo, pos)
                            {
                                let n = project.tracks[track_idx].notes[i].clone();
                                // keep dragging to set the new note's length
                                self.drag = Some(Drag::Resize {
                                    note: i,
                                    orig_start: n.start,
                                });
                                ev.audition = Some(i);
                                ev.changed = true;
                                ev.commit_undo = true;
                            }
                        }
                        // the cut happens on release, so a press only holds
                        Tool::Cut => self.drag = Some(Drag::Key { pitch: -1 }),
                        // draw from scratch: one stroke runs across the roll
                        // and every note it crosses follows it, so a glide over
                        // several notes is one gesture instead of one each
                        Tool::Pitch => {
                            if command {
                                // ctrl-click still picks notes the way the move
                                // tool does, for moving or deleting a group
                                if let Some(ni) = geo.hit(project, track_idx, pos) {
                                    if let Some(k) = self.multi.iter().position(|&i| i == ni) {
                                        self.multi.remove(k);
                                        self.selected = self.multi.last().copied();
                                    } else {
                                        self.multi.push(ni);
                                        self.multi.sort_unstable();
                                        self.selected = Some(ni);
                                    }
                                }
                                self.drag = Some(Drag::Key { pitch: -1 });
                            } else {
                                let mut touched = Vec::new();
                                self.paint_bend(
                                    project,
                                    track_idx,
                                    pos,
                                    pos,
                                    &geo,
                                    &mut touched,
                                );
                                if let Some(ni) = geo.hit(project, track_idx, pos) {
                                    self.select_one(ni);
                                    ev.audition = Some(ni);
                                }
                                self.drag = Some(Drag::Bend {
                                    prev: (geo.beat(pos.x), geo.pitch(pos.y)),
                                    touched,
                                });
                                ev.changed = true;
                                ev.commit_undo = true;
                            }
                        }
                        Tool::Move => {}
                    }
                } else if let Some(ni) = geo.hit(project, track_idx, pos) {
                    // a plain press takes the note (and the rest of a
                    // multi-selection) along; shift/ctrl leaves the selection
                    // for the click handler so it can toggle without twice
                    let was_selected = self.multi.contains(&ni);
                    if !was_selected && !shift && !command {
                        self.multi = vec![ni];
                    }
                    self.selected = Some(ni);
                    let n = project.tracks[track_idx].notes[ni].clone();
                    let r = geo.rect(&n);
                    if (pos.x - r.right()).abs() < resize_zone(r.width()) && self.multi.len() <= 1 {
                        self.drag = Some(Drag::Resize {
                            note: ni,
                            orig_start: n.start,
                        });
                    } else {
                        let orig: Vec<(usize, f64, i32)> = if was_selected || !(shift || command) {
                            self.multi
                                .iter()
                                .filter_map(|&i| {
                                    project.tracks[track_idx]
                                        .notes
                                        .get(i)
                                        .map(|n| (i, n.start, n.pitch))
                                })
                                .collect()
                        } else {
                            vec![(ni, n.start, n.pitch)]
                        };
                        self.drag = Some(Drag::Move {
                            grab_beat: geo.beat(pos.x),
                            grab_pitch: geo.pitch(pos.y).round() as i32,
                            orig,
                        });
                    }
                    ev.commit_undo = true;
                } else {
                    // empty grid: drag a selection box (middle drag still pans)
                    self.drag = Some(Drag::Band { start: pos });
                }
            }
        }

        // a key press never becomes a real drag, so end it as soon as the mouse
        // button is up again (otherwise the roll would stay stuck in Drag::Key)
        if matches!(self.drag, Some(Drag::Key { .. })) && !primary_down {
            self.drag = None;
        }

        if let Some(d) = self.drag.clone() {
            if resp.dragged() {
                match d {
                    // sliding along the keys plays them like a glissando
                    Drag::Key { pitch } => {
                        if let Some(pos) = resp.interact_pointer_pos() {
                            let now = (geo.pitch(pos.y).round() as i32).clamp(12, 108);
                            if pos.x < geo.grid_left && now != pitch {
                                ev.audition_pitch = Some(now);
                                self.flash_key(now);
                                self.drag = Some(Drag::Key { pitch: now });
                            }
                        }
                    }
                    Drag::Move {
                        grab_beat,
                        grab_pitch,
                        orig,
                    } => {
                        if let Some(pos) = resp.interact_pointer_pos() {
                            let db = geo.beat(pos.x) - grab_beat;
                            let dp = (geo.pitch(pos.y).round() as i32) - grab_pitch;
                            let snap = self.snap;
                            for (i, s0, p0) in orig {
                                if let Some(n) = project.tracks[track_idx].notes.get_mut(i) {
                                    n.start = snap_to(s0 + db, snap).max(0.0);
                                    n.pitch = (p0 + dp).clamp(12, 108);
                                }
                            }
                            ev.changed = true;
                        }
                    }
                    Drag::Bend { prev, mut touched } => {
                        if let Some(pos) = resp.interact_pointer_pos() {
                            let from = Pos2::new(geo.x(prev.0), geo.y(prev.1));
                            self.paint_bend(project, track_idx, from, pos, &geo, &mut touched);
                            self.drag = Some(Drag::Bend {
                                prev: (geo.beat(pos.x), geo.pitch(pos.y)),
                                touched,
                            });
                            ev.changed = true;
                        }
                    }
                    Drag::Resize { note, orig_start } => {
                        if let Some(pos) = resp.interact_pointer_pos() {
                            let snap = self.snap;
                            let end = snap_to(geo.beat(pos.x), snap);
                            if let Some(n) = project.tracks[track_idx].notes.get_mut(note) {
                                n.dur = (end - orig_start).max(snap.min(0.125));
                                ev.changed = true;
                            }
                        }
                    }
                    Drag::Pan { last, beat, pitch } => {
                        if let Some(pos) = resp.interact_pointer_pos() {
                            scroll_beat =
                                (beat - ((pos.x - last.x) / ppb) as f64).clamp(-8.0, 2000.0);
                            scroll_pitch =
                                (pitch + ((pos.y - last.y) / row_h) as f64).clamp(12.0, 100.0);
                        }
                    }
                    Drag::Zoom {
                        start,
                        ppb0,
                        row0,
                        beat0,
                        pitch0,
                    } => {
                        if let Some(pos) = resp.interact_pointer_pos() {
                            let dy = (pos.y - start.y) as f32;
                            let f = (1.0 - dy / 220.0).clamp(0.15, 6.0);
                            ppb = (ppb0 * f).clamp(6.0, 400.0);
                            row_h = (row0 * f).clamp(6.0, 32.0);
                            scroll_beat = (beat0 - ((pos.x - geo.grid_left) / ppb) as f64)
                                .clamp(-8.0, 2000.0);
                            let rows_f = ((full.height() - ruler_h) / row_h).floor().max(1.0);
                            scroll_pitch = (pitch0
                                + ((pos.y - geo.grid_top) / row_h) as f64
                                - rows_f as f64)
                                .clamp(12.0, 100.0);
                        }
                    }
                    Drag::Scrub => {
                        if let Some(pos) = resp.interact_pointer_pos() {
                            ev.seek = Some(geo.beat(pos.x).max(0.0));
                        }
                    }
                    Drag::Band { start } => {
                        if let Some(pos) = resp.interact_pointer_pos() {
                            let band = Rect::from_two_pos(start, pos);
                            let notes = &project.tracks[track_idx].notes;
                            self.multi = (0..notes.len())
                                .filter(|&i| band.intersects(geo.rect(&notes[i])))
                                .collect();
                            self.selected = self.multi.last().copied();
                        }
                    }
                }
            }
            // a press that never became a real drag (Click! then nothing) would
            // otherwise keep the roll in that gesture: the next press would find
            // `self.drag` occupied and place nothing at all
            let stuck_press = self.drag.is_some()
                && !primary_down
                && !matches!(
                    self.drag,
                    Some(Drag::Pan { .. }) | Some(Drag::Zoom { .. })
                )
                && !ui.input(|i| i.pointer.middle_down());
            if resp.drag_stopped() || stuck_press {
                match self.drag {
                    Some(Drag::Move { .. }) | Some(Drag::Resize { .. }) => {
                        let keys: Vec<(f64, i32, f64, String)> = self
                            .multi
                            .iter()
                            .filter_map(|&i| {
                                project.tracks[track_idx]
                                    .notes
                                    .get(i)
                                    .map(|n| (n.start, n.pitch, n.dur, n.lyric.clone()))
                            })
                            .collect();
                        project.normalize_track(track_idx);
                        ev.changed = true;
                        if !keys.is_empty() {
                            self.remap_selection(&project.tracks[track_idx].notes, &keys);
                        }
                    }
                    _ => {}
                }
                self.drag = None;
            }
        }

        // click without drag: audition, select or split, depending on the tool
        if resp.clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                let on_keys = pos.x < geo.grid_left && pos.y >= grid_top;
                if pos.y < grid_top {
                    ev.seek = Some(geo.beat(pos.x).max(0.0));
                } else if on_keys {
                    // already sounded on press
                } else if self.tool == Tool::Cut {
                    if let Some(ni) = geo.hit(project, track_idx, pos) {
                        if self.split_note(project, track_idx, ni, pos, &geo) {
                            ev.changed = true;
                            ev.commit_undo = true;
                        }
                    }
                } else if let Some(ni) = geo.hit(project, track_idx, pos) {
                    // the create tool already sounded the note on the press
                    if self.tool != Tool::Create && self.tool != Tool::Pitch {
                        ev.audition = Some(ni);
                    }
                    if self.tool == Tool::Move {
                        if shift || command {
                            if let Some(k) = self.multi.iter().position(|&i| i == ni) {
                                self.multi.remove(k);
                                if self.selected == Some(ni) {
                                    self.selected = self.multi.last().copied();
                                }
                            } else {
                                self.multi.push(ni);
                                self.multi.sort_unstable();
                                self.selected = Some(ni);
                            }
                        } else {
                            self.multi = vec![ni];
                            self.selected = Some(ni);
                        }
                    }
                } else if self.tool == Tool::Move {
                    // a plain click on empty grid only deselects
                    self.clear_selection();
                }
            }
        }
        if resp.secondary_clicked() {
            if let Some(pos) = resp.hover_pos() {
                let hit = geo.hit(project, track_idx, pos);
                // with the pitch tool a right press resets the curve it drew
                if self.tool == Tool::Pitch {
                    if let Some(ni) = hit {
                        let targets = if self.multi.contains(&ni) && self.multi.len() > 1 {
                            self.multi.clone()
                        } else {
                            self.select_one(ni);
                            vec![ni]
                        };
                        let mut had = false;
                        for t in targets {
                            if let Some(n) = project.tracks[track_idx].notes.get_mut(t) {
                                had |= !n.bends.is_empty();
                                n.bends.clear();
                            }
                        }
                        if had {
                            ev.changed = true;
                            ev.commit_undo = true;
                        }
                    }
                } else if let Some(ni) = hit {
                    let mut kill: Vec<usize> = if self.multi.contains(&ni) {
                        self.multi.clone()
                    } else {
                        vec![ni]
                    };
                    kill.sort_unstable();
                    kill.dedup();
                    if let Some(t) = project.tracks.get_mut(track_idx) {
                        for i in kill.iter().rev() {
                            if *i < t.notes.len() {
                                t.notes.remove(*i);
                            }
                        }
                    }
                    self.clear_selection();
                    ev.changed = true;
                    ev.commit_undo = true;
                }
            }
        }
        if resp.hovered() {
            if let Some(pos) = resp.hover_pos() {
                let over_edge = self.tool != Tool::Pitch
                    && self.multi.len() <= 1
                    && geo
                        .hit(project, track_idx, pos)
                        .map(|i| {
                            let r = geo.rect(&project.tracks[track_idx].notes[i]);
                            (pos.x - r.right()).abs() < resize_zone(r.width())
                        })
                        .unwrap_or(false);
                let over_playhead = playhead_beat
                    .map(|pb| (geo.x(pb) - pos.x).abs() <= 5.0)
                    .unwrap_or(false);
                let drawing =
                    self.tool == Tool::Pitch && pos.y >= grid_top && pos.x >= geo.grid_left;
                ui.ctx().set_cursor_icon(if drawing {
                    egui::CursorIcon::Crosshair
                } else if over_edge || over_playhead {
                    egui::CursorIcon::ResizeHorizontal
                } else if pos.y < grid_top || pos.x < geo.grid_left || self.tool == Tool::Create {
                    egui::CursorIcon::PointingHand
                } else {
                    egui::CursorIcon::Default
                });
            }
        }

        // ---------- painting ----------
        let canvas = mix_color(Color32::from_rgb(24, 25, 30), self.tint, 0.45);
        let ruler = mix_color(Color32::from_rgb(32, 34, 41), self.tint, 0.40);
        p.rect_filled(full, 0.0, canvas);
        // ruler background first, so beat numbers land on top of it
        p.rect_filled(
            Rect::from_min_size(origin, Vec2::new(full.width(), ruler_h)),
            0.0,
            ruler,
        );
        p.line_segment(
            [
                Pos2::new(origin.x, origin.y + ruler_h),
                Pos2::new(full.right(), origin.y + ruler_h),
            ],
            Stroke::new(1.0, Color32::from_rgb(52, 54, 66)),
        );

        // the key that just sounded stays lit while held, then fades out
        let held = match self.drag {
            Some(Drag::Key { pitch }) => Some(pitch),
            _ => None,
        };
        let flash = self.key_flash.and_then(|(pitch, at)| {
            let left = 1.0 - at.elapsed().as_secs_f32() / 0.45;
            (left > 0.0 && Some(pitch) != held).then_some((pitch, left.powf(1.7)))
        });
        if flash.is_some() || held.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(16));
        }

        let first = scroll_pitch.floor() as i32;
        let last_pitch = (geo.top_pitch.ceil() as i32).min(127);
        for pi in first..=last_pitch {
            let y = geo.y(pi as f64);
            if y + row_h < grid_top || y > full.bottom() {
                continue;
            }
            p.rect_filled(
                Rect::from_min_size(Pos2::new(geo.grid_left, y), Vec2::new(geo.grid_w, row_h)),
                0.0,
                if is_black(pi) {
                    mix_color(Color32::from_rgb(19, 20, 24), self.tint, 0.32)
                } else {
                    mix_color(Color32::from_rgb(29, 31, 37), self.tint, 0.36)
                },
            );
        }

        // ---- keyboard strip: a piano seen from above ----
        // the white key either side of a black key reaches half way into it, so the
        // two of them meet in its middle and it reads as wedged between white keys;
        // a press lights the whole key the way a real key moves in its slot
        let hw = row_h * 0.5;
        let lit_of = |pi: i32| -> f32 {
            if held == Some(pi) {
                1.0
            } else {
                flash
                    .filter(|(p, _)| *p == pi)
                    .map(|(_, k)| k)
                    .unwrap_or(0.0)
            }
        };

        for pi in first..=last_pitch {
            if is_black(pi) {
                continue;
            }
            let y = geo.y(pi as f64);
            if y + row_h + hw < grid_top || y - hw > full.bottom() {
                continue;
            }
            let lit = lit_of(pi);
            let top = (if is_black(pi + 1) { y - hw } else { y }).max(grid_top);
            let bot = (if is_black(pi - 1) {
                y + row_h + hw
            } else {
                y + row_h
            })
            .min(full.bottom());
            let r = Rect::from_min_max(
                Pos2::new(origin.x + 1.0 + 1.5 * lit, top),
                Pos2::new(origin.x + kb_w - 1.5 * lit, bot),
            );
            p.rect_filled(
                r,
                0.0,
                mix_color(Color32::from_rgb(232, 234, 239), self.accent, 0.6 * lit),
            );
            // the gap where the next white key starts
            for sy in [top, bot] {
                p.line_segment(
                    [Pos2::new(origin.x, sy), Pos2::new(origin.x + kb_w, sy)],
                    Stroke::new(0.7, Color32::from_rgb(188, 192, 201)),
                );
            }
            if lit > 0.0 {
                p.line_segment(
                    [r.left_top(), r.right_top()],
                    Stroke::new(1.0, Color32::from_black_alpha((80.0 * lit) as u8)),
                );
                p.line_segment(
                    [r.left_bottom(), r.right_bottom()],
                    Stroke::new(1.0, self.accent.gamma_multiply(0.4 * lit)),
                );
            }
        }

        for pi in first..=last_pitch {
            if !is_black(pi) {
                continue;
            }
            let y = geo.y(pi as f64);
            if y + row_h < grid_top || y > full.bottom() {
                continue;
            }
            let lit = lit_of(pi);
            let bw = kb_w * 0.6;
            let r = Rect::from_min_max(
                Pos2::new(origin.x + 0.5 + 1.5 * lit, y + 0.5),
                Pos2::new(origin.x + bw - 1.5 * lit, y + row_h - 1.0),
            );
            p.rect_filled(
                r,
                2.0,
                mix_color(Color32::from_rgb(40, 42, 48), self.accent, 0.6 * lit),
            );
            if lit > 0.0 {
                p.line_segment(
                    [r.left_top(), r.right_top()],
                    Stroke::new(1.0, Color32::from_black_alpha((90.0 * lit) as u8)),
                );
                p.line_segment(
                    [r.left_bottom(), r.right_bottom()],
                    Stroke::new(1.0, self.accent.gamma_multiply(0.4 * lit)),
                );
            }
        }

        for pi in first..=last_pitch {
            if pi % 12 != 0 {
                continue;
            }
            let y = geo.y(pi as f64);
            if y < grid_top || y > full.bottom() {
                continue;
            }
            p.line_segment(
                [Pos2::new(geo.grid_left, y), Pos2::new(full.right(), y)],
                Stroke::new(1.0, Color32::from_rgb(104, 108, 120)),
            );
            p.text(
                Pos2::new(origin.x + 3.0, y + row_h / 2.0),
                Align2::LEFT_CENTER,
                pitch_name(pi),
                FontId::proportional(9.0),
                Color32::from_rgb(60, 62, 70),
            );
        }

        // right edge of the keyboard strip
        p.line_segment(
            [
                Pos2::new(geo.grid_left - 0.5, grid_top),
                Pos2::new(geo.grid_left - 0.5, full.bottom()),
            ],
            Stroke::new(1.0, Color32::from_rgb(150, 154, 164)),
        );

        // beat / bar grid
        let start_beat = scroll_beat.floor().max(0.0);
        let end_beat = geo.beat(full.right()) + 1.0;
        let mut b = start_beat;
        while b <= end_beat {
            let x = geo.x(b);
            if x >= geo.grid_left {
                let is_bar = (b % project.beats_per_bar as f64).abs() < 1e-6;
                p.line_segment(
                    [Pos2::new(x, grid_top), Pos2::new(x, full.bottom())],
                    Stroke::new(
                        if is_bar { 1.4 } else { 1.0 },
                        if is_bar {
                            Color32::from_rgb(56, 58, 70)
                        } else {
                            Color32::from_rgb(38, 40, 48)
                        },
                    ),
                );
                if is_bar {
                    p.text(
                        Pos2::new(x + 3.0, origin.y + 5.0),
                        Align2::LEFT_TOP,
                        format!("{}", (b / project.beats_per_bar as f64).round() as i64 + 1),
                        FontId::proportional(10.0),
                        Color32::from_rgb(146, 150, 166),
                    );
                    p.line_segment(
                        [Pos2::new(x, grid_top - 6.0), Pos2::new(x, grid_top)],
                        Stroke::new(1.2, Color32::from_rgb(90, 94, 110)),
                    );
                }
            }
            b += 1.0;
        }

        // everything that belongs to the grid is clipped there, so notes and
        // curves never spill over the keyboard or the ruler
        let grid_clip = Rect::from_min_max(
            Pos2::new(geo.grid_left, grid_top),
            full.right_bottom(),
        );
        let pg = p.with_clip_rect(grid_clip);

        // ---- ghosts: the other tracks, barely visible ----
        // a second vocal keeps its real pitch, so its notes sit exactly where they
        // would in its own roll (like OpenUtau's ghosts), while a backing track
        // shows only its peaks, in a strip at the bottom. Each track can be
        // switched off in the Tracks panel. Peaks come first, so the ghost notes
        // stay readable on top of them.
        let grid_h = (full.bottom() - grid_top).max(1.0);
        let band_h = (grid_h * self.ghost_size).clamp(6.0, grid_h);
        let band_top = full.bottom() - band_h + band_h * self.ghost_offset.clamp(0.0, 1.0);
        let band = Rect::from_min_max(
            Pos2::new(geo.grid_left, band_top),
            Pos2::new(full.right(), band_top + band_h),
        );
        // the peak strip hangs over the bottom edge; the clip keeps the part that
        // sticks up out of it
        let strip = band.intersect(grid_clip);
        let spb = 60.0 / tempo.max(1.0);

        // audio ghosts: peaks in the track's own colour, centred in the strip
        let head_x = playhead_beat.map(|b| geo.x(b));
        if strip.height() >= 3.0 {
            let pgb = pg.with_clip_rect(strip);
            let mid = strip.center().y;
            // keep the peaks below the ghost notes, so both read
            let half = (strip.height() * 0.30).max(1.0);
            for (ti, t) in project.tracks.iter().enumerate() {
                if ti == track_idx || !t.show_ghost {
                    continue;
                }
                let TrackKind::Audio(path) = &t.kind else {
                    continue;
                };
                let Some(s) = clips.get(path) else {
                    continue;
                };
                let tc = t
                    .color
                    .map(|c| Color32::from_rgb(c[0], c[1], c[2]))
                    .unwrap_or(Color32::from_rgb(86, 140, 200));
                let step = 2.0;
                let mut x = geo.grid_left.max(geo.x(0.0));
                while x < full.right() {
                    let b0 = geo.beat(x).max(0.0);
                    let b1 = geo.beat(x + step).max(0.0);
                    let i0 = (b0 * spb * audio::PEAK_RATE as f64) as usize;
                    if i0 >= s.len() {
                        break;
                    }
                    let i1 = ((b1 * spb * audio::PEAK_RATE as f64) as usize)
                        .clamp(i0 + 1, s.len());
                    let mut peak = 0.0f32;
                    for v in &s[i0..i1] {
                        peak = peak.max(v.abs());
                    }
                    if peak > 0.004 {
                        // the peaks light up under the playing head, so the
                        // strip reads as sound passing under it
                        let g = head_x
                            .map(|h| (1.0 - (x - h).abs() / 90.0).clamp(0.0, 1.0))
                            .unwrap_or(0.0);
                        let g = g * g;
                        let lift =
                            |v: u8| (v as f32 + (255.0 - v as f32) * g * 0.7).round() as u8;
                        let ink = Color32::from_rgba_unmultiplied(
                            lift(tc.r()),
                            lift(tc.g()),
                            lift(tc.b()),
                            (70.0 + 150.0 * g).round().min(255.0) as u8,
                        );
                        let h = (peak * half).max(0.6);
                        pgb.line_segment(
                            [Pos2::new(x, mid - h), Pos2::new(x, mid + h)],
                            Stroke::new(2.0, ink),
                        );
                    }
                    x += step;
                }
            }
        }

        // vocal ghosts: the other tracks' notes at their real pitch
        for (ti, t) in project.tracks.iter().enumerate() {
            if ti == track_idx || !t.show_ghost || !t.is_vocal() {
                continue;
            }
            let tc = t
                .color
                .map(|c| Color32::from_rgb(c[0], c[1], c[2]))
                .unwrap_or(Color32::from_rgb(86, 140, 200));
            let fill = Color32::from_rgba_unmultiplied(tc.r(), tc.g(), tc.b(), 26);
            let line = Color32::from_rgba_unmultiplied(tc.r(), tc.g(), tc.b(), 70);
            for n in &t.notes {
                let r = geo.rect(n);
                if r.right() < geo.grid_left || r.left() > full.right() {
                    continue;
                }
                pg.rect_filled(r, 3.0, fill);
                pg.rect_stroke(r, 3.0, Stroke::new(1.0, line), egui::StrokeKind::Inside);
            }
        }

        // F0 curve
        if self.show_f0 {
            if let Some(f0) = f0 {
                let mut prev: Option<Pos2> = None;
                let spb = 60.0 / tempo.max(1.0);
                for (i, f) in f0.iter().enumerate() {
                    let beat = (i as f64 * 0.01) / spb;
                    if *f > 0.0 {
                        let midi = 69.0 + 12.0 * (*f as f64 / 440.0).log2();
                        let pt = Pos2::new(geo.x(beat), geo.y(midi));
                        if let Some(q) = prev {
                            pg.line_segment(
                                [q, pt],
                                Stroke::new(1.6, Color32::from_rgb(96, 208, 255)),
                            );
                        }
                        prev = Some(pt);
                    } else {
                        prev = None;
                    }
                }
            }
        }

        // notes
        let multi = self.multi.clone();
        let notes = project.tracks[track_idx].notes.clone();
        // the track's own colour, so two songs or two vocals can be told apart
        let base = project.tracks[track_idx]
            .color
            .map(|c| Color32::from_rgb(c[0], c[1], c[2]))
            .unwrap_or(Color32::from_rgb(86, 140, 200));
        let lit = mix_color(base, Color32::WHITE, 0.32);
        let edge = mix_color(base, Color32::BLACK, 0.55);
        let ink = if base.r() as u32 + base.g() as u32 + base.b() as u32 > 430 {
            Color32::from_rgb(16, 18, 22)
        } else {
            Color32::from_rgb(238, 242, 248)
        };
        for (i, n) in notes.iter().enumerate() {
            let r = geo.rect(n);
            if r.right() < geo.grid_left || r.left() > full.right() {
                continue;
            }
            let sel = multi.contains(&i);
            pg.rect_filled(r, 3.0, if sel { lit } else { base });
            pg.rect_stroke(
                r,
                3.0,
                Stroke::new(1.0, edge),
                egui::StrokeKind::Inside,
            );
            if r.width() > 14.0 {
                pg.text(
                    r.center(),
                    Align2::CENTER_CENTER,
                    &n.lyric,
                    FontId::proportional(11.0),
                    ink,
                );
            }
            // the pitch curve, drawn in the note's own row coordinates so it
            // reads as the sung line rather than as decoration
            if n.has_curve() {
                let curve = if sel {
                    Color32::from_rgb(255, 232, 150)
                } else {
                    Color32::from_rgb(210, 186, 120)
                };
                let steps = (r.width().clamp(8.0, 400.0)) as usize;
                let spb = 60.0 / tempo.max(1.0);
                let mut pts = Vec::with_capacity(steps + 1);
                for k in 0..=steps {
                    let t = k as f32 / steps as f32;
                    let x = r.left() + r.width() * t;
                    let y = geo.y(n.pitch as f64 + n.pitch_at(t, n.dur * spb) as f64);
                    pts.push(Pos2::new(x, y));
                }
                pg.add(egui::Shape::line(pts, Stroke::new(1.7, curve)));
                for b in &n.bends {
                    let x = geo.x(n.start + b.at as f64 * n.dur);
                    let y = geo.y(n.pitch as f64 + b.semitones as f64);
                    pg.circle_filled(Pos2::new(x, y), 2.0, curve);
                }
            }
        }

        // rubber-band selection box
        if let Some(Drag::Band { start }) = &self.drag {
            if let Some(pos) = resp.interact_pointer_pos() {
                let band = Rect::from_two_pos(*start, pos);
                pg.rect_filled(
                    band,
                    0.0,
                    Color32::from_rgba_unmultiplied(130, 196, 255, 36),
                );
                pg.rect_stroke(
                    band,
                    0.0,
                    Stroke::new(1.0, Color32::from_rgb(130, 196, 255)),
                    egui::StrokeKind::Inside,
                );
            }
        }

        // playhead
        if let Some(pb) = playhead_beat {
            let x = geo.x(pb);
            if x >= geo.grid_left && x <= full.right() {
                p.line_segment(
                    [Pos2::new(x, origin.y), Pos2::new(x, full.bottom())],
                    Stroke::new(1.6, Color32::from_rgb(255, 120, 140)),
                );
                p.add(egui::Shape::convex_polygon(
                    vec![
                        Pos2::new(x - 5.0, origin.y),
                        Pos2::new(x + 5.0, origin.y),
                        Pos2::new(x, origin.y + 7.0),
                    ],
                    Color32::from_rgb(255, 120, 140),
                    Stroke::NONE,
                ));
            }
        }

        p.line_segment(
            [
                Pos2::new(geo.grid_left, origin.y),
                Pos2::new(geo.grid_left, full.bottom()),
            ],
            Stroke::new(1.0, Color32::from_rgb(52, 54, 66)),
        );

        // a clicked or freshly created note lights up its key too
        if let Some(ni) = ev.audition {
            if let Some(n) = project.tracks[track_idx].notes.get(ni) {
                let pitch = n.pitch;
                self.flash_key(pitch);
            }
        }

        // ---------- scrollbars ----------
        // thin overlays on the edges of the grid: the wheel still pans, but the
        // thumbs show where you are and can be dragged
        let visible_beats = (geo.grid_w / ppb) as f64;
        let song_end = (project.length_beats() + 4.0).max(visible_beats);
        let max_scroll = (song_end - visible_beats).max(0.0);
        let hbar = Rect::from_min_max(
            Pos2::new(geo.grid_left, full.bottom() - 7.0),
            Pos2::new(full.right() - 10.0, full.bottom() - 2.0),
        );
        let vbar = Rect::from_min_max(
            Pos2::new(full.right() - 7.0, geo.grid_top),
            Pos2::new(full.right() - 2.0, full.bottom() - 10.0),
        );
        let bar_bg = Color32::from_rgb(40, 42, 52);
        let bar_ink = Color32::from_rgb(104, 110, 132);
        if hbar.width() > 30.0 {
            p.rect_filled(hbar, 2.5, bar_bg);
            let frac = if max_scroll > 0.0 {
                (scroll_beat.clamp(0.0, max_scroll) / max_scroll) as f32
            } else {
                0.0
            };
            let w = (hbar.width() * (visible_beats / song_end) as f32).max(18.0);
            let x = hbar.left() + (hbar.width() - w) * frac;
            p.rect_filled(
                Rect::from_min_size(Pos2::new(x, hbar.top()), Vec2::new(w, hbar.height())),
                2.5,
                bar_ink,
            );
            let bar = ui.interact(hbar, egui::Id::new("roll_hscroll"), Sense::click_and_drag());
            if (bar.dragged() || bar.clicked()) && max_scroll > 0.0 {
                if let Some(pos) = bar.interact_pointer_pos() {
                    let t = ((pos.x - hbar.left()) / hbar.width()).clamp(0.0, 1.0) as f64;
                    scroll_beat = (t * song_end - visible_beats * 0.5).clamp(0.0, max_scroll);
                }
            }
        }
        let total_pitch = 128.0f64;
        let vis_rows = rows as f64;
        let max_pitch_scroll = (total_pitch - vis_rows).max(0.0);
        if vbar.height() > 40.0 {
            p.rect_filled(vbar, 2.5, bar_bg);
            let frac = (1.0
                - ((scroll_pitch.clamp(0.0, max_pitch_scroll) + vis_rows) / total_pitch))
                as f32;
            let h = (vbar.height() * (vis_rows / total_pitch) as f32).max(18.0);
            let y = vbar.top() + (vbar.height() - h) * frac;
            p.rect_filled(
                Rect::from_min_size(Pos2::new(vbar.left(), y), Vec2::new(vbar.width(), h)),
                2.5,
                bar_ink,
            );
            let bar = ui.interact(vbar, egui::Id::new("roll_vscroll"), Sense::click_and_drag());
            if bar.dragged() || bar.clicked() {
                if let Some(pos) = bar.interact_pointer_pos() {
                    let t = ((pos.y - vbar.top()) / vbar.height()).clamp(0.0, 1.0) as f64;
                    scroll_pitch =
                        (total_pitch - (t * max_pitch_scroll + vis_rows)).clamp(0.0, max_pitch_scroll);
                }
            }
        }

        self.ppb = ppb;
        self.row_h = row_h;
        self.scroll_beat = scroll_beat;
        self.scroll_pitch = scroll_pitch;
        let _ = geo.right;
        let _ = geo.bottom;
        ev
    }

    /// Zoom so the whole song fits the visible width.
    pub fn fit(&mut self, project: &Project) {
        let len = project.length_beats().max(4.0);
        self.ppb = (900.0 / len as f32).clamp(6.0, 200.0);
        self.scroll_beat = -0.5;
        let mut lo = 127.0f64;
        let mut hi = 0.0f64;
        for t in &project.tracks {
            for n in &t.notes {
                lo = lo.min(n.pitch as f64);
                hi = hi.max(n.pitch as f64);
            }
        }
        if hi >= lo {
            self.scroll_pitch = (lo - 4.0).clamp(12.0, 100.0);
        }
    }

    /// keep the playhead visible while playing
    pub fn follow(&mut self, beat: f64, width: f32) {
        let visible = ((width - self.kb_w) / self.ppb) as f64;
        if beat > self.scroll_beat + visible * 0.85 || beat < self.scroll_beat {
            self.scroll_beat = beat - visible * 0.15;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, RawInput};

    struct Harness {
        ctx: egui::Context,
        roll: Roll,
        proj: Project,
        time: f64,
        playhead: Option<f64>,
        clips: std::collections::HashMap<String, std::sync::Arc<Vec<f32>>>,
    }

    impl Harness {
        fn new() -> Self {
            let mut proj = Project::default();
            proj.tracks[0].notes = (0..3)
                .map(|i| Note { bends: Vec::new(), vibrato: None,
                    start: 1.0 + i as f64,
                    dur: 0.5,
                    pitch: 60,
                    lyric: "ら".into(),
                })
                .collect();
            Harness {
                ctx: egui::Context::default(),
                roll: Roll::default(),
                proj,
                time: 0.0,
                playhead: None,
                clips: Default::default(),
            }
        }

        /// One UI frame. Positions assume a 900x600 canvas, ppb 64, row_h 15,
        /// scroll_beat -1 and scroll_pitch 45 (the Roll defaults).
        fn frame(&mut self, events: Vec<Event>) -> Ev {
            self.frame_mods(events, Modifiers::default())
        }

        fn frame_mods(&mut self, events: Vec<Event>, modifiers: Modifiers) -> Ev {
            self.time += 0.016;
            let mut input = RawInput::default();
            input.modifiers = modifiers;
            input.screen_rect = Some(Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(900.0, 600.0)));
            input.time = Some(self.time);
            input.events = events;
            let mut out = Ev::default();
            let Harness {
                ctx,
                roll,
                proj,
                playhead,
                clips,
                ..
            } = self;
            let head = *playhead;
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        out = roll.draw(ui, proj, 0, None, 120.0, head, clips);
                    });
            });
            out
        }

        fn at(&self, beat: f64, pitch: f64) -> Pos2 {
            let grid_left = 56.0;
            let grid_top = 26.0;
            let rows = ((600.0f32 - grid_top) / 15.0).floor();
            let x = grid_left + ((beat - self.roll.scroll_beat) as f32) * self.roll.ppb;
            let y = grid_top + ((self.roll.scroll_pitch + rows as f64 - pitch) as f32) * 15.0;
            Pos2::new(x + 4.0, y + 6.0)
        }

        fn press(&mut self, pos: Pos2) {
            self.frame(vec![Event::PointerMoved(pos)]);
            self.frame(vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::default(),
            }]);
        }

        fn release(&mut self, pos: Pos2) -> Ev {
            self.frame(vec![Event::PointerMoved(pos)]);
            self.frame(vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::default(),
            }])
        }

        fn click(&mut self, pos: Pos2) -> Ev {
            self.press(pos);
            self.release(pos)
        }

        fn right_click(&mut self, pos: Pos2) -> Ev {
            self.frame(vec![Event::PointerMoved(pos)]);
            self.frame(vec![Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed: true,
                modifiers: Modifiers::default(),
            }]);
            self.frame(vec![Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed: false,
                modifiers: Modifiers::default(),
            }])
        }
    }

    #[test]
    fn clicking_a_note_selects_and_auditions_it() {
        let mut h = Harness::new();
        h.roll.tool = Tool::Move;
        let p = h.at(2.1, 60.0);
        h.press(p);
        let ev = h.release(p);
        assert_eq!(h.roll.selected, Some(1));
        assert_eq!(h.roll.multi, vec![1]);
        assert_eq!(ev.audition, Some(1));
    }

    #[test]
    fn move_tool_click_on_empty_grid_only_deselects() {
        let mut h = Harness::new();
        h.roll.tool = Tool::Move;
        h.roll.multi = vec![0, 1];
        h.roll.selected = Some(1);
        let p = h.at(5.0, 70.0);
        h.click(p);
        assert_eq!(h.proj.tracks[0].notes.len(), 3, "the move tool must not add notes");
        assert!(h.roll.multi.is_empty());
    }

    #[test]
    fn create_tool_click_adds_a_note() {
        // Create is the default tool
        let mut h = Harness::new();
        let p = h.at(5.0, 70.0);
        h.click(p);
        let notes = &h.proj.tracks[0].notes;
        assert_eq!(notes.len(), 4, "notes {:?}", notes.len());
        let last = notes.last().unwrap();
        assert_eq!(last.pitch, 70);
        assert!((last.start - 5.0).abs() < 1e-6, "start {}", last.start);
        assert_eq!(h.roll.selected, Some(3));
    }

    #[test]
    fn one_pitch_stroke_draws_every_note_it_crosses() {
        // the notes are at beats 1.0, 2.0 and 3.0, half a beat long
        let mut h = Harness::new();
        h.roll.tool = Tool::Pitch;
        let a = h.at(1.2, 62.0);
        let b = h.at(3.2, 60.0);
        h.press(a);
        for k in 1..=12 {
            let t = k as f32 / 12.0;
            h.frame(vec![Event::PointerMoved(Pos2::new(
                a.x + (b.x - a.x) * t,
                a.y + (b.y - a.y) * t,
            ))]);
        }
        h.release(b);

        assert_eq!(h.proj.tracks[0].notes.len(), 3, "the stroke must not add notes");
        for i in 0..3 {
            let bends = &h.proj.tracks[0].notes[i].bends;
            assert!(!bends.is_empty(), "note {i} got no curve: {bends:?}");
        }
        // the line starts above the first note and lands on the last one
        let first = h.proj.tracks[0].notes[0].bends[0];
        let last = *h.proj.tracks[0].notes[2].bends.last().unwrap();
        assert!(first.semitones > 1.0, "first {first:?}");
        assert!(last.semitones.abs() < 0.6, "last {last:?}");
        // the curve covers each note, not just the point the stroke entered
        assert!(h.proj.tracks[0].notes[1].bends.len() > 2, "only the entry point");
    }

    #[test]
    fn the_pitch_tool_draws_a_curve_and_right_click_erases_it() {
        let mut h = Harness::new();
        h.roll.tool = Tool::Pitch;
        let p = h.at(2.1, 60.0);
        let (start, dur, pitch) = {
            let n = &h.proj.tracks[0].notes[1];
            (n.start, n.dur, n.pitch)
        };
        h.click(p);
        let bends = &h.proj.tracks[0].notes[1].bends;
        assert_eq!(bends.len(), 1, "one point for one click: {bends:?}");
        // `at()` puts the pointer 4 px into the cell, so the drawn point sits a
        // hair right of the beat the test asked for
        let want_at = (((2.1 + 4.0 / 64.0) - start) / dur) as f32;
        assert!((bends[0].at - want_at).abs() < 0.02, "at {}", bends[0].at);
        assert!((bends[0].semitones - (60.0 - pitch as f32)).abs() < 0.6);

        // right-click on the note resets the curve instead of deleting it
        h.right_click(p);
        assert!(h.proj.tracks[0].notes[1].bends.is_empty(), "curve not reset");
        assert_eq!(h.proj.tracks[0].notes.len(), 3, "the note must survive");
    }

    #[test]
    fn a_click_without_dragging_still_lets_the_next_click_create() {
        // a plain click creates a note but never starts a real egui drag; the
        // roll must not stay in that gesture and swallow every later press
        let mut h = Harness::new();
        h.click(h.at(5.0, 70.0));
        assert_eq!(h.proj.tracks[0].notes.len(), 4);
        h.click(h.at(7.0, 65.0));
        assert_eq!(
            h.proj.tracks[0].notes.len(),
            5,
            "second click placed nothing"
        );
        assert_eq!(h.roll.selected, Some(4));
    }

    #[test]
    fn holding_the_button_down_creates_only_one_note() {
        let mut h = Harness::new();
        // this beat sits inside the first note (which is on another row), so the
        // model pushes the new note right after it: the press must still be
        // remembered, or every frame adds another note on top of it
        let p = h.at(1.1, 70.0);
        h.press(p);
        for _ in 0..20 {
            h.frame(vec![]);
        }
        h.release(p);
        let added: Vec<&Note> = h.proj.tracks[0]
            .notes
            .iter()
            .filter(|n| n.pitch == 70)
            .collect();
        assert_eq!(added.len(), 1, "a held press made {} notes", added.len());
    }

    #[test]
    fn create_tool_click_selects_the_note_it_hit() {
        let mut h = Harness::new();
        let p = h.at(1.1, 60.0);
        h.click(p);
        assert_eq!(h.roll.selected, Some(0), "clicking a note must select it");
        assert_eq!(h.proj.tracks[0].notes.len(), 3, "and must not add a note");
    }

    #[test]
    fn create_tool_drag_sets_the_note_length() {
        let mut h = Harness::new();
        let from = h.at(5.0, 70.0);
        let to = h.at(7.0, 70.0);
        h.press(from);
        h.frame(vec![Event::PointerMoved(to)]);
        h.release(to);
        let last = h.proj.tracks[0].notes.last().unwrap();
        assert_eq!(last.pitch, 70);
        assert!((last.dur - 2.0).abs() < 0.6, "dur {}", last.dur);
    }

    #[test]
    fn cut_tool_splits_a_note() {
        let mut h = Harness::new();
        h.roll.tool = Tool::Cut;
        let p = h.at(1.25, 60.0);
        h.click(p);
        let notes = &h.proj.tracks[0].notes;
        assert_eq!(notes.len(), 4, "cut should split one note in two");
        let starts: Vec<f64> = notes.iter().map(|n| n.start).collect();
        assert_eq!(starts, vec![1.0, 1.25, 2.0, 3.0], "starts {starts:?}");
    }

    #[test]
    fn a_key_can_be_played_more_than_once() {
        let mut h = Harness::new();
        let p = Pos2::new(20.0, h.at(0.0, 60.0).y);
        for round in 0..3 {
            h.frame(vec![Event::PointerMoved(p)]);
            let ev = h.frame(vec![Event::PointerButton {
                pos: p,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::default(),
            }]);
            assert_eq!(ev.audition_pitch, Some(60), "press {round} was ignored");
            h.frame(vec![Event::PointerButton {
                pos: p,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::default(),
            }]);
        }
    }

    #[test]
    fn a_key_press_does_not_block_the_next_click() {
        let mut h = Harness::new();
        let key = Pos2::new(20.0, h.at(0.0, 60.0).y);
        h.press(key);
        h.release(key);
        // the create tool must still work right after playing a key
        let grid = h.at(5.0, 70.0);
        h.click(grid);
        assert_eq!(h.proj.tracks[0].notes.len(), 4);
    }

    #[test]
    fn dragging_along_the_keys_plays_each_pitch() {
        let mut h = Harness::new();
        let a = Pos2::new(20.0, h.at(0.0, 60.0).y);
        let b = Pos2::new(20.0, h.at(0.0, 64.0).y);
        h.frame(vec![Event::PointerMoved(a)]);
        let ev = h.frame(vec![Event::PointerButton {
            pos: a,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::default(),
        }]);
        assert_eq!(ev.audition_pitch, Some(60));
        let ev = h.frame(vec![Event::PointerMoved(b)]);
        assert_eq!(ev.audition_pitch, Some(64), "sliding up the keys sounds the new pitch");
        assert_eq!(h.proj.tracks[0].notes.len(), 3);
    }

    #[test]
    fn pressing_a_key_auditions_that_pitch() {
        let mut h = Harness::new();
        let y = h.at(0.0, 60.0).y;
        let p = Pos2::new(20.0, y);
        h.frame(vec![Event::PointerMoved(p)]);
        let ev = h.frame(vec![Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::default(),
        }]);
        assert_eq!(ev.audition_pitch, Some(60));
        assert_eq!(h.proj.tracks[0].notes.len(), 3);
        assert!(h.roll.multi.is_empty());
    }

    #[test]
    fn dragging_the_playhead_scrubs() {
        let mut h = Harness::new();
        h.playhead = Some(2.0);
        let from = h.at(2.0, 70.0);
        h.press(from);
        let to = h.at(4.5, 70.0);
        h.frame(vec![Event::PointerMoved(to)]);
        let ev = h.frame(vec![Event::PointerMoved(to)]);
        h.release(to);
        assert_eq!(h.proj.tracks[0].notes.len(), 3, "scrubbing must not add or pick notes");
        assert!(h.roll.multi.is_empty());
        let seek = ev.seek.expect("drag should scrub");
        assert!((seek - 4.5).abs() < 0.6, "seek {seek}");
    }

    #[test]
    fn dragging_empty_grid_box_selects_notes() {
        let mut h = Harness::new();
        h.roll.tool = Tool::Move;
        let from = h.at(0.6, 70.0);
        let to = h.at(3.7, 55.0);
        h.press(from);
        h.frame(vec![Event::PointerMoved(to)]);
        h.release(to);
        assert_eq!(h.roll.multi, vec![0, 1, 2], "selected {:?}", h.roll.multi);
    }

    #[test]
    fn dragging_one_selected_note_moves_the_whole_selection() {
        let mut h = Harness::new();
        h.roll.tool = Tool::Move;
        h.roll.multi = vec![0, 1, 2];
        h.roll.selected = Some(2);
        let from = h.at(1.1, 60.0);
        let to = h.at(2.1, 60.0); // one beat to the right
        h.press(from);
        h.frame(vec![Event::PointerMoved(to)]);
        h.release(to);
        let starts: Vec<f64> = h.proj.tracks[0].notes.iter().map(|n| n.start).collect();
        assert_eq!(starts, vec![2.0, 3.0, 4.0], "starts {starts:?}");
    }

    #[test]
    fn right_click_deletes_the_whole_selection() {
        let mut h = Harness::new();
        h.roll.multi = vec![0, 2];
        h.roll.selected = Some(2);
        let p = h.at(3.1, 60.0);
        h.frame(vec![Event::PointerMoved(p)]);
        for pressed in [true, false] {
            h.frame(vec![Event::PointerButton {
                pos: p,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::default(),
            }]);
        }
        let starts: Vec<f64> = h.proj.tracks[0].notes.iter().map(|n| n.start).collect();
        assert_eq!(starts, vec![2.0], "starts {starts:?}");
    }

    #[test]
    fn ctrl_click_toggles_a_note_into_the_selection() {
        let mut h = Harness::new();
        h.roll.tool = Tool::Move;
        let p = h.at(2.1, 60.0);
        h.press(p);
        h.release(p);
        let q = h.at(3.1, 60.0);
        let mods = Modifiers {
            command: true,
            ..Default::default()
        };
        h.frame_mods(vec![Event::PointerMoved(q)], mods);
        h.frame_mods(
            vec![Event::PointerButton {
                pos: q,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: mods,
            }],
            mods,
        );
        h.frame_mods(
            vec![Event::PointerButton {
                pos: q,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: mods,
            }],
            mods,
        );
        assert_eq!(h.roll.multi, vec![1, 2], "selected {:?}", h.roll.multi);
    }
}
