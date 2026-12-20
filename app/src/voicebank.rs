//! Voicebank manager: find, describe, install and delete voicebanks.
//!
//! A voicebank is one folder in `models/` (or in a linked folder): a UTAU /
//! OpenUtau unit bank (`oto.ini` + wavs), a NEUTRINO voice library (`p.bin`)
//! or a packed NNSVS model folder. The manager lists them OpenUtau style:
//! icon or portrait, name, kind and author, with search, install (folder or
//! `.zip`), link, rescan and delete in one window.

use crate::engine::{self, VoiceKind};
use crate::files;
use eframe::egui::{self, Align2, Color32, FontId, RichText, Stroke};
use encoding_rs::SHIFT_JIS;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

/// One voicebank found in `models/` or in a linked folder.
#[derive(Clone, Debug)]
pub struct Info {
    /// folder name; a track stores this in `voice`
    pub name: String,
    /// name shown to the user: character.yaml / character.txt name, else folder
    pub display: String,
    pub kind: VoiceKind,
    /// short kind name, e.g. "UTAU / OpenUtau unit bank"
    pub kind_label: &'static str,
    pub dir: PathBuf,
    /// parent folder: `models/` for installed banks, or a linked folder
    pub root: PathBuf,
    pub installed: bool,
    pub author: Option<String>,
    pub voice: Option<String>,
    pub web: Option<String>,
    pub version: Option<String>,
    pub icon: Option<PathBuf>,
    /// number of aliases in `oto.ini` for a unit bank; 0 for neural voices
    pub aliases: usize,
}

#[derive(Default)]
struct Meta {
    name: Option<String>,
    author: Option<String>,
    voice: Option<String>,
    web: Option<String>,
    version: Option<String>,
    image: Option<String>,
}

fn clean(s: &str) -> Option<String> {
    let t = s.trim().trim_matches('"').trim();
    (!t.is_empty()).then(|| t.to_string())
}

fn yaml_scalar(v: &serde_yaml::Value) -> Option<String> {
    match v {
        serde_yaml::Value::String(s) => clean(s),
        serde_yaml::Value::Number(n) => Some(n.to_string()),
        serde_yaml::Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Read the fields OpenUtau and UTAU put in `character.yaml` / `character.txt`.
fn parse_yaml_meta(txt: &str) -> Option<Meta> {
    let v: serde_yaml::Value = serde_yaml::from_str(txt).ok()?;
    let map = v.as_mapping()?;
    let mut m = Meta::default();
    for (k, val) in map {
        let Some(key) = k.as_str() else { continue };
        let Some(s) = yaml_scalar(val) else { continue };
        match key.trim().to_ascii_lowercase().as_str() {
            "name" => m.name = Some(s),
            "author" => m.author = Some(s),
            "voice" => m.voice = Some(s),
            "web" => m.web = Some(s),
            "version" => m.version = Some(s),
            "image" => m.image = Some(s),
            _ => {}
        }
    }
    Some(m)
}

fn parse_txt_meta(txt: &str) -> Meta {
    let mut m = Meta::default();
    for line in txt.lines() {
        let line = line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') || line.starts_with('[')
        {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let Some(v) = clean(v) else { continue };
        match k.trim().to_ascii_lowercase().as_str() {
            "name" => m.name = Some(v),
            "author" => m.author = Some(v),
            "voice" => m.voice = Some(v),
            "web" => m.web = Some(v),
            "version" => m.version = Some(v),
            "image" => m.image = Some(v),
            _ => {}
        }
    }
    m
}

/// UTAU text files are Shift-JIS more often than UTF-8; accept both.
fn decode_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => SHIFT_JIS.decode(bytes).0.into_owned(),
    }
}

/// Metadata and the folder it came from, looking next to the bank and next to
/// `oto.ini` (which may sit in a subfolder).
fn read_meta(bank: &Path, oto_base: Option<&Path>) -> (Meta, Option<PathBuf>) {
    let mut dirs: Vec<&Path> = vec![bank];
    if let Some(b) = oto_base {
        if b != bank {
            dirs.push(b);
        }
    }
    for name in ["character.yaml", "character.yml"] {
        for d in &dirs {
            let p = d.join(name);
            if p.is_file() {
                if let Ok(txt) = std::fs::read_to_string(&p) {
                    if let Some(m) = parse_yaml_meta(&txt) {
                        return (m, Some(d.to_path_buf()));
                    }
                }
            }
        }
    }
    for d in &dirs {
        let p = d.join("character.txt");
        if p.is_file() {
            if let Ok(bytes) = std::fs::read(&p) {
                return (parse_txt_meta(&decode_text(&bytes)), Some(d.to_path_buf()));
            }
        }
    }
    (Meta::default(), None)
}

/// Find the portrait/icon of a bank: the `image:` named in its metadata, or a
/// few common file names.
fn resolve_icon(
    bank: &Path,
    meta_base: Option<&Path>,
    oto_base: Option<&Path>,
    image: Option<&str>,
) -> Option<PathBuf> {
    let mut dirs: Vec<&Path> = Vec::new();
    for d in [meta_base, Some(bank), oto_base].into_iter().flatten() {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    if let Some(img) = image {
        let rel = Path::new(img.trim());
        let safe = !rel.is_absolute()
            && !rel
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)));
        if safe {
            for d in &dirs {
                let p = d.join(rel);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    const NAMES: &[&str] = &[
        "icon.png", "avatar.png", "character.png", "portrait.png", "icon.bmp", "avatar.bmp",
        "icon.jpg", "icon.jpeg", "icon.webp", "icon.gif",
    ];
    for d in &dirs {
        for n in NAMES {
            let p = d.join(n);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    // case-insensitive match for the same common names
    for d in &dirs {
        let Ok(rd) = std::fs::read_dir(d) else { continue };
        for e in rd.flatten() {
            let fname = e.file_name().to_string_lossy().to_lowercase();
            if NAMES.contains(&fname.as_str()) {
                let p = e.path();
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// Count aliases in every `oto.ini` under the bank (multi-pitch OpenUtau banks
/// keep one per pitch folder). Symlinked folders are not followed.
fn count_aliases(dir: &Path) -> usize {
    fn walk(d: &Path) -> usize {
        let Ok(rd) = std::fs::read_dir(d) else {
            return 0;
        };
        let mut n = 0;
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            let p = e.path();
            if ft.is_dir() {
                if !e.file_name().to_string_lossy().starts_with('.') {
                    n += walk(&p);
                }
            } else if ft.is_file()
                && e.file_name().to_string_lossy().eq_ignore_ascii_case("oto.ini")
            {
                if let Ok(bytes) = std::fs::read(&p) {
                    n += crate::bank::parse_oto(&crate::bank::read_oto_text(&bytes)).len();
                }
            }
        }
        n
    }
    walk(dir)
}

fn describe(name: String, kind: VoiceKind, dir: PathBuf, root: PathBuf, installed: bool) -> Info {
    let oto_base = crate::sing::find_oto(&dir).and_then(|p| p.parent().map(|p| p.to_path_buf()));
    let (meta, meta_base) = read_meta(&dir, oto_base.as_deref());
    let icon = resolve_icon(&dir, meta_base.as_deref(), oto_base.as_deref(), meta.image.as_deref());
    let display = meta.name.unwrap_or_else(|| name.clone());
    let kind_label = match kind {
        VoiceKind::Bank => "UTAU / OpenUtau unit bank",
        VoiceKind::Neural => {
            if engine::is_nnsvs_model(&dir) {
                "NNSVS model"
            } else {
                "NEUTRINO voice library"
            }
        }
    };
    let aliases = if kind == VoiceKind::Bank {
        count_aliases(&dir)
    } else {
        0
    };
    Info {
        name,
        display,
        kind,
        kind_label,
        dir,
        root,
        installed,
        author: meta.author,
        voice: meta.voice,
        web: meta.web,
        version: meta.version,
        icon,
        aliases,
    }
}

/// Every voicebank in `models/` and then in the linked folders, in the same
/// order the engine uses: neural voices first, then unit banks, alphabetical.
pub fn scan(models_dir: &Path, extra: &[PathBuf]) -> Vec<Info> {
    let mut out: Vec<Info> = Vec::new();
    let dirs = std::iter::once(models_dir.to_path_buf()).chain(extra.iter().cloned());
    for (idx, dir) in dirs.enumerate() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            let Some(name) = e.file_name().to_str().map(|s| s.to_string()) else {
                continue;
            };
            // hidden folders are staging areas while a bank is copied or unpacked
            if name.starts_with('.') {
                continue;
            }
            if out.iter().any(|i| i.name == name) {
                continue;
            }
            let Some(kind) = engine::voice_kind(&p) else {
                continue;
            };
            out.push(describe(name, kind, p, dir.clone(), idx == 0));
        }
    }
    out.sort_by(|a, b| {
        let rank = |k: VoiceKind| matches!(k, VoiceKind::Bank) as u8;
        rank(a.kind)
            .cmp(&rank(b.kind))
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

// ---------------------------------------------------------------- install / delete

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains(':')
        && Path::new(name).components().count() == 1
}

fn check_target(name: &str, models_dir: &Path) -> Result<PathBuf, String> {
    if !valid_name(name) {
        return Err(format!("invalid voicebank folder name: {name:?}"));
    }
    let dst = models_dir.join(name);
    if dst.exists() {
        return Err(format!(
            "{name} is already installed in models/. Delete it first to reinstall."
        ));
    }
    Ok(dst)
}

fn ensure_models(models_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(models_dir)
        .map_err(|e| format!("cannot create {}: {e}", models_dir.display()))
}

/// Immediate subfolders that are voicebanks themselves.
fn bank_children(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .filter(|p| {
            let n = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            !n.starts_with('.') && n != "__MACOSX" && looks_like_bank_root(p)
        })
        .collect();
    out.sort();
    out
}

/// Copy a voicebank folder into `models/`. Runs as one step: the copy goes
/// into a hidden staging folder and is renamed into place only when complete.
pub fn install_folder(src: &Path, models_dir: &Path) -> Result<String, String> {
    if engine::voice_kind(src).is_none() {
        return Err(format!(
            "{} has no p.bin, no packed NNSVS model and no oto.ini, so it is not a voicebank",
            src.display()
        ));
    }
    ensure_models(models_dir)?;
    // The staging folder lives inside models/. Copying models/ itself, an
    // ancestor of it, or a symlink to one would copy the staging folder into
    // itself until the disk or path limit is hit. Check the real paths.
    let models_c = models_dir
        .canonicalize()
        .unwrap_or_else(|_| models_dir.to_path_buf());
    let src_c = src.canonicalize().unwrap_or_else(|_| src.to_path_buf());
    if models_c.starts_with(&src_c) {
        return Err(format!(
            "{} is models/ or contains it. Choose the voicebank folder itself instead.",
            src.display()
        ));
    }
    // A folder that holds more than one bank is a container, not a bank.
    if !looks_like_bank_root(src) {
        let children = bank_children(src);
        if children.len() > 1 {
            let names: Vec<String> = children
                .iter()
                .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
                .take(4)
                .collect();
            let more = if children.len() > 4 { ", …" } else { "" };
            return Err(format!(
                "{} holds {} voicebanks ({}{}). Choose one bank folder, or use Link folder… for the whole folder.",
                src.display(),
                children.len(),
                names.join(", "),
                more
            ));
        }
    }
    let name = src
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "the chosen folder has no usable name".to_string())?;
    check_target(&name, models_dir)?;
    let stage = models_dir.join(format!(".installing-{}-{}", std::process::id(), name));
    let _ = std::fs::remove_dir_all(&stage);
    let result = files::copy_dir(src, &stage).and_then(|()| {
        let dst = models_dir.join(&name);
        if dst.exists() {
            return Err(format!("{name} is already installed in models/."));
        }
        std::fs::rename(&stage, &dst)
            .map_err(|e| format!("cannot finish installing {name}: {e}"))
    });
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&stage);
    }
    result.map(|()| name)
}

/// Zip member names: prefer UTF-8, fall back to Shift-JIS (old UTAU archives),
/// and reject absolute paths and `..` so nothing lands outside the staging folder.
fn zip_entry_path(raw: &[u8]) -> Option<PathBuf> {
    let name = match std::str::from_utf8(raw) {
        Ok(s) => s.to_string(),
        Err(_) => SHIFT_JIS.decode(raw).0.into_owned(),
    };
    if name.starts_with('/') || name.starts_with('\\') {
        return None;
    }
    let mut out = PathBuf::new();
    for part in name.split(['/', '\\']) {
        let part = part.trim();
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains(':') {
            return None;
        }
        out.push(part);
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

fn has_direct_file(dir: &Path, wanted: &str) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    rd.flatten().any(|e| {
        e.path().is_file() && e.file_name().to_string_lossy().eq_ignore_ascii_case(wanted)
    })
}

fn looks_like_bank_root(dir: &Path) -> bool {
    if engine::is_neural_voice(dir) {
        return true;
    }
    if has_direct_file(dir, "oto.ini") {
        return true;
    }
    // some UTAU banks keep oto.ini below a voice folder; a character file marks
    // the bank folder itself
    (has_direct_file(dir, "character.yaml")
        || has_direct_file(dir, "character.yml")
        || has_direct_file(dir, "character.txt"))
        && crate::sing::find_oto(dir).is_some()
}

/// Find the folder that is the voicebank inside an unpacked archive: the
/// shallowest folder with oto.ini / p.bin / an NNSVS model / a character file.
fn find_bank_root(stage: &Path) -> Option<PathBuf> {
    if looks_like_bank_root(stage) {
        return Some(stage.to_path_buf());
    }
    let mut queue = std::collections::VecDeque::new();
    queue.push_back(stage.to_path_buf());
    while let Some(dir) = queue.pop_front() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .filter(|p| {
                let n = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                !n.starts_with('.') && n != "__MACOSX"
            })
            .collect();
        children.sort();
        for c in &children {
            if looks_like_bank_root(c) {
                return Some(c.clone());
            }
        }
        for c in children {
            queue.push_back(c);
        }
    }
    // a bank with oto.ini somewhere deeper: the whole archive is the bank
    engine::voice_kind(stage).map(|_| stage.to_path_buf())
}

/// Unpack a downloaded voicebank `.zip` into `models/`. The archive may hold
/// the bank in a top folder or directly at its root; temporary files use a
/// hidden staging folder and are removed on failure.
pub fn install_zip(zip_path: &Path, models_dir: &Path) -> Result<String, String> {
    let file = std::fs::File::open(zip_path)
        .map_err(|e| format!("cannot open {}: {e}", zip_path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| format!("{} is not a valid .zip file: {e}", zip_path.display()))?;
    ensure_models(models_dir)?;
    let stage = models_dir.join(format!(".unpacking-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage)
        .map_err(|e| format!("cannot create {}: {e}", stage.display()))?;

    let result = (|| -> Result<String, String> {
        let mut written = 0usize;
        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .map_err(|e| format!("cannot read the archive: {e}"))?;
            let Some(rel) = zip_entry_path(entry.name_raw()) else {
                continue;
            };
            let first = rel
                .components()
                .next()
                .map(|c| c.as_os_str().to_string_lossy().to_string())
                .unwrap_or_default();
            if first == "__MACOSX"
                || rel
                    .components()
                    .any(|c| c.as_os_str().to_string_lossy() == ".DS_Store")
            {
                continue;
            }
            let out = stage.join(&rel);
            if entry.is_dir() {
                std::fs::create_dir_all(&out)
                    .map_err(|e| format!("cannot create {}: {e}", out.display()))?;
                continue;
            }
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
            let mut f = std::fs::File::create(&out)
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            std::io::copy(&mut entry, &mut f)
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            let _ = f.flush();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Some(mode) = entry.unix_mode() {
                    if mode & 0o111 != 0 {
                        let _ = std::fs::set_permissions(
                            &out,
                            std::fs::Permissions::from_mode(mode & 0o777),
                        );
                    }
                }
            }
            written += 1;
        }
        if written == 0 {
            return Err("the archive is empty".into());
        }
        let bank = find_bank_root(&stage)
            .ok_or_else(|| "the archive holds no voicebank (no oto.ini, p.bin or NNSVS model)".to_string())?;
        let fallback = zip_path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| "voicebank".into());
        let name = if bank == stage {
            fallback
        } else {
            bank.file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.to_string())
                .unwrap_or(fallback)
        };
        let name = name.trim().to_string();
        let dst = check_target(&name, models_dir)?;
        std::fs::rename(&bank, &dst)
            .map_err(|e| format!("cannot finish installing {name}: {e}"))?;
        Ok(name)
    })();
    let _ = std::fs::remove_dir_all(&stage);
    result
}

/// Permanently delete an installed voicebank folder from `models/`. Linked
/// folders are never deleted here: only a direct child of `models_dir` is valid.
pub fn delete_installed(models_dir: &Path, name: &str) -> Result<(), String> {
    if !valid_name(name) {
        return Err(format!("invalid voicebank folder name: {name:?}"));
    }
    let target = models_dir.join(name);
    if target.parent() != Some(models_dir) {
        return Err("only voicebanks in models/ can be deleted".into());
    }
    let meta = match std::fs::symlink_metadata(&target) {
        Ok(m) => m,
        Err(_) => return Err(format!("{name} is not installed in models/")),
    };
    if meta.is_dir() {
        std::fs::remove_dir_all(&target)
            .map_err(|e| format!("cannot delete {}: {e}", target.display()))
    } else {
        std::fs::remove_file(&target)
            .map_err(|e| format!("cannot delete {}: {e}", target.display()))
    }
}

// ---------------------------------------------------------------- avatars

/// Loaded view of voicebank icons, keyed by image path. Cleared on rescan.
#[derive(Default)]
pub struct Avatars {
    cache: HashMap<PathBuf, Option<egui::TextureHandle>>,
}

impl Avatars {
    pub fn clear(&mut self) {
        self.cache.clear();
    }

    pub fn get(
        &mut self,
        ctx: &egui::Context,
        path: Option<&Path>,
    ) -> Option<egui::TextureHandle> {
        let path = path?;
        if let Some(hit) = self.cache.get(path) {
            return hit.clone();
        }
        let tex = load_texture(ctx, path);
        self.cache.insert(path.to_path_buf(), tex.clone());
        tex
    }
}

fn load_texture(ctx: &egui::Context, path: &Path) -> Option<egui::TextureHandle> {
    let bytes = std::fs::read(path).ok()?;
    let img = image::load_from_memory(&bytes).ok()?;
    let img = img.thumbnail(256, 256).to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    if size[0] == 0 || size[1] == 0 {
        return None;
    }
    let color = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
    Some(ctx.load_texture(
        format!("voicebank-icon-{}", path.display()),
        color,
        egui::TextureOptions::LINEAR,
    ))
}

fn hash_color(name: &str) -> Color32 {
    let mut h: u32 = 2166136261;
    for b in name.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(16777619);
    }
    let hue = (h % 360) as f32;
    // saturated but readable on both themes
    let (s, v) = (0.42, 0.62);
    let hh = hue / 60.0;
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

/// Draw a square voicebank picture, or a coloured initial when it has none.
pub fn paint_avatar(
    painter: &egui::Painter,
    rect: egui::Rect,
    tex: Option<&egui::TextureHandle>,
    name: &str,
) {
    let radius = (rect.width().min(rect.height()) * 0.14).clamp(3.0, 8.0);
    let bg = if tex.is_some() {
        Color32::from_rgb(52, 54, 66)
    } else {
        hash_color(name)
    };
    painter.rect_filled(rect, radius, bg);
    if let Some(t) = tex {
        let [tw, th] = t.size();
        if tw > 0 && th > 0 {
            let scale = (rect.width() / tw as f32).min(rect.height() / th as f32);
            let size = egui::vec2(tw as f32 * scale, th as f32 * scale);
            let dest = egui::Rect::from_center_size(rect.center(), size);
            painter.image(
                t.id(),
                dest,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
    } else {
        let ch = name
            .chars()
            .find(|c| !c.is_whitespace())
            .unwrap_or('?')
            .to_uppercase()
            .next()
            .unwrap_or('?')
            .to_string();
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            ch,
            FontId::proportional(rect.height() * 0.46),
            Color32::from_rgb(245, 246, 250),
        );
    }
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
        egui::StrokeKind::Inside,
    );
}

// ---------------------------------------------------------------- the manager

#[derive(Default)]
pub struct Out {
    /// voicebanks changed (install, delete, link, unlink, rescan): scan again
    pub changed: bool,
    /// settings.voice_dirs changed: point the engine at the new list and save
    pub settings_changed: bool,
    /// use this bank (folder name) on the selected vocal track
    pub assign: Option<String>,
}

enum JobMsg {
    Done {
        message: String,
        select: Option<String>,
    },
    Failed(String),
}

pub struct Manager {
    pub open: bool,
    search: String,
    selected: Option<String>,
    confirm_delete: Option<String>,
    status: String,
    error: bool,
    busy: Option<String>,
    rx: Option<Receiver<JobMsg>>,
}

impl Default for Manager {
    fn default() -> Self {
        Manager {
            open: false,
            search: String::new(),
            selected: None,
            confirm_delete: None,
            status: String::new(),
            error: false,
            busy: None,
            rx: None,
        }
    }
}

impl Manager {
    /// Open the manager, optionally selecting a voicebank (folder name).
    pub fn open_at(&mut self, selected: Option<String>) {
        self.open = true;
        if selected.is_some() {
            self.selected = selected;
        }
        self.confirm_delete = None;
    }

    pub fn status_text(&self) -> &str {
        &self.status
    }

    fn start_job<F>(&mut self, busy: String, job: F)
    where
        F: FnOnce() -> Result<(String, Option<String>), String> + Send + 'static,
    {
        if let Some(b) = &self.busy {
            self.status = format!("{b} is still running — wait for it to finish");
            self.error = true;
            return;
        }
        let (tx, rx) = channel();
        self.rx = Some(rx);
        self.busy = Some(busy.clone());
        self.status = format!("{busy}…");
        self.error = false;
        std::thread::spawn(move || {
            let msg = match job() {
                Ok((message, select)) => JobMsg::Done { message, select },
                Err(e) => JobMsg::Failed(e),
            };
            let _ = tx.send(msg);
        });
    }

    pub fn start_install_folder(&mut self, models_dir: &Path, src: &Path) {
        let models = models_dir.to_path_buf();
        let src = src.to_path_buf();
        let label = src
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "voicebank".into());
        self.start_job(format!("Installing {label}"), move || {
            let name = install_folder(&src, &models)?;
            Ok((format!("installed {name} into models/"), Some(name)))
        });
    }

    pub fn start_install_zip(&mut self, models_dir: &Path, zip_path: &Path) {
        let models = models_dir.to_path_buf();
        let zip_path = zip_path.to_path_buf();
        let label = zip_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "voicebank.zip".into());
        self.start_job(format!("Installing {label}"), move || {
            let name = install_zip(&zip_path, &models)?;
            Ok((format!("installed {name} from {label}"), Some(name)))
        });
    }

    pub fn start_delete(&mut self, models_dir: &Path, name: &str) {
        let models = models_dir.to_path_buf();
        let owned = name.to_string();
        let label = owned.clone();
        self.start_job(format!("Deleting {label}"), move || {
            delete_installed(&models, &owned)?;
            Ok((format!("deleted {owned} from models/"), None))
        });
    }

    /// Collect the result of the background install/delete job, if any.
    pub fn poll(&mut self, ctx: &egui::Context) -> Out {
        let mut out = Out::default();
        let mut msgs = Vec::new();
        if let Some(rx) = &self.rx {
            // one job sends exactly one message; the sender is dropped right
            // after it, so a Disconnected here can mean that message is ready
            // or that the worker panicked before sending. Check for the
            // message first, and treat Disconnected without a message as failure.
            match rx.try_recv() {
                Ok(m) => msgs.push(m),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    msgs.push(JobMsg::Failed(
                        "the voicebank task stopped unexpectedly".into(),
                    ));
                }
            }
        }
        for m in msgs {
            match m {
                JobMsg::Done { message, select } => {
                    self.status = message;
                    self.busy = None;
                    self.rx = None;
                    self.error = false;
                    self.confirm_delete = None;
                    self.selected = select;
                    out.changed = true;
                }
                JobMsg::Failed(e) => {
                    self.status = e;
                    self.busy = None;
                    self.rx = None;
                    self.error = true;
                }
            }
        }
        if self.rx.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
        out
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        models_dir: &Path,
        infos: &[Info],
        avatars: &mut Avatars,
        voice_dirs: &mut Vec<String>,
        track: Option<&str>,
        current_voice: Option<&str>,
    ) -> Out {
        let mut out = Out::default();
        if !self.open {
            return out;
        }
        // the selected bank may have been deleted or renamed by a rescan
        let selection_ok = self
            .selected
            .as_ref()
            .map(|s| infos.iter().any(|i| &i.name == s))
            .unwrap_or(false);
        if !selection_ok {
            self.selected = infos.first().map(|i| i.name.clone());
            self.confirm_delete = None;
        }

        let mut open = self.open;
        let warn = Color32::from_rgb(240, 180, 90);
        egui::Window::new("Voicebank manager")
            .open(&mut open)
            .default_width(780.0)
            .min_width(560.0)
            .resizable(false)
            .show(ctx, |ui| {
                let busy = self.busy.is_some();
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.search)
                            .hint_text("Search voicebanks")
                            .desired_width(170.0),
                    );
                    if ui
                        .add_enabled(!busy, egui::Button::new("Install folder…"))
                        .on_hover_text("copy a voicebank folder into models/")
                        .clicked()
                    {
                        if let Some(dir) = files::pick_dir(
                            "Choose a voicebank folder (oto.ini, p.bin or a packed NNSVS model)",
                        ) {
                            self.start_install_folder(models_dir, &dir);
                        }
                    }
                    if ui
                        .add_enabled(!busy, egui::Button::new("Install .zip…"))
                        .on_hover_text("unpack a downloaded voicebank .zip into models/")
                        .clicked()
                    {
                        if let Some(file) =
                            files::open_file("Choose a voicebank .zip archive", &["zip"])
                        {
                            self.start_install_zip(models_dir, Path::new(&file));
                        }
                    }
                    if ui
                        .add_enabled(!busy, egui::Button::new("Link folder…"))
                        .on_hover_text(
                            "use a folder of voicebanks where it is, without copying",
                        )
                        .clicked()
                    {
                        if let Some(d) = files::pick_dir("Choose a folder of voicebanks") {
                            // a single voicebank picked by mistake: link its parent
                            let add = if engine::voice_kind(&d).is_some() {
                                d.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| d.clone())
                            } else {
                                d.clone()
                            };
                            if add == models_dir {
                                self.status = "models/ is always searched".into();
                                self.error = false;
                            } else if voice_dirs.iter().any(|x| Path::new(x) == add.as_path()) {
                                self.status = format!("{} is already linked", add.display());
                                self.error = false;
                            } else {
                                voice_dirs.push(add.to_string_lossy().to_string());
                                self.status = format!("linked {}", add.display());
                                self.error = false;
                                out.settings_changed = true;
                                out.changed = true;
                            }
                        }
                    }
                    if ui
                        .button("Rescan")
                        .on_hover_text("look for voicebanks again")
                        .clicked()
                    {
                        out.changed = true;
                    }
                });
                ui.add_space(2.0);

                let q = self.search.trim().to_lowercase();
                let visible: Vec<&Info> = infos
                    .iter()
                    .filter(|i| {
                        q.is_empty()
                            || i.display.to_lowercase().contains(&q)
                            || i.name.to_lowercase().contains(&q)
                            || i.author
                                .as_deref()
                                .map(|a| a.to_lowercase().contains(&q))
                                .unwrap_or(false)
                    })
                    .collect();
                // fixed viewport height: the window auto-sizes to its content, so
                // using ui.available_height() here would stretch it to the screen
                let body_h = 380.0;
                ui.columns(2, |cols| {
                    egui::ScrollArea::vertical()
                        .id_salt("vb_list")
                        .auto_shrink([false, false])
                        .max_height(body_h)
                        .show(&mut cols[0], |ui| {
                            if infos.is_empty() {
                                ui.label(RichText::new("No voicebanks yet.").strong());
                                ui.add_space(2.0);
                                ui.label(
                                    RichText::new(
                                        "Install a voicebank folder or .zip, or link a folder that already holds voicebanks. Unit banks need oto.ini and wavs; neural voices need p.bin or a packed NNSVS model.",
                                    )
                                    .weak()
                                    .size(11.0),
                                );
                            } else if visible.is_empty() {
                                ui.label(RichText::new("No voicebank matches this search.").weak());
                            }
                            for inf in &visible {
                                let selected = self.selected.as_deref() == Some(inf.name.as_str());
                                let tex = avatars.get(ctx, inf.icon.as_deref());
                                let resp = bank_row(ui, inf, tex.as_ref(), selected);
                                if resp.clicked() {
                                    self.selected = Some(inf.name.clone());
                                    self.confirm_delete = None;
                                }
                            }
                        });

                    let sel_info = self
                        .selected
                        .as_deref()
                        .and_then(|s| infos.iter().find(|i| i.name == s));
                    egui::ScrollArea::vertical()
                        .id_salt("vb_detail")
                        .auto_shrink([false, false])
                        .max_height(body_h)
                        .show(&mut cols[1], |ui| {
                            let Some(inf) = sel_info else {
                                ui.label(RichText::new("No voicebank selected.").weak());
                                return;
                            };
                            ui.horizontal(|ui| {
                                let tex = avatars.get(ctx, inf.icon.as_deref());
                                let (rect, _) = ui.allocate_exact_size(
                                    egui::vec2(88.0, 88.0),
                                    egui::Sense::hover(),
                                );
                                paint_avatar(ui.painter(), rect, tex.as_ref(), &inf.display);
                                ui.vertical(|ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&inf.display).strong().size(18.0),
                                        )
                                        .wrap(),
                                    );
                                    ui.label(
                                        RichText::new(inf.kind_label).weak().size(11.0),
                                    );
                                    ui.label(
                                        RichText::new(format!("folder: {}", inf.name))
                                            .weak()
                                            .size(10.5),
                                    );
                                    if inf.installed {
                                        ui.label(
                                            RichText::new("installed in models/")
                                                .weak()
                                                .size(10.5),
                                        );
                                    } else {
                                        ui.label(
                                            RichText::new(format!(
                                                "linked from {}",
                                                inf.root.display()
                                            ))
                                            .weak()
                                            .size(10.5),
                                        );
                                    }
                                });
                            });
                            ui.add_space(6.0);
                            egui::Grid::new("vb_meta")
                                .num_columns(2)
                                .spacing([14.0, 5.0])
                                .show(ui, |ui| {
                                    meta_row(ui, "Kind", inf.kind_label);
                                    if inf.kind == VoiceKind::Bank {
                                        meta_row(
                                            ui,
                                            "Aliases",
                                            &format!("{} in oto.ini", inf.aliases),
                                        );
                                    }
                                    if let Some(a) = &inf.author {
                                        meta_row(ui, "Author", a);
                                    }
                                    if let Some(v) = &inf.voice {
                                        meta_row(ui, "Voice", v);
                                    }
                                    if let Some(w) = &inf.web {
                                        meta_row(ui, "Web", w);
                                    }
                                    if let Some(v) = &inf.version {
                                        meta_row(ui, "Version", v);
                                    }
                                    meta_row(ui, "Path", &inf.dir.display().to_string());
                                });
                            if inf.author.is_none()
                                && inf.voice.is_none()
                                && inf.web.is_none()
                                && inf.version.is_none()
                            {
                                ui.add_space(2.0);
                                ui.label(
                                    RichText::new(
                                        "No character.yaml or character.txt metadata in this folder.",
                                    )
                                    .weak()
                                    .size(10.5),
                                );
                            }
                            ui.add_space(8.0);
                            let same = current_voice == Some(inf.name.as_str()) && track.is_some();
                            ui.horizontal_wrapped(|ui| {
                                let use_btn = ui
                                    .add_enabled(
                                        track.is_some() && !same && !busy,
                                        egui::Button::new("Use on selected track"),
                                    )
                                    .on_hover_text(match track {
                                        Some(t) => format!(
                                            "assign {} to track \"{}\"",
                                            inf.display, t
                                        ),
                                        None => "select a vocal track first".to_string(),
                                    });
                                if use_btn.clicked() {
                                    out.assign = Some(inf.name.clone());
                                    self.status = format!(
                                        "{} is now the voice of track \"{}\"",
                                        inf.display,
                                        track.unwrap_or("")
                                    );
                                    self.error = false;
                                }
                                if same {
                                    ui.label(
                                        RichText::new(format!(
                                            "in use on \"{}\"",
                                            track.unwrap_or("")
                                        ))
                                        .weak()
                                        .size(10.5),
                                    );
                                }
                                if ui
                                    .button("Open folder")
                                    .on_hover_text("open this voicebank in the file manager")
                                    .clicked()
                                {
                                    files::open_path(&inf.dir);
                                }
                                if let Some(w) = &inf.web {
                                    if ui.button("Open web page").clicked() {
                                        files::open_url(&web_url(w));
                                    }
                                }
                            });
                            ui.add_space(8.0);
                            if inf.installed {
                                if self.confirm_delete.as_deref() == Some(inf.name.as_str()) {
                                    ui.label(
                                        RichText::new(format!(
                                            "Delete {}? This removes the folder {} and cannot be undone.",
                                            inf.display,
                                            inf.dir.display()
                                        ))
                                        .color(warn)
                                        .size(11.5),
                                    );
                                    ui.horizontal(|ui| {
                                        if ui
                                            .add_enabled(
                                                !busy,
                                                egui::Button::new(
                                                    RichText::new("Delete permanently")
                                                        .color(Color32::from_rgb(240, 130, 120)),
                                                ),
                                            )
                                            .clicked()
                                        {
                                            self.confirm_delete = None;
                                            self.start_delete(models_dir, &inf.name);
                                        }
                                        if ui.button("Cancel").clicked() {
                                            self.confirm_delete = None;
                                        }
                                    });
                                } else if ui
                                    .add_enabled(!busy, egui::Button::new("Delete voicebank…"))
                                    .on_hover_text("remove its folder from models/")
                                    .clicked()
                                {
                                    self.confirm_delete = Some(inf.name.clone());
                                }
                            } else {
                                ui.label(
                                    RichText::new(
                                        "This voicebank is used from a linked folder. Neutron will not delete files outside models/.",
                                    )
                                    .weak()
                                    .size(10.5),
                                );
                            }
                        });
                });

                if !voice_dirs.is_empty() {
                    ui.separator();
                    let mut unlink: Option<usize> = None;
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Linked folders:").weak().size(10.5));
                        for (i, d) in voice_dirs.iter().enumerate() {
                            ui.label(RichText::new(d).size(10.5));
                            if ui
                                .add_enabled(!busy, egui::Button::new("unlink").small())
                                .on_hover_text("stop searching this folder; its files stay where they are")
                                .clicked()
                            {
                                unlink = Some(i);
                            }
                        }
                    });
                    if let Some(i) = unlink {
                        let removed = voice_dirs.remove(i);
                        out.settings_changed = true;
                        out.changed = true;
                        self.selected = None;
                        self.status = format!("unlinked {}", removed);
                        self.error = false;
                    }
                }

                ui.separator();
                ui.horizontal(|ui| {
                    if self.busy.is_some() {
                        ui.spinner();
                    }
                    let installed = infos.iter().filter(|i| i.installed).count();
                    let linked = infos.len() - installed;
                    let text = if let Some(b) = &self.busy {
                        format!("{b}…")
                    } else if self.status.is_empty() {
                        format!("{installed} installed, {linked} linked")
                    } else {
                        self.status.clone()
                    };
                    let color = if self.error {
                        warn
                    } else {
                        ui.visuals().weak_text_color()
                    };
                    ui.label(RichText::new(text).size(11.0).color(color));
                });
            });
        self.open = open;
        out
    }
}

fn meta_row(ui: &mut egui::Ui, key: &str, value: &str) {
    ui.label(RichText::new(key).weak().size(11.0));
    ui.add(egui::Label::new(RichText::new(value).size(12.0)).wrap());
    ui.end_row();
}

fn web_url(s: &str) -> String {
    let t = s.trim();
    if t.starts_with("http://") || t.starts_with("https://") {
        t.to_string()
    } else {
        format!("https://{t}")
    }
}

fn row_caption(inf: &Info) -> String {
    let base = if inf.kind == VoiceKind::Bank {
        format!("unit bank · {} aliases", inf.aliases)
    } else {
        inf.kind_label.to_string()
    };
    if inf.installed {
        base
    } else {
        format!("{base} · linked")
    }
}

fn bank_row(
    ui: &mut egui::Ui,
    inf: &Info,
    tex: Option<&egui::TextureHandle>,
    selected: bool,
) -> egui::Response {
    let width = ui.available_width().max(120.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, 54.0), egui::Sense::click());
    // darken the accent selection fill so white text keeps its contrast
    let sel_bg = ui.visuals().selection.bg_fill.gamma_multiply(0.42);
    let bg = if selected {
        sel_bg
    } else if resp.hovered() {
        ui.visuals().widgets.hovered.weak_bg_fill
    } else {
        ui.visuals().faint_bg_color
    };
    ui.painter().rect_filled(rect.shrink(1.0), 5.0, bg);
    let avatar = egui::Rect::from_min_size(
        egui::pos2(rect.left() + 7.0, rect.center().y - 20.0),
        egui::vec2(40.0, 40.0),
    );
    paint_avatar(ui.painter(), avatar, tex, &inf.display);
    let tx = avatar.right() + 9.0;
    let clip = egui::Rect::from_min_max(
        egui::pos2(tx, rect.top() + 4.0),
        egui::pos2(rect.right() - 7.0, rect.bottom() - 4.0),
    );
    let (text_color, weak) = if selected {
        (
            Color32::from_rgb(244, 247, 240),
            Color32::from_rgb(206, 217, 198),
        )
    } else {
        (ui.visuals().text_color(), ui.visuals().weak_text_color())
    };
    let name = ui
        .painter()
        .layout_no_wrap(inf.display.clone(), FontId::proportional(13.0), text_color);
    let cap = ui
        .painter()
        .layout_no_wrap(row_caption(inf), FontId::proportional(10.0), weak);
    let name_h = name.size().y;
    let total = name_h + cap.size().y + 1.0;
    let top = rect.center().y - total * 0.5;
    let mut p = ui.painter().clone();
    p.set_clip_rect(clip.intersect(ui.clip_rect()));
    p.galley(egui::pos2(tx, top), name, text_color);
    p.galley(egui::pos2(tx, top + name_h + 1.0), cap, weak);
    resp.on_hover_text(format!("{}\n{}", inf.display, inf.dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "neutron-voicebank-test-{}-{}",
            std::process::id(),
            name
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_bank(dir: &Path, yaml: bool) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("oto.ini"), "a.wav=- あ,0,0,-100,0,0\na.wav=a か,0,0,-100,0,0\n")
            .unwrap();
        std::fs::write(dir.join("a.wav"), b"RIFF").unwrap();
        if yaml {
            std::fs::write(
                dir.join("character.yaml"),
                "name: DefokoVCV\nauthor: Ameya\nvoice: Utane Uta\nweb: https://example.com/defoko\nversion: 1.2\nimage: icon.png\n",
            )
            .unwrap();
            std::fs::write(dir.join("icon.png"), b"not-a-real-png").unwrap();
        }
    }

    #[test]
    fn yaml_and_txt_metadata_are_read() {
        let m = parse_yaml_meta("name: Defoko\nversion: 2\nauthor: 'Someone'\n").unwrap();
        assert_eq!(m.name.as_deref(), Some("Defoko"));
        assert_eq!(m.version.as_deref(), Some("2"));
        assert_eq!(m.author.as_deref(), Some("Someone"));
        let m = parse_txt_meta("; comment\nname=Utane Uta\nimage=uta.bmp\nweb=\n");
        assert_eq!(m.name.as_deref(), Some("Utane Uta"));
        assert_eq!(m.image.as_deref(), Some("uta.bmp"));
        assert!(m.web.is_none());
        // Shift-JIS bytes decode
        let bytes = [b'n', b'a', b'm', b'e', b'=', 0x82, 0xA0];
        assert_eq!(decode_text(&bytes), "name=あ");
    }

    #[test]
    fn scan_lists_banks_openutau_style_and_matches_engine_order() {
        let root = temp_dir("scan");
        let models = root.join("models");
        let extra = root.join("extra");
        make_bank(&models.join("A_Bank"), true);
        make_bank(&models.join("B_Txt"), false);
        std::fs::write(models.join("B_Txt/character.txt"), "name=TxtSinger\nauthor=Me\n").unwrap();
        make_bank(&models.join(".hidden"), true);
        std::fs::create_dir_all(&models.join("Z_Neuro")).unwrap();
        std::fs::write(models.join("Z_Neuro/p.bin"), b"x").unwrap();
        std::fs::create_dir_all(models.join("NotABank")).unwrap();
        make_bank(&extra.join("Linked_Bank"), false);

        let infos = scan(&models, &[extra.clone()]);
        let names: Vec<&str> = infos.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, vec!["Z_Neuro", "A_Bank", "B_Txt", "Linked_Bank"]);
        let a = &infos[1];
        assert_eq!(a.display, "DefokoVCV");
        assert_eq!(a.author.as_deref(), Some("Ameya"));
        assert_eq!(a.voice.as_deref(), Some("Utane Uta"));
        assert_eq!(a.version.as_deref(), Some("1.2"));
        assert_eq!(a.aliases, 2);
        assert!(a.installed);
        assert!(a.icon.is_some());
        assert_eq!(a.kind_label, "UTAU / OpenUtau unit bank");
        let b = &infos[2];
        assert_eq!(b.display, "TxtSinger");
        assert!(b.icon.is_none());
        let n = &infos[0];
        assert_eq!(n.kind, VoiceKind::Neural);
        assert_eq!(n.kind_label, "NEUTRINO voice library");
        assert!(!infos[3].installed);
        assert_eq!(infos[3].root, extra);

        // the app and the engine must see the same voices in the same order
        let mut eng = engine::Engine::new(root.clone());
        eng.set_locations(None, &[extra.to_string_lossy().to_string()]);
        let from_engine = eng.singers();
        let from_scan: Vec<(String, VoiceKind)> = infos
            .iter()
            .map(|i| (i.name.clone(), i.kind))
            .collect();
        assert_eq!(from_engine, from_scan);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn folder_install_and_delete_are_safe() {
        let root = temp_dir("folder");
        let models = root.join("models");
        let src = root.join("src/MyBank");
        make_bank(&src, true);
        let name = install_folder(&src, &models).unwrap();
        assert_eq!(name, "MyBank");
        assert!(models.join("MyBank/oto.ini").is_file());
        assert!(models.join("MyBank/character.yaml").is_file());
        // no staging leftovers
        assert!(std::fs::read_dir(&models)
            .unwrap()
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().starts_with('.')));
        // installing twice is refused
        let err = install_folder(&src, &models).unwrap_err();
        assert!(err.contains("already installed"), "{err}");
        // not a voicebank
        let bad = root.join("src/Bad");
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(bad.join("readme.txt"), "hi").unwrap();
        assert!(install_folder(&bad, &models).is_err());

        delete_installed(&models, "MyBank").unwrap();
        assert!(!models.join("MyBank").exists());
        assert!(delete_installed(&models, "MyBank").is_err());
        assert!(delete_installed(&models, "../models").is_err());
        assert!(delete_installed(&models, "a/b").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn folder_install_refuses_containers_and_models_ancestors() {
        let root = temp_dir("container");
        let models = root.join("models");
        make_bank(&models.join("Existing"), true);

        // models/ itself and any ancestor of models/ must be refused: copying
        // them would put the staging folder inside the copy source
        let err = install_folder(&models, &models).unwrap_err();
        assert!(err.contains("models/"), "{err}");
        let err = install_folder(&root, &models).unwrap_err();
        assert!(err.contains("models/"), "{err}");

        // a folder holding several banks is a container
        let container = root.join("container");
        make_bank(&container.join("BankA"), true);
        make_bank(&container.join("BankB"), false);
        let err = install_folder(&container, &models).unwrap_err();
        assert!(err.contains("holds 2 voicebanks"), "{err}");

        // nothing was copied and no staging folder was left behind
        let names: Vec<String> = std::fs::read_dir(&models)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["Existing"]);

        // one bank inside a wrapper folder is still accepted as one bank
        let wrapper = root.join("Wrapper");
        make_bank(&wrapper.join("InnerBank"), true);
        assert_eq!(install_folder(&wrapper, &models).unwrap(), "Wrapper");
        assert!(crate::sing::find_oto(&models.join("Wrapper")).is_some());
        let infos = scan(&models, &[]);
        let w = infos.iter().find(|i| i.name == "Wrapper").unwrap();
        assert_eq!(w.display, "DefokoVCV", "metadata from the inner folder is read");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn zip_paths_are_decoded_and_sanitized() {
        assert_eq!(
            zip_entry_path(b"Bank/oto.ini"),
            Some(PathBuf::from("Bank/oto.ini"))
        );
        assert_eq!(zip_entry_path(b"../evil.txt"), None);
        assert_eq!(zip_entry_path(b"/etc/passwd"), None);
        assert_eq!(zip_entry_path(b"C:/evil"), None);
        assert_eq!(zip_entry_path(b"a/../../b"), None);
        // Shift-JIS raw filename
        let raw = [0x82, 0xA0, b'.', b'w', b'a', b'v'];
        assert_eq!(zip_entry_path(&raw), Some(PathBuf::from("あ.wav")));
    }

    #[test]
    fn manager_install_and_delete_jobs_report_back() {
        use std::time::{Duration, Instant};
        let root = temp_dir("jobs");
        let models = root.join("models");
        let src = root.join("src/JobBank");
        make_bank(&src, true);
        let ctx = egui::Context::default();
        let wait = |m: &mut Manager| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                let out = m.poll(&ctx);
                if out.changed {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        };
        let mut m = Manager::default();
        m.start_install_folder(&models, &src);
        assert!(wait(&mut m), "install job did not finish");
        assert!(models.join("JobBank/oto.ini").is_file());
        assert_eq!(m.selected.as_deref(), Some("JobBank"));
        assert!(!m.error);
        m.start_delete(&models, "JobBank");
        assert!(wait(&mut m), "delete job did not finish");
        assert!(!models.join("JobBank").exists());
        assert!(m.selected.is_none());
        assert!(m.status.contains("deleted"), "{}", m.status);
        // a failed job reports the error and stays selectable
        m.start_install_folder(&models, &root.join("src/Missing"));
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && m.busy.is_some() {
            let _ = m.poll(&ctx);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(m.busy.is_none());
        assert!(m.error);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn zip_install_unpacks_nested_or_root_banks() {
        let root = temp_dir("zip");
        let models = root.join("models");
        let zip_path = root.join("DefokoVCV.zip");
        {
            let f = std::fs::File::create(&zip_path).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            z.start_file("DefokoVCV/character.yaml", opts).unwrap();
            z.write_all(b"name: DefokoVCV\nauthor: Ameya\n").unwrap();
            z.start_file("DefokoVCV/oto.ini", opts).unwrap();
            z.write_all("a.wav=- あ,0,0,-100,0,0\n".as_bytes()).unwrap();
            z.start_file("DefokoVCV/a.wav", opts).unwrap();
            z.write_all(b"RIFF").unwrap();
            z.start_file("__MACOSX/DefokoVCV/._oto.ini", opts).unwrap();
            z.write_all(b"junk").unwrap();
            z.finish().unwrap();
        }
        let name = install_zip(&zip_path, &models).unwrap();
        assert_eq!(name, "DefokoVCV");
        assert!(models.join("DefokoVCV/oto.ini").is_file());
        assert!(models.join("DefokoVCV/a.wav").is_file());
        assert!(!models.join("DefokoVCV/._oto.ini").exists());
        assert!(models.join("DefokoVCV/character.yaml").is_file());
        assert!(std::fs::read_dir(&models)
            .unwrap()
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().starts_with('.')));

        // a zip whose files sit at the archive root takes the archive name
        let solo = root.join("SoloBank.zip");
        {
            let f = std::fs::File::create(&solo).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("oto.ini", opts).unwrap();
            z.write_all("a.wav=a,0,0,-100,0,0\n".as_bytes()).unwrap();
            z.start_file("a.wav", opts).unwrap();
            z.write_all(b"RIFF").unwrap();
            z.finish().unwrap();
        }
        assert_eq!(install_zip(&solo, &models).unwrap(), "SoloBank");
        assert!(models.join("SoloBank/oto.ini").is_file());

        // an archive with no voicebank fails and leaves nothing behind
        let empty = root.join("Empty.zip");
        {
            let f = std::fs::File::create(&empty).unwrap();
            let mut z = zip::ZipWriter::new(f);
            z.start_file("readme.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(b"hello").unwrap();
            z.finish().unwrap();
        }
        assert!(install_zip(&empty, &models).is_err());
        assert!(std::fs::read_dir(&models)
            .unwrap()
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().starts_with('.')));
        let _ = std::fs::remove_dir_all(&root);
    }
}
