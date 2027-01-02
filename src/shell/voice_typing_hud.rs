//! Floating, always-on-top, non-activating Voice Typing HUD window styled with
//! Komma's active Light / Dark theme:
//! - Listening: themed pill with 9 live mic-reactive accent waveform bars
//! - Transcribing: same 9 bars running a smooth left-to-right shimmer wave
//! - Copied: stacked transcript preview pill (fades out first) + `✓ Copied` pill (fades out ~1.6s later)
//! - History: recent dictations card with dashed dividers, top gradient fade,
//!   right-edge text fade, fixed-width mono timestamps, and flicker-free single-quad fades

use std::cell::Cell;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Waker};
use std::time::{Duration, Instant};

use chrono::Local;
use gpui::{
    AnyElement, Bounds, Context, FontWeight, MouseButton, Pixels, Point, Render, WeakEntity,
    Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions,
    canvas, div, point, prelude::*, px, rgba, size, svg,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::ClickableControl;
use super::root::RootView;
use crate::persist::VoiceTypingHistoryEntry;
use crate::theme::{self, FONT_MONO, FONT_UI, Theme, lerp_rgb, with_alpha};
use crate::voice_typing_engine::VoiceTypingMeter;
use crate::voice_typing_os::{HudRegionRect, hud_region_contains_point};

const HUD_WIN_W: f32 = 344.0;
const HUD_WIN_H: f32 = 276.0;
const HUD_OUTER_RADIUS: f32 = 12.0;
const HUD_INNER_RADIUS: f32 = 11.0;
const MAX_TICK_DT: Duration = Duration::from_millis(100);
const ACTIVE_TICK_DELAY: Duration = Duration::from_millis(16);
const COUNTDOWN_TICK_DELAY: Duration = Duration::from_millis(80);
const HOVERED_IDLE_TICK_DELAY: Duration = Duration::from_millis(100);
const HISTORY_IDLE_TICK_DELAY: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HudTickOutcome {
    keep_going: bool,
    needs_render: bool,
    next_delay: Duration,
}

#[derive(Default)]
struct HudAnimWakeupState {
    notified: bool,
    waker: Option<Waker>,
}

/// Zero-dependency wakeup handle allowing UI interactions to interrupt idle HUD timer sleeps.
struct HudAnimWakeup {
    state: Mutex<HudAnimWakeupState>,
}

impl HudAnimWakeup {
    fn new() -> Self {
        Self {
            state: Mutex::new(HudAnimWakeupState::default()),
        }
    }

    fn wake(&self) {
        let waker = if let Ok(mut state) = self.state.lock() {
            state.notified = true;
            state.waker.take()
        } else {
            None
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn sleep_or_wake<F>(self: &Arc<Self>, timer: F) -> SleepOrWakeFuture<F>
    where
        F: Future<Output = ()> + Unpin,
    {
        SleepOrWakeFuture {
            timer,
            wakeup: Arc::clone(self),
        }
    }
}

struct SleepOrWakeFuture<F> {
    timer: F,
    wakeup: Arc<HudAnimWakeup>,
}

impl<F> Future for SleepOrWakeFuture<F>
where
    F: Future<Output = ()> + Unpin,
{
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Self::Output> {
        {
            let Ok(mut state) = self.wakeup.state.lock() else {
                return Poll::Ready(());
            };
            if state.notified {
                state.notified = false;
                state.waker = None;
                return Poll::Ready(());
            }
        }

        if Pin::new(&mut self.timer).poll(cx).is_ready() {
            if let Ok(mut state) = self.wakeup.state.lock() {
                state.waker = None;
            }
            return Poll::Ready(());
        }

        let Ok(mut state) = self.wakeup.state.lock() else {
            return Poll::Ready(());
        };
        if state.notified {
            state.notified = false;
            state.waker = None;
            return Poll::Ready(());
        }
        state.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

impl<F> Drop for SleepOrWakeFuture<F> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.wakeup.state.lock() {
            state.waker = None;
        }
    }
}

fn clamp_tick_dt(dt: Duration) -> Duration {
    dt.min(MAX_TICK_DT)
}

fn relative_time_bucket(now_ts: i64, then_ts: i64) -> (u8, i64) {
    let diff = (now_ts - then_ts).max(0);
    if diff < 60 {
        (0, diff)
    } else if diff < 3600 {
        (1, diff / 60)
    } else if diff < 86400 {
        (2, diff / 3600)
    } else {
        (3, diff / 86400)
    }
}

fn compute_history_ts_buckets(
    history: &[VoiceTypingHistoryEntry],
    now_ts: i64,
) -> [Option<(u8, i64)>; 5] {
    let mut out = [None; 5];
    for (slot, entry) in out.iter_mut().zip(history.iter().take(5)) {
        *slot = Some(relative_time_bucket(now_ts, entry.created_at));
    }
    out
}

fn hud_origin_for_work_area((wx, wy, ww, wh): (f32, f32, f32, f32)) -> (f32, f32) {
    (wx + (ww - HUD_WIN_W) * 0.5, wy + wh - HUD_WIN_H - 6.0)
}

const ICON_HUD_CHECK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="2.2" d="M5 13l4 4L19 7" />
</svg>"#;

const ICON_HUD_PASTE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5">
		<path d="M19.502 13h-9m7-3s3 2.21 3 3c0 .791-3 3-3 3M13.998 2h-5a1.5 1.5 0 1 0 0 3h5a1.5 1.5 0 1 0 0-3" />
		<path d="M15.498 3.5c1.554.047 2.48.22 3.121.862c.572.572.772 1.37.842 2.638M7.498 3.5c-1.553.047-2.48.22-3.121.862c-.879.879-.879 2.293-.879 5.121V16c0 2.828 0 4.243.879 5.121C5.255 22 6.67 22 9.498 22h4c2.829 0 4.243 0 5.121-.879c.49-.49.707-1.146.803-2.12" />
	</g>
</svg>"#;

const ICON_HUD_HISTORY: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.7">
		<path d="M3 12a9 9 0 1 0 3-6.7L3 8" />
		<path d="M3 3v5h5" />
		<path d="M12 7v5l3 2" />
	</g>
</svg>"#;

const ICON_HUD_CLOSE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.9" d="M17 7L7 17M7 7l10 10" />
</svg>"#;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoiceTypingHudMode {
    Listening,
    Transcribing,
    Pasted,
    Copied { text: String },
    History,
    Error { message: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpperPanel {
    None,
    Preview,
    History,
}

fn smoothstep(x: f32) -> f32 {
    let c = x.clamp(0.0, 1.0);
    c * c * (3.0 - 2.0 * c)
}

/// Translucent 14% white/black border color so `quad_fragment`'s
/// `over(background_color, border_color)` resolves to the exact 14% tint at
/// `op = 1.0` while minimizing alpha buildup on the 1px border ring during fades.
fn hud_border_color(t: &Theme) -> u32 {
    if t.is_dark() {
        with_alpha(0xffffffff, 0.14)
    } else {
        with_alpha(0x000000ff, 0.14)
    }
}

/// Right-edge text fade mask strength for history rows; stays off during intermediate
/// container fade frames so no extra translucent overlay quad stacks over `hud_box`.
fn history_right_fade_strength(op: f32) -> f32 {
    smoothstep(((op - 0.90) / 0.10).clamp(0.0, 1.0))
}

/// Hover highlight fill strength gated by container opacity so intermediate fade frames
/// do not stack a second translucent quad over `hud_box`.
fn hud_hover_fill_strength(hover_k: f32, container_op: f32) -> f32 {
    let op_gate = smoothstep(((container_op - 0.90) / 0.10).clamp(0.0, 1.0));
    hover_k.clamp(0.0, 1.0) * op_gate
}

#[derive(Clone, Default)]
struct HudContainerBounds {
    waveform_pill: Rc<Cell<Option<Bounds<Pixels>>>>,
    bottom_pill: Rc<Cell<Option<Bounds<Pixels>>>>,
    preview_pill: Rc<Cell<Option<Bounds<Pixels>>>>,
    history_card: Rc<Cell<Option<Bounds<Pixels>>>>,
    error_pill: Rc<Cell<Option<Bounds<Pixels>>>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct HudHoverHit {
    bottom_pill: bool,
    preview_pill: bool,
    history_card: bool,
    error_pill: bool,
}

impl HudHoverHit {
    fn any(self) -> bool {
        self.bottom_pill || self.preview_pill || self.history_card || self.error_pill
    }
}

fn bounds_contains_point(bounds: Option<Bounds<Pixels>>, pt: Point<Pixels>) -> bool {
    bounds.is_some_and(|b| {
        let rect = bounds_to_region_rect(b);
        hud_region_contains_point(&rect, pt.x.as_f32(), pt.y.as_f32())
    })
}

fn bounds_to_region_rect(b: Bounds<Pixels>) -> HudRegionRect {
    HudRegionRect {
        x: b.origin.x.as_f32(),
        y: b.origin.y.as_f32(),
        width: b.size.width.as_f32(),
        height: b.size.height.as_f32(),
        corner_radius: HUD_OUTER_RADIUS,
    }
}

impl HudContainerBounds {
    fn clear_all(&self) {
        self.waveform_pill.set(None);
        self.bottom_pill.set(None);
        self.preview_pill.set(None);
        self.history_card.set(None);
        self.error_pill.set(None);
    }

    fn hit_test(&self, pt: Point<Pixels>) -> HudHoverHit {
        HudHoverHit {
            bottom_pill: bounds_contains_point(self.bottom_pill.get(), pt),
            preview_pill: bounds_contains_point(self.preview_pill.get(), pt),
            history_card: bounds_contains_point(self.history_card.get(), pt),
            error_pill: bounds_contains_point(self.error_pill.get(), pt),
        }
    }

    fn visible_region_rects(&self) -> Vec<HudRegionRect> {
        let mut rects = Vec::with_capacity(3);
        for slot in [
            &self.waveform_pill,
            &self.bottom_pill,
            &self.preview_pill,
            &self.history_card,
            &self.error_pill,
        ] {
            if let Some(b) = slot.get() {
                rects.push(bounds_to_region_rect(b));
            }
        }
        rects
    }
}

/// Single bordered rounded quad (`bg_elevated` + 1px `hud_border_color`) under `.opacity(op)`.
/// `quad_fragment` resolves the fill and 1px border in a single pass with zero interior bleed
/// during intermediate fade frames.
fn hud_box(
    t: &Theme,
    op: f32,
    bounds_slot: Option<Rc<Cell<Option<Bounds<Pixels>>>>>,
    inner: impl IntoElement,
) -> gpui::Div {
    let border_col = hud_border_color(t);
    div()
        .relative()
        .opacity(op)
        .rounded(px(HUD_OUTER_RADIUS))
        .bg(rgba(t.bg_elevated))
        .border_1()
        .border_color(rgba(border_col))
        .overflow_hidden()
        // ALLOW_LEFT_MOUSE_DOWN(propagation-guard): keep clicks inside HUD from shifting window
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .when_some(bounds_slot, |el, slot| {
            el.child(
                canvas(
                    move |bounds, _, _| {
                        slot.set(Some(bounds));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset(px(-1.)),
            )
        })
        .child(inner)
}

fn hit_test_sync_canvas(bounds: HudContainerBounds) -> AnyElement {
    canvas(
        move |_, _, _| {
            let rects = bounds.visible_region_rects();
            crate::voice_typing_os::update_hud_hit_test_regions(&rects);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_0()
    .into_any_element()
}

fn extract_native_hud_handle_from_raw(raw: RawWindowHandle) -> Option<usize> {
    match raw {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get() as usize),
        RawWindowHandle::AppKit(appkit) => Some(appkit.ns_view.as_ptr() as usize),
        _ => None,
    }
}

fn extract_native_hud_handle(window: &Window) -> Option<usize> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    extract_native_hud_handle_from_raw(handle.as_raw())
}

#[cfg(test)]
fn extract_win32_hwnd(window: &Window) -> Option<usize> {
    extract_native_hud_handle(window)
}

pub struct VoiceTypingHudView {
    root: WeakEntity<RootView>,
    hwnd: Option<usize>,
    mode: VoiceTypingHudMode,
    bottom_is_pasted: bool,
    bottom_pill_w: Option<f32>,
    bottom_pill_target_w: Rc<Cell<Option<f32>>>,
    last_copied_text: Option<String>,
    meter: Arc<VoiceTypingMeter>,
    history: Vec<VoiceTypingHistoryEntry>,
    opened_at: Instant,
    non_hovered_elapsed: Duration,
    last_tick_at: Instant,
    opacity: f32,
    revealed: bool,
    /// Currently displayed upper panel (transitions cleanly to `0.0` before swapping).
    displayed_upper: UpperPanel,
    upper_op: f32,
    preview_dismissed: bool,
    closing: bool,
    hovered_bottom: bool,
    hovered_preview: bool,
    hovered_history_card: bool,
    hovered_error: bool,
    was_hovering_pill: bool,
    hovered_history_id: Option<i64>,
    row_hovs: HashMap<i64, f32>,
    hovered_history_btn: bool,
    history_btn_hov: f32,
    hovered_close_btn: bool,
    close_btn_hov: f32,
    last_history_ts_buckets: [Option<(u8, i64)>; 5],
    container_bounds: HudContainerBounds,
    anim_wakeup: Arc<HudAnimWakeup>,
    _anim_task: gpui::Task<()>,
}

impl VoiceTypingHudView {
    pub fn open(
        root: WeakEntity<RootView>,
        mode: VoiceTypingHudMode,
        meter: Arc<VoiceTypingMeter>,
        history: Vec<VoiceTypingHistoryEntry>,
        cx: &mut gpui::App,
    ) -> Option<WindowHandle<Self>> {
        let (x, y) =
            if let Some(work_area) = crate::voice_typing_os::active_monitor_work_area() {
                hud_origin_for_work_area(work_area)
            } else if let Some(d) = cx.primary_display() {
                let b = d.bounds();
                (
                    b.origin.x.as_f32() + (b.size.width.as_f32() - HUD_WIN_W) * 0.5,
                    b.origin.y.as_f32() + b.size.height.as_f32() - HUD_WIN_H - 54.0,
                )
            } else {
                (400.0, 500.0)
            };

        let bounds = Bounds::new(point(px(x), px(y)), size(px(HUD_WIN_W), px(HUD_WIN_H)));
        let initial_bottom_pasted = matches!(mode, VoiceTypingHudMode::Pasted);
        let initial_copied = match &mode {
            VoiceTypingHudMode::Copied { text } => Some(text.clone()),
            _ => None,
        };
        let initial_upper = match &mode {
            VoiceTypingHudMode::Copied { .. } => UpperPanel::Preview,
            VoiceTypingHudMode::History => UpperPanel::History,
            _ => UpperPanel::None,
        };
        let initial_upper_op = if initial_upper == UpperPanel::None {
            0.0
        } else {
            1.0
        };

        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: None,
                focus: false,
                show: false,
                kind: WindowKind::PopUp,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            move |window, cx| {
                let hwnd = extract_native_hud_handle(window);
                if let Some(hwnd_raw) = hwnd {
                    crate::voice_typing_os::configure_hud_window_hidden(hwnd_raw);
                    cx.foreground_executor()
                        .spawn(async move {
                            crate::voice_typing_os::position_hud_window_initial(
                                hwnd_raw, x, y, HUD_WIN_W, HUD_WIN_H,
                            );
                        })
                        .detach();
                }

                cx.new(|cx| {
                    let anim_wakeup = Arc::new(HudAnimWakeup::new());
                    if hwnd.is_some() {
                        let wakeup_for_os = Arc::clone(&anim_wakeup);
                        crate::voice_typing_os::register_hud_anim_wakeup(Arc::new(move || {
                            wakeup_for_os.wake();
                        }));
                    }
                    let anim_wakeup_task = Arc::clone(&anim_wakeup);
                    let _anim_task =
                        cx.spawn_in(window, async move |this: WeakEntity<Self>, cx| {
                            let mut next_delay = ACTIVE_TICK_DELAY;
                            loop {
                                anim_wakeup_task
                                    .sleep_or_wake(cx.background_executor().timer(next_delay))
                                    .await;
                                let (outcome, should_reveal, click_through_sync) = this
                                    .update_in(cx, |hud: &mut Self, window, cx| {
                                        let now = Instant::now();
                                        let os_cursor =
                                            crate::voice_typing_os::hud_cursor_position_logical();
                                        let outcome = hud.tick_from_instant(now, os_cursor);
                                        if !outcome.keep_going {
                                            crate::voice_typing_os::clear_hud_window();
                                            let _ = hud.root.update(cx, |r, _| {
                                                r.clear_voice_typing_hud_handle();
                                            });
                                            window.remove_window();
                                            return (outcome, false, None);
                                        }

                                        let rects = hud.container_bounds.visible_region_rects();
                                        let click_through_sync =
                                            Some((rects, os_cursor, hud.closing));

                                        let should_reveal = if !hud.revealed {
                                            hud.revealed = true;
                                            true
                                        } else {
                                            false
                                        };

                                        if outcome.needs_render || should_reveal {
                                            cx.notify();
                                        }
                                        (outcome, should_reveal, click_through_sync)
                                    })
                                    .unwrap_or((
                                        HudTickOutcome {
                                            keep_going: false,
                                            needs_render: false,
                                            next_delay: ACTIVE_TICK_DELAY,
                                        },
                                        false,
                                        None,
                                    ));
                                if let Some((rects, os_cursor, closing)) = click_through_sync {
                                    crate::voice_typing_os::sync_hud_click_through(
                                        &rects, os_cursor, closing,
                                    );
                                }
                                if should_reveal {
                                    crate::voice_typing_os::reveal_hud_window_no_activate();
                                }
                                if !outcome.keep_going {
                                    break;
                                }
                                next_delay = outcome.next_delay;
                            }
                        });

                    let now = Instant::now();
                    let initial_ts_buckets =
                        compute_history_ts_buckets(&history, Local::now().timestamp());
                    Self {
                        root,
                        hwnd,
                        mode,
                        bottom_is_pasted: initial_bottom_pasted,
                        bottom_pill_w: None,
                        bottom_pill_target_w: Rc::new(Cell::new(None)),
                        last_copied_text: initial_copied,
                        meter,
                        history,
                        opened_at: now,
                        non_hovered_elapsed: Duration::ZERO,
                        last_tick_at: now,
                        opacity: 0.0,
                        revealed: false,
                        displayed_upper: initial_upper,
                        upper_op: initial_upper_op,
                        preview_dismissed: false,
                        closing: false,
                        hovered_bottom: false,
                        hovered_preview: false,
                        hovered_history_card: false,
                        hovered_error: false,
                        was_hovering_pill: false,
                        hovered_history_id: None,
                        row_hovs: HashMap::new(),
                        hovered_history_btn: false,
                        history_btn_hov: 0.0,
                        hovered_close_btn: false,
                        close_btn_hov: 0.0,
                        last_history_ts_buckets: initial_ts_buckets,
                        container_bounds: HudContainerBounds::default(),
                        anim_wakeup,
                        _anim_task,
                    }
                })
            },
        )
        .ok()
    }

    fn wake_anim_loop(&self) {
        self.anim_wakeup.wake();
    }

    fn reset_mode_timer_preserving_bottom_hover(&mut self) {
        self.non_hovered_elapsed = Duration::ZERO;
        self.last_tick_at = Instant::now();
        self.hovered_preview = false;
        self.hovered_history_card = false;
        self.hovered_error = false;
        self.was_hovering_pill = self.hovered_bottom;
        self.hovered_close_btn = false;
        self.hovered_history_id = None;
    }

    fn reset_mode_timer_and_hover(&mut self) {
        self.hovered_bottom = false;
        self.hovered_history_btn = false;
        self.reset_mode_timer_preserving_bottom_hover();
    }

    fn toggle_history(&mut self, cx: &mut Context<Self>) {
        if matches!(self.mode, VoiceTypingHudMode::History) {
            if self.bottom_is_pasted {
                self.mode = VoiceTypingHudMode::Pasted;
                self.reset_mode_timer_preserving_bottom_hover();
            } else if let Some(prev) = self.last_copied_text.clone() {
                self.mode = VoiceTypingHudMode::Copied { text: prev };
                self.preview_dismissed = true;
                self.reset_mode_timer_preserving_bottom_hover();
            } else {
                self.start_closing(cx);
                return;
            }
        } else {
            self.mode = VoiceTypingHudMode::History;
            self.reset_mode_timer_preserving_bottom_hover();
        }
        self.wake_anim_loop();
        cx.notify();
    }

    fn desired_upper(&self) -> UpperPanel {
        match self.mode {
            VoiceTypingHudMode::History => UpperPanel::History,
            VoiceTypingHudMode::Copied { .. }
                if !self.preview_dismissed && self.last_copied_text.is_some() =>
            {
                UpperPanel::Preview
            }
            _ => UpperPanel::None,
        }
    }

    fn handle_history_row_hover(&mut self, eid: i64, hovered: bool) -> bool {
        if hovered {
            if self.hovered_history_id != Some(eid) {
                self.hovered_history_id = Some(eid);
                return true;
            }
        } else if self.hovered_history_id == Some(eid) {
            self.hovered_history_id = None;
            return true;
        }
        false
    }

    fn tick_from_instant(
        &mut self,
        now: Instant,
        os_cursor: Option<(f32, f32)>,
    ) -> HudTickOutcome {
        let dt = clamp_tick_dt(now.saturating_duration_since(self.last_tick_at));
        self.last_tick_at = now;
        self.advance_tick(dt, os_cursor)
    }

    /// Advance one animation/timer tick. Returns `HudTickOutcome` with `keep_going = false`
    /// when the HUD has faded out completely and should remove its window.
    fn advance_tick(&mut self, dt: Duration, os_cursor: Option<(f32, f32)>) -> HudTickOutcome {
        self.advance_tick_at_ts(dt, os_cursor, Local::now().timestamp())
    }

    fn advance_tick_at_ts(
        &mut self,
        dt: Duration,
        os_cursor: Option<(f32, f32)>,
        now_ts: i64,
    ) -> HudTickOutcome {
        let prev_opacity = self.opacity;
        let prev_displayed_upper = self.displayed_upper;
        let prev_upper_op = self.upper_op;
        let prev_bottom_pill_w = self.bottom_pill_w;
        let prev_history_btn_hov = self.history_btn_hov;
        let prev_close_btn_hov = self.close_btn_hov;
        let mut row_hovs_changed = false;

        // 1. Overall HUD fade in / out
        if self.closing {
            self.opacity = (self.opacity - 0.09).max(0.0);
            if self.opacity <= 0.005 {
                return HudTickOutcome {
                    keep_going: false,
                    needs_render: false,
                    next_delay: ACTIVE_TICK_DELAY,
                };
            }
        } else {
            self.opacity = (self.opacity + 0.11).min(1.0);
        }

        // 2. Authoritative container-bounds hover detection.
        //    On Windows (`os_cursor.is_some()`), test OS client-space cursor coordinates directly
        //    against currently visible container bounds so exiting the window edge or unmounting
        //    an upper panel clears hover within a single tick. On non-Windows platforms, gate
        //    GPUI `.on_hover` booleans by whether each container rendered in the current frame.
        let hit = if let Some((cx, cy)) = os_cursor {
            let hit = self.container_bounds.hit_test(point(px(cx), px(cy)));
            self.hovered_bottom = hit.bottom_pill;
            self.hovered_preview = hit.preview_pill;
            self.hovered_history_card = hit.history_card;
            self.hovered_error = hit.error_pill;
            hit
        } else {
            if self.container_bounds.bottom_pill.get().is_none() {
                self.hovered_bottom = false;
            }
            if self.container_bounds.preview_pill.get().is_none() {
                self.hovered_preview = false;
            }
            if self.container_bounds.history_card.get().is_none() {
                self.hovered_history_card = false;
            }
            if self.container_bounds.error_pill.get().is_none() {
                self.hovered_error = false;
            }
            HudHoverHit {
                bottom_pill: self.hovered_bottom,
                preview_pill: self.hovered_preview,
                history_card: self.hovered_history_card,
                error_pill: self.hovered_error,
            }
        };

        let hovering_pill = hit.any();

        // Keep button and row visual hover states synchronized with visible container bounds.
        if self.container_bounds.bottom_pill.get().is_none() {
            self.hovered_history_btn = false;
            self.history_btn_hov = 0.0;
        } else if !hovering_pill || !hit.bottom_pill {
            self.hovered_history_btn = false;
        }

        if self.container_bounds.preview_pill.get().is_none() {
            self.hovered_close_btn = false;
            self.close_btn_hov = 0.0;
        } else if !hovering_pill || !hit.preview_pill {
            self.hovered_close_btn = false;
        }

        if self.container_bounds.history_card.get().is_none() {
            self.hovered_history_id = None;
            if !self.row_hovs.is_empty() {
                self.row_hovs.clear();
                row_hovs_changed = true;
            }
        } else if !hovering_pill || !hit.history_card {
            self.hovered_history_id = None;
        }

        // 3. Paused two-stage auto-dismiss accumulator for Copied & Error modes.
        //    Only accumulates elapsed time while not closing and not hovering a visible container,
        //    skipping the hover-exit tick so time spent sleeping while hovered is not charged.
        if !self.closing && !hovering_pill && !self.was_hovering_pill {
            self.non_hovered_elapsed = self.non_hovered_elapsed.saturating_add(dt);
            let elapsed = self.non_hovered_elapsed;
            match self.mode {
                VoiceTypingHudMode::Pasted => {
                    if elapsed >= Duration::from_millis(1150) {
                        self.closing = true;
                    }
                }
                VoiceTypingHudMode::Copied { .. } => {
                    if elapsed >= Duration::from_millis(2200) {
                        self.preview_dismissed = true;
                    }
                    if elapsed >= Duration::from_millis(3800) {
                        self.closing = true;
                    }
                }
                VoiceTypingHudMode::Error { .. } if elapsed >= Duration::from_millis(3800) => {
                    self.closing = true;
                }
                _ => {}
            }
        }
        self.was_hovering_pill = hovering_pill;

        // 4. Clean sequential upper-panel fade (fade out to 0 -> swap -> fade in)
        let desired_upper = self.desired_upper();

        if self.displayed_upper == desired_upper {
            let target = if desired_upper == UpperPanel::None {
                0.0
            } else {
                1.0
            };
            if self.upper_op < target {
                self.upper_op = (self.upper_op + 0.11).min(target);
            } else if self.upper_op > target {
                self.upper_op = (self.upper_op - 0.11).max(target);
            }
        } else {
            // Fade current panel cleanly to 0 before switching
            self.upper_op = (self.upper_op - 0.13).max(0.0);
            if self.upper_op <= 0.005 {
                self.upper_op = 0.0;
                self.displayed_upper = desired_upper;
            }
        }

        // 5. Smooth bottom-pill width interpolation when switching between Pasted and Copied
        if let Some(target_w) = self.bottom_pill_target_w.get() {
            match self.bottom_pill_w {
                None => self.bottom_pill_w = Some(target_w),
                Some(cur_w) => {
                    let diff = target_w - cur_w;
                    if diff.abs() < 0.25 {
                        self.bottom_pill_w = Some(target_w);
                    } else {
                        self.bottom_pill_w = Some(cur_w + diff * 0.24);
                    }
                }
            }
        }

        // 6. Smooth hover fades on buttons & history rows
        let hb_target = if self.hovered_history_btn { 1.0 } else { 0.0 };
        self.history_btn_hov += (hb_target - self.history_btn_hov) * 0.28;
        if (hb_target - self.history_btn_hov).abs() < 0.01 {
            self.history_btn_hov = hb_target;
        }

        let cb_target = if self.hovered_close_btn { 1.0 } else { 0.0 };
        self.close_btn_hov += (cb_target - self.close_btn_hov) * 0.28;
        if (cb_target - self.close_btn_hov).abs() < 0.01 {
            self.close_btn_hov = cb_target;
        }

        if let Some(hid) = self.hovered_history_id {
            self.row_hovs.entry(hid).or_insert(0.0);
        }
        let active_hid = self.hovered_history_id;
        let mut row_hovs_animating = false;
        self.row_hovs.retain(|&id, val| {
            let prev = *val;
            let target = if active_hid == Some(id) { 1.0 } else { 0.0 };
            *val += (target - *val) * 0.28;
            if (target - *val).abs() < 0.01 {
                *val = target;
            }
            if *val != prev {
                row_hovs_changed = true;
            }
            let keep = *val > 0.005 || active_hid == Some(id);
            if !keep {
                row_hovs_changed = true;
            } else if *val != target {
                row_hovs_animating = true;
            }
            keep
        });

        // 7. Check whether any visible relative timestamp in the History card rolled over.
        let mut history_ts_changed = false;
        if self.displayed_upper == UpperPanel::History
            && self.upper_op > 0.01
            && !self.history.is_empty()
        {
            let buckets = compute_history_ts_buckets(&self.history, now_ts);
            if buckets != self.last_history_ts_buckets {
                self.last_history_ts_buckets = buckets;
                history_ts_changed = true;
            }
        }

        let is_live_waveform = matches!(
            self.mode,
            VoiceTypingHudMode::Listening | VoiceTypingHudMode::Transcribing
        );
        let visuals_changed = self.opacity != prev_opacity
            || self.displayed_upper != prev_displayed_upper
            || self.upper_op != prev_upper_op
            || self.bottom_pill_w != prev_bottom_pill_w
            || self.history_btn_hov != prev_history_btn_hov
            || self.close_btn_hov != prev_close_btn_hov
            || row_hovs_changed;

        let needs_render = is_live_waveform || visuals_changed || history_ts_changed;

        let upper_target = if desired_upper == UpperPanel::None {
            0.0
        } else {
            1.0
        };
        let width_animating = self
            .bottom_pill_target_w
            .get()
            .is_some_and(|tw| self.bottom_pill_w != Some(tw));
        let animating = is_live_waveform
            || self.closing
            || self.opacity < 1.0
            || self.displayed_upper != desired_upper
            || self.upper_op != upper_target
            || width_animating
            || self.history_btn_hov != hb_target
            || self.close_btn_hov != cb_target
            || row_hovs_animating;

        let next_delay = if animating {
            ACTIVE_TICK_DELAY
        } else if matches!(
            self.mode,
            VoiceTypingHudMode::Pasted
                | VoiceTypingHudMode::Copied { .. }
                | VoiceTypingHudMode::Error { .. }
        ) {
            if hovering_pill {
                HOVERED_IDLE_TICK_DELAY
            } else {
                COUNTDOWN_TICK_DELAY
            }
        } else if hovering_pill {
            HOVERED_IDLE_TICK_DELAY
        } else {
            HISTORY_IDLE_TICK_DELAY
        };

        HudTickOutcome {
            keep_going: true,
            needs_render,
            next_delay,
        }
    }

    pub fn reposition_to_active_monitor(&self, cx: &mut Context<Self>) {
        if let Some(work_area) = crate::voice_typing_os::active_monitor_work_area() {
            let (x, y) = hud_origin_for_work_area(work_area);
            let expected_hwnd = self.hwnd;
            cx.foreground_executor()
                .spawn(async move {
                    crate::voice_typing_os::reposition_hud_window_no_activate(
                        expected_hwnd,
                        x,
                        y,
                        HUD_WIN_W,
                        HUD_WIN_H,
                    );
                })
                .detach();
        }
    }

    pub fn set_mode(
        &mut self,
        mode: VoiceTypingHudMode,
        history: Option<Vec<VoiceTypingHistoryEntry>>,
        cx: &mut Context<Self>,
    ) {
        let was_bottom_mode = matches!(
            self.mode,
            VoiceTypingHudMode::Pasted
                | VoiceTypingHudMode::Copied { .. }
                | VoiceTypingHudMode::History
        );
        match &mode {
            VoiceTypingHudMode::Pasted => {
                self.bottom_is_pasted = true;
            }
            VoiceTypingHudMode::Copied { text } => {
                self.bottom_is_pasted = false;
                self.last_copied_text = Some(text.clone());
                self.preview_dismissed = false;
            }
            VoiceTypingHudMode::History => {
                if !was_bottom_mode {
                    self.bottom_is_pasted = false;
                }
            }
            _ => {
                self.bottom_pill_w = None;
                self.bottom_pill_target_w.set(None);
            }
        }
        if !was_bottom_mode {
            self.bottom_pill_w = None;
            self.bottom_pill_target_w.set(None);
        }
        self.mode = mode;
        if let Some(h) = history {
            self.history = h;
        }
        self.last_history_ts_buckets =
            compute_history_ts_buckets(&self.history, Local::now().timestamp());
        self.closing = false;
        crate::voice_typing_os::set_hud_closing(false);
        self.reset_mode_timer_and_hover();
        self.wake_anim_loop();
        cx.notify();
    }

    pub fn start_closing(&mut self, cx: &mut Context<Self>) {
        self.closing = true;
        crate::voice_typing_os::set_hud_closing(true);
        self.wake_anim_loop();
        cx.notify();
    }

    fn stacked_upper_render_state(&self, root_op: f32) -> (UpperPanel, f32, bool) {
        let eff_upper_op = root_op * smoothstep(self.upper_op);
        let track_upper = !self.closing && self.displayed_upper == self.desired_upper();
        (self.displayed_upper, eff_upper_op, track_upper)
    }

    fn render_waveform_pill(
        &self,
        t: &Theme,
        op: f32,
        shimmering: bool,
        track_bounds: bool,
    ) -> AnyElement {
        let levels = self.meter.snapshot();
        let t_secs = self.opened_at.elapsed().as_secs_f32();
        let shimmer_lo = lerp_rgb(t.accent, t.bg_elevated, 0.58);
        let shimmer_hi = if t.is_dark() {
            lerp_rgb(t.accent, 0xffffffff, 0.48)
        } else {
            t.accent
        };

        let mut bars_row = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(4.));

        for i in 0..9 {
            let (bar_h, color) = if shimmering {
                let phase = t_secs * 7.2 - (i as f32) * 0.55;
                let wave = (phase.sin() * 0.5 + 0.5).powf(1.6);
                let h = 4.0 + wave * 9.0;
                let c = lerp_rgb(shimmer_lo, shimmer_hi, wave);
                (h, c)
            } else {
                let lvl = levels[i];
                let h = 4.5 + lvl * 13.5;
                (h, t.accent)
            };

            bars_row = bars_row.child(
                div()
                    .w(px(2.5))
                    .h(px(bar_h))
                    .rounded(px(2.))
                    .bg(rgba(color)),
            );
        }

        let slot = track_bounds.then(|| Rc::clone(&self.container_bounds.waveform_pill));
        hud_box(
            t,
            op,
            slot,
            div()
                .h(px(30.))
                .px(px(12.))
                .flex()
                .items_center()
                .justify_center()
                .child(bars_row),
        )
        .into_any_element()
    }

    fn render_copied_bottom_pill(
        &self,
        t: &Theme,
        op: f32,
        track_bounds: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_history_open = matches!(self.mode, VoiceTypingHudMode::History);
        let btn_k = if is_history_open {
            1.0
        } else {
            smoothstep(self.history_btn_hov)
        };
        let btn_bg_k = hud_hover_fill_strength(btn_k, op);

        let is_pasted = self.bottom_is_pasted;
        let target_w_slot = Rc::clone(&self.bottom_pill_target_w);
        let slot = track_bounds.then(|| Rc::clone(&self.container_bounds.bottom_pill));
        hud_box(
            t,
            op,
            slot,
            div()
                .id("vt-hud-bottom-pill")
                .h(px(30.))
                .when_some(self.bottom_pill_w, |el, w| el.w(px(w)))
                .overflow_hidden()
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    if this.hovered_bottom != *hovered {
                        this.hovered_bottom = *hovered;
                        this.wake_anim_loop();
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .relative()
                        .flex_shrink_0()
                        .h_full()
                        .pl(px(10.))
                        .pr(px(4.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            canvas(
                                move |bounds, _, _| {
                                    let w = bounds.size.width.as_f32();
                                    if w > 1.0 {
                                        target_w_slot.set(Some(w));
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .child(
                            svg()
                                .data(if is_pasted {
                                    ICON_HUD_PASTE
                                } else {
                                    ICON_HUD_CHECK
                                })
                                .w(px(if is_pasted { 14. } else { 13. }))
                                .h(px(if is_pasted { 14. } else { 13. }))
                                .flex_shrink_0()
                                .text_color(rgba(t.text_primary)),
                        )
                        .child(
                            div()
                                .whitespace_nowrap()
                                .font_family(FONT_UI)
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(px(12.5))
                                .text_color(rgba(t.text_primary))
                                .child(if is_pasted { "Pasted" } else { "Copied" }),
                        )
                        .child(
                            div()
                                .id("vt-hud-history-btn")
                                .w(px(22.))
                                .h(px(22.))
                                .rounded(px(7.))
                                .when(btn_bg_k > 0.005, |el| {
                                    el.bg(rgba(with_alpha(t.bg_hover, btn_bg_k)))
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                    if this.hovered_history_btn != *hovered {
                                        this.hovered_history_btn = *hovered;
                                        this.wake_anim_loop();
                                        cx.notify();
                                    }
                                }))
                                .on_clickable(cx.listener(|this, _, _, cx| {
                                    this.toggle_history(cx);
                                }))
                                .child(
                                    svg()
                                        .data(ICON_HUD_HISTORY)
                                        .w(px(13.5))
                                        .h(px(13.5))
                                        .text_color(rgba(lerp_rgb(
                                            t.text_muted,
                                            t.text_primary,
                                            btn_k,
                                        ))),
                                ),
                        ),
                ),
        )
        .into_any_element()
    }

    fn render_copied_preview_pill(
        &self,
        t: &Theme,
        text: &str,
        op: f32,
        track_bounds: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let close_k = smoothstep(self.close_btn_hov);
        let close_bg_k = hud_hover_fill_strength(close_k, op);
        let slot = track_bounds.then(|| Rc::clone(&self.container_bounds.preview_pill));

        hud_box(
            t,
            op,
            slot,
            div()
                .id("vt-hud-preview-pill")
                .max_w(px(320.))
                .min_h(px(30.))
                .pl(px(10.))
                .pr(px(4.))
                .py(px(4.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    if this.hovered_preview != *hovered {
                        this.hovered_preview = *hovered;
                        this.wake_anim_loop();
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .font_family(FONT_UI)
                        .font_weight(FontWeight::NORMAL)
                        .text_size(px(12.5))
                        .line_height(px(17.))
                        .text_color(rgba(t.text_primary))
                        .child(text.to_string()),
                )
                .child(
                    div()
                        .id("vt-hud-close-btn")
                        .w(px(22.))
                        .h(px(22.))
                        .rounded(px(7.))
                        .when(close_bg_k > 0.005, |el| {
                            el.bg(rgba(with_alpha(t.bg_hover, close_bg_k)))
                        })
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                            if this.hovered_close_btn != *hovered {
                                this.hovered_close_btn = *hovered;
                                this.wake_anim_loop();
                                cx.notify();
                            }
                        }))
                        .on_clickable(cx.listener(|this, _, _, cx| {
                            this.preview_dismissed = true;
                            this.wake_anim_loop();
                            cx.notify();
                        }))
                        .child(
                            svg()
                                .data(ICON_HUD_CLOSE)
                                .w(px(12.))
                                .h(px(12.))
                                .text_color(rgba(lerp_rgb(t.text_muted, t.text_primary, close_k))),
                        ),
                ),
        )
        .into_any_element()
    }

    fn render_history_card(
        &self,
        t: &Theme,
        op: f32,
        track_bounds: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let now_ts = Local::now().timestamp();
        let right_fade_k = history_right_fade_strength(op);

        let mut recent: Vec<&VoiceTypingHistoryEntry> = self.history.iter().take(5).collect();
        recent.reverse();
        let count = recent.len();

        let mut rows = div().w_full().flex().flex_col();

        if recent.is_empty() {
            rows = rows.child(
                div()
                    .px(px(10.))
                    .py(px(10.))
                    .font_family(FONT_UI)
                    .text_size(px(12.))
                    .text_color(rgba(t.text_muted))
                    .child("No voice typing history yet."),
            );
        } else {
            for (i, entry) in recent.iter().enumerate() {
                let row_strength = if count <= 1 {
                    1.0
                } else {
                    0.26 + 0.74 * (i as f32 / (count - 1) as f32)
                };
                if i > 0 {
                    // Progressively fade solid dividers toward the top
                    let div_col = lerp_rgb(t.bg_elevated, t.border_color, row_strength);
                    rows = rows.child(
                        div()
                            .w_full()
                            .px(px(10.))
                            .child(div().w_full().h(px(1.)).bg(rgba(div_col))),
                    );
                }
                let is_first = i == 0;
                let is_last = i + 1 == count;
                let eid = entry.id;
                let text_owned = entry.text.clone();
                let hov = smoothstep(self.row_hovs.get(&eid).copied().unwrap_or(0.0));
                let row_bg_k = hud_hover_fill_strength(hov, op);
                let row_bg = lerp_rgb(t.bg_elevated, t.bg_canvas, row_bg_k);
                let eff_strength = row_strength + (1.0 - row_strength) * hov;
                let text_col = lerp_rgb(row_bg, t.text_primary, eff_strength);
                let time_col = lerp_rgb(row_bg, t.text_faint, eff_strength);
                let needs_right_fade = entry.text.chars().count() > 20;

                rows = rows.child(
                    div()
                        .id(format!("vt-hist-row-{eid}"))
                        .w_full()
                        .px(px(10.))
                        .py(px(7.))
                        .when(is_first, |el| el.rounded_t(px(HUD_INNER_RADIUS)))
                        .when(is_last, |el| el.rounded_b(px(HUD_INNER_RADIUS)))
                        .when(row_bg_k > 0.005, |el| {
                            el.bg(rgba(with_alpha(t.bg_canvas, row_bg_k)))
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .cursor_pointer()
                        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                            if this.handle_history_row_hover(eid, *hovered) {
                                this.wake_anim_loop();
                                cx.notify();
                            }
                        }))
                        .on_clickable(cx.listener(move |this, _, _, cx| {
                            crate::voice_typing_os::copy_and_paste_text(text_owned.clone());
                            this.bottom_is_pasted = false;
                            this.last_copied_text = Some(text_owned.clone());
                            this.preview_dismissed = false;
                            this.mode = VoiceTypingHudMode::Copied {
                                text: text_owned.clone(),
                            };
                            this.reset_mode_timer_and_hover();
                            this.wake_anim_loop();
                            cx.notify();
                        }))
                        // Text container with smooth right-edge fade only when text overflows
                        .child(
                            div()
                                .relative()
                                .flex_1()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .w_full()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .font_family(FONT_UI)
                                        .font_weight(if is_last {
                                            FontWeight::MEDIUM
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_size(px(12.5))
                                        .text_color(rgba(text_col))
                                        .child(entry.text.clone()),
                                )
                                .when(needs_right_fade && right_fade_k > 0.01, |el| {
                                    el.child(
                                        div()
                                            .absolute()
                                            .top_0()
                                            .bottom_0()
                                            .right_0()
                                            .w(px(30.))
                                            .bg(gpui::linear_gradient(
                                                90.0,
                                                gpui::linear_color_stop(
                                                    rgba(with_alpha(row_bg, 0.0)),
                                                    0.0,
                                                ),
                                                gpui::linear_color_stop(
                                                    rgba(with_alpha(row_bg, right_fade_k)),
                                                    1.0,
                                                ),
                                            )),
                                    )
                                }),
                        )
                        // Fixed-width monospace timestamp so ticking seconds never shift layout
                        .child(
                            div()
                                .w(px(50.))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .font_family(FONT_MONO)
                                .text_size(px(10.5))
                                .text_color(rgba(time_col))
                                .child(format_relative_time(now_ts, entry.created_at)),
                        ),
                );
            }
        }

        let slot = track_bounds.then(|| Rc::clone(&self.container_bounds.history_card));
        hud_box(
            t,
            op,
            slot,
            div()
                .id("vt-hud-history-card")
                .relative()
                .w(px(256.))
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    if this.hovered_history_card != *hovered {
                        this.hovered_history_card = *hovered;
                        this.wake_anim_loop();
                        cx.notify();
                    }
                }))
                .child(rows),
        )
        .into_any_element()
    }
}

fn format_relative_time(now_ts: i64, then_ts: i64) -> String {
    let diff = (now_ts - then_ts).max(0);
    if diff < 60 {
        format!("{diff}s ago")
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86400 {
        format!("{}h ago", diff / 3600)
    } else {
        format!("{}d ago", diff / 86400)
    }
}

impl Render for VoiceTypingHudView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.container_bounds.clear_all();

        let t = *theme::active(cx);
        let root_op = smoothstep(self.opacity);
        if root_op <= 0.005 {
            return div()
                .id("vt-hud-root")
                .w_full()
                .h_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_end()
                .pb(px(10.))
                .child(hit_test_sync_canvas(self.container_bounds.clone()));
        }
        let track_primary = !(self.closing && root_op <= 0.01);

        let content: AnyElement = match &self.mode {
            VoiceTypingHudMode::Listening => {
                self.render_waveform_pill(&t, root_op, false, track_primary)
            }
            VoiceTypingHudMode::Transcribing => {
                self.render_waveform_pill(&t, root_op, true, track_primary)
            }
            VoiceTypingHudMode::Pasted
            | VoiceTypingHudMode::Copied { .. }
            | VoiceTypingHudMode::History => {
                let (displayed_upper, eff_upper_op, track_upper) =
                    self.stacked_upper_render_state(root_op);
                let upper: Option<AnyElement> = if eff_upper_op > 0.01 {
                    match displayed_upper {
                        UpperPanel::History => {
                            Some(self.render_history_card(&t, eff_upper_op, track_upper, cx))
                        }
                        UpperPanel::Preview => self.last_copied_text.as_deref().map(|txt| {
                            self.render_copied_preview_pill(&t, txt, eff_upper_op, track_upper, cx)
                        }),
                        UpperPanel::None => None,
                    }
                } else {
                    None
                };

                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.))
                    .when_some(upper, |el, panel| el.child(panel))
                    .child(self.render_copied_bottom_pill(&t, root_op, track_primary, cx))
                    .into_any_element()
            }
            VoiceTypingHudMode::Error { message } => hud_box(
                &t,
                root_op,
                track_primary.then(|| Rc::clone(&self.container_bounds.error_pill)),
                div()
                    .id("vt-hud-error-pill")
                    .max_w(px(320.))
                    .min_h(px(30.))
                    .px(px(10.))
                    .py(px(5.))
                    .flex()
                    .items_center()
                    .font_family(FONT_UI)
                    .text_size(px(12.))
                    .text_color(rgba(t.error))
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        if this.hovered_error != *hovered {
                            this.hovered_error = *hovered;
                            this.wake_anim_loop();
                            cx.notify();
                        }
                    }))
                    .child(message.clone()),
            )
            .into_any_element(),
        };

        div()
            .id("vt-hud-root")
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_end()
            .pb(px(10.))
            .child(content)
            .child(hit_test_sync_canvas(self.container_bounds.clone()))
    }
}

impl Drop for VoiceTypingHudView {
    fn drop(&mut self) {
        if let Some(hwnd) = self.hwnd {
            crate::voice_typing_os::clear_hud_window_if_matching(hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_bounds(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    fn make_test_hud(mode: VoiceTypingHudMode) -> VoiceTypingHudView {
        let initial_bottom_pasted = matches!(mode, VoiceTypingHudMode::Pasted);
        let initial_copied = match &mode {
            VoiceTypingHudMode::Copied { text } => Some(text.clone()),
            _ => None,
        };
        let initial_upper = match &mode {
            VoiceTypingHudMode::Copied { .. } => UpperPanel::Preview,
            VoiceTypingHudMode::History => UpperPanel::History,
            _ => UpperPanel::None,
        };
        let initial_upper_op = if initial_upper == UpperPanel::None {
            0.0
        } else {
            1.0
        };
        let now = Instant::now();
        VoiceTypingHudView {
            root: WeakEntity::new_invalid(),
            hwnd: None,
            mode,
            bottom_is_pasted: initial_bottom_pasted,
            bottom_pill_w: None,
            bottom_pill_target_w: Rc::new(Cell::new(None)),
            last_copied_text: initial_copied,
            meter: Arc::new(VoiceTypingMeter::default()),
            history: Vec::new(),
            opened_at: now,
            non_hovered_elapsed: Duration::ZERO,
            last_tick_at: now,
            opacity: 1.0,
            revealed: true,
            displayed_upper: initial_upper,
            upper_op: initial_upper_op,
            preview_dismissed: false,
            closing: false,
            hovered_bottom: false,
            hovered_preview: false,
            hovered_history_card: false,
            hovered_error: false,
            was_hovering_pill: false,
            hovered_history_id: None,
            row_hovs: HashMap::new(),
            hovered_history_btn: false,
            history_btn_hov: 0.0,
            hovered_close_btn: false,
            close_btn_hov: 0.0,
            last_history_ts_buckets: [None; 5],
            container_bounds: HudContainerBounds::default(),
            anim_wakeup: Arc::new(HudAnimWakeup::new()),
            _anim_task: gpui::Task::ready(()),
        }
    }

    #[test]
    fn exiting_window_edge_clears_hover_within_one_tick_and_resumes_auto_hide() {
        let mut hud = make_test_hud(VoiceTypingHudMode::Copied {
            text: "Hello world".into(),
        });
        hud.container_bounds
            .bottom_pill
            .set(Some(make_bounds(120.0, 234.0, 104.0, 32.0)));
        hud.container_bounds
            .preview_pill
            .set(Some(make_bounds(60.0, 190.0, 224.0, 36.0)));

        // Simulate sticky GPUI hover flags left true when cursor exits bottom edge of 344x276 window.
        hud.hovered_bottom = true;
        hud.hovered_history_btn = true;
        hud.history_btn_hov = 1.0;

        // Cursor is outside the 344x276 window (y = 280.0).
        let outcome = hud.advance_tick(Duration::from_millis(16), Some((150.0, 280.0)));
        assert!(outcome.keep_going);
        assert!(!hud.hovered_bottom);
        assert!(!hud.hovered_history_btn);
        assert_eq!(hud.non_hovered_elapsed, Duration::from_millis(16));
    }

    #[test]
    fn hovering_copied_for_five_seconds_pauses_and_resumes_remaining_countdown() {
        let mut hud = make_test_hud(VoiceTypingHudMode::Copied {
            text: "Transcript".into(),
        });
        hud.container_bounds
            .bottom_pill
            .set(Some(make_bounds(120.0, 234.0, 104.0, 32.0)));
        hud.container_bounds
            .preview_pill
            .set(Some(make_bounds(60.0, 190.0, 224.0, 36.0)));

        // Advance 1000ms unhovered (cursor in transparent area above preview pill).
        for _ in 0..50 {
            assert!(
                hud.advance_tick(Duration::from_millis(20), Some((10.0, 10.0)))
                    .keep_going
            );
        }
        assert_eq!(hud.non_hovered_elapsed, Duration::from_millis(1000));
        assert!(!hud.preview_dismissed);
        assert!(!hud.closing);

        // Hover over preview pill for 5 seconds (250 ticks of 20ms).
        for _ in 0..250 {
            assert!(
                hud.advance_tick(Duration::from_millis(20), Some((120.0, 200.0)))
                    .keep_going
            );
        }
        assert!(hud.hovered_preview);
        assert_eq!(hud.non_hovered_elapsed, Duration::from_millis(1000));
        assert!(!hud.preview_dismissed);
        assert!(!hud.closing);

        // Move cursor off the pill; hover-exit tick does not charge hovered sleep time.
        assert!(
            hud.advance_tick(Duration::from_millis(16), Some((10.0, 10.0)))
                .keep_going
        );
        assert!(!hud.hovered_preview);
        assert_eq!(hud.non_hovered_elapsed, Duration::from_millis(1000));
        assert!(!hud.preview_dismissed);
        assert!(!hud.closing);

        // Wait remaining 1200ms to reach 2200ms -> preview_dismissed becomes true, not closing yet.
        assert!(
            hud.advance_tick(Duration::from_millis(1200), Some((10.0, 10.0)))
                .keep_going
        );
        assert!(hud.preview_dismissed);
        assert!(!hud.closing);

        // Wait remaining 1600ms to reach 3800ms -> closing becomes true.
        assert!(
            hud.advance_tick(Duration::from_millis(1600), Some((10.0, 10.0)))
                .keep_going
        );
        assert!(hud.closing);
    }

    #[test]
    fn unmounting_preview_pill_with_stationary_cursor_clears_hover_and_closes_on_schedule() {
        let mut hud = make_test_hud(VoiceTypingHudMode::Copied {
            text: "Transcript".into(),
        });
        hud.container_bounds
            .bottom_pill
            .set(Some(make_bounds(120.0, 234.0, 104.0, 32.0)));
        hud.container_bounds
            .preview_pill
            .set(Some(make_bounds(60.0, 190.0, 224.0, 36.0)));

        // Cursor sits over the close button inside the preview pill.
        let cursor = Some((270.0, 208.0));
        hud.hovered_close_btn = true;
        hud.close_btn_hov = 1.0;
        assert!(hud.advance_tick(Duration::from_millis(16), cursor).keep_going);
        assert!(hud.hovered_preview);
        assert_eq!(hud.non_hovered_elapsed, Duration::ZERO);

        // User clicks close button -> preview pill fades out and unmounts (bounds cleared to None).
        hud.preview_dismissed = true;
        hud.container_bounds.preview_pill.set(None);

        // Stationary cursor at the same coordinates now sees no visible container -> hover clears!
        // The hover-exit tick does not charge hovered sleep time to `non_hovered_elapsed`.
        assert!(hud.advance_tick(Duration::from_millis(16), cursor).keep_going);
        assert!(!hud.hovered_preview);
        assert!(!hud.hovered_close_btn);
        assert_eq!(hud.close_btn_hov, 0.0);
        assert_eq!(hud.non_hovered_elapsed, Duration::ZERO);

        // Remaining time to 3800ms closes the Copied bottom pill on schedule.
        assert!(hud.advance_tick(Duration::from_millis(3800), cursor).keep_going);
        assert!(hud.closing);
    }

    #[test]
    fn hovering_error_pill_pauses_auto_close_timer_and_resumes_on_exit() {
        let mut hud = make_test_hud(VoiceTypingHudMode::Error {
            message: "Microphone unavailable".into(),
        });
        hud.container_bounds
            .error_pill
            .set(Some(make_bounds(80.0, 234.0, 184.0, 32.0)));

        // Unhovered for 2000ms.
        assert!(
            hud.advance_tick(Duration::from_millis(2000), Some((10.0, 10.0)))
                .keep_going
        );
        assert_eq!(hud.non_hovered_elapsed, Duration::from_millis(2000));
        assert!(!hud.closing);

        // Hovered over Error pill for 5 seconds -> paused at 2000ms.
        for _ in 0..250 {
            assert!(
                hud.advance_tick(Duration::from_millis(20), Some((150.0, 250.0)))
                    .keep_going
            );
        }
        assert!(hud.hovered_error);
        assert_eq!(hud.non_hovered_elapsed, Duration::from_millis(2000));
        assert!(!hud.closing);

        // Exit Error pill -> hover-exit tick adds 0ms; closes after remaining 1800ms.
        assert!(
            hud.advance_tick(Duration::from_millis(16), Some((10.0, 10.0)))
                .keep_going
        );
        assert!(!hud.hovered_error);
        assert_eq!(hud.non_hovered_elapsed, Duration::from_millis(2000));
        assert!(!hud.closing);
        assert!(
            hud.advance_tick(Duration::from_millis(1800), Some((10.0, 10.0)))
                .keep_going
        );
        assert!(hud.closing);
    }

    #[test]
    fn history_card_unmount_and_visible_region_rects() {
        let mut hud = make_test_hud(VoiceTypingHudMode::History);
        hud.container_bounds
            .bottom_pill
            .set(Some(make_bounds(120.0, 234.0, 104.0, 32.0)));
        hud.container_bounds
            .history_card
            .set(Some(make_bounds(16.0, 40.0, 312.0, 186.0)));
        hud.hovered_history_id = Some(42);
        hud.row_hovs.insert(42, 1.0);

        assert_eq!(hud.container_bounds.visible_region_rects().len(), 2);

        // Unmount history card while cursor stays over old history area.
        hud.container_bounds.history_card.set(None);
        assert!(
            hud.advance_tick(Duration::from_millis(16), Some((100.0, 100.0)))
                .keep_going
        );
        assert!(!hud.hovered_history_card);
        assert_eq!(hud.hovered_history_id, None);
        assert!(hud.row_hovs.is_empty());
        assert_eq!(hud.container_bounds.visible_region_rects().len(), 1);
    }

    #[test]
    fn set_mode_resets_non_hovered_elapsed_and_hover_flags() {
        gpui_platform::headless().run(|cx| {
            theme::init(cx, Some(theme::ThemeMode::Light));
            let view = cx.new(|_| {
                let mut hud = make_test_hud(VoiceTypingHudMode::Copied {
                    text: "First".into(),
                });
                hud.non_hovered_elapsed = Duration::from_millis(2500);
                hud.hovered_bottom = true;
                hud.hovered_preview = true;
                hud.hovered_close_btn = true;
                hud
            });

            view.update(cx, |hud, cx| {
                hud.set_mode(
                    VoiceTypingHudMode::Error {
                        message: "Oops".into(),
                    },
                    None,
                    cx,
                );
                assert_eq!(hud.non_hovered_elapsed, Duration::ZERO);
                assert!(!hud.hovered_bottom);
                assert!(!hud.hovered_preview);
                assert!(!hud.hovered_close_btn);
                assert!(!hud.closing);
            });

            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn hud_box_applies_opacity_once_with_single_bordered_quad() {
        for theme in [Theme::light(), Theme::dark()] {
            let op = 0.42_f32;
            let mut el = hud_box(&theme, op, None, div());
            let style = el.style();
            assert_eq!(style.opacity, Some(op));
            assert_eq!(
                style.background,
                Some(gpui::Fill::Color(rgba(theme.bg_elevated).into()))
            );
            assert_eq!(
                style.border_color,
                Some(rgba(hud_border_color(&theme)).into())
            );
            assert_eq!(style.border_widths.top, Some(px(1.).into()));
            assert_eq!(style.border_widths.right, Some(px(1.).into()));
            assert_eq!(style.border_widths.bottom, Some(px(1.).into()));
            assert_eq!(style.border_widths.left, Some(px(1.).into()));
            assert_eq!(
                style.corner_radii.top_left,
                Some(px(HUD_OUTER_RADIUS).into())
            );
            assert_eq!(
                style.corner_radii.bottom_right,
                Some(px(HUD_OUTER_RADIUS).into())
            );
        }
    }

    #[test]
    fn right_fade_and_hover_fills_are_gated_during_partial_opacity() {
        for partial_op in [0.0_f32, 0.35, 0.5, 0.85, 0.90] {
            assert_eq!(
                history_right_fade_strength(partial_op),
                0.0,
                "right_fade_k should stay 0 at partial opacity {partial_op}"
            );
            assert_eq!(
                hud_hover_fill_strength(1.0, partial_op),
                0.0,
                "hover fill should stay 0 at partial opacity {partial_op}"
            );
        }

        // Near full opacity, both smoothly ramp in.
        let mid_fade = history_right_fade_strength(0.95);
        assert!(mid_fade > 0.0 && mid_fade < 1.0);
        let mid_hover = hud_hover_fill_strength(0.8, 0.95);
        assert!(mid_hover > 0.0 && mid_hover < 0.8);

        // At full opacity, both reach their full values.
        assert_eq!(history_right_fade_strength(1.0), 1.0);
        assert_eq!(hud_hover_fill_strength(1.0, 1.0), 1.0);
        assert_eq!(hud_hover_fill_strength(0.5, 1.0), 0.5);
        assert_eq!(hud_hover_fill_strength(0.0, 1.0), 0.0);
    }

    #[test]
    fn hud_box_bounds_slot_tracks_outer_border_box() {
        gpui_platform::headless().run(|cx| {
            theme::init(cx, Some(theme::ThemeMode::Dark));
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(make_bounds(
                            0.0, 0.0, HUD_WIN_W, HUD_WIN_H,
                        ))),
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| make_test_hud(VoiceTypingHudMode::Listening)),
                )
                .expect("headless window");

            cx.update_window(win.into(), |_, window, cx| {
                let _ = window.draw(cx);
            })
            .unwrap();

            // `render_waveform_pill` sets inner height to 30px; with 1px border on top and
            // bottom, the outer border-box height must be 32px.
            win.read_with(cx, |hud, _| {
                let bounds = hud
                    .container_bounds
                    .waveform_pill
                    .get()
                    .expect("waveform pill bounds should be recorded");
                assert!(
                    (bounds.size.height.as_f32() - 32.0).abs() < 0.01,
                    "expected outer border-box height 32.0 (30px inner + 2px border), got {}",
                    bounds.size.height.as_f32()
                );
            })
            .unwrap();

            let _ = win.update(cx, |_, window, _| window.remove_window());
            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn render_skips_hud_box_when_root_opacity_at_or_below_threshold() {
        gpui_platform::headless().run(|cx| {
            theme::init(cx, Some(theme::ThemeMode::Dark));

            for (mode, expected_visible_rects) in [
                (VoiceTypingHudMode::Listening, 1usize),
                (
                    VoiceTypingHudMode::Copied {
                        text: "Hello world".into(),
                    },
                    2usize,
                ),
                (
                    VoiceTypingHudMode::Error {
                        message: "Mic error".into(),
                    },
                    1usize,
                ),
            ] {
                let win = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(make_bounds(
                                0.0, 0.0, HUD_WIN_W, HUD_WIN_H,
                            ))),
                            ..Default::default()
                        },
                        move |_, cx| {
                            cx.new(|_| {
                                let mut hud = make_test_hud(mode);
                                hud.opacity = 0.0;
                                hud
                            })
                        },
                    )
                    .expect("headless window");

                // Initial frame at opacity 0.0 (root_op == 0.0 <= 0.005): must skip hud_box.
                win.read_with(cx, |hud, _| {
                    assert!(smoothstep(hud.opacity) <= 0.005);
                })
                .unwrap();
                cx.update_window(win.into(), |_, window, cx| {
                    let _ = window.draw(cx);
                })
                .unwrap();
                win.read_with(cx, |hud, _| {
                    assert!(
                        hud.container_bounds.visible_region_rects().is_empty(),
                        "zero-opacity frame should not paint any hud_box containers"
                    );
                })
                .unwrap();

                // Once opacity is visible (root_op == 1.0 > 0.005), hud_box containers paint.
                win.update(cx, |hud, _, _| {
                    hud.opacity = 1.0;
                })
                .unwrap();
                cx.update_window(win.into(), |_, window, cx| {
                    let _ = window.draw(cx);
                })
                .unwrap();
                win.read_with(cx, |hud, _| {
                    assert_eq!(
                        hud.container_bounds.visible_region_rects().len(),
                        expected_visible_rects
                    );
                })
                .unwrap();

                let _ = win.update(cx, |_, window, _| window.remove_window());
            }

            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn closing_before_first_tick_finishes_without_revealing() {
        let mut hud = make_test_hud(VoiceTypingHudMode::Listening);
        hud.opacity = 0.0;
        hud.revealed = false;
        hud.closing = true;

        assert!(
            !hud.advance_tick(Duration::from_millis(16), None)
                .keep_going
        );
        assert!(!hud.revealed);
    }

    #[test]
    fn extract_win32_hwnd_returns_none_on_headless_window() {
        gpui_platform::headless().run(|cx| {
            theme::init(cx, Some(theme::ThemeMode::Dark));
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(make_bounds(
                            0.0, 0.0, HUD_WIN_W, HUD_WIN_H,
                        ))),
                        show: false,
                        ..Default::default()
                    },
                    |window, cx| {
                        assert_eq!(extract_win32_hwnd(window), None);
                        cx.new(|_| make_test_hud(VoiceTypingHudMode::Listening))
                    },
                )
                .expect("headless window");
            let _ = win.update(cx, |_, window, _| window.remove_window());

            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn prepaint_synchronously_updates_hit_test_regions_across_opacity_and_panel_transitions() {
        gpui_platform::headless().run(|cx| {
            theme::init(cx, Some(theme::ThemeMode::Dark));
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(make_bounds(
                            0.0, 0.0, HUD_WIN_W, HUD_WIN_H,
                        ))),
                        ..Default::default()
                    },
                    |_, cx| {
                        cx.new(|_| {
                            let mut hud = make_test_hud(VoiceTypingHudMode::Copied {
                                text: "Hello world".into(),
                            });
                            hud.opacity = 0.0;
                            hud.preview_dismissed = true;
                            hud.displayed_upper = UpperPanel::None;
                            hud.upper_op = 0.0;
                            hud
                        })
                    },
                )
                .expect("headless window");

            // Frame 1 (opacity 0.0): prepaint must synchronously sync an empty hit-test list.
            let _ = crate::voice_typing_os::take_test_hit_test_regions();
            cx.update_window(win.into(), |_, window, cx| {
                let _ = window.draw(cx);
            })
            .unwrap();
            let synced_zero = crate::voice_typing_os::take_test_hit_test_regions()
                .expect("prepaint should sync hit-test regions on zero-opacity frame");
            assert!(synced_zero.is_empty());

            // Frame 2 (visible bottom pill only): prepaint synchronously publishes 1 rect.
            win.update(cx, |hud, _, _| {
                hud.opacity = 1.0;
            })
            .unwrap();
            cx.update_window(win.into(), |_, window, cx| {
                let _ = window.draw(cx);
            })
            .unwrap();
            let synced_bottom = crate::voice_typing_os::take_test_hit_test_regions()
                .expect("prepaint should sync bottom pill hit-test region");
            assert_eq!(synced_bottom.len(), 1);
            assert!(synced_bottom[0].width > 0.0 && synced_bottom[0].height > 0.0);

            // Frame 3 (transition to History card): expanded bounds are synced on the very first frame.
            win.update(cx, |hud, _, _| {
                hud.mode = VoiceTypingHudMode::History;
                hud.displayed_upper = UpperPanel::History;
                hud.upper_op = 1.0;
            })
            .unwrap();
            cx.update_window(win.into(), |_, window, cx| {
                let _ = window.draw(cx);
            })
            .unwrap();
            let synced_history = crate::voice_typing_os::take_test_hit_test_regions()
                .expect("prepaint should sync expanded history card + bottom pill on first frame");
            assert_eq!(synced_history.len(), 2);
            assert!(
                synced_history
                    .iter()
                    .all(|r| r.width > 0.0 && r.height > 0.0)
            );

            let _ = win.update(cx, |_, window, _| window.remove_window());
            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn dismissing_preview_pill_releases_bounds_and_resumes_countdown_during_fadeout() {
        gpui_platform::headless().run(|cx| {
            theme::init(cx, Some(theme::ThemeMode::Dark));
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(make_bounds(
                            0.0, 0.0, HUD_WIN_W, HUD_WIN_H,
                        ))),
                        ..Default::default()
                    },
                    |_, cx| {
                        cx.new(|_| {
                            make_test_hud(VoiceTypingHudMode::Copied {
                                text: "Hello world".into(),
                            })
                        })
                    },
                )
                .expect("headless window");

            // Frame 1: active preview pill + bottom pill both register bounds.
            let _ = crate::voice_typing_os::take_test_hit_test_regions();
            cx.update_window(win.into(), |_, window, cx| {
                let _ = window.draw(cx);
            })
            .unwrap();
            let active_rects = crate::voice_typing_os::take_test_hit_test_regions()
                .expect("prepaint should sync active preview + bottom pill");
            assert_eq!(active_rects.len(), 2);
            let old_preview_bounds = win
                .read_with(cx, |hud, _| hud.container_bounds.preview_pill.get())
                .unwrap()
                .expect("preview pill bounds should be registered when active");

            // Dismiss preview pill; it is still fading out (upper_op > 0.01, displayed_upper == Preview).
            win.update(cx, |hud, _, _| {
                hud.preview_dismissed = true;
                hud.upper_op = 0.87;
                hud.hovered_preview = true;
                hud.hovered_close_btn = true;
            })
            .unwrap();
            cx.update_window(win.into(), |_, window, cx| {
                let _ = window.draw(cx);
            })
            .unwrap();

            let fading_rects = crate::voice_typing_os::take_test_hit_test_regions()
                .expect("prepaint should sync reduced hit-test rects on dismissal");
            assert_eq!(fading_rects.len(), 1);

            // Cursor stays over the old preview pill coordinates; countdown must resume immediately.
            let cursor_in_old_preview = (
                old_preview_bounds.origin.x.as_f32() + 10.0,
                old_preview_bounds.origin.y.as_f32() + 10.0,
            );
            win.update(cx, |hud, _, _| {
                assert!(hud.container_bounds.preview_pill.get().is_none());
                assert!(
                    hud.advance_tick(Duration::from_millis(16), Some(cursor_in_old_preview))
                        .keep_going
                );
                assert!(!hud.hovered_preview);
                assert!(!hud.hovered_close_btn);
                assert_eq!(hud.non_hovered_elapsed, Duration::from_millis(16));
            })
            .unwrap();

            let _ = win.update(cx, |_, window, _| window.remove_window());
            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn switching_away_from_history_releases_history_card_bounds_during_fadeout() {
        gpui_platform::headless().run(|cx| {
            theme::init(cx, Some(theme::ThemeMode::Dark));
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(make_bounds(
                            0.0, 0.0, HUD_WIN_W, HUD_WIN_H,
                        ))),
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| make_test_hud(VoiceTypingHudMode::History)),
                )
                .expect("headless window");

            let _ = crate::voice_typing_os::take_test_hit_test_regions();
            cx.update_window(win.into(), |_, window, cx| {
                let _ = window.draw(cx);
            })
            .unwrap();
            assert_eq!(
                crate::voice_typing_os::take_test_hit_test_regions()
                    .unwrap()
                    .len(),
                2
            );

            // Switch away from History while History card is still fading out.
            win.update(cx, |hud, _, _| {
                hud.last_copied_text = Some("Prev".into());
                hud.mode = VoiceTypingHudMode::Copied {
                    text: "Prev".into(),
                };
                hud.preview_dismissed = true;
                hud.upper_op = 0.87;
            })
            .unwrap();
            cx.update_window(win.into(), |_, window, cx| {
                let _ = window.draw(cx);
            })
            .unwrap();
            assert_eq!(
                crate::voice_typing_os::take_test_hit_test_regions()
                    .unwrap()
                    .len(),
                1
            );
            win.read_with(cx, |hud, _| {
                assert!(hud.container_bounds.history_card.get().is_none());
            })
            .unwrap();

            let _ = win.update(cx, |_, window, _| window.remove_window());
            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn history_row_leave_does_not_clobber_newly_entered_row() {
        let mut hud = make_test_hud(VoiceTypingHudMode::History);

        assert!(hud.handle_history_row_hover(1, true));
        assert_eq!(hud.hovered_history_id, Some(1));

        // Rapid cursor move enters row 2 before row 1 fires its leave event.
        assert!(hud.handle_history_row_hover(2, true));
        assert_eq!(hud.hovered_history_id, Some(2));

        // Stale leave from row 1 must NOT clear row 2's highlight.
        assert!(!hud.handle_history_row_hover(1, false));
        assert_eq!(hud.hovered_history_id, Some(2));

        // Leaving row 2 clears hovered_history_id.
        assert!(hud.handle_history_row_hover(2, false));
        assert_eq!(hud.hovered_history_id, None);
    }

    #[test]
    fn large_tick_delta_clamps_dt_so_copied_and_error_do_not_dismiss_in_one_tick() {
        let mut copied = make_test_hud(VoiceTypingHudMode::Copied {
            text: "Transcript".into(),
        });
        let after_stall = copied.last_tick_at + Duration::from_secs(5);
        assert!(
            copied
                .tick_from_instant(after_stall, Some((10.0, 10.0)))
                .keep_going
        );
        assert_eq!(copied.non_hovered_elapsed, MAX_TICK_DT);
        assert!(!copied.preview_dismissed);
        assert!(!copied.closing);

        let mut err = make_test_hud(VoiceTypingHudMode::Error {
            message: "Mic error".into(),
        });
        let after_err_stall = err.last_tick_at + Duration::from_secs(5);
        assert!(
            err.tick_from_instant(after_err_stall, Some((10.0, 10.0)))
                .keep_going
        );
        assert_eq!(err.non_hovered_elapsed, MAX_TICK_DT);
        assert!(!err.closing);
    }

    #[test]
    fn settled_history_and_hovered_pills_skip_redundant_renders_and_use_adaptive_delays() {
        // 1. Settled unhovered History -> needs_render == false, next_delay == 250ms
        let mut hist = make_test_hud(VoiceTypingHudMode::History);
        hist.history = vec![VoiceTypingHistoryEntry {
            id: 1,
            text: "Hello".into(),
            created_at: 1_000,
        }];
        hist.last_history_ts_buckets = compute_history_ts_buckets(&hist.history, 1_010);
        hist.container_bounds
            .bottom_pill
            .set(Some(make_bounds(120.0, 234.0, 104.0, 32.0)));
        hist.container_bounds
            .history_card
            .set(Some(make_bounds(16.0, 40.0, 312.0, 186.0)));

        let idle_outcome = hist.advance_tick_at_ts(
            Duration::from_millis(250),
            Some((10.0, 10.0)),
            1_010,
        );
        assert!(idle_outcome.keep_going);
        assert!(!idle_outcome.needs_render);
        assert_eq!(idle_outcome.next_delay, HISTORY_IDLE_TICK_DELAY);

        // When relative timestamp rolls over (10s -> 11s), needs_render becomes true.
        let tick_ts_outcome = hist.advance_tick_at_ts(
            Duration::from_millis(250),
            Some((10.0, 10.0)),
            1_011,
        );
        assert!(tick_ts_outcome.keep_going);
        assert!(tick_ts_outcome.needs_render);
        assert_eq!(tick_ts_outcome.next_delay, HISTORY_IDLE_TICK_DELAY);

        // 2. Settled hovered Copied pill -> needs_render == false, next_delay <= 100ms
        let mut copied = make_test_hud(VoiceTypingHudMode::Copied {
            text: "Transcript".into(),
        });
        copied
            .container_bounds
            .bottom_pill
            .set(Some(make_bounds(120.0, 234.0, 104.0, 32.0)));
        copied
            .container_bounds
            .preview_pill
            .set(Some(make_bounds(60.0, 190.0, 224.0, 36.0)));

        let hovered_outcome = copied.advance_tick_at_ts(
            Duration::from_millis(16),
            Some((150.0, 250.0)),
            1_010,
        );
        assert!(hovered_outcome.keep_going);
        assert!(!hovered_outcome.needs_render);
        assert!(hovered_outcome.next_delay <= MAX_TICK_DT);

        // 3. Unhovered Copied pill in countdown -> needs_render == false, next_delay <= 100ms
        let countdown_outcome = copied.advance_tick_at_ts(
            Duration::from_millis(80),
            Some((10.0, 10.0)),
            1_010,
        );
        assert!(countdown_outcome.keep_going);
        assert!(!countdown_outcome.needs_render);
        assert!(countdown_outcome.next_delay <= MAX_TICK_DT);

        // 4. Listening & Transcribing -> always needs_render == true, next_delay == 16ms
        for mode in [
            VoiceTypingHudMode::Listening,
            VoiceTypingHudMode::Transcribing,
        ] {
            let mut active = make_test_hud(mode);
            let outcome = active.advance_tick_at_ts(Duration::from_millis(16), None, 1_010);
            assert!(outcome.keep_going);
            assert!(outcome.needs_render);
            assert_eq!(outcome.next_delay, ACTIVE_TICK_DELAY);
        }
    }

    #[test]
    fn reposition_to_active_monitor_moves_hud_to_active_monitor_work_area() {
        let work_area = (1920.0_f32, 0.0_f32, 1706.0_f32, 920.0_f32);
        let (expected_x, expected_y) = hud_origin_for_work_area(work_area);
        let repositioned = Rc::new(Cell::new(None));
        let repositioned_out = Rc::clone(&repositioned);

        gpui_platform::headless().run(move |cx| {
            theme::init(cx, Some(theme::ThemeMode::Dark));
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(make_bounds(
                            0.0, 0.0, HUD_WIN_W, HUD_WIN_H,
                        ))),
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| make_test_hud(VoiceTypingHudMode::Listening)),
                )
                .expect("headless window");

            crate::voice_typing_os::set_test_active_monitor_work_area(Some(work_area));
            let _ = crate::voice_typing_os::take_test_reposition();

            win.update(cx, |hud, _, cx| {
                hud.reposition_to_active_monitor(cx);
                // Must be deferred onto foreground_executor, not called synchronously inside update.
                assert_eq!(crate::voice_typing_os::take_test_reposition(), None);
            })
            .unwrap();

            cx.foreground_executor()
                .spawn(async move {
                    repositioned_out.set(crate::voice_typing_os::take_test_reposition());
                    crate::voice_typing_os::set_test_active_monitor_work_area(None);
                })
                .detach();

            let _ = win.update(cx, |_, window, _| window.remove_window());
            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });

        assert_eq!(
            repositioned.get(),
            Some((expected_x, expected_y, HUD_WIN_W, HUD_WIN_H))
        );
    }

    #[test]
    fn history_and_copied_to_pasted_fade_out_upper_panel_and_clear_bounds_immediately() {
        gpui_platform::headless().run(|cx| {
            theme::init(cx, Some(theme::ThemeMode::Dark));

            for (initial_mode, expected_upper) in [
                (VoiceTypingHudMode::History, UpperPanel::History),
                (
                    VoiceTypingHudMode::Copied {
                        text: "Hello world".into(),
                    },
                    UpperPanel::Preview,
                ),
            ] {
                let win = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(make_bounds(
                                0.0, 0.0, HUD_WIN_W, HUD_WIN_H,
                            ))),
                            ..Default::default()
                        },
                        move |_, cx| cx.new(|_| make_test_hud(initial_mode)),
                    )
                    .expect("headless window");

                // Frame 1: active upper panel + bottom pill register 2 hit-test regions.
                let _ = crate::voice_typing_os::take_test_hit_test_regions();
                cx.update_window(win.into(), |_, window, cx| {
                    let _ = window.draw(cx);
                })
                .unwrap();
                assert_eq!(
                    crate::voice_typing_os::take_test_hit_test_regions()
                        .unwrap()
                        .len(),
                    2
                );
                win.read_with(cx, |hud, _| {
                    assert_eq!(
                        hud.stacked_upper_render_state(1.0),
                        (expected_upper, 1.0, true)
                    );
                })
                .unwrap();

                // Transition to Pasted: upper panel must remain rendered while fading out
                // (`eff_upper_op > 0.01`), with `track_upper == false` so hit-test bounds drop immediately.
                win.update(cx, |hud, _, cx| {
                    hud.set_mode(VoiceTypingHudMode::Pasted, None, cx);
                })
                .unwrap();

                win.update(cx, |hud, _, _| {
                    let outcome = hud.advance_tick(Duration::from_millis(16), Some((10.0, 10.0)));
                    assert!(outcome.keep_going);
                    assert!(outcome.needs_render);
                    assert_eq!(outcome.next_delay, ACTIVE_TICK_DELAY);

                    let (displayed, eff_op, track_upper) = hud.stacked_upper_render_state(1.0);
                    assert_eq!(displayed, expected_upper);
                    assert!(
                        eff_op > 0.01 && eff_op < 1.0,
                        "expected intermediate fade opacity for {expected_upper:?}, got {eff_op}"
                    );
                    assert!(!track_upper);
                })
                .unwrap();

                cx.update_window(win.into(), |_, window, cx| {
                    let _ = window.draw(cx);
                })
                .unwrap();
                assert_eq!(
                    crate::voice_typing_os::take_test_hit_test_regions()
                        .unwrap()
                        .len(),
                    1
                );
                win.read_with(cx, |hud, _| {
                    assert!(hud.container_bounds.bottom_pill.get().is_some());
                    assert!(hud.container_bounds.history_card.get().is_none());
                    assert!(hud.container_bounds.preview_pill.get().is_none());
                })
                .unwrap();

                // Remaining fade ticks smoothly step `upper_op` to 0.0 and clear `displayed_upper`.
                win.update(cx, |hud, _, _| {
                    for _ in 0..10 {
                        assert!(
                            hud.advance_tick(Duration::from_millis(16), Some((10.0, 10.0)))
                                .keep_going
                        );
                    }
                    assert_eq!(hud.displayed_upper, UpperPanel::None);
                    assert_eq!(hud.upper_op, 0.0);
                    assert_eq!(
                        hud.stacked_upper_render_state(1.0),
                        (UpperPanel::None, 0.0, true)
                    );
                })
                .unwrap();

                let _ = win.update(cx, |_, window, _| window.remove_window());
            }

            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn hud_anim_wakeup_and_sleep_or_wake_future_are_race_free() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::Wake;

        struct CountingWaker(AtomicUsize);
        impl Wake for CountingWaker {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
            fn wake_by_ref(self: &Arc<Self>) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        struct PendingTimer;
        impl Future for PendingTimer {
            type Output = ();
            fn poll(self: Pin<&mut Self>, _cx: &mut TaskContext<'_>) -> Poll<()> {
                Poll::Pending
            }
        }

        struct ReadyTimer;
        impl Future for ReadyTimer {
            type Output = ();
            fn poll(self: Pin<&mut Self>, _cx: &mut TaskContext<'_>) -> Poll<()> {
                Poll::Ready(())
            }
        }

        let counter = Arc::new(CountingWaker(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&counter));
        let mut task_cx = TaskContext::from_waker(&waker);

        // 1. Wake before first poll is not lost and is consumed once.
        let wakeup = Arc::new(HudAnimWakeup::new());
        wakeup.wake();
        wakeup.wake(); // coalesced
        let mut fut1 = wakeup.sleep_or_wake(PendingTimer);
        assert_eq!(Pin::new(&mut fut1).poll(&mut task_cx), Poll::Ready(()));
        drop(fut1);

        let mut fut2 = wakeup.sleep_or_wake(PendingTimer);
        assert_eq!(Pin::new(&mut fut2).poll(&mut task_cx), Poll::Pending);

        // 2. Wake while pending notifies the registered waker and resolves next poll.
        assert_eq!(counter.0.load(Ordering::SeqCst), 0);
        wakeup.wake();
        assert_eq!(counter.0.load(Ordering::SeqCst), 1);
        assert_eq!(Pin::new(&mut fut2).poll(&mut task_cx), Poll::Ready(()));
        drop(fut2);

        // 3. Ready timer resolves without requiring a wakeup.
        let mut fut3 = wakeup.sleep_or_wake(ReadyTimer);
        assert_eq!(Pin::new(&mut fut3).poll(&mut task_cx), Poll::Ready(()));
        drop(fut3);

        // 4. `set_mode` and `start_closing` wake a sleeping `sleep_or_wake` future immediately.
        let woke_on_set_mode = Arc::new(AtomicUsize::new(0));
        let woke_on_set_mode_task = Arc::clone(&woke_on_set_mode);
        let woke_on_start_closing = Arc::new(AtomicUsize::new(0));
        let woke_on_start_closing_task = Arc::clone(&woke_on_start_closing);

        gpui_platform::headless().run(move |cx| {
            theme::init(cx, Some(theme::ThemeMode::Dark));
            let view = cx.new(|_| {
                make_test_hud(VoiceTypingHudMode::Copied {
                    text: "Hello".into(),
                })
            });
            let anim_wakeup = view.read(cx).anim_wakeup.clone();

            let wakeup_for_task = Arc::clone(&anim_wakeup);
            cx.spawn(async move |cx| {
                // First long sleep interrupted by `set_mode`.
                wakeup_for_task
                    .sleep_or_wake(cx.background_executor().timer(Duration::from_secs(10)))
                    .await;
                woke_on_set_mode_task.fetch_add(1, Ordering::SeqCst);

                // Second long sleep interrupted by `start_closing`.
                wakeup_for_task
                    .sleep_or_wake(cx.background_executor().timer(Duration::from_secs(10)))
                    .await;
                woke_on_start_closing_task.fetch_add(1, Ordering::SeqCst);

                cx.update(|cx| cx.quit());
            })
            .detach();

            cx.spawn(async move |cx| {
                // Yield once so the waiter registers its waker, then wake via `set_mode`.
                cx.background_executor()
                    .timer(Duration::from_millis(5))
                    .await;
                let _ = cx.update(|cx| {
                    view.update(cx, |hud, cx| {
                        hud.set_mode(VoiceTypingHudMode::Pasted, None, cx);
                    });
                });

                cx.background_executor()
                    .timer(Duration::from_millis(5))
                    .await;
                let _ = cx.update(|cx| {
                    view.update(cx, |hud, cx| {
                        hud.start_closing(cx);
                    });
                });
            })
            .detach();
        });

        assert_eq!(woke_on_set_mode.load(Ordering::SeqCst), 1);
        assert_eq!(woke_on_start_closing.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn hover_exit_after_hovered_idle_sleep_adds_zero_to_non_hovered_elapsed() {
        let mut hud = make_test_hud(VoiceTypingHudMode::Copied {
            text: "Transcript".into(),
        });
        hud.container_bounds
            .bottom_pill
            .set(Some(make_bounds(120.0, 234.0, 104.0, 32.0)));
        hud.container_bounds
            .preview_pill
            .set(Some(make_bounds(60.0, 190.0, 224.0, 36.0)));

        // Hover over bottom pill until settled -> next_delay == HOVERED_IDLE_TICK_DELAY (100ms).
        let hovered_outcome = hud.advance_tick(Duration::from_millis(16), Some((150.0, 250.0)));
        assert!(hovered_outcome.keep_going);
        assert_eq!(hovered_outcome.next_delay, HOVERED_IDLE_TICK_DELAY);
        assert!(hud.was_hovering_pill);
        assert_eq!(hud.non_hovered_elapsed, Duration::ZERO);

        // Exit hover after a full 100ms HOVERED_IDLE_TICK_DELAY sleep -> adds Duration::ZERO.
        let exit_outcome = hud.advance_tick(HOVERED_IDLE_TICK_DELAY, Some((10.0, 10.0)));
        assert!(exit_outcome.keep_going);
        assert!(!hud.was_hovering_pill);
        assert_eq!(hud.non_hovered_elapsed, Duration::ZERO);
        assert_eq!(exit_outcome.next_delay, COUNTDOWN_TICK_DELAY);

        // Subsequent unhovered tick resumes countdown accumulation normally.
        let resume_outcome = hud.advance_tick(COUNTDOWN_TICK_DELAY, Some((10.0, 10.0)));
        assert!(resume_outcome.keep_going);
        assert_eq!(hud.non_hovered_elapsed, COUNTDOWN_TICK_DELAY);
    }

    #[test]
    fn in_place_history_toggle_preserves_bottom_hover_without_os_cursor() {
        gpui_platform::headless().run(|cx| {
            theme::init(cx, Some(theme::ThemeMode::Light));
            let view = cx.new(|_| {
                let mut hud = make_test_hud(VoiceTypingHudMode::Copied {
                    text: "Transcript".into(),
                });
                hud.container_bounds
                    .bottom_pill
                    .set(Some(make_bounds(120.0, 234.0, 104.0, 32.0)));
                hud.container_bounds
                    .preview_pill
                    .set(Some(make_bounds(60.0, 190.0, 224.0, 36.0)));
                hud.non_hovered_elapsed = Duration::from_millis(1500);
                hud.hovered_bottom = true;
                hud.hovered_history_btn = true;
                hud.history_btn_hov = 1.0;
                hud.was_hovering_pill = true;
                hud.hovered_preview = true;
                hud.hovered_close_btn = true;
                hud.hovered_history_card = true;
                hud.hovered_history_id = Some(7);
                hud.hovered_error = true;
                hud
            });

            view.update(cx, |hud, cx| {
                // Toggle Copied -> History while hovering bottom pill / history button.
                hud.toggle_history(cx);
                assert!(matches!(hud.mode, VoiceTypingHudMode::History));
                assert_eq!(hud.non_hovered_elapsed, Duration::ZERO);
                assert!(hud.hovered_bottom);
                assert!(hud.hovered_history_btn);
                assert!(hud.was_hovering_pill);
                assert!(!hud.hovered_preview);
                assert!(!hud.hovered_history_card);
                assert!(!hud.hovered_error);
                assert!(!hud.hovered_close_btn);
                assert_eq!(hud.hovered_history_id, None);

                let tick = hud.advance_tick(Duration::from_millis(16), None);
                assert!(tick.keep_going);
                assert!(hud.hovered_bottom);
                assert!(hud.hovered_history_btn);
                assert_eq!(hud.history_btn_hov, 1.0);
                assert_eq!(hud.non_hovered_elapsed, Duration::ZERO);

                // Simulate stale history card hover before toggling History -> Copied.
                hud.hovered_history_card = true;
                hud.hovered_history_id = Some(9);
                hud.toggle_history(cx);
                assert!(matches!(hud.mode, VoiceTypingHudMode::Copied { .. }));
                assert!(hud.preview_dismissed);
                assert_eq!(hud.non_hovered_elapsed, Duration::ZERO);
                assert!(hud.hovered_bottom);
                assert!(hud.hovered_history_btn);
                assert!(hud.was_hovering_pill);
                assert!(!hud.hovered_history_card);
                assert_eq!(hud.hovered_history_id, None);

                // Auto-hide stays paused and button hover stays active while cursor stays on pill.
                for _ in 0..250 {
                    assert!(hud.advance_tick(Duration::from_millis(20), None).keep_going);
                }
                assert!(hud.hovered_bottom);
                assert!(hud.hovered_history_btn);
                assert_eq!(hud.history_btn_hov, 1.0);
                assert_eq!(hud.non_hovered_elapsed, Duration::ZERO);
                assert!(!hud.closing);

                // Leaving the bottom pill clears hover and resumes auto-hide on schedule.
                hud.hovered_bottom = false;
                hud.hovered_history_btn = false;
                assert!(hud.advance_tick(Duration::from_millis(16), None).keep_going);
                assert!(!hud.was_hovering_pill);
                assert!(hud.history_btn_hov < 1.0);
                assert_eq!(hud.non_hovered_elapsed, Duration::ZERO);

                assert!(hud.advance_tick(Duration::from_millis(3800), None).keep_going);
                assert!(hud.closing);
            });

            // Verify `set_mode` clears preserved bottom hover and resumes auto-hide without os_cursor.
            view.update(cx, |hud, cx| {
                hud.hovered_bottom = true;
                hud.hovered_history_btn = true;
                hud.history_btn_hov = 1.0;
                hud.was_hovering_pill = true;

                hud.set_mode(VoiceTypingHudMode::Pasted, None, cx);
                assert!(!hud.hovered_bottom);
                assert!(!hud.hovered_history_btn);
                assert!(!hud.was_hovering_pill);
                assert_eq!(hud.non_hovered_elapsed, Duration::ZERO);

                assert!(hud.advance_tick(Duration::from_millis(1150), None).keep_going);
                assert!(hud.history_btn_hov < 1.0);
                assert!(hud.closing);
            });

            // Verify toggling off History without a prior bottom state still closes the HUD.
            let history_only = cx.new(|_| make_test_hud(VoiceTypingHudMode::History));
            history_only.update(cx, |hud, cx| {
                assert!(!hud.bottom_is_pasted);
                assert!(hud.last_copied_text.is_none());
                hud.toggle_history(cx);
                assert!(hud.closing);
            });

            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn in_place_history_toggle_preserves_bottom_hover_with_os_cursor() {
        gpui_platform::headless().run(|cx| {
            theme::init(cx, Some(theme::ThemeMode::Light));
            let view = cx.new(|_| {
                let mut hud = make_test_hud(VoiceTypingHudMode::Pasted);
                hud.container_bounds
                    .bottom_pill
                    .set(Some(make_bounds(120.0, 234.0, 104.0, 32.0)));
                hud.non_hovered_elapsed = Duration::from_millis(600);
                hud.hovered_bottom = true;
                hud.hovered_history_btn = true;
                hud.history_btn_hov = 1.0;
                hud.was_hovering_pill = true;
                hud.hovered_history_card = true;
                hud.hovered_history_id = Some(3);
                hud
            });

            let inside_bottom = Some((150.0, 250.0));
            let outside_hud = Some((10.0, 10.0));

            view.update(cx, |hud, cx| {
                // Toggle Pasted -> History while cursor is over bottom pill.
                hud.toggle_history(cx);
                assert!(matches!(hud.mode, VoiceTypingHudMode::History));
                assert!(hud.hovered_bottom);
                assert!(hud.hovered_history_btn);
                assert!(hud.was_hovering_pill);
                assert!(!hud.hovered_history_card);
                assert_eq!(hud.hovered_history_id, None);
                assert_eq!(hud.non_hovered_elapsed, Duration::ZERO);

                assert!(
                    hud.advance_tick(Duration::from_millis(16), inside_bottom)
                        .keep_going
                );
                assert!(hud.hovered_bottom);
                assert!(hud.hovered_history_btn);
                assert_eq!(hud.history_btn_hov, 1.0);

                // Toggle History -> Pasted while cursor stays over bottom pill.
                hud.hovered_history_card = true;
                hud.hovered_history_id = Some(11);
                hud.toggle_history(cx);
                assert!(matches!(hud.mode, VoiceTypingHudMode::Pasted));
                assert!(hud.hovered_bottom);
                assert!(hud.hovered_history_btn);
                assert!(hud.was_hovering_pill);
                assert!(!hud.hovered_history_card);
                assert_eq!(hud.hovered_history_id, None);
                assert_eq!(hud.non_hovered_elapsed, Duration::ZERO);

                for _ in 0..100 {
                    assert!(
                        hud.advance_tick(Duration::from_millis(20), inside_bottom)
                            .keep_going
                    );
                }
                assert!(hud.hovered_bottom);
                assert!(hud.hovered_history_btn);
                assert_eq!(hud.history_btn_hov, 1.0);
                assert_eq!(hud.non_hovered_elapsed, Duration::ZERO);
                assert!(!hud.closing);

                // Moving cursor outside the bottom pill clears hover and resumes auto-hide.
                assert!(
                    hud.advance_tick(Duration::from_millis(16), outside_hud)
                        .keep_going
                );
                assert!(!hud.hovered_bottom);
                assert!(!hud.hovered_history_btn);
                assert!(!hud.was_hovering_pill);
                assert!(hud.history_btn_hov < 1.0);
                assert_eq!(hud.non_hovered_elapsed, Duration::ZERO);

                assert!(
                    hud.advance_tick(Duration::from_millis(1150), outside_hud)
                        .keep_going
                );
                assert!(hud.closing);
            });

            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn hit_test_uses_rounded_corner_containment_for_all_hud_containers() {
        let bounds = HudContainerBounds::default();
        let bottom = make_bounds(120.0, 234.0, 104.0, 32.0);
        let preview = make_bounds(60.0, 190.0, 224.0, 36.0);
        let history = make_bounds(16.0, 40.0, 312.0, 140.0);
        let error = make_bounds(80.0, 10.0, 184.0, 28.0);

        bounds.bottom_pill.set(Some(bottom));
        bounds.preview_pill.set(Some(preview));
        bounds.history_card.set(Some(history));
        bounds.error_pill.set(Some(error));

        let cases: [(&str, Bounds<Pixels>, fn(HudHoverHit) -> bool); 4] = [
            ("bottom_pill", bottom, |h| h.bottom_pill),
            ("preview_pill", preview, |h| h.preview_pill),
            ("history_card", history, |h| h.history_card),
            ("error_pill", error, |h| h.error_pill),
        ];

        for (name, rect, select) in cases {
            let x = rect.origin.x.as_f32();
            let y = rect.origin.y.as_f32();
            let right = x + rect.size.width.as_f32();
            let bottom_y = y + rect.size.height.as_f32();

            // All four outer transparent corner cutouts (dx = 10, dy = 10 -> 200 > 12^2 = 144).
            for (corner, (cx, cy)) in [
                ("top-left", (x + 2.0, y + 2.0)),
                ("top-right", (right - 2.0, y + 2.0)),
                ("bottom-left", (x + 2.0, bottom_y - 2.0)),
                ("bottom-right", (right - 2.0, bottom_y - 2.0)),
            ] {
                let hit = bounds.hit_test(point(px(cx), px(cy)));
                assert!(
                    !select(hit),
                    "{name} {corner} corner cutout ({cx}, {cy}) should not hit"
                );
                assert!(
                    !hit.any(),
                    "{name} {corner} corner cutout ({cx}, {cy}) should not hit any container"
                );
            }

            // All four interior arc points just inside the 12px rounded corner (dx = 8, dy = 8 -> 128 <= 144).
            for (corner, (cx, cy)) in [
                ("top-left", (x + 4.0, y + 4.0)),
                ("top-right", (right - 4.0, y + 4.0)),
                ("bottom-left", (x + 4.0, bottom_y - 4.0)),
                ("bottom-right", (right - 4.0, bottom_y - 4.0)),
            ] {
                let hit = bounds.hit_test(point(px(cx), px(cy)));
                assert!(
                    select(hit),
                    "{name} {corner} interior arc point ({cx}, {cy}) should hit"
                );
            }

            // Container center point.
            let center_x = x + rect.size.width.as_f32() * 0.5;
            let center_y = y + rect.size.height.as_f32() * 0.5;
            let center_hit = bounds.hit_test(point(px(center_x), px(center_y)));
            assert!(
                select(center_hit),
                "{name} center ({center_x}, {center_y}) should hit"
            );
        }
    }

    #[test]
    fn transparent_corner_cutouts_do_not_pause_auto_dismiss_timers() {
        let mut hud = make_test_hud(VoiceTypingHudMode::Pasted);
        let pill = make_bounds(120.0, 234.0, 104.0, 32.0);
        hud.container_bounds.bottom_pill.set(Some(pill));

        let x = pill.origin.x.as_f32();
        let y = pill.origin.y.as_f32();
        let right = x + pill.size.width.as_f32();
        let bottom = y + pill.size.height.as_f32();

        // Cursor in each of the four transparent corner cutouts must not pause auto-dismiss.
        let cutouts = [
            (x + 2.0, y + 2.0),
            (right - 2.0, y + 2.0),
            (x + 2.0, bottom - 2.0),
            (right - 2.0, bottom - 2.0),
        ];
        for (i, cutout) in cutouts.into_iter().enumerate() {
            assert!(
                hud.advance_tick(Duration::from_millis(100), Some(cutout))
                    .keep_going
            );
            assert!(!hud.hovered_bottom);
            assert!(!hud.was_hovering_pill);
            assert_eq!(
                hud.non_hovered_elapsed,
                Duration::from_millis(100 * (i as u64 + 1))
            );
            assert!(!hud.closing);
        }

        // Moving onto an interior arc point pauses the timer.
        let interior_arc = (x + 4.0, y + 4.0);
        assert!(
            hud.advance_tick(Duration::from_millis(500), Some(interior_arc))
                .keep_going
        );
        assert!(hud.hovered_bottom);
        assert_eq!(hud.non_hovered_elapsed, Duration::from_millis(400));
        assert!(!hud.closing);

        // Moving to the center keeps the timer paused.
        let center = (x + 52.0, y + 16.0);
        assert!(
            hud.advance_tick(Duration::from_millis(500), Some(center))
                .keep_going
        );
        assert!(hud.hovered_bottom);
        assert_eq!(hud.non_hovered_elapsed, Duration::from_millis(400));
        assert!(!hud.closing);

        // Returning to a corner cutout exits hover (0ms charged on exit tick) and resumes auto-dismiss.
        let bottom_right_cutout = (right - 2.0, bottom - 2.0);
        assert!(
            hud.advance_tick(Duration::from_millis(16), Some(bottom_right_cutout))
                .keep_going
        );
        assert!(!hud.hovered_bottom);
        assert_eq!(hud.non_hovered_elapsed, Duration::from_millis(400));
        assert!(!hud.closing);

        // Remaining 750ms reaches the 1150ms Pasted auto-dismiss threshold while cursor stays in the cutout.
        assert!(
            hud.advance_tick(Duration::from_millis(750), Some(bottom_right_cutout))
                .keep_going
        );
        assert!(hud.closing);
    }

    #[test]
    fn extract_native_hud_handle_from_raw_supports_win32_and_appkit() {
        let win32_hwnd = std::num::NonZeroIsize::new(0x1234).unwrap();
        let win32_raw = RawWindowHandle::Win32(raw_window_handle::Win32WindowHandle::new(win32_hwnd));
        assert_eq!(extract_native_hud_handle_from_raw(win32_raw), Some(0x1234));

        let ns_view = std::ptr::NonNull::new(0x5678 as *mut std::ffi::c_void).unwrap();
        let appkit_raw =
            RawWindowHandle::AppKit(raw_window_handle::AppKitWindowHandle::new(ns_view));
        assert_eq!(extract_native_hud_handle_from_raw(appkit_raw), Some(0x5678));
    }
}
