//! Tamper-resistant 7-day free trial & Polar.sh production license key engine.
//!
//! Defense-in-depth architecture:
//! 1. Hardware-bound `machine_id` (Windows `MachineGuid` / macOS `IOPlatformUUID` hashed with SHA-256).
//! 2. Multi-anchor authenticated persistence across AppData, LocalAppData, and OS Registry / Keychain
//!    so uninstalling, reinstalling, or deleting `%APPDATA%/komma` cannot reset the 7-day trial.
//! 3. Monotonic clock-rollback detection (`high_water` + `std::time::Instant`) so setting the system
//!    clock backward never extends the trial.
//! 4. Server-anchored trial oracle (`POST https://komma.so/api/trial`) that binds `machine_id` to an
//!    immutable first-seen timestamp whenever online.
//! 5. Direct Polar.sh Customer Portal License Key API (`/activate`, `/validate`, `/deactivate`)
//!    pinned to organization `kommaso` (`97567633-8b51-41a5-9259-55a928d0a294`).

use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const POLAR_ORGANIZATION_ID: &str = "97567633-8b51-41a5-9259-55a928d0a294";
pub const POLAR_API_BASE: &str = "https://api.polar.sh/v1/customer-portal/license-keys";
pub const KOMMA_TRIAL_API: &str = "https://komma.so/api/trial";
pub const KOMMA_CHECKOUT_URL: &str = "https://komma.so/api/checkout";
pub const TRIAL_DURATION_SECS: i64 = 7 * 24 * 60 * 60;
const CLOCK_ROLLBACK_TOLERANCE_SECS: i64 = 300;
const STATE_MAGIC_PREFIX: &str = "km1:";

#[cfg(target_os = "windows")]
const WIN_ANCHOR_REG_KEY: &str =
    r"HKCU\Software\Classes\CLSID\{7E4C9A12-3B8D-4F1A-9E62-8D4A1C5B7E90}";
#[cfg(target_os = "windows")]
const WIN_ANCHOR_REG_VAL: &str = "ConfigData";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LicenseStatus {
    Licensed,
    Trial { remaining_secs: i64 },
    Expired,
}

#[derive(Clone, Debug)]
pub struct LicenseSnapshot {
    pub status: LicenseStatus,
    pub show_initial_prompt: bool,
    pub masked_key: Option<String>,
    pub activation_id: Option<String>,
    pub activations_used: u32,
    pub activations_limit: u32,
    pub clock_tampered: bool,
    pub countdown_short: String,
    pub countdown_detailed: String,
}

impl LicenseSnapshot {
    pub fn is_unlocked(&self) -> bool {
        !matches!(self.status, LicenseStatus::Expired)
    }

    pub fn is_licensed(&self) -> bool {
        matches!(self.status, LicenseStatus::Licensed)
    }

    pub fn activations_summary(&self) -> Option<String> {
        if !self.is_licensed() || self.activations_limit == 0 {
            return None;
        }
        let used = self.activations_used.clamp(1, self.activations_limit);
        let remaining = self.activations_limit.saturating_sub(used);
        Some(format!(
            "{used} of {} used · {remaining} remaining",
            self.activations_limit
        ))
    }

    /// Compare only fields actually rendered by the UI, ignoring per-second `remaining_secs`,
    /// unused `countdown_detailed`, and internal `activation_id`.
    pub fn ui_eq(&self, other: &Self) -> bool {
        std::mem::discriminant(&self.status) == std::mem::discriminant(&other.status)
            && self.show_initial_prompt == other.show_initial_prompt
            && self.masked_key == other.masked_key
            && self.activations_used == other.activations_used
            && self.activations_limit == other.activations_limit
            && self.clock_tampered == other.clock_tampered
            && self.countdown_short == other.countdown_short
    }
}

/// Adaptive poll interval for the license countdown watcher.
///
/// - During the final hour of a trial (`remaining_secs <= 3_600`), ticks every 1 second so the
///   per-second countdown stays accurate.
/// - Above 1 hour, aligns to minute boundaries (`1..=60` seconds) so minute/hour transitions land
///   on time and `touch_high_water()` stays within its 60-second persistence threshold.
/// - In `Licensed` and `Expired` states, returns `None` so the watcher waits on `next_change()`
///   with zero idle wakeups.
pub fn next_poll_interval(snap: &LicenseSnapshot) -> Option<Duration> {
    match snap.status {
        LicenseStatus::Trial { remaining_secs } => {
            if remaining_secs <= 3_600 {
                Some(Duration::from_secs(1))
            } else {
                let secs = (remaining_secs % 60).max(1).min(60) as u64;
                Some(Duration::from_secs(secs))
            }
        }
        LicenseStatus::Licensed | LicenseStatus::Expired => None,
    }
}

#[derive(Default)]
struct LicenseChangeState {
    rev: u64,
    wakers: Vec<Waker>,
}

struct LicenseChangeSignal {
    state: Mutex<LicenseChangeState>,
}

impl LicenseChangeSignal {
    fn new() -> Self {
        Self {
            state: Mutex::new(LicenseChangeState::default()),
        }
    }

    fn current_rev(&self) -> u64 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).rev
    }

    fn notify(&self) -> u64 {
        let (rev, wakers) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.rev = state.rev.wrapping_add(1);
            let wakers: Vec<Waker> = state.wakers.drain(..).collect();
            (state.rev, wakers)
        };
        for waker in wakers {
            waker.wake();
        }
        rev
    }
}

static CHANGE_SIGNAL: OnceLock<LicenseChangeSignal> = OnceLock::new();

fn change_signal() -> &'static LicenseChangeSignal {
    CHANGE_SIGNAL.get_or_init(LicenseChangeSignal::new)
}

fn notify_change() {
    change_signal().notify();
}

/// Current monotonic revision of license state changes.
pub fn change_rev() -> u64 {
    change_signal().current_rev()
}

pub struct NextLicenseChangeFuture {
    last_rev: u64,
}

impl Future for NextLicenseChangeFuture {
    type Output = u64;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut state = change_signal()
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if state.rev != self.last_rev {
            return Poll::Ready(state.rev);
        }
        if !state.wakers.iter().any(|w| w.will_wake(cx.waker())) {
            state.wakers.push(cx.waker().clone());
        }
        Poll::Pending
    }
}

/// Resolve when license state changes past `last_rev`, returning the new revision.
pub fn next_change(last_rev: u64) -> NextLicenseChangeFuture {
    NextLicenseChangeFuture { last_rev }
}

#[derive(Clone, Debug, Default)]
struct PersistedState {
    started_at: i64,
    high_water: i64,
    server_anchored: bool,
    prompt_dismissed: bool,
    license_key: Option<String>,
    activation_id: Option<String>,
    activations_used: u32,
    activations_limit: u32,
    license_verified_at: i64,
    tampered: bool,
}

struct RuntimeLicense {
    state: PersistedState,
    boot_instant: Instant,
    boot_effective_now: i64,
    clock_tampered: bool,
    reconciled: bool,
    deactivated_before_reconcile: bool,
}

impl RuntimeLicense {
    fn new_pending() -> Self {
        let now = unix_now();
        Self {
            state: PersistedState {
                started_at: now,
                high_water: now,
                server_anchored: false,
                prompt_dismissed: false,
                license_key: None,
                activation_id: None,
                activations_used: 0,
                activations_limit: 0,
                license_verified_at: 0,
                tampered: false,
            },
            boot_instant: Instant::now(),
            boot_effective_now: now,
            clock_tampered: false,
            reconciled: false,
            deactivated_before_reconcile: false,
        }
    }
}

static RUNTIME: OnceLock<Mutex<RuntimeLicense>> = OnceLock::new();
static MACHINE_ID: OnceLock<String> = OnceLock::new();
static INIT_STARTED: AtomicBool = AtomicBool::new(false);
static RECONCILED: AtomicBool = AtomicBool::new(false);
static FAST_UNLOCKED: AtomicBool = AtomicBool::new(true);
static FAST_EXPIRES_AT: AtomicI64 = AtomicI64::new(i64::MAX);
static FAST_LICENSED: AtomicBool = AtomicBool::new(false);

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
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

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let bytes = s.as_bytes();
    if bytes.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        let hi = (chunk[0] as char).to_digit(16)?;
        let lo = (chunk[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

fn sha256_bytes(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for p in parts {
        hasher.update(p);
    }
    hasher.finalize().into()
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha256_bytes(&[key]);
        k_block[..32].copy_from_slice(&hashed);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }
    let inner = sha256_bytes(&[&ipad, msg]);
    sha256_bytes(&[&opad, &inner])
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn xor_stream(key: &[u8; 32], nonce: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut counter: u32 = 0;
    for chunk in data.chunks(32) {
        let ctr = counter.to_le_bytes();
        let pad = sha256_bytes(&[key, nonce, &ctr]);
        for (i, &b) in chunk.iter().enumerate() {
            out.push(b ^ pad[i]);
        }
        counter = counter.wrapping_add(1);
    }
    out
}

pub fn machine_id() -> &'static str {
    MACHINE_ID.get_or_init(|| {
        let mut raw = String::from("komma:hw:v1:");

        #[cfg(target_os = "windows")]
        {
            if let Some(guid) = read_windows_machine_guid() {
                raw.push_str(&guid);
            }
            if let Ok(name) = std::env::var("COMPUTERNAME") {
                raw.push(':');
                raw.push_str(&name);
            }
        }

        #[cfg(target_os = "macos")]
        {
            if let Some(uuid) = read_macos_platform_uuid() {
                raw.push_str(&uuid);
            }
        }

        #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
        {
            if let Ok(id) = fs::read_to_string("/etc/machine-id") {
                raw.push_str(id.trim());
            }
        }

        if let Some(home) = dirs::home_dir() {
            raw.push(':');
            raw.push_str(&home.to_string_lossy());
        }

        hex_encode(&sha256_bytes(&[raw.as_bytes()]))
    })
}

fn resolve_device_label(
    os_host: Option<&str>,
    computername: Option<&str>,
    hostname_env: Option<&str>,
    os: &str,
) -> String {
    let host = os_host
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| computername.map(str::trim).filter(|s| !s.is_empty()))
        .or_else(|| hostname_env.map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("Komma Desktop");
    format!("{host} ({os})")
}

fn device_label() -> String {
    let os_host = hostname::get()
        .ok()
        .map(|h| h.to_string_lossy().into_owned());
    let computername = std::env::var("COMPUTERNAME").ok();
    let hostname_env = std::env::var("HOSTNAME").ok();
    let os = if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(target_os = "windows") {
        "Windows"
    } else {
        "Desktop"
    };
    resolve_device_label(
        os_host.as_deref(),
        computername.as_deref(),
        hostname_env.as_deref(),
        os,
    )
}

#[cfg(target_os = "windows")]
fn read_windows_machine_guid() -> Option<String> {
    let out = Command::new("reg")
        .args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Cryptography",
            "/v",
            "MachineGuid",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        if line.contains("MachineGuid") {
            if let Some(val) = line.split_whitespace().last() {
                return Some(val.trim().to_string());
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn read_macos_platform_uuid() -> Option<String> {
    let out = Command::new("ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        if line.contains("IOPlatformUUID") {
            let parts: Vec<&str> = line.split('"').collect();
            if parts.len() >= 4 {
                return Some(parts[3].trim().to_string());
            }
        }
    }
    None
}

fn derive_anchor_keys() -> ([u8; 32], [u8; 32]) {
    let mid = machine_id().as_bytes();
    let enc_key = sha256_bytes(&[b"komma:enc:v1:", mid, b":97567633-8b51-41a5-9259-55a928d0a294"]);
    let mac_key = sha256_bytes(&[b"komma:mac:v1:", mid, b":97567633-8b51-41a5-9259-55a928d0a294"]);
    (enc_key, mac_key)
}

fn encode_state_blob(state: &PersistedState) -> String {
    let mut plain = String::new();
    plain.push_str(&format!("started_at={}\n", state.started_at));
    plain.push_str(&format!("high_water={}\n", state.high_water));
    plain.push_str(&format!("server_anchored={}\n", if state.server_anchored { 1 } else { 0 }));
    plain.push_str(&format!("prompt_dismissed={}\n", if state.prompt_dismissed { 1 } else { 0 }));
    plain.push_str(&format!("license_verified_at={}\n", state.license_verified_at));
    plain.push_str(&format!("activations_used={}\n", state.activations_used));
    plain.push_str(&format!("activations_limit={}\n", state.activations_limit));
    plain.push_str(&format!("tampered={}\n", if state.tampered { 1 } else { 0 }));
    if let Some(ref k) = state.license_key {
        plain.push_str(&format!("license_key={}\n", k.trim()));
    }
    if let Some(ref a) = state.activation_id {
        plain.push_str(&format!("activation_id={}\n", a.trim()));
    }

    let (enc_key, mac_key) = derive_anchor_keys();
    let nonce_hash = sha256_bytes(&[
        &state.started_at.to_le_bytes(),
        &state.high_water.to_le_bytes(),
        plain.as_bytes(),
    ]);
    let mut nonce = [0u8; 16];
    nonce.copy_from_slice(&nonce_hash[..16]);

    let ct = xor_stream(&enc_key, &nonce, plain.as_bytes());
    let mut mac_input = Vec::with_capacity(16 + ct.len());
    mac_input.extend_from_slice(&nonce);
    mac_input.extend_from_slice(&ct);
    let mac = hmac_sha256(&mac_key, &mac_input);

    format!(
        "{}{}:{}:{}",
        STATE_MAGIC_PREFIX,
        hex_encode(&nonce),
        hex_encode(&ct),
        hex_encode(&mac)
    )
}

fn decode_state_blob(raw: &str) -> Result<PersistedState, ()> {
    let trimmed = raw.trim();
    let body = trimmed.strip_prefix(STATE_MAGIC_PREFIX).ok_or(())?;
    let mut parts = body.split(':');
    let nonce_hex = parts.next().ok_or(())?;
    let ct_hex = parts.next().ok_or(())?;
    let mac_hex = parts.next().ok_or(())?;
    if parts.next().is_some() {
        return Err(());
    }

    let nonce_vec = hex_decode(nonce_hex).ok_or(())?;
    let ct = hex_decode(ct_hex).ok_or(())?;
    let mac = hex_decode(mac_hex).ok_or(())?;
    if nonce_vec.len() != 16 || mac.len() != 32 {
        return Err(());
    }
    let mut nonce = [0u8; 16];
    nonce.copy_from_slice(&nonce_vec);

    let (enc_key, mac_key) = derive_anchor_keys();
    let mut mac_input = Vec::with_capacity(16 + ct.len());
    mac_input.extend_from_slice(&nonce);
    mac_input.extend_from_slice(&ct);
    let expected_mac = hmac_sha256(&mac_key, &mac_input);
    if !constant_time_eq(&mac, &expected_mac) {
        return Err(());
    }

    let plain_bytes = xor_stream(&enc_key, &nonce, &ct);
    let plain = String::from_utf8(plain_bytes).map_err(|_| ())?;

    let mut st = PersistedState::default();
    for line in plain.lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k {
                "started_at" => st.started_at = v.parse().unwrap_or(0),
                "high_water" => st.high_water = v.parse().unwrap_or(0),
                "server_anchored" => st.server_anchored = v == "1",
                "prompt_dismissed" => st.prompt_dismissed = v == "1",
                "license_verified_at" => st.license_verified_at = v.parse().unwrap_or(0),
                "activations_used" => st.activations_used = v.parse().unwrap_or(0),
                "activations_limit" => st.activations_limit = v.parse().unwrap_or(0),
                "tampered" => st.tampered = v == "1",
                "license_key" if !v.trim().is_empty() => st.license_key = Some(v.trim().to_string()),
                "activation_id" if !v.trim().is_empty() => st.activation_id = Some(v.trim().to_string()),
                _ => {}
            }
        }
    }
    if st.started_at <= 0 {
        return Err(());
    }
    Ok(st)
}

fn primary_anchor_path() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("komma").join(".license_state"))
}

fn secondary_anchor_path() -> Option<PathBuf> {
    dirs::data_local_dir()
        .or_else(dirs::config_dir)
        .map(|d| d.join(".komma_hw_anchor"))
}

fn read_os_anchor() -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        let out = Command::new("reg")
            .args(["query", WIN_ANCHOR_REG_KEY, "/v", WIN_ANCHOR_REG_VAL])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            if line.contains(WIN_ANCHOR_REG_VAL) {
                if let Some(val) = line.split_whitespace().last() {
                    let v = val.trim();
                    if !v.is_empty() {
                        return Some(v.to_string());
                    }
                }
            }
        }
        None
    }

    #[cfg(target_os = "macos")]
    {
        let out = Command::new("security")
            .args([
                "find-generic-password",
                "-s",
                "so.komma.desktop.anchor",
                "-a",
                "state",
                "-w",
            ])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if text.is_empty() { None } else { Some(text) }
    }

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        None
    }
}

#[cfg(any(target_os = "macos", test))]
fn format_macos_security_stdin_cmd(blob: &str) -> String {
    let mut escaped = String::with_capacity(blob.len());
    for ch in blob.chars() {
        match ch {
            '\r' | '\n' => {}
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            c => escaped.push(c),
        }
    }
    format!(
        "add-generic-password -U -s \"so.komma.desktop.anchor\" -a \"state\" -w \"{escaped}\"\n"
    )
}

fn write_os_anchor(blob: &str) {
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("reg")
            .args([
                "add",
                WIN_ANCHOR_REG_KEY,
                "/v",
                WIN_ANCHOR_REG_VAL,
                "/t",
                "REG_SZ",
                "/d",
                blob,
                "/f",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }

    #[cfg(target_os = "macos")]
    {
        use std::io::Write;
        use std::process::Stdio;

        if let Ok(mut child) = Command::new("security")
            .arg("-i")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let cmd = format_macos_security_stdin_cmd(blob);
                let _ = stdin.write_all(cmd.as_bytes());
            }
            let _ = child.wait();
        }
    }

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let _ = blob;
    }
}

fn persist_file_anchors_to(blob: &str, primary: Option<&Path>, secondary: Option<&Path>) {
    if let Some(path) = primary {
        if let Some(parent) = path.parent() {
            let _ = crate::persist::ensure_private_dir(parent);
        }
        let _ = crate::persist::write_private_file(path, blob.as_bytes());
    }
    if let Some(path) = secondary {
        // Do not tighten permissions on the shared parent directory (e.g. ~/.local/share);
        // only enforce owner-only 0o600 permissions on the anchor file itself.
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = crate::persist::write_private_file(path, blob.as_bytes());
    }
}

#[cfg(all(target_os = "macos", test))]
fn persist_file_anchors(blob: &str) {
    persist_file_anchors_to(
        blob,
        primary_anchor_path().as_deref(),
        secondary_anchor_path().as_deref(),
    );
}

#[cfg(test)]
type TestPersistHook = Arc<dyn Fn(&PersistedState) + Send + Sync>;

#[cfg(test)]
static TEST_PERSIST_HOOK: OnceLock<Mutex<Option<TestPersistHook>>> = OnceLock::new();

fn persist_all_anchors_to(
    state: &PersistedState,
    primary: Option<&Path>,
    secondary: Option<&Path>,
) {
    #[cfg(test)]
    if let Some(hook) = TEST_PERSIST_HOOK
        .get()
        .and_then(|m| m.lock().unwrap_or_else(|e| e.into_inner()).clone())
    {
        hook(state);
        return;
    }
    let blob = encode_state_blob(state);
    persist_file_anchors_to(&blob, primary, secondary);
    write_os_anchor(&blob);
}

#[cfg(any(not(target_os = "macos"), test))]
#[allow(dead_code)]
fn persist_all_anchors(state: &PersistedState) {
    persist_all_anchors_to(
        state,
        primary_anchor_path().as_deref(),
        secondary_anchor_path().as_deref(),
    );
}

struct PersistRequest {
    state: PersistedState,
    primary_path: Option<PathBuf>,
    secondary_path: Option<PathBuf>,
}

#[derive(Default)]
struct PersistQueueState {
    pending: Option<PersistRequest>,
    enqueued_gen: u64,
    completed_gen: u64,
    shutdown: bool,
}

struct PersistWorker {
    inner: Arc<(Mutex<PersistQueueState>, Condvar)>,
}

impl PersistWorker {
    fn spawn_default() -> Self {
        Self::spawn_with(|req: PersistRequest| {
            persist_all_anchors_to(
                &req.state,
                req.primary_path.as_deref(),
                req.secondary_path.as_deref(),
            );
        })
    }

    fn spawn_with<F>(persist_fn: F) -> Self
    where
        F: Fn(PersistRequest) + Send + 'static,
    {
        let inner = Arc::new((Mutex::new(PersistQueueState::default()), Condvar::new()));
        let worker_inner = Arc::clone(&inner);
        let _ = std::thread::Builder::new()
            .name("komma-license-persist".to_string())
            .spawn(move || {
                loop {
                    let (req, target_gen) = {
                        let (lock, cv) = &*worker_inner;
                        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
                        while q.pending.is_none() && !q.shutdown {
                            q = cv.wait(q).unwrap_or_else(|e| e.into_inner());
                        }
                        if let Some(req) = q.pending.take() {
                            (req, q.enqueued_gen)
                        } else {
                            break;
                        }
                    };

                    // Run encoding, file I/O, and OS subprocesses completely outside locks.
                    persist_fn(req);

                    let (lock, cv) = &*worker_inner;
                    let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
                    if target_gen > q.completed_gen {
                        q.completed_gen = target_gen;
                    }
                    cv.notify_all();
                }
            });
        Self { inner }
    }

    fn enqueue(&self, req: PersistRequest) {
        let (lock, cv) = &*self.inner;
        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
        q.enqueued_gen = q.enqueued_gen.wrapping_add(1);
        q.pending = Some(req);
        cv.notify_all();
    }

    fn flush(&self, timeout: Duration) -> bool {
        let (lock, cv) = &*self.inner;
        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
        let target = q.enqueued_gen;
        if q.completed_gen >= target {
            return true;
        }
        let deadline = Instant::now() + timeout;
        while q.completed_gen < target {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (guard, wait_res) = cv
                .wait_timeout(q, remaining)
                .unwrap_or_else(|e| e.into_inner());
            q = guard;
            if wait_res.timed_out() && q.completed_gen < target {
                return false;
            }
        }
        true
    }

    #[cfg(test)]
    fn shutdown(&self) {
        let (lock, cv) = &*self.inner;
        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
        q.shutdown = true;
        cv.notify_all();
    }
}

static PERSIST_WORKER: OnceLock<PersistWorker> = OnceLock::new();

fn persist_worker() -> &'static PersistWorker {
    PERSIST_WORKER.get_or_init(PersistWorker::spawn_default)
}

/// Non-blocking enqueue to the single dedicated persistence worker.
/// Callers MUST release `RUNTIME` before invoking this function.
fn enqueue_persist(state: PersistedState) {
    let req = PersistRequest {
        state,
        primary_path: primary_anchor_path(),
        secondary_path: secondary_anchor_path(),
    };
    persist_worker().enqueue(req);
}

#[derive(Default)]
struct ReconcileGateState {
    started: bool,
    done: bool,
}

struct ReconcileGate {
    state: Mutex<ReconcileGateState>,
    cv: Condvar,
}

impl ReconcileGate {
    fn new() -> Self {
        Self {
            state: Mutex::new(ReconcileGateState::default()),
            cv: Condvar::new(),
        }
    }

    fn mark_started(&self) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        g.started = true;
    }

    fn mark_done(&self) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        g.done = true;
        self.cv.notify_all();
    }

    fn wait_if_started(&self, deadline: Instant) -> bool {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !g.started || g.done {
            return true;
        }
        while !g.done {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (guard, wait_res) = self
                .cv
                .wait_timeout(g, remaining)
                .unwrap_or_else(|e| e.into_inner());
            g = guard;
            if wait_res.timed_out() && !g.done {
                return false;
            }
        }
        true
    }
}

static RECONCILE_GATE: OnceLock<ReconcileGate> = OnceLock::new();

fn reconcile_gate() -> &'static ReconcileGate {
    RECONCILE_GATE.get_or_init(ReconcileGate::new)
}

fn should_enqueue_persist(rt: &RuntimeLicense) -> bool {
    // If background startup reconciliation is currently in flight, defer writing to disk until
    // reconciliation finishes reading existing anchors and merges any early in-memory mutations.
    rt.reconciled || !INIT_STARTED.load(Ordering::Acquire)
}

/// Wait up to `timeout` for any in-flight startup reconciliation and queued anchor persistence
/// to complete. Never acquires `RUNTIME`. Returns `true` if all pending work finished.
pub fn flush_pending_persist(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    if let Some(gate) = RECONCILE_GATE.get() {
        if !gate.wait_if_started(deadline) {
            return false;
        }
    }
    let Some(worker) = PERSIST_WORKER.get() else {
        return true;
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    worker.flush(remaining)
}

fn harden_existing_file_anchors() {
    if let Some(p) = primary_anchor_path() {
        if let Some(parent) = p.parent() {
            if parent.exists() {
                crate::persist::harden_dir_permissions(parent);
            }
        }
        if p.exists() {
            crate::persist::harden_file_permissions(&p);
        }
    }
    if let Some(p) = secondary_anchor_path() {
        if p.exists() {
            crate::persist::harden_file_permissions(&p);
        }
    }
}

#[cfg(test)]
type TestReadAnchorsHook = Arc<dyn Fn() -> (Option<PersistedState>, bool) + Send + Sync>;

#[cfg(test)]
static TEST_READ_ANCHORS_HOOK: OnceLock<Mutex<Option<TestReadAnchorsHook>>> = OnceLock::new();

fn read_anchors_from_storage() -> (Option<PersistedState>, bool) {
    #[cfg(test)]
    if let Some(hook) = TEST_READ_ANCHORS_HOOK
        .get()
        .and_then(|m| m.lock().unwrap_or_else(|e| e.into_inner()).clone())
    {
        return hook();
    }
    harden_existing_file_anchors();
    let mut raw_blobs: Vec<String> = Vec::new();
    if let Some(p) = primary_anchor_path() {
        if let Ok(s) = fs::read_to_string(p) {
            if !s.trim().is_empty() {
                raw_blobs.push(s);
            }
        }
    }
    if let Some(p) = secondary_anchor_path() {
        if let Ok(s) = fs::read_to_string(p) {
            if !s.trim().is_empty() {
                raw_blobs.push(s);
            }
        }
    }
    if let Some(s) = read_os_anchor() {
        raw_blobs.push(s);
    }

    let mut valid_states: Vec<PersistedState> = Vec::new();
    let mut saw_corrupt = false;
    for blob in &raw_blobs {
        match decode_state_blob(blob) {
            Ok(st) => valid_states.push(st),
            Err(()) => saw_corrupt = true,
        }
    }

    if valid_states.is_empty() {
        return (None, saw_corrupt);
    }

    let mut acc = valid_states[0].clone();
    for st in &valid_states[1..] {
        if st.started_at > 0 && (acc.started_at == 0 || st.started_at < acc.started_at) {
            acc.started_at = st.started_at;
        }
        if st.high_water > acc.high_water {
            acc.high_water = st.high_water;
        }
        acc.server_anchored |= st.server_anchored;
        acc.prompt_dismissed |= st.prompt_dismissed;
        acc.tampered |= st.tampered;
        if st.license_key.is_some() && st.license_verified_at >= acc.license_verified_at {
            acc.license_key = st.license_key.clone();
            acc.activation_id = st.activation_id.clone();
            acc.activations_used = st.activations_used;
            acc.activations_limit = st.activations_limit;
            acc.license_verified_at = st.license_verified_at;
        }
    }
    if saw_corrupt {
        acc.tampered = true;
    }
    (Some(acc), saw_corrupt)
}

fn merge_reconciled_state(
    disk: Option<PersistedState>,
    saw_corrupt: bool,
    current: &PersistedState,
    deactivated_before_reconcile: bool,
    now: i64,
) -> (PersistedState, bool, i64) {
    let mut merged = match disk {
        None => {
            let mut acc = current.clone();
            if acc.started_at <= 0 {
                acc.started_at = now;
            }
            if acc.high_water <= 0 {
                acc.high_water = now;
            }
            if saw_corrupt {
                acc.tampered = true;
            }
            acc
        }
        Some(d) => {
            let mut acc = d;
            if current.started_at > 0
                && (acc.started_at <= 0 || current.started_at < acc.started_at)
            {
                acc.started_at = current.started_at;
            }
            if current.high_water > acc.high_water {
                acc.high_water = current.high_water;
            }
            acc.server_anchored |= current.server_anchored;
            acc.prompt_dismissed |= current.prompt_dismissed;
            acc.tampered |= current.tampered | saw_corrupt;

            if current.license_key.is_some()
                && current.license_verified_at >= acc.license_verified_at
            {
                acc.license_key = current.license_key.clone();
                acc.activation_id = current.activation_id.clone();
                acc.activations_used = current.activations_used;
                acc.activations_limit = current.activations_limit;
                acc.license_verified_at = current.license_verified_at;
                if current.license_verified_at > 0 {
                    acc.tampered = false;
                }
            } else if deactivated_before_reconcile {
                acc.license_key = None;
                acc.activation_id = None;
                acc.activations_used = 0;
                acc.activations_limit = 0;
                acc.license_verified_at = 0;
            }
            acc
        }
    };

    let clock_tampered = now + CLOCK_ROLLBACK_TOLERANCE_SECS < merged.high_water;
    let effective_now = if clock_tampered {
        merged.high_water
    } else {
        if now > merged.high_water {
            merged.high_water = now;
        }
        now
    };

    (merged, clock_tampered, effective_now)
}

#[cfg(any(not(target_os = "macos"), test))]
#[allow(dead_code)]
fn load_and_reconcile() -> RuntimeLicense {
    let now = unix_now();
    let (disk, saw_corrupt) = read_anchors_from_storage();
    let empty = PersistedState {
        started_at: now,
        high_water: now,
        ..PersistedState::default()
    };
    let (merged, clock_tampered, effective_now) =
        merge_reconciled_state(disk, saw_corrupt, &empty, false, now);

    enqueue_persist(merged.clone());

    let rt = RuntimeLicense {
        state: merged,
        boot_instant: Instant::now(),
        boot_effective_now: effective_now,
        clock_tampered,
        reconciled: true,
        deactivated_before_reconcile: false,
    };
    update_fast_atomics(&rt);
    rt
}

fn reconcile_startup() {
    struct GateGuard;
    impl Drop for GateGuard {
        fn drop(&mut self) {
            reconcile_gate().mark_done();
        }
    }
    let _gate_guard = GateGuard;

    // Read anchor files and OS keychain/registry completely off-lock.
    let (disk, saw_corrupt) = read_anchors_from_storage();
    let now = unix_now();

    let to_persist = {
        let mut rt = runtime_mutex().lock().unwrap_or_else(|e| e.into_inner());
        let (merged, clock_tampered, effective_now) = merge_reconciled_state(
            disk,
            saw_corrupt,
            &rt.state,
            rt.deactivated_before_reconcile,
            now,
        );
        rt.state = merged;
        rt.boot_instant = Instant::now();
        rt.boot_effective_now = effective_now;
        rt.clock_tampered = clock_tampered;
        rt.reconciled = true;
        rt.deactivated_before_reconcile = false;
        RECONCILED.store(true, Ordering::Release);
        update_fast_atomics(&rt);
        rt.state.clone()
    };

    enqueue_persist(to_persist);
    notify_change();
}

fn runtime_mutex() -> &'static Mutex<RuntimeLicense> {
    RUNTIME.get_or_init(|| {
        let rt = RuntimeLicense::new_pending();
        update_fast_atomics(&rt);
        Mutex::new(rt)
    })
}

fn effective_now_for(rt: &RuntimeLicense) -> i64 {
    let mono_elapsed = rt.boot_instant.elapsed().as_secs() as i64;
    let mono_now = rt.boot_effective_now.saturating_add(mono_elapsed);
    let wall_now = unix_now();
    wall_now.max(mono_now).max(rt.state.high_water)
}

fn update_fast_atomics(rt: &RuntimeLicense) {
    let licensed = rt.state.license_key.is_some() && rt.state.activation_id.is_some();
    FAST_LICENSED.store(licensed, Ordering::SeqCst);
    if licensed {
        FAST_EXPIRES_AT.store(i64::MAX, Ordering::SeqCst);
        FAST_UNLOCKED.store(true, Ordering::SeqCst);
        return;
    }
    if rt.state.tampered {
        FAST_EXPIRES_AT.store(0, Ordering::SeqCst);
        FAST_UNLOCKED.store(false, Ordering::SeqCst);
        return;
    }
    let expires_at = rt.state.started_at.saturating_add(TRIAL_DURATION_SECS);
    let now = effective_now_for(rt);
    FAST_EXPIRES_AT.store(expires_at, Ordering::SeqCst);
    FAST_UNLOCKED.store(now < expires_at, Ordering::SeqCst);
}

#[cfg(test)]
static TEST_SKIP_NETWORK_IN_INIT: AtomicBool = AtomicBool::new(false);

/// Initialize the license & trial subsystem and kick off background anchor reconciliation,
/// server-side trial anchoring, and silent license validation.
pub fn init() {
    let _ = runtime_mutex();
    if INIT_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    reconcile_gate().mark_started();
    let _ = std::thread::Builder::new()
        .name("komma-license-init".to_string())
        .spawn(|| {
            reconcile_startup();
            #[cfg(test)]
            if TEST_SKIP_NETWORK_IN_INIT.load(Ordering::Acquire) {
                return;
            }
            sync_with_server_blocking();
            validate_existing_license_blocking();
        });
}

/// Returns `true` once background startup anchor reconciliation has completed.
pub fn is_reconciled() -> bool {
    RECONCILED.load(Ordering::Acquire)
}

/// Fast, lock-free check used by recording, voice typing, shortcuts, and tray handlers.
pub fn is_unlocked() -> bool {
    let _ = runtime_mutex();
    if FAST_LICENSED.load(Ordering::SeqCst) {
        return true;
    }
    if !FAST_UNLOCKED.load(Ordering::SeqCst) {
        return false;
    }
    let exp = FAST_EXPIRES_AT.load(Ordering::SeqCst);
    if unix_now() >= exp {
        FAST_UNLOCKED.store(false, Ordering::SeqCst);
        return false;
    }
    true
}

pub fn format_countdown_short(remaining_secs: i64) -> String {
    if remaining_secs <= 0 {
        return "Trial ended".to_string();
    }
    let days = remaining_secs / 86_400;
    let hours = (remaining_secs % 86_400) / 3_600;
    let mins = (remaining_secs % 3_600) / 60;
    let secs = remaining_secs % 60;
    if days > 0 {
        format!("{days}d {hours}h left")
    } else if hours > 0 {
        format!("{hours}h {mins}m left")
    } else if mins > 0 {
        format!("{mins}m {secs:02}s left")
    } else {
        format!("{secs}s left")
    }
}

pub fn format_countdown_detailed(remaining_secs: i64) -> String {
    if remaining_secs <= 0 {
        return "Your 7-day free trial has ended.".to_string();
    }
    let days = remaining_secs / 86_400;
    let hours = (remaining_secs % 86_400) / 3_600;
    let mins = (remaining_secs % 3_600) / 60;
    if days > 0 {
        format!(
            "{days} {} and {hours} {} remaining in your free trial",
            if days == 1 { "day" } else { "days" },
            if hours == 1 { "hour" } else { "hours" }
        )
    } else if hours > 0 {
        format!(
            "{hours} {} and {mins} {} remaining in your free trial",
            if hours == 1 { "hour" } else { "hours" },
            if mins == 1 { "minute" } else { "minutes" }
        )
    } else {
        format!(
            "{mins} {} remaining in your free trial",
            if mins == 1 { "minute" } else { "minutes" }
        )
    }
}

fn mask_license_key(key: &str) -> String {
    let trimmed = key.trim();
    if trimmed.len() <= 12 {
        return trimmed.to_string();
    }
    let prefix = if trimmed.starts_with("KOMMA-") {
        "KOMMA-"
    } else {
        &trimmed[..6]
    };
    let suffix = &trimmed[trimmed.len() - 4..];
    format!("{prefix}••••-••••-{suffix}")
}

pub fn snapshot() -> LicenseSnapshot {
    let mut rt = runtime_mutex().lock().unwrap_or_else(|e| e.into_inner());
    let now = effective_now_for(&rt);
    if now > rt.state.high_water {
        rt.state.high_water = now;
    }
    update_fast_atomics(&rt);

    let licensed = rt.state.license_key.is_some() && rt.state.activation_id.is_some();
    if licensed {
        let limit = if rt.state.activations_limit > 0 {
            rt.state.activations_limit
        } else {
            2
        };
        let used = if rt.state.activations_used > 0 {
            rt.state.activations_used
        } else {
            1
        }
        .min(limit);
        return LicenseSnapshot {
            status: LicenseStatus::Licensed,
            show_initial_prompt: false,
            masked_key: rt.state.license_key.as_deref().map(mask_license_key),
            activation_id: rt.state.activation_id.clone(),
            activations_used: used,
            activations_limit: limit,
            clock_tampered: false,
            countdown_short: "Licensed".to_string(),
            countdown_detailed: "Komma is activated on this computer.".to_string(),
        };
    }

    if rt.state.tampered {
        return LicenseSnapshot {
            status: LicenseStatus::Expired,
            show_initial_prompt: false,
            masked_key: None,
            activation_id: None,
            activations_used: 0,
            activations_limit: 0,
            clock_tampered: true,
            countdown_short: "License required".to_string(),
            countdown_detailed: "Trial verification failed. Enter a license key to unlock Komma."
                .to_string(),
        };
    }

    let expires_at = rt.state.started_at.saturating_add(TRIAL_DURATION_SECS);
    let remaining = expires_at.saturating_sub(now);
    if remaining <= 0 {
        LicenseSnapshot {
            status: LicenseStatus::Expired,
            show_initial_prompt: false,
            masked_key: None,
            activation_id: None,
            activations_used: 0,
            activations_limit: 0,
            clock_tampered: rt.clock_tampered,
            countdown_short: "Trial ended".to_string(),
            countdown_detailed: "Your 7-day free trial has ended.".to_string(),
        }
    } else {
        LicenseSnapshot {
            status: LicenseStatus::Trial {
                remaining_secs: remaining,
            },
            show_initial_prompt: rt.reconciled && !rt.state.prompt_dismissed,
            masked_key: None,
            activation_id: None,
            activations_used: 0,
            activations_limit: 0,
            clock_tampered: rt.clock_tampered,
            countdown_short: format_countdown_short(remaining),
            countdown_detailed: format_countdown_detailed(remaining),
        }
    }
}

/// Dismiss the initial "Have a license key?" onboarding prompt and continue the 7-day trial.
pub fn dismiss_initial_prompt() {
    let to_persist = {
        let mut rt = runtime_mutex().lock().unwrap_or_else(|e| e.into_inner());
        rt.state.prompt_dismissed = true;
        update_fast_atomics(&rt);
        should_enqueue_persist(&rt).then(|| rt.state.clone())
    };
    if let Some(state) = to_persist {
        enqueue_persist(state);
    }
    notify_change();
}

/// Periodically persist the high-water clock mark so clock rollbacks across restarts are caught.
pub fn touch_high_water() {
    let to_persist = {
        let mut rt = runtime_mutex().lock().unwrap_or_else(|e| e.into_inner());
        let now = effective_now_for(&rt);
        let persisted = if now > rt.state.high_water.saturating_add(60) {
            rt.state.high_water = now;
            should_enqueue_persist(&rt).then(|| rt.state.clone())
        } else {
            None
        };
        update_fast_atomics(&rt);
        persisted
    };
    if let Some(state) = to_persist {
        enqueue_persist(state);
    }
}

pub fn open_checkout_url() {
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("cmd")
            .args(["/C", "start", "", KOMMA_CHECKOUT_URL])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(KOMMA_CHECKOUT_URL).spawn();
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let _ = Command::new("xdg-open").arg(KOMMA_CHECKOUT_URL).spawn();
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn extract_json_string(body: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let idx = body.find(&needle)?;
    let rest = &body[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after_colon = rest[colon + 1..].trim_start();
    if !after_colon.starts_with('"') {
        return None;
    }
    let mut out = String::new();
    let mut chars = after_colon[1..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => {
                if let Some(esc) = chars.next() {
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        other => out.push(other),
                    }
                }
            }
            other => out.push(other),
        }
    }
    None
}

fn extract_json_i64(body: &str, key: &str) -> Option<i64> {
    let needle = format!("\"{key}\"");
    let idx = body.find(&needle)?;
    let rest = &body[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after_colon = rest[colon + 1..].trim_start();
    let end = after_colon
        .find(|c: char| !c.is_ascii_digit() && c != '-')
        .unwrap_or(after_colon.len());
    after_colon[..end].parse::<i64>().ok()
}

fn count_json_array_objects(body: &str, key: &str) -> Option<u32> {
    let needle = format!("\"{key}\"");
    let idx = body.find(&needle)?;
    let rest = &body[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after_colon = rest[colon + 1..].trim_start();
    if !after_colon.starts_with('[') {
        return None;
    }
    let mut depth = 0i32;
    let mut in_str = false;
    let mut escape = false;
    let mut count = 0u32;
    for ch in after_colon[1..].chars() {
        if in_str {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => {
                if depth == 0 {
                    count = count.saturating_add(1);
                }
                depth += 1;
            }
            '}' => depth -= 1,
            ']' if depth == 0 => return Some(count),
            _ => {}
        }
    }
    None
}

fn parse_polar_activation_counts(body: &str, fallback_used: u32) -> (u32, u32) {
    let limit = extract_json_i64(body, "limit_activations")
        .filter(|&n| n > 0)
        .map(|n| n as u32)
        .unwrap_or(2);
    let used = count_json_array_objects(body, "activations")
        .filter(|&n| n > 0)
        .unwrap_or(fallback_used.max(1))
        .min(limit);
    (used, limit)
}

fn sync_with_server_blocking() {
    let payload = format!(r#"{{"machine_id":"{}"}}"#, json_escape(machine_id()));
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(8)))
        .build()
        .new_agent();

    let Ok(mut resp) = agent
        .post(KOMMA_TRIAL_API)
        .header("Content-Type", "application/json")
        .send(payload.as_bytes())
    else {
        return;
    };

    let Ok(body) = resp.body_mut().read_to_string() else {
        return;
    };

    let Some(server_started) = extract_json_i64(&body, "started_at") else {
        return;
    };
    let server_now = extract_json_i64(&body, "server_now").unwrap_or_else(unix_now);
    if server_started <= 0 {
        return;
    }

    let to_persist = {
        let mut rt = runtime_mutex().lock().unwrap_or_else(|e| e.into_inner());
        if server_started < rt.state.started_at || rt.state.started_at <= 0 {
            rt.state.started_at = server_started;
        }
        if server_now > rt.state.high_water {
            rt.state.high_water = server_now;
        }
        rt.state.server_anchored = true;
        // If the user previously failed local tamper checks, a clean server sync still respects earliest start.
        update_fast_atomics(&rt);
        should_enqueue_persist(&rt).then(|| rt.state.clone())
    };
    if let Some(state) = to_persist {
        enqueue_persist(state);
    }
    notify_change();
}

fn validate_existing_license_blocking() {
    let (key, activation_id) = {
        let rt = runtime_mutex().lock().unwrap_or_else(|e| e.into_inner());
        match (&rt.state.license_key, &rt.state.activation_id) {
            (Some(k), Some(a)) => (k.clone(), a.clone()),
            _ => return,
        }
    };

    let payload = format!(
        r#"{{"key":"{}","organization_id":"{}","activation_id":"{}"}}"#,
        json_escape(&key),
        POLAR_ORGANIZATION_ID,
        json_escape(&activation_id)
    );
    let url = format!("{POLAR_API_BASE}/validate");
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .http_status_as_error(false)
        .build()
        .new_agent();

    let Ok(mut resp) = agent
        .post(&url)
        .header("Content-Type", "application/json")
        .send(payload.as_bytes())
    else {
        // Offline: keep locally verified license active.
        return;
    };

    let status_code = resp.status().as_u16();
    let body = resp.body_mut().read_to_string().unwrap_or_default();

    if status_code == 200 {
        let status = extract_json_string(&body, "status").unwrap_or_default();
        if status == "revoked" || status == "disabled" {
            let to_persist = {
                let mut rt = runtime_mutex().lock().unwrap_or_else(|e| e.into_inner());
                rt.state.license_key = None;
                rt.state.activation_id = None;
                rt.state.activations_used = 0;
                rt.state.activations_limit = 0;
                update_fast_atomics(&rt);
                should_enqueue_persist(&rt).then(|| rt.state.clone())
            };
            if let Some(state) = to_persist {
                enqueue_persist(state);
            }
            notify_change();
        } else {
            let to_persist = {
                let mut rt = runtime_mutex().lock().unwrap_or_else(|e| e.into_inner());
                let (used, limit) =
                    parse_polar_activation_counts(&body, rt.state.activations_used.max(1));
                rt.state.activations_used = used;
                rt.state.activations_limit = limit;
                rt.state.license_verified_at = unix_now();
                update_fast_atomics(&rt);
                should_enqueue_persist(&rt).then(|| rt.state.clone())
            };
            if let Some(state) = to_persist {
                enqueue_persist(state);
            }
            notify_change();
        }
    } else if status_code == 404 || status_code == 403 {
        // Activation no longer exists or key was revoked on Polar.
        let to_persist = {
            let mut rt = runtime_mutex().lock().unwrap_or_else(|e| e.into_inner());
            rt.state.license_key = None;
            rt.state.activation_id = None;
            rt.state.activations_used = 0;
            rt.state.activations_limit = 0;
            update_fast_atomics(&rt);
            should_enqueue_persist(&rt).then(|| rt.state.clone())
        };
        if let Some(state) = to_persist {
            enqueue_persist(state);
        }
        notify_change();
    }
}

/// Activate a Polar.sh license key on this computer (counts toward the 2-device limit).
pub fn activate_license_key(raw_key: &str) -> Result<LicenseSnapshot, String> {
    let key = raw_key.trim();
    if key.len() < 8 {
        return Err("Enter a valid Komma license key.".to_string());
    }

    let payload = format!(
        r#"{{"key":"{}","organization_id":"{}","label":"{}","meta":{{"machine_id":"{}"}}}}"#,
        json_escape(key),
        POLAR_ORGANIZATION_ID,
        json_escape(&device_label()),
        json_escape(machine_id())
    );

    let url = format!("{POLAR_API_BASE}/activate");
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .build()
        .new_agent();

    let mut resp = agent
        .post(&url)
        .header("Content-Type", "application/json")
        .send(payload.as_bytes())
        .map_err(|_| "Could not reach Polar. Check your internet connection and try again.".to_string())?;

    let status_code = resp.status().as_u16();
    let body = resp.body_mut().read_to_string().unwrap_or_default();

    if status_code == 200 || status_code == 201 {
        let activation_id = extract_json_string(&body, "id")
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Unexpected response from Polar activation server.".to_string())?;

        let (used, limit) = parse_polar_activation_counts(&body, 1);
        let now = unix_now();
        let to_persist = {
            let mut rt = runtime_mutex().lock().unwrap_or_else(|e| e.into_inner());
            rt.state.license_key = Some(key.to_string());
            rt.state.activation_id = Some(activation_id);
            rt.state.activations_used = used;
            rt.state.activations_limit = limit;
            rt.state.license_verified_at = now;
            rt.state.tampered = false;
            rt.state.prompt_dismissed = true;
            rt.deactivated_before_reconcile = false;
            update_fast_atomics(&rt);
            should_enqueue_persist(&rt).then(|| rt.state.clone())
        };
        if let Some(state) = to_persist {
            enqueue_persist(state);
        }
        notify_change();
        return Ok(snapshot());
    }

    if let Some(detail) = extract_json_string(&body, "detail") {
        let lower = detail.to_ascii_lowercase();
        if lower.contains("limit") {
            return Err(
                "This license key is already active on 2 computers. Deactivate an old computer in Settings > Billing first."
                    .to_string(),
            );
        }
        return Err(detail);
    }

    match status_code {
        404 => Err("License key not found. Double-check the key from your Polar email.".to_string()),
        403 => Err("This license key is disabled or has reached its activation limit.".to_string()),
        422 => Err("Invalid license key format.".to_string()),
        _ => Err(format!("Polar rejected activation (HTTP {status_code}).")),
    }
}

/// Deactivate this computer's seat in Polar so the license can be moved to another machine.
pub fn deactivate_license_key() -> Result<LicenseSnapshot, String> {
    let (key, activation_id) = {
        let rt = runtime_mutex().lock().unwrap_or_else(|e| e.into_inner());
        match (&rt.state.license_key, &rt.state.activation_id) {
            (Some(k), Some(a)) => (k.clone(), a.clone()),
            _ => return Err("No active license on this computer.".to_string()),
        }
    };

    let payload = format!(
        r#"{{"key":"{}","organization_id":"{}","activation_id":"{}"}}"#,
        json_escape(&key),
        POLAR_ORGANIZATION_ID,
        json_escape(&activation_id)
    );

    let url = format!("{POLAR_API_BASE}/deactivate");
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .build()
        .new_agent();

    let resp = agent
        .post(&url)
        .header("Content-Type", "application/json")
        .send(payload.as_bytes())
        .map_err(|_| "Could not reach Polar to deactivate this computer. Check your connection.".to_string())?;

    let status_code = resp.status().as_u16();
    if status_code == 204 || status_code == 200 || status_code == 404 {
        let to_persist = {
            let mut rt = runtime_mutex().lock().unwrap_or_else(|e| e.into_inner());
            rt.state.license_key = None;
            rt.state.activation_id = None;
            rt.state.activations_used = 0;
            rt.state.activations_limit = 0;
            rt.state.license_verified_at = 0;
            if !rt.reconciled {
                rt.deactivated_before_reconcile = true;
            }
            update_fast_atomics(&rt);
            should_enqueue_persist(&rt).then(|| rt.state.clone())
        };
        if let Some(state) = to_persist {
            enqueue_persist(state);
        }
        notify_change();
        return Ok(snapshot());
    }

    Err(format!("Failed to deactivate license (HTTP {status_code})."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn with_isolated_xdg_and_umask<F: FnOnce(&std::path::Path)>(label: &str, f: F) {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::{AtomicU64, Ordering};

        #[cfg(target_os = "macos")]
        type ModeT = u16;
        #[cfg(not(target_os = "macos"))]
        type ModeT = u32;

        unsafe extern "C" {
            fn umask(mask: ModeT) -> ModeT;
        }

        struct UmaskGuard(ModeT);
        impl Drop for UmaskGuard {
            fn drop(&mut self) {
                unsafe {
                    umask(self.0);
                }
            }
        }

        static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);
        let _guard = crate::models::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_umask = unsafe { umask(0o022) };
        let _umask_guard = UmaskGuard(prev_umask);

        let prev_xdg = std::env::var_os("XDG_DATA_HOME");
        let prev_home = std::env::var_os("HOME");
        let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_base = std::env::temp_dir().join(format!(
            "komma_license_perm_test_{}_{}_{}",
            label,
            std::process::id(),
            n
        ));
        let tmp_home = tmp_base.join("home");
        let tmp_xdg = tmp_base.join("xdg_data");
        let _ = fs::remove_dir_all(&tmp_base);
        fs::create_dir_all(&tmp_home).expect("create temp HOME");
        fs::create_dir_all(&tmp_xdg).expect("create temp XDG_DATA_HOME");
        fs::set_permissions(&tmp_xdg, fs::Permissions::from_mode(0o755))
            .expect("set temp XDG_DATA_HOME to 0755");

        // SAFETY: serialized by TEST_ENV_LOCK across all tests modifying XDG_DATA_HOME/HOME.
        unsafe {
            std::env::set_var("HOME", &tmp_home);
            std::env::set_var("XDG_DATA_HOME", &tmp_xdg);
        }

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&tmp_xdg)));

        unsafe {
            match prev_xdg {
                Some(v) => std::env::set_var("XDG_DATA_HOME", v),
                None => std::env::remove_var("XDG_DATA_HOME"),
            }
            match prev_home {
                Some(v) => std::env::set_var("HOME", v),
                None => std::env::remove_var("HOME"),
            }
        }
        let _ = fs::remove_dir_all(&tmp_base);
        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
    }

    #[cfg(unix)]
    #[test]
    fn persist_all_anchors_enforces_owner_only_permissions() {
        use std::os::unix::fs::PermissionsExt;

        with_isolated_xdg_and_umask("fresh", |xdg_root| {
            let state = PersistedState {
                started_at: 1_700_000_000,
                high_water: 1_700_000_100,
                server_anchored: true,
                prompt_dismissed: true,
                license_key: Some("KOMMA-INERT-PROOF-KEY-0001".to_string()),
                activation_id: Some("act-inert-proof-0001".to_string()),
                activations_used: 1,
                activations_limit: 2,
                license_verified_at: 1_700_000_100,
                tampered: false,
            };

            #[cfg(not(target_os = "macos"))]
            persist_all_anchors(&state);
            #[cfg(target_os = "macos")]
            persist_file_anchors(&encode_state_blob(&state));

            let primary = primary_anchor_path().expect("primary anchor path");
            let secondary = secondary_anchor_path().expect("secondary anchor path");
            let komma_dir = primary.parent().expect("komma dir");

            #[cfg(target_os = "linux")]
            {
                assert_eq!(komma_dir, xdg_root.join("komma"));
                assert_eq!(primary, xdg_root.join("komma").join(".license_state"));
                assert_eq!(secondary, xdg_root.join(".komma_hw_anchor"));
            }

            let dir_mode = fs::metadata(komma_dir)
                .expect("stat komma dir")
                .permissions()
                .mode()
                & 0o777;
            let primary_mode = fs::metadata(&primary)
                .expect("stat .license_state")
                .permissions()
                .mode()
                & 0o777;
            let secondary_mode = fs::metadata(&secondary)
                .expect("stat .komma_hw_anchor")
                .permissions()
                .mode()
                & 0o777;

            assert_eq!(
                dir_mode, 0o700,
                "komma dir should be 0700, got {dir_mode:o}"
            );
            assert_eq!(
                primary_mode, 0o600,
                ".license_state should be 0600, got {primary_mode:o}"
            );
            assert_eq!(
                secondary_mode, 0o600,
                ".komma_hw_anchor should be 0600, got {secondary_mode:o}"
            );
            assert_eq!(primary_mode & 0o077, 0);
            assert_eq!(secondary_mode & 0o077, 0);

            // Shared parent directory (XDG_DATA_HOME) must NOT have its permissions tightened.
            let xdg_mode = fs::metadata(xdg_root)
                .expect("stat XDG_DATA_HOME")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(
                xdg_mode, 0o755,
                "shared XDG_DATA_HOME should remain 0755, got {xdg_mode:o}"
            );

            // Verify persisted blobs decode back cleanly.
            let decoded_primary =
                decode_state_blob(&fs::read_to_string(&primary).expect("read primary"))
                    .expect("decode primary");
            let decoded_secondary =
                decode_state_blob(&fs::read_to_string(&secondary).expect("read secondary"))
                    .expect("decode secondary");
            assert_eq!(
                decoded_primary.license_key.as_deref(),
                Some("KOMMA-INERT-PROOF-KEY-0001")
            );
            assert_eq!(
                decoded_primary.activation_id.as_deref(),
                Some("act-inert-proof-0001")
            );
            assert_eq!(
                decoded_secondary.license_key.as_deref(),
                Some("KOMMA-INERT-PROOF-KEY-0001")
            );
        });
    }

    #[cfg(unix)]
    #[test]
    fn load_and_reconcile_tightens_existing_world_readable_anchors() {
        use std::os::unix::fs::PermissionsExt;

        with_isolated_xdg_and_umask("upgrade_tighten", |xdg_root| {
            let primary = primary_anchor_path().expect("primary anchor path");
            let secondary = secondary_anchor_path().expect("secondary anchor path");
            let komma_dir = primary.parent().expect("komma dir");

            // Simulate legacy build that created 0755 komma/ dir and 0644 anchor files.
            fs::create_dir_all(komma_dir).expect("create legacy komma dir");
            fs::set_permissions(komma_dir, fs::Permissions::from_mode(0o755))
                .expect("set legacy komma dir 0755");
            if let Some(sec_parent) = secondary.parent() {
                fs::create_dir_all(sec_parent).expect("create secondary parent");
            }

            let state = PersistedState {
                started_at: 1_700_000_000,
                high_water: 1_700_000_100,
                server_anchored: false,
                prompt_dismissed: true,
                license_key: Some("KOMMA-LEGACY-UPGRADE-KEY-0002".to_string()),
                activation_id: Some("act-legacy-0002".to_string()),
                activations_used: 1,
                activations_limit: 2,
                license_verified_at: 1_700_000_100,
                tampered: false,
            };
            let blob = encode_state_blob(&state);
            fs::write(&primary, &blob).expect("write legacy primary");
            fs::write(&secondary, &blob).expect("write legacy secondary");
            fs::set_permissions(&primary, fs::Permissions::from_mode(0o644))
                .expect("set legacy primary 0644");
            fs::set_permissions(&secondary, fs::Permissions::from_mode(0o644))
                .expect("set legacy secondary 0644");

            #[cfg(not(target_os = "macos"))]
            let _ = load_and_reconcile();
            #[cfg(target_os = "macos")]
            harden_existing_file_anchors();

            let dir_mode = fs::metadata(komma_dir)
                .expect("stat komma dir")
                .permissions()
                .mode()
                & 0o777;
            let primary_mode = fs::metadata(&primary)
                .expect("stat .license_state")
                .permissions()
                .mode()
                & 0o777;
            let secondary_mode = fs::metadata(&secondary)
                .expect("stat .komma_hw_anchor")
                .permissions()
                .mode()
                & 0o777;
            let xdg_mode = fs::metadata(xdg_root)
                .expect("stat XDG_DATA_HOME")
                .permissions()
                .mode()
                & 0o777;

            assert_eq!(dir_mode, 0o700, "komma dir should be tightened to 0700");
            assert_eq!(
                primary_mode, 0o600,
                ".license_state should be tightened to 0600"
            );
            assert_eq!(
                secondary_mode, 0o600,
                ".komma_hw_anchor should be tightened to 0600"
            );
            assert_eq!(
                xdg_mode, 0o755,
                "shared XDG_DATA_HOME should remain 0755, got {xdg_mode:o}"
            );
        });
    }

    #[test]
    fn macos_security_stdin_cmd_formats_single_line_and_escapes_special_chars() {
        let cmd = format_macos_security_stdin_cmd("km1:deadbeef:cafebabe:01234567");
        assert_eq!(
            cmd,
            "add-generic-password -U -s \"so.komma.desktop.anchor\" -a \"state\" -w \"km1:deadbeef:cafebabe:01234567\"\n"
        );

        let cmd_escaped = format_macos_security_stdin_cmd("km1:a\"b\\c\n\rd");
        assert_eq!(
            cmd_escaped,
            "add-generic-password -U -s \"so.komma.desktop.anchor\" -a \"state\" -w \"km1:a\\\"b\\\\cd\"\n"
        );
    }

    fn make_trial_snapshot(remaining_secs: i64) -> LicenseSnapshot {
        LicenseSnapshot {
            status: LicenseStatus::Trial { remaining_secs },
            show_initial_prompt: false,
            masked_key: None,
            activation_id: None,
            activations_used: 0,
            activations_limit: 0,
            clock_tampered: false,
            countdown_short: format_countdown_short(remaining_secs),
            countdown_detailed: format_countdown_detailed(remaining_secs),
        }
    }

    fn make_licensed_snapshot() -> LicenseSnapshot {
        LicenseSnapshot {
            status: LicenseStatus::Licensed,
            show_initial_prompt: false,
            masked_key: Some("KOMMA-••••-••••-1234".to_string()),
            activation_id: Some("act-1".to_string()),
            activations_used: 1,
            activations_limit: 2,
            clock_tampered: false,
            countdown_short: "Licensed".to_string(),
            countdown_detailed: "Komma is activated on this computer.".to_string(),
        }
    }

    fn make_expired_snapshot() -> LicenseSnapshot {
        LicenseSnapshot {
            status: LicenseStatus::Expired,
            show_initial_prompt: false,
            masked_key: None,
            activation_id: None,
            activations_used: 0,
            activations_limit: 0,
            clock_tampered: false,
            countdown_short: "Trial ended".to_string(),
            countdown_detailed: "Your 7-day free trial has ended.".to_string(),
        }
    }

    #[test]
    fn ui_eq_ignores_remaining_secs_when_countdown_short_unchanged() {
        let a = make_trial_snapshot(5 * 86_400 + 3_600 + 50);
        let b = make_trial_snapshot(5 * 86_400 + 3_600 + 10);
        assert_ne!(a.status, b.status);
        assert_eq!(a.countdown_short, b.countdown_short);
        assert!(a.ui_eq(&b));

        // Also ignores countdown_detailed and activation_id.
        let mut c = make_licensed_snapshot();
        c.activation_id = Some("act-2".to_string());
        c.countdown_detailed = "Different detailed text".to_string();
        assert!(make_licensed_snapshot().ui_eq(&c));
    }

    #[test]
    fn ui_eq_detects_all_rendered_field_and_status_transitions() {
        let base_trial = make_trial_snapshot(7_200);
        assert!(!base_trial.ui_eq(&make_licensed_snapshot()));
        assert!(!base_trial.ui_eq(&make_expired_snapshot()));

        // Same countdown_short but different status discriminant must differ.
        let mut expired_same_short = make_expired_snapshot();
        expired_same_short.countdown_short = base_trial.countdown_short.clone();
        assert!(!base_trial.ui_eq(&expired_same_short));

        // show_initial_prompt change
        let mut with_prompt = base_trial.clone();
        with_prompt.show_initial_prompt = true;
        assert!(!base_trial.ui_eq(&with_prompt));

        // countdown_short change
        let next_min = make_trial_snapshot(7_199);
        assert!(!base_trial.ui_eq(&next_min));

        // clock_tampered change
        let mut tampered = base_trial.clone();
        tampered.clock_tampered = true;
        assert!(!base_trial.ui_eq(&tampered));

        // Licensed rendered fields: masked_key, activations_used, activations_limit
        let base_lic = make_licensed_snapshot();
        let mut diff_key = base_lic.clone();
        diff_key.masked_key = Some("KOMMA-••••-••••-9999".to_string());
        assert!(!base_lic.ui_eq(&diff_key));

        let mut diff_used = base_lic.clone();
        diff_used.activations_used = 2;
        assert!(!base_lic.ui_eq(&diff_used));

        let mut diff_limit = base_lic.clone();
        diff_limit.activations_limit = 5;
        assert!(!base_lic.ui_eq(&diff_limit));
    }

    #[test]
    fn next_poll_interval_boundaries() {
        // Day boundaries
        assert_eq!(
            next_poll_interval(&make_trial_snapshot(TRIAL_DURATION_SECS)),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            next_poll_interval(&make_trial_snapshot(TRIAL_DURATION_SECS - 1)),
            Some(Duration::from_secs(59))
        );
        assert_eq!(
            next_poll_interval(&make_trial_snapshot(86_400)),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            next_poll_interval(&make_trial_snapshot(86_400 + 45)),
            Some(Duration::from_secs(45))
        );

        // Hour boundaries
        assert_eq!(
            next_poll_interval(&make_trial_snapshot(7_200)),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            next_poll_interval(&make_trial_snapshot(3_660)),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            next_poll_interval(&make_trial_snapshot(3_659)),
            Some(Duration::from_secs(59))
        );

        // Final-hour threshold and per-second zone
        assert_eq!(
            next_poll_interval(&make_trial_snapshot(3_601)),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            next_poll_interval(&make_trial_snapshot(3_600)),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            next_poll_interval(&make_trial_snapshot(1)),
            Some(Duration::from_secs(1))
        );

        // Zero idle wakeups when Licensed or Expired
        assert_eq!(next_poll_interval(&make_licensed_snapshot()), None);
        assert_eq!(next_poll_interval(&make_expired_snapshot()), None);
    }

    #[test]
    fn next_change_wakes_pending_future_on_notify() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::Wake;

        struct CountingWaker(AtomicUsize);
        impl Wake for CountingWaker {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let start_rev = change_rev();
        let mut fut = next_change(start_rev);
        let counter = Arc::new(CountingWaker(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&counter));
        let mut cx = Context::from_waker(&waker);

        assert!(matches!(Pin::new(&mut fut).poll(&mut cx), Poll::Pending));
        assert_eq!(counter.0.load(Ordering::SeqCst), 0);

        notify_change();
        assert_eq!(counter.0.load(Ordering::SeqCst), 1);

        match Pin::new(&mut fut).poll(&mut cx) {
            Poll::Ready(new_rev) => assert_ne!(new_rev, start_rev),
            Poll::Pending => panic!("expected next_change to resolve after notify_change"),
        }
    }

    #[test]
    fn simulated_trial_and_licensed_window_eliminate_redundant_wakeups_and_renders() {
        // 1. Simulate a full 7-day trial (604,800s -> 0s) driven by next_poll_interval + ui_eq.
        let mut remaining = TRIAL_DURATION_SECS;
        let mut prev_snap = make_trial_snapshot(remaining);
        let mut timer_wakeups = 0u64;
        let mut ui_notifications = 0u64;

        while let Some(interval) = next_poll_interval(&prev_snap) {
            let step = interval.as_secs() as i64;
            assert!(step >= 1 && step <= 60);
            timer_wakeups += 1;
            remaining = (remaining - step).max(0);
            let next_snap = if remaining <= 0 {
                make_expired_snapshot()
            } else {
                make_trial_snapshot(remaining)
            };
            if !prev_snap.ui_eq(&next_snap) {
                ui_notifications += 1;
            }
            prev_snap = next_snap;
        }

        assert_eq!(remaining, 0);
        assert_eq!(
            ui_notifications, 5_124,
            "expected exactly 5,124 UI notifications across 7-day trial (down from 604,800)"
        );
        assert!(
            timer_wakeups < 25_000,
            "adaptive sleeps should drastically reduce 604,800 wakeups, got {timer_wakeups}"
        );

        // 2. Simulate a 1-hour licensed window: next_poll_interval returns None -> 0 timer wakeups.
        let licensed_snap = make_licensed_snapshot();
        let licensed_wakeups_per_hour = if next_poll_interval(&licensed_snap).is_some() {
            3_600
        } else {
            0
        };
        assert_eq!(licensed_wakeups_per_hour, 0);
    }

    struct TestPersistHookGuard;
    impl Drop for TestPersistHookGuard {
        fn drop(&mut self) {
            if let Some(slot) = TEST_PERSIST_HOOK.get() {
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
        }
    }

    struct TestReadHookGuard;
    impl Drop for TestReadHookGuard {
        fn drop(&mut self) {
            if let Some(slot) = TEST_READ_ANCHORS_HOOK.get() {
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
        }
    }

    fn install_test_persist_hook(hook: TestPersistHook) -> TestPersistHookGuard {
        let slot = TEST_PERSIST_HOOK.get_or_init(|| Mutex::new(None));
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(hook);
        TestPersistHookGuard
    }

    fn install_test_read_hook(hook: TestReadAnchorsHook) -> TestReadHookGuard {
        let slot = TEST_READ_ANCHORS_HOOK.get_or_init(|| Mutex::new(None));
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(hook);
        TestReadHookGuard
    }

    #[test]
    fn runtime_remains_lockable_while_anchor_io_is_stalled() {
        use std::sync::mpsc;

        let _env_guard = crate::models::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _ = flush_pending_persist(Duration::from_secs(2));

        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let recorded = Arc::new(Mutex::new(Vec::<PersistedState>::new()));

        let gate_hook = Arc::clone(&gate);
        let recorded_hook = Arc::clone(&recorded);
        let _hook_guard = install_test_persist_hook(Arc::new(move |st: &PersistedState| {
            let _ = entered_tx.send(());
            let (lock, cv) = &*gate_hook;
            let mut released = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !*released {
                released = cv.wait(released).unwrap_or_else(|e| e.into_inner());
            }
            recorded_hook
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(st.clone());
        }));

        // Ensure runtime is in reconciled state so dismiss_initial_prompt enqueues immediately.
        {
            let mut rt = runtime_mutex().lock().unwrap_or_else(|e| e.into_inner());
            rt.reconciled = true;
            rt.state.prompt_dismissed = false;
            rt.state.high_water = unix_now().saturating_sub(120);
        }

        // Calling dismiss_initial_prompt on a helper thread with a bounded wait guarantees this
        // test fails cleanly (instead of hanging) if synchronous persistence under RUNTIME is
        // ever restored.
        let (dismiss_done_tx, dismiss_done_rx) = mpsc::channel::<Duration>();
        std::thread::spawn(move || {
            let start = Instant::now();
            dismiss_initial_prompt();
            let _ = dismiss_done_tx.send(start.elapsed());
        });

        let dismiss_elapsed = dismiss_done_rx
            .recv_timeout(Duration::from_millis(250))
            .expect("dismiss_initial_prompt() stalled on anchor I/O");
        assert!(
            dismiss_elapsed < Duration::from_millis(50),
            "dismiss_initial_prompt() should be non-blocking, took {dismiss_elapsed:?}"
        );

        // Wait until the background persistence worker is actively stalled inside the hook.
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("persistence worker did not enter hook");

        // RUNTIME must remain immediately lockable while anchor I/O is stalled.
        assert!(
            runtime_mutex().try_lock().is_ok(),
            "RUNTIME must not be held while persist_all_anchors is running"
        );

        let snap_start = Instant::now();
        let snap = snapshot();
        assert!(
            snap_start.elapsed() < Duration::from_millis(50),
            "snapshot() stalled while anchor I/O was in flight"
        );
        assert!(!snap.show_initial_prompt);

        let hw_start = Instant::now();
        touch_high_water();
        assert!(
            hw_start.elapsed() < Duration::from_millis(50),
            "touch_high_water() stalled while anchor I/O was in flight"
        );

        // Release the stalled persistence hook and flush.
        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
        }
        assert!(
            flush_pending_persist(Duration::from_secs(2)),
            "flush_pending_persist() timed out after releasing hook"
        );

        let writes = recorded.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            writes.last().is_some_and(|st| st.prompt_dismissed),
            "latest persisted state should preserve prompt_dismissed"
        );
    }

    #[test]
    fn persist_worker_coalesces_in_strict_order_preserving_deactivation_and_dismissal() {
        use std::sync::mpsc;

        let (first_started_tx, first_started_rx) = mpsc::channel::<()>();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let writes = Arc::new(Mutex::new(Vec::<PersistedState>::new()));
        let write_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let gate_worker = Arc::clone(&gate);
        let writes_worker = Arc::clone(&writes);
        let count_worker = Arc::clone(&write_count);

        let worker = PersistWorker::spawn_with(move |req: PersistRequest| {
            let idx = count_worker.fetch_add(1, Ordering::SeqCst);
            if idx == 0 {
                let _ = first_started_tx.send(());
                let (lock, cv) = &*gate_worker;
                let mut released = lock.lock().unwrap_or_else(|e| e.into_inner());
                while !*released {
                    released = cv.wait(released).unwrap_or_else(|e| e.into_inner());
                }
            }
            writes_worker
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(req.state);
        });

        let base = PersistedState {
            started_at: 1_700_000_000,
            high_water: 1_700_001_000,
            server_anchored: true,
            prompt_dismissed: false,
            license_key: Some("KOMMA-TEST-KEY-0001".to_string()),
            activation_id: Some("act-0001".to_string()),
            activations_used: 1,
            activations_limit: 2,
            license_verified_at: 1_700_001_000,
            tampered: false,
        };

        // 1. Enqueue an initial high-water write and wait until the worker starts it.
        worker.enqueue(PersistRequest {
            state: base.clone(),
            primary_path: None,
            secondary_path: None,
        });
        first_started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("worker did not start first write");

        // 2. While write #1 is stalled, enqueue rapid mutations: prompt dismissal, newer high-water,
        //    and finally deactivation.
        let mut s2 = base.clone();
        s2.prompt_dismissed = true;
        s2.high_water = 1_700_001_100;
        worker.enqueue(PersistRequest {
            state: s2.clone(),
            primary_path: None,
            secondary_path: None,
        });

        let mut s3 = s2.clone();
        s3.high_water = 1_700_001_200;
        worker.enqueue(PersistRequest {
            state: s3.clone(),
            primary_path: None,
            secondary_path: None,
        });

        let mut s4 = s3;
        s4.license_key = None;
        s4.activation_id = None;
        s4.activations_used = 0;
        s4.activations_limit = 0;
        s4.license_verified_at = 0;
        worker.enqueue(PersistRequest {
            state: s4,
            primary_path: None,
            secondary_path: None,
        });

        // Bounded flush must time out cleanly while write #1 is still blocked.
        assert!(
            !worker.flush(Duration::from_millis(20)),
            "flush should return false when timeout expires during stalled write"
        );

        // Release write #1 and flush.
        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
        }
        assert!(
            worker.flush(Duration::from_secs(2)),
            "flush should succeed after releasing stalled write"
        );
        worker.shutdown();

        let recorded = writes.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            recorded.len(),
            2,
            "rapid intermediate mutations should coalesce into a single follow-up write, got {}",
            recorded.len()
        );
        assert_eq!(recorded[0].high_water, 1_700_001_000);
        assert!(recorded[0].license_key.is_some());

        let final_state = &recorded[1];
        assert_eq!(final_state.high_water, 1_700_001_200);
        assert!(final_state.prompt_dismissed);
        assert!(
            final_state.license_key.is_none() && final_state.activation_id.is_none(),
            "deactivation must not be overwritten by older high-water updates"
        );
    }

    #[test]
    fn init_returns_before_slow_reconciliation_and_merges_early_mutations() {
        use std::sync::mpsc;

        // Part A: Verify merge_reconciled_state preserves monotonic rules and early mutations.
        let now = 1_700_005_000;
        let disk_trial = PersistedState {
            started_at: 1_700_000_000,
            high_water: 1_700_004_000,
            server_anchored: true,
            prompt_dismissed: false,
            license_key: None,
            activation_id: None,
            activations_used: 0,
            activations_limit: 0,
            license_verified_at: 0,
            tampered: false,
        };
        let early_dismiss = PersistedState {
            started_at: now,
            high_water: now,
            prompt_dismissed: true,
            ..PersistedState::default()
        };
        let (merged, clock_tampered, _) =
            merge_reconciled_state(Some(disk_trial.clone()), false, &early_dismiss, false, now);
        assert!(!clock_tampered);
        assert_eq!(merged.started_at, 1_700_000_000, "earliest started_at wins");
        assert_eq!(merged.high_water, now, "highest high_water wins");
        assert!(merged.server_anchored, "server_anchored OR-ed");
        assert!(merged.prompt_dismissed, "early prompt_dismissed preserved");

        // Early deactivation must not be resurrected by a stale licensed disk anchor.
        let disk_licensed = PersistedState {
            license_key: Some("KOMMA-STALE-KEY-1234".to_string()),
            activation_id: Some("act-stale".to_string()),
            activations_used: 1,
            activations_limit: 2,
            license_verified_at: 1_700_003_000,
            ..disk_trial.clone()
        };
        let (merged_deact, _, _) = merge_reconciled_state(
            Some(disk_licensed),
            false,
            &early_dismiss,
            true,
            now,
        );
        assert!(
            merged_deact.license_key.is_none() && merged_deact.activation_id.is_none(),
            "deactivation before reconcile must not be overwritten by stale disk license"
        );

        // Part B: Verify background startup reconciliation does not block the caller thread and
        // transitions show_initial_prompt from false (pending) to true (reconciled).
        let _env_guard = crate::models::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _ = flush_pending_persist(Duration::from_secs(2));

        let (read_entered_tx, read_entered_rx) = mpsc::channel::<()>();
        let read_gate = Arc::new((Mutex::new(false), Condvar::new()));
        let read_gate_hook = Arc::clone(&read_gate);
        let fresh_now = unix_now();
        let disk_state = PersistedState {
            started_at: fresh_now - 3_600,
            high_water: fresh_now - 10,
            server_anchored: false,
            prompt_dismissed: false,
            license_key: None,
            activation_id: None,
            activations_used: 0,
            activations_limit: 0,
            license_verified_at: 0,
            tampered: false,
        };
        let _read_guard = install_test_read_hook(Arc::new(move || {
            let _ = read_entered_tx.send(());
            let (lock, cv) = &*read_gate_hook;
            let mut released = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !*released {
                released = cv.wait(released).unwrap_or_else(|e| e.into_inner());
            }
            (Some(disk_state.clone()), false)
        }));
        let _persist_guard = install_test_persist_hook(Arc::new(|_| {}));

        // Reset runtime to pending reconciling state to simulate cold boot.
        {
            let mut rt = runtime_mutex().lock().unwrap_or_else(|e| e.into_inner());
            *rt = RuntimeLicense::new_pending();
            update_fast_atomics(&rt);
        }

        struct SkipNetGuard;
        impl Drop for SkipNetGuard {
            fn drop(&mut self) {
                TEST_SKIP_NETWORK_IN_INIT.store(false, Ordering::Release);
            }
        }
        TEST_SKIP_NETWORK_IN_INIT.store(true, Ordering::Release);
        let _skip_net_guard = SkipNetGuard;
        INIT_STARTED.store(false, Ordering::SeqCst);
        RECONCILED.store(false, Ordering::SeqCst);
        {
            let mut g = reconcile_gate()
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            g.started = false;
            g.done = false;
        }

        let (init_done_tx, init_done_rx) = mpsc::channel::<Duration>();
        std::thread::spawn(move || {
            let start = Instant::now();
            init();
            let _ = init_done_tx.send(start.elapsed());
        });

        let init_elapsed = init_done_rx
            .recv_timeout(Duration::from_millis(250))
            .expect("init() blocked on slow reconciliation");
        assert!(
            init_elapsed < Duration::from_millis(50),
            "init() should return immediately before slow reconciliation, took {init_elapsed:?}"
        );

        read_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("background reconciliation did not start");

        // While reconciliation is stalled, snapshot() and is_unlocked() return immediately
        // and show_initial_prompt stays false so the modal never flashes prematurely.
        assert!(!is_reconciled());
        let pending_snap = snapshot();
        assert!(
            !pending_snap.show_initial_prompt,
            "show_initial_prompt must stay false while reconciliation is pending"
        );
        assert!(is_unlocked());

        // Release slow reconciliation and verify flush_pending_persist waits for it to finish
        // and show_initial_prompt transitions to true.
        let rev_before = change_rev();
        {
            let (lock, cv) = &*read_gate;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
        }
        assert!(
            flush_pending_persist(Duration::from_secs(2)),
            "flush_pending_persist should wait for in-flight startup reconciliation and persist"
        );
        assert!(is_reconciled());

        assert_ne!(
            change_rev(),
            rev_before,
            "reconciliation completion should notify change listeners"
        );
        let reconciled_snap = snapshot();
        assert!(
            reconciled_snap.show_initial_prompt,
            "show_initial_prompt should transition to true after reconciliation completes"
        );
    }

    #[test]
    #[ignore = "benchmark harness with simulated 50ms and 150ms OS subprocess latency; run with --ignored --nocapture"]
    fn bench_async_license_startup_and_persistence_p50() {
        fn p50_ms(samples: &mut [Duration]) -> f64 {
            samples.sort_unstable();
            samples[samples.len() / 2].as_secs_f64() * 1_000.0
        }

        let _env_guard = crate::models::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _ = flush_pending_persist(Duration::from_secs(2));

        struct SkipNetGuard;
        impl Drop for SkipNetGuard {
            fn drop(&mut self) {
                TEST_SKIP_NETWORK_IN_INIT.store(false, Ordering::Release);
            }
        }
        TEST_SKIP_NETWORK_IN_INIT.store(true, Ordering::Release);
        let _skip_net_guard = SkipNetGuard;

        for subprocess_ms in [50u64, 150u64] {
            let sub_dur = Duration::from_millis(subprocess_ms);
            // Baseline synchronous model:
            // - startup runs read_os_anchor + machine_id + persist_all_anchors (3 subprocesses)
            // - dismiss/touch_high_water/lock wait run 1 subprocess while holding RUNTIME
            let sync_startup_p50 = (subprocess_ms * 3) as f64;
            let sync_ui_write_p50 = subprocess_ms as f64;
            let sync_lock_wait_p50 = subprocess_ms as f64;

            let _read_guard = install_test_read_hook(Arc::new(move || {
                // Simulates read_os_anchor() + machine_id() subprocesses
                std::thread::sleep(sub_dur * 2);
                (None, false)
            }));
            let _persist_guard = install_test_persist_hook(Arc::new(move |_| {
                // Simulates write_os_anchor() subprocess
                std::thread::sleep(sub_dur);
            }));

            let iterations = 5;
            let mut startup_samples = Vec::with_capacity(iterations);
            let mut dismiss_samples = Vec::with_capacity(iterations);
            let mut touch_hw_samples = Vec::with_capacity(iterations);
            let mut lock_wait_samples = Vec::with_capacity(iterations);

            for _ in 0..iterations {
                // Reset startup state
                {
                    let mut rt = runtime_mutex().lock().unwrap_or_else(|e| e.into_inner());
                    *rt = RuntimeLicense::new_pending();
                    update_fast_atomics(&rt);
                }
                INIT_STARTED.store(false, Ordering::SeqCst);
                RECONCILED.store(false, Ordering::SeqCst);
                {
                    let mut g = reconcile_gate()
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    g.started = false;
                    g.done = false;
                }

                // 1. Measure main-thread init() + first-frame snapshot()
                let t0 = Instant::now();
                init();
                let _ = snapshot();
                startup_samples.push(t0.elapsed());

                assert!(flush_pending_persist(Duration::from_secs(5)));

                // 2. Measure UI-thread dismiss_initial_prompt()
                let t1 = Instant::now();
                dismiss_initial_prompt();
                dismiss_samples.push(t1.elapsed());

                // 3. Measure RUNTIME lock wait via snapshot() while persist worker is busy
                std::thread::sleep(Duration::from_millis(5));
                let t_lock = Instant::now();
                let _ = snapshot();
                lock_wait_samples.push(t_lock.elapsed());

                assert!(flush_pending_persist(Duration::from_secs(5)));

                // 4. Measure UI-thread touch_high_water() when high_water triggers persistence
                {
                    let mut rt = runtime_mutex().lock().unwrap_or_else(|e| e.into_inner());
                    rt.state.high_water = unix_now().saturating_sub(120);
                }
                let t2 = Instant::now();
                touch_high_water();
                touch_hw_samples.push(t2.elapsed());

                assert!(flush_pending_persist(Duration::from_secs(5)));
            }

            let async_startup_p50 = p50_ms(&mut startup_samples);
            let async_dismiss_p50 = p50_ms(&mut dismiss_samples);
            let async_touch_p50 = p50_ms(&mut touch_hw_samples);
            let async_lock_p50 = p50_ms(&mut lock_wait_samples);

            println!(
                "[subprocess={subprocess_ms}ms] startup_p50: sync~={sync_startup_p50:.1}ms -> async={async_startup_p50:.3}ms | \
                 dismiss_p50: sync~={sync_ui_write_p50:.1}ms -> async={async_dismiss_p50:.3}ms | \
                 touch_hw_p50: sync~={sync_ui_write_p50:.1}ms -> async={async_touch_p50:.3}ms | \
                 lock_wait_p50: sync~={sync_lock_wait_p50:.1}ms -> async={async_lock_p50:.3}ms"
            );

            assert!(
                async_startup_p50 < 1.0,
                "expected startup p50 < 1 ms, got {async_startup_p50:.3} ms"
            );
            assert!(
                async_dismiss_p50 < 1.0,
                "expected dismiss_initial_prompt p50 < 1 ms, got {async_dismiss_p50:.3} ms"
            );
            assert!(
                async_touch_p50 < 1.0,
                "expected touch_high_water p50 < 1 ms, got {async_touch_p50:.3} ms"
            );
            assert!(
                async_lock_p50 < 1.0,
                "expected RUNTIME lock wait p50 < 1 ms, got {async_lock_p50:.3} ms"
            );
        }
    }

    #[test]
    fn device_label_returns_non_empty_trimmed_label() {
        let label = device_label();
        assert_eq!(label, label.trim(), "device label should be trimmed");
        let expected_suffix = if cfg!(target_os = "macos") {
            " (macOS)"
        } else if cfg!(target_os = "windows") {
            " (Windows)"
        } else {
            " (Desktop)"
        };
        let host_part = label
            .strip_suffix(expected_suffix)
            .expect("device label should end with OS suffix");
        assert!(
            !host_part.trim().is_empty(),
            "device label host prefix should be non-empty, got {label:?}"
        );
    }

    #[test]
    fn resolve_device_label_prefers_os_hostname_and_handles_empty_fallbacks() {
        assert_eq!(
            resolve_device_label(
                Some("  MacBook-Pro.local \n"),
                Some("WIN-BOX"),
                Some("shell-host"),
                "macOS"
            ),
            "MacBook-Pro.local (macOS)"
        );
        assert_eq!(
            resolve_device_label(Some("   "), Some("  DESKTOP-123  "), Some("ignored"), "Windows"),
            "DESKTOP-123 (Windows)"
        );
        assert_eq!(
            resolve_device_label(None, Some(""), Some("  linux-dev\t"), "Desktop"),
            "linux-dev (Desktop)"
        );
        assert_eq!(
            resolve_device_label(None, None, None, "macOS"),
            "Komma Desktop (macOS)"
        );
        assert_eq!(
            resolve_device_label(Some(" \t\n "), Some("   "), Some(""), "macOS"),
            "Komma Desktop (macOS)"
        );
    }
}
