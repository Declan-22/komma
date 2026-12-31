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

use base64::Engine as _;
use ring::signature::{ED25519, UnparsedPublicKey};
use sha2::{Digest, Sha256};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_MANIFEST_URL: &str = "https://releases.komma.so/latest.json";

/// Pinned Ed25519 release public keys (32 raw bytes each) used to verify `latest.json.sig`.
///
/// Key rotation plan:
/// 1. Generate a new Ed25519 keypair and add the new 32-byte public key to this slice alongside
///    the previous key.
/// 2. Ship a release signed with the old key so clients trust both keys.
/// 3. Update the `KOMMA_UPDATE_SIGNING_KEY` GitHub Actions secret to the new private key.
/// 4. After clients have upgraded, remove the retired public key in a subsequent release.
const TRUSTED_MANIFEST_PUBLIC_KEYS: &[[u8; 32]] = &[[
    0x34, 0xf8, 0xe9, 0x52, 0x91, 0xd5, 0xd5, 0xcc, 0x12, 0x76, 0xa1, 0x34, 0xa9, 0xfd, 0x7f, 0xa0,
    0xd9, 0xa2, 0x9d, 0x81, 0x2d, 0xcc, 0x30, 0xe0, 0xf1, 0xd2, 0x97, 0x5c, 0xe2, 0xe3, 0x5b, 0x52,
]];

const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_SIGNATURE_BYTES: u64 = 4096;

#[cfg(target_os = "macos")]
const EXPECTED_MACOS_TEAM_ID: Option<&str> = option_env!("KOMMA_APPLE_TEAM_ID");

#[cfg(target_os = "windows")]
const EXPECTED_WINDOWS_PUBLISHER: &str = match option_env!("KOMMA_WINDOWS_PUBLISHER") {
    Some(v) => v,
    None => "Komma",
};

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
        expected_sha256: String,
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

#[cfg(test)]
static TEST_TRUSTED_KEYS_OVERRIDE: OnceLock<Mutex<Option<Vec<[u8; 32]>>>> = OnceLock::new();

fn runtime() -> &'static Mutex<UpdaterRuntime> {
    RUNTIME.get_or_init(|| {
        Mutex::new(UpdaterRuntime {
            status: UpdateStatus::Idle,
            last_checked_unix: None,
        })
    })
}

fn allow_unsigned_updates_debug() -> bool {
    #[cfg(debug_assertions)]
    {
        matches!(
            std::env::var("KOMMA_ALLOW_UNSIGNED_UPDATES_DEBUG").as_deref(),
            Ok("1") | Ok("true") | Ok("yes")
        )
    }
    #[cfg(not(debug_assertions))]
    {
        false
    }
}

fn trusted_manifest_public_keys() -> Vec<[u8; 32]> {
    #[cfg(test)]
    if let Some(override_keys) = TEST_TRUSTED_KEYS_OVERRIDE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    {
        return override_keys;
    }
    TRUSTED_MANIFEST_PUBLIC_KEYS.to_vec()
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

fn updates_dir_from_base(base: Option<PathBuf>) -> Result<PathBuf, String> {
    let base = base.ok_or_else(|| {
        #[cfg(target_os = "windows")]
        {
            "Cannot determine local app data directory for updates.".to_string()
        }
        #[cfg(not(target_os = "windows"))]
        {
            "Cannot determine user cache directory for updates.".to_string()
        }
    })?;
    Ok(base.join("komma").join("updates"))
}

fn updates_dir() -> Result<PathBuf, String> {
    #[cfg(target_os = "windows")]
    let base = dirs::data_local_dir();
    #[cfg(not(target_os = "windows"))]
    let base = dirs::cache_dir();
    updates_dir_from_base(base)
}

fn ensure_updates_dir(dir: &Path) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(dir) {
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return Err("Refusing to use updates directory: path is not a regular directory.".into());
        }
    }
    crate::persist::ensure_private_dir(dir)
        .map_err(|e| format!("Failed creating updates folder: {e}"))?;
    Ok(())
}

fn create_private_staged_file(path: &Path) -> Result<File, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("Failed creating staged update file: {e}"))?;
        crate::persist::harden_file_permissions(path);
        Ok(file)
    }
    #[cfg(not(unix))]
    {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| format!("Failed creating staged update file: {e}"))
    }
}

fn is_regular_non_symlink_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| !meta.file_type().is_symlink() && meta.file_type().is_file())
        .unwrap_or(false)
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

fn mark_ready(
    version: String,
    notes: String,
    pub_date: String,
    staged_path: PathBuf,
    expected_sha256: String,
) {
    let mut rt = runtime().lock().unwrap_or_else(|e| e.into_inner());
    rt.last_checked_unix = Some(unix_now());
    rt.status = UpdateStatus::ReadyToRestart {
        version,
        notes,
        pub_date,
        staged_path,
        expected_sha256,
    };
}

fn cleanup_stale_staged_files() {
    let Ok(dir) = updates_dir() else {
        return;
    };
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
                expected_sha256,
            } => Some((
                version.clone(),
                notes.clone(),
                pub_date.clone(),
                staged_path.clone(),
                expected_sha256.clone(),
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
            if let Some((version, notes, pub_date, staged_path, staged_sha256)) = existing_ready {
                mark_ready(version, notes, pub_date, staged_path, staged_sha256);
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
    if let Some((ready_ver_str, notes, pub_date, staged_path, expected_sha256)) = existing_ready {
        if let Some(ready_ver) = SemVer::parse(&ready_ver_str) {
            if ready_ver >= remote_ver && is_regular_non_symlink_file(&staged_path) {
                mark_ready(ready_ver_str, notes, pub_date, staged_path, expected_sha256);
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

    if let Err(err) = validate_update_url(&asset.url, "update asset URL") {
        if user_initiated {
            mark_checked(UpdateStatus::Error(err));
        } else {
            mark_checked(UpdateStatus::Idle);
        }
        return;
    }

    match download_and_verify_asset(&manifest.version, platform, asset) {
        Ok(staged_path) => {
            mark_ready(
                manifest.version,
                manifest.notes,
                manifest.pub_date,
                staged_path,
                asset.sha256.to_ascii_lowercase(),
            );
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

fn validate_update_url(url: &str, label: &str) -> Result<(), String> {
    validate_update_url_with_policy(url, label, !cfg!(debug_assertions))
}

fn validate_update_url_with_policy(
    url: &str,
    label: &str,
    require_https: bool,
) -> Result<(), String> {
    let trimmed = url.trim();
    if trimmed != url || trimmed.is_empty() {
        return Err(format!("Invalid {label}: URL must not be empty or have surrounding whitespace."));
    }
    if let Some(rest) = trimmed.strip_prefix("https://") {
        if !rest.is_empty() && !rest.starts_with('/') {
            return Ok(());
        }
        return Err(format!("Invalid {label}: missing host in HTTPS URL."));
    }
    if !require_https {
        if let Some(rest) = trimmed.strip_prefix("http://") {
            let host_port = rest.split(['/', '?', '#']).next().unwrap_or("");
            let is_loopback = host_port == "localhost"
                || host_port.starts_with("localhost:")
                || host_port == "127.0.0.1"
                || host_port.starts_with("127.0.0.1:")
                || host_port == "[::1]"
                || host_port.starts_with("[::1]:");
            if is_loopback {
                return Ok(());
            }
        }
    }
    Err(format!("Refusing insecure {label}: HTTPS is required."))
}

fn manifest_signature_url(manifest_url: &str) -> String {
    let split_idx = manifest_url
        .find(['?', '#'])
        .unwrap_or(manifest_url.len());
    let (base, suffix) = manifest_url.split_at(split_idx);
    format!("{base}.sig{suffix}")
}

fn verify_manifest_signature(
    manifest_bytes: &[u8],
    signature_b64: &str,
    trusted_keys: &[[u8; 32]],
) -> Result<(), String> {
    if trusted_keys.is_empty() {
        return Err("No trusted Ed25519 manifest public keys are configured.".into());
    }
    let cleaned: String = signature_b64
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    if cleaned.is_empty() {
        return Err("Update manifest signature is empty.".into());
    }
    let sig_bytes = base64::engine::general_purpose::STANDARD
        .decode(&cleaned)
        .map_err(|_| "Update manifest signature is not valid base64.".to_string())?;
    if sig_bytes.len() != 64 {
        return Err(format!(
            "Update manifest signature has invalid length (expected 64 bytes, got {}).",
            sig_bytes.len()
        ));
    }

    for key in trusted_keys {
        let verifier = UnparsedPublicKey::new(&ED25519, key);
        if verifier.verify(manifest_bytes, &sig_bytes).is_ok() {
            return Ok(());
        }
    }

    Err("Update manifest Ed25519 signature verification failed.".into())
}

fn fetch_manifest(url: &str) -> Result<ReleaseManifest, String> {
    validate_update_url(url, "manifest URL")?;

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

    let raw_bytes = resp
        .body_mut()
        .with_config()
        .limit(MAX_MANIFEST_BYTES)
        .read_to_vec()
        .map_err(|e| format!("Failed reading update manifest: {e}"))?;

    if !allow_unsigned_updates_debug() {
        let sig_url = manifest_signature_url(url);
        let mut sig_resp = agent
            .get(&sig_url)
            .header("User-Agent", &format!("Komma/{CURRENT_VERSION}"))
            .header("Cache-Control", "no-cache")
            .call()
            .map_err(|e| format!("Could not fetch update manifest signature ({sig_url}): {e}"))?;

        let sig_text = sig_resp
            .body_mut()
            .with_config()
            .limit(MAX_SIGNATURE_BYTES)
            .read_to_string()
            .map_err(|e| format!("Failed reading update manifest signature: {e}"))?;

        let trusted_keys = trusted_manifest_public_keys();
        verify_manifest_signature(&raw_bytes, &sig_text, &trusted_keys)?;
    }

    let body = std::str::from_utf8(&raw_bytes)
        .map_err(|e| format!("Update manifest is not valid UTF-8: {e}"))?;

    parse_manifest_json(body)
}

fn validate_single_filename(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains(':')
        || name.contains('\0')
        || name.contains("..")
    {
        return Err(format!("Invalid staged update filename: {name:?}"));
    }

    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(std::path::Component::Normal(_)), None) => Ok(()),
        _ => Err(format!(
            "Staged update filename must be a single path component: {name:?}"
        )),
    }
}

fn staged_filename(version: &str, platform: &str) -> Result<String, String> {
    let parsed = SemVer::parse(version)
        .ok_or_else(|| format!("Invalid update version for staged filename: {version:?}"))?;
    if platform.is_empty()
        || !platform
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(format!(
            "Invalid platform identifier for staged filename: {platform:?}"
        ));
    }

    let canonical_ver = parsed.canonical_string();
    let filename = if platform.starts_with("windows-") {
        format!("Komma-Setup-{platform}-v{canonical_ver}.exe")
    } else {
        format!("Komma-{platform}-v{canonical_ver}.tar.gz")
    };
    validate_single_filename(&filename)?;
    Ok(filename)
}

fn resolve_staged_paths(
    dir: &Path,
    version: &str,
    platform: &str,
) -> Result<(PathBuf, PathBuf), String> {
    let filename = staged_filename(version, platform)?;
    let part_filename = format!("{filename}.part");
    validate_single_filename(&filename)?;
    validate_single_filename(&part_filename)?;

    let final_path = dir.join(&filename);
    let part_path = dir.join(&part_filename);

    if final_path.parent() != Some(dir)
        || final_path.file_name().and_then(|n| n.to_str()) != Some(filename.as_str())
        || part_path.parent() != Some(dir)
        || part_path.file_name().and_then(|n| n.to_str()) != Some(part_filename.as_str())
    {
        return Err("Resolved staged update path escaped updates directory.".into());
    }

    Ok((final_path, part_path))
}

fn download_and_verify_asset(
    version: &str,
    platform: &str,
    asset: &PlatformAsset,
) -> Result<PathBuf, String> {
    validate_update_url(&asset.url, "update asset URL")?;

    let dir = updates_dir()?;
    let (final_path, part_path) = resolve_staged_paths(&dir, version, platform)?;
    ensure_updates_dir(&dir)?;

    let expected_sha = asset.sha256.to_ascii_lowercase();

    // Fast path: already downloaded and verified on disk (rejecting symlinks).
    if let Ok(meta) = fs::symlink_metadata(&final_path) {
        if !meta.file_type().is_symlink() && meta.file_type().is_file() {
            if let Ok(actual) = file_sha256_hex(&final_path) {
                if actual == expected_sha {
                    crate::persist::harden_file_permissions(&final_path);
                    return Ok(final_path);
                }
            }
        }
        let _ = fs::remove_file(&final_path);
    }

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
    let mut file = create_private_staged_file(&part_path)?;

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
    crate::persist::harden_file_permissions(&final_path);

    Ok(final_path)
}

fn verify_staged_file_sha256(path: &Path, expected_sha256: &str) -> Result<(), String> {
    if !is_valid_sha256_hex(expected_sha256) {
        return Err("Missing valid expected SHA-256 checksum for staged update.".into());
    }
    let meta = fs::symlink_metadata(path)
        .map_err(|e| format!("Staged update file is missing or unreadable: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err("Refusing to install staged update: staged path is a symlink.".into());
    }
    if !meta.file_type().is_file() {
        return Err("Staged update path is not a regular file.".into());
    }
    let actual = file_sha256_hex(path)
        .map_err(|e| format!("Failed hashing staged update file: {e}"))?;
    if actual != expected_sha256.to_ascii_lowercase() {
        return Err("Staged update integrity check failed (SHA-256 mismatch).".into());
    }
    Ok(())
}

/// Apply the staged update and spawn the relauncher.
/// On `Ok(())`, the caller MUST flush state and exit the app immediately (`cx.quit()`).
pub fn apply_update_and_relaunch() -> Result<(), String> {
    let (version, staged_path, expected_sha256) = {
        let mut rt = runtime().lock().unwrap_or_else(|e| e.into_inner());
        match &rt.status {
            UpdateStatus::ReadyToRestart {
                version,
                staged_path,
                expected_sha256,
                ..
            } => {
                let v = version.clone();
                let p = staged_path.clone();
                let sha = expected_sha256.clone();
                rt.status = UpdateStatus::Installing { version: v.clone() };
                (v, p, sha)
            }
            _ => return Err("No staged update is ready to install.".into()),
        }
    };

    match fs::symlink_metadata(&staged_path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            let _ = fs::remove_file(&staged_path);
            let err = "Refusing to install staged update: staged path is a symlink.".to_string();
            set_status(UpdateStatus::Error(format!(
                "Failed to install v{version}: {err}"
            )));
            return Err(err);
        }
        Ok(meta) if meta.file_type().is_file() => {}
        Ok(_) => {
            let err = "Staged update path is not a regular file.".to_string();
            set_status(UpdateStatus::Error(format!(
                "Failed to install v{version}: {err}"
            )));
            return Err(err);
        }
        Err(_) => {
            set_status(UpdateStatus::Error(
                "Staged update file is missing. Please check for updates again.".into(),
            ));
            return Err("Staged update file is missing.".into());
        }
    }

    if let Err(err) = verify_staged_file_sha256(&staged_path, &expected_sha256) {
        let _ = fs::remove_file(&staged_path);
        set_status(UpdateStatus::Error(format!(
            "Failed to install v{version}: {err}"
        )));
        return Err(err);
    }

    let res = apply_platform_update(&staged_path, &expected_sha256);
    if let Err(ref err) = res {
        set_status(UpdateStatus::Error(format!(
            "Failed to install v{version}: {err}"
        )));
    }
    res
}

#[cfg(target_os = "windows")]
fn apply_platform_update(installer_path: &Path, expected_sha256: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;

    verify_staged_file_sha256(installer_path, expected_sha256)?;
    if !allow_unsigned_updates_debug() {
        windows_authenticode::verify_file_signature(installer_path, EXPECTED_WINDOWS_PUBLISHER)?;
    }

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

#[cfg(target_os = "windows")]
mod windows_authenticode {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct WintrustFileInfo {
        cb_struct: u32,
        pcwsz_file_path: *const u16,
        h_file: *mut c_void,
        pg_known_subject: *mut Guid,
    }

    #[repr(C)]
    struct WintrustData {
        cb_struct: u32,
        p_policy_callback_data: *mut c_void,
        p_sip_client_data: *mut c_void,
        dw_ui_choice: u32,
        fdw_revocation_checks: u32,
        dw_union_choice: u32,
        p_file: *mut WintrustFileInfo,
        dw_state_action: u32,
        h_wvt_state_data: *mut c_void,
        pwsz_url_reference: *mut u16,
        dw_prov_flags: u32,
        dw_ui_context: u32,
        p_signature_settings: *mut c_void,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CryptoApiBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CryptAlgorithmIdentifier {
        psz_obj_id: *mut i8,
        parameters: CryptoApiBlob,
    }

    #[repr(C)]
    struct CmsgSignerInfo {
        dw_version: u32,
        issuer: CryptoApiBlob,
        serial_number: CryptoApiBlob,
        hash_algorithm: CryptAlgorithmIdentifier,
        hash_encryption_algorithm: CryptAlgorithmIdentifier,
        encrypted_hash: CryptoApiBlob,
        auth_attrs: CryptAttributes,
        unauth_attrs: CryptAttributes,
    }

    #[repr(C)]
    struct CryptAttributes {
        c_attr: u32,
        rg_attr: *mut c_void,
    }

    #[repr(C)]
    struct FileTime {
        dw_low_date_time: u32,
        dw_high_date_time: u32,
    }

    #[repr(C)]
    struct CryptBitBlob {
        cb_data: u32,
        pb_data: *mut u8,
        c_unused_bits: u32,
    }

    #[repr(C)]
    struct CertPublicKeyInfo {
        algorithm: CryptAlgorithmIdentifier,
        public_key: CryptBitBlob,
    }

    #[repr(C)]
    struct CertInfo {
        dw_version: u32,
        serial_number: CryptoApiBlob,
        signature_algorithm: CryptAlgorithmIdentifier,
        issuer: CryptoApiBlob,
        not_before: FileTime,
        not_after: FileTime,
        subject: CryptoApiBlob,
        subject_public_key_info: CertPublicKeyInfo,
        issuer_unique_id: CryptBitBlob,
        subject_unique_id: CryptBitBlob,
        c_extension: u32,
        rg_extension: *mut c_void,
    }

    const WTD_UI_NONE: u32 = 2;
    const WTD_REVOKE_WHOLECHAIN: u32 = 1;
    const WTD_CHOICE_FILE: u32 = 1;
    const WTD_STATEACTION_VERIFY: u32 = 1;
    const WTD_STATEACTION_CLOSE: u32 = 2;
    const WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT: u32 = 0x0000_0080;

    const CERT_QUERY_OBJECT_FILE: u32 = 1;
    const CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED: u32 = 1 << 10;
    const CERT_QUERY_FORMAT_FLAG_BINARY: u32 = 1 << 1;
    const X509_ASN_ENCODING: u32 = 0x0000_0001;
    const PKCS_7_ASN_ENCODING: u32 = 0x0001_0000;
    const CMSG_SIGNER_INFO_PARAM: u32 = 6;
    const CERT_FIND_SUBJECT_CERT: u32 = 11 << 16;
    const CERT_NAME_SIMPLE_DISPLAY_TYPE: u32 = 4;

    #[link(name = "wintrust")]
    unsafe extern "system" {
        fn WinVerifyTrust(
            hwnd: isize,
            pg_action_id: *mut Guid,
            p_wvt_data: *mut c_void,
        ) -> i32;
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptQueryObject(
            dw_object_type: u32,
            pv_object: *const c_void,
            dw_expected_content_type_flags: u32,
            dw_expected_format_type_flags: u32,
            dw_flags: u32,
            pdw_msg_and_cert_encoding_type: *mut u32,
            pdw_content_type: *mut u32,
            pdw_format_type: *mut u32,
            ph_cert_store: *mut *mut c_void,
            ph_msg: *mut *mut c_void,
            ppv_context: *mut *const c_void,
        ) -> i32;
        fn CryptMsgGetParam(
            h_crypt_msg: *mut c_void,
            dw_param_type: u32,
            dw_index: u32,
            pv_data: *mut c_void,
            pcb_data: *mut u32,
        ) -> i32;
        fn CertFindCertificateInStore(
            h_cert_store: *mut c_void,
            dw_cert_encoding_type: u32,
            dw_find_flags: u32,
            dw_find_type: u32,
            pv_find_para: *const c_void,
            p_prev_cert_context: *const c_void,
        ) -> *const c_void;
        fn CertGetNameStringW(
            p_cert_context: *const c_void,
            dw_type: u32,
            dw_flags: u32,
            pv_type_para: *const c_void,
            psz_name_string: *mut u16,
            cch_name_string: u32,
        ) -> u32;
        fn CertFreeCertificateContext(p_cert_context: *const c_void) -> i32;
        fn CertCloseStore(h_cert_store: *mut c_void, dw_flags: u32) -> i32;
        fn CryptMsgClose(h_crypt_msg: *mut c_void) -> i32;
    }

    struct StoreGuard(*mut c_void);
    impl Drop for StoreGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    CertCloseStore(self.0, 0);
                }
            }
        }
    }

    struct MsgGuard(*mut c_void);
    impl Drop for MsgGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    CryptMsgClose(self.0);
                }
            }
        }
    }

    struct CertContextGuard(*const c_void);
    impl Drop for CertContextGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    CertFreeCertificateContext(self.0);
                }
            }
        }
    }

    pub fn verify_file_signature(path: &Path, expected_publisher: &str) -> Result<(), String> {
        let wide_path: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        // WINTRUST_ACTION_GENERIC_VERIFY_V2: {00AAC56B-CD44-11d0-8CC2-00C04FC295EE}
        let mut action_guid = Guid {
            data1: 0x00AA_C56B,
            data2: 0xCD44,
            data3: 0x11D0,
            data4: [0x8C, 0xC2, 0x00, 0xC0, 0x4F, 0xC2, 0x95, 0xEE],
        };

        let mut file_info = WintrustFileInfo {
            cb_struct: std::mem::size_of::<WintrustFileInfo>() as u32,
            pcwsz_file_path: wide_path.as_ptr(),
            h_file: ptr::null_mut(),
            pg_known_subject: ptr::null_mut(),
        };

        let mut trust_data = WintrustData {
            cb_struct: std::mem::size_of::<WintrustData>() as u32,
            p_policy_callback_data: ptr::null_mut(),
            p_sip_client_data: ptr::null_mut(),
            dw_ui_choice: WTD_UI_NONE,
            fdw_revocation_checks: WTD_REVOKE_WHOLECHAIN,
            dw_union_choice: WTD_CHOICE_FILE,
            p_file: &mut file_info,
            dw_state_action: WTD_STATEACTION_VERIFY,
            h_wvt_state_data: ptr::null_mut(),
            pwsz_url_reference: ptr::null_mut(),
            dw_prov_flags: WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT,
            dw_ui_context: 0,
            p_signature_settings: ptr::null_mut(),
        };

        const INVALID_HANDLE_VALUE: isize = -1;
        let status = unsafe {
            WinVerifyTrust(
                INVALID_HANDLE_VALUE,
                &mut action_guid,
                (&mut trust_data as *mut WintrustData).cast(),
            )
        };

        trust_data.dw_state_action = WTD_STATEACTION_CLOSE;
        unsafe {
            WinVerifyTrust(
                INVALID_HANDLE_VALUE,
                &mut action_guid,
                (&mut trust_data as *mut WintrustData).cast(),
            );
        }

        if status != 0 {
            return Err(format!(
                "Windows Authenticode signature verification failed (WinVerifyTrust status 0x{:08x}).",
                status as u32
            ));
        }

        let publisher = extract_signer_publisher(&wide_path)?;
        if !expected_publisher.is_empty()
            && !publisher
                .to_ascii_lowercase()
                .contains(&expected_publisher.to_ascii_lowercase())
        {
            return Err(format!(
                "Windows installer publisher mismatch (expected '{expected_publisher}', got '{publisher}')."
            ));
        }

        Ok(())
    }

    fn extract_signer_publisher(wide_path: &[u16]) -> Result<String, String> {
        let mut encoding: u32 = 0;
        let mut content_type: u32 = 0;
        let mut format_type: u32 = 0;
        let mut store: *mut c_void = ptr::null_mut();
        let mut msg: *mut c_void = ptr::null_mut();

        let ok = unsafe {
            CryptQueryObject(
                CERT_QUERY_OBJECT_FILE,
                wide_path.as_ptr().cast(),
                CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
                CERT_QUERY_FORMAT_FLAG_BINARY,
                0,
                &mut encoding,
                &mut content_type,
                &mut format_type,
                &mut store,
                &mut msg,
                ptr::null_mut(),
            )
        };
        let _store_guard = StoreGuard(store);
        let _msg_guard = MsgGuard(msg);
        if ok == 0 || store.is_null() || msg.is_null() {
            return Err("Could not query embedded Authenticode signature from installer.".into());
        }

        let mut signer_info_size: u32 = 0;
        let ok = unsafe {
            CryptMsgGetParam(
                msg,
                CMSG_SIGNER_INFO_PARAM,
                0,
                ptr::null_mut(),
                &mut signer_info_size,
            )
        };
        if ok == 0 || signer_info_size < std::mem::size_of::<CmsgSignerInfo>() as u32 {
            return Err("Could not read Authenticode signer info size.".into());
        }

        let mut signer_buf = vec![0u8; signer_info_size as usize];
        let ok = unsafe {
            CryptMsgGetParam(
                msg,
                CMSG_SIGNER_INFO_PARAM,
                0,
                signer_buf.as_mut_ptr().cast(),
                &mut signer_info_size,
            )
        };
        if ok == 0 {
            return Err("Could not read Authenticode signer info.".into());
        }

        let signer_info = unsafe { &*(signer_buf.as_ptr().cast::<CmsgSignerInfo>()) };
        let mut cert_info: CertInfo = unsafe { std::mem::zeroed() };
        cert_info.issuer = signer_info.issuer;
        cert_info.serial_number = signer_info.serial_number;

        let cert_ctx = unsafe {
            CertFindCertificateInStore(
                store,
                X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                0,
                CERT_FIND_SUBJECT_CERT,
                (&cert_info as *const CertInfo).cast(),
                ptr::null(),
            )
        };
        let _cert_guard = CertContextGuard(cert_ctx);
        if cert_ctx.is_null() {
            return Err("Could not locate Authenticode signer certificate.".into());
        }

        let chars_needed = unsafe {
            CertGetNameStringW(
                cert_ctx,
                CERT_NAME_SIMPLE_DISPLAY_TYPE,
                0,
                ptr::null(),
                ptr::null_mut(),
                0,
            )
        };
        if chars_needed <= 1 {
            return Err("Authenticode signer certificate has empty publisher subject.".into());
        }

        let mut name_buf = vec![0u16; chars_needed as usize];
        let written = unsafe {
            CertGetNameStringW(
                cert_ctx,
                CERT_NAME_SIMPLE_DISPLAY_TYPE,
                0,
                ptr::null(),
                name_buf.as_mut_ptr(),
                chars_needed,
            )
        };
        if written <= 1 {
            return Err("Failed reading Authenticode signer publisher subject.".into());
        }

        let trimmed = &name_buf[..(written as usize - 1)];
        Ok(String::from_utf16_lossy(trimmed))
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn random_hex_suffix() -> Result<String, String> {
    use ring::rand::{SecureRandom, SystemRandom};
    let rng = SystemRandom::new();
    let mut bytes = [0u8; 16];
    rng.fill(&mut bytes)
        .map_err(|_| "Failed generating random staging directory suffix.".to_string())?;
    Ok(hex_encode(&bytes))
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn create_private_stage_dir_at(stage_dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(false)
            .mode(0o700)
            .create(stage_dir)?;
        crate::persist::harden_dir_permissions(stage_dir);
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(stage_dir)
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn create_private_stage_dir(parent_dir: &Path) -> Result<(PathBuf, String), String> {
    let rand_hex = random_hex_suffix()?;
    let suffix = format!("{}-{rand_hex}", unix_now());
    let stage_dir = parent_dir.join(format!(".komma-update-stage-{suffix}"));
    create_private_stage_dir_at(&stage_dir).map_err(|e| {
        format!(
            "Cannot write to {}: {e}",
            parent_dir.display()
        )
    })?;
    Ok((stage_dir, suffix))
}

#[cfg(any(target_os = "linux", test))]
fn resolve_tar_path_from(candidates: &[&Path]) -> Result<PathBuf, String> {
    for candidate in candidates {
        if candidate.is_absolute() && candidate.is_file() {
            return Ok(candidate.to_path_buf());
        }
    }
    Err("Cannot extract Linux update: neither /usr/bin/tar nor /bin/tar was found.".into())
}

#[cfg(any(target_os = "linux", test))]
fn resolve_linux_tar_path() -> Result<PathBuf, String> {
    resolve_tar_path_from(&[Path::new("/usr/bin/tar"), Path::new("/bin/tar")])
}

#[cfg(target_os = "macos")]
fn apply_platform_update(archive_path: &Path, expected_sha256: &str) -> Result<(), String> {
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

    let (stage_dir, suffix) = create_private_stage_dir(parent_dir).map_err(|e| {
        format!(
            "Cannot write to {} (move Komma.app to a writable folder): {e}",
            parent_dir.display()
        )
    })?;

    if let Err(e) = verify_staged_file_sha256(archive_path, expected_sha256) {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err(e);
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

    if !allow_unsigned_updates_debug() {
        if let Err(e) = verify_macos_app_signature(&extracted_app, EXPECTED_MACOS_TEAM_ID) {
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(e);
        }
    }

    let backup_app = parent_dir.join(format!(".Komma.app.backup-{suffix}"));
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
fn verify_macos_app_signature(
    app_bundle: &Path,
    expected_team_id: Option<&str>,
) -> Result<(), String> {
    let verify_out = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(app_bundle)
        .output()
        .map_err(|e| format!("Failed running /usr/bin/codesign --verify: {e}"))?;

    if !verify_out.status.success() {
        let stderr = String::from_utf8_lossy(&verify_out.stderr);
        return Err(format!(
            "macOS code signature verification failed: {}",
            stderr.trim()
        ));
    }

    let info_out = Command::new("/usr/bin/codesign")
        .args(["-dv", "--verbose=4"])
        .arg(app_bundle)
        .output()
        .map_err(|e| format!("Failed inspecting macOS code signature: {e}"))?;

    if !info_out.status.success() {
        return Err("Failed inspecting macOS app code signature metadata.".into());
    }

    let stderr = String::from_utf8_lossy(&info_out.stderr);
    verify_macos_codesign_output(&stderr, expected_team_id)
}

#[cfg(any(target_os = "macos", test))]
fn verify_macos_codesign_output(
    codesign_stderr: &str,
    expected_team_id: Option<&str>,
) -> Result<(), String> {
    let mut team_id: Option<&str> = None;
    let mut has_developer_id_authority = false;

    for line in codesign_stderr.lines() {
        let trimmed = line.trim();
        if trimmed == "Signature=adhoc" {
            return Err("Refusing ad-hoc signed macOS update bundle.".into());
        }
        if let Some(val) = trimmed.strip_prefix("TeamIdentifier=") {
            team_id = Some(val.trim());
        } else if let Some(val) = trimmed.strip_prefix("Authority=") {
            if val.trim().starts_with("Developer ID Application:") {
                has_developer_id_authority = true;
            }
        }
    }

    if !has_developer_id_authority {
        return Err("macOS update bundle is not signed with a Developer ID Application certificate.".into());
    }

    let Some(actual_team) = team_id else {
        return Err("macOS update bundle signature is missing TeamIdentifier.".into());
    };
    if actual_team.is_empty() || actual_team == "not set" {
        return Err("macOS update bundle has an unset TeamIdentifier.".into());
    }

    if let Some(expected) = expected_team_id.map(str::trim).filter(|s| !s.is_empty()) {
        if actual_team != expected {
            return Err(format!(
                "macOS update TeamIdentifier mismatch (expected '{expected}', got '{actual_team}')."
            ));
        }
    } else if actual_team.len() != 10 || !actual_team.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(format!(
            "macOS update bundle has malformed TeamIdentifier '{actual_team}'."
        ));
    }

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
fn apply_platform_update(archive_path: &Path, expected_sha256: &str) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("Cannot resolve executable path: {e}"))?;
    let exe = fs::canonicalize(&exe).unwrap_or(exe);
    let install_dir = exe
        .parent()
        .ok_or_else(|| "Cannot determine Komma install directory.".to_string())?;

    let (stage_dir, suffix) = create_private_stage_dir(install_dir).map_err(|e| {
        format!(
            "Cannot write to {} (re-run install.sh or install to ~/.local/lib/komma): {e}",
            install_dir.display()
        )
    })?;

    // Re-verify the manifest-bound SHA-256 immediately before extraction to prevent local
    // tampering of the staged archive between download and apply.
    if let Err(e) = verify_staged_file_sha256(archive_path, expected_sha256) {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err(e);
    }

    let tar_path = match resolve_linux_tar_path() {
        Ok(p) => p,
        Err(e) => {
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(e);
        }
    };

    let extract_status = Command::new(&tar_path)
        .arg("-xzf")
        .arg(archive_path)
        .arg("-C")
        .arg(&stage_dir)
        .status()
        .map_err(|e| {
            let _ = fs::remove_dir_all(&stage_dir);
            format!("Failed running {}: {e}", tar_path.display())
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
    let bak_komma = install_dir.join(format!(".komma.bak-{suffix}"));
    let bak_llm = install_dir.join(format!(".komma-llm.bak-{suffix}"));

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
fn apply_platform_update(_path: &Path, _expected_sha256: &str) -> Result<(), String> {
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

fn is_valid_semver_identifiers(s: &str) -> bool {
    !s.is_empty()
        && s.split('.').all(|ident| {
            !ident.is_empty()
                && ident
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn parse_semver_numeric_part(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok()
}

impl SemVer {
    fn parse(raw: &str) -> Option<Self> {
        if raw.is_empty()
            || raw
                .chars()
                .any(|c| !c.is_ascii() || c.is_whitespace() || c.is_control())
        {
            return None;
        }
        let stripped = raw.strip_prefix(['v', 'V']).unwrap_or(raw);
        let without_build = match stripped.split_once('+') {
            Some((before, build)) => {
                if !is_valid_semver_identifiers(build) {
                    return None;
                }
                before
            }
            None => stripped,
        };
        let (core, pre) = match without_build.split_once('-') {
            Some((c, p)) => {
                if !is_valid_semver_identifiers(p) {
                    return None;
                }
                (c, Some(p.to_string()))
            }
            None => (without_build, None),
        };
        let mut parts = core.split('.');
        let major = parse_semver_numeric_part(parts.next()?)?;
        let minor = parse_semver_numeric_part(parts.next()?)?;
        let patch = parse_semver_numeric_part(parts.next().unwrap_or("0"))?;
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

    fn canonical_string(&self) -> String {
        match &self.pre {
            Some(pre) => format!("{}.{}.{}-{pre}", self.major, self.minor, self.patch),
            None => format!("{}.{}.{}", self.major, self.minor, self.patch),
        }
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
    if SemVer::parse(&version).is_none() {
        return Err(format!("Manifest has invalid 'version': {version}"));
    }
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
        assert!(SemVer::parse("V1.0.0").unwrap() > SemVer::parse("0.9.9").unwrap());
        assert!(SemVer::parse("0.2.0").unwrap() > SemVer::parse("0.2.0-beta.1").unwrap());
        assert_eq!(
            SemVer::parse("v0.1.0").unwrap(),
            SemVer::parse("0.1.0+build.42").unwrap()
        );
        assert!(SemVer::parse("1.2.3-rc-1.2+exp.sha.5114f85").is_some());
        assert!(SemVer::parse("not-a-ver").is_none());
    }

    #[test]
    fn semver_rejects_path_traversal_and_malformed_segments() {
        for version in [
            r"99.0.0+\..\..\benign-traversal-test",
            "99.0.0+/../../benign-traversal-test",
            "99.0.0-alpha/../../benign-traversal-test",
            r"99.0.0-alpha\..\evil",
            r"99.0.0+foo/bar\baz",
            "1.0.0+",
            "1.0.0-",
            "1.0.0+a..b",
            "1.0.0-a..b",
            "1.0.0+.a",
            "1.0.0+a.",
            "1.0.0-.a",
            "1.0.0-a.",
            "1.0.0+a+b",
            "1.0.0+C:evil",
            "1.0.0-C:evil",
            "C:1.0.0",
            " 1.0.0",
            "1.0.0 ",
            "1.0.0-beta 1",
            "1.0.0+build\t1",
            "1.0.0+build\n1",
            "1.0.0+build\0",
            "1.0.0-α",
            "+1.0.0",
            "1.0.",
            "vv1.0.0",
        ] {
            assert!(
                SemVer::parse(version).is_none(),
                "expected SemVer::parse to reject {version:?}"
            );
        }
    }

    #[test]
    fn staged_filename_and_paths_reject_traversal_and_preserve_valid_versions() {
        assert_eq!(
            staged_filename("0.2.0-beta.1", "windows-x86_64").unwrap(),
            "Komma-Setup-windows-x86_64-v0.2.0-beta.1.exe"
        );
        assert_eq!(
            staged_filename("v0.1.0+build.42", "macos-aarch64").unwrap(),
            "Komma-macos-aarch64-v0.1.0.tar.gz"
        );
        assert_eq!(
            staged_filename("V1.2.3", "linux-x86_64").unwrap(),
            "Komma-linux-x86_64-v1.2.3.tar.gz"
        );

        let updates = Path::new("/tmp/komma-updates-test");
        let (final_path, part_path) =
            resolve_staged_paths(updates, "0.2.0-beta.1+build.42", "linux-x86_64").unwrap();
        assert_eq!(final_path.parent(), Some(updates));
        assert_eq!(part_path.parent(), Some(updates));
        assert_eq!(
            final_path.file_name().and_then(|n| n.to_str()),
            Some("Komma-linux-x86_64-v0.2.0-beta.1.tar.gz")
        );
        assert_eq!(
            part_path.file_name().and_then(|n| n.to_str()),
            Some("Komma-linux-x86_64-v0.2.0-beta.1.tar.gz.part")
        );

        for bad_version in [
            r"99.0.0+\..\..\benign-traversal-test",
            "99.0.0+/../../benign-traversal-test",
            "99.0.0-alpha/../../benign-traversal-test",
            "1.0.0+",
            "1.0.0-",
            "1.0.0+a..b",
            "1.0.0+C:evil",
        ] {
            assert!(staged_filename(bad_version, "windows-x86_64").is_err());
            assert!(resolve_staged_paths(updates, bad_version, "linux-x86_64").is_err());
        }

        for bad_platform in ["", "../linux", r"windows\..\x64", "C:windows", "linux/x64"] {
            assert!(staged_filename("1.0.0", bad_platform).is_err());
            assert!(resolve_staged_paths(updates, "1.0.0", bad_platform).is_err());
        }

        let dummy_asset = PlatformAsset {
            url: "https://releases.komma.so/v99.0.0/Komma.tar.gz".into(),
            sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
            size: 10,
        };
        assert!(
            download_and_verify_asset(
                "99.0.0+/../../benign-traversal-test",
                "linux-x86_64",
                &dummy_asset
            )
            .is_err()
        );
    }

    #[test]
    fn parse_manifest_json_rejects_malformed_versions() {
        for bad_version in [
            r"99.0.0+\\..\\..\\benign-traversal-test",
            "99.0.0+/../../benign-traversal-test",
            "99.0.0-alpha/../../benign-traversal-test",
            "1.0.0+",
            "1.0.0-",
        ] {
            let json = format!(
                r#"{{
                    "version": "{bad_version}",
                    "platforms": {{}}
                }}"#
            );
            assert!(
                parse_manifest_json(&json).is_err(),
                "expected parse_manifest_json to reject version {bad_version}"
            );
        }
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
        assert_eq!(
            extract_version_from_filename("Komma-linux-x86_64-v0.2.0-beta.1.tar.gz"),
            SemVer::parse("0.2.0-beta.1")
        );
        assert_eq!(
            extract_version_from_filename("Komma-Setup-windows-x86_64-v0.1.0+build.42.exe"),
            SemVer::parse("0.1.0+build.42")
        );
    }

    fn generate_test_ed25519_keypair() -> (ring::signature::Ed25519KeyPair, [u8; 32]) {
        use ring::signature::KeyPair as _;
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).expect("keygen");
        let kp = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("parse kp");
        let pub_bytes: [u8; 32] = kp
            .public_key()
            .as_ref()
            .try_into()
            .expect("32-byte pubkey");
        (kp, pub_bytes)
    }

    #[test]
    fn ed25519_valid_signature_and_key_rotation() {
        let (kp1, pub1) = generate_test_ed25519_keypair();
        let (kp2, pub2) = generate_test_ed25519_keypair();
        let manifest_bytes = br#"{"version":"0.3.0","platforms":{}}"#;

        let sig1 = base64::engine::general_purpose::STANDARD.encode(kp1.sign(manifest_bytes).as_ref());
        let sig2 = base64::engine::general_purpose::STANDARD.encode(kp2.sign(manifest_bytes).as_ref());

        // Single pinned key
        assert!(verify_manifest_signature(manifest_bytes, &format!("{sig1}\n"), &[pub1]).is_ok());

        // Key rotation: both old and new keys are trusted simultaneously
        let rotated_keys = [pub1, pub2];
        assert!(verify_manifest_signature(manifest_bytes, &sig1, &rotated_keys).is_ok());
        assert!(verify_manifest_signature(manifest_bytes, &sig2, &rotated_keys).is_ok());
    }

    #[test]
    fn ed25519_rejects_missing_malformed_tampered_and_wrong_key() {
        let (kp_good, pub_good) = generate_test_ed25519_keypair();
        let (kp_other, _pub_other) = generate_test_ed25519_keypair();
        let manifest_bytes = br#"{"version":"0.3.0","platforms":{}}"#;

        let valid_sig =
            base64::engine::general_purpose::STANDARD.encode(kp_good.sign(manifest_bytes).as_ref());
        let wrong_key_sig =
            base64::engine::general_purpose::STANDARD.encode(kp_other.sign(manifest_bytes).as_ref());

        // Missing / empty signature
        assert!(verify_manifest_signature(manifest_bytes, "", &[pub_good]).is_err());
        assert!(verify_manifest_signature(manifest_bytes, "   \n\t ", &[pub_good]).is_err());

        // Malformed base64 / wrong length
        assert!(verify_manifest_signature(manifest_bytes, "!!!not-base64!!!", &[pub_good]).is_err());
        assert!(verify_manifest_signature(manifest_bytes, "AAAA", &[pub_good]).is_err());

        // Wrong signing key
        assert!(verify_manifest_signature(manifest_bytes, &wrong_key_sig, &[pub_good]).is_err());

        // Tampered manifest bytes (even a single trailing space invalidates raw-byte signature)
        let tampered = br#"{"version":"0.3.0","platforms":{}} "#;
        assert!(verify_manifest_signature(tampered, &valid_sig, &[pub_good]).is_err());

        // Empty trusted key list fails closed
        assert!(verify_manifest_signature(manifest_bytes, &valid_sig, &[]).is_err());
    }

    #[test]
    fn manifest_signature_url_handles_query_and_fragment() {
        assert_eq!(
            manifest_signature_url("https://releases.komma.so/latest.json"),
            "https://releases.komma.so/latest.json.sig"
        );
        assert_eq!(
            manifest_signature_url("https://releases.komma.so/latest.json?t=123"),
            "https://releases.komma.so/latest.json.sig?t=123"
        );
        assert_eq!(
            manifest_signature_url("https://releases.komma.so/latest.json#top"),
            "https://releases.komma.so/latest.json.sig#top"
        );
    }

    #[test]
    fn release_url_policy_requires_https() {
        assert!(validate_update_url_with_policy("https://releases.komma.so/latest.json", "manifest", true).is_ok());
        assert!(validate_update_url_with_policy("http://releases.komma.so/latest.json", "manifest", true).is_err());
        assert!(validate_update_url_with_policy("http://127.0.0.1:8080/latest.json", "manifest", true).is_err());
        assert!(validate_update_url_with_policy("file:///tmp/latest.json", "manifest", true).is_err());
        assert!(validate_update_url_with_policy("https://", "manifest", true).is_err());

        // Debug policy allows loopback HTTP for local testing, still rejects remote HTTP
        assert!(validate_update_url_with_policy("http://127.0.0.1:8080/latest.json", "manifest", false).is_ok());
        assert!(validate_update_url_with_policy("http://localhost:8080/latest.json", "manifest", false).is_ok());
        assert!(validate_update_url_with_policy("http://evil.example.com/latest.json", "manifest", false).is_err());
    }

    #[test]
    fn macos_codesign_output_verification() {
        let valid_stderr = "\
Executable=/Applications/Komma.app/Contents/MacOS/komma
Identifier=so.komma.app
Format=app bundle with Mach-O thin (arm64)
Authority=Developer ID Application: Komma Inc (ABC123DEF4)
Authority=Developer ID Certification Authority
Authority=Apple Root CA
TeamIdentifier=ABC123DEF4
";
        assert!(verify_macos_codesign_output(valid_stderr, Some("ABC123DEF4")).is_ok());
        assert!(verify_macos_codesign_output(valid_stderr, None).is_ok());
        assert!(verify_macos_codesign_output(valid_stderr, Some("WRONGTEAM1")).is_err());

        let adhoc_stderr = "\
Executable=/Applications/Komma.app/Contents/MacOS/komma
Signature=adhoc
TeamIdentifier=not set
";
        assert!(verify_macos_codesign_output(adhoc_stderr, None).is_err());

        let missing_authority = "\
Executable=/Applications/Komma.app/Contents/MacOS/komma
TeamIdentifier=ABC123DEF4
";
        assert!(verify_macos_codesign_output(missing_authority, Some("ABC123DEF4")).is_err());
    }

    #[test]
    fn staged_sha256_reverification_detects_tampering() {
        let tmp = std::env::temp_dir().join(format!(
            "komma-sha-reverify-{}-{}.bin",
            std::process::id(),
            unix_now()
        ));
        fs::write(&tmp, b"trusted-archive-bytes").expect("write tmp");
        let expected = file_sha256_hex(&tmp).expect("hash tmp");

        assert!(verify_staged_file_sha256(&tmp, &expected).is_ok());

        // Tamper with staged file on disk between download and apply
        fs::write(&tmp, b"tampered-archive-bytes").expect("tamper tmp");
        assert!(verify_staged_file_sha256(&tmp, &expected).is_err());

        let _ = fs::remove_file(&tmp);
    }

    fn spawn_mock_http_server(
        routes: HashMap<String, (u16, Vec<u8>)>,
        max_requests: usize,
    ) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        let addr = listener.local_addr().expect("local addr");
        let handle = std::thread::spawn(move || {
            for _ in 0..max_requests {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).is_err() {
                    continue;
                }
                let path = request_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let (status, body) = routes
                    .get(&path)
                    .cloned()
                    .unwrap_or_else(|| (404, b"Not Found".to_vec()));
                let reason = if status == 200 { "OK" } else { "Not Found" };
                let header = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        (format!("http://{addr}"), handle)
    }

    static TEST_GLOBAL_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

    #[test]
    fn e2e_unsigned_manifest_rejected_by_check_now_and_apply() {
        let _lock = TEST_GLOBAL_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        // Reset global updater state
        {
            let mut rt = runtime().lock().unwrap_or_else(|e| e.into_inner());
            rt.status = UpdateStatus::Idle;
        }
        *TEST_TRUSTED_KEYS_OVERRIDE
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;

        let fake_archive = b"unsigned-archive-payload".to_vec();
        let archive_sha = hex_encode(&Sha256::digest(&fake_archive));
        let platform = current_platform_key();

        let mut routes: HashMap<String, (u16, Vec<u8>)> = HashMap::new();
        routes.insert("/Komma-update.tar.gz".to_string(), (200, fake_archive.clone()));
        // Bind first to get port, then serve manifest referencing it
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let manifest_json = format!(
            r#"{{
  "version": "99.0.0",
  "pub_date": "2026-12-31T00:00:00Z",
  "notes": "Unsigned test update",
  "platforms": {{
    "{platform}": {{
      "url": "http://{addr}/Komma-update.tar.gz",
      "sha256": "{archive_sha}",
      "size": {}
    }}
  }}
}}"#,
            fake_archive.len()
        );
        drop(listener);

        routes.insert("/latest.json".to_string(), (200, manifest_json.into_bytes()));
        // Deliberately omit /latest.json.sig so it returns 404
        let (base_url, server_handle) = spawn_mock_http_server(routes, 2);

        let prev_url = std::env::var("KOMMA_UPDATE_URL").ok();
        let prev_allow = std::env::var("KOMMA_ALLOW_UNSIGNED_UPDATES_DEBUG").ok();
        unsafe {
            std::env::set_var("KOMMA_UPDATE_URL", format!("{base_url}/latest.json"));
            std::env::remove_var("KOMMA_ALLOW_UNSIGNED_UPDATES_DEBUG");
        }

        check_now();

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let snap = snapshot();
            if !matches!(
                snap.status,
                UpdateStatus::Idle | UpdateStatus::Checking | UpdateStatus::Downloading { .. }
            ) {
                match snap.status {
                    UpdateStatus::Error(_) => {
                        // Expected: unsigned manifest rejected
                        assert!(apply_update_and_relaunch().is_err());
                        break;
                    }
                    UpdateStatus::ReadyToRestart { .. } => {
                        panic!("Unsigned manifest must NOT reach ReadyToRestart");
                    }
                    other => panic!("unexpected status: {other:?}"),
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for check_now()"
            );
            std::thread::sleep(Duration::from_millis(20));
        }

        unsafe {
            match prev_url {
                Some(v) => std::env::set_var("KOMMA_UPDATE_URL", v),
                None => std::env::remove_var("KOMMA_UPDATE_URL"),
            }
            match prev_allow {
                Some(v) => std::env::set_var("KOMMA_ALLOW_UNSIGNED_UPDATES_DEBUG", v),
                None => std::env::remove_var("KOMMA_ALLOW_UNSIGNED_UPDATES_DEBUG"),
            }
        }
        let _ = server_handle.join();
    }

    #[test]
    fn e2e_signed_manifest_accepted_and_tampered_rejected() {
        let _lock = TEST_GLOBAL_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let (kp, pub_bytes) = generate_test_ed25519_keypair();
        *TEST_TRUSTED_KEYS_OVERRIDE
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(vec![pub_bytes]);

        let manifest_bytes = br#"{
  "version": "99.0.1",
  "pub_date": "2026-12-31T00:00:00Z",
  "notes": "Signed release",
  "platforms": {
    "linux-x86_64": {
      "url": "https://releases.komma.so/v99.0.1/Komma-linux-x64.tar.gz",
      "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
      "size": 1234
    }
  }
}
"#;
        let sig_b64 = format!(
            "{}\n",
            base64::engine::general_purpose::STANDARD.encode(kp.sign(manifest_bytes).as_ref())
        );

        let mut routes = HashMap::new();
        routes.insert("/latest.json".to_string(), (200, manifest_bytes.to_vec()));
        routes.insert("/latest.json.sig".to_string(), (200, sig_b64.clone().into_bytes()));

        let mut tampered_bytes = manifest_bytes.to_vec();
        tampered_bytes.push(b' ');
        routes.insert("/tampered.json".to_string(), (200, tampered_bytes));
        routes.insert("/tampered.json.sig".to_string(), (200, sig_b64.into_bytes()));

        let (base_url, server_handle) = spawn_mock_http_server(routes, 4);

        let parsed = fetch_manifest(&format!("{base_url}/latest.json"))
            .expect("validly signed manifest should be accepted");
        assert_eq!(parsed.version, "99.0.1");

        let tampered_res = fetch_manifest(&format!("{base_url}/tampered.json"));
        assert!(
            tampered_res.is_err(),
            "tampered manifest must be rejected even if JSON is valid"
        );

        *TEST_TRUSTED_KEYS_OVERRIDE
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let _ = server_handle.join();
    }

    #[test]
    fn e2e_signed_traversal_version_rejected_before_download() {
        let _lock = TEST_GLOBAL_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        {
            let mut rt = runtime().lock().unwrap_or_else(|e| e.into_inner());
            rt.status = UpdateStatus::Idle;
        }

        let (kp, pub_bytes) = generate_test_ed25519_keypair();
        *TEST_TRUSTED_KEYS_OVERRIDE
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(vec![pub_bytes]);

        let fake_archive = b"traversal-archive-payload".to_vec();
        let archive_sha = hex_encode(&Sha256::digest(&fake_archive));
        let platform = current_platform_key();

        let manifest_json = format!(
            r#"{{
  "version": "99.0.0+/../../benign-traversal-test",
  "pub_date": "2026-12-31T00:00:00Z",
  "notes": "Traversal test",
  "platforms": {{
    "{platform}": {{
      "url": "http://127.0.0.1:9/should-not-be-fetched.tar.gz",
      "sha256": "{archive_sha}",
      "size": {}
    }}
  }}
}}"#,
            fake_archive.len()
        );
        let manifest_bytes = manifest_json.into_bytes();
        let sig_b64 = format!(
            "{}\n",
            base64::engine::general_purpose::STANDARD.encode(kp.sign(&manifest_bytes).as_ref())
        );

        let mut routes: HashMap<String, (u16, Vec<u8>)> = HashMap::new();
        routes.insert("/latest.json".to_string(), (200, manifest_bytes));
        routes.insert("/latest.json.sig".to_string(), (200, sig_b64.into_bytes()));
        let (base_url, server_handle) = spawn_mock_http_server(routes, 2);

        let prev_url = std::env::var("KOMMA_UPDATE_URL").ok();
        let prev_allow = std::env::var("KOMMA_ALLOW_UNSIGNED_UPDATES_DEBUG").ok();
        unsafe {
            std::env::set_var("KOMMA_UPDATE_URL", format!("{base_url}/latest.json"));
            std::env::remove_var("KOMMA_ALLOW_UNSIGNED_UPDATES_DEBUG");
        }

        check_now();

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let snap = snapshot();
            if !matches!(
                snap.status,
                UpdateStatus::Idle | UpdateStatus::Checking | UpdateStatus::Downloading { .. }
            ) {
                match snap.status {
                    UpdateStatus::Error(msg) => {
                        assert!(
                            msg.contains("invalid 'version'"),
                            "expected invalid version error, got: {msg}"
                        );
                        break;
                    }
                    other => panic!("traversal version must fail with Error, got: {other:?}"),
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for check_now()"
            );
            std::thread::sleep(Duration::from_millis(20));
        }

        unsafe {
            match prev_url {
                Some(v) => std::env::set_var("KOMMA_UPDATE_URL", v),
                None => std::env::remove_var("KOMMA_UPDATE_URL"),
            }
            match prev_allow {
                Some(v) => std::env::set_var("KOMMA_ALLOW_UNSIGNED_UPDATES_DEBUG", v),
                None => std::env::remove_var("KOMMA_ALLOW_UNSIGNED_UPDATES_DEBUG"),
            }
        }
        *TEST_TRUSTED_KEYS_OVERRIDE
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let _ = server_handle.join();
    }

    struct EnvVarGuard {
        key: &'static str,
        prev: Option<std::ffi::OsString>,
    }

    impl EnvVarGuard {
        fn set(key: &'static str, val: impl AsRef<std::ffi::OsStr>) -> Self {
            let prev = std::env::var_os(key);
            unsafe {
                std::env::set_var(key, val);
            }
            Self { key, prev }
        }

        fn remove(key: &'static str) -> Self {
            let prev = std::env::var_os(key);
            unsafe {
                std::env::remove_var(key);
            }
            Self { key, prev }
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            unsafe {
                match &self.prev {
                    Some(v) => std::env::set_var(self.key, v),
                    None => std::env::remove_var(self.key),
                }
            }
        }
    }

    #[test]
    fn e2e_apply_update_rejects_tampered_staged_archive_and_deletes_it() {
        let _lock = TEST_GLOBAL_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        {
            let mut rt = runtime().lock().unwrap_or_else(|e| e.into_inner());
            rt.status = UpdateStatus::Idle;
        }

        let temp_cache = std::env::temp_dir().join(format!(
            "komma-updater-tamper-test-{}-{}",
            std::process::id(),
            random_hex_suffix().expect("rand")
        ));
        fs::create_dir_all(&temp_cache).expect("create temp cache");
        let _cache_guard = EnvVarGuard::set("XDG_CACHE_HOME", &temp_cache);

        let (kp, pub_bytes) = generate_test_ed25519_keypair();
        *TEST_TRUSTED_KEYS_OVERRIDE
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(vec![pub_bytes]);

        let valid_archive = b"trusted-signed-archive-payload".to_vec();
        let archive_sha = hex_encode(&Sha256::digest(&valid_archive));
        let platform = current_platform_key();

        // Serve manifest, signature, and asset from the same mock HTTP server.
        let mut routes: HashMap<String, (u16, Vec<u8>)> = HashMap::new();
        routes.insert("/Komma-update.tar.gz".to_string(), (200, valid_archive.clone()));

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind server");
        let server_addr = listener.local_addr().expect("server addr");
        let manifest_json = format!(
            r#"{{
  "version": "99.1.0",
  "pub_date": "2026-12-31T00:00:00Z",
  "notes": "Tamper test release",
  "platforms": {{
    "{platform}": {{
      "url": "http://{server_addr}/Komma-update.tar.gz",
      "sha256": "{archive_sha}",
      "size": {}
    }}
  }}
}}"#,
            valid_archive.len()
        );
        let manifest_bytes = manifest_json.into_bytes();
        let sig_b64 = format!(
            "{}\n",
            base64::engine::general_purpose::STANDARD.encode(kp.sign(&manifest_bytes).as_ref())
        );
        routes.insert("/latest.json".to_string(), (200, manifest_bytes));
        routes.insert("/latest.json.sig".to_string(), (200, sig_b64.into_bytes()));

        let server_handle = std::thread::spawn(move || {
            use std::io::{BufRead, BufReader};
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).is_err() {
                    continue;
                }
                let path = request_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let (status, body) = routes
                    .get(&path)
                    .cloned()
                    .unwrap_or_else(|| (404, b"Not Found".to_vec()));
                let reason = if status == 200 { "OK" } else { "Not Found" };
                let header = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });

        let _url_guard = EnvVarGuard::set(
            "KOMMA_UPDATE_URL",
            format!("http://{server_addr}/latest.json"),
        );
        let _unsigned_guard = EnvVarGuard::remove("KOMMA_ALLOW_UNSIGNED_UPDATES_DEBUG");

        check_now();

        let (staged_path, expected_sha) = {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                let snap = snapshot();
                match snap.status {
                    UpdateStatus::ReadyToRestart {
                        staged_path,
                        expected_sha256,
                        ..
                    } => break (staged_path, expected_sha256),
                    UpdateStatus::Idle
                    | UpdateStatus::Checking
                    | UpdateStatus::Downloading { .. } => {}
                    other => panic!("expected ReadyToRestart, got {other:?}"),
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for ReadyToRestart"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        };

        assert_eq!(expected_sha, archive_sha);
        assert!(staged_path.is_file());

        // Verify 0700/0600 permissions on Unix after staging.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = fs::metadata(staged_path.parent().expect("updates dir"))
                .expect("dir metadata")
                .permissions()
                .mode()
                & 0o777;
            let file_mode = fs::metadata(&staged_path)
                .expect("file metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700, "updates_dir must have mode 0700");
            assert_eq!(file_mode, 0o600, "staged file must have mode 0600");
        }

        // Tamper with staged_path on disk before calling apply_update_and_relaunch().
        let tampered_archive = temp_cache.join("tampered.tar.gz");
        fs::write(&tampered_archive, b"tampered-malicious-archive").expect("write tampered");
        fs::copy(&tampered_archive, &staged_path).expect("overwrite staged file");

        let res = apply_update_and_relaunch();
        assert!(
            res.is_err(),
            "apply_update_and_relaunch must reject tampered staged archive"
        );
        assert!(
            !staged_path.exists(),
            "tampered staged archive must be deleted on integrity mismatch"
        );
        assert!(
            matches!(snapshot().status, UpdateStatus::Error(_)),
            "status must transition to UpdateStatus::Error after integrity mismatch"
        );

        *TEST_TRUSTED_KEYS_OVERRIDE
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let _ = server_handle.join();
        let _ = fs::remove_dir_all(&temp_cache);
    }

    #[cfg(unix)]
    #[test]
    fn apply_update_rejects_symlink_staged_path() {
        use std::os::unix::fs::symlink;

        let _lock = TEST_GLOBAL_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let temp_dir = std::env::temp_dir().join(format!(
            "komma-updater-symlink-test-{}-{}",
            std::process::id(),
            random_hex_suffix().expect("rand")
        ));
        fs::create_dir_all(&temp_dir).expect("create temp dir");

        let real_target = temp_dir.join("real-update.tar.gz");
        fs::write(&real_target, b"real-archive-bytes").expect("write real target");
        let sha = file_sha256_hex(&real_target).expect("hash real target");

        let symlink_path = temp_dir.join("staged-link.tar.gz");
        symlink(&real_target, &symlink_path).expect("create symlink");

        mark_ready(
            "99.2.0".into(),
            "Symlink test".into(),
            "2026-12-31T00:00:00Z".into(),
            symlink_path.clone(),
            sha,
        );

        let res = apply_update_and_relaunch();
        assert!(res.is_err(), "apply_update_and_relaunch must reject symlink staged_path");
        assert!(
            fs::symlink_metadata(&symlink_path).is_err(),
            "symlink at staged_path should be removed"
        );
        assert!(
            real_target.is_file(),
            "symlink target must not be deleted"
        );
        assert!(matches!(snapshot().status, UpdateStatus::Error(_)));

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[cfg(unix)]
    #[test]
    fn updates_dir_fails_closed_when_home_and_xdg_cache_unset() {
        let _lock = TEST_GLOBAL_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        // Missing base directory must always fail closed (no temp_dir fallback).
        assert!(
            updates_dir_from_base(None).is_err(),
            "updates_dir_from_base(None) must fail closed instead of falling back to temp_dir"
        );

        let _home_guard = EnvVarGuard::remove("HOME");
        let _xdg_guard = EnvVarGuard::remove("XDG_CACHE_HOME");

        let res = updates_dir();
        if dirs::cache_dir().is_none() {
            assert!(
                res.is_err(),
                "updates_dir() must fail closed when dirs::cache_dir() is None; got {res:?}"
            );
        } else {
            // On Unix systems where /etc/passwd provides a home directory via getpwuid_r,
            // dirs::cache_dir() resolves to the user's private home cache, never temp_dir().
            let path = res.expect("updates_dir should succeed when dirs::cache_dir() is Some");
            assert!(
                !path.starts_with(std::env::temp_dir()),
                "updates_dir() must never fall back to temp_dir(), got {}",
                path.display()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn private_stage_dir_enforces_0700_and_rejects_preexisting_or_symlink() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let parent = std::env::temp_dir().join(format!(
            "komma-stage-dir-test-{}-{}",
            std::process::id(),
            random_hex_suffix().expect("rand")
        ));
        fs::create_dir_all(&parent).expect("create parent");

        let (stage_dir, suffix) = create_private_stage_dir(&parent).expect("create stage dir");
        assert!(stage_dir.is_dir());
        assert!(suffix.len() > 32, "suffix should include timestamp and random hex");
        let mode = fs::metadata(&stage_dir)
            .expect("stage_dir metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700, "stage_dir must have mode 0700");

        // Non-recursive creation must fail closed if the target already exists as a directory.
        assert!(
            create_private_stage_dir_at(&stage_dir).is_err(),
            "create_private_stage_dir_at must fail on pre-existing directory"
        );

        // Non-recursive creation must fail closed if the target is a symlink.
        let outside_dir = parent.join("outside-target");
        fs::create_dir(&outside_dir).expect("create outside dir");
        let symlink_stage = parent.join(".komma-update-stage-symlink");
        symlink(&outside_dir, &symlink_stage).expect("create symlink");
        assert!(
            create_private_stage_dir_at(&symlink_stage).is_err(),
            "create_private_stage_dir_at must fail on pre-existing symlink"
        );

        let _ = fs::remove_dir_all(&parent);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_tar_resolution_ignores_path_and_supports_fixed_fallback() {
        use std::os::unix::fs::PermissionsExt;

        let _lock = TEST_GLOBAL_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let temp_dir = std::env::temp_dir().join(format!(
            "komma-tar-resolve-test-{}-{}",
            std::process::id(),
            random_hex_suffix().expect("rand")
        ));
        fs::create_dir_all(&temp_dir).expect("create temp dir");

        // Put a fake `tar` executable first in PATH and ensure resolve_linux_tar_path ignores it.
        let fake_tar = temp_dir.join("tar");
        fs::write(&fake_tar, b"#!/bin/sh\nexit 99\n").expect("write fake tar");
        fs::set_permissions(&fake_tar, fs::Permissions::from_mode(0o755)).expect("chmod fake tar");

        let poisoned_path = format!(
            "{}:{}",
            temp_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let _path_guard = EnvVarGuard::set("PATH", poisoned_path);

        let resolved = resolve_linux_tar_path().expect("system tar should exist on Linux");
        assert!(
            resolved == Path::new("/usr/bin/tar") || resolved == Path::new("/bin/tar"),
            "resolved tar must be /usr/bin/tar or /bin/tar, got {}",
            resolved.display()
        );
        assert_ne!(resolved, fake_tar);

        // Verify fallback and error behavior via resolve_tar_path_from.
        let missing = temp_dir.join("missing-tar");
        let fallback_tar = temp_dir.join("fallback-tar");
        fs::write(&fallback_tar, b"tar").expect("write fallback tar");

        let picked = resolve_tar_path_from(&[&missing, &fallback_tar])
            .expect("should fall back to second fixed path");
        assert_eq!(picked, fallback_tar);

        // Non-absolute paths must be rejected.
        assert!(resolve_tar_path_from(&[Path::new("tar")]).is_err());
        assert!(resolve_tar_path_from(&[&missing]).is_err());

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
