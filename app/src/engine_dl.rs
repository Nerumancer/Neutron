//! Download and set up the NNSVS-based engine from GitHub Releases.
//!
//! The engine lives in its own repository, `Nerumancer/NNSVS-BASED-ENGINE`.
//! Each of its releases carries one archive, `nnsvs-engine.zip`: the engine's
//! Python code, the vendored NNSVS package and the launchers in `bin/`.  The
//! download goes into `engine/nnsvs/` next to the editor; the launcher's own
//! `--setup` step creates the engine's private Python environment.  Voicebanks
//! in `models/` and the settings stay where they are.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;

use eframe::egui;
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// GitHub repository that holds the NNSVS-based engine.
pub const REPO: &str = "Nerumancer/NNSVS-BASED-ENGINE";
/// Page a user can open to download the engine by hand.
pub const RELEASES_PAGE: &str = "https://github.com/Nerumancer/NNSVS-BASED-ENGINE/releases";
/// Asset in an engine release that holds the engine archive.  The engine
/// repo's release workflow uploads exactly this name.
pub const ASSET: &str = "nnsvs-engine.zip";

const USER_AGENT: &str = concat!("Neutron/", env!("CARGO_PKG_VERSION"));

/// Folder the engine is unpacked into, next to the editor's other data.
pub fn install_dir(root: &Path) -> PathBuf {
    root.join("engine").join("nnsvs")
}

/// GitHub API root.  `NEUTRON_ENGINE_API` points it at a mirror (the tests
/// use it for a local server); the default is GitHub's public API.
fn api_base() -> String {
    std::env::var("NEUTRON_ENGINE_API")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://api.github.com".into())
}

/// One engine release, reduced to what the downloader needs.
#[derive(Clone, Debug)]
pub struct Release {
    /// version without the leading "v", for example "0.1.0"
    pub version: String,
    pub asset_url: String,
    pub asset_size: u64,
    /// "sha256:<hex>" published by GitHub for the asset, when present
    pub asset_digest: Option<String>,
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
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

fn describe_http_error(e: &ureq::Error) -> String {
    match e {
        ureq::Error::Status(404, _) => "no engine release has been published yet".into(),
        ureq::Error::Status(403, _) | ureq::Error::Status(429, _) => {
            "GitHub's request limit is reached, try again later".into()
        }
        ureq::Error::Status(code, _) => format!("GitHub answered with error {code}"),
        ureq::Error::Transport(t) => format!("cannot reach GitHub: {t}"),
    }
}

/// Ask GitHub for the latest engine release.
fn check() -> Result<Release, String> {
    let url = format!("{}/repos/{REPO}/releases/latest", api_base());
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
    release_from_json(&body)
}

/// Read the answer of GitHub's "latest release" call.
fn release_from_json(body: &str) -> Result<Release, String> {
    let api: ApiRelease = serde_json::from_str(body)
        .map_err(|e| format!("GitHub's answer was not a release: {e}"))?;
    let version = api
        .tag_name
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_string();
    if version.is_empty() {
        return Err("the latest engine release has no version tag".into());
    }
    let asset = api.assets.iter().find(|a| a.name == ASSET).ok_or_else(|| {
        format!("engine release {version} has no {ASSET} attached")
    })?;
    let _ = &api.html_url;
    Ok(Release {
        version,
        asset_url: asset.browser_download_url.clone(),
        asset_size: asset.size,
        asset_digest: asset.digest.clone(),
    })
}

/// Fetch the engine archive into `staged`.  `progress` gets (bytes so far,
/// total bytes; 0 when unknown).  The download is checked against the SHA-256
/// digest GitHub publishes when the release carries one.
fn download(release: &Release, staged: &Path, progress: &dyn Fn(u64, u64)) -> Result<(), String> {
    let agent = ureq::AgentBuilder::new()
        .user_agent(USER_AGENT)
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60))
        .build();
    let answer = agent
        .get(&release.asset_url)
        .call()
        .map_err(|e| describe_http_error(&e))?;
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
    if let Err(e) = result {
        let _ = std::fs::remove_file(staged);
        return Err(e);
    }
    if total > 0 && done != total {
        let _ = std::fs::remove_file(staged);
        return Err(format!(
            "the engine download is incomplete ({done} of {total} bytes); try again"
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
            return Err("the downloaded engine does not match GitHub's checksum; try again".into());
        }
    }
    progress(done, total);
    Ok(())
}

/// True for a launcher in `bin/` that must stay executable on Unix.
#[cfg(unix)]
fn is_launcher(out: &Path) -> bool {
    let parent = out
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str());
    let name = out.file_name().and_then(|n| n.to_str()).unwrap_or("");
    parent == Some("bin")
        && matches!(
            name,
            "neutrino" | "musicXMLtoLabel" | "setup.sh" | "_env.sh"
        )
}

/// Unpack the engine archive into `target`.  A `venv/` and `tools/` from an
/// earlier install are kept: they hold the Python environment, which only
/// needs to be rebuilt when the engine's setup files change.
fn unpack(zip_path: &Path, target: &Path) -> Result<(), String> {
    std::fs::create_dir_all(target)
        .map_err(|e| format!("cannot create {}: {e}", target.display()))?;
    for entry in std::fs::read_dir(target)
        .map_err(|e| format!("cannot read {}: {e}", target.display()))?
        .flatten()
    {
        let name = entry.file_name();
        if name == "venv" || name == "tools" {
            continue;
        }
        let p = entry.path();
        if p.is_dir() {
            std::fs::remove_dir_all(&p)
                .map_err(|e| format!("cannot replace {}: {e}", p.display()))?;
        } else {
            std::fs::remove_file(&p).map_err(|e| format!("cannot replace {}: {e}", p.display()))?;
        }
    }

    let file = std::fs::File::open(zip_path)
        .map_err(|e| format!("cannot open {}: {e}", zip_path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| format!("the engine archive is not a valid zip file: {e}"))?;
    let mut files = 0usize;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("cannot read the engine archive: {e}"))?;
        let Some(rel) = entry.enclosed_name() else {
            continue;
        };
        let first = rel
            .components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .unwrap_or_default();
        if first == "venv" || first == "tools" {
            continue;
        }
        let out = target.join(&rel);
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
        #[cfg(unix)]
        if is_launcher(&out) {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o755));
        }
        files += 1;
    }
    if files == 0 {
        return Err("the engine archive is empty".into());
    }
    if launcher_in(&target.join("bin")).is_none() {
        return Err("the engine archive has no bin/neutrino launcher".into());
    }
    Ok(())
}

/// The engine launcher in `bin/`: `neutrino` on Unix, `neutrino.cmd` (or
/// `neutrino.exe`) on Windows.
fn launcher_in(bin: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    let names: &[&str] = &["neutrino.cmd", "neutrino.exe", "neutrino"];
    #[cfg(not(windows))]
    let names: &[&str] = &["neutrino"];
    names.iter().map(|n| bin.join(n)).find(|p| p.is_file())
}

/// Command that runs the engine launcher with `--setup`.
fn setup_command(launcher: &Path) -> Command {
    #[cfg(windows)]
    {
        let batch = launcher
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
            .unwrap_or(false);
        if batch {
            let mut c = Command::new("cmd");
            c.arg("/C").arg(launcher).arg("--setup");
            return c;
        }
    }
    let mut c = Command::new(launcher);
    c.arg("--setup");
    c
}

enum Msg {
    Release(Release),
    Progress(u64, u64),
    Unpacking,
    SettingUp,
    SetupLine(String),
    Done(Result<(String, PathBuf), String>),
}

/// Forward the lines of a child pipe to the UI, and keep the last few for
/// the error message when setup fails.
fn pump_lines<R: Read + Send + 'static>(
    pipe: R,
    tx: Sender<Msg>,
    ctx: egui::Context,
) -> std::thread::JoinHandle<Vec<String>> {
    std::thread::spawn(move || {
        use std::io::BufRead;
        let reader = std::io::BufReader::new(pipe);
        let mut tail: Vec<String> = Vec::new();
        for line in reader.lines().map_while(Result::ok) {
            let line = line.trim().to_string();
            if line.is_empty() {
                continue;
            }
            let _ = tx.send(Msg::SetupLine(line.clone()));
            ctx.request_repaint();
            tail.push(line);
            if tail.len() > 6 {
                tail.remove(0);
            }
        }
        tail
    })
}

/// Run `<engine>/bin/neutrino --setup`: create the Python environment and
/// install the engine packages.  Progress lines go to the UI as they arrive.
fn run_setup(
    launcher: &Path,
    root: &Path,
    tx: &Sender<Msg>,
    ctx: &egui::Context,
) -> Result<(), String> {
    let mut cmd = setup_command(launcher);
    cmd.current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", launcher.display()))?;
    let h_out = child
        .stdout
        .take()
        .map(|p| pump_lines(p, tx.clone(), ctx.clone()));
    let h_err = child
        .stderr
        .take()
        .map(|p| pump_lines(p, tx.clone(), ctx.clone()));
    let status = child
        .wait()
        .map_err(|e| format!("engine setup did not finish: {e}"))?;
    let mut tail = Vec::new();
    if let Some(h) = h_err {
        if let Ok(mut t) = h.join() {
            tail.append(&mut t);
        }
    }
    if let Some(h) = h_out {
        if let Ok(mut t) = h.join() {
            tail.append(&mut t);
        }
    }
    if status.success() {
        Ok(())
    } else {
        let detail = tail.join("\n");
        Err(if detail.is_empty() {
            format!("engine setup failed ({status})")
        } else {
            format!("engine setup failed ({status}):\n{detail}")
        })
    }
}

/// The whole install in a worker thread: ask GitHub, download, unpack, set up.
fn install(root: PathBuf, tx: Sender<Msg>, ctx: egui::Context) {
    let release = match check() {
        Ok(r) => r,
        Err(e) => {
            let _ = tx.send(Msg::Done(Err(e)));
            ctx.request_repaint();
            return;
        }
    };
    let version = release.version.clone();
    let _ = tx.send(Msg::Release(release.clone()));
    ctx.request_repaint();

    let target = install_dir(&root);
    let staged = root.join("engine").join("nnsvs-engine.zip.part");
    if let Err(e) = std::fs::create_dir_all(root.join("engine")) {
        let _ = tx.send(Msg::Done(Err(format!(
            "cannot create {}: {e}",
            root.join("engine").display()
        ))));
        ctx.request_repaint();
        return;
    }

    let ptx = tx.clone();
    let pctx = ctx.clone();
    let result = download(&release, &staged, &move |done, total| {
        let _ = ptx.send(Msg::Progress(done, total));
        pctx.request_repaint();
    })
    .and_then(|_| {
        let _ = tx.send(Msg::Unpacking);
        ctx.request_repaint();
        unpack(&staged, &target)
    })
    .and_then(|_| {
        let launcher = launcher_in(&target.join("bin"))
            .ok_or_else(|| "the engine archive has no bin/neutrino launcher".to_string())?;
        let _ = tx.send(Msg::SettingUp);
        ctx.request_repaint();
        run_setup(&launcher, &target, &tx, &ctx)
    });
    let _ = std::fs::remove_file(&staged);

    let done = result.map(|_| (version, target.join("bin")));
    let _ = tx.send(Msg::Done(done));
    ctx.request_repaint();
}

/// What the Settings window shows.
#[derive(Clone, Debug)]
pub enum State {
    Idle,
    Checking,
    Downloading {
        version: String,
        done: u64,
        total: u64,
    },
    Unpacking {
        version: String,
    },
    SettingUp {
        version: String,
        line: String,
    },
    Ready {
        version: String,
        bin_dir: PathBuf,
    },
    Failed(String),
}

/// Background engine download, unpack and setup.  Poll it once per frame.
pub struct EngineDownloader {
    pub state: State,
    rx: Option<Receiver<Msg>>,
}

impl Default for EngineDownloader {
    fn default() -> Self {
        EngineDownloader {
            state: State::Idle,
            rx: None,
        }
    }
}

impl EngineDownloader {
    /// True while the release is being fetched, unpacked or set up.
    pub fn is_busy(&self) -> bool {
        matches!(
            self.state,
            State::Checking | State::Downloading { .. } | State::Unpacking { .. } | State::SettingUp { .. }
        )
    }

    /// Download the latest engine release and set it up in the background.
    pub fn start(&mut self, root: PathBuf, ctx: &egui::Context) {
        if self.is_busy() {
            return;
        }
        let (tx, rx) = channel();
        self.rx = Some(rx);
        self.state = State::Checking;
        let ctx = ctx.clone();
        std::thread::spawn(move || install(root, tx, ctx));
    }

    /// Take in whatever the worker thread finished.  Returns the engine's
    /// `bin` folder when an install has just completed, so the caller can
    /// point the Settings at it.
    pub fn poll(&mut self) -> Option<PathBuf> {
        let mut msgs = Vec::new();
        if let Some(rx) = &self.rx {
            while let Ok(m) = rx.try_recv() {
                msgs.push(m);
            }
        }
        let mut finished = None;
        for m in msgs {
            match m {
                Msg::Release(r) => {
                    let total = r.asset_size;
                    self.state = State::Downloading {
                        version: r.version,
                        done: 0,
                        total,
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
                Msg::Unpacking => {
                    if let State::Downloading { version, .. } = &self.state {
                        self.state = State::Unpacking {
                            version: version.clone(),
                        };
                    }
                }
                Msg::SettingUp => {
                    if let State::Unpacking { version } = &self.state {
                        self.state = State::SettingUp {
                            version: version.clone(),
                            line: String::new(),
                        };
                    }
                }
                Msg::SetupLine(line) => {
                    if let State::SettingUp { line: l, .. } = &mut self.state {
                        *l = line;
                    }
                }
                Msg::Done(result) => {
                    self.rx = None;
                    match result {
                        Ok((version, bin)) => {
                            self.state = State::Ready {
                                version,
                                bin_dir: bin.clone(),
                            };
                            finished = Some(bin);
                        }
                        Err(e) => self.state = State::Failed(e),
                    }
                }
            }
        }
        finished
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("neutron-engine-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn release_answer_is_read() {
        let json = r#"{
            "tag_name": "v0.1.0",
            "html_url": "https://github.com/Nerumancer/NNSVS-BASED-ENGINE/releases/tag/v0.1.0",
            "assets": [
                {"name": "notes.txt", "browser_download_url": "https://example.com/n.txt", "size": 10},
                {"name": "nnsvs-engine.zip", "browser_download_url": "https://example.com/e.zip", "size": 2048, "digest": "sha256:abcd"}
            ]
        }"#;
        let r = release_from_json(json).unwrap();
        assert_eq!(r.version, "0.1.0");
        assert_eq!(r.asset_url, "https://example.com/e.zip");
        assert_eq!(r.asset_size, 2048);
        assert_eq!(r.asset_digest.as_deref(), Some("sha256:abcd"));

        // a release without the engine archive is reported, not used
        let err = release_from_json(&json.replace("nnsvs-engine.zip", "other.zip")).unwrap_err();
        assert!(err.contains("nnsvs-engine.zip"), "{err}");
        assert!(release_from_json("not json").is_err());
    }

    /// Build a small archive shaped like the real engine release.
    fn make_engine_zip(path: &Path) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(0o644);
        zip.start_file("requirements.txt", opts).unwrap();
        zip.write_all(b"numpy\n").unwrap();
        zip.start_file("nnsvs_engine/__init__.py", opts).unwrap();
        zip.write_all(b"__version__ = \"0.1.0\"\n").unwrap();
        #[cfg(windows)]
        {
            zip.start_file("bin/neutrino.cmd", opts).unwrap();
            zip.write_all(
                b"@echo off\r\nmkdir \"%~dp0..\\venv\" 2>nul\r\necho ok> \"%~dp0..\\venv\\setup-ran\"\r\necho [engine] setup complete.\r\n",
            )
            .unwrap();
        }
        #[cfg(not(windows))]
        {
            let script = "#!/bin/sh\nif [ \"${1:-}\" = \"--setup\" ]; then\n  mkdir -p \"$(dirname \"$0\")/../venv\"\n  echo ok > \"$(dirname \"$0\")/../venv/setup-ran\"\n  echo '[engine] setup complete.' >&2\n  exit 0\nfi\nexit 1\n";
            zip.start_file("bin/neutrino", opts.unix_permissions(0o755))
                .unwrap();
            zip.write_all(script.as_bytes()).unwrap();
            let mut env: zip::write::SimpleFileOptions = opts;
            env = env.unix_permissions(0o644);
            zip.start_file("engine-version.txt", env).unwrap();
            zip.write_all(b"engine-setup-1\n").unwrap();
        }
        zip.finish().unwrap();
    }

    /// Serve one body on a local port, for the download test.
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
        format!("http://{addr}/nnsvs-engine.zip")
    }

    #[test]
    fn engine_archive_is_downloaded_unpacked_and_set_up() {
        let dir = temp_dir("install");
        let zip_path = dir.join("nnsvs-engine.zip");
        make_engine_zip(&zip_path);
        let bytes = std::fs::read(&zip_path).unwrap();
        let hex: String = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let release = Release {
            version: "0.1.0".into(),
            asset_url: serve_once(Box::leak(bytes.into_boxed_slice())),
            asset_size: std::fs::metadata(&zip_path).unwrap().len(),
            asset_digest: Some(format!("sha256:{hex}")),
        };

        let root = dir.join("root");
        let target = install_dir(&root);
        // an older install keeps its Python environment
        std::fs::create_dir_all(target.join("venv")).unwrap();
        std::fs::write(target.join("venv/keep.txt"), "old env").unwrap();
        std::fs::write(target.join("stale.txt"), "old file").unwrap();

        let staged = dir.join("staged.zip");
        download(&release, &staged, &|_, _| {}).unwrap();
        unpack(&staged, &target).unwrap();
        assert!(target.join("nnsvs_engine/__init__.py").is_file());
        assert!(!target.join("stale.txt").exists(), "old engine files are replaced");
        assert_eq!(
            std::fs::read_to_string(target.join("venv/keep.txt")).unwrap(),
            "old env"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let bin = target.join("bin/neutrino");
            let mode = std::fs::metadata(&bin).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755, "the launcher must be executable");
        }

        // the launcher's --setup step runs and reports its last line
        let launcher = launcher_in(&target.join("bin")).unwrap();
        let (tx, rx) = channel();
        run_setup(&launcher, &target, &tx, &egui::Context::default()).unwrap();
        let lines: Vec<String> = rx
            .try_iter()
            .filter_map(|m| match m {
                Msg::SetupLine(l) => Some(l),
                _ => None,
            })
            .collect();
        assert!(lines.iter().any(|l| l.contains("setup complete")), "{lines:?}");
        assert_eq!(
            std::fs::read_to_string(target.join("venv/setup-ran")).unwrap().trim(),
            "ok"
        );

        // an archive without a launcher is refused
        let empty_zip = dir.join("empty.zip");
        {
            let f = std::fs::File::create(&empty_zip).unwrap();
            let mut z = zip::ZipWriter::new(f);
            z.start_file("readme.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(b"hi").unwrap();
            z.finish().unwrap();
        }
        let err = unpack(&empty_zip, &root.join("other")).unwrap_err();
        assert!(err.contains("launcher"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "needs the network"]
    fn live_engine_release_check() {
        match check() {
            Ok(r) => println!("engine release {}: {}", r.version, r.asset_url),
            Err(e) => assert!(
                e.contains("no engine release"),
                "unexpected error while asking GitHub: {e}"
            ),
        }
    }
}
