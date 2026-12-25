//! GitHub release update checker & self-updater for Tuner (`https://github.com/LeoMarlowe/Tuner`),
//! modeled on Money Desktop & Playd Desktop:
//! - Quietly checks GitHub Releases shortly after launch and every 6 hours.
//! - Parses semantic version tags (`v0.0.2`, `0.0.2`, `tuner-v0.0.2`).
//! - When a newer release includes `tuner.exe` (or `Tuner.exe`), downloads it on click, verifies
//!   SHA-256 when published (`digest` or `.sha256` asset), swaps `tuner.exe` -> `tuner.exe.previous`
//!   with automatic rollback on failure, and launches the new copy cleanly.
//! - If a newer release has no direct `.exe` asset (e.g., zip/installer only), clicking opens the
//!   release page in the default browser.

use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const RELEASES_API: &str = "https://api.github.com/repos/LeoMarlowe/Tuner/releases?per_page=20";
const DOWNLOAD_PREFIX: &str = "https://github.com/LeoMarlowe/Tuner/releases/download/";
pub const RELEASES_PAGE: &str = "https://github.com/LeoMarlowe/Tuner/releases";
const MAX_DOWNLOAD: u64 = 256 * 1024 * 1024;
const REDIRECT_HOSTS: [&str; 4] = [
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "github-releases.githubusercontent.com",
];
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);

/// Current app version (`0.0.1` from `Cargo.toml`, overrideable with `TUNER_PRETEND_VERSION` for testing).
pub fn current_version() -> String {
    std::env::var("TUNER_PRETEND_VERSION")
        .ok()
        .filter(|v| parse_version(v).is_some())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub version: String,
    pub page: String,
    /// Direct `.exe` download URL when published as a standalone executable asset.
    pub url: Option<String>,
    pub size: u64,
    /// Expected lowercase SHA-256 hex digest when provided by GitHub or a `.sha256` asset.
    pub sha256: Option<String>,
    /// Optional companion `tuner_apo.dll` release asset so self-update keeps the APO DLL in lockstep.
    pub apo_url: Option<String>,
    pub apo_size: u64,
    pub apo_sha256: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Phase {
    Idle,
    Checking { quiet: bool },
    UpToDate { at: Instant },
    Available(Offer),
    Downloading { offer: Offer, percent: u8 },
    Ready { offer: Offer, file: PathBuf, apo_file: Option<PathBuf> },
    Restarting,
    Failed { message: String, retry: Option<Offer> },
}

pub struct Updater {
    phase: Arc<Mutex<Phase>>,
    directory: PathBuf,
    repaint: Arc<dyn Fn() + Send + Sync>,
    last_check: Option<Instant>,
    started: Instant,
    quit: Arc<Mutex<bool>>,
}

impl Updater {
    pub fn new(data_directory: &Path, repaint: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            phase: Arc::new(Mutex::new(Phase::Idle)),
            directory: data_directory.join("updates"),
            repaint: Arc::new(repaint),
            last_check: None,
            started: Instant::now(),
            quit: Arc::new(Mutex::new(false)),
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase.lock().map(|p| p.clone()).unwrap_or(Phase::Idle)
    }

    pub fn should_quit(&self) -> bool {
        self.quit.lock().map(|q| *q).unwrap_or(false)
    }

    fn set(phase: &Arc<Mutex<Phase>>, repaint: &Arc<dyn Fn() + Send + Sync>, value: Phase) {
        if let Ok(mut p) = phase.lock() {
            *p = value;
        }
        repaint();
    }

    /// Quietly checks GitHub Releases 4 seconds after launch and every 6 hours thereafter.
    pub fn tick(&mut self) {
        if std::env::var_os("TUNER_FRAME").is_some() {
            return;
        }
        let due = match self.last_check {
            None => self.started.elapsed() > Duration::from_secs(4),
            Some(at) => at.elapsed() > CHECK_EVERY,
        };
        let busy = !matches!(
            self.phase(),
            Phase::Idle | Phase::UpToDate { .. } | Phase::Failed { .. }
        );
        if due && !busy {
            self.check(true);
        }
    }

    pub fn check(&mut self, quiet: bool) {
        self.last_check = Some(Instant::now());
        let (phase, repaint) = (self.phase.clone(), self.repaint.clone());
        Self::set(&phase, &repaint, Phase::Checking { quiet });
        std::thread::spawn(move || {
            let result = newest_offer(&current_version());
            let next = match result {
                Ok(Some(offer)) => Phase::Available(offer),
                Ok(None) => Phase::UpToDate { at: Instant::now() },
                Err(_) if quiet => Phase::Idle,
                Err(message) => Phase::Failed {
                    message,
                    retry: None,
                },
            };
            Self::set(&phase, &repaint, next);
        });
    }

    pub fn download_or_open(&self) {
        let offer = match self.phase() {
            Phase::Available(offer) => offer,
            Phase::Failed {
                retry: Some(offer), ..
            } => offer,
            _ => return,
        };
        if offer.url.is_none() {
            open_url(&offer.page);
            return;
        }
        let (phase, repaint, directory) = (
            self.phase.clone(),
            self.repaint.clone(),
            self.directory.clone(),
        );
        Self::set(
            &phase,
            &repaint,
            Phase::Downloading {
                offer: offer.clone(),
                percent: 0,
            },
        );
        std::thread::spawn(move || {
            let progress = {
                let (phase, repaint, offer) = (phase.clone(), repaint.clone(), offer.clone());
                move |percent: u8| {
                    Self::set(
                        &phase,
                        &repaint,
                        Phase::Downloading {
                            offer: offer.clone(),
                            percent,
                        },
                    )
                }
            };
            let next = match download(&offer, &directory, progress) {
                Ok((file, apo_file)) => Phase::Ready { offer, file, apo_file },
                Err(message) => Phase::Failed {
                    message,
                    retry: Some(offer),
                },
            };
            Self::set(&phase, &repaint, next);
        });
    }

    pub fn restart(&self) {
        let Phase::Ready { offer, file, apo_file } = self.phase() else {
            return;
        };
        let (phase, repaint, quit, directory) = (
            self.phase.clone(),
            self.repaint.clone(),
            self.quit.clone(),
            self.directory.clone(),
        );
        Self::set(&phase, &repaint, Phase::Restarting);
        std::thread::spawn(move || {
            // Stop the old tray daemon first so the newly launched executable spawns its updated tray daemon cleanly.
            crate::tray::notify_tray_quit();
            std::thread::sleep(Duration::from_millis(120));
            match apply(&offer, &file, apo_file.as_deref(), &directory) {
                Ok(()) => {
                    if let Ok(mut q) = quit.lock() {
                        *q = true;
                    }
                    repaint();
                }
                Err(message) => {
                    crate::tray::ensure_tray_daemon_running();
                    Self::set(
                        &phase,
                        &repaint,
                        Phase::Failed {
                            message,
                            retry: Some(offer),
                        },
                    )
                }
            }
        });
    }
}

#[derive(Clone)]
pub struct PendingLaunch {
    marker: PathBuf,
    parent: u32,
}

impl PendingLaunch {
    pub fn take() -> Option<Self> {
        let marker = std::env::var_os("TUNER_UPDATE_READY").map(PathBuf::from);
        let parent = std::env::var("TUNER_UPDATE_AFTER")
            .ok()
            .and_then(|p| p.parse().ok());
        std::env::remove_var("TUNER_UPDATE_READY");
        std::env::remove_var("TUNER_UPDATE_AFTER");
        Some(Self {
            marker: marker?,
            parent: parent?,
        })
    }

    pub fn acknowledge(&self) -> std::io::Result<()> {
        let executable = std::env::current_exe()?;
        std::fs::write(&self.marker, executable.to_string_lossy().as_bytes())
    }

    pub fn complete(&self) -> bool {
        if !wait_for_exit(self.parent, Duration::from_secs(45)) {
            return false;
        }
        if let Ok(executable) = std::env::current_exe() {
            let previous = with_suffix(&executable, ".previous");
            if previous.is_file() {
                let _ = retry(|| std::fs::remove_file(&previous));
            }
        }
        true
    }
}

pub fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let trimmed = text.trim();
    let stripped = trimmed
        .strip_prefix("tuner-v")
        .or_else(|| trimmed.strip_prefix("Tuner-v"))
        .or_else(|| trimmed.strip_prefix('v'))
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let mut parts = stripped.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn format_version(v: (u32, u32, u32)) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
}

fn open_url(url: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(not(windows))]
    let _ = url;
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .redirects(0)
        .user_agent(&format!("Tuner/{} (Windows)", env!("CARGO_PKG_VERSION")))
        .build()
}

fn get(agent: &ureq::Agent, url: &str, accept: &str) -> Result<ureq::Response, String> {
    let mut url = url.to_string();
    for _ in 0..6 {
        let host = host_of(&url).ok_or("Release URL is not valid.")?;
        if host != "api.github.com" && !REDIRECT_HOSTS.contains(&host.as_str()) {
            return Err("Download redirected to an unexpected host.".into());
        }
        let mut req = agent.get(&url).set("Accept", accept);
        if host == "api.github.com" {
            req = req.set("X-GitHub-Api-Version", "2022-11-28");
        }
        let response = match req.call() {
            Ok(resp) => resp,
            Err(ureq::Error::Status(code, resp)) => {
                let body = resp.into_string().unwrap_or_default().to_lowercase();
                return Err(match code {
                    404 => "No releases published yet.".into(),
                    429 => "GitHub rate limit reached.".into(),
                    403 if body.contains("rate limit") => "GitHub rate limit reached.".into(),
                    _ => format!("GitHub returned {code}."),
                });
            }
            Err(_) => return Err("Couldn't reach GitHub.".into()),
        };
        if (300..400).contains(&response.status()) {
            url = response
                .header("Location")
                .ok_or("Incomplete redirect from GitHub.")?
                .to_string();
            continue;
        }
        return Ok(response);
    }
    Err("Too many redirects.".into())
}

fn host_of(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    if host.contains('@') || host.contains(':') {
        return None;
    }
    Some(host.to_ascii_lowercase())
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.chars().all(|c| c.is_ascii_hexdigit())
}

fn newest_offer(current: &str) -> Result<Option<Offer>, String> {
    let floor = parse_version(current).unwrap_or((0, 0, 0));
    let agent = agent();
    let body = get(&agent, RELEASES_API, "application/vnd.github+json")?
        .into_string()
        .map_err(|_| "Unreadable response from GitHub.".to_string())?;
    let releases: serde_json::Value =
        serde_json::from_str(&body).map_err(|_| "Unreadable JSON from GitHub.".to_string())?;
    let mut candidates: Vec<((u32, u32, u32), &serde_json::Value)> = releases
        .as_array()
        .ok_or("Unreadable release list from GitHub.")?
        .iter()
        .filter(|r| {
            !r["draft"].as_bool().unwrap_or(false) && !r["prerelease"].as_bool().unwrap_or(false)
        })
        .filter_map(|r| {
            let tag = r["tag_name"].as_str()?;
            let version = parse_version(tag)?;
            (version > floor).then_some((version, r))
        })
        .collect();
    candidates.sort_by(|a, b| b.0.cmp(&a.0));

    let Some((ver_tuple, release)) = candidates.into_iter().next() else {
        return Ok(None);
    };
    let version = format_version(ver_tuple);
    let page = release["html_url"]
        .as_str()
        .filter(|u| u.starts_with(RELEASES_PAGE))
        .unwrap_or(RELEASES_PAGE)
        .to_string();
    let assets = release["assets"].as_array().cloned().unwrap_or_default();

    // Look for direct `tuner.exe` / `Tuner.exe` asset for 1-click in-app self-update
    let exe_asset = assets.iter().find(|a| {
        a["name"]
            .as_str()
            .map(|n| n.eq_ignore_ascii_case("tuner.exe"))
            .unwrap_or(false)
    });

    if let Some(exe) = exe_asset {
        let url = exe["browser_download_url"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let size = exe["size"].as_u64().unwrap_or(0);
        if url.starts_with(DOWNLOAD_PREFIX) && size > 0 && size <= MAX_DOWNLOAD {
            let mut sha256 = exe["digest"]
                .as_str()
                .and_then(|d| d.strip_prefix("sha256:"))
                .map(|d| d.to_ascii_lowercase())
                .filter(|d| is_sha256(d));

            // Also check optional `.sha256` sidecar file
            let sum_asset = assets.iter().find(|a| {
                a["name"]
                    .as_str()
                    .map(|n| {
                        let lo = n.to_ascii_lowercase();
                        lo.ends_with(".sha256") && lo.contains("tuner")
                    })
                    .unwrap_or(false)
            });
            if let Some(sum) = sum_asset {
                let sum_url = sum["browser_download_url"].as_str().unwrap_or_default();
                if sum_url.starts_with(DOWNLOAD_PREFIX) {
                    if let Ok(resp) = get(&agent, sum_url, "text/plain") {
                        let text = resp.into_string().unwrap_or_default();
                        let published = text
                            .split_whitespace()
                            .next()
                            .unwrap_or_default()
                            .to_ascii_lowercase();
                        if is_sha256(&published) {
                            if let Some(ref gh) = sha256 {
                                if gh != &published {
                                    return Err("Release checksum mismatch.".into());
                                }
                            }
                            sha256 = Some(published);
                        }
                    }
                }
            }

            // Optional companion `tuner_apo.dll` asset so self-update never leaves an older APO DLL next to tuner.exe
            let (apo_url, apo_size, apo_sha256) = assets
                .iter()
                .find(|a| {
                    a["name"]
                        .as_str()
                        .map(|n| n.eq_ignore_ascii_case("tuner_apo.dll"))
                        .unwrap_or(false)
                })
                .and_then(|dll| {
                    let u = dll["browser_download_url"].as_str()?.to_string();
                    let sz = dll["size"].as_u64().unwrap_or(0);
                    if !u.starts_with(DOWNLOAD_PREFIX) || sz == 0 || sz > MAX_DOWNLOAD {
                        return None;
                    }
                    let d = dll["digest"]
                        .as_str()
                        .and_then(|s| s.strip_prefix("sha256:"))
                        .map(|s| s.to_ascii_lowercase())
                        .filter(|s| is_sha256(s));
                    Some((Some(u), sz, d))
                })
                .unwrap_or((None, 0, None));

            return Ok(Some(Offer {
                version,
                page,
                url: Some(url),
                size,
                sha256,
                apo_url,
                apo_size,
                apo_sha256,
            }));
        }
    }

    // Newer release exists on GitHub without a standalone `.exe` — still notify and open page on click!
    Ok(Some(Offer {
        version,
        page,
        url: None,
        size: 0,
        sha256: None,
        apo_url: None,
        apo_size: 0,
        apo_sha256: None,
    }))
}

fn download(offer: &Offer, directory: &Path, progress: impl Fn(u8)) -> Result<(PathBuf, Option<PathBuf>), String> {
    let url = offer
        .url
        .as_deref()
        .ok_or("No direct installer asset on this release.")?;
    std::fs::create_dir_all(directory).map_err(|_| "Couldn't create updates folder.".to_string())?;
    let destination = directory.join(format!("tuner-{}.exe", offer.version));
    let apo_destination = directory.join(format!("tuner_apo-{}.dll", offer.version));

    let download_apo = || -> Result<Option<PathBuf>, String> {
        let Some(ref dll_url) = offer.apo_url else {
            return Ok(None);
        };
        if apo_destination.is_file() {
            if let Some(ref expected) = offer.apo_sha256 {
                if file_sha256(&apo_destination).as_deref() == Some(expected.as_str()) {
                    return Ok(Some(apo_destination.clone()));
                }
            }
        }
        let partial_dll = directory.join(format!("tuner_apo-{}.dll.partial", offer.version));
        let res = (|| {
            let response = get(&agent(), dll_url, "application/octet-stream")?;
            let mut reader = response.into_reader().take(MAX_DOWNLOAD + 1);
            let mut file = std::fs::File::create(&partial_dll)
                .map_err(|_| "Couldn't save engine DLL update.".to_string())?;
            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; 64 * 1024];
            let mut written = 0u64;
            loop {
                let n = reader
                    .read(&mut buf)
                    .map_err(|_| "Engine DLL download interrupted.".to_string())?;
                if n == 0 {
                    break;
                }
                written += n as u64;
                if written > offer.apo_size || written > MAX_DOWNLOAD {
                    return Err("Engine DLL larger than expected.".to_string());
                }
                hasher.update(&buf[..n]);
                file.write_all(&buf[..n])
                    .map_err(|_| "Couldn't write engine DLL update.".to_string())?;
            }
            file.flush().map_err(|_| "Couldn't flush engine DLL update.".to_string())?;
            if written != offer.apo_size {
                return Err("Engine DLL download ended early.".to_string());
            }
            let digest = hex(&hasher.finalize());
            if let Some(ref expected) = offer.apo_sha256 {
                if &digest != expected {
                    return Err("Engine DLL checksum mismatch — discarded.".to_string());
                }
            }
            drop(file);
            std::fs::rename(&partial_dll, &apo_destination)
                .map_err(|_| "Couldn't finalize engine DLL update.".to_string())?;
            Ok(Some(apo_destination.clone()))
        })();
        if res.is_err() {
            let _ = std::fs::remove_file(&partial_dll);
        }
        res
    };

    if destination.is_file() {
        if let Some(ref expected) = offer.sha256 {
            if file_sha256(&destination).as_deref() == Some(expected.as_str()) {
                let apo_file = download_apo()?;
                progress(100);
                return Ok((destination, apo_file));
            }
        }
    }

    if let Ok(entries) = std::fs::read_dir(directory) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if (name.starts_with("tuner-") || name.starts_with("tuner_apo-"))
                && (name.ends_with(".exe") || name.ends_with(".dll") || name.ends_with(".partial"))
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    let partial = directory.join(format!("tuner-{}.exe.partial", offer.version));
    let result = (|| {
        let response = get(&agent(), url, "application/octet-stream")?;
        let mut reader = response.into_reader().take(MAX_DOWNLOAD + 1);
        let mut file =
            std::fs::File::create(&partial).map_err(|_| "Couldn't save the update.".to_string())?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; 256 * 1024];
        let mut written: u64 = 0;
        let mut reported = 0u8;
        loop {
            let read = reader
                .read(&mut buffer)
                .map_err(|_| "Download interrupted.".to_string())?;
            if read == 0 {
                break;
            }
            written += read as u64;
            if written > offer.size || written > MAX_DOWNLOAD {
                return Err("Download larger than expected.".to_string());
            }
            hasher.update(&buffer[..read]);
            file.write_all(&buffer[..read])
                .map_err(|_| "Couldn't write update to disk.".to_string())?;
            let percent = ((written * 100) / offer.size.max(1)).min(95) as u8;
            if percent != reported {
                reported = percent;
                progress(percent);
            }
        }
        file.flush()
            .map_err(|_| "Couldn't flush update file.".to_string())?;
        if written != offer.size {
            return Err("Download ended early.".to_string());
        }
        let digest = hex(&hasher.finalize());
        if let Some(ref expected) = offer.sha256 {
            if &digest != expected {
                return Err("Checksum mismatch — download discarded.".to_string());
            }
        }
        drop(file);
        std::fs::rename(&partial, &destination)
            .map_err(|_| "Couldn't finalize update file.".to_string())?;
        let apo_file = download_apo()?;
        Ok((destination.clone(), apo_file))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    progress(100);
    result
}

fn file_sha256(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Some(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut text = path.as_os_str().to_owned();
    text.push(suffix);
    PathBuf::from(text)
}

fn retry(mut op: impl FnMut() -> std::io::Result<()>) -> std::io::Result<()> {
    let mut last = Ok(());
    for _ in 0..12 {
        last = op();
        if last.is_ok() {
            return last;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    last
}

fn roll_back(target: &Path, previous: &Path) -> std::io::Result<()> {
    if !previous.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "previous exe missing",
        ));
    }
    let failed = with_suffix(target, &format!(".failed-{}", uuid::Uuid::new_v4().simple()));
    if target.is_file() {
        retry(|| std::fs::rename(target, &failed))?;
    }
    if let Err(err) = retry(|| std::fs::rename(previous, target)) {
        if failed.is_file() {
            let _ = retry(|| std::fs::rename(&failed, target));
        }
        return Err(err);
    }
    if failed.is_file() {
        let _ = retry(|| std::fs::remove_file(&failed));
    }
    Ok(())
}

fn rollback_error(target: &Path, previous: &Path, failure: &str) -> String {
    match roll_back(target, previous) {
        Ok(()) => format!("{failure} Restored previous version."),
        Err(e) => format!("{failure} Rollback failed: {e}"),
    }
}

fn apply(offer: &Offer, file: &Path, apo_file: Option<&Path>, directory: &Path) -> Result<(), String> {
    if !cfg!(windows) {
        return Err("Self-update is Windows-only.".into());
    }
    let target =
        std::env::current_exe().map_err(|_| "Couldn't locate current executable.".to_string())?;
    if let Some(ref expected) = offer.sha256 {
        if file_sha256(file).as_deref() != Some(expected.as_str()) {
            return Err("Downloaded file changed on disk.".into());
        }
    }
    let previous = with_suffix(&target, ".previous");
    let incoming = with_suffix(&target, ".update");

    // Stage companion `tuner_apo.dll` next to `tuner.exe` so the bundled engine stays in lockstep
    if let (Some(apo_src), Some(folder)) = (apo_file, target.parent()) {
        if apo_src.is_file() {
            let apo_dst = folder.join("tuner_apo.dll");
            let apo_tmp = folder.join("tuner_apo.dll.update");
            if std::fs::copy(apo_src, &apo_tmp).is_ok() {
                let _ = retry(|| std::fs::rename(&apo_tmp, &apo_dst));
                let _ = std::fs::remove_file(&apo_tmp);
            }
        }
    }

    let _ = std::fs::remove_file(&incoming);
    std::fs::copy(file, &incoming)
        .map_err(|_| "Couldn't stage update next to tuner.exe.".to_string())?;
    if previous.is_file() && retry(|| std::fs::remove_file(&previous)).is_err() {
        let _ = std::fs::remove_file(&incoming);
        return Err("Older backup is still locked. Try again in a moment.".into());
    }
    if retry(|| std::fs::rename(&target, &previous)).is_err() {
        let _ = std::fs::remove_file(&incoming);
        return Err("Couldn't move current executable aside.".into());
    }
    if retry(|| std::fs::rename(&incoming, &target)).is_err() {
        let _ = std::fs::remove_file(&incoming);
        return Err(rollback_error(
            &target,
            &previous,
            "Couldn't move new version into place.",
        ));
    }

    let marker = directory.join(format!("opened-{}", uuid::Uuid::new_v4().simple()));
    let mut cmd = std::process::Command::new(&target);
    cmd.env("TUNER_UPDATE_READY", &marker)
        .env("TUNER_UPDATE_AFTER", std::process::id().to_string())
        .env_remove("TUNER_PRETEND_VERSION")
        .stdin(std::process::Stdio::null());
    if let Some(folder) = target.parent() {
        cmd.current_dir(folder);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => return Err(rollback_error(&target, &previous, "New version didn't start.")),
    };
    let deadline = Instant::now() + Duration::from_secs(45);
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            let _ = std::fs::remove_file(&marker);
            return Err(rollback_error(
                &target,
                &previous,
                "New version exited during startup.",
            ));
        }
        if marker.is_file() {
            let _ = std::fs::remove_file(&marker);
            let _ = std::fs::remove_file(file);
            if let Some(apo_src) = apo_file {
                let _ = std::fs::remove_file(apo_src);
            }
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_file(&marker);
    Err(rollback_error(
        &target,
        &previous,
        "New version didn't respond.",
    ))
}

#[cfg(windows)]
fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        fn WaitForSingleObject(handle: isize, milliseconds: u32) -> u32;
        fn CloseHandle(handle: isize) -> i32;
    }
    const SYNCHRONIZE: u32 = 0x0010_0000;
    unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if handle == 0 {
            return std::io::Error::last_os_error().raw_os_error() == Some(87);
        }
        let exited =
            WaitForSingleObject(handle, timeout.as_millis().min(u32::MAX as u128) as u32) == 0;
        CloseHandle(handle);
        exited
    }
}

#[cfg(not(windows))]
fn wait_for_exit(_pid: u32, _timeout: Duration) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tuner_release_versions_and_hosts() {
        assert_eq!(parse_version("0.0.1"), Some((0, 0, 1)));
        assert_eq!(parse_version("v0.0.2"), Some((0, 0, 2)));
        assert_eq!(parse_version("tuner-v1.2.3"), Some((1, 2, 3)));
        assert!(parse_version("v0.0.2") > parse_version("0.0.1"));
        assert!(parse_version("0.0.1-beta").is_none());
        assert_eq!(
            host_of("https://github.com/LeoMarlowe/Tuner/releases"),
            Some("github.com".into())
        );
        assert_eq!(host_of("http://github.com/LeoMarlowe/Tuner"), None);
    }
}
