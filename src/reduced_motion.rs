//! OS reduced-motion preference detection and persisted tri-state preference mode
//! (zero external crate dependencies).

/// User-facing reduced-motion setting persisted under `ui.reduce_motion`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReduceMotionMode {
    /// Follow the operating system's reduced-motion / animation preference.
    #[default]
    System,
    /// Always reduce motion inside Komma regardless of OS preference.
    On,
    /// Always allow motion inside Komma regardless of OS preference.
    Off,
}

impl ReduceMotionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::On => "on",
            Self::Off => "off",
        }
    }

    pub fn from_str(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "on" | "1" | "true" => Self::On,
            "off" | "0" | "false" => Self::Off,
            _ => Self::System,
        }
    }

    /// Resolves whether reduced motion is effectively active given the OS preference.
    pub fn is_reduced(self, os_prefers_reduced: bool) -> bool {
        match self {
            Self::System => os_prefers_reduced,
            Self::On => true,
            Self::Off => false,
        }
    }
}

/// Queries the operating system's reduced-motion preference without third-party crates.
///
/// - **Windows**: `SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, ...)` via `user32.dll`.
/// - **macOS**: `[[NSWorkspace sharedWorkspace] accessibilityDisplayShouldReduceMotion]`.
/// - **Linux**: GNOME `gsettings` (`enable-animations`), GTK `settings.ini`, or KDE `kdeglobals`.
/// - **Fallback**: `false` when unavailable or unreadable.
pub fn os_prefers_reduced_motion() -> bool {
    platform::os_prefers_reduced_motion()
}

/// Returns `true` on platforms where [`os_prefers_reduced_motion`] performs
/// blocking subprocess or filesystem I/O and should run on a background thread.
///
/// macOS (`NSWorkspace`) and Windows (`SystemParametersInfoW`) use fast
/// in-process queries and remain synchronous on the main thread.
pub const fn os_probe_should_run_in_background() -> bool {
    cfg!(target_os = "linux")
}

#[cfg(target_os = "windows")]
mod platform {
    use std::ffi::c_void;

    const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(
            ui_action: u32,
            ui_param: u32,
            pv_param: *mut c_void,
            f_win_ini: u32,
        ) -> i32;
    }

    pub fn os_prefers_reduced_motion() -> bool {
        let mut client_area_animations_enabled: i32 = 1;
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                (&mut client_area_animations_enabled as *mut i32).cast::<c_void>(),
                0,
            )
        };
        if ok != 0 {
            client_area_animations_enabled == 0
        } else {
            false
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::{c_char, c_void};

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *const c_void;
        fn sel_registerName(name: *const c_char) -> *const c_void;
        fn objc_msgSend();
    }

    #[link(name = "AppKit", kind = "framework")]
    unsafe extern "C" {}

    pub fn os_prefers_reduced_motion() -> bool {
        unsafe {
            let cls = objc_getClass(b"NSWorkspace\0".as_ptr().cast::<c_char>());
            if cls.is_null() {
                return false;
            }
            let sel_shared = sel_registerName(b"sharedWorkspace\0".as_ptr().cast::<c_char>());
            let msg_send_ptr: unsafe extern "C" fn(*const c_void, *const c_void) -> *const c_void =
                std::mem::transmute(objc_msgSend as *const ());
            let workspace = msg_send_ptr(cls, sel_shared);
            if workspace.is_null() {
                return false;
            }
            let sel_reduce = sel_registerName(
                b"accessibilityDisplayShouldReduceMotion\0"
                    .as_ptr()
                    .cast::<c_char>(),
            );
            let msg_send_bool: unsafe extern "C" fn(*const c_void, *const c_void) -> i8 =
                std::mem::transmute(objc_msgSend as *const ());
            msg_send_bool(workspace, sel_reduce) != 0
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::{parse_gtk_enable_animations, parse_kde_animation_factor};

    const GSETTINGS_TIMEOUT: Duration = Duration::from_millis(500);
    const GSETTINGS_POLL_INTERVAL: Duration = Duration::from_millis(5);

    pub fn os_prefers_reduced_motion() -> bool {
        let config_dir = xdg_config_dir();
        os_prefers_reduced_motion_with(
            "gsettings",
            &["get", "org.gnome.desktop.interface", "enable-animations"],
            GSETTINGS_TIMEOUT,
            config_dir.as_deref(),
        )
    }

    pub(crate) fn os_prefers_reduced_motion_with(
        gsettings_bin: &str,
        gsettings_args: &[&str],
        gsettings_timeout: Duration,
        config_dir: Option<&Path>,
    ) -> bool {
        // 1. GNOME / freedesktop gsettings (bounded wait so D-Bus stalls cannot pin a worker)
        if let Some(stdout) =
            run_command_stdout_with_timeout(gsettings_bin, gsettings_args, gsettings_timeout)
        {
            match stdout.trim() {
                "false" => return true,
                "true" => return false,
                _ => {}
            }
        }

        // 2. GTK 4 / GTK 3 settings.ini
        if let Some(config_dir) = config_dir {
            for rel in ["gtk-4.0/settings.ini", "gtk-3.0/settings.ini"] {
                if let Ok(contents) = std::fs::read_to_string(config_dir.join(rel)) {
                    if let Some(enabled) = parse_gtk_enable_animations(&contents) {
                        return !enabled;
                    }
                }
            }

            // 3. KDE Plasma kdeglobals
            if let Ok(contents) = std::fs::read_to_string(config_dir.join("kdeglobals")) {
                if let Some(reduced) = parse_kde_animation_factor(&contents) {
                    return reduced;
                }
            }
        }

        false
    }

    pub(crate) fn run_command_stdout_with_timeout(
        program: &str,
        args: &[&str],
        timeout: Duration,
    ) -> Option<String> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;

        let deadline = Instant::now() + timeout;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() {
                        return None;
                    }
                    let mut stdout = String::new();
                    if let Some(mut pipe) = child.stdout.take() {
                        let _ = pipe.read_to_string(&mut stdout);
                    }
                    return Some(stdout);
                }
                Ok(None) => {
                    let now = Instant::now();
                    if now >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return None;
                    }
                    std::thread::sleep(GSETTINGS_POLL_INTERVAL.min(deadline - now));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
    }

    fn xdg_config_dir() -> Option<PathBuf> {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            let path = PathBuf::from(xdg);
            if !path.as_os_str().is_empty() {
                return Some(path);
            }
        }
        dirs::config_dir()
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
mod platform {
    pub fn os_prefers_reduced_motion() -> bool {
        false
    }
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn parse_gtk_enable_animations(contents: &str) -> Option<bool> {
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            if key.trim().eq_ignore_ascii_case("gtk-enable-animations") {
                match val.trim().to_ascii_lowercase().as_str() {
                    "0" | "false" => return Some(false),
                    "1" | "true" => return Some(true),
                    _ => {}
                }
            }
        }
    }
    None
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn parse_kde_animation_factor(contents: &str) -> Option<bool> {
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            if key.trim().eq_ignore_ascii_case("AnimationDurationFactor") {
                if let Ok(factor) = val.trim().parse::<f32>() {
                    return Some(factor <= 0.0);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduce_motion_mode_roundtrip_and_resolution() {
        assert_eq!(ReduceMotionMode::from_str("system"), ReduceMotionMode::System);
        assert_eq!(ReduceMotionMode::from_str("on"), ReduceMotionMode::On);
        assert_eq!(ReduceMotionMode::from_str("off"), ReduceMotionMode::Off);
        assert_eq!(ReduceMotionMode::from_str("ON"), ReduceMotionMode::On);
        assert_eq!(ReduceMotionMode::from_str("unknown"), ReduceMotionMode::System);

        assert_eq!(ReduceMotionMode::System.as_str(), "system");
        assert_eq!(ReduceMotionMode::On.as_str(), "on");
        assert_eq!(ReduceMotionMode::Off.as_str(), "off");

        assert!(ReduceMotionMode::System.is_reduced(true));
        assert!(!ReduceMotionMode::System.is_reduced(false));
        assert!(ReduceMotionMode::On.is_reduced(false));
        assert!(ReduceMotionMode::On.is_reduced(true));
        assert!(!ReduceMotionMode::Off.is_reduced(true));
        assert!(!ReduceMotionMode::Off.is_reduced(false));
    }

    #[test]
    fn parses_linux_gtk_and_kde_animation_settings() {
        assert_eq!(
            parse_gtk_enable_animations("[Settings]\ngtk-enable-animations = 0\n"),
            Some(false)
        );
        assert_eq!(
            parse_gtk_enable_animations("[Settings]\ngtk-enable-animations=false\n"),
            Some(false)
        );
        assert_eq!(
            parse_gtk_enable_animations("[Settings]\ngtk-enable-animations=1\n"),
            Some(true)
        );
        assert_eq!(
            parse_gtk_enable_animations("[Settings]\n# gtk-enable-animations=0\n"),
            None
        );

        assert_eq!(
            parse_kde_animation_factor("[KDE]\nAnimationDurationFactor=0\n"),
            Some(true)
        );
        assert_eq!(
            parse_kde_animation_factor("[KDE]\nAnimationDurationFactor=1\n"),
            Some(false)
        );
        assert_eq!(parse_kde_animation_factor("[KDE]\nOther=0\n"), None);
    }

    #[test]
    fn os_probe_background_flag_matches_target_os() {
        assert_eq!(os_probe_should_run_in_background(), cfg!(target_os = "linux"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_probe_handles_gsettings_timeout_and_falls_back_to_config_files() {
        use std::time::{Duration, Instant};

        // Fast gsettings output is respected directly without reading config files.
        assert!(platform::os_prefers_reduced_motion_with(
            "sh",
            &["-c", "printf 'false\\n'"],
            Duration::from_millis(500),
            None,
        ));
        assert!(!platform::os_prefers_reduced_motion_with(
            "sh",
            &["-c", "printf 'true\\n'"],
            Duration::from_millis(500),
            None,
        ));

        // Create temporary XDG config directory with GTK 4 settings.ini.
        let tmp_dir = std::env::temp_dir().join(format!(
            "komma-reduced-motion-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let gtk4_dir = tmp_dir.join("gtk-4.0");
        std::fs::create_dir_all(&gtk4_dir).unwrap();
        std::fs::write(
            gtk4_dir.join("settings.ini"),
            "[Settings]\ngtk-enable-animations = 0\n",
        )
        .unwrap();

        // A stalled gsettings subprocess must be killed/reaped promptly and fall back to GTK config.
        let started = Instant::now();
        let reduced = platform::os_prefers_reduced_motion_with(
            "sh",
            &["-c", "sleep 5"],
            Duration::from_millis(60),
            Some(&tmp_dir),
        );
        let elapsed = started.elapsed();
        assert!(
            reduced,
            "timed-out gsettings must fall back to gtk-4.0/settings.ini"
        );
        assert!(
            elapsed < Duration::from_millis(450),
            "bounded gsettings wait took too long: {elapsed:?}"
        );

        // Remove GTK config and verify KDE kdeglobals fallback after timeout.
        std::fs::remove_dir_all(&gtk4_dir).unwrap();
        std::fs::write(
            tmp_dir.join("kdeglobals"),
            "[KDE]\nAnimationDurationFactor=0\n",
        )
        .unwrap();
        let reduced_kde = platform::os_prefers_reduced_motion_with(
            "sh",
            &["-c", "sleep 5"],
            Duration::from_millis(60),
            Some(&tmp_dir),
        );
        assert!(
            reduced_kde,
            "timed-out gsettings must fall back to kdeglobals when GTK config is absent"
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
