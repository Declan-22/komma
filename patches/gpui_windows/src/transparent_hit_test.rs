use std::{
    collections::HashMap,
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};

use gpui_util::ResultExt;
use parking_lot::RwLock;
use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, WPARAM},
    Graphics::Gdi::ScreenToClient,
    UI::{
        HiDpi::{GetDpiForSystem, GetDpiForWindow},
        WindowsAndMessaging::{
            HTCLIENT, HTTRANSPARENT, KillTimer, PostMessageW, SetTimer,
        },
    },
};

use crate::{
    HiLoWord, REVEAL_FALLBACK_TIMEOUT_MS, REVEAL_FALLBACK_TIMER_ID, WM_GPUI_FORCE_UPDATE_WINDOW,
    WM_GPUI_REVEAL_NO_ACTIVATE,
};

/// Logical-pixel rounded rectangle describing a visible interactive region of a transparent
/// overlay window (such as the Voice Typing HUD).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransparentHitTestRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub corner_radius: f32,
}

impl TransparentHitTestRect {
    #[inline]
    pub fn contains_point(&self, px: f32, py: f32) -> bool {
        if !px.is_finite()
            || !py.is_finite()
            || !self.x.is_finite()
            || !self.y.is_finite()
            || !self.width.is_finite()
            || !self.height.is_finite()
            || self.width <= 0.0
            || self.height <= 0.0
        {
            return false;
        }
        let right = self.x + self.width;
        let bottom = self.y + self.height;
        if px < self.x || px > right || py < self.y || py > bottom {
            return false;
        }
        let rad = if self.corner_radius.is_finite() && self.corner_radius > 0.0 {
            self.corner_radius
                .min(self.width * 0.5)
                .min(self.height * 0.5)
        } else {
            return true;
        };
        let dx = if px < self.x + rad {
            (self.x + rad) - px
        } else if px > right - rad {
            px - (right - rad)
        } else {
            0.0
        };
        let dy = if py < self.y + rad {
            (self.y + rad) - py
        } else if py > bottom - rad {
            py - (bottom - rad)
        } else {
            0.0
        };
        dx * dx + dy * dy <= rad * rad
    }
}

#[derive(Default)]
struct TransparentWindowState {
    rects: Vec<TransparentHitTestRect>,
    has_presented: bool,
    reveal_requested: bool,
    revealed: bool,
    fallback_timer_armed: bool,
}

/// Callback invoked on the Win32 UI thread when `WM_GPUI_TRANSPARENT_POINTER_ENTER` is
/// delivered to a registered transparent overlay window.
pub type TransparentPointerEnterHandler = fn(usize);

static REGISTERED_COUNT: AtomicUsize = AtomicUsize::new(0);
static REGISTRY: OnceLock<RwLock<HashMap<usize, TransparentWindowState>>> = OnceLock::new();
static POINTER_ENTER_HANDLER: OnceLock<RwLock<Option<TransparentPointerEnterHandler>>> =
    OnceLock::new();

fn registry() -> &'static RwLock<HashMap<usize, TransparentWindowState>> {
    REGISTRY.get_or_init(|| RwLock::new(HashMap::new()))
}

fn pointer_enter_handler() -> &'static RwLock<Option<TransparentPointerEnterHandler>> {
    POINTER_ENTER_HANDLER.get_or_init(|| RwLock::new(None))
}

/// Register (or clear) the UI-thread callback for `WM_GPUI_TRANSPARENT_POINTER_ENTER`.
pub fn set_transparent_pointer_enter_handler(handler: Option<TransparentPointerEnterHandler>) {
    *pointer_enter_handler().write() = handler;
}

pub(crate) fn on_transparent_pointer_enter(hwnd: HWND) {
    let handler = *pointer_enter_handler().read();
    if let Some(cb) = handler {
        cb(hwnd.0 as usize);
    }
}

/// Register a transparent overlay `HWND` for `WM_NCHITTEST` pass-through and post-present reveal.
/// Starts with an empty hit-test rect list (full click-through) until the first layout/prepaint.
pub fn register_transparent_hit_test_window(hwnd: usize) {
    if hwnd == 0 {
        return;
    }
    let mut guard = registry().write();
    guard.insert(hwnd, TransparentWindowState::default());
    REGISTERED_COUNT.store(guard.len(), Ordering::Release);
}

/// Replace the visible logical hit-test rectangles for a registered transparent overlay `HWND`.
/// Does not call `SetWindowRgn` or trigger any GDI/GPUI redraw.
pub fn update_transparent_hit_test_rects(hwnd: usize, rects: Vec<TransparentHitTestRect>) {
    if hwnd == 0 || REGISTERED_COUNT.load(Ordering::Acquire) == 0 {
        return;
    }
    {
        let guard = registry().read();
        let Some(state) = guard.get(&hwnd) else {
            return;
        };
        if state.rects == rects {
            return;
        }
    }
    let mut guard = registry().write();
    if let Some(state) = guard.get_mut(&hwnd) {
        if state.rects != rects {
            state.rects = rects;
        }
    }
}

/// Request that a registered hidden transparent overlay `HWND` be revealed with
/// `ShowWindow(SW_SHOWNOACTIVATE)` asynchronously on the Win32 message loop once the first
/// transparent `DirectXRenderer::present` has completed.
///
/// Idempotent while `revealed` is false: if `has_presented` is still false, posts
/// `WM_GPUI_FORCE_UPDATE_WINDOW` (which Windows delivers even to hidden windows, unlike
/// `RedrawWindow`) and arms a bounded 250 ms fallback timer once so repeated paint failures
/// cannot leave the HUD permanently invisible.
pub fn request_transparent_window_reveal_no_activate(hwnd: usize) {
    if hwnd == 0 || REGISTERED_COUNT.load(Ordering::Acquire) == 0 {
        return;
    }
    let (should_post_reveal, should_force_update, should_arm_timer, should_kill_timer) = {
        let mut guard = registry().write();
        let Some(state) = guard.get_mut(&hwnd) else {
            return;
        };
        if state.revealed {
            return;
        }
        state.reveal_requested = true;
        if state.has_presented {
            state.revealed = true;
            let kill_timer = state.fallback_timer_armed;
            state.fallback_timer_armed = false;
            (true, false, false, kill_timer)
        } else {
            let arm_timer = !state.fallback_timer_armed;
            if arm_timer {
                state.fallback_timer_armed = true;
            }
            (false, true, arm_timer, false)
        }
    };

    let raw_hwnd = HWND(hwnd as _);
    if should_kill_timer {
        unsafe {
            KillTimer(Some(raw_hwnd), REVEAL_FALLBACK_TIMER_ID).log_err();
        }
    }
    if should_post_reveal {
        unsafe {
            PostMessageW(
                Some(raw_hwnd),
                WM_GPUI_REVEAL_NO_ACTIVATE,
                WPARAM(0),
                LPARAM(0),
            )
            .log_err();
        }
    } else if should_force_update {
        if should_arm_timer {
            unsafe {
                let ret = SetTimer(
                    Some(raw_hwnd),
                    REVEAL_FALLBACK_TIMER_ID,
                    REVEAL_FALLBACK_TIMEOUT_MS,
                    None,
                );
                if ret == 0 {
                    log::error!(
                        "unable to create transparent HUD reveal fallback timer: {}",
                        std::io::Error::last_os_error()
                    );
                }
            }
        }
        // Windows ignores RedrawWindow/WM_PAINT on hidden windows, so post GPUI's custom
        // force-update message to ensure the first transparent Present() runs promptly.
        unsafe {
            PostMessageW(
                Some(raw_hwnd),
                WM_GPUI_FORCE_UPDATE_WINDOW,
                WPARAM(0),
                LPARAM(0),
            )
            .log_err();
        }
    }
}

/// Post `WM_GPUI_FORCE_UPDATE_WINDOW` for a registered transparent overlay `HWND` so GPUI runs a
/// forced draw (`draw_window(handle, true)`) even while the window is hidden.
/// Unregistered or zero `HWND` values are no-ops.
pub fn request_transparent_window_force_update(hwnd: usize) {
    if hwnd == 0 || REGISTERED_COUNT.load(Ordering::Acquire) == 0 {
        return;
    }
    let raw_hwnd = HWND(hwnd as _);
    if !is_registered(raw_hwnd) {
        return;
    }
    unsafe {
        PostMessageW(
            Some(raw_hwnd),
            WM_GPUI_FORCE_UPDATE_WINDOW,
            WPARAM(0),
            LPARAM(0),
        )
        .log_err();
    }
}

/// Remove a transparent overlay `HWND` from the hit-test and post-present reveal registry so
/// stale handles never affect future windows.
pub fn unregister_transparent_hit_test_window(hwnd: usize) {
    if hwnd == 0 || REGISTERED_COUNT.load(Ordering::Acquire) == 0 {
        return;
    }
    let had_fallback_timer = {
        let mut guard = registry().write();
        if let Some(removed) = guard.remove(&hwnd) {
            REGISTERED_COUNT.store(guard.len(), Ordering::Release);
            removed.fallback_timer_armed
        } else {
            false
        }
    };
    if had_fallback_timer {
        unsafe {
            let _ = KillTimer(Some(HWND(hwnd as _)), REVEAL_FALLBACK_TIMER_ID);
        }
    }
}

/// Returns `true` iff `hwnd` is currently registered as a transparent hit-test overlay window.
#[inline]
pub(crate) fn is_registered(hwnd: HWND) -> bool {
    if REGISTERED_COUNT.load(Ordering::Acquire) == 0 {
        return false;
    }
    registry().read().contains_key(&(hwnd.0 as usize))
}

/// Perform `WM_NCHITTEST` for a registered transparent overlay window using `ScreenToClient` and
/// `GetDpiForWindow` without touching GPUI `AppCell` or triggering draws.
/// Returns `None` for normal (unregistered) windows so default hit-testing runs unchanged.
pub(crate) fn hit_test_window(hwnd: HWND, lparam: LPARAM) -> Option<isize> {
    if REGISTERED_COUNT.load(Ordering::Acquire) == 0 {
        return None;
    }
    let guard = registry().read();
    let state = guard.get(&(hwnd.0 as usize))?;

    let mut cursor_point = POINT {
        x: lparam.signed_loword().into(),
        y: lparam.signed_hiword().into(),
    };
    if !unsafe { ScreenToClient(hwnd, &mut cursor_point) }.as_bool() {
        return Some(HTTRANSPARENT as isize);
    }
    let win_dpi = unsafe { GetDpiForWindow(hwnd) };
    let dpi = if win_dpi >= 96 {
        win_dpi as f32
    } else {
        unsafe { GetDpiForSystem() }.max(96) as f32
    };
    let scale = dpi / 96.0;
    let logical_x = cursor_point.x as f32 / scale;
    let logical_y = cursor_point.y as f32 / scale;

    if state
        .rects
        .iter()
        .any(|rect| rect.contains_point(logical_x, logical_y))
    {
        Some(HTCLIENT as isize)
    } else {
        Some(HTTRANSPARENT as isize)
    }
}

/// Called by `DirectXRenderer::draw` immediately after a transparent (`[0.0; 4]`) frame
/// completes `IDXGISwapChain1::Present`. If a reveal has already been requested for this
/// `HWND`, posts `WM_GPUI_REVEAL_NO_ACTIVATE` so `ShowWindow(SW_SHOWNOACTIVATE)` runs on the
/// Win32 message loop outside any `AppCell` borrow.
pub(crate) fn on_transparent_present(hwnd: HWND) {
    if REGISTERED_COUNT.load(Ordering::Acquire) == 0 {
        return;
    }
    let hwnd_key = hwnd.0 as usize;
    {
        let guard = registry().read();
        let Some(state) = guard.get(&hwnd_key) else {
            return;
        };
        if state.has_presented && state.revealed {
            return;
        }
    }
    let (should_post_reveal, should_kill_timer) = {
        let mut guard = registry().write();
        let Some(state) = guard.get_mut(&hwnd_key) else {
            return;
        };
        state.has_presented = true;
        if state.reveal_requested && !state.revealed {
            state.revealed = true;
            let kill_timer = state.fallback_timer_armed;
            state.fallback_timer_armed = false;
            (true, kill_timer)
        } else {
            (false, false)
        }
    };
    if should_kill_timer {
        unsafe {
            KillTimer(Some(hwnd), REVEAL_FALLBACK_TIMER_ID).log_err();
        }
    }
    if should_post_reveal {
        unsafe {
            PostMessageW(
                Some(hwnd),
                WM_GPUI_REVEAL_NO_ACTIVATE,
                WPARAM(0),
                LPARAM(0),
            )
            .log_err();
        }
    }
}

/// Called by `DirectXRenderer::resize` immediately after `IDXGISwapChain1::ResizeBuffers` and
/// render-target recreation succeed. While a registered transparent window is still hidden
/// (`!revealed`), resets `has_presented` so reveal gating waits for a fresh post-resize
/// transparent `Present()`. If a reveal has already been requested, posts
/// `WM_GPUI_FORCE_UPDATE_WINDOW` and arms the 250 ms fallback timer if it is not yet armed.
/// Already-revealed and unregistered windows are fast-path no-ops.
pub(crate) fn on_transparent_resize(hwnd: HWND) {
    if REGISTERED_COUNT.load(Ordering::Acquire) == 0 {
        return;
    }
    let hwnd_key = hwnd.0 as usize;
    {
        let guard = registry().read();
        let Some(state) = guard.get(&hwnd_key) else {
            return;
        };
        if state.revealed || (!state.has_presented && !state.reveal_requested) {
            return;
        }
    }
    let (should_force_update, should_arm_timer) = {
        let mut guard = registry().write();
        let Some(state) = guard.get_mut(&hwnd_key) else {
            return;
        };
        if state.revealed {
            return;
        }
        state.has_presented = false;
        if state.reveal_requested {
            let arm_timer = !state.fallback_timer_armed;
            if arm_timer {
                state.fallback_timer_armed = true;
            }
            (true, arm_timer)
        } else {
            (false, false)
        }
    };
    if should_force_update {
        if should_arm_timer {
            unsafe {
                let ret = SetTimer(
                    Some(hwnd),
                    REVEAL_FALLBACK_TIMER_ID,
                    REVEAL_FALLBACK_TIMEOUT_MS,
                    None,
                );
                if ret == 0 {
                    log::error!(
                        "unable to create transparent HUD reveal fallback timer: {}",
                        std::io::Error::last_os_error()
                    );
                }
            }
        }
        unsafe {
            PostMessageW(
                Some(hwnd),
                WM_GPUI_FORCE_UPDATE_WINDOW,
                WPARAM(0),
                LPARAM(0),
            )
            .log_err();
        }
    }
}

/// Called from `WM_TIMER` when the bounded 250 ms reveal fallback timer fires.
/// If the registered transparent window is still unrevealed after repeated paint attempts,
/// marks it revealed and posts `WM_GPUI_REVEAL_NO_ACTIVATE` to break any reveal deadlock.
pub(crate) fn on_reveal_fallback_timer(hwnd: HWND) {
    unsafe {
        let _ = KillTimer(Some(hwnd), REVEAL_FALLBACK_TIMER_ID);
    }
    if REGISTERED_COUNT.load(Ordering::Acquire) == 0 {
        return;
    }
    let hwnd_key = hwnd.0 as usize;
    let should_post_reveal = {
        let mut guard = registry().write();
        let Some(state) = guard.get_mut(&hwnd_key) else {
            return;
        };
        state.fallback_timer_armed = false;
        if state.reveal_requested && !state.revealed {
            state.revealed = true;
            true
        } else {
            false
        }
    };
    if should_post_reveal {
        log::warn!("transparent HUD reveal fallback timer fired after {REVEAL_FALLBACK_TIMEOUT_MS}ms; revealing window");
        unsafe {
            PostMessageW(
                Some(hwnd),
                WM_GPUI_REVEAL_NO_ACTIVATE,
                WPARAM(0),
                LPARAM(0),
            )
            .log_err();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_transparent_hit_test_rects_skips_write_lock_when_unchanged() {
        let hwnd = 0xDEAD_BEEF_usize;
        let rect = TransparentHitTestRect {
            x: 10.0,
            y: 20.0,
            width: 100.0,
            height: 32.0,
            corner_radius: 12.0,
        };
        register_transparent_hit_test_window(hwnd);
        update_transparent_hit_test_rects(hwnd, vec![rect]);

        // Holding a read lock would deadlock if `update_transparent_hit_test_rects` attempted
        // to acquire a write lock for identical rects.
        {
            let _read_guard = registry().read();
            update_transparent_hit_test_rects(hwnd, vec![rect]);
        }

        unregister_transparent_hit_test_window(hwnd);
    }

    #[test]
    fn on_transparent_present_skips_write_lock_when_already_presented_and_revealed() {
        let hwnd_raw = 0xCAFE_BABE_usize;
        register_transparent_hit_test_window(hwnd_raw);
        {
            let mut guard = registry().write();
            let state = guard.get_mut(&hwnd_raw).expect("registered hwnd");
            state.has_presented = true;
            state.reveal_requested = true;
            state.revealed = true;
        }

        // Holding a read lock would deadlock if `on_transparent_present` attempted to acquire
        // a write lock after `has_presented && revealed` is already true.
        {
            let _read_guard = registry().read();
            on_transparent_present(HWND(hwnd_raw as _));
        }

        unregister_transparent_hit_test_window(hwnd_raw);
    }

    #[test]
    fn on_transparent_resize_resets_has_presented_and_defers_reveal_until_post_resize_present() {
        let hwnd_raw = 0x1111_2222_usize;
        let hwnd = HWND(hwnd_raw as _);
        register_transparent_hit_test_window(hwnd_raw);

        // Pre-resize transparent present latches `has_presented`, window remains hidden.
        on_transparent_present(hwnd);
        {
            let guard = registry().read();
            let state = guard.get(&hwnd_raw).expect("registered hwnd");
            assert!(state.has_presented);
            assert!(!state.reveal_requested);
            assert!(!state.revealed);
            assert!(!state.fallback_timer_armed);
        }

        // Swap-chain resize invalidates `has_presented` while still unrevealed.
        on_transparent_resize(hwnd);
        {
            let guard = registry().read();
            let state = guard.get(&hwnd_raw).expect("registered hwnd");
            assert!(!state.has_presented);
            assert!(!state.reveal_requested);
            assert!(!state.revealed);
            assert!(!state.fallback_timer_armed);
        }

        // Requesting reveal after resize must NOT reveal immediately; it arms the fallback timer
        // and waits for a post-resize transparent present.
        request_transparent_window_reveal_no_activate(hwnd_raw);
        {
            let guard = registry().read();
            let state = guard.get(&hwnd_raw).expect("registered hwnd");
            assert!(!state.has_presented);
            assert!(state.reveal_requested);
            assert!(!state.revealed);
            assert!(state.fallback_timer_armed);
        }

        // Post-resize transparent present completes the reveal and disarms the fallback timer.
        on_transparent_present(hwnd);
        {
            let guard = registry().read();
            let state = guard.get(&hwnd_raw).expect("registered hwnd");
            assert!(state.has_presented);
            assert!(state.reveal_requested);
            assert!(state.revealed);
            assert!(!state.fallback_timer_armed);
        }

        unregister_transparent_hit_test_window(hwnd_raw);
    }

    #[test]
    fn on_transparent_resize_arms_fallback_timer_when_reveal_already_requested() {
        let hwnd_raw = 0x2222_3333_usize;
        let hwnd = HWND(hwnd_raw as _);
        register_transparent_hit_test_window(hwnd_raw);
        {
            let mut guard = registry().write();
            let state = guard.get_mut(&hwnd_raw).expect("registered hwnd");
            state.has_presented = true;
            state.reveal_requested = true;
            state.revealed = false;
            state.fallback_timer_armed = false;
        }

        on_transparent_resize(hwnd);
        {
            let guard = registry().read();
            let state = guard.get(&hwnd_raw).expect("registered hwnd");
            assert!(!state.has_presented);
            assert!(state.reveal_requested);
            assert!(!state.revealed);
            assert!(state.fallback_timer_armed);
        }

        // If post-resize paint fails, the 250 ms fallback timer still reveals the window.
        on_reveal_fallback_timer(hwnd);
        {
            let guard = registry().read();
            let state = guard.get(&hwnd_raw).expect("registered hwnd");
            assert!(state.revealed);
            assert!(!state.fallback_timer_armed);
        }

        unregister_transparent_hit_test_window(hwnd_raw);
    }

    #[test]
    fn on_transparent_resize_ignores_already_revealed_window_and_preserves_read_lock_fast_path() {
        let hwnd_raw = 0x3333_4444_usize;
        let hwnd = HWND(hwnd_raw as _);
        register_transparent_hit_test_window(hwnd_raw);
        {
            let mut guard = registry().write();
            let state = guard.get_mut(&hwnd_raw).expect("registered hwnd");
            state.has_presented = true;
            state.reveal_requested = true;
            state.revealed = true;
        }

        // Holding a read lock would deadlock if either `on_transparent_resize` or
        // `on_transparent_present` attempted to acquire a write lock once revealed.
        {
            let _read_guard = registry().read();
            on_transparent_resize(hwnd);
            on_transparent_present(hwnd);
        }

        {
            let guard = registry().read();
            let state = guard.get(&hwnd_raw).expect("registered hwnd");
            assert!(state.has_presented);
            assert!(state.revealed);
        }

        unregister_transparent_hit_test_window(hwnd_raw);
    }

    #[test]
    fn unregistered_hwnd_is_noop_for_resize_and_force_update() {
        let unregistered = 0x4444_5555_usize;
        on_transparent_resize(HWND(unregistered as _));
        request_transparent_window_force_update(0);
        request_transparent_window_force_update(unregistered);
        assert!(!is_registered(HWND(unregistered as _)));
    }
}
