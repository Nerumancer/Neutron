//! File dialogs and desktop helpers that work on Linux, Windows and macOS.
//!
//! Linux uses zenity (Zenity is the one dialog tool every GTK desktop has),
//! Windows uses PowerShell's Windows Forms dialogs, macOS uses AppleScript.
//! Nothing here fails hard: a missing dialog tool just returns None, the same
//! as a closed dialog.

use std::path::{Path, PathBuf};

/// Ask for one existing file. Returns the chosen path.
pub fn open_file(title: &str, exts: &[&str]) -> Option<String> {
    platform::open_file(title, exts)
}

/// Ask where to save a file. The extension is added when the user leaves it off.
pub fn save_file(title: &str, default: &str, kind: &str, ext: &str) -> Option<String> {
    let mut p = platform::save_file(title, default, kind, ext)?;
    if Path::new(&p).extension().is_none() {
        p.push('.');
        p.push_str(ext);
    }
    Some(p)
}

/// Ask for one existing folder.
pub fn pick_dir(title: &str) -> Option<PathBuf> {
    platform::pick_dir(title)
}

/// Ask for one or more existing files.
pub fn pick_files(title: &str, exts: &[&str]) -> Option<Vec<PathBuf>> {
    platform::pick_files(title, exts)
}

/// Open a file or folder in the desktop's default app.
pub fn open_path(p: &Path) {
    platform::open_path(p);
}

/// Open a folder in the desktop's file manager. The folder is made first when
/// it is missing, so the button works on a fresh install (models/, work/ and
/// output/ only appear when something is saved there).
pub fn open_folder(p: &Path) {
    let _ = prepare_folder(p);
    platform::open_path(p);
}

/// Create the folder when it does not exist yet. Fails when the path is a file.
fn prepare_folder(p: &Path) -> std::io::Result<()> {
    if p.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(p)
}

/// Open a web link in the default browser.
pub fn open_url(url: &str) {
    platform::open_url(url);
}

/// Copy a folder and everything in it. Fails when the target already exists.
pub fn copy_dir(src: &Path, dst: &Path) -> Result<(), String> {
    if dst.exists() {
        return Err(format!("{} already exists", dst.display()));
    }
    std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    let rd = std::fs::read_dir(src).map_err(|e| e.to_string())?;
    for e in rd.flatten() {
        let p = e.path();
        let to = dst.join(e.file_name());
        if p.is_dir() {
            copy_dir(&p, &to)?;
        } else {
            std::fs::copy(&p, &to).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use super::*;
    use std::process::{Command, Stdio};

    fn has(prog: &str) -> bool {
        Command::new(prog)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    fn run(mut cmd: Command) -> Option<String> {
        let out = cmd.stdin(Stdio::null()).output().ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!s.is_empty()).then_some(s)
    }

    pub fn open_file(title: &str, exts: &[&str]) -> Option<String> {
        if !has("zenity") {
            return None;
        }
        let mut cmd = Command::new("zenity");
        cmd.args(["--file-selection", &format!("--title={title}")]);
        for e in exts {
            cmd.arg(format!("--file-filter={} | *.{e}", e.to_uppercase()));
        }
        cmd.arg("--file-filter=All files | *");
        run(cmd)
    }

    pub fn save_file(title: &str, default: &str, kind: &str, ext: &str) -> Option<String> {
        if !has("zenity") {
            return None;
        }
        let mut cmd = Command::new("zenity");
        cmd.args([
            "--file-selection",
            "--save",
            "--confirm-overwrite",
            &format!("--title={title}"),
            &format!("--filename={default}"),
            &format!("--file-filter={kind} | *.{ext}"),
        ]);
        run(cmd)
    }

    pub fn pick_dir(title: &str) -> Option<PathBuf> {
        if !has("zenity") {
            return None;
        }
        let mut cmd = Command::new("zenity");
        cmd.args(["--file-selection", "--directory", &format!("--title={title}")]);
        run(cmd).map(PathBuf::from)
    }

    pub fn pick_files(title: &str, exts: &[&str]) -> Option<Vec<PathBuf>> {
        if !has("zenity") {
            return None;
        }
        let mut cmd = Command::new("zenity");
        cmd.args([
            "--file-selection",
            "--multiple",
            "--separator",
            "\n",
            &format!("--title={title}"),
        ]);
        if !exts.is_empty() {
            let list: Vec<String> = exts.iter().map(|e| format!("*.{e}")).collect();
            cmd.arg(format!("--file-filter=Files | {}", list.join(" ")));
        }
        cmd.arg("--file-filter=All files | *");
        let out = run(cmd)?;
        let list: Vec<PathBuf> = out
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .map(PathBuf::from)
            .collect();
        (!list.is_empty()).then_some(list)
    }

    pub fn open_path(p: &Path) {
        let _ = Command::new("xdg-open").arg(p).spawn();
    }

    pub fn open_url(url: &str) {
        let _ = Command::new("xdg-open").arg(url).spawn();
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use std::process::{Command, Stdio};

    fn ps(script: &str) -> Option<String> {
        let out = Command::new("powershell")
            .args(["-NoProfile", "-STA", "-Command", script])
            .stdin(Stdio::null())
            .output()
            .ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (out.status.success() && !s.is_empty()).then_some(s)
    }

    /// Single-quoted PowerShell string.
    fn q(s: &str) -> String {
        s.replace('\'', "''")
    }

    fn filter(exts: &[&str]) -> String {
        if exts.is_empty() {
            return "All files|*.*".into();
        }
        let names: Vec<String> = exts.iter().map(|e| e.to_uppercase()).collect();
        let pats: Vec<String> = exts.iter().map(|e| format!("*.{e}")).collect();
        format!("{}|{}|All files|*.*", names.join("/"), pats.join(";"))
    }

    pub fn open_file(title: &str, exts: &[&str]) -> Option<String> {
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.OpenFileDialog; \
             $d.Title = '{}'; $d.Filter = '{}'; \
             if ($d.ShowDialog() -eq 'OK') {{ Write-Output $d.FileName }}",
            q(title),
            q(&filter(exts))
        );
        ps(&script)
    }

    pub fn save_file(title: &str, default: &str, kind: &str, ext: &str) -> Option<String> {
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.SaveFileDialog; \
             $d.Title = '{}'; $d.Filter = '{}|*.{}'; $d.FileName = '{}'; \
             if ($d.ShowDialog() -eq 'OK') {{ Write-Output $d.FileName }}",
            q(title),
            q(kind),
            q(ext),
            q(default)
        );
        ps(&script)
    }

    pub fn pick_dir(title: &str) -> Option<PathBuf> {
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
             $d.Description = '{}'; \
             if ($d.ShowDialog() -eq 'OK') {{ Write-Output $d.SelectedPath }}",
            q(title)
        );
        ps(&script).map(PathBuf::from)
    }

    pub fn pick_files(title: &str, exts: &[&str]) -> Option<Vec<PathBuf>> {
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.OpenFileDialog; \
             $d.Title = '{}'; $d.Filter = '{}'; $d.Multiselect = $true; \
             if ($d.ShowDialog() -eq 'OK') {{ $d.FileNames }}",
            q(title),
            q(&filter(exts))
        );
        let out = ps(&script)?;
        let list: Vec<PathBuf> = out
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .map(PathBuf::from)
            .collect();
        (!list.is_empty()).then_some(list)
    }

    pub fn open_path(p: &Path) {
        let _ = Command::new("explorer").arg(p).spawn();
    }

    pub fn open_url(url: &str) {
        let _ = Command::new("cmd").args(["/C", "start", "", url]).spawn();
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::process::{Command, Stdio};

    fn osa(script: &str) -> Option<String> {
        let out = Command::new("osascript")
            .args(["-e", script])
            .stdin(Stdio::null())
            .output()
            .ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (out.status.success() && !s.is_empty()).then_some(s)
    }

    /// Quoted AppleScript string.
    fn q(s: &str) -> String {
        s.replace('\\', "\\\\").replace('"', "\\\"")
    }

    pub fn open_file(title: &str, _exts: &[&str]) -> Option<String> {
        osa(&format!(
            "POSIX path of (choose file with prompt \"{}\")",
            q(title)
        ))
    }

    pub fn save_file(title: &str, default: &str, _kind: &str, _ext: &str) -> Option<String> {
        let name = Path::new(default)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "untitled".into());
        osa(&format!(
            "POSIX path of (choose file name with prompt \"{}\" default name \"{}\")",
            q(title),
            q(&name)
        ))
    }

    pub fn pick_dir(title: &str) -> Option<PathBuf> {
        osa(&format!(
            "POSIX path of (choose folder with prompt \"{}\")",
            q(title)
        ))
        .map(PathBuf::from)
    }

    pub fn pick_files(title: &str, _exts: &[&str]) -> Option<Vec<PathBuf>> {
        let script = format!(
            "set f to (choose file with prompt \"{}\" with multiple selections allowed)\n\
             set out to \"\"\n\
             repeat with a in f\n\
             set out to out & POSIX path of a & linefeed\n\
             end repeat\n\
             return out",
            q(title)
        );
        let out = osa(&script)?;
        let list: Vec<PathBuf> = out
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .map(PathBuf::from)
            .collect();
        (!list.is_empty()).then_some(list)
    }

    pub fn open_path(p: &Path) {
        let _ = Command::new("open").arg(p).spawn();
    }

    pub fn open_url(url: &str) {
        let _ = Command::new("open").arg(url).spawn();
    }
}

#[cfg(not(any(unix, windows)))]
mod platform {
    use super::*;

    pub fn open_file(_title: &str, _exts: &[&str]) -> Option<String> {
        None
    }
    pub fn save_file(_title: &str, _default: &str, _kind: &str, _ext: &str) -> Option<String> {
        None
    }
    pub fn pick_dir(_title: &str) -> Option<PathBuf> {
        None
    }
    pub fn pick_files(_title: &str, _exts: &[&str]) -> Option<Vec<PathBuf>> {
        None
    }
    pub fn open_path(_p: &Path) {}
    pub fn open_url(_url: &str) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_folder_makes_a_missing_folder() {
        let dir = std::env::temp_dir().join(format!("neutron-files-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let nested = dir.join("models");
        assert!(prepare_folder(&nested).is_ok());
        assert!(nested.is_dir());
        assert!(prepare_folder(&nested).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
