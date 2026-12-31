//! Zed-style background auto-updater for Komma.
//!
//! Architecture:
//! 1. Polls `https://releases.komma.so/latest.json` (overridable via `KOMMA_UPDATE_URL`)
//!    shortly after startup and every 2 hours, plus on-demand via Settings > Updates.
//! 2. Silently downloads the platform-specific artifact (`Komma-Setup-windows-<arch>.exe`
//!    on Windows, `Komma-macos-<arch>.tar.gz` on macOS) into a local staging folder while
//!    streaming SHA-256 verification.
//! 3. Once verified, transitions to `UpdateStatus::ReadyToRestart` so the UI displays a
//!    non-intrusive "Restart to update" pill (never interrupting active recording/AI work).
//! 4. On restart:
//!    - **Windows**: launches the verified Inno Setup installer silently with
//!      `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS /RESTARTAPPLICATIONS`
//!      so it replaces `komma.exe` + `komma-llm.exe` and relaunches Komma automatically.
//!    - **macOS**: extracts the verified `Komma.app`, atomically swaps the running `.app`
//!      bundle (with automatic rollback on failure), and spawns a detached relaunch helper.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_MANIFEST_URL: &str = "https://releases.komma.so/latest.json";

const INITIAL_CHECK_DELAY: Duration = Duration::from_secs(5);
const RECHECK_INTERVAL: Duration = Duration::from_secs(2 * 60 * 60);
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate,
    Downloading {
        version: String,
        downloaded_bytes: u64,
        total_bytes: u64,
    },
    ReadyToRestart {
        version: String,
        notes: String,
        pub_date: String,
        staged_path: PathBuf,
    },
    Installing {
        version: String,
    },
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdaterSnapshot {
    pub current_version: String,
    pub status: UpdateStatus,
    pub last_checked_unix: Option<i64>,
}

impl UpdaterSnapshot {
    pub fn ready_version(&self) -> Option<&str> {
        match &self.status {
            UpdateStatus::ReadyToRestart { version, .. } => Some(version.as_str()),
            _ => None,
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(
            self.status,
            UpdateStatus::Checking
                | UpdateStatus::Downloading { .. }
                | UpdateStatus::Installing { .. }
        )
    }
}

#[derive(Clone, Debug)]
struct PlatformAsset {
    url: String,
    sha256: String,
    size: u64,
}

#[derive(Clone, Debug)]
struct ReleaseManifest {
    version: String,
    pub_date: String,
    notes: String,
    platforms: HashMap<String, PlatformAsset>,
}

struct UpdaterRuntime {
    status: UpdateStatus,
    last_checked_unix: Option<i64>,
}

static RUNTIME: OnceLock<Mutex<UpdaterRuntime>> = OnceLock::new();
static INITIALIZED: AtomicBool = AtomicBool::new(false);
static CHECK_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

fn runtime() -> &'static Mutex<UpdaterRuntime> {
    RUNTIME.get_or_init(|| {
        Mutex::new(UpdaterRuntime {
            status: UpdateStatus::Idle,
            last_checked_unix: None,
        })
    })
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn manifest_url() -> String {
    std::env::var("KOMMA_UPDATE_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_MANIFEST_URL.to_string())
}

pub fn current_platform_key() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "windows-x86_64"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "windows-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "macos-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "macos-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "linux-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "linux-aarch64"
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
    )))]
    {
        "unsupported"
    }
}

fn updates_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    let base = dirs::data_local_dir().unwrap_or_else(std::env::temp_dir);
    #[cfg(not(target_os = "windows"))]
    let base = dirs::cache_dir().unwrap_or_else(std::env::temp_dir);
    base.join("komma").join("updates")
}

/// Start the background auto-update loop once per process.
pub fn init() {
    if INITIALIZED.swap(true, Ordering::SeqCst) {
        return;
    }

    // Best-effort cleanup of old staged installers from previous versions.
    cleanup_stale_staged_files();

    // Don't auto-poll in dev debug builds unless `KOMMA_UPDATE_URL` is explicitly set.
    let allow_background_poll =
        !cfg!(debug_assertions) || std::env::var_os("KOMMA_UPDATE_URL").is_some();
    if !allow_background_poll {
        return;
    }

    let _ = std::thread::Builder::new()
        .name("komma-updater-poller".into())
        .spawn(|| {
            std::thread::sleep(INITIAL_CHECK_DELAY);
            loop {
                run_check_and_stage(false);
                std::thread::sleep(RECHECK_INTERVAL);
            }
        });
}

/// Trigger an immediate user-initiated update check on a background thread.
pub fn check_now() {
    if CHECK_IN_FLIGHT.load(Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("komma-updater-manual".into())
        .spawn(|| {
            run_check_and_stage(true);
        });
}

pub fn snapshot() -> UpdaterSnapshot {
    let rt = runtime().lock().unwrap_or_else(|e| e.into_inner());
    UpdaterSnapshot {
        current_version: CURRENT_VERSION.to_string(),
        status: rt.status.clone(),
        last_checked_unix: rt.last_checked_unix,
    }
}

fn set_status(status: UpdateStatus) {
    let mut rt = runtime().lock().unwrap_or_else(|e| e.into_inner());
    rt.status = status;
}

fn mark_checked(status: UpdateStatus) {
    let mut rt = runtime().lock().unwrap_or_else(|e| e.into_inner());
    rt.last_checked_unix = Some(unix_now());
    rt.status = status;
}

fn cleanup_stale_staged_files() {
    let dir = updates_dir();
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    let current = SemVer::parse(CURRENT_VERSION);
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if name.ends_with(".part") || name.starts_with("stage-") {
            let _ = if path.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
            continue;
        }
        // Remove staged installers whose version is <= CURRENT_VERSION.
        if let (Some(cur), Some(ver)) = (current.as_ref(), extract_version_from_filename(name)) {
            if ver <= *cur {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

fn extract_version_from_filename(name: &str) -> Option<SemVer> {
    let marker = "-v";
    let idx = name.rfind(marker)?;
    let rest = &name[idx + marker.len()..];
    let ver_str = rest
        .strip_suffix(".tar.gz")
        .or_else(|| rest.strip_suffix(".exe"))
        .or_else(|| rest.strip_suffix(".dmg"))
        .unwrap_or(rest);
    SemVer::parse(ver_str)
}

fn run_check_and_stage(user_initiated: bool) {
    if CHECK_IN_FLIGHT.swap(true, Ordering::SeqCst) {
        return;
    }
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            CHECK_IN_FLIGHT.store(false, Ordering::SeqCst);
        }
    }
    let _guard = Guard;

    // Preserve any already-ready version so a silent background error doesn't wipe it.
    let existing_ready = {
        let rt = runtime().lock().unwrap_or_else(|e| e.into_inner());
        match &rt.status {
            UpdateStatus::ReadyToRestart {
                version,
                notes,
                pub_date,
                staged_path,
            } => Some((
                version.clone(),
                notes.clone(),
                pub_date.clone(),
                staged_path.clone(),
            )),
            UpdateStatus::Installing { .. } => return,
            _ => None,
        }
    };

    if user_initiated || existing_ready.is_none() {
        set_status(UpdateStatus::Checking);
    }

    let manifest = match fetch_manifest(&manifest_url()) {
        Ok(m) => m,
        Err(err) => {
            if let Some((version, notes, pub_date, staged_path)) = existing_ready {
                mark_checked(UpdateStatus::ReadyToRestart {
                    version,
                    notes,
                    pub_date,
                    staged_path,
                });
            } else if user_initiated {
                mark_checked(UpdateStatus::Error(err));
            } else {
                // Silent background check failures stay quiet until user checks or next poll.
                mark_checked(UpdateStatus::Idle);
            }
            return;
        }
    };

    let Some(remote_ver) = SemVer::parse(&manifest.version) else {
        if user_initiated {
            mark_checked(UpdateStatus::Error(format!(
                "Invalid remote version: {}",
                manifest.version
            )));
        } else {
            mark_checked(UpdateStatus::Idle);
        }
        return;
    };
    let Some(local_ver) = SemVer::parse(CURRENT_VERSION) else {
        mark_checked(UpdateStatus::UpToDate);
        return;
    };

    if remote_ver <= local_ver {
        mark_checked(UpdateStatus::UpToDate);
        return;
    }

    // If we already staged this exact (or newer) version and it still exists on disk, keep it.
    if let Some((ready_ver_str, notes, pub_date, staged_path)) = existing_ready {
        if let Some(ready_ver) = SemVer::parse(&ready_ver_str) {
            if ready_ver >= remote_ver && staged_path.is_file() {
                mark_checked(UpdateStatus::ReadyToRestart {
                    version: ready_ver_str,
                    notes,
                    pub_date,
                    staged_path,
                });
                return;
            }
        }
    }

    let platform = current_platform_key();
    let Some(asset) = manifest.platforms.get(platform) else {
        if user_initiated {
            mark_checked(UpdateStatus::Error(format!(
                "No update package published for {platform}"
            )));
        } else {
            mark_checked(UpdateStatus::Idle);
        }
        return;
    };

    if !is_valid_sha256_hex(&asset.sha256) {
        mark_checked(UpdateStatus::Error(
            "Update manifest is missing a valid SHA-256 checksum.".into(),
        ));
        return;
    }

    match download_and_verify_asset(&manifest.version, platform, asset) {
        Ok(staged_path) => {
            mark_checked(UpdateStatus::ReadyToRestart {
                version: manifest.version,
                notes: manifest.notes,
                pub_date: manifest.pub_date,
                staged_path,
            });
        }
        Err(err) => {
            if user_initiated {
                mark_checked(UpdateStatus::Error(err));
            } else {
                mark_checked(UpdateStatus::Idle);
            }
        }
    }
}

fn fetch_manifest(url: &str) -> Result<ReleaseManifest, String> {
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(HTTP_TIMEOUT))
        .build()
        .new_agent();

    let mut resp = agent
        .get(url)
        .header("User-Agent", &format!("Komma/{CURRENT_VERSION}"))
        .header("Cache-Control", "no-cache")
        .call()
        .map_err(|e| format!("Could not reach update server: {e}"))?;

    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Failed reading update manifest: {e}"))?;

    parse_manifest_json(&body)
}

fn staged_filename(version: &str, platform: &str) -> String {
    let clean_ver = version.trim().trim_start_matches('v');
    if platform.starts_with("windows-") {
        format!("Komma-Setup-{platform}-v{clean_ver}.exe")
    } else {
        format!("Komma-{platform}-v{clean_ver}.tar.gz")
    }
}

fn download_and_verify_asset(
    version: &str,
    platform: &str,
    asset: &PlatformAsset,
) -> Result<PathBuf, String> {
    let dir = updates_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("Failed creating updates folder: {e}"))?;

    let final_path = dir.join(staged_filename(version, platform));
    let expected_sha = asset.sha256.to_ascii_lowercase();

    // Fast path: already downloaded and verified on disk.
    if final_path.is_file() {
        if let Ok(actual) = file_sha256_hex(&final_path) {
            if actual == expected_sha {
                return Ok(final_path);
            }
        }
        let _ = fs::remove_file(&final_path);
    }

    let part_path = dir.join(format!("{}.part", staged_filename(version, platform)));
    let _ = fs::remove_file(&part_path);

    set_status(UpdateStatus::Downloading {
        version: version.to_string(),
        downloaded_bytes: 0,
        total_bytes: asset.size,
    });

    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(DOWNLOAD_TIMEOUT))
        .build()
        .new_agent();

    let mut resp = agent
        .get(&asset.url)
        .header("User-Agent", &format!("Komma/{CURRENT_VERSION}"))
        .call()
        .map_err(|e| format!("Update download failed: {e}"))?;

    let header_len = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let total_bytes = if asset.size > 0 { asset.size } else { header_len };

    let mut reader = resp.body_mut().as_reader();
    let mut file =
        File::create(&part_path).map_err(|e| format!("Failed creating staged update file: {e}"))?;

    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut downloaded: u64 = 0;
    let mut last_report: u64 = 0;

    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Download interrupted: {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])
            .map_err(|e| format!("Failed writing update file: {e}"))?;
        hasher.update(&buf[..n]);
        downloaded += n as u64;

        if downloaded.saturating_sub(last_report) >= 256 * 1024 || downloaded == total_bytes {
            last_report = downloaded;
            set_status(UpdateStatus::Downloading {
                version: version.to_string(),
                downloaded_bytes: downloaded,
                total_bytes,
            });
        }
    }

    file.flush()
        .map_err(|e| format!("Failed flushing update file: {e}"))?;
    drop(file);

    if asset.size > 0 && downloaded != asset.size {
        let _ = fs::remove_file(&part_path);
        return Err(format!(
            "Downloaded size mismatch (expected {} bytes, got {downloaded})",
            asset.size
        ));
    }

    let actual_sha = hex_encode(&hasher.finalize());
    if actual_sha != expected_sha {
        let _ = fs::remove_file(&part_path);
        return Err("Update integrity check failed (SHA-256 mismatch).".into());
    }

    fs::rename(&part_path, &final_path)
        .map_err(|e| format!("Failed finalizing staged update: {e}"))?;

    Ok(final_path)
}

/// Apply the staged update and spawn the relauncher.
/// On `Ok(())`, the caller MUST flush state and exit the app immediately (`cx.quit()`).
pub fn apply_update_and_relaunch() -> Result<(), String> {
    let (version, staged_path) = {
        let mut rt = runtime().lock().unwrap_or_else(|e| e.into_inner());
        match &rt.status {
            UpdateStatus::ReadyToRestart {
                version,
                staged_path,
                ..
            } => {
                let v = version.clone();
                let p = staged_path.clone();
                rt.status = UpdateStatus::Installing { version: v.clone() };
                (v, p)
            }
            _ => return Err("No staged update is ready to install.".into()),
        }
    };

    if !staged_path.is_file() {
        set_status(UpdateStatus::Error(
            "Staged update file is missing. Please check for updates again.".into(),
        ));
        return Err("Staged update file is missing.".into());
    }

    let res = apply_platform_update(&staged_path);
    if let Err(ref err) = res {
        set_status(UpdateStatus::Error(format!(
            "Failed to install v{version}: {err}"
        )));
    }
    res
}

#[cfg(target_os = "windows")]
fn apply_platform_update(installer_path: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;

    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

    Command::new(installer_path)
        .args([
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/SP-",
            "/CLOSEAPPLICATIONS",
            "/RESTARTAPPLICATIONS",
        ])
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map_err(|e| format!("Could not launch installer: {e}"))?;

    Ok(())
}

#[cfg(target_os = "macos")]
fn apply_platform_update(archive_path: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("Cannot resolve app path: {e}"))?;
    let app_bundle = find_macos_app_bundle(&exe).ok_or_else(|| {
        "Komma is not running from a .app bundle; please install the update manually.".to_string()
    })?;

    if app_bundle
        .to_string_lossy()
        .contains("/AppTranslocation/")
    {
        return Err(
            "Move Komma.app to your Applications folder before updating automatically.".into(),
        );
    }

    let parent_dir = app_bundle
        .parent()
        .ok_or_else(|| "Cannot determine Applications directory.".to_string())?;

    let stamp = unix_now();
    let stage_dir = parent_dir.join(format!(".komma-update-stage-{stamp}"));
    if let Err(e) = fs::create_dir_all(&stage_dir) {
        return Err(format!(
            "Cannot write to {} (move Komma.app to a writable folder): {e}",
            parent_dir.display()
        ));
    }

    let extract_status = Command::new("/usr/bin/tar")
        .arg("-xzf")
        .arg(archive_path)
        .arg("-C")
        .arg(&stage_dir)
        .status()
        .map_err(|e| {
            let _ = fs::remove_dir_all(&stage_dir);
            format!("Failed running tar: {e}")
        })?;

    if !extract_status.success() {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err("Failed extracting macOS update archive.".into());
    }

    let extracted_app = stage_dir.join("Komma.app");
    if !extracted_app.join("Contents/MacOS/komma").is_file() {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err("Update archive did not contain a valid Komma.app bundle.".into());
    }

    let backup_app = parent_dir.join(format!(".Komma.app.backup-{stamp}"));
    if let Err(e) = fs::rename(&app_bundle, &backup_app) {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err(format!("Could not replace current Komma.app: {e}"));
    }

    if let Err(e) = fs::rename(&extracted_app, &app_bundle) {
        // Roll back so the user is never left without a working app.
        let _ = fs::rename(&backup_app, &app_bundle);
        let _ = fs::remove_dir_all(&stage_dir);
        return Err(format!("Could not swap updated Komma.app into place: {e}"));
    }

    let _ = fs::remove_dir_all(&backup_app);
    let _ = fs::remove_dir_all(&stage_dir);
    let _ = fs::remove_file(archive_path);

    let pid = std::process::id().to_string();
    Command::new("/bin/sh")
        .arg("-c")
        .arg(r#"while kill -0 "$1" 2>/dev/null; do sleep 0.1; done; open -n "$2""#)
        .arg("_")
        .arg(&pid)
        .arg(&app_bundle)
        .spawn()
        .map_err(|e| format!("Updated successfully, but could not relaunch: {e}"))?;

    Ok(())
}

#[cfg(target_os = "macos")]
fn find_macos_app_bundle(exe: &Path) -> Option<PathBuf> {
    let mut cur = exe.parent()?;
    for _ in 0..4 {
        if cur.extension().and_then(|e| e.to_str()) == Some("app") {
            return Some(cur.to_path_buf());
        }
        cur = cur.parent()?;
    }
    None
}

#[cfg(target_os = "linux")]
fn apply_platform_update(archive_path: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("Cannot resolve executable path: {e}"))?;
    let exe = fs::canonicalize(&exe).unwrap_or(exe);
    let install_dir = exe
        .parent()
        .ok_or_else(|| "Cannot determine Komma install directory.".to_string())?;

    let stamp = unix_now();
    let stage_dir = install_dir.join(format!(".komma-update-stage-{stamp}"));
    if let Err(e) = fs::create_dir_all(&stage_dir) {
        return Err(format!(
            "Cannot write to {} (re-run install.sh or install to ~/.local/lib/komma): {e}",
            install_dir.display()
        ));
    }

    let extract_status = Command::new("tar")
        .arg("-xzf")
        .arg(archive_path)
        .arg("-C")
        .arg(&stage_dir)
        .status()
        .map_err(|e| {
            let _ = fs::remove_dir_all(&stage_dir);
            format!("Failed running tar: {e}")
        })?;

    if !extract_status.success() {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err("Failed extracting Linux update archive.".into());
    }

    let extracted_root = stage_dir.join("komma");
    let new_komma = extracted_root.join("komma");
    let new_llm = extracted_root.join("komma-llm");
    if !new_komma.is_file() || !new_llm.is_file() {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err("Update archive did not contain komma and komma-llm binaries.".into());
    }

    let cur_komma = install_dir.join("komma");
    let cur_llm = install_dir.join("komma-llm");
    let bak_komma = install_dir.join(format!(".komma.bak-{stamp}"));
    let bak_llm = install_dir.join(format!(".komma-llm.bak-{stamp}"));

    // On Linux, renaming a running executable works atomically while keeping its inode open.
    let _ = fs::rename(&cur_komma, &bak_komma);
    let _ = fs::rename(&cur_llm, &bak_llm);

    if let Err(e) = fs::rename(&new_komma, &cur_komma) {
        let _ = fs::rename(&bak_komma, &cur_komma);
        let _ = fs::rename(&bak_llm, &cur_llm);
        let _ = fs::remove_dir_all(&stage_dir);
        return Err(format!("Could not replace komma binary: {e}"));
    }
    if let Err(e) = fs::rename(&new_llm, &cur_llm) {
        let _ = fs::rename(&bak_komma, &cur_komma);
        let _ = fs::rename(&bak_llm, &cur_llm);
        let _ = fs::remove_dir_all(&stage_dir);
        return Err(format!("Could not replace komma-llm binary: {e}"));
    }

    // Copy any updated sidecar .so libraries if present
    if let Ok(entries) = fs::read_dir(&extracted_root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("so") {
                if let Some(name) = p.file_name() {
                    let _ = fs::rename(&p, install_dir.join(name));
                }
            }
        }
    }

    let _ = fs::remove_file(&bak_komma);
    let _ = fs::remove_file(&bak_llm);
    let _ = fs::remove_dir_all(&stage_dir);
    let _ = fs::remove_file(archive_path);

    let pid = std::process::id().to_string();
    Command::new("/bin/sh")
        .arg("-c")
        .arg(r#"while kill -0 "$1" 2>/dev/null; do sleep 0.1; done; nohup "$2" >/dev/null 2>&1 &"#)
        .arg("_")
        .arg(&pid)
        .arg(&cur_komma)
        .spawn()
        .map_err(|e| format!("Updated successfully, but could not relaunch: {e}"))?;

    Ok(())
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
fn apply_platform_update(_path: &Path) -> Result<(), String> {
    Err("Automatic in-place updates are only supported on Windows, macOS, and Linux.".into())
}

fn file_sha256_hex(path: &Path) -> Result<String, std::io::Error> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_encode(&hasher.finalize()))
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

// ---------------------------------------------------------------------------
// SemVer parsing & comparison
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Option<String>,
}

impl SemVer {
    fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().trim_start_matches(['v', 'V']);
        let without_build = trimmed.split('+').next()?;
        let (core, pre) = match without_build.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            _ => (without_build, None),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

// ---------------------------------------------------------------------------
// Minimal zero-dependency JSON parser for `latest.json`
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
enum JsonVal {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsonVal>),
    Object(HashMap<String, JsonVal>),
}

impl JsonVal {
    fn as_object(&self) -> Option<&HashMap<String, JsonVal>> {
        match self {
            JsonVal::Object(map) => Some(map),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            JsonVal::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_u64(&self) -> Option<u64> {
        match self {
            JsonVal::Number(n) if *n >= 0.0 => Some(*n as u64),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<JsonVal, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => self.parse_string().map(JsonVal::String),
            Some(b't') => self.expect_literal(b"true").map(|_| JsonVal::Bool(true)),
            Some(b'f') => self.expect_literal(b"false").map(|_| JsonVal::Bool(false)),
            Some(b'n') => self.expect_literal(b"null").map(|_| JsonVal::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number().map(JsonVal::Number),
            other => Err(format!("Unexpected JSON token: {other:?}")),
        }
    }

    fn expect_literal(&mut self, lit: &[u8]) -> Result<(), String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err("Invalid JSON literal".into())
        }
    }

    fn parse_object(&mut self) -> Result<JsonVal, String> {
        self.pos += 1; // '{'
        let mut map = HashMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonVal::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err("Expected ':' in JSON object".into());
            }
            self.pos += 1;
            let val = self.parse_value()?;
            map.insert(key, val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err("Expected ',' or '}' in JSON object".into()),
            }
        }
        Ok(JsonVal::Object(map))
    }

    fn parse_array(&mut self) -> Result<JsonVal, String> {
        self.pos += 1; // '['
        let mut arr = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonVal::Array(arr));
        }
        loop {
            arr.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err("Expected ',' or ']' in JSON array".into()),
            }
        }
        Ok(JsonVal::Array(arr))
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err("Expected JSON string".into());
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self
                    .bytes
                    .get(self.pos)
                    .ok_or_else(|| "Unterminated escape".to_string())?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        if self.pos + 4 > self.bytes.len() {
                            return Err("Invalid \\u escape".into());
                        }
                        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                            .map_err(|_| "Invalid UTF-8 in \\u escape".to_string())?;
                        let code = u32::from_str_radix(hex, 16)
                            .map_err(|_| "Invalid hex in \\u escape".to_string())?;
                        self.pos += 4;
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                    }
                    _ => return Err("Unknown JSON escape".into()),
                }
            } else {
                let s = std::str::from_utf8(&self.bytes[self.pos..])
                    .map_err(|_| "Invalid UTF-8 in JSON string".to_string())?;
                let ch = s.chars().next().ok_or_else(|| "Unexpected EOF".to_string())?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("Unterminated JSON string".into())
    }

    fn parse_number(&mut self) -> Result<f64, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while let Some(b) = self.peek() {
            if matches!(b, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-') {
                self.pos += 1;
            } else {
                break;
            }
        }
        let slice = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "Invalid number".to_string())?;
        slice
            .parse::<f64>()
            .map_err(|_| format!("Invalid JSON number: {slice}"))
    }
}

fn parse_manifest_json(body: &str) -> Result<ReleaseManifest, String> {
    let mut parser = JsonParser::new(body);
    let root = parser.parse_value()?;
    let obj = root
        .as_object()
        .ok_or_else(|| "Manifest root must be a JSON object".to_string())?;

    let version = obj
        .get("version")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Manifest missing 'version'".to_string())?
        .to_string();
    let pub_date = obj
        .get("pub_date")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let notes = obj
        .get("notes")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();

    let platforms_obj = obj
        .get("platforms")
        .and_then(|v| v.as_object())
        .ok_or_else(|| "Manifest missing 'platforms'".to_string())?;

    let mut platforms = HashMap::new();
    for (key, val) in platforms_obj {
        let Some(p_obj) = val.as_object() else {
            continue;
        };
        let Some(url) = p_obj.get("url").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(sha256) = p_obj.get("sha256").and_then(|v| v.as_str()) else {
            continue;
        };
        let size = p_obj.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        platforms.insert(
            key.clone(),
            PlatformAsset {
                url: url.to_string(),
                sha256: sha256.to_string(),
                size,
            },
        );
    }

    Ok(ReleaseManifest {
        version,
        pub_date,
        notes,
        platforms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_ordering() {
        assert!(SemVer::parse("0.2.0").unwrap() > SemVer::parse("0.1.0").unwrap());
        assert!(SemVer::parse("v1.0.0").unwrap() > SemVer::parse("0.9.9").unwrap());
        assert!(SemVer::parse("0.2.0").unwrap() > SemVer::parse("0.2.0-beta.1").unwrap());
        assert_eq!(
            SemVer::parse("v0.1.0").unwrap(),
            SemVer::parse("0.1.0+build.42").unwrap()
        );
        assert!(SemVer::parse("not-a-ver").is_none());
    }

    #[test]
    fn parse_latest_json_manifest() {
        let json = r#"{
            "version": "0.2.0",
            "pub_date": "2026-12-30T23:00:00Z",
            "notes": "Faster transcription\nBug fixes",
            "platforms": {
                "windows-x86_64": {
                    "url": "https://releases.komma.so/v0.2.0/Komma-Setup-windows-x64.exe",
                    "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                    "size": 42000000
                },
                "macos-aarch64": {
                    "url": "https://releases.komma.so/v0.2.0/Komma-macos-arm64.tar.gz",
                    "dmg_url": "https://releases.komma.so/v0.2.0/Komma-macos-arm64.dmg",
                    "sha256": "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210",
                    "size": 38000000
                }
            }
        }"#;

        let manifest = parse_manifest_json(json).expect("valid manifest");
        assert_eq!(manifest.version, "0.2.0");
        assert_eq!(manifest.notes, "Faster transcription\nBug fixes");
        assert_eq!(manifest.platforms.len(), 2);
        let win = manifest.platforms.get("windows-x86_64").unwrap();
        assert_eq!(win.size, 42_000_000);
        assert!(is_valid_sha256_hex(&win.sha256));
    }

    #[test]
    fn extract_staged_version() {
        assert_eq!(
            extract_version_from_filename("Komma-Setup-windows-x86_64-v0.2.1.exe"),
            SemVer::parse("0.2.1")
        );
        assert_eq!(
            extract_version_from_filename("Komma-macos-aarch64-v1.3.0.tar.gz"),
            SemVer::parse("1.3.0")
        );
    }
}
