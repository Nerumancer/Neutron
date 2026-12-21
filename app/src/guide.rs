//! The in-app guide, opened from Help > Guide (F1).
//!
//! The editor is self-contained, so its documentation is too: one window with a
//! topic list on the left and the text on the right, no browser and no files to
//! find on disk. The voicebank section matters most — it is the one thing a new
//! user cannot work out by clicking around.

use eframe::egui::{self, Color32};

/// Topics in menu order: a name and the paragraphs that make it up.
/// A line starting with "## " is a small heading, "• " a bullet, and "`…`"
/// alone is a command line shown in monospace.
const TOPICS: &[(&str, &[&str])] = &[
    (
        "Getting started",
        &[
            "NEUTRON is an editor for singing synthesizers: you place notes on a piano roll, \
             type a syllable under each one, and the editor sings the line back.",
            "+ Vocal adds a singing track, + Audio adds a track that plays a backing file. Tracks \
             are listed on the left, with their voice, volume and mute.",
            "File > New (Ctrl+N) starts an empty project. File > Open (Ctrl+O) opens an OpenUtau \
             .ustx project, an older UTAU .ust, or a NEUTRON .json project; File > Save (Ctrl+S) \
             writes .ustx, which is the only format that keeps every track.",
            "The project file is the whole song; the mix is rebuilt from it. output/ holds what you \
             render, work/ holds the engine's temporary files.",
        ],
    ),
    (
        "Notes and lyrics",
        &[
            "Create (1) places a note: click the empty grid, or press and drag right to choose its \
             length. Move (2) selects, moves and resizes, and box-selects when dragged on empty \
             space. Cut (3) splits a note where you click it. Pitch (4, or the P key) draws pitch curves across the notes.",
            "Enter hands the keyboard to the lyric field of the selected note. Type a kana or a \
             romaji syllable (あ, ka, shi) — it is sung as you type — and Enter commits it and \
             moves to the next note, so a line can be typed without touching the mouse. Clicking \
             a note never takes the keyboard.",
            "Del removes the selection. Ctrl+C, Ctrl+X and Ctrl+V copy, cut and paste notes. \
             Ctrl+Z and Ctrl+Y undo and redo.",
            "The wheel zooms; with shift or ctrl it zooms only one axis. Scrollbars run along the \
             bottom and the right edge, and Project > Fit view frames the whole project.",
        ],
    ),
    (
        "Pitch curves",
        &[
            "Pitch (4) gives a note a sung line instead of one flat pitch — the slide into a note, \
             the fall at the end of a phrase, a vibrato you shape by hand.",
            "Press anywhere on the grid and drag: the line follows the pointer and every note it \
             crosses takes the part of the line drawn over it. One stroke can run over a whole \
             phrase, so a slide that walks from note to note is a single gesture. The stretch of \
             the curve before the first note under it and after the last is held flat.",
            "A note is cleared the moment the stroke reaches it, so painting over a note replaces \
             its old shape instead of mixing the two. Points are laid down every 1% of a note, so \
             a slow drag and a quick one give the same line. Right-click a note to clear its curve \
             — with notes selected it clears all of them.",
            "The curve is drawn against the grid rows, which are semitones: one row up is one \
             semitone, an octave is twelve. Values are stored relative to the note, so moving or \
             transposing it carries the curve along, and stretching keeps the shape proportional. \
             Undo covers curve edits like any other change.",
            "What plays the curve: a unit bank in models/ (a voicebank) sings the drawn line. A \
             NEUTRINO neural library renders its own pitch, so the curve is applied to its audio \
             afterwards, note by note, and the rendered f0 follows it as well. Both the full render \
             and the live preview bend the sound, so a curve is heard as soon as it is drawn.",
            "Curves are saved in the project: .ustx keeps them as OpenUtau pitch points, so another \
             editor shows the same bend, and the .json project keeps them as-is.",
        ],
    ),
    (
        "Vibrato",
        &[
            "A note can sing with vibrato. The panel beside the roll has a Vibrato section for the \
             selected note: turn it on and the end of the note starts to swing, in the same shape \
             OpenUtau uses, and the roll draws the wave over the note next to its pitch curve.",
            "Length is how much of the note's end the vibrato covers, in percent. Period is one full \
             swing in milliseconds: 150 ms is about six and a half swings a second, 100 ms is a \
             nervous opera wobble. Depth is how far it swings either side of the note, in cents, \
             where 100 cents is a semitone. Fade in and Fade out are percentages of the vibrato's \
             own length, so the wave arrives and leaves instead of starting in mid-swing.",
            "Shift moves where in the swing the wave begins, Drift adds a steady rise of that share \
             of the depth, and Volume link moves the level with the wave. All of it is per note, so \
             a held note can have an open vibrato while the short one beside it stays straight.",
            "The vibrato is added to the drawn pitch curve rather than replacing it: the curve sets \
             the line and the vibrato rides on top. Both are applied the same way to a unit bank \
             and to a NEUTRINO library, in the render and in the live preview, and the panel's \
             Undo covers sliding any of the settings.",
        ],
    ),
    (
        "Playback and rendering",
        &[
            "Space plays and stops. The playhead follows the mix; click or drag the ruler above \
             the grid to seek.",
            "Ctrl+R renders every track and the mix. File > Export WAV and File > Export MP3 write \
             a mixed file wherever you choose.",
            "Volume and mute on a track re-render only that stem, so a small mix change does not \
             cost a full render.",
        ],
    ),
    (
        "Voices",
        &[
            "Voices live in the models/ folder next to the editor, or in a linked folder. A \
             track's singer picker lists them OpenUtau style: search box, icon or portrait, name \
             and kind, with +, Folder, Rescan and Manage… buttons at the bottom.",
            "• A NEUTRINO voice library — a folder containing p.bin. It sings through the engine.",
            "• A packed NNSVS model — a folder with config.yaml, qst.hed and *_model.pth (the \
             folder an NNSVS recipe writes at stage 99). Download the NNSVS engine in Settings > \
             Engine, then install the folder.",
            "• A UTAU / OpenUtau unit bank — a folder with oto.ini and its wav files (oto.ini may \
             also sit in a subfolder). CV and VCV aliases work (か, - か, a か), with the UTAU \
             offset, cutoff, preutterance and overlap rules. Neutron sings it with its own singer, \
             or with an external UTAU resampler when one is set in Settings > Engine > Unit bank \
             resampler: moresampler.exe through Wine, native moresampler2, or any other UTAU \
             resampler. Left empty, it looks in resamplers/ next to the editor and in OpenUtau's \
             Resamplers folder; Use built-in singer turns that lookup off.",
            "Tools > Voicebank manager… lists every voicebank with its icon (OpenUtau \
             character.yaml image, or character.txt), name, author, voice, web, version and \
             aliases. Install folder… copies a bank into models/; Install .zip… unpacks a \
             downloaded bank archive into models/; Link folder… uses a folder of banks where it \
             is; Rescan looks again without a restart; Delete voicebank… removes an installed \
             bank from models/ after a confirmation. Banks in linked folders are never deleted.",
            "Drop a new folder into models/ and press Rescan in the manager or singer picker. \
             Neural libraries are listed before the unit banks, so adding a bank never changes \
             the default voice of a project that was already open.",
        ],
    ),
    (
        "Making a voicebank",
        &[
            "A unit bank is recordings plus an alias table. NEUTRON needs no conversion step: a \
             folder that follows the rules below works as soon as it is in models/.",
            "## 1. Record",
            "One short file per syllable: mono, 48 kHz (the editor resamples anything else), quiet \
             room, same mouth-to-mic distance, no clipping. Leave the natural silence at the head \
             and tail — the alias table points into it. A workable Japanese bank is 100–300 files: \
             a, i, u, e, o, n, then every consonant with each vowel (ka ki ku ke ko, sa shi su se \
             so, …).",
            "## 2. Name and keep them together",
            "Name a file after what it sings (a.wav, ka.wav, shi.wav) and put every recording in \
             one folder. Nothing else is required — no special filenames, no fixed order.",
            "## 3. Write oto.ini",
            "oto.ini sits next to the wavs, in Shift-JIS (what UTAU writes) or UTF-8, one line \
             per alias:",
            "`ka.wav=か,120,90,-300,60,20`",
            "That is filename=alias, offset, consonant, cutoff, preutterance, overlap, all in \
             milliseconds. Offset is how much of the head to skip before the unit starts. Cutoff \
             follows UTAU: a negative value is the length used from the offset, a positive value \
             is cut off the end of the file. Preutterance is how long before the note the \
             consonant starts, and overlap is how far the unit runs into the note before it. \
             NEUTRON reads all five, so a table from UTAU or OpenUtau works unchanged. VCV aliases \
             work as well: after a note ending in あ, `a か` is picked instead of `か`, and before \
             the first note `- か` is used. The alias is what the lyric must say: write it in \
             kana or in romaji, the same way you will type it in the score.",
            "## 4. Check it before spending hours",
            "Tools > Voicebank audit… audits the folder: minutes of audio, per-phoneme coverage, \
             level, noise floor, pitch range, and a verdict. Twenty minutes of clean singing is the \
             point where training a model becomes worthwhile; anything less is still a usable test \
             bank, and the editor will say which problems it found.",
            "## 5. Install it",
            "Open Tools > Voicebank manager… and press Install folder… to copy the finished bank \
             into models/. It appears at once in every track's singer picker as a unit bank (a \
             .zip of the bank works too with Install .zip…). Lyrics the bank has no alias for are \
             the usual cause of silence, so the coverage report in step 4 is worth reading.",
            "The audit window can cut a bank into one wav and one lab file per alias, plus a \
             metadata.csv (Tools > Voicebank audit… > Slice into units) — the layout a trainer expects.",
            "Neutron sings a recorded UTAU bank with its own singer: pitch follows the score \
             (bends and vibrato too) while the recorded vowel formants stay in place, and the \
             consonant keeps its recorded length. An external resampler can take over instead: \
             put moresampler.exe (run through Wine on Linux and macOS) or the native moresampler2 \
             into resamplers/ next to the editor or into OpenUtau's Resamplers folder, or choose \
             the program in Settings > Engine > Unit bank resampler. Press Use built-in singer \
             there to switch back. Neutron picks the aliases, timing and envelopes itself either \
             way.",
            "No recordings needed for a synthetic voice: the source tree's voice/ folder builds one \
             from sine waves (voice/synth_voice.py for the vowels, voice/build_bank.py for all 107 \
             moras and oto.ini); voice/DESIGN.md describes it.",
        ],
    ),
    (
        "Training a voice model",
        &[
            "NEUTRON does not train models itself: NEUTRINO's training recipe is not published, \
             and its voice libraries may not be used as the base of another model.",
            "Tools > Train… builds the dataset a trainer needs. Add recordings (mono or stereo \
             WAV, FLAC, MP3 and OGG all work), type the lyric of each clip, keep or drop \
             individual takes, trim silence and level-match if you want, choose a folder and \
             Export dataset.",
            "Every clip is written as 48 kHz mono together with a manifest describing the layout, \
             which NNSVS, DiffSinger or your own trainer can read. NNSVS recipes train a model \
             from singing data and pack it at stage 99 into a folder with config.yaml, qst.hed \
             and *_model.pth (see the NNSVS-based engine's docs/VOICEBANKS.md). Put that folder \
             in models/ and it is picked up like any other neural voice.",
            "The NNSVS-based engine's docs/VOICEBANKS.md has the full steps with screenshots: \
             training an NNSVS model, packing it, and installing it as a neural voice in the \
             Voicebank manager.",
        ],
    ),
    (
        "Command line",
        &[
            "The same binary works headless, for batch jobs and for checking a bank without \
             opening the editor:",
            "`neutron --render [project.ustx]`",
            "`neutron --sing <bank> <score> [out.wav]`",
            "`neutron --audit <bank>`",
            "`neutron --slice <bank> <out>`",
            "`neutron --convert in.[ustx|ust|json] out.[ustx|ust|json]`",
            "`neutron --screenshot out.png`",
            "Each of these prints its progress and exits with a non-zero status if it failed. \
             Shortcuts for the editor itself are in the Help menu.",
        ],
    ),
];

#[derive(Default)]
pub struct Guide {
    pub open: bool,
    topic: usize,
}

impl Guide {
    pub fn show(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        let mut open = self.open;
        egui::Window::new("Guide")
            .open(&mut open)
            .default_width(860.0)
            .default_height(560.0)
            .resizable(true)
            .show(ctx, |ui| {
                self.topic = self.topic.min(TOPICS.len() - 1);
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(156.0);
                        for (i, (name, _)) in TOPICS.iter().enumerate() {
                            if ui.selectable_label(self.topic == i, *name).clicked() {
                                self.topic = i;
                            }
                        }
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        ui.set_min_width(600.0);
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let (title, lines) = TOPICS[self.topic];
                                ui.heading(title);
                                ui.add_space(6.0);
                                for line in lines {
                                    if let Some(head) = line.strip_prefix("## ") {
                                        ui.add_space(8.0);
                                        ui.label(egui::RichText::new(head).strong());
                                    } else if let Some(rest) = line.strip_prefix('`') {
                                        ui.label(
                                            egui::RichText::new(rest.trim_end_matches('`'))
                                                .monospace()
                                                .size(12.0)
                                                .color(Color32::from_rgb(150, 180, 210)),
                                        );
                                    } else if let Some(rest) = line.strip_prefix("• ") {
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label("•");
                                            ui.label(rest);
                                        });
                                    } else {
                                        ui.label(egui::RichText::new(*line));
                                        ui.add_space(6.0);
                                    }
                                }
                            });
                    });
                });
            });
        self.open = open;
    }
}
