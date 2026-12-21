//! In-app updates: ask GitHub Releases for the newest Neutron build, download
//! the one for this system, swap it in for the running program and restart.
//!
//! Only the Neutron program file changes. settings.json, work/, output/,
//! models/, voicebanks and the engine stay where they are.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

use eframe::egui;
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// GitHub repository that holds Neutron's source and its releases.
pub const REPO: &str = "Nerumancer/Neutron";
/// Page a user can open to download a build by hand.
pub const RELEASES_PAGE: &str = "https://github.com/Nerumancer/Neutron/releases";
/// Version of this program, from Cargo.toml.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const USER_AGENT: &str = concat!("Neutron/", env!("CARGO_PKG_VERSION"));

/// One published release, reduced to what the updater needs.
#[derive(Clone, Debug)]
pub struct Release {
    /// version without the leading "v", for example "0.2.0"
    pub version: String,
    /// release notes written on GitHub (plain text, may be empty)
    pub notes: String,
    /// GitHub page of the release, for a manual download
    pub page_url: String,
    /// download address of the build for this system, when the release has one
    pub asset_url: Option<String>,
    pub asset_size: u64,
    /// "sha256:<hex>" published by GitHub for the asset, when present
    pub asset_digest: Option<String>,
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

/// File name a release uses for the build of a given OS and CPU. The release
/// workflow in .github/workflows/release.yml uploads the same names.
pub fn asset_name_for(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("linux", "x86_64") => Some("neutron-linux-x86_64"),
        ("windows", "x86_64") => Some("neutron-windows-x86_64.exe"),
        ("macos", "x86_64") => Some("neutron-macos-x86_64"),
        ("macos", "aarch64") => Some("neutron-macos-aarch64"),
        _ => None,
    }
}

/// File name of this system's build, or None when no build exists for it.
fn asset_name() -> Option<&'static str> {
    asset_name_for(std::env::consts::OS, std::env::consts::ARCH)
}

/// Numeric parts of a version: "v0.2.1" -> [0, 2, 1]. Only the numbers
/// before any suffix count, so "0.2.0-beta" compares as [0, 2, 0].
fn parse_version(s: &str) -> Option<Vec<u64>> {
    let v = s.trim().trim_start_matches(['v', 'V']);
    if v.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for p in v.split('.') {
        let digits: String = p.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            return None;
        }
        parts.push(digits.parse().ok()?);
    }
    Some(parts)
}

/// True when `remote` is a newer version than `local`.
pub fn is_newer(remote: &str, local: &str) -> bool {
    match (parse_version(remote), parse_version(local)) {
        (Some(mut r), Some(mut l)) => {
            let n = r.len().max(l.len());
            r.resize(n, 0);
            l.resize(n, 0);
            r > l
        }
        _ => false,
    }
}

fn describe_http_error(e: &ureq::Error) -> String {
    match e {
        ureq::Error::Status(404, _) => "no release has been published yet".into(),
        ureq::Error::Status(403, _) | ureq::Error::Status(429, _) => {
            "GitHub's request limit is reached, try again later".into()
        }
        ureq::Error::Status(code, _) => format!("GitHub answered with error {code}"),
        ureq::Error::Transport(t) => format!("cannot reach GitHub: {t}"),
    }
}

/// Ask GitHub for the newest release. `Ok(None)` means this version is current.
fn check() -> Result<Option<Release>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let agent = ureq::AgentBuilder::new()
        .user_agent(USER_AGENT)
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(20))
        .build();
    let body = agent
        .get(&url)
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| describe_http_error(&e))?
        .into_string()
        .map_err(|e| format!("cannot read GitHub's answer: {e}"))?;
    release_from_json(&body, VERSION, asset_name())
}

/// Read the answer of GitHub's "latest release" call.
fn release_from_json(
    body: &str,
    local: &str,
    asset: Option<&str>,
) -> Result<Option<Release>, String> {
    let api: ApiRelease =
        serde_json::from_str(body).map_err(|e| format!("GitHub's answer was not a release: {e}"))?;
    let version = api.tag_name.trim().trim_start_matches(['v', 'V']).to_string();
    if version.is_empty() {
        return Err("the latest release has no version tag".into());
    }
    if !is_newer(&version, local) {
        return Ok(None);
    }
    let found = asset.and_then(|want| api.assets.iter().find(|a| a.name == want));
    Ok(Some(Release {
        version,
        notes: api.body.unwrap_or_default(),
        page_url: if api.html_url.trim().is_empty() {
            RELEASES_PAGE.to_string()
        } else {
            api.html_url
        },
        asset_url: found.map(|a| a.browser_download_url.clone()),
        asset_size: found.map(|a| a.size).unwrap_or(0),
        asset_digest: found.and_then(|a| a.digest.clone()),
    }))
}

/// Fetch the release's build into `staged`. `progress` gets (bytes so far,
/// total bytes; 0 when unknown). The download is checked against the SHA-256
/// digest GitHub publishes when the release carries one.
fn download(release: &Release, staged: &Path, progress: &dyn Fn(u64, u64)) -> Result<(), String> {
    let url = release
        .asset_url
        .as_deref()
        .ok_or_else(|| "this release has no build for this system".to_string())?;
    let agent = ureq::AgentBuilder::new()
        .user_agent(USER_AGENT)
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60))
        .build();
    let answer = agent.get(url).call().map_err(|e| describe_http_error(&e))?;
    let total = answer
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(release.asset_size);
    let mut reader = answer.into_reader();
    let mut file = std::fs::File::create(staged)
        .map_err(|e| format!("cannot write {}: {e}", staged.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut done: u64 = 0;
    let mut reported: u64 = 0;
    let result = (|| -> Result<(), String> {
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("download failed: {e}"))?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])
                .map_err(|e| format!("cannot write {}: {e}", staged.display()))?;
            hasher.update(&buf[..n]);
            done += n as u64;
            if done - reported >= 128 * 1024 {
                reported = done;
                progress(done, total);
            }
        }
        file.flush()
            .map_err(|e| format!("cannot write {}: {e}", staged.display()))?;
        Ok(())
    })();
    drop(file);
    // any failure leaves no half-written file next to the program
    if let Err(e) = result {
        let _ = std::fs::remove_file(staged);
        return Err(e);
    }
    if total > 0 && done != total {
        let _ = std::fs::remove_file(staged);
        return Err(format!(
            "the download is incomplete ({done} of {total} bytes); try again"
        ));
    }
    if let Some(want) = release
        .asset_digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
    {
        let got: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if !got.eq_ignore_ascii_case(want) {
            let _ = std::fs::remove_file(staged);
            return Err("the downloaded file does not match GitHub's checksum; try again".into());
        }
    }
    progress(done, total);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(staged, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("cannot make {} runnable: {e}", staged.display()))?;
    }
    Ok(())
}

/// Name of the temporary file the new build is written to, next to the
/// running program: the swap is then one rename on the same disk.
fn staged_name(exe_name: &str) -> String {
    if cfg!(windows) {
        let base = exe_name.strip_suffix(".exe").unwrap_or(exe_name);
        format!("{base}.new.exe")
    } else {
        format!("{exe_name}.new")
    }
}

fn staged_path(exe: &Path) -> PathBuf {
    let name = exe
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "neutron".into());
    let staged = staged_name(&name);
    match exe.parent() {
        Some(dir) => dir.join(staged),
        None => PathBuf::from(staged),
    }
}

/// Where a Windows update parks the old program until the next start.
#[cfg(windows)]
fn old_path(exe: &Path) -> PathBuf {
    let name = exe
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "neutron.exe".into());
    let base = name.strip_suffix(".exe").unwrap_or(&name);
    let old = format!("{base}.old.exe");
    match exe.parent() {
        Some(dir) => dir.join(old),
        None => PathBuf::from(old),
    }
}

#[cfg(unix)]
fn swap(staged: &Path, exe: &Path) -> Result<(), String> {
    // On Unix a running program can be replaced: the old process keeps
    // running from the removed file until it exits.
    std::fs::rename(staged, exe).map_err(|e| format!("cannot replace {}: {e}", exe.display()))
}

#[cfg(windows)]
fn swap(staged: &Path, exe: &Path) -> Result<(), String> {
    // Windows locks a running .exe against overwriting, but it can be renamed.
    // Park the old program as .old.exe; the next start deletes it.
    let old = old_path(exe);
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old).map_err(|e| format!("cannot replace {}: {e}", exe.display()))?;
    if let Err(e) = std::fs::rename(staged, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(format!("cannot replace {}: {e}", exe.display()));
    }
    Ok(())
}

/// Remove the old program file a Windows update left behind.
pub fn cleanup_old() {
    #[cfg(windows)]
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(old_path(&exe));
    }
}

/// True when this copy of Neutron can replace its own program file. An RPM
/// install lives in /usr/bin, which a normal user cannot write to.
pub fn self_update_possible() -> bool {
    match std::env::current_exe() {
        Ok(exe) => exe
            .parent()
            .map(crate::engine::dir_writable)
            .unwrap_or(false),
        Err(_) => false,
    }
}

/// Put the downloaded build in place of this program and start it again.
/// Returns only on failure. On success the new build is starting and the
/// caller must exit.
pub fn install_and_restart(staged: &Path) -> Result<(), String> {
    let exe =
        std::env::current_exe().map_err(|e| format!("cannot find the Neutron program: {e}"))?;
    if !staged.is_file() {
        return Err("the downloaded update is gone; download it again".into());
    }
    swap(staged, &exe).map_err(|e| {
        format!(
            "{e}. Move Neutron to a folder you can write to, or download the release by hand from {RELEASES_PAGE}"
        )
    })?;
    // start the new build with the same arguments
    let mut cmd = std::process::Command::new(&exe);
    cmd.args(std::env::args_os().skip(1));
    cmd.spawn().map_err(|e| {
        format!("the update is installed, but the new version did not start: {e}. Start Neutron by hand.")
    })?;
    Ok(())
}

/// What the Settings window shows.
#[derive(Clone, Debug)]
pub enum State {
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Downloading {
        release: Release,
        done: u64,
        total: u64,
    },
    /// downloaded next to the program, waiting for "Restart and update"
    Ready {
        release: Release,
        staged: PathBuf,
    },
    Failed(String),
}

enum Msg {
    Checked(Result<Option<Release>, String>),
    Progress(u64, u64),
    Downloaded(Result<(), String>),
}

/// Background update check and download. Poll it once per frame.
pub struct Updater {
    pub state: State,
    rx: Option<Receiver<Msg>>,
}

impl Default for Updater {
    fn default() -> Self {
        Updater {
            state: State::Idle,
            rx: None,
        }
    }
}

impl Updater {
    /// True while a check or a download is running.
    pub fn is_busy(&self) -> bool {
        matches!(self.state, State::Checking | State::Downloading { .. })
    }

    /// Label for the top-bar button, or None when there is nothing to show.
    pub fn banner(&self) -> Option<String> {
        match &self.state {
            State::Available(r) => Some(format!("Update available: v{}", r.version)),
            State::Downloading {
                release,
                done,
                total,
            } => Some(if *total > 0 {
                format!(
                    "Updating to v{}… {}%",
                    release.version,
                    (done * 100 / total).min(100)
                )
            } else {
                format!("Updating to v{}…", release.version)
            }),
            State::Ready { release, .. } => Some(format!("Restart to update to v{}", release.version)),
            _ => None,
        }
    }

    /// Ask GitHub for the newest release in the background.
    pub fn check(&mut self, ctx: &egui::Context) {
        if self.is_busy() || matches!(self.state, State::Ready { .. }) {
            return;
        }
        let (tx, rx) = channel();
        self.rx = Some(rx);
        self.state = State::Checking;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = check();
            let _ = tx.send(Msg::Checked(result));
            ctx.request_repaint();
        });
    }

    /// Download the release for this system in the background.
    pub fn download(&mut self, release: Release, ctx: &egui::Context) {
        if self.is_busy() || matches!(self.state, State::Ready { .. }) {
            return;
        }
        let exe = match std::env::current_exe() {
            Ok(e) => e,
            Err(e) => {
                self.state = State::Failed(format!("cannot find the Neutron program: {e}"));
                return;
            }
        };
        let staged = staged_path(&exe);
        let (tx, rx) = channel();
        self.rx = Some(rx);
        let total = release.asset_size;
        self.state = State::Downloading {
            release: release.clone(),
            done: 0,
            total,
        };
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let progress_tx = tx.clone();
            let progress_ctx = ctx.clone();
            let result = download(&release, &staged, &move |done, total| {
                let _ = progress_tx.send(Msg::Progress(done, total));
                progress_ctx.request_repaint();
            });
            let _ = tx.send(Msg::Downloaded(result));
            ctx.request_repaint();
        });
    }

    /// Take in whatever the worker thread finished.
    pub fn poll(&mut self) {
        let mut msgs = Vec::new();
        if let Some(rx) = &self.rx {
            while let Ok(m) = rx.try_recv() {
                msgs.push(m);
            }
        }
        for m in msgs {
            match m {
                Msg::Checked(result) => {
                    self.rx = None;
                    self.state = match result {
                        Ok(Some(r)) => State::Available(r),
                        Ok(None) => State::UpToDate,
                        Err(e) => State::Failed(e),
                    };
                }
                Msg::Progress(done, total) => {
                    if let State::Downloading {
                        done: d, total: t, ..
                    } = &mut self.state
                    {
                        *d = done;
                        if total > 0 {
                            *t = total;
                        }
                    }
                }
                Msg::Downloaded(Ok(())) => {
                    self.rx = None;
                    if let State::Downloading { release, .. } =
                        std::mem::replace(&mut self.state, State::Idle)
                    {
                        self.state = match std::env::current_exe() {
                            Ok(exe) => State::Ready {
                                release,
                                staged: staged_path(&exe),
                            },
                            Err(e) => State::Failed(format!(
                                "the update was downloaded, but the Neutron program cannot be found: {e}"
                            )),
                        };
                    }
                }
                Msg::Downloaded(Err(e)) => {
                    self.rx = None;
                    self.state = State::Failed(e);
                }
            }
        }
    }

    /// Remember a failed install step for the Settings window to show.
    pub fn fail(&mut self, message: String) {
        self.rx = None;
        self.state = State::Failed(message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_versions_are_recognised() {
        assert!(is_newer("v0.2.0", "0.1.0"));
        assert!(is_newer("0.1.1", "0.1.0"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0", "0.9.9"));
        assert!(is_newer("v1.0.1", "1.0"));
        assert!(is_newer("v0.2.301", "0.2.3"));
        assert!(!is_newer("v1.0.0", "1.0"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
        assert!(!is_newer("nightly", "0.1.0"));
    }

    #[test]
    fn each_system_has_its_own_asset() {
        assert_eq!(asset_name_for("linux", "x86_64"), Some("neutron-linux-x86_64"));
        assert_eq!(
            asset_name_for("windows", "x86_64"),
            Some("neutron-windows-x86_64.exe")
        );
        assert_eq!(asset_name_for("macos", "x86_64"), Some("neutron-macos-x86_64"));
        assert_eq!(asset_name_for("macos", "aarch64"), Some("neutron-macos-aarch64"));
        assert_eq!(asset_name_for("linux", "aarch64"), None);
        assert_eq!(asset_name_for("freebsd", "x86_64"), None);
    }

    #[test]
    fn staged_file_sits_next_to_the_program() {
        let p = staged_path(Path::new("/opt/neutron/neutron"));
        #[cfg(not(windows))]
        assert_eq!(p, PathBuf::from("/opt/neutron/neutron.new"));
        #[cfg(windows)]
        assert_eq!(p, PathBuf::from("/opt/neutron/neutron.new.exe"));
    }

    #[test]
    fn release_answer_is_read() {
        let json = r#"{
            "tag_name": "v0.2.0",
            "body": "Faster previews.",
            "html_url": "https://github.com/Nerumancer/Neutron/releases/tag/v0.2.0",
            "assets": [
                {"name": "neutron-windows-x86_64.exe", "browser_download_url": "https://example.com/w.exe", "size": 1200},
                {"name": "neutron-linux-x86_64", "browser_download_url": "https://example.com/l", "size": 1000, "digest": "sha256:abcd"}
            ]
        }"#;
        let r = release_from_json(json, "0.1.0", Some("neutron-linux-x86_64"))
            .unwrap()
            .expect("a newer release");
        assert_eq!(r.version, "0.2.0");
        assert_eq!(r.notes, "Faster previews.");
        assert_eq!(r.page_url, "https://github.com/Nerumancer/Neutron/releases/tag/v0.2.0");
        assert_eq!(r.asset_url.as_deref(), Some("https://example.com/l"));
        assert_eq!(r.asset_size, 1000);
        assert_eq!(r.asset_digest.as_deref(), Some("sha256:abcd"));

        // same version on both sides: nothing to do
        assert!(release_from_json(json, "0.2.0", Some("neutron-linux-x86_64"))
            .unwrap()
            .is_none());
        // a system with no matching build still learns about the release
        let r = release_from_json(json, "0.1.0", None).unwrap().unwrap();
        assert!(r.asset_url.is_none());
        // a broken answer is an error, not a panic
        assert!(release_from_json("not json", "0.1.0", None).is_err());
        // GitHub publishes a digest that is not SHA-256: it is simply not checked
        let other = json.replace("sha256:abcd", "sha512:ffff");
        let r = release_from_json(&other, "0.1.0", Some("neutron-linux-x86_64"))
            .unwrap()
            .unwrap();
        assert_eq!(r.asset_digest.as_deref(), Some("sha512:ffff"));
    }

    /// Serve `body` once on a local port, for the download test.
    fn serve_once(body: &'static [u8]) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(body);
            }
        });
        format!("http://{addr}/neutron")
    }

    #[test]
    fn download_writes_and_checks_the_file() {
        let body: &'static [u8] = b"pretend this is a new neutron binary";
        let hex: String = Sha256::digest(body).iter().map(|b| format!("{b:02x}")).collect();
        let mut rel = Release {
            version: "0.2.0".into(),
            notes: String::new(),
            page_url: String::new(),
            asset_url: Some(serve_once(body)),
            asset_size: body.len() as u64,
            asset_digest: Some(format!("sha256:{hex}")),
        };
        let dir = std::env::temp_dir().join(format!("neutron-update-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let staged = dir.join("neutron.new");

        let last = std::cell::Cell::new(0u64);
        download(&rel, &staged, &|done, total| {
            assert!(done <= total);
            last.set(done);
        })
        .unwrap();
        assert_eq!(last.get(), body.len() as u64);
        assert_eq!(std::fs::read(&staged).unwrap(), body);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&staged).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755);
        }

        // a file that does not match GitHub's checksum is refused and removed
        rel.asset_url = Some(serve_once(b"tampered"));
        rel.asset_size = 8;
        let err = download(&rel, &staged, &|_, _| {}).unwrap_err();
        assert!(err.contains("checksum"), "{err}");
        assert!(!staged.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "needs the network"]
    fn live_github_check() {
        match check() {
            Ok(Some(r)) => println!("newer release available: v{}", r.version),
            Ok(None) => println!("this version is current"),
            Err(e) => assert!(
                e.contains("no release"),
                "unexpected error while asking GitHub: {e}"
            ),
        }
    }
}
