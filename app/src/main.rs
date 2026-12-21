//! NEUTRON — a usable front end for the NEUTRINO singing synthesizer.

mod audio;
mod bank;
mod engine;
mod engine_dl;
mod files;
mod guide;
mod model;
mod musicxml;
mod resampler;
mod roll;
mod sing;
mod train;
mod update;
mod ust;
mod ustx;
mod voicebank;

use eframe::egui::{self, Align2, Color32, FontId, Pos2, RichText, Stroke};
use engine::Msg;
use model::{Note, Project, Track, TrackKind};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};

fn main() -> eframe::Result<()> {
    let root = engine::app_root();
    let settings = Settings::load(&root);
    let args: Vec<String> = std::env::args().collect();

    // headless voicebank audit: neutron --audit <bank folder>
    if let Some(pos) = args.iter().position(|a| a == "--audit") {
        let Some(dir) = args.get(pos + 1) else {
            eprintln!("usage: neutron --audit <voicebank folder>");
            std::process::exit(2);
        };
        match bank::audit(std::path::Path::new(dir)) {
            Ok(r) => {
                print!("{}", r.text);
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("cannot audit {dir}: {e}");
                std::process::exit(1);
            }
        }
    }

    // headless unit slicing: neutron --slice <bank folder> <out folder>
    if let Some(pos) = args.iter().position(|a| a == "--slice") {
        let (Some(dir), Some(out)) = (args.get(pos + 1), args.get(pos + 2)) else {
            eprintln!("usage: neutron --slice <voicebank folder> <out folder>");
            std::process::exit(2);
        };
        match bank::slice_bank(std::path::Path::new(dir), std::path::Path::new(out)) {
            Ok(s) => {
                println!("{s}");
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("cannot slice {dir}: {e}");
                std::process::exit(1);
            }
        }
    }

    // headless score conversion: neutron --convert in.[ust|ustx|json] out.[ust|ustx|json]
    if let Some(pos) = args.iter().position(|a| a == "--convert") {
        let (Some(src), Some(dst)) = (args.get(pos + 1), args.get(pos + 2)) else {
            eprintln!("usage: neutron --convert <in.[ust|ustx|json]> <out.[ust|ustx|json]>");
            std::process::exit(2);
        };
        let proj = load_score(src).unwrap_or_else(|e| {
            eprintln!("cannot load {src}: {e}");
            std::process::exit(2);
        });
        let r = if dst.ends_with(".json") {
            std::fs::write(dst, proj.to_json()).map_err(|e| e.to_string())
        } else if dst.to_lowercase().ends_with(".ust") {
            ust::save(std::path::Path::new(dst), &proj)
        } else {
            ustx::save(std::path::Path::new(dst), &proj)
        };
        match r {
            Ok(_) => {
                let notes: usize = proj.tracks.iter().map(|t| t.notes.len()).sum();
                println!(
                    "wrote {dst}: {} track(s), {notes} note(s), {:.0} bpm",
                    proj.tracks.len(),
                    proj.tempo
                );
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("cannot write {dst}: {e}");
                std::process::exit(1);
            }
        }
    }

    // headless concatenative singing: neutron --sing <bank> <score> [out.wav]
    if let Some(pos) = args.iter().position(|a| a == "--sing") {
        let (Some(bdir), Some(src)) = (args.get(pos + 1), args.get(pos + 2)) else {
            eprintln!("usage: neutron --sing <voicebank folder> <score.ustx|ust|json> [out.wav]");
            std::process::exit(2);
        };
        let out = args.get(pos + 3).cloned().unwrap_or_else(|| {
            root.join("output")
                .join("bank_sing.wav")
                .to_string_lossy()
                .to_string()
        });
        let proj = if src == "--demo" {
            let eng = engine_from_settings(&root, &settings);
            let first = eng.voices().first().cloned().unwrap_or_default();
            model::demo_project(&first)
        } else {
            load_score(src).unwrap_or_else(|e| {
                eprintln!("cannot load {src}: {e}");
                std::process::exit(2);
            })
        };
        let mut bk = match sing::Bank::load(std::path::Path::new(bdir)) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("cannot open {bdir}: {e}");
                std::process::exit(2);
            }
        };
        let eng = engine_from_settings(&root, &settings);
        let Some(track) = proj.tracks.iter().find(|t| t.is_vocal()) else {
            eprintln!("sing failed: project has no vocal track");
            std::process::exit(1);
        };
        match eng.sing_unit_bank(
            &mut bk,
            &track.notes,
            proj.secs_per_beat(),
            track.transpose,
            std::path::Path::new(&out),
        ) {
            Ok((s, engine)) => {
                println!(
                    "{} units{}, {} notes sung{}, max pitch shift {:.1} st",
                    bk.units.len(),
                    if bk.measured {
                        " (source pitch measured from the samples)"
                    } else {
                        ""
                    },
                    s.notes,
                    match engine {
                        Some(e) => format!(" with {e}"),
                        None => String::new(),
                    },
                    s.max_shift
                );
                if !s.missing.is_empty() {
                    println!("missing morae: {}", s.missing.join(" "));
                }
                println!("wrote {}", s.wav.display());
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("sing failed: {e}");
                std::process::exit(1);
            }
        }
    }

    // headless live preview: neutron --preview <score> <seconds>
    if let Some(pos) = args.iter().position(|a| a == "--preview") {
        let src = args.get(pos + 1).cloned().unwrap_or_else(|| "--demo".into());
        let secs: f64 = args
            .get(pos + 2)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0.0);
        let eng = engine_from_settings(&root, &settings);
        let mut proj = if src == "--demo" {
            let first = eng.voices().first().cloned().unwrap_or_default();
            model::demo_project(&first)
        } else {
            load_score(&src).unwrap_or_else(|e| {
                eprintln!("cannot load {src}: {e}");
                std::process::exit(2);
            })
        };
        normalize_voices(&mut proj, &eng.voice_names());
        let (tx, rx) = channel();
        let e2 = eng.clone();
        std::thread::spawn(move || e2.live_preview(&proj, secs, tx));
        while let Ok(m) = rx.recv() {
            match m {
                Msg::LivePreview {
                    path,
                    start_secs,
                    dur,
                    f0,
                    label,
                    ..
                } => {
                    println!(
                        "{label}: {:.2}s starting at {:.2}s, {} f0 frames -> {}",
                        dur,
                        start_secs,
                        f0.len(),
                        path.display()
                    );
                }
                Msg::LiveFailed(e) => {
                    eprintln!("preview failed: {e}");
                    std::process::exit(1);
                }
                Msg::Log(l) => println!("{l}"),
                _ => {}
            }
        }
        std::process::exit(0);
    }

    // headless batch render: neutron --render [score.ustx]
    if let Some(pos) = args.iter().position(|a| a == "--render") {
        let mut early = match args.get(pos + 1) {
            Some(p) if p != "--demo" => load_score(p).unwrap_or_else(|e| {
                eprintln!("cannot load score: {e}");
                std::process::exit(2);
            }),
            _ => {
                let eng = engine_from_settings(&root, &settings);
                let first = eng.voices().first().cloned().unwrap_or_default();
                model::demo_project(&first)
            }
        };
        let eng = engine_from_settings(&root, &settings);
        normalize_voices(&mut early, &eng.voice_names());
        let proj = early;
        let (tx, rx) = channel();
        let p2 = proj.clone();
        std::thread::spawn(move || eng.render(p2, tx));
        let mut code = 0;
        while let Ok(m) = rx.recv() {
            match m {
                Msg::Log(l) => println!("{l}"),
                Msg::Stage(s, f) => println!("[{:5.1}%] {s}", f * 100.0),
                Msg::F0(i, v) => println!("track {i}: f0 frames {}", v.len()),
                Msg::TrackWav(i, p) => println!("track {i}: {}", p.display()),
                Msg::Preview(p) => println!("mix: {}", p.display()),
                Msg::Done => break,
                Msg::Failed(e) => {
                    eprintln!("FAILED: {e}");
                    code = 1;
                    break;
                }
                _ => {}
            }
        }
        std::process::exit(code);
    }

    let shot = args
        .iter()
        .position(|a| a == "--screenshot")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);

    // a Windows update parks the old program as .old.exe; remove it now that
    // the old process is gone
    update::cleanup_old();

    // the app id must match neutron.desktop so the dock shows the name and icon
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1500.0, 900.0])
        .with_min_inner_size([900.0, 560.0])
        .with_title("NEUTRON")
        .with_app_id("neutron");
    if let Some(icon) = app_icon() {
        viewport = viewport.with_icon(icon);
    }
    let opts = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "NEUTRON",
        opts,
        Box::new(move |cc| Ok(Box::new(App::new(cc, root, shot)))),
    )
}

/// Window and dock icon, compiled in from `assets/icon.png`.
fn app_icon() -> Option<std::sync::Arc<egui::IconData>> {
    let png: &[u8] = include_bytes!("../../assets/icon.png");
    let img = image::load_from_memory(png).ok()?.to_rgba8();
    Some(std::sync::Arc::new(egui::IconData {
        rgba: img.as_raw().clone(),
        width: img.width(),
        height: img.height(),
    }))
}

struct App {
    engine: engine::Engine,
    proj: Project,
    roll: roll::Roll,
    sel_track: usize,
    player: audio::Player,
    /// where Play should start once the mix it asked for is rendered
    play_after_render: Option<f64>,
    /// the score as it was last opened or saved, to know if quitting would
    /// throw work away
    saved: String,
    /// the close button was pressed and the score is dirty: ask first
    confirm_quit: bool,
    /// the user already answered the quit question: let the window go
    allow_close: bool,
    /// gains and mutes the loaded mix was built with: a slider move rebuilds it
    mix_gains: Vec<(u32, bool)>,
    mix_dirty: Option<std::time::Instant>,
    remix_rx: Option<Receiver<PathBuf>>,
    /// track whose name is being edited, and the text being typed
    rename: Option<usize>,
    rename_buf: String,
    rename_focus: bool,
    log: Vec<String>,
    stage: String,
    progress: f32,
    rx: Option<Receiver<Msg>>,
    rendering: bool,
    f0: Vec<Option<Vec<f32>>>,
    track_wav: Vec<Option<PathBuf>>,
    undo: Vec<String>,
    redo: Vec<String>,
    lyric_buf: String,
    lyric_track: usize,
    lyric_note: Option<usize>,
    /// ask the lyric box to take keyboard focus on the next frame
    focus_lyric: bool,
    /// the lyric box currently has keyboard focus (don't render on every keystroke)
    lyric_focus: bool,
    /// the lyric box has been typed into since it took focus
    lyric_edited: bool,
    /// an edit arrived while typing: preview it once the lyric is committed
    pending_preview: bool,
    /// every name in models/ that can sing (neural libraries and unit banks)
    voices: Vec<String>,
    /// full voicebank list for the manager and singer picker, in menu order
    voice_info: Vec<voicebank::Info>,
    /// loaded icons/portraits of voicebanks, cleared on rescan
    avatars: voicebank::Avatars,
    /// search text in the track's OpenUtau-style singer picker
    singer_search: String,
    /// ask the singer picker's search box to take focus on the next frame
    singer_focus: bool,
    /// screenshot check: open the first track's singer picker once
    shot_picker: bool,
    status: String,
    play_pos: f64,
    last_note_len: f64,
    shot: Option<Shot>,
    // live (per-phrase) preview
    live: bool,
    live_rx: Option<Receiver<Msg>>,
    live_busy: bool,
    /// start audio when the in-flight preview finishes (only for an explicit Play)
    live_autoplay: bool,
    edit_at: Option<std::time::Instant>,
    last_state: String,
    last_sel: Option<(usize, usize)>,
    /// path of the last full mix, so Play always uses the whole song
    mix: Option<PathBuf>,
    /// short synth blip for auditioning a clicked note
    click_child: Option<std::process::Child>,
    /// one continuous voice for the keyboard strip, so sliding between keys glides
    glide: audio::Glide,
    /// copied notes, rebased so the first one starts at 0
    clip: Vec<Note>,
    /// where the user last clicked the ruler: the next preview renders there
    focus_at: Option<f64>,
    settings: Settings,
    settings_open: bool,
    /// in-app update: check GitHub Releases, download, swap and restart
    updater: update::Updater,
    /// in-app download and setup of the NNSVS-based engine
    engine_dl: engine_dl::EngineDownloader,
    /// dataset builder for an external voice-model trainer
    train: train::Train,
    /// voicebank audit: is this recording set enough to train on?
    bank: bank::Bank,
    /// voicebank manager window: list, install, link and delete voicebanks
    voice_manager: voicebank::Manager,
    /// Help → Guide window
    guide: guide::Guide,
    /// track whose colour window is open
    color_pick: Option<usize>,
    /// backing tracks decoded at a low rate, for the faint peaks in the roll
    clips: std::collections::HashMap<String, std::sync::Arc<Vec<f32>>>,
    /// loudest sample of each decoded backing track, so the peak view can fit
    /// a loud take in the pane instead of letting it run into the frame
    clip_peak: std::collections::HashMap<String, f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
enum Theme {
    #[default]
    Dark,
    Light,
}

/// Everything the settings window edits. Kept in settings.json next to the binary.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Settings {
    theme: Theme,
    /// the colour every surface takes its hue from (dark themes keep it dark)
    theme_color: [u8; 3],
    accent: [u8; 3],
    device: engine::Device,
    /// engine worker threads, 0 = one per core
    threads: usize,
    /// free video memory needed before Auto picks the GPU
    gpu_min_free_mb: u64,
    /// beats a live preview renders after the edit
    live_after: f64,
    /// play a short synth blip when a note or key is clicked
    audition: bool,
    /// recently opened or saved scores, newest first
    recent: Vec<String>,
    /// folder with the engine programs; empty = bin/ next to the editor
    engine_dir: String,
    /// extra folders that hold voicebanks, besides models/
    voice_dirs: Vec<String>,
    /// external UTAU resampler for unit banks: a program path, a folder,
    /// "builtin" to force Neutron's own singer, or empty to auto-detect
    resampler: String,
    /// look for a newer Neutron release on GitHub when the app starts
    check_updates: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: Theme::Dark,
            theme_color: [24, 25, 30],
            accent: [167, 227, 39],
            device: engine::Device::Auto,
            threads: 0,
            gpu_min_free_mb: 2600,
            live_after: 6.0,
            audition: true,
            recent: Vec::new(),
            engine_dir: String::new(),
            voice_dirs: Vec::new(),
            resampler: String::new(),
            check_updates: true,
        }
    }
}

impl Settings {
    fn load(root: &std::path::Path) -> Self {
        std::fs::read_to_string(root.join("settings.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn save(&self, root: &std::path::Path) {
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(root.join("settings.json"), s);
        }
    }

    /// Point an engine at the engine and voice folders chosen in Settings.
    fn apply_engine(&self, eng: &mut engine::Engine) {
        let dir = self.engine_dir.trim();
        let bin = (!dir.is_empty()).then(|| std::path::Path::new(dir));
        eng.set_locations(bin, &self.voice_dirs);
        eng.resampler_choice = self.resampler.trim().to_string();
    }
}

/// Engine with the engine and voice folders from the settings file.
fn engine_from_settings(root: &std::path::Path, s: &Settings) -> engine::Engine {
    let mut e = engine::Engine::new(root.to_path_buf());
    s.apply_engine(&mut e);
    e
}

/// Folder that holds the engine programs: the folder itself, or its bin/.
fn engine_bin_dir(dir: &std::path::Path) -> Option<PathBuf> {
    if engine::has_engine(dir) {
        return Some(dir.to_path_buf());
    }
    let b = dir.join("bin");
    if engine::has_engine(&b) {
        return Some(b);
    }
    None
}

/// Panel colours that follow the theme (the piano roll keeps its own dark canvas).
#[derive(Clone, Copy)]
struct Palette {
    base: Color32,
    panel: Color32,
    card: Color32,
    card_sel: Color32,
}

/// Hue, saturation and value of an sRGB colour, all in 0..=1 (hue in degrees).
fn rgb_hsv(c: [u8; 3]) -> (f32, f32, f32) {
    let r = c[0] as f32 / 255.0;
    let g = c[1] as f32 / 255.0;
    let b = c[2] as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d <= f32::EPSILON {
        0.0
    } else if max == r {
        (60.0 * ((g - b) / d)).rem_euclid(360.0)
    } else if max == g {
        60.0 * ((b - r) / d) + 120.0
    } else {
        60.0 * ((r - g) / d) + 240.0
    };
    (h, if max <= f32::EPSILON { 0.0 } else { d / max }, max)
}

fn hsv_rgb(h: f32, s: f32, v: f32) -> Color32 {
    let hh = h.rem_euclid(360.0) / 60.0;
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - ((hh % 2.0) - 1.0).abs());
    let (r, g, b) = match hh as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    let to = |f: f32| ((f + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(to(r), to(g), to(b))
}

/// Linear blend of two colours, `t` = 0 keeps `a`.
fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

/// The note colour a track gets until it is given one.
const DEFAULT_NOTE: [u8; 3] = [86, 140, 200];

/// Track colours that stay readable on the dark roll.
const TRACK_COLORS: [[u8; 3]; 8] = [
    [86, 140, 200],
    [70, 190, 180],
    [120, 200, 110],
    [225, 200, 90],
    [230, 140, 70],
    [220, 90, 95],
    [225, 120, 190],
    [160, 120, 220],
];

/// Lyric text on a note of colour `c`.
fn ink_on(c: [u8; 3]) -> Color32 {
    if c[0] as u32 + c[1] as u32 + c[2] as u32 > 430 {
        Color32::from_rgb(16, 18, 22)
    } else {
        Color32::from_rgb(238, 242, 248)
    }
}

/// A clickable colour square that works inside a menu: it applies the colour
/// straight away, because a colour picker opens a popup and that popup closed
/// the menu before it could be used.
fn swatch(ui: &mut egui::Ui, rgb: [u8; 3], current: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::click());
    ui.painter()
        .rect_filled(rect, 3.0, Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
    let edge = if resp.hovered() {
        Color32::WHITE
    } else {
        Color32::from_black_alpha(120)
    };
    ui.painter().rect_stroke(
        rect,
        3.0,
        egui::Stroke::new(if current { 2.0 } else { 1.0 }, edge),
        egui::StrokeKind::Inside,
    );
    resp.on_hover_text(format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]))
        .clicked()
}

/// The chosen theme colour gives every surface its hue; Dark/Light only decides
/// how far the panels sit from black or white, so one colour suits both.
fn palette(s: &Settings) -> Palette {
    let (h, sat, v) = rgb_hsv(s.theme_color);
    match s.theme {
        Theme::Dark => Palette {
            base: hsv_rgb(h, sat * 0.9, (v * 0.92).min(0.30)),
            panel: hsv_rgb(h, sat * 0.85, (v + 0.04).min(0.34)),
            card: hsv_rgb(h, sat * 0.80, (v + 0.05).min(0.36)),
            card_sel: hsv_rgb(h, sat * 0.70, (v + 0.13).min(0.44)),
        },
        Theme::Light => Palette {
            base: hsv_rgb(h, sat * 0.12, 0.94),
            panel: hsv_rgb(h, sat * 0.06, 0.98),
            card: hsv_rgb(h, sat * 0.16, 0.90),
            card_sel: mix(hsv_rgb(h, sat * 0.16, 0.90), accent_color(s), 0.22),
        },
    }
}

/// A dark version of the theme colour: the piano roll stays dark in both themes.
fn roll_tint(s: &Settings) -> Color32 {
    let (h, sat, v) = rgb_hsv(s.theme_color);
    hsv_rgb(h, sat, v.min(0.22))
}

fn accent_color(s: &Settings) -> Color32 {
    Color32::from_rgb(s.accent[0], s.accent[1], s.accent[2])
}

fn apply_style(ctx: &egui::Context, s: &Settings) {
    let mut style = (*ctx.style()).clone();
    style.visuals = match s.theme {
        Theme::Dark => egui::Visuals::dark(),
        Theme::Light => egui::Visuals::light(),
    };
    let accent = accent_color(s);
    let pal = palette(s);
    style.visuals.panel_fill = pal.panel;
    style.visuals.window_fill = pal.panel;
    style.visuals.faint_bg_color = pal.card;
    style.visuals.selection.bg_fill = accent.gamma_multiply(0.55);
    style.visuals.selection.stroke = egui::Stroke::new(1.0_f32, accent);
    style.visuals.hyperlink_color = accent;
    style.visuals.widgets.hovered.bg_fill = accent.gamma_multiply(0.35);
    style.visuals.widgets.hovered.fg_stroke.color = accent;
    style.visuals.widgets.active.bg_fill = accent.gamma_multiply(0.7);
    style.spacing.item_spacing = egui::vec2(6.0, 5.0);
    ctx.set_style(style);
}

struct Shot {
    path: PathBuf,
    phase: u8,
    frames: u32,
}

/// One row of a top-bar menu, with its shortcut right-aligned ("" for none).
fn item(ui: &mut egui::Ui, label: &str, shortcut: &str) -> egui::Response {
    ui.add(egui::Button::new(label).shortcut_text(shortcut))
}

#[derive(Default)]
struct MenuAct {
    new_project: bool,
    open: bool,
    picked: Option<String>,
    clear_recent: bool,
    save: bool,
    save_as: bool,
    export_wav: bool,
    export_mp3: bool,
    undo: bool,
    redo: bool,
    tool: Option<roll::Tool>,
    render: bool,
    train: bool,
    voicebanks: bool,
    bank: bool,
    guide: bool,
    settings: bool,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, root: PathBuf, shot: Option<PathBuf>) -> Self {
        install_fonts(&cc.egui_ctx);
        let settings = Settings::load(&root);
        apply_style(&cc.egui_ctx, &settings);

        let mut engine = engine::Engine::new(root.clone());
        settings.apply_engine(&mut engine);
        engine.device = settings.device;
        engine.min_free_mb = settings.gpu_min_free_mb;
        engine.threads = settings.threads;
        engine.live_after = settings.live_after;
        // models/ is the drop-in place: neural libraries and unit banks are
        // both found at launch, so a finished bank only has to be put there.
        // Create it now, so the folder exists and "Open folder" can open it
        // even on a fresh install where nothing has been saved yet.
        let _ = std::fs::create_dir_all(engine.models_dir());
        // Where external UTAU resamplers are found without any setting.
        let _ = std::fs::create_dir_all(engine.root.join("resamplers"));
        let voice_info = voicebank::scan(&engine.models_dir(), &engine.voice_dirs);
        let voices: Vec<String> = voice_info.iter().map(|v| v.name.clone()).collect();
        let banks: Vec<String> = voice_info
            .iter()
            .filter(|v| v.kind == engine::VoiceKind::Bank)
            .map(|v| v.name.clone())
            .collect();
        // first run on a fresh app folder: open Settings so the engine and
        // voices can be added straight away
        let first_setup = !engine.engine_found() && voices.is_empty();
        let engine_found = engine.engine_found();
        // no silent update check in screenshot mode, so captures stay repeatable
        let auto_update = settings.check_updates && shot.is_none();
        let shot_picker =
            shot.is_some() && std::env::var_os("NEUTRON_SHOT_PICKER").is_some();
        // open empty: no surprise song, no stale render from the last session
        let mut proj = Project::default();
        normalize_voices(&mut proj, &voices);
        let mut me = App {
            engine,
            proj,
            roll: roll::Roll::default(),
            sel_track: 0,
            player: audio::Player::default(),
            play_after_render: None,
            saved: String::new(),
            confirm_quit: false,
            allow_close: false,
            mix_gains: Vec::new(),
            mix_dirty: None,
            remix_rx: None,
            rename: None,
            rename_buf: String::new(),
            rename_focus: false,
            log: {
                let mut l = vec!["ready".to_string()];
                if !banks.is_empty() {
                    l.push(format!(
                        "{} unit bank(s) found in models/: {}",
                        banks.len(),
                        banks.join(", ")
                    ));
                }
                if !engine_found {
                    l.push("no engine found: add a NEUTRINO folder in Settings, or use a unit bank".into());
                }
                l
            },
            stage: String::new(),
            progress: 0.0,
            rx: None,
            rendering: false,
            f0: Vec::new(),
            track_wav: Vec::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            lyric_buf: String::new(),
            lyric_track: 0,
            lyric_note: None,
            focus_lyric: false,
            lyric_focus: false,
            lyric_edited: false,
            pending_preview: false,
            voices,
            voice_info,
            avatars: voicebank::Avatars::default(),
            singer_search: String::new(),
            singer_focus: false,
            shot_picker,
            status: String::new(),
            play_pos: 0.0,
            last_note_len: 0.5,
            shot: shot.map(|p| Shot {
                path: p,
                phase: 0,
                frames: 0,
            }),
            live: true,
            live_rx: None,
            live_busy: false,
            live_autoplay: false,
            edit_at: None,
            last_state: String::new(),
            last_sel: None,
            mix: None,
            click_child: None,
            glide: audio::Glide::default(),
            clip: Vec::new(),
            focus_at: None,
            settings,
            settings_open: first_setup,
            updater: update::Updater::default(),
            engine_dl: engine_dl::EngineDownloader::default(),
            train: train::Train::new(root.join("dataset")),
            bank: bank::Bank::new(root.join("trainingdata"), root.join("dataset")),
            voice_manager: voicebank::Manager::default(),
            guide: guide::Guide::default(),
            color_pick: None,
            clips: std::collections::HashMap::new(),
            clip_peak: std::collections::HashMap::new(),
        };
        me.last_state = score_fingerprint(&me.proj);
        // open the dataset builder for a screenshot check, without a mouse
        if std::env::var_os("NEUTRON_SHOT_TRAIN").is_some() {
            me.train.open = true;
        }
        // open the voicebank manager for a screenshot check, without a mouse
        if std::env::var_os("NEUTRON_SHOT_VOICEBANKS").is_some() {
            me.voice_manager.open = true;
        }
        // silent check at startup: a newer release puts a button in the top bar
        if auto_update {
            me.updater.check(&cc.egui_ctx);
        }
        // have the keyboard's stream open and idle, so the first key is instant
        me.glide.warm();
        me.sync_lyric();
        me.saved = me.proj.to_json();
        me
    }

    fn sync_lyric(&mut self) {
        let sel = self.roll.selected;
        let idx = self.sel_track;
        if let Some(ni) = sel {
            if let Some(n) = self.proj.tracks.get(idx).and_then(|t| t.notes.get(ni)) {
                if self.lyric_note != Some(ni) || self.lyric_track != idx {
                    self.lyric_buf = n.lyric.clone();
                }
                self.lyric_track = idx;
                self.lyric_note = Some(ni);
                return;
            }
        }
        self.lyric_note = None;
        self.lyric_buf.clear();
    }

    fn push_undo(&mut self) {
        let snap = self.proj.to_json();
        self.push_undo_snapshot(snap);
    }

    /// Push a snapshot taken *before* the change, which is what undo restores.
    fn push_undo_snapshot(&mut self, snap: String) {
        if self.undo.last().map(|s| s != &snap).unwrap_or(true) {
            self.undo.push(snap);
            if self.undo.len() > 100 {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
    }

    fn undo(&mut self) {
        if let Some(prev) = self.undo.pop() {
            let cur = self.proj.to_json();
            self.redo.push(cur);
            if let Ok(p) = Project::from_json(&prev) {
                self.proj = p;
                                    self.roll.clear_selection();

                self.sync_lyric();
            }
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.redo.pop() {
            let cur = self.proj.to_json();
            self.undo.push(cur);
            if let Ok(p) = Project::from_json(&next) {
                self.proj = p;
                                    self.roll.clear_selection();

                self.sync_lyric();
            }
        }
    }

    fn start_render(&mut self) {
        if self.rendering {
            return;
        }
        // a live preview and a full render at the same time starve the engine
        self.stop_click();
        self.live_rx = None;
        self.live_busy = false;
        self.edit_at = None;
        self.player.stop();
        let vocal_notes: usize = self
            .proj
            .tracks
            .iter()
            .filter(|t| t.is_vocal())
            .map(|t| t.notes.len())
            .sum();
        if vocal_notes == 0 && !self.has_audio() {
            self.clear_audio();
            self.status = "nothing to render: add some notes first".into();
            return;
        }
        let (tx, rx) = channel();
        self.rx = Some(rx);
        self.rendering = true;
        self.progress = 0.0;
        self.stage = "starting engine".into();
        self.log.clear();
        let engine = self.engine.clone();
        let proj = self.proj.clone();
        std::thread::spawn(move || {
            engine.render(proj, tx);
        });
    }

    fn has_notes(&self) -> bool {
        self.proj
            .tracks
            .iter()
            .any(|t| t.is_vocal() && !t.notes.is_empty())
    }

    /// Forget every rendered sound. Deleting the last note or opening another
    /// score used to leave the previous preview/mix loaded, so Play kept singing
    /// notes that were no longer in the piano roll.
    fn clear_audio(&mut self) {
        self.player.clear();
        self.mix = None;
        self.mix_gains.clear();
        self.mix_dirty = None;
        self.remix_rx = None;
        self.track_wav.clear();
        self.play_pos = 0.0;
        self.f0.clear();
        self.live_rx = None;
        self.live_busy = false;
        self.live_autoplay = false;
        self.edit_at = None;
    }

    /// Song position (seconds) the live preview should render around.
    fn focus_secs(&self) -> f64 {
        if let Some(i) = self.roll.selected {
            if let Some(n) = self.proj.tracks.get(self.sel_track).and_then(|t| t.notes.get(i)) {
                return n.start * self.proj.secs_per_beat() + 0.02;
            }
        }
        self.play_pos
    }

    fn tick_live(&mut self, ctx: &egui::Context) {
        let mut msgs = Vec::new();
        if let Some(rx) = &self.live_rx {
            while let Ok(m) = rx.try_recv() {
                msgs.push(m);
            }
        }
        for m in msgs {
            match m {
                Msg::LivePreview {
                    track,
                    path,
                    start_secs,
                    dur,
                    f0,
                    label,
                } => {
                    // splice the new pitch curve into the displayed one
                    if !f0.is_empty() {
                        if self.f0.len() <= track {
                            self.f0.resize(track + 1, None);
                        }
                        let curve = self.f0[track].get_or_insert_with(Vec::new);
                        let start = (start_secs * 100.0).round() as usize;
                        if curve.len() < start + f0.len() {
                            curve.resize(start + f0.len(), 0.0);
                        }
                        curve[start..start + f0.len()].copy_from_slice(&f0);
                    }
                    self.stop_click();
                    if self.live_autoplay {
                        self.player.play_clip(path, start_secs);
                        self.play_pos = start_secs;
                        self.status = format!("live preview: {label} ({dur:.1}s)");
                    } else {
                        // edits refresh the clip silently: never start audio by itself
                        if !self.player.is_playing() {
                            self.player.set_clip(path, start_secs);
                        }
                        self.status = format!("preview ready: {label} ({dur:.1}s) — press Play");
                    }
                    self.live_busy = false;
                    self.live_rx = None;
                    ctx.request_repaint();
                }
                Msg::LiveFailed(e) => {
                    self.status = format!("preview failed: {}", e.lines().next().unwrap_or(""));
                    self.live_busy = false;
                    self.live_rx = None;
                }
                // device choice and other engine notes belong in the log
                Msg::Log(l) => self.log.push(l),
                _ => {}
            }
        }

        // debounce: render once the edit has settled
        if self.live && !self.live_busy && !self.rendering {
            if let Some(t) = self.edit_at {
                if t.elapsed() >= std::time::Duration::from_millis(120) {
                    self.edit_at = None;
                    self.start_live_preview(false);
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_millis(40));
                }
            }
        }
    }

    fn start_live_preview(&mut self, autoplay: bool) {
        let focus = self.focus_at.take();
        if !self.has_notes() {
            // drop the old clip, or Play would sound like the previous score
            self.clear_audio();
            self.status = "nothing to play: the score has no notes".into();
            return;
        }
        let focus = focus.unwrap_or_else(|| self.focus_secs());
        let engine = self.engine.clone();
        let proj = self.proj.clone();
        let (tx, rx) = channel();
        self.live_rx = Some(rx);
        self.live_busy = true;
        self.live_autoplay = autoplay;
        self.status = "rendering phrase…".into();
        std::thread::spawn(move || {
            engine.live_preview(&proj, focus, tx);
        });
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
                Msg::Log(l) => self.log.push(l),
                Msg::Stage(s, f) => {
                    self.stage = s;
                    self.progress = f.clamp(0.0, 1.0);
                }
                Msg::F0(i, v) => {
                    if self.f0.len() <= i {
                        self.f0.resize(i + 1, None);
                    }
                    self.f0[i] = Some(v);
                }
                Msg::TrackWav(i, p) => {
                    if self.track_wav.len() <= i {
                        self.track_wav.resize(i + 1, None);
                    }
                    self.track_wav[i] = Some(p);
                }
                Msg::Preview(p) => {
                    self.player.set_source(p.clone());
                    self.mix = Some(p);
                    match self.play_after_render.take() {
                        Some(at) => {
                            self.play_pos = at;
                            self.player.play_from(at);
                        }
                        None => self.play_pos = 0.0,
                    }
                    self.mix_gains = Self::gain_snapshot(&self.proj);
                    self.mix_dirty = None;
                    self.status = "render finished".into();
                }
                Msg::Done => {
                    self.rendering = false;
                    self.progress = 1.0;
                    self.stage = "done".into();
                    self.rx = None;
                }
                Msg::Failed(e) => {
                    self.rendering = false;
                    self.rx = None;
                    self.play_after_render = None;
                    self.stage = "failed".into();
                    self.log.push(format!("error: {e}"));
                    self.status = "render failed — see log".into();
                }
                _ => {}
            }
        }
        if self.rendering {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
    }

    /// The gains/mutes the score currently has, to notice a volume change.
    fn gain_snapshot(p: &Project) -> Vec<(u32, bool)> {
        p.tracks
            .iter()
            .map(|t| (t.gain_db.to_bits(), t.muted))
            .collect()
    }

    /// Rebuild the mix from the stems with the new gains. The engine is not
    /// involved: the rendered track wavs and the backing files are enough, so a
    /// volume change is heard in a fraction of the time a render takes.
    fn start_remix(&mut self) {
        let mut stems: Vec<(PathBuf, f32, bool)> = Vec::new();
        for (i, t) in self.proj.tracks.iter().enumerate() {
            match &t.kind {
                TrackKind::Vocal => {
                    if let Some(Some(p)) = self.track_wav.get(i) {
                        stems.push((p.clone(), t.gain_db, t.muted));
                    }
                }
                TrackKind::Audio(p) => stems.push((PathBuf::from(p), t.gain_db, t.muted)),
            }
        }
        if stems.is_empty() {
            // nothing to rebuild from: accept the gains as they are and stop
            self.mix_gains = Self::gain_snapshot(&self.proj);
            return;
        }
        let out = self.engine.root.join("work").join("live_mix.wav");
        let (tx, rx) = channel();
        self.remix_rx = Some(rx);
        std::thread::spawn(move || {
            if engine::remix_stems(&stems, &out).is_ok() {
                let _ = tx.send(out);
            }
        });
    }

    /// Swap in a rebuilt mix without losing the play position, and rebuild it
    /// once the slider has settled.
    fn tick_remix(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.remix_rx {
            if let Ok(p) = rx.try_recv() {
                self.remix_rx = None;
                let was_playing = self.player.is_playing();
                let at = self.play_pos;
                self.mix = Some(p.clone());
                self.player.set_source(p);
                if was_playing {
                    self.player.play_from(at);
                }
                self.mix_gains = Self::gain_snapshot(&self.proj);
            }
        }
        if self.mix.is_none() || self.rendering || self.remix_rx.is_some() {
            return;
        }
        if Self::gain_snapshot(&self.proj) == self.mix_gains {
            self.mix_dirty = None;
            return;
        }
        match self.mix_dirty {
            None => self.mix_dirty = Some(std::time::Instant::now()),
            Some(t) if t.elapsed() >= std::time::Duration::from_millis(140) => {
                self.mix_dirty = None;
                self.start_remix();
            }
            // keep the frame clock running while the slider settles
            Some(_) => ctx.request_repaint_after(std::time::Duration::from_millis(50)),
        }
    }

    fn playing_beat(&mut self) -> Option<f64> {
        if let Some(pos) = self.player.position() {
            self.play_pos = pos;
            return Some(pos / self.proj.secs_per_beat());
        }
        None
    }

    fn toggle_play(&mut self) {
        if self.player.is_playing() {
            self.player.stop();
            return;
        }
        let pos = self.play_pos.max(0.0);
        if let Some(mix) = self.mix.clone() {
            // Play always means the whole song, even if a preview clip is loaded
            if self.player.path.as_deref() != Some(mix.as_path()) {
                self.player.set_source(mix);
            }
            self.player.play_from(pos);
            return;
        }
        // nothing mixed yet: Play means the whole song, so render every vocal
        // track and mix the backing audio in, then start where Play was pressed
        if self.has_notes() || self.has_audio() {
            self.play_after_render = Some(pos);
            self.start_render();
            return;
        }
        self.player.stop();
        self.status = "nothing to play: add notes or an audio track".into();
    }

    /// True when the project has at least one backing file to mix in.
    fn has_audio(&self) -> bool {
        self.proj
            .tracks
            .iter()
            .any(|t| matches!(t.kind, TrackKind::Audio(_)))
    }

    fn seek(&mut self, beat: f64) {
        self.play_pos = beat.max(0.0) * self.proj.secs_per_beat();
        self.focus_at = Some(self.play_pos);
        if self.player.is_playing() {
            let covered = self.mix.is_some()
                || (self.play_pos >= self.player.base
                    && self.play_pos < self.player.base + self.player.duration);
            if covered {
                self.player.play_from(self.play_pos);
            } else {
                // don't keep playing a different section
                self.player.stop();
                self.status = "that part is not rendered yet — press Play to render it".into();
            }
        }
    }
}

/// Gain that makes the loudest sample of a take reach the top of the peak
/// view, with sane limits so silence is not blown up into noise.
fn fit_gain(peak: f32) -> f32 {
    if peak > 1e-4 {
        (1.0 / peak).clamp(0.05, 32.0)
    } else {
        1.0
    }
}

fn install_fonts(ctx: &egui::Context) {
    let candidates = [
        "/usr/share/fonts/google-droid-sans-fonts/DroidSansFallbackFull.ttf",
        "/usr/share/fonts/google-noto-sans-cjk-vf-fonts/NotoSansCJK-VF.ttc",
        "/usr/share/fonts/google-noto-sans-cjk-ttc-fonts/NotoSansCJK-Regular.ttc",
    ];
    let mut fonts = egui::FontDefinitions::default();
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(
                "cjk".to_owned(),
                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
            );
            for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts.families.entry(fam).or_default().push("cjk".to_owned());
            }
            break;
        }
    }
    ctx.set_fonts(fonts);
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // closing with unsaved work asks first; closing clean just stops the
        // sound and lets the window go
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            if self.is_dirty() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.confirm_quit = true;
            } else {
                self.player.stop();
            }
        }
        // the keyboard strip sounds while the button is held; letting go anywhere
        // (or turning audition off) fades the voice instead of clipping it
        if !self.settings.audition || !ctx.input(|i| i.pointer.primary_down()) {
            self.glide.note_off();
        }
        self.pump(ctx);
        self.updater.poll();
        if let Some(bin) = self.engine_dl.poll() {
            // the engine is unpacked and set up: point the app at it
            self.settings.engine_dir = bin.to_string_lossy().to_string();
            self.settings.apply_engine(&mut self.engine);
            self.rescan_voices();
            self.settings.save(&self.engine.root);
            self.engine.clear_cache();
            self.status = "NNSVS engine is ready".into();
        }
        if self.updater.is_busy() || self.engine_dl.is_busy() {
            // the worker asks for repaints too; this keeps the progress bar
            // moving even if one wakeup is missed
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
        self.tick_live(ctx);
        self.tick_remix(ctx);

        // any change that alters the singing (notes, lyrics, tempo, voice, key)
        // schedules a preview; volume and mute do not need one. Selecting a note
        // is not an edit, and typing a lyric waits for Enter instead of firing a
        // render on every keystroke.
        let state = score_fingerprint(&self.proj);
        let sel = self.roll.selected.map(|i| (self.sel_track, i));
        if state != self.last_state {
            self.last_state = state;
            // a rendered mix belongs to the score it was made from
            self.mix = None;
            if !self.has_notes() {
                // nothing on the roll: nothing may keep sounding from before
                self.clear_audio();
                self.status = "nothing to render or play: no notes".into();
            } else if self.lyric_focus {
                self.pending_preview = true;
            } else {
                self.edit_at = Some(std::time::Instant::now());
            }
        }
        if sel != self.last_sel {
            // selecting is not typing: the lyric box keeps whatever focus it has.
            // Enter (or a click in the field) puts the caret there instead, so a
            // click on the grid never swallows the next tool key or click.
            self.last_sel = sel;
            self.focus_at = None;
        }

        // built-in screenshot mode (used for UI checks without external tools)
        if let Some(s) = self.shot.as_mut() {
            s.frames += 1;
            if s.phase == 0 && s.frames > 10 {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
                s.phase = 1;
            } else if s.phase == 1 {
                let img = ctx.input(|i| {
                    i.events.iter().find_map(|e| match e {
                        egui::Event::Screenshot { image, .. } => Some(image.clone()),
                        _ => None,
                    })
                });
                if let Some(img) = img {
                    save_png(&s.path, &img);
                    s.phase = 2;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            ctx.request_repaint();
        }

        self.roll.accent = accent_color(&self.settings);
        self.roll.tint = roll_tint(&self.settings);

        let mut playhead = self.playing_beat();
        if playhead.is_none() {
            // always show the playhead, so it can be dragged anywhere
            playhead = Some(self.play_pos / self.proj.secs_per_beat());
        }

        // keyboard shortcuts (ignored while a text field is being typed into).
        // The lyric box takes focus as soon as a note is clicked, so a press of
        // Del or Space before the first character must still reach the roll.
        let typing_lyric = self.lyric_focus && self.lyric_edited;
        let text_focus = ctx.wants_keyboard_input() && !typing_lyric;
        if !text_focus {
            let (
                space,
                del,
                ctrl_z,
                ctrl_y,
                ctrl_s,
                ctrl_r,
                ctrl_o,
                ctrl_a,
                ctrl_c,
                ctrl_x,
                ctrl_v,
                tool_key,
                enter,
                f1,
            ) = ctx.input(|i| {
                (
                    i.key_pressed(egui::Key::Space),
                        i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace),
                        i.key_pressed(egui::Key::Z) && i.modifiers.command,
                        i.key_pressed(egui::Key::Y) && i.modifiers.command,
                        i.key_pressed(egui::Key::S) && i.modifiers.command,
                        i.key_pressed(egui::Key::R) && i.modifiers.command,
                        i.key_pressed(egui::Key::O) && i.modifiers.command,
                        i.key_pressed(egui::Key::A) && i.modifiers.command,
                        i.key_pressed(egui::Key::C) && i.modifiers.command,
                        i.key_pressed(egui::Key::X) && i.modifiers.command,
                    i.key_pressed(egui::Key::V) && i.modifiers.command,
                    // the tool keys are matched by where they sit on the
                    // keyboard as well as by the character they type: on a layout
                    // where 4 is a shifted key (AZERTY, QWERTZ…) a plain press
                    // never spells "4", so the physical digit decides
                    i.events
                        .iter()
                        .find_map(|e| match e {
                            egui::Event::Key {
                                key,
                                physical_key,
                                pressed: true,
                                ..
                            } => {
                                let at = physical_key.unwrap_or(*key);
                                [
                                    egui::Key::Num1,
                                    egui::Key::Num2,
                                    egui::Key::Num3,
                                    egui::Key::Num4,
                                ]
                                .iter()
                                .position(|k| *k == at)
                            }
                            egui::Event::Text(t) => match t.as_str() {
                                "1" => Some(0),
                                "2" => Some(1),
                                "3" => Some(2),
                                "4" | "$" => Some(3),
                                _ => None,
                            },
                            _ => None,
                        })
                        .or_else(|| {
                            // P is the layout-proof alias for the pitch tool
                            if i.key_pressed(egui::Key::P) && !i.modifiers.command {
                                Some(3)
                            } else {
                                None
                            }
                        }),
                    i.key_pressed(egui::Key::Enter),
                    i.key_pressed(egui::Key::F1),
                )
                });
            if let Some(k) = tool_key {
                self.roll.tool = match k {
                    0 => roll::Tool::Create,
                    1 => roll::Tool::Move,
                    2 => roll::Tool::Cut,
                    _ => roll::Tool::Pitch,
                };
            }
            if enter {
                // Enter hands the keyboard to the lyric field for the selected
                // note; the field is never opened for you by a click
                let vocal = self
                    .proj
                    .tracks
                    .get(self.sel_track)
                    .map(|t| t.is_vocal())
                    .unwrap_or(false);
                if vocal && self.roll.selected.is_some() {
                    self.focus_lyric = true;
                }
            }
            if f1 {
                self.guide.open = true;
            }
            if space {
                self.toggle_play();
            }
            if ctrl_z {
                self.undo();
            }
            if ctrl_y {
                self.redo();
            }
            if ctrl_s {
                self.save_project(false);
            }
            if ctrl_o {
                self.open_project();
            }
            if ctrl_r {
                self.start_render();
            }
            if ctrl_a {
                let n = self
                    .proj
                    .tracks
                    .get(self.sel_track)
                    .filter(|t| t.is_vocal())
                    .map(|t| t.notes.len())
                    .unwrap_or(0);
                if n > 0 {
                    self.roll.multi = (0..n).collect();
                    self.roll.selected = self.roll.multi.last().copied();
                    self.status = format!("{n} notes selected");
                }
            }
            if ctrl_c {
                self.copy_selection(false);
            }
            if ctrl_x {
                self.copy_selection(true);
            }
            if ctrl_v {
                self.paste();
            }
            if del {
                let mut kill = self.roll.multi.clone();
                if kill.is_empty() {
                    if let Some(ni) = self.roll.selected {
                        kill.push(ni);
                    }
                }
                if !kill.is_empty() {
                    self.push_undo();
                    kill.sort_unstable();
                    kill.dedup();
                    if let Some(t) = self.proj.tracks.get_mut(self.sel_track) {
                        for i in kill.iter().rev() {
                            if *i < t.notes.len() {
                                t.notes.remove(*i);
                            }
                        }
                    }
                    self.roll.clear_selection();
                    self.sync_lyric();
                }
            }
        }

        self.quit_prompt(ctx);
        self.top_bar(ctx);
        self.track_panel(ctx);
        self.bottom_panel(ctx);
        self.settings_window(ctx);
        self.track_color_window(ctx);
        self.train.show(ctx);
        self.bank.show(ctx);
        self.manager_window(ctx);
        self.guide.show(ctx);

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::from_rgb(24, 25, 30)))
            .show(ctx, |ui| {
                if self.proj.tracks.is_empty() {
                    ui.centered_and_justified(|ui| ui.label("add a track to begin"));
                    return;
                }
                let idx = self.sel_track.min(self.proj.tracks.len() - 1);
                self.sel_track = idx;
                if !self.proj.tracks[idx].is_vocal() {
                    self.audio_track_view(ui, idx);
                    return;
                }
                self.ensure_clips();
                let f0 = self.f0.get(idx).and_then(|o| o.as_ref());
                let tempo = self.proj.tempo;
                let before = self.proj.to_json();
                let ev = self.roll.draw(ui, &mut self.proj, idx, f0, tempo, playhead, &self.clips);
                if ev.changed {
                    self.last_note_len = self
                        .roll
                        .selected
                        .and_then(|i| self.proj.tracks[idx].notes.get(i))
                        .map(|n| n.dur)
                        .unwrap_or(self.last_note_len);
                }
                if ev.commit_undo {
                    self.push_undo_snapshot(before);
                }
                if let Some(b) = ev.seek {
                    self.seek(b);
                }
                if let Some(ni) = ev.audition {
                    // clicking a note only hears it: no text box opens under the
                    // pointer, so the next click or tool key lands where you aim
                    self.audition_note(idx, ni);
                }
                if let Some(p) = ev.audition_pitch {
                    self.audition_pitch(idx, p);
                }
                self.sync_lyric();
            });

        if let Some(b) = self.playing_beat() {
            let w = ctx.screen_rect().width();
            self.roll.follow(b, w);
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
    }
}

impl App {
    /// Theme, voicebanks, rendering and the small utilities, kept in settings.json.
    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let mut open = true;
        let mut changed = false;
        let mut rescan = false;
        egui::Window::new("Settings")
            .open(&mut open)
            .default_width(470.0)
            .resizable(true)
            .show(ctx, |ui| {
                let warn = Color32::from_rgb(240, 180, 90);
                ui.heading("Updates");
                ui.horizontal(|ui| {
                    ui.label(format!("Neutron {}", update::VERSION));
                    let locked = self.updater.is_busy()
                        || matches!(self.updater.state, update::State::Ready { .. });
                    if ui
                        .add_enabled(!locked, egui::Button::new("Check now"))
                        .on_hover_text("ask GitHub for the latest release")
                        .clicked()
                    {
                        self.updater.check(ctx);
                    }
                    if ui
                        .checkbox(&mut self.settings.check_updates, "Check at startup")
                        .changed()
                    {
                        changed = true;
                    }
                });
                let ustate = self.updater.state.clone();
                match ustate {
                    update::State::Idle => {
                        ui.label(
                            RichText::new(
                                "Neutron can download a newer version from GitHub Releases and install it for you.",
                            )
                            .weak()
                            .size(10.0),
                        );
                    }
                    update::State::Checking => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("checking GitHub for a newer version…");
                        });
                    }
                    update::State::UpToDate => {
                        ui.label(RichText::new("Neutron is up to date.").weak());
                    }
                    update::State::Failed(e) => {
                        ui.label(RichText::new(e).color(warn));
                    }
                    update::State::Available(rel) => {
                        ui.label(
                            RichText::new(format!("Version {} is available.", rel.version))
                                .strong(),
                        );
                        // an RPM install in /usr/bin cannot replace itself
                        let system_wide = !update::self_update_possible();
                        if system_wide {
                            ui.label(
                                RichText::new(
                                    "This copy of Neutron is installed system-wide, so it cannot replace itself. Download the new release and install it the same way you installed this copy.",
                                )
                                .weak()
                                .size(10.0),
                            );
                            if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
                                ui.label(
                                    RichText::new(format!(
                                        "sudo dnf install ./neutron-{}-1.x86_64.rpm",
                                        rel.version
                                    ))
                                    .monospace()
                                    .size(11.0),
                                );
                            }
                        }
                        ui.horizontal(|ui| {
                            if rel.asset_url.is_some() && !system_wide {
                                if ui
                                    .button("Download and install")
                                    .on_hover_text(
                                        "only the Neutron program is replaced; settings, voicebanks and the engine stay",
                                    )
                                    .clicked()
                                {
                                    self.updater.download(rel.clone(), ctx);
                                }
                            } else if !system_wide {
                                ui.label(
                                    RichText::new("This release has no prebuilt build for your system.")
                                        .color(warn),
                                );
                            }
                            if ui.small_button("Release page").clicked() {
                                files::open_url(&rel.page_url);
                            }
                        });
                        if !system_wide {
                            ui.label(
                                RichText::new("Updating replaces only the Neutron program. Save your score before restarting.")
                                    .weak()
                                    .size(10.0),
                            );
                        }
                        if !rel.notes.trim().is_empty() {
                            egui::ScrollArea::vertical()
                                .id_salt("update_notes")
                                .max_height(110.0)
                                .show(ui, |ui| {
                                    ui.label(RichText::new(rel.notes.trim()).size(11.0).weak());
                                });
                        }
                    }
                    update::State::Downloading {
                        release,
                        done,
                        total,
                    } => {
                        let frac = if total > 0 {
                            done as f32 / total as f32
                        } else {
                            0.0
                        };
                        ui.add(
                            egui::ProgressBar::new(frac.clamp(0.0, 1.0))
                                .desired_width(320.0)
                                .show_percentage(),
                        );
                        ui.label(format!("downloading Neutron {}…", release.version));
                    }
                    update::State::Ready { release, staged } => {
                        ui.label(
                            RichText::new(format!(
                                "Neutron {} is downloaded and ready to install.",
                                release.version
                            ))
                            .strong(),
                        );
                        let dirty = self.is_dirty();
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    !dirty,
                                    egui::Button::new(RichText::new("Restart and update").strong()),
                                )
                                .on_hover_text(
                                    "close Neutron, put the new version in place and start it",
                                )
                                .clicked()
                            {
                                self.install_update(&staged);
                            }
                            if dirty {
                                ui.label(
                                    RichText::new("Save your score first: updating restarts Neutron.")
                                        .color(warn),
                                );
                            }
                        });
                    }
                }
                ui.separator();

                ui.heading("Appearance");
                ui.horizontal(|ui| {
                    ui.label("Theme");
                    for (t, name) in [(Theme::Dark, "Dark"), (Theme::Light, "Light")] {
                        if ui.selectable_label(self.settings.theme == t, name).clicked() {
                            self.settings.theme = t;
                            changed = true;
                        }
                    }
                    ui.separator();
                    ui.label("Accent");
                    if ui
                        .color_edit_button_srgb(&mut self.settings.accent)
                        .changed()
                    {
                        changed = true;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Theme colour");
                    if ui
                        .color_edit_button_srgb(&mut self.settings.theme_color)
                        .changed()
                    {
                        changed = true;
                    }
                    if ui.small_button("reset").clicked() {
                        self.settings.theme_color = Settings::default().theme_color;
                        changed = true;
                    }
                    ui.label(
                        RichText::new("tints the panels and the piano roll")
                            .weak()
                            .size(10.0),
                    );
                });
                ui.separator();

                ui.heading("Rendering");
                ui.horizontal(|ui| {
                    ui.label("Device");
                    for (d, name, hint) in [
                        (
                            engine::Device::Auto,
                            "Auto",
                            "GPU while enough video memory is free, otherwise CPU",
                        ),
                        (engine::Device::Gpu, "GPU", "always render on the GPU"),
                        (engine::Device::Cpu, "CPU", "always render on the CPU"),
                    ] {
                        if ui
                            .selectable_label(self.settings.device == d, name)
                            .on_hover_text(hint)
                            .clicked()
                        {
                            self.settings.device = d;
                            changed = true;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("CPU threads");
                    if ui
                        .add(
                            egui::DragValue::new(&mut self.settings.threads)
                                .range(0..=64)
                                .speed(0.2),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    if self.settings.threads == 0 {
                        ui.label(RichText::new("auto").weak().size(10.0));
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("GPU needs (MB free)");
                    if ui
                        .add(
                            egui::DragValue::new(&mut self.settings.gpu_min_free_mb)
                                .range(512..=24000)
                                .speed(50.0),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                });
                ui.label(
                    RichText::new(
                        "the engine runs as a fresh process per render, so its video memory is released afterwards",
                    )
                    .weak()
                    .size(10.0),
                );
                ui.separator();

                ui.heading("Preview");
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.live, "Live preview while editing");
                    ui.checkbox(&mut self.settings.audition, "Click sounds");
                });
                ui.horizontal(|ui| {
                    ui.label("render");
                    if ui
                        .add(
                            egui::DragValue::new(&mut self.settings.live_after)
                                .range(2.0..=24.0)
                                .speed(0.25),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    ui.label("beats after the edit");
                });
                ui.separator();

                ui.heading("Engine");
                if self.engine.engine_found() {
                    ui.label(format!("found: {}", self.engine.bin_dir.display()));
                } else {
                    ui.label(
                        RichText::new("no engine found — only unit banks can sing until one is added")
                            .color(Color32::from_rgb(240, 180, 90)),
                    );
                    ui.label(
                        RichText::new(
                            "Download the free NNSVS engine below, or add a NEUTRINO folder you installed yourself.",
                        )
                        .weak()
                        .size(10.0),
                    );
                }
                ui.horizontal(|ui| {
                    if ui
                        .button("Add engine folder…")
                        .on_hover_text("folder with neutrino and musicXMLtoLabel, or its bin folder")
                        .clicked()
                    {
                        if let Some(dir) = files::pick_dir("Choose the NEUTRINO folder") {
                            match engine_bin_dir(&dir) {
                                Some(b) => {
                                    self.settings.engine_dir = b.to_string_lossy().to_string();
                                    self.status = format!("engine folder: {}", b.display());
                                    changed = true;
                                    rescan = true;
                                }
                                None => {
                                    self.status = format!(
                                        "{} has no neutrino and musicXMLtoLabel in it or in bin/",
                                        dir.display()
                                    );
                                }
                            }
                        }
                    }
                    if !self.settings.engine_dir.is_empty() && ui.button("Use built-in bin/").clicked()
                    {
                        self.settings.engine_dir.clear();
                        changed = true;
                        rescan = true;
                    }
                    if ui
                        .button("Official downloads")
                        .on_hover_text("opens studio-neutrino.com/downloads in your browser")
                        .clicked()
                    {
                        files::open_url("https://studio-neutrino.com/downloads/");
                    }
                });
                ui.label(
                    RichText::new(format!("engine folder: {}", self.engine.bin_dir.display()))
                        .weak()
                        .size(10.0),
                );

                ui.add_space(4.0);
                ui.label(RichText::new("Unit bank resampler").strong());
                let resolved = crate::resampler::resolve(&self.engine.root, &self.settings.resampler);
                let forced_builtin = crate::resampler::is_builtin_choice(&self.settings.resampler);
                match &resolved {
                    Ok(Some(r)) => {
                        ui.label(format!(
                            "using {}{}",
                            r.name,
                            if r.wine.is_some() { " through Wine" } else { "" }
                        ));
                        ui.label(
                            RichText::new(r.path.display().to_string())
                                .weak()
                                .size(10.0),
                        );
                        if self.settings.resampler.trim().is_empty() {
                            ui.label(
                                RichText::new(
                                    "found automatically. Press Use built-in singer to sing with Neutron's own singer.",
                                )
                                .weak()
                                .size(10.0),
                            );
                        }
                    }
                    Ok(None) => {
                        ui.label("using Neutron's own singer");
                    }
                    Err(e) => {
                        ui.label(RichText::new(e).color(Color32::from_rgb(240, 180, 90)));
                        ui.label(
                            RichText::new("unit banks fall back to Neutron's own singer")
                                .weak()
                                .size(10.0),
                        );
                    }
                }
                ui.horizontal(|ui| {
                    if ui
                        .button("Choose resampler…")
                        .on_hover_text(
                            "a UTAU resampler program: moresampler.exe, moresampler2, or any other",
                        )
                        .clicked()
                    {
                        if let Some(p) = files::pick_files("Choose a UTAU resampler program", &[])
                            .and_then(|v| v.into_iter().next())
                        {
                            self.settings.resampler = p.to_string_lossy().to_string();
                            changed = true;
                        }
                    }
                    if matches!(&resolved, Ok(Some(_)) | Err(_))
                        && ui
                            .button("Use built-in singer")
                            .on_hover_text(
                                "sing unit banks with Neutron's own singer, even if a resampler is installed",
                            )
                            .clicked()
                    {
                        self.settings.resampler = crate::resampler::BUILTIN_CHOICE.to_string();
                        changed = true;
                    }
                    if forced_builtin
                        && ui
                            .button("Auto-detect resampler")
                            .on_hover_text(
                                "look again in resamplers/ next to the app and in OpenUtau's Resamplers folder",
                            )
                            .clicked()
                    {
                        self.settings.resampler.clear();
                        changed = true;
                    }
                    if ui
                        .button("moresampler2 downloads")
                        .on_hover_text("opens the moresampler2 releases page on GitHub in your browser")
                        .clicked()
                    {
                        files::open_url("https://github.com/Astel123457/moresampler2/releases");
                    }
                });
                ui.label(
                    RichText::new(
                        "Neutron sings unit banks with its own singer, unless an external UTAU resampler is chosen or found. Left empty, Neutron looks in resamplers/ next to the app and in OpenUtau's Resamplers folder; Use built-in singer turns the lookup off. .exe files run through Wine on Linux and macOS.",
                    )
                    .weak()
                    .size(10.0),
                );

                ui.add_space(4.0);
                ui.label(RichText::new("NNSVS engine").strong());
                let dl_state = self.engine_dl.state.clone();
                match dl_state {
                    engine_dl::State::Idle => {
                        ui.label(
                            RichText::new(
                                "Neutron can download the NNSVS-based engine from GitHub and set it up. It sings with packed NNSVS model folders in models/.",
                            )
                            .weak()
                            .size(10.0),
                        );
                    }
                    engine_dl::State::Checking => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("asking GitHub for the latest engine release…");
                        });
                    }
                    engine_dl::State::Downloading {
                        version,
                        done,
                        total,
                    } => {
                        let frac = if total > 0 {
                            done as f32 / total as f32
                        } else {
                            0.0
                        };
                        ui.add(
                            egui::ProgressBar::new(frac.clamp(0.0, 1.0))
                                .desired_width(320.0)
                                .show_percentage(),
                        );
                        ui.label(format!("downloading engine {version}…"));
                    }
                    engine_dl::State::Unpacking { version } => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(format!("unpacking engine {version}…"));
                        });
                    }
                    engine_dl::State::SettingUp { version, line } => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(format!("setting up engine {version}…"));
                        });
                        ui.label(
                            RichText::new(
                                "the first setup downloads Python 3.12 and the engine packages; this can take a few minutes",
                            )
                            .weak()
                            .size(10.0),
                        );
                        if !line.is_empty() {
                            ui.label(RichText::new(line).weak().size(10.0).monospace());
                        }
                    }
                    engine_dl::State::Ready { version, bin_dir } => {
                        ui.label(
                            RichText::new(format!(
                                "NNSVS engine {version} is installed: {}",
                                bin_dir.display()
                            ))
                            .strong(),
                        );
                    }
                    engine_dl::State::Failed(e) => {
                        ui.label(RichText::new(e).color(warn));
                    }
                }
                ui.horizontal(|ui| {
                    let busy = self.engine_dl.is_busy();
                    if ui
                        .add_enabled(!busy, egui::Button::new("Download NNSVS engine"))
                        .on_hover_text(
                            "downloads the latest engine release from github.com/Nerumancer/NNSVS-BASED-ENGINE and sets it up",
                        )
                        .clicked()
                    {
                        self.engine_dl.start(self.engine.root.clone(), ui.ctx());
                    }
                    if ui
                        .small_button("Engine releases")
                        .on_hover_text("opens the engine's GitHub release page in your browser")
                        .clicked()
                    {
                        files::open_url(engine_dl::RELEASES_PAGE);
                    }
                });
                ui.label(
                    RichText::new(format!(
                        "installs into {}",
                        engine_dl::install_dir(&self.engine.root).display()
                    ))
                    .weak()
                    .size(10.0),
                );
                ui.separator();

                ui.heading("Voicebanks");
                ui.label(
                    RichText::new(self.engine.models_dir().display().to_string())
                        .weak()
                        .size(10.0),
                );
                ui.label(format!("{} voicebank(s) found", self.voice_info.len()));
                ui.label(
                    RichText::new(
                        "The voicebank manager lists every voicebank with its icon and metadata. Install a folder or .zip, link a folder of voicebanks, rescan, or delete an installed bank.",
                    )
                    .weak()
                    .size(10.0),
                );
                ui.horizontal(|ui| {
                    if ui
                        .button("Voicebank manager…")
                        .on_hover_text("list, install, link and delete voicebanks")
                        .clicked()
                    {
                        let v = self
                            .proj
                            .tracks
                            .get(self.sel_track)
                            .filter(|t| t.is_vocal())
                            .map(|t| t.voice.clone())
                            .filter(|v| !v.is_empty());
                        self.voice_manager.open_at(v);
                    }
                    if ui.button("Rescan").clicked() {
                        rescan = true;
                    }
                    if ui.button("Open folder").clicked() {
                        files::open_folder(&self.engine.models_dir());
                    }
                });
                if !self.settings.voice_dirs.is_empty() {
                    ui.label(
                        RichText::new(format!(
                            "{} linked voice folder(s)",
                            self.settings.voice_dirs.len()
                        ))
                        .weak()
                        .size(10.0),
                    );
                }
                ui.separator();

                ui.heading("Utilities");
                ui.horizontal(|ui| {
                    if ui.button("Work folder").clicked() {
                        files::open_folder(&self.engine.root.join("work"));
                    }
                    if ui.button("Output folder").clicked() {
                        files::open_folder(&self.engine.root.join("output"));
                    }
                    if ui.button("Config file").clicked() {
                        // settings.json is only written when a setting changes:
                        // write it first, so the button also works on a fresh install
                        self.settings.save(&self.engine.root);
                        files::open_path(&self.engine.root.join("settings.json"));
                    }
                });
                ui.horizontal(|ui| {
                    if ui.button("Clear preview cache").clicked() {
                        self.engine.clear_cache();
                        self.status = "preview cache cleared".into();
                    }
                    if ui.button("Clear F0 curves").clicked() {
                        self.f0.clear();
                        self.status = "pitch curves cleared".into();
                    }
                });
                ui.separator();
                ui.label(
                    RichText::new(format!("engine: {}", self.engine.root.display()))
                        .weak()
                        .size(10.0),
                );
            });
        self.settings_open = open;
        if rescan {
            self.settings.apply_engine(&mut self.engine);
            self.rescan_voices();
        }
        if changed {
            self.engine.device = self.settings.device;
            self.engine.min_free_mb = self.settings.gpu_min_free_mb;
            self.engine.threads = self.settings.threads;
            self.engine.live_after = self.settings.live_after;
            let old_resampler = std::mem::replace(
                &mut self.engine.resampler_choice,
                self.settings.resampler.trim().to_string(),
            );
            self.settings.save(&self.engine.root);
            apply_style(ctx, &self.settings);
            if self.engine.resampler_choice != old_resampler {
                // a loaded mix, preview and pitch curves belong to the singer
                // that made them: drop them and render the phrase again
                self.clear_audio();
                if self.has_notes() {
                    self.edit_at = Some(std::time::Instant::now());
                }
            }
        }
    }

    /// A track's colour in its own window, with a live sample of how a note
    /// will look. Kept out of the right-click menu because a colour picker is a
    /// popup, and a nested popup closed the menu before the colour could be set.
    fn track_color_window(&mut self, ctx: &egui::Context) {
        let Some(i) = self.color_pick else { return };
        if i >= self.proj.tracks.len() {
            self.color_pick = None;
            return;
        }
        let mut open = true;
        let name = self.proj.tracks[i].name.clone();
        egui::Window::new("Track colour")
            .open(&mut open)
            .resizable(false)
            .default_width(270.0)
            .show(ctx, |ui| {
                ui.label(RichText::new(&name).strong().size(12.0));
                ui.add_space(4.0);
                let cur = self.proj.tracks[i].color.unwrap_or(DEFAULT_NOTE);
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 34.0),
                    egui::Sense::hover(),
                );
                ui.painter().rect_filled(
                    rect,
                    4.0,
                    Color32::from_rgb(cur[0], cur[1], cur[2]),
                );
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "か",
                    FontId::proportional(14.0),
                    ink_on(cur),
                );
                ui.add_space(6.0);
                let mut c = cur;
                if ui.color_edit_button_srgb(&mut c).changed() {
                    self.proj.tracks[i].color = Some(c);
                }
                ui.add_space(4.0);
                ui.label(RichText::new("presets").weak().size(10.0));
                ui.horizontal(|ui| {
                    for p in TRACK_COLORS {
                        if swatch(ui, p, p == cur) {
                            self.proj.tracks[i].color = Some(p);
                        }
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("Theme colour").clicked() {
                        let t = self.settings.theme_color;
                        self.proj.tracks[i].color = Some(t);
                    }
                    if ui.button("No colour").clicked() {
                        self.proj.tracks[i].color = None;
                    }
                });
            });
        if !open {
            self.color_pick = None;
        }
    }

    /// The selected backing track as a peak overview: the whole file across the
    /// panel, its head glowing while it plays. A backing track used to show only
    /// its file name; now it shows the take you are working against.
    fn audio_track_view(&mut self, ui: &mut egui::Ui, idx: usize) {
        let (path, color) = match self.proj.tracks.get(idx).map(|t| (&t.kind, t.color)) {
            Some((TrackKind::Audio(p), c)) => (p.clone(), c),
            _ => return,
        };
        self.ensure_clips();
        let tc = color
            .map(|c| Color32::from_rgb(c[0], c[1], c[2]))
            .unwrap_or(Color32::from_rgb(86, 140, 200));
        let rect = ui.available_rect_before_wrap();
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 0.0, Color32::from_rgb(24, 25, 30));

        // the old placeholder text, kept as the header of the peaks
        let header = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), 76.0));
        let mut hu = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(header.shrink2(egui::vec2(12.0, 10.0)))
                .layout(egui::Layout::top_down(egui::Align::Center)),
        );
        hu.label(RichText::new("audio track").size(18.0).strong());
        // a long file name must not widen the panel: keep the file name, cut it
        // with an ellipsis, full path on hover
        let file = std::path::Path::new(&path)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| path.clone());
        hu.add(egui::Label::new(file).truncate())
            .on_hover_text(&path);
        hu.label(RichText::new("select a vocal track to edit notes").weak());

        let clip = self.clips.get(&path).cloned().unwrap_or_default();
        let dur = clip.len() as f64 / audio::PEAK_RATE as f64;
        if dur <= 0.0 || clip.is_empty() {
            p.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "could not read this file",
                FontId::proportional(14.0),
                Color32::from_rgb(150, 150, 162),
            );
            return;
        }

        let wave = egui::Rect::from_min_max(
            Pos2::new(rect.left() + 18.0, rect.top() + 96.0),
            Pos2::new(rect.right() - 18.0, rect.bottom() - 34.0),
        );
        if wave.height() < 24.0 || wave.width() < 40.0 {
            return;
        }
        let cy = wave.center().y;
        let half = wave.height() * 0.46;
        // fit the loudest point of this take to the pane: a hot mix used to run
        // into the frame while a quiet one was a thin line
        // 0.92 leaves a little air above and below the loudest bar
        let fit = fit_gain(self.clip_peak.get(&path).copied().unwrap_or(0.0)) * 0.92;
        let playing = self.player.is_playing();
        // lit while the head moves, and still lit where playback stopped
        let lit = playing || self.play_pos > 0.0;
        let head_x = wave.left() + (self.play_pos.max(0.0) / dur).clamp(0.0, 1.0) as f32 * wave.width();

        // a soft band of the track's colour behind the head
        if lit {
            let spread = 110.0;
            // a light halo of the track's colour, not a dark wash over it
            let halo = Color32::from_rgb(
                (tc.r() as f32 * 0.45 + 140.0) as u8,
                (tc.g() as f32 * 0.45 + 140.0) as u8,
                (tc.b() as f32 * 0.45 + 140.0) as u8,
            );
            // one gradient mesh instead of stacked rectangles: rectangles left
            // square steps behind the bars, which read as blocky artifacts
            let peak = if playing { 34.0 } else { 18.0 };
            let mid_y = wave.center().y;
            let cols = 36u32;
            let mut mesh = egui::Mesh::default();
            for i in 0..=cols {
                let t = i as f32 / cols as f32; // 0..1 across the halo
                let d = (t - 0.5).abs() * 2.0; // 0 on the head, 1 at the edge
                let a = (1.0 - d).powi(2) * peak;
                let x = (head_x + (t - 0.5) * 2.0 * spread).clamp(wave.left(), wave.right());
                let ink = Color32::from_rgba_unmultiplied(halo.r(), halo.g(), halo.b(), a as u8);
                let clear = Color32::from_rgba_unmultiplied(halo.r(), halo.g(), halo.b(), 0);
                for (y, c) in [(wave.top(), clear), (mid_y, ink), (wave.bottom(), clear)] {
                    mesh.vertices.push(egui::epaint::Vertex {
                        pos: Pos2::new(x, y),
                        uv: egui::epaint::WHITE_UV,
                        color: c,
                    });
                }
                if i > 0 {
                    let base = i * 3;
                    for row in 0..2u32 {
                        let p0 = base - 3 + row;
                        mesh.add_triangle(p0, p0 + 1, base + row + 1);
                        mesh.add_triangle(p0, base + row + 1, base + row);
                    }
                }
            }
            p.add(egui::Shape::mesh(mesh));
        }

        // a thin frame rounds the waveform off, so the bars do not float in
        // the pane and the head's ends read as soft rather than cut
        p.rect_stroke(
            wave.expand(8.0),
            9.0,
            Stroke::new(1.0, Color32::from_rgb(44, 46, 58)),
            egui::StrokeKind::Inside,
        );

        // peaks as short rounded bars: the shape of the take stays readable but
        // the solid slab of a filled waveform is gone. Bars are translucent with
        // a thin outline, mirrored around the centre line.
        let bar = 3.0f32;
        let gap = 2.5f32;
        let cols = (wave.width() / (bar + gap)).floor().max(1.0) as usize;
        for c in 0..cols {
            let i0 = ((c as f64 / cols as f64) * clip.len() as f64) as usize;
            let i1 = ((((c + 1) as f64 / cols as f64) * clip.len() as f64) as usize)
                .clamp(i0 + 1, clip.len());
            let mut lo = 0.0f32;
            let mut hi = 0.0f32;
            for v in &clip[i0..i1] {
                lo = lo.min(*v);
                hi = hi.max(*v);
            }
            let amp = (hi.max(-lo) * fit).clamp(0.0, 1.0);
            let x = wave.left() + c as f32 * (bar + gap);
            // the bars near the head light up, like the glow around it
            let g = if lit {
                (1.0 - (x - head_x).abs() / 260.0).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let g = g * g;
            let lift = |v: u8| (v as f32 + (255.0 - v as f32) * g * 0.7).round() as u8;
            let fill = Color32::from_rgba_unmultiplied(
                lift(tc.r()),
                lift(tc.g()),
                lift(tc.b()),
                (100.0 + 95.0 * g).round().min(255.0) as u8,
            );
            let edge = Color32::from_rgba_unmultiplied(
                lift(tc.r()),
                lift(tc.g()),
                lift(tc.b()),
                (195.0 + 60.0 * g).round().min(255.0) as u8,
            );
            let h = (amp * half).max(0.8);
            let r = egui::Rect::from_min_max(
                Pos2::new(x, (cy - h).max(wave.top() + 1.0)),
                Pos2::new(x + bar, (cy + h).min(wave.bottom() - 1.0)),
            );
            p.rect(
                r,
                bar * 0.5,
                fill,
                Stroke::new(0.7, edge),
                egui::StrokeKind::Inside,
            );
        }

        p.line_segment(
            [Pos2::new(wave.left(), cy), Pos2::new(wave.right(), cy)],
            Stroke::new(1.0, Color32::from_rgb(38, 40, 50)),
        );
        if lit {
            // the head is a strip that fades out at both ends, so it never
            // stops in a blunt cut (or a dot) at the top and bottom
            let top = wave.top() + 2.0;
            let bot = wave.bottom() - 2.0;
            let fade = (bot - top) * 0.18;
            let half_w = 0.9;
            let rows = [
                (top, 0u8),
                (top + fade, 240u8),
                (bot - fade, 240u8),
                (bot, 0u8),
            ];
            let mut mesh = egui::Mesh::default();
            for (j, (y, a)) in rows.iter().enumerate() {
                let ink = Color32::from_rgba_unmultiplied(255, 216, 224, *a);
                for x in [head_x - half_w, head_x + half_w] {
                    mesh.vertices.push(egui::epaint::Vertex {
                        pos: Pos2::new(x, *y),
                        uv: egui::epaint::WHITE_UV,
                        color: ink,
                    });
                }
                if j > 0 {
                    let b = (j as u32) * 2;
                    mesh.add_triangle(b - 2, b - 1, b + 1);
                    mesh.add_triangle(b - 2, b + 1, b);
                }
            }
            p.add(egui::Shape::mesh(mesh));
        }
        p.text(
            Pos2::new(
                head_x.clamp(wave.left() + 24.0, wave.right() - 24.0),
                wave.bottom() + 12.0,
            ),
            Align2::CENTER_TOP,
            format!("{:.2}s", self.play_pos.max(0.0)),
            FontId::monospace(11.0),
            Color32::from_rgb(190, 192, 205),
        );
    }

    /// Decode the backing tracks once at a low rate, for the faint peaks in the
    /// roll. Done when the track list changes, never once per frame.
    fn ensure_clips(&mut self) {
        let mut paths: Vec<String> = Vec::new();
        for t in &self.proj.tracks {
            if let TrackKind::Audio(p) = &t.kind {
                paths.push(p.clone());
            }
        }
        self.clips.retain(|k, _| paths.contains(k));
        self.clip_peak.retain(|k, _| paths.contains(k));
        for p in paths {
            if self.clips.contains_key(&p) {
                continue;
            }
            let path = std::path::PathBuf::from(&p);
            let mut s = audio::read_wav_mono(&path, audio::PEAK_RATE);
            if s.is_none() {
                // mp3/flac/ogg go through the same ffmpeg path the mix uses
                let tmp = std::env::temp_dir().join("neutron_ghost.wav");
                if audio::decode_via_ffmpeg(&path, &tmp).is_some() {
                    s = audio::read_wav_mono(&tmp, audio::PEAK_RATE);
                    let _ = std::fs::remove_file(&tmp);
                }
            }
            let samples = s.unwrap_or_default();
            let peak = samples.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            self.clip_peak.insert(p.clone(), peak);
            self.clips.insert(p, std::sync::Arc::new(samples));
        }
    }

    /// Re-read models/ and linked folders: a neural library and a unit bank both count as a voice.
    fn rescan_voices(&mut self) {
        self.avatars.clear();
        let infos = voicebank::scan(&self.engine.models_dir(), &self.engine.voice_dirs);
        self.voices = infos.iter().map(|v| v.name.clone()).collect();
        self.voice_info = infos;
        normalize_voices(&mut self.proj, &self.voices);
    }

    /// Voicebank manager window plus the result of background install/delete jobs.
    fn manager_window(&mut self, ctx: &egui::Context) {
        if self.voice_manager.poll(ctx).changed {
            self.rescan_voices();
            self.engine.clear_cache();
            let s = self.voice_manager.status_text();
            if !s.is_empty() {
                self.status = s.to_string();
            }
        }
        let track = self
            .proj
            .tracks
            .get(self.sel_track)
            .filter(|t| t.is_vocal())
            .map(|t| t.name.clone());
        let current = self
            .proj
            .tracks
            .get(self.sel_track)
            .map(|t| t.voice.clone());
        let out = self.voice_manager.show(
            ctx,
            &self.engine.models_dir(),
            &self.voice_info,
            &mut self.avatars,
            &mut self.settings.voice_dirs,
            track.as_deref(),
            current.as_deref(),
        );
        if out.settings_changed {
            self.settings.apply_engine(&mut self.engine);
            self.settings.save(&self.engine.root);
        }
        if out.changed {
            self.rescan_voices();
            self.engine.clear_cache();
            let s = self.voice_manager.status_text();
            if !s.is_empty() {
                self.status = s.to_string();
            }
        }
        if let Some(v) = out.assign {
            if let Some(t) = self.proj.tracks.get_mut(self.sel_track) {
                if t.is_vocal() {
                    t.voice = v;
                }
            }
            let s = self.voice_manager.status_text();
            if !s.is_empty() {
                self.status = s.to_string();
            }
        }
    }

    /// Install the downloaded update over this program and start it again.
    /// Returns only when the swap failed; on success the process exits.
    fn install_update(&mut self, staged: &std::path::Path) {
        // keep the settings file current before the process goes away
        self.settings.save(&self.engine.root);
        // process::exit skips Drop, so the audio children must stop here
        self.stop_click();
        self.player.stop();
        self.glide.stop();
        match update::install_and_restart(staged) {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                self.updater.fail(e);
                self.status = "update failed — see Settings".into();
            }
        }
    }

    fn top_bar(&mut self, ctx: &egui::Context) {
        let pal = palette(&self.settings);
        // chosen in the Open recent menu, acted on once the panel is closed
        let mut picked: Option<String> = None;
        let mut clear_recent = false;
        egui::TopBottomPanel::top("top")
            .frame(egui::Frame::NONE.fill(pal.panel).inner_margin(8.0))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("NEUTRON").size(17.0).strong());
                    ui.separator();

                    let mut act = MenuAct::default();

                    ui.menu_button("File", |ui| {
                        if item(ui, "New", "Ctrl+N").clicked() {
                            act.new_project = true;
                            ui.close();
                        }
                        if item(ui, "Open…", "Ctrl+O").clicked() {
                            act.open = true;
                            ui.close();
                        }
                        let recent = self.settings.recent.clone();
                        ui.add_enabled_ui(!recent.is_empty(), |ui| {
                            ui.menu_button("Open recent", |ui| {
                                for p in &recent {
                                    let name = std::path::Path::new(p)
                                        .file_name()
                                        .map(|s| s.to_string_lossy().to_string())
                                        .unwrap_or_else(|| p.clone());
                                    if ui.button(name).on_hover_text(p).clicked() {
                                        act.picked = Some(p.clone());
                                        ui.close();
                                    }
                                }
                                ui.separator();
                                if ui.button("Clear list").clicked() {
                                    act.clear_recent = true;
                                    ui.close();
                                }
                            });
                        });
                        ui.separator();
                        if item(ui, "Save", "Ctrl+S").clicked() {
                            act.save = true;
                            ui.close();
                        }
                        if item(ui, "Save as…", "Ctrl+Shift+S").clicked() {
                            act.save_as = true;
                            ui.close();
                        }
                        ui.separator();
                        if item(ui, "Export WAV", "").clicked() {
                            act.export_wav = true;
                            ui.close();
                        }
                        if item(ui, "Export MP3", "").clicked() {
                            act.export_mp3 = true;
                            ui.close();
                        }
                    });

                    ui.menu_button("Edit", |ui| {
                        if item(ui, "Undo", "Ctrl+Z").clicked() {
                            act.undo = true;
                            ui.close();
                        }
                        if item(ui, "Redo", "Ctrl+Y").clicked() {
                            act.redo = true;
                            ui.close();
                        }
                        ui.separator();
                        for (t, label, key, hint) in [
                            (roll::Tool::Create, "Create", "1", "click or drag on the empty grid to add notes"),
                            (roll::Tool::Move, "Move", "2", "select, move and resize notes; drag empty grid to box-select"),
                            (roll::Tool::Cut, "Cut", "3", "click a note to split it at that beat"),
                            (roll::Tool::Pitch, "Pitch", "4 / P", "drag a curve across the roll: every note it crosses follows it, right-click to reset"),
                        ] {
                            let marked = if self.roll.tool == t { "✔" } else { "  " };
                            if item(ui, &format!("{marked} {label}"), key).on_hover_text(hint).clicked() {
                                act.tool = Some(t);
                                ui.close();
                            }
                        }
                        ui.separator();
                        ui.checkbox(&mut self.live, "Live preview")
                            .on_hover_text("re-render the phrase you're editing as soon as you stop");
                    });

                    ui.menu_button("Project", |ui| {
                        if item(ui, "Render", "Ctrl+R").clicked() {
                            act.render = true;
                            ui.close();
                        }
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.label("BPM");
                            ui.add(
                                egui::DragValue::new(&mut self.proj.tempo)
                                    .speed(0.1)
                                    .range(30.0..=300.0),
                            );
                            ui.label("Meter");
                            ui.add(
                                egui::DragValue::new(&mut self.proj.beats_per_bar)
                                    .speed(1.0)
                                    .range(1..=16),
                            );
                            ui.label("/");
                            ui.add(
                                egui::DragValue::new(&mut self.proj.beat_unit)
                                    .speed(1.0)
                                    .range(1..=16),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label("Grid");
                            egui::ComboBox::from_id_salt("snap")
                                .selected_text(snap_label(self.roll.snap))
                                .width(64.0)
                                .show_ui(ui, |ui| {
                                    for s in [1.0, 0.5, 0.25, 0.125] {
                                        ui.selectable_value(&mut self.roll.snap, s, snap_label(s));
                                    }
                                });
                            ui.checkbox(&mut self.roll.show_f0, "F0")
                                .on_hover_text("draw the pitch curve");
                        });
                        if item(ui, "Fit view", "").clicked() {
                            self.roll.fit(&self.proj);
                            ui.close();
                        }
                        if let Some(t) = self.proj.tracks.get_mut(self.sel_track) {
                            if t.is_vocal() {
                                ui.separator();
                                ui.horizontal(|ui| {
                                    ui.label("Transpose");
                                    ui.add(
                                        egui::DragValue::new(&mut t.transpose)
                                            .speed(1.0)
                                            .range(-24..=24),
                                    );
                                });
                            }
                        }
                    });

                    ui.menu_button("Tools", |ui| {
                        if item(ui, "Train…", "").clicked() {
                            act.train = true;
                            ui.close();
                        }
                        ui.separator();
                        if item(ui, "Voicebank manager…", "").clicked() {
                            act.voicebanks = true;
                            ui.close();
                        }
                        if item(ui, "Voicebank audit…", "").clicked() {
                            act.bank = true;
                            ui.close();
                        }
                        ui.separator();
                        if item(ui, "Settings…", "").clicked() {
                            act.settings = true;
                            ui.close();
                        }
                    });

                    ui.menu_button("Help", |ui| {
                        if item(ui, "Guide…", "F1").clicked() {
                            act.guide = true;
                            ui.close();
                        }
                        ui.separator();
                        ui.label(RichText::new(format!("NEUTRON {}", env!("CARGO_PKG_VERSION"))).strong());
                        ui.label(RichText::new("native singing-synth editor").weak());
                        ui.separator();
                        for (k, what) in [
                            ("Space", "play / stop"),
                            ("Ctrl+Z / Ctrl+Y", "undo / redo"),
                            ("1 2 3 4 / P", "create / move / cut / pitch"),
                            ("Del", "delete the selection"),
                            ("Enter", "type the selected note's lyric"),
                            ("Ctrl+R", "render"),
                            ("wheel", "zoom, shift or ctrl for one axis"),
                        ] {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(k).monospace().weak());
                                ui.label(RichText::new(what).weak());
                            });
                        }
                    });

                    // a newer release found by the updater: the button opens
                    // Settings, where it can be downloaded and installed
                    if let Some(label) = self.updater.banner() {
                        ui.separator();
                        if ui
                            .add(egui::Button::new(
                                RichText::new(label)
                                    .strong()
                                    .color(accent_color(&self.settings)),
                            ))
                            .on_hover_text("open Settings to install the new version")
                            .clicked()
                        {
                            act.settings = true;
                        }
                    }

                    ui.separator();

                    // the active tool stays visible: it changes what a click on
                    // the grid does, so it must never be a hidden menu setting
                    for (t, label, key, hint) in [
                        (roll::Tool::Create, "Create", "1", "click or drag on the empty grid to add notes"),
                        (roll::Tool::Move, "Move", "2", "select, move and resize notes; drag empty grid to box-select"),
                        (roll::Tool::Cut, "Cut", "3", "click a note to split it at that beat"),
                        (roll::Tool::Pitch, "Pitch", "4 / P", "drag a curve across the roll: every note it crosses follows it, right-click to reset"),
                    ] {
                        if ui
                            .selectable_label(self.roll.tool == t, label)
                            .on_hover_text(format!("{hint} ({key})"))
                            .clicked()
                        {
                            self.roll.tool = t;
                        }
                    }
                    ui.separator();

                    let label = if self.player.is_playing() { "Stop" } else { "Play" };
                    if ui
                        .add(egui::Button::new(RichText::new(label).strong()))
                        .on_hover_text("space")
                        .clicked()
                    {
                        self.toggle_play();
                    }
                    ui.add(
                        egui::Slider::new(&mut self.play_pos, 0.0..=self.player.duration.max(0.1))
                            .show_value(false)
                            .text(""),
                    );
                    ui.label(
                        RichText::new(format!(
                            "{:02}:{:05.2}",
                            (self.play_pos / 60.0).floor() as i64,
                            self.play_pos % 60.0
                        ))
                        .monospace(),
                    );
                    ui.separator();

                    let busy = self.rendering;
                    if ui
                        .add_enabled(
                            !busy,
                            egui::Button::new(RichText::new("Render").strong()),
                        )
                        .on_hover_text(
                            "Ctrl+R — renders on the GPU when enough video memory is free, otherwise on the CPU",
                        )
                        .clicked()
                    {
                        self.start_render();
                    }
                    if self.live_busy {
                        ui.spinner();
                    }
                    if act.new_project {
                        self.new_project();
                    }
                    if act.open {
                        self.open_project();
                    }
                    if act.save {
                        self.save_project(false);
                    }
                    if act.save_as {
                        self.save_project(true);
                    }
                    if act.export_wav {
                        self.export(false);
                    }
                    if act.export_mp3 {
                        self.export(true);
                    }
                    if act.undo {
                        self.undo();
                    }
                    if act.redo {
                        self.redo();
                    }
                    if let Some(t) = act.tool {
                        self.roll.tool = t;
                    }
                    if act.render {
                        self.start_render();
                    }
                    if act.train {
                        self.train.open = true;
                    }
                    if act.voicebanks {
                        let v = self
                            .proj
                            .tracks
                            .get(self.sel_track)
                            .filter(|t| t.is_vocal())
                            .map(|t| t.voice.clone())
                            .filter(|v| !v.is_empty());
                        self.voice_manager.open_at(v);
                    }
                    if act.bank {
                        self.bank.open = true;
                    }
                    if act.guide {
                        self.guide.open = true;
                    }
                    if act.settings {
                        self.settings_open = true;
                    }
                    if let Some(p) = act.picked.clone() {
                        picked = Some(p);
                    }
                    if act.clear_recent {
                        clear_recent = true;
                    }
                });
            });

        if clear_recent {
            self.settings.recent.clear();
            self.settings.save(&self.engine.root);
            self.status = "recent list cleared".into();
        }
        if let Some(p) = picked {
            self.open_score(p);
        }

        if self.rendering {
            egui::TopBottomPanel::bottom("progress")
                .frame(
                    egui::Frame::NONE
                        .fill(palette(&self.settings).base)
                        .inner_margin(6.0),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::ProgressBar::new(self.progress)
                                .desired_width(320.0)
                                .show_percentage(),
                        );
                        ui.label(&self.stage);
                    });
                });
        }
    }

    fn track_panel(&mut self, ctx: &egui::Context) {
        let pal = palette(&self.settings);
        // snapshot for the OpenUtau-style singer picker: list plus loaded icons
        let infos = self.voice_info.clone();
        let icons: std::collections::HashMap<String, Option<egui::TextureHandle>> = infos
            .iter()
            .map(|v| (v.name.clone(), self.avatars.get(ctx, v.icon.as_deref())))
            .collect();
        let mut picker_install = false;
        let mut picker_rescan = false;
        let mut picker_open_folder = false;
        let mut picker_manage = false;
        let mut picker_manage_voice: Option<String> = None;
        egui::SidePanel::left("tracks")
            .resizable(false)
            .exact_width(228.0)
            .frame(egui::Frame::NONE.fill(pal.panel).inner_margin(8.0))
            .show(ctx, |ui| {
                ui.label(RichText::new("Tracks").strong());
                ui.separator();
                let mut remove: Option<usize> = None;
                let mut move_up: Option<usize> = None;
                let mut move_down: Option<usize> = None;
                for i in 0..self.proj.tracks.len() {
                    let selected = i == self.sel_track;
                    let is_vocal = self.proj.tracks[i].is_vocal();
                    let track_name = self.proj.tracks[i].name.clone();
                    let tc = self.proj.tracks[i]
                        .color
                        .map(|c| Color32::from_rgb(c[0], c[1], c[2]));
                    // the track colour marks the card's outline only: the card keeps its
                    // own fill so the name, the slider and the menu keep their contrast
                    let card_fill = if selected { pal.card_sel } else { pal.card };
                    let card_edge = match tc {
                        Some(c) => egui::Stroke::new(1.5, c),
                        None => egui::Stroke::NONE,
                    };
                    // The card itself senses clicks, so the whole card selects the track.
                    // UiBuilder::sense is registered BELOW the widgets inside the ui, so the
                    // voice menu, the volume slider and the 'x' still receive their own clicks
                    // (an interact() on the finished card sat on top and ate all of them).
                    let card = ui.scope_builder(
                        egui::UiBuilder::new().sense(egui::Sense::click()),
                        |ui| {
                            egui::Frame::NONE
                                .fill(card_fill)
                                .stroke(card_edge)
                                .inner_margin(6.0)
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        let dot = tc.unwrap_or(Color32::from_rgb(
                                            DEFAULT_NOTE[0],
                                            DEFAULT_NOTE[1],
                                            DEFAULT_NOTE[2],
                                        ));
                                        // a painted dot, not a glyph: the bundled
                                        // fonts have no U+25CF and drew a tofu box
                                        let (dot_rect, _) = ui.allocate_exact_size(
                                            egui::vec2(8.0, 8.0),
                                            egui::Sense::hover(),
                                        );
                                        ui.painter()
                                            .circle_filled(dot_rect.center(), 3.5, dot);
                                        // a long file name is cut with an ellipsis instead of
                                        // widening the panel, the full name is on hover
                                        let avail = (ui.available_width() - 18.0).max(40.0);
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(avail, 18.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                if self.rename == Some(i) {
                                                    let edit = ui.add(
                                                        egui::TextEdit::singleline(
                                                            &mut self.rename_buf,
                                                        )
                                                        .desired_width(avail - 4.0)
                                                        .font(egui::TextStyle::Body),
                                                    );
                                                    if self.rename_focus {
                                                        edit.request_focus();
                                                        self.rename_focus = false;
                                                    }
                                                    if ui.input(|inp| {
                                                        inp.key_pressed(egui::Key::Escape)
                                                    }) {
                                                        // Escape abandons the edit
                                                        self.rename = None;
                                                    } else if edit.lost_focus()
                                                        || ui.input(|inp| {
                                                            inp.key_pressed(egui::Key::Enter)
                                                        })
                                                    {
                                                        let name =
                                                            self.rename_buf.trim().to_string();
                                                        if !name.is_empty()
                                                            && name != self.proj.tracks[i].name
                                                        {
                                                            self.push_undo();
                                                            self.proj.tracks[i].name = name;
                                                        }
                                                        self.rename = None;
                                                    }
                                                } else {
                                                    let name = ui
                                                        .add(
                                                            egui::Label::new(
                                                                RichText::new(&track_name)
                                                                    .strong()
                                                                    .size(13.0),
                                                            )
                                                            .truncate()
                                                            .sense(egui::Sense::click()),
                                                        )
                                                        .on_hover_text(format!(
                                                            "{track_name}\ndouble-click to rename"
                                                        ));
                                                    if name.double_clicked() {
                                                        self.rename = Some(i);
                                                        self.rename_buf = track_name.clone();
                                                        self.rename_focus = true;
                                                    } else if name.clicked() {
                                                        self.sel_track = i;
                                                    }
                                                }
                                            },
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui
                                                    .small_button("x")
                                                    .on_hover_text("remove track")
                                                    .clicked()
                                                {
                                                    remove = Some(i);
                                                }
                                                // the card list is the track order, so
                                                // these move a track in the song
                                                if ui
                                                    .small_button("v")
                                                    .on_hover_text("move this track down")
                                                    .clicked()
                                                {
                                                    move_down = Some(i);
                                                }
                                                if ui
                                                    .small_button("^")
                                                    .on_hover_text("move this track up")
                                                    .clicked()
                                                {
                                                    move_up = Some(i);
                                                }
                                            },
                                        );
                                    });
                                    let t = &mut self.proj.tracks[i];
                                    ui.horizontal(|ui| {
                                        ui.checkbox(&mut t.muted, "").on_hover_text("mute");
                                        ui.checkbox(&mut t.show_ghost, "show").on_hover_text(
                                            "show this track faintly in the other tracks' piano roll",
                                        );
                                        ui.label(
                                            RichText::new(if t.is_vocal() {
                                                format!("{} notes", t.notes.len())
                                            } else {
                                                "audio".into()
                                            })
                                            .size(10.0)
                                            .weak(),
                                        );
                                    });
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new("vol").size(10.0).weak());
                                        ui.add(
                                            egui::Slider::new(&mut t.gain_db, -24.0..=12.0)
                                                .show_value(false),
                                        );
                                        ui.label(
                                            RichText::new(format!("{:+.1}dB", t.gain_db))
                                                .size(10.0),
                                        );
                                    });
                                    if is_vocal {
                                        let voice_now = t.voice.clone();
                                        let cur = infos.iter().find(|v| v.name == voice_now);
                                        let cur_label = cur.map(|v| v.display.clone()).unwrap_or_else(|| {
                                            if voice_now.is_empty() {
                                                "Select singer".into()
                                            } else {
                                                voice_now.clone()
                                            }
                                        });
                                        let cur_tex = icons.get(&voice_now).and_then(|o| o.clone());
                                        // this popup belongs to the track, so its
                                        // highlight is the track's colour rather
                                        // than the app accent
                                        let mut style = ui.style().as_ref().clone();
                                        if let Some(c) = tc {
                                            let sel = Color32::from_rgb(
                                                (c.r() as f32 * 0.62) as u8,
                                                (c.g() as f32 * 0.62) as u8,
                                                (c.b() as f32 * 0.62) as u8,
                                            );
                                            style.visuals.selection.bg_fill = sel;
                                            style.visuals.selection.stroke =
                                                Stroke::new(1.0, c);
                                            style.visuals.widgets.hovered.weak_bg_fill = sel;
                                            style.visuals.widgets.hovered.bg_fill = sel;
                                        }
                                        let style = std::sync::Arc::new(style);
                                        ui.set_style(style.clone());
                                        let popup_id = ui.make_persistent_id(("singer_picker", i));
                                        let was_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
                                        let btn = singer_button(ui, &cur_label, cur_tex.as_ref(), was_open);
                                        if self.shot_picker {
                                            self.shot_picker = false;
                                            self.singer_search.clear();
                                            self.singer_focus = true;
                                            egui::Popup::open_id(ui.ctx(), popup_id);
                                        }
                                        if btn.clicked() && !was_open {
                                            self.singer_search.clear();
                                            self.singer_focus = true;
                                        }
                                        egui::Popup::menu(&btn)
                                            .id(popup_id)
                                            .width(292.0)
                                            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                                            .show(|ui| {
                                                ui.set_style(style.clone());
                                                ui.add_space(4.0);
                                                let edit = ui.add(
                                                    egui::TextEdit::singleline(&mut self.singer_search)
                                                        .hint_text("Search singers")
                                                        .desired_width(f32::INFINITY),
                                                );
                                                if self.singer_focus {
                                                    edit.request_focus();
                                                    self.singer_focus = false;
                                                }
                                                let enter = edit.lost_focus()
                                                    && ui.input(|inp| inp.key_pressed(egui::Key::Enter));
                                                ui.add_space(2.0);
                                                ui.separator();
                                                let q = self.singer_search.trim().to_lowercase();
                                                let matches: Vec<&voicebank::Info> = infos
                                                    .iter()
                                                    .filter(|v| {
                                                        q.is_empty()
                                                            || v.display.to_lowercase().contains(&q)
                                                            || v.name.to_lowercase().contains(&q)
                                                            || v.author
                                                                .as_deref()
                                                                .map(|a| a.to_lowercase().contains(&q))
                                                                .unwrap_or(false)
                                                    })
                                                    .collect();
                                                let mut picked: Option<String> = None;
                                                egui::ScrollArea::vertical()
                                                    .id_salt(("singer_list", i))
                                                    .max_height(240.0)
                                                    .auto_shrink([false, true])
                                                    .show(ui, |ui| {
                                                        if matches.is_empty() {
                                                            let msg = if infos.is_empty() {
                                                                "No voicebanks yet. Use + or Manage… to install one."
                                                            } else {
                                                                "No singer matches this search."
                                                            };
                                                            ui.label(RichText::new(msg).weak().size(11.5));
                                                        }
                                                        for v in &matches {
                                                            let selected = v.name == voice_now;
                                                            let tex = icons.get(&v.name).and_then(|o| o.as_ref());
                                                            if singer_row(ui, v, tex, selected).clicked() {
                                                                picked = Some(v.name.clone());
                                                            }
                                                        }
                                                    });
                                                if picked.is_none() && enter {
                                                    picked = matches.first().map(|v| v.name.clone());
                                                }
                                                ui.separator();
                                                ui.horizontal(|ui| {
                                                    if ui
                                                        .button("+")
                                                        .on_hover_text("install a voicebank folder into models/")
                                                        .clicked()
                                                    {
                                                        picker_install = true;
                                                    }
                                                    if ui
                                                        .button("Folder")
                                                        .on_hover_text("open the models folder")
                                                        .clicked()
                                                    {
                                                        picker_open_folder = true;
                                                    }
                                                    if ui
                                                        .button("Rescan")
                                                        .on_hover_text("look for voicebanks again")
                                                        .clicked()
                                                    {
                                                        picker_rescan = true;
                                                    }
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(egui::Align::Center),
                                                        |ui| {
                                                            if ui
                                                                .button("Manage…")
                                                                .on_hover_text("voicebank manager: info, install, delete")
                                                                .clicked()
                                                            {
                                                                picker_manage = true;
                                                                picker_manage_voice =
                                                                    (!voice_now.is_empty()).then(|| voice_now.clone());
                                                            }
                                                        },
                                                    );
                                                });
                                                if let Some(name) = picked {
                                                    t.voice = name;
                                                    self.singer_search.clear();
                                                    egui::Popup::close_id(ui.ctx(), popup_id);
                                                }
                                                if picker_manage
                                                    || picker_install
                                                    || picker_open_folder
                                                    || picker_rescan
                                                {
                                                    egui::Popup::close_id(ui.ctx(), popup_id);
                                                }
                                            });
                                    }
                                });
                        },
                    );
                    if card.response.clicked() {
                        self.sel_track = i;
                        self.roll.clear_selection();
                        self.sync_lyric();
                    }
                    // right-click the card: give this track (and its notes) a colour
                    card.response
                        .interact(egui::Sense::click())
                        .context_menu(|ui| {
                            ui.label(RichText::new(&track_name).strong().size(12.0));
                            if ui.button("Rename…").clicked() {
                                self.rename = Some(i);
                                self.rename_buf = track_name.clone();
                                self.rename_focus = true;
                            }
                            ui.separator();
                            ui.label(
                                RichText::new(if is_vocal {
                                    "colour of this track's notes and outline"
                                } else {
                                    "colour of this track's peaks and outline"
                                })
                                .weak()
                                .size(10.5),
                            );
                            // squares apply straight away: a colour picker opens a
                            // popup, and opening that popup closed this menu
                            let cur = self.proj.tracks[i].color.unwrap_or(DEFAULT_NOTE);
                            ui.set_min_width(190.0);
                            ui.horizontal(|ui| {
                                for c in TRACK_COLORS {
                                    if swatch(ui, c, c == cur) {
                                        self.proj.tracks[i].color = Some(c);
                                    }
                                }
                            });
                            if ui.button("Custom colour…").clicked() {
                                self.color_pick = Some(i);
                            }
                            if ui.button("No colour").clicked() {
                                self.proj.tracks[i].color = None;
                            }
                        });
                    ui.add_space(4.0);
                }
                if picker_open_folder {
                    files::open_folder(&self.engine.models_dir());
                }
                if picker_rescan {
                    self.rescan_voices();
                    self.engine.clear_cache();
                    self.status = "voicebank list refreshed".into();
                }
                if picker_manage {
                    self.voice_manager.open_at(picker_manage_voice.clone());
                }
                if picker_install {
                    if let Some(dir) = files::pick_dir(
                        "Choose a voicebank folder (oto.ini, p.bin or a packed NNSVS model)",
                    ) {
                        self.voice_manager.open = true;
                        self.voice_manager.start_install_folder(&self.engine.models_dir(), &dir);
                        self.status = "installing voicebank…".into();
                    }
                }
                if let Some(i) = move_up {
                    if i > 0 {
                        self.move_track(i, i - 1);
                    }
                }
                if let Some(i) = move_down {
                    if i + 1 < self.proj.tracks.len() {
                        self.move_track(i, i + 1);
                    }
                }
                if let Some(i) = remove {
                    if i < self.proj.tracks.len() {
                        self.push_undo();
                        self.proj.tracks.remove(i);
                        // the last track may go too: the editor shows "add a track"
                        self.sel_track = self
                            .sel_track
                            .min(self.proj.tracks.len().saturating_sub(1));
                        self.roll.clear_selection();
                        self.sync_lyric();
                    }
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("+ Vocal").clicked() {
                        self.push_undo();
                        let voice = self.voices.first().cloned().unwrap_or_default();
                        self.proj.tracks.push(Track {
                            name: format!("Vocal {}", self.proj.tracks.len() + 1),
                            kind: TrackKind::Vocal,
                            voice,
                            transpose: 0,
                            gain_db: 0.0,
                            muted: false,
                            notes: Vec::new(),
                            color: None,
                            show_ghost: true,
                        });
                        self.sel_track = self.proj.tracks.len() - 1;
                    }
                    if ui.button("+ Audio").clicked() {
                        if let Some(p) = files::open_file("Backing track", &["wav", "mp3", "flac", "ogg", "m4a"]) {
                            self.push_undo();
                            let name = PathBuf::from(&p)
                                .file_name()
                                .map(|s| s.to_string_lossy().to_string())
                                .unwrap_or_else(|| "audio".into());
                            self.proj.tracks.push(Track {
                                name,
                                kind: TrackKind::Audio(p),
                                voice: String::new(),
                                transpose: 0,
                                gain_db: -6.0,
                                muted: false,
                                notes: Vec::new(),
                                color: None,
                                show_ghost: true,
                            });
                            self.sel_track = self.proj.tracks.len() - 1;
                        }
                    }
                });
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Peak size").size(10.0).weak());
                    ui.add(
                        egui::Slider::new(&mut self.roll.ghost_size, 0.05..=0.6)
                            .fixed_decimals(2),
                    )
                    .on_hover_text("height of the audio ghost strip at the bottom of the roll");
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Peak offset").size(10.0).weak());
                    ui.add(
                        egui::Slider::new(&mut self.roll.ghost_offset, 0.0..=1.0)
                            .fixed_decimals(2),
                    )
                    .on_hover_text("how far the peak strip hangs below the bottom edge: 0.5 shows half of it");
                });
                ui.add_space(2.0);
                ui.label(RichText::new("Zoom").size(11.0).strong());
                ui.horizontal(|ui| {
                    ui.label(RichText::new("X").size(10.0).weak());
                    ui.add(
                        egui::Slider::new(&mut self.roll.ppb, 6.0..=400.0)
                            .logarithmic(true)
                            .show_value(false),
                    )
                    .on_hover_text("horizontal zoom: how wide a beat is");
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Y").size(10.0).weak());
                    ui.add(
                        egui::Slider::new(&mut self.roll.row_h, 6.0..=32.0).show_value(false),
                    )
                    .on_hover_text("vertical zoom: how tall a pitch row is");
                });
                ui.add_space(8.0);
                ui.separator();
                ui.label(RichText::new("Note").strong());
                let sel = self.roll.selected;
                let cur = self
                    .proj
                    .tracks
                    .get(self.sel_track)
                    .filter(|t| t.is_vocal())
                    .and_then(|t| sel.and_then(|i| t.notes.get(i).cloned()));
                match cur {
                    Some(n) => {
                        ui.label(
                            RichText::new(format!(
                                "{}  ·  pitch {}  ·  beat {:.2}  ·  {:.2} long",
                                note_pitch_name(n.pitch),
                                n.pitch,
                                n.start,
                                n.dur
                            ))
                            .size(11.0)
                            .weak(),
                        );
                        if self.roll.multi.len() > 1 {
                            ui.label(
                                RichText::new(format!(
                                    "{} notes selected — drag moves them together",
                                    self.roll.multi.len()
                                ))
                                .size(10.5)
                                .color(Color32::from_rgb(130, 196, 255)),
                            );
                        }
                        ui.horizontal(|ui| {
                            ui.label("lyric");
                            // hiragana, katakana, romaji ("ra") or a bare consonant
                            // ("r") for a short consonant-like syllable; romaji is
                            // only converted once it makes a kana, so "s" -> "so" -> "そ"
                            let out = egui::TextEdit::singleline(&mut self.lyric_buf)
                                .desired_width(90.0)
                                .font(FontId::proportional(15.0))
                                .hint_text("ら / ラ / ra / r")
                                .show(ui);
                            let resp = out.response;
                            if self.focus_lyric {
                                // select the whole syllable so typing replaces it
                                let mut state = out.state;
                                let n = self.lyric_buf.chars().count();
                                state.cursor.set_char_range(Some(
                                    egui::text::CCursorRange::two(
                                        egui::text::CCursor::new(0),
                                        egui::text::CCursor::new(n),
                                    ),
                                ));
                                state.store(ui.ctx(), resp.id);
                                resp.request_focus();
                                self.focus_lyric = false;
                                self.lyric_edited = false;
                            }
                            self.lyric_focus = resp.has_focus();
                            if !self.lyric_focus {
                                self.lyric_edited = false;
                            }
                            if resp.changed() {
                                self.lyric_edited = true;
                                if let Some(kana) = model::lyric_from_input(&self.lyric_buf) {
                                    if let Some(n) = self
                                        .proj
                                        .tracks
                                        .get_mut(self.sel_track)
                                        .and_then(|t| sel.and_then(|i| t.notes.get_mut(i)))
                                    {
                                        n.lyric = kana;
                                    }
                                }
                            }
                            let enter = resp.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if enter {
                                self.commit_and_advance(sel);
                            }
                            if !self.lyric_focus && self.pending_preview {
                                self.pending_preview = false;
                                self.edit_at = Some(std::time::Instant::now());
                            }
                        });
                        if model::mora_count(&self.lyric_buf) > 1 {
                            ui.label(
                                RichText::new("one mora per note — split notes spreads this over several")
                                    .size(10.0)
                                    .color(Color32::from_rgb(240, 190, 90)),
                            );
                        }
                        ui.horizontal(|ui| {
                            if ui.small_button("split notes").clicked() {
                                self.split_lyric();
                            }
                            if ui.small_button("+12").on_hover_text("up an octave").clicked() {
                                self.transpose_note(12);
                            }
                            if ui.small_button("-12").on_hover_text("down an octave").clicked() {
                                self.transpose_note(-12);
                            }
                        });
                        ui.add_space(4.0);
                        if let Some(i) = sel {
                            self.vibrato_ui(ui, i);
                        }
                    }
                    None => {
                        ui.label(
                            RichText::new(
                                "keys on the left: play that pitch\ncreate tool: click/drag empty grid to add notes\nmove tool: click a note to select + hear it, drag to move\nmove tool: drag empty grid to box-select (shift/ctrl-click adds)\ncut tool: click a note to split it at that beat\npitch tool: drag a curve across the roll: every note it crosses follows it\npitch tool: right-click a note to reset its curve\ndrag the ruler or the red playhead: move it\ndrag the right edge to resize\nmiddle-drag pans, ctrl+middle-drag zooms\nDel deletes, ctrl+A/C/X/V, ctrl+Z/Y, 1/2/3/4 tools\nright-click deletes",
                            )
                            .size(11.0)
                            .weak(),
                        );
                    }
                }
            });
    }

    /// The selected note's vibrato, with OpenUtau's parameters and meanings:
    /// the wave covers the last `length` percent of the note and swings `depth`
    /// cents either side of it, one cycle every `period` milliseconds.
    fn vibrato_ui(&mut self, ui: &mut egui::Ui, ni: usize) {
        let Some(note) = self
            .proj
            .tracks
            .get(self.sel_track)
            .and_then(|t| t.notes.get(ni))
        else {
            return;
        };
        let mut vib = note.vibrato;
        let mut on = vib.is_some();
        let (mut changed, mut undo) = (false, false);
        egui::CollapsingHeader::new("Vibrato")
            .default_open(on)
            .show(ui, |ui| {
                if ui
                    .checkbox(&mut on, "on")
                    .on_hover_text("a sung vibrato over the end of this note")
                    .changed()
                {
                    changed = true;
                    undo = true;
                    vib = if on {
                        Some(model::Vibrato::default())
                    } else {
                        None
                    };
                }
                let Some(v) = vib.as_mut() else {
                    return;
                };
                let mut row = |ui: &mut egui::Ui,
                               what: &str,
                               val: &mut f32,
                               lo: f32,
                               hi: f32,
                               suffix: &str,
                               hint: &str| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(what).size(10.0).weak());
                        ui.add(
                            egui::Slider::new(val, lo..=hi)
                                .suffix(suffix)
                                .fixed_decimals(0),
                        )
                        .on_hover_text(hint)
                    })
                    .inner
                };
                for r in [
                    row(
                        ui,
                        "length",
                        &mut v.length,
                        0.0,
                        100.0,
                        "%",
                        "how much of the note's end sings with vibrato",
                    ),
                    row(
                        ui,
                        "period",
                        &mut v.period,
                        20.0,
                        400.0,
                        " ms",
                        "one full swing, in milliseconds: 150 ms is about six and a half a second",
                    ),
                    row(
                        ui,
                        "depth",
                        &mut v.depth,
                        5.0,
                        200.0,
                        " ct",
                        "how far it swings either side of the note; 100 cents is a semitone",
                    ),
                    row(
                        ui,
                        "fade in",
                        &mut v.fade_in,
                        0.0,
                        100.0,
                        "%",
                        "percent of the vibrato spent arriving, so the wave does not start mid-swing",
                    ),
                    row(
                        ui,
                        "fade out",
                        &mut v.fade_out,
                        0.0,
                        100.0,
                        "%",
                        "percent of the vibrato spent leaving",
                    ),
                    row(
                        ui,
                        "shift",
                        &mut v.shift,
                        0.0,
                        100.0,
                        "%",
                        "where in the swing the wave starts",
                    ),
                    row(
                        ui,
                        "drift",
                        &mut v.drift,
                        -100.0,
                        100.0,
                        "%",
                        "this share of the depth added as a steady rise or fall",
                    ),
                    row(
                        ui,
                        "vol link",
                        &mut v.volume_link,
                        -100.0,
                        100.0,
                        "%",
                        "move the level with the wave: 100 % swings the volume between 0.2 and 1.2",
                    ),
                ] {
                    changed |= r.changed();
                    undo |= r.drag_started() || (r.changed() && !r.dragged());
                }
                let hz = 1000.0 / v.period.max(1.0);
                ui.label(
                    RichText::new(format!("{hz:.1} swings a second"))
                        .size(10.0)
                        .weak(),
                );
            });
        if undo {
            self.push_undo();
        }
        if changed {
            if let Some(n) = self
                .proj
                .tracks
                .get_mut(self.sel_track)
                .and_then(|t| t.notes.get_mut(ni))
            {
                n.vibrato = vib;
            }
        }
    }

    fn bottom_panel(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("log")
            .resizable(true)
            .default_height(132.0)
            .frame(
                egui::Frame::NONE
                    .fill(palette(&self.settings).base)
                    .inner_margin(6.0),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Engine").strong().size(12.0));
                    if !self.status.is_empty() {
                        ui.label(RichText::new(&self.status).size(11.0).weak());
                    }
                });
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for l in &self.log {
                            ui.label(RichText::new(l).monospace().size(11.0));
                        }
                    });
            });
    }

    /// Move a track in the list. The pitch curves and rendered stems are
    /// indexed by track, so they move with it.
    fn move_track(&mut self, from: usize, to: usize) {
        if from >= self.proj.tracks.len() || to >= self.proj.tracks.len() {
            return;
        }
        self.push_undo();
        self.proj.tracks.swap(from, to);
        let hi = from.max(to);
        if self.f0.len() > hi {
            self.f0.swap(from, to);
        }
        if self.track_wav.len() > hi {
            self.track_wav.swap(from, to);
        }
        self.sel_track = to;
        self.roll.clear_selection();
        self.sync_lyric();
    }

    /// True when the window holds edits that are not in a file.
    fn is_dirty(&self) -> bool {
        self.proj.to_json() != self.saved
    }

    /// "Save or throw it away?" before the window closes with edits in it.
    fn quit_prompt(&mut self, ctx: &egui::Context) {
        if !self.confirm_quit {
            return;
        }
        let mut save = false;
        let mut discard = false;
        let mut cancel = false;
        egui::Window::new("Unsaved changes")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                let name = if self.proj.name.trim().is_empty() {
                    "This score"
                } else {
                    self.proj.name.as_str()
                };
                ui.label(format!("{name} has changes that are not saved."));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("Save and quit").clicked() {
                        save = true;
                    }
                    if ui.button("Quit without saving").clicked() {
                        discard = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            });
        if cancel {
            self.confirm_quit = false;
        }
        if save {
            // a score with no file gets the Save dialog; cancelling it leaves
            // the question open rather than losing the work
            if self.save_project(false) {
                self.confirm_quit = false;
                self.allow_close = true;
                self.player.stop();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        if discard {
            self.confirm_quit = false;
            self.allow_close = true;
            self.player.stop();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn new_project(&mut self) {
        self.push_undo();
        let voice = self.voices.first().cloned().unwrap_or_default();
        self.proj = Project::default();
        self.proj.tracks[0].voice = voice;
        self.roll.clear_selection();
        self.clear_audio();
        self.saved = self.proj.to_json();
    }

    /// Ask for a score. USTX is the project format, so it comes first in the
    /// dialog; .ust is the older single-track UTAU format and still opens.
    fn open_project(&mut self) {
        if let Some(p) = files::open_file("Open project (.ustx)", &["ustx", "json", "ust"]) {
            self.open_score(p);
        }
    }

    fn open_score(&mut self, p: String) {
        match load_score(&p) {
            Ok(mut proj) => {
                for t in proj.tracks.iter_mut() {
                    if t.is_vocal() && (t.voice.is_empty() || !self.voices.contains(&t.voice)) {
                        t.voice = self.voices.first().cloned().unwrap_or_default();
                    }
                }
                self.push_undo();
                self.proj = proj;
                self.roll.clear_selection();
                self.sel_track = 0;
                self.sync_lyric();
                // the previous project's sound must not follow the new score
                self.clear_audio();
                self.saved = self.proj.to_json();
                self.status = format!("opened {}", self.proj.name);
                self.remember(&p);
            }
            Err(e) => self.status = format!("cannot open {p}: {e}"),
        }
    }

    /// Keep the last few scores at the top of the Open recent list.
    fn remember(&mut self, path: &str) {
        let path = std::path::PathBuf::from(path)
            .canonicalize()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| path.to_string());
        self.settings.recent.retain(|p| p != &path);
        self.settings.recent.insert(0, path);
        self.settings.recent.truncate(10);
        self.settings.save(&self.engine.root);
    }

    fn save_project(&mut self, save_as: bool) -> bool {
        let default = self
            .engine
            .root
            .join(format!("{}.ustx", sanitize(&self.proj.name)));
        let path = match (&self.proj.path, save_as) {
            (Some(p), false) => Some(p.clone()),
            _ => files::save_file("Save score", &default.to_string_lossy(), "OpenUtau score", "ustx"),
        };
        if let Some(p) = path {
            let mut p = p;
            if std::path::Path::new(&p).extension().is_none() {
                p.push_str(".ustx");
            }
            let res = if p.ends_with(".json") {
                std::fs::write(&p, self.proj.to_json()).map_err(|e| e.to_string())
            } else if p.to_lowercase().ends_with(".ust") {
                ust::save(std::path::Path::new(&p), &self.proj)
            } else {
                ustx::save(std::path::Path::new(&p), &self.proj)
            };
            match res {
                Ok(_) => {
                    self.proj.path = Some(p.clone());
                    self.saved = self.proj.to_json();
                    self.status = format!("saved {}", p);
                    self.remember(&p);
                    return true;
                }
                Err(e) => self.status = format!("save failed: {e}"),
            }
        }
        false
    }

    fn export(&mut self, mp3: bool) {
        let Some(src) = self.player.path.clone() else {
            self.status = "render first, then export".into();
            return;
        };
        let ext = if mp3 { "mp3" } else { "wav" };
        let default = format!(
            "{}/output/{}.{}",
            self.engine.root.display(),
            sanitize(&self.proj.name),
            ext
        );
        let Some(dst) = files::save_file("Export", &default, if mp3 { "MP3" } else { "WAV" }, ext)
        else {
            return;
        };
        if mp3 {
            let st = std::process::Command::new("ffmpeg")
                .args(["-y", "-loglevel", "error", "-i"])
                .arg(&src)
                .args(["-b:a", "192k"])
                .arg(&dst)
                .status();
            self.status = match st {
                Ok(s) if s.success() => format!("exported {dst}"),
                _ => "ffmpeg export failed".into(),
            };
        } else {
            self.status = match std::fs::copy(&src, &dst) {
                Ok(_) => format!("exported {dst}"),
                Err(e) => format!("export failed: {e}"),
            };
        }
    }

    fn transpose_note(&mut self, amount: i32) {
        let mut ids = self.roll.multi.clone();
        if ids.is_empty() {
            if let Some(ni) = self.roll.selected {
                ids.push(ni);
            }
        }
        if ids.is_empty() {
            return;
        }
        self.push_undo();
        if let Some(t) = self.proj.tracks.get_mut(self.sel_track) {
            for i in ids {
                if let Some(n) = t.notes.get_mut(i) {
                    n.pitch = (n.pitch + amount).clamp(12, 108);
                }
            }
        }
    }

    /// Ctrl+C / Ctrl+X: copy the selection, rebased to start at beat 0.
    fn copy_selection(&mut self, cut: bool) {
        let mut ids = self.roll.multi.clone();
        if ids.is_empty() {
            if let Some(ni) = self.roll.selected {
                ids.push(ni);
            }
        }
        if ids.is_empty() {
            return;
        }
        ids.sort_unstable();
        ids.dedup();
        let idx = self.sel_track;
        let mut notes: Vec<Note> = self
            .proj
            .tracks
            .get(idx)
            .map(|t| {
                ids.iter()
                    .filter_map(|&i| t.notes.get(i).cloned())
                    .collect()
            })
            .unwrap_or_default();
        if notes.is_empty() {
            return;
        }
        notes.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap());
        let base = notes[0].start;
        for n in notes.iter_mut() {
            n.start -= base;
        }
        self.clip = notes;
        self.status = format!(
            "{} {} note(s)",
            if cut { "cut" } else { "copied" },
            self.clip.len()
        );
        if cut {
            self.push_undo();
            if let Some(t) = self.proj.tracks.get_mut(idx) {
                for i in ids.iter().rev() {
                    if *i < t.notes.len() {
                        t.notes.remove(*i);
                    }
                }
            }
            self.roll.clear_selection();
            self.sync_lyric();
        }
    }

    /// Ctrl+V: paste at the playhead, keeping the copied timing between notes.
    fn paste(&mut self) {
        if self.clip.is_empty() {
            self.status = "clipboard is empty".into();
            return;
        }
        let idx = self.sel_track;
        if !self.proj.tracks.get(idx).map(|t| t.is_vocal()).unwrap_or(false) {
            return;
        }
        self.push_undo();
        let spb = self.proj.secs_per_beat();
        let at = crate::roll::snap_to((self.play_pos / spb).max(0.0), self.roll.snap);
        let clip = self.clip.clone();
        let mut pasted: Vec<(f64, i32, f64, String)> = Vec::new();
        if let Some(t) = self.proj.tracks.get_mut(idx) {
            for n in &clip {
                let mut m = n.clone();
                m.start += at;
                pasted.push((m.start, m.pitch, m.dur, m.lyric.clone()));
                t.notes.push(m);
            }
        }
        self.proj.normalize_track(idx);
        let notes = &self.proj.tracks[idx].notes;
        let mut ids: Vec<usize> = pasted
            .iter()
            .filter_map(|(s, p, d, l)| note_index(notes, *s, *p, *d, l))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        if !ids.is_empty() {
            self.roll.selected = ids.last().copied();
            self.roll.multi = ids;
        }
        self.status = format!("pasted {} note(s) at beat {:.2}", clip.len(), at);
    }

    /// Play a note's pitch through a tiny local synth so clicking a note is
    /// audible right away. Never touches the engine or the GPU.
    fn audition_note(&mut self, track: usize, ni: usize) {
        if !self.settings.audition {
            return;
        }
        let Some(t) = self.proj.tracks.get(track) else { return };
        let Some(n) = t.notes.get(ni) else { return };
        let midi = n.pitch + t.transpose;
        let secs = (n.dur * self.proj.secs_per_beat()).clamp(0.08, 2.0);
        self.blip(midi, secs);
    }

    /// Play a pitch straight from the keyboard strip.
    fn audition_pitch(&mut self, track: usize, pitch: i32) {
        if !self.settings.audition {
            return;
        }
        let transpose = self.proj.tracks.get(track).map(|t| t.transpose).unwrap_or(0);
        let midi = pitch + transpose;
        // one held voice keeps a glissando smooth; a blip is only the fallback
        if self.glide.note_on(midi) {
            self.stop_click();
        } else {
            self.blip(midi, 0.5);
        }
    }

    fn blip(&mut self, midi: i32, secs: f64) {
        let path = self.engine.root.join("work/click.wav");
        let _ = std::fs::create_dir_all(self.engine.root.join("work"));
        self.stop_click();
        if audio::write_synth_note(&path, midi, secs).is_err() {
            return;
        }
        if let Ok(c) = std::process::Command::new("ffplay")
            .args(["-nodisp", "-autoexit", "-loglevel", "quiet"])
            .arg(&path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            self.click_child = Some(c);
        }
    }

    fn stop_click(&mut self) {
        if let Some(mut c) = self.click_child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    /// Enter in the lyric box: store the syllable, then move to the next note.
    /// It never adds a note — typing a lyric must not change the melody.
    fn commit_and_advance(&mut self, sel: Option<usize>) {
        let kana = model::commit_lyric(&self.lyric_buf);
        self.lyric_buf = kana.clone();
        let Some(ni) = sel else { return };
        let idx = self.sel_track;
        if self
            .proj
            .tracks
            .get(idx)
            .and_then(|t| t.notes.get(ni))
            .is_none()
        {
            return;
        }
        self.push_undo();
        if let Some(n) = self.proj.tracks.get_mut(idx).and_then(|t| t.notes.get_mut(ni)) {
            n.lyric = kana.clone();
        }
        let len = self.proj.tracks[idx].notes.len();
        if ni + 1 < len {
            self.roll.select_one(ni + 1);
        } else {
            // the last note keeps the caret: no note is invented behind it
            self.status = "last note — add notes with the create tool".into();
        }
        self.sync_lyric();
        if let Some(s) = self.roll.selected {
            self.audition_note(idx, s);
        }
        // the syllable is committed: preview it now instead of on every keystroke
        self.pending_preview = false;
        self.edit_at = Some(std::time::Instant::now());
        // keep the caret in the box, whole syllable selected, ready for the next
        self.focus_lyric = true;
    }

    /// Split a multi-mora lyric into one note per mora, keeping the total length.
    fn split_lyric(&mut self) {
        let Some(ni) = self.roll.selected else { return };
        let Some(n) = self
            .proj
            .tracks
            .get(self.sel_track)
            .and_then(|t| t.notes.get(ni))
            .cloned()
        else {
            return;
        };
        let morae: Vec<String> = model::split_morae(&model::normalize_lyric(&n.lyric));
        if morae.len() < 2 {
            self.status = "nothing to split".into();
            return;
        }
        self.push_undo();
        let per = n.dur / morae.len() as f64;
        if let Some(t) = self.proj.tracks.get_mut(self.sel_track) {
            t.notes.remove(ni);
            for (k, m) in morae.iter().enumerate() {
                t.notes.push(Note { bends: Vec::new(), vibrato: None,
                    start: n.start + per * k as f64,
                    dur: per,
                    pitch: n.pitch,
                    lyric: m.clone(),
                });
            }
        }
        self.proj.normalize_track(self.sel_track);
        self.roll.select_one(ni);
        self.sync_lyric();
    }
}

/// The track's singer button: small icon, name and a drop-down arrow, like
/// OpenUtau's singer picker.
fn singer_button(
    ui: &mut egui::Ui,
    label: &str,
    tex: Option<&egui::TextureHandle>,
    open: bool,
) -> egui::Response {
    let width = ui.available_width().max(80.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, 27.0), egui::Sense::click());
    let (fill, stroke, fg) = if open {
        let v = &ui.visuals().widgets.open;
        (v.weak_bg_fill, v.bg_stroke, v.text_color())
    } else {
        let v = ui.style().interact(&resp);
        (v.weak_bg_fill, v.bg_stroke, v.text_color())
    };
    ui.painter()
        .rect(rect, 4.0, fill, stroke, egui::StrokeKind::Inside);
    let a = egui::Rect::from_min_size(
        egui::pos2(rect.left() + 4.0, rect.center().y - 9.0),
        egui::vec2(18.0, 18.0),
    );
    voicebank::paint_avatar(ui.painter(), a, tex, label);
    let ax = rect.right() - 10.0;
    ui.painter().add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(ax - 4.0, rect.center().y - 2.0),
            egui::pos2(ax + 4.0, rect.center().y - 2.0),
            egui::pos2(ax, rect.center().y + 2.5),
        ],
        fg,
        egui::Stroke::NONE,
    ));
    let text_left = a.right() + 6.0;
    let clip = egui::Rect::from_min_max(
        egui::pos2(text_left, rect.top() + 2.0),
        egui::pos2(rect.right() - 18.0, rect.bottom() - 2.0),
    );
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), egui::FontId::proportional(12.0), fg);
    let mut p = ui.painter().clone();
    p.set_clip_rect(clip.intersect(ui.clip_rect()));
    p.galley(
        egui::pos2(text_left, rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );
    resp
}

/// One singer row inside the track picker: avatar, name and kind.
fn singer_row(
    ui: &mut egui::Ui,
    info: &voicebank::Info,
    tex: Option<&egui::TextureHandle>,
    selected: bool,
) -> egui::Response {
    let width = ui.available_width().max(120.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, 46.0), egui::Sense::click());
    let bg = if selected {
        ui.visuals().selection.bg_fill.gamma_multiply(0.45)
    } else if resp.hovered() {
        ui.visuals().widgets.hovered.weak_bg_fill
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, 4.0, bg);
    }
    let a = egui::Rect::from_min_size(
        egui::pos2(rect.left() + 4.0, rect.center().y - 17.0),
        egui::vec2(34.0, 34.0),
    );
    voicebank::paint_avatar(ui.painter(), a, tex, &info.display);
    let tx = a.right() + 8.0;
    let clip = egui::Rect::from_min_max(
        egui::pos2(tx, rect.top() + 3.0),
        egui::pos2(rect.right() - 6.0, rect.bottom() - 3.0),
    );
    let (text_color, weak) = if selected {
        (
            Color32::from_rgb(244, 247, 240),
            Color32::from_rgb(206, 217, 198),
        )
    } else {
        (ui.visuals().text_color(), ui.visuals().weak_text_color())
    };
    let name = ui.painter().layout_no_wrap(
        info.display.clone(),
        egui::FontId::proportional(13.0),
        text_color,
    );
    let caption = if info.installed {
        info.kind_label.to_string()
    } else {
        format!("{} · linked", info.kind_label)
    };
    let cap = ui
        .painter()
        .layout_no_wrap(caption, egui::FontId::proportional(10.0), weak);
    let name_h = name.size().y;
    let total = name_h + cap.size().y + 1.0;
    let top = rect.center().y - total * 0.5;
    let mut p = ui.painter().clone();
    p.set_clip_rect(clip.intersect(ui.clip_rect()));
    p.galley(egui::pos2(tx, top), name.clone(), text_color);
    p.galley(egui::pos2(tx, top + name_h + 1.0), cap, weak);
    resp.on_hover_text(format!("{}\n{}", info.display, info.kind_label))
}

/// The parts of a project that change how the voice is sung.
fn score_fingerprint(p: &Project) -> String {
    let mut s = format!("{:.3}|{}|{}|", p.tempo, p.beats_per_bar, p.beat_unit);
    for t in p.tracks.iter().filter(|t| t.is_vocal()) {
        s.push_str(&format!("{}|{}|", t.voice, t.transpose));
        for n in &t.notes {
            s.push_str(&format!(
                "{:.3},{:.3},{}:{}, ",
                n.start, n.dur, n.pitch, n.lyric
            ));
        }
    }
    s
}

/// Point every vocal track at a voice library that actually exists in models/.
fn normalize_voices(p: &mut Project, voices: &[String]) {
    let first = voices.first().cloned().unwrap_or_default();
    for t in p.tracks.iter_mut() {
        if t.is_vocal() && (t.voice.is_empty() || !voices.contains(&t.voice)) {
            t.voice = first.clone();
        }
    }
}

/// Load an OpenUtau USTX score, a UTAU UST project or a NEUTRON JSON project.
fn load_score(path: &str) -> Result<Project, String> {
    let lower = path.to_lowercase();
    if lower.ends_with(".ust") {
        ust::load(std::path::Path::new(path))
    } else if lower.ends_with(".ustx") || lower.ends_with(".yaml") {
        ustx::load(std::path::Path::new(path))
    } else {
        let txt = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let mut p = Project::from_json(&txt)?;
        p.path = Some(path.to_string());
        Ok(p)
    }
}

fn save_png(path: &PathBuf, img: &egui::ColorImage) {
    let mut buf = Vec::with_capacity(img.pixels.len() * 4);
    for px in &img.pixels {
        buf.extend_from_slice(&[px.r(), px.g(), px.b(), 255]);
    }
    if let Err(e) = image::save_buffer(
        path,
        &buf,
        img.size[0] as u32,
        img.size[1] as u32,
        image::ColorType::Rgba8,
    ) {
        eprintln!("screenshot failed: {e}");
    }
}

/// Find a note by its identity, used to keep a selection after sorting.
fn note_index(notes: &[Note], start: f64, pitch: i32, dur: f64, lyric: &str) -> Option<usize> {
    notes.iter().position(|n| {
        (n.start - start).abs() < 1e-6
            && n.pitch == pitch
            && (n.dur - dur).abs() < 1e-6
            && n.lyric == lyric
    })
}

fn sanitize(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    let t = out.trim_matches('_').to_string();
    if t.is_empty() {
        "song".into()
    } else {
        t
    }
}

fn snap_label(s: f64) -> String {
    if s >= 1.0 {
        "1/1".into()
    } else if s >= 0.5 {
        "1/2".into()
    } else if s >= 0.25 {
        "1/4".into()
    } else {
        "1/8".into()
    }
}

fn note_pitch_name(midi: i32) -> String {
    const N: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    format!("{}{}", N[(midi.rem_euclid(12)) as usize], midi / 12 - 1)
}

#[cfg(test)]
mod tests {
    /// the icon is compiled into the binary, so a bad path or bad png would
    /// only show up as a missing dock icon at run time
    #[test]
    fn the_window_icon_loads() {
        let icon = super::app_icon().expect("embedded icon decodes");
        assert_eq!((icon.width, icon.height), (512, 512));
        assert_eq!(icon.rgba.len(), 512 * 512 * 4);
        // the logo is transparent at the corners but solid in the middle
        assert!(icon.rgba.chunks(4).filter(|p| p[3] > 200).count() > 10_000);
    }
}

#[cfg(test)]
mod fit_tests {
    use super::fit_gain;

    #[test]
    fn a_hot_take_is_scaled_down_and_a_quiet_one_up() {
        assert!((fit_gain(2.0) - 0.5).abs() < 1e-6);
        assert!((fit_gain(0.25) - 4.0).abs() < 1e-6);
        assert_eq!(fit_gain(0.0), 1.0);
        // nothing is blown up out of all proportion
        assert!(fit_gain(1e-5) <= 32.0);
    }
}
