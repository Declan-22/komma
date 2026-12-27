//! Floating, always-on-top, non-activating Voice Typing HUD window styled with
//! Komma's active Light / Dark theme:
//! - Listening: themed pill with 9 live mic-reactive accent waveform bars
//! - Transcribing: same 9 bars running a smooth left-to-right shimmer wave
//! - Copied: stacked transcript preview pill (fades out first) + `✓ Copied` pill (fades out ~1.6s later)
//! - History: recent dictations card with dashed dividers, top gradient fade,
//!   right-edge text fade, fixed-width mono timestamps, and flicker-free single-quad fades

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Local;
use gpui::{
    AnyElement, Bounds, Context, FontWeight, MouseButton, Render, WeakEntity, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, point,
    prelude::*, px, rgba, size, svg,
};

use super::ClickableControl;
use super::render_dashed_divider;
use super::root::RootView;
use crate::persist::VoiceTypingHistoryEntry;
use crate::theme::{self, FONT_MONO, FONT_UI, Theme, lerp_rgb, with_alpha};
use crate::voice_typing_engine::VoiceTypingMeter;

const HUD_WIN_W: f32 = 344.0;
const HUD_WIN_H: f32 = 276.0;
const HUD_OUTER_RADIUS: f32 = 12.0;
const HUD_INNER_RADIUS: f32 = 11.0;

const ICON_HUD_CHECK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="2.2" d="M5 13l4 4L19 7" />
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

/// Solid opaque border color blended over `bg_elevated`.
fn solid_hud_border(t: &Theme) -> u32 {
    if t.is_dark() {
        lerp_rgb(t.bg_elevated, 0xffffffff, 0.14)
    } else {
        lerp_rgb(t.bg_elevated, 0x000000ff, 0.14)
    }
}

/// Filled 1px rounded shell (`p(1px)` + `rounded(12px)` outer, `rounded(11px)` inner `bg_elevated`).
/// Uses pure filled rounded quads (no `border_1()` SDF stroke) so rounded corners are 100%
/// razor-smooth on transparent Windows surfaces with zero jaggedness inside or outside.
/// During fades (`op < 1.0`), the outer shell fades smoothly so it never darkens through `bg_elevated`.
fn hud_box(t: &Theme, op: f32, inner: impl IntoElement) -> gpui::Div {
    let border_col = solid_hud_border(t);
    let shell_bg = lerp_rgb(t.bg_elevated, border_col, op);
    div()
        .opacity(op)
        .p(px(1.))
        .rounded(px(HUD_OUTER_RADIUS))
        .bg(rgba(with_alpha(shell_bg, op)))
        // ALLOW_LEFT_MOUSE_DOWN(propagation-guard): keep clicks inside HUD from shifting window
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .rounded(px(HUD_INNER_RADIUS))
                .bg(rgba(t.bg_elevated))
                .overflow_hidden()
                .child(inner),
        )
}

pub struct VoiceTypingHudView {
    root: WeakEntity<RootView>,
    mode: VoiceTypingHudMode,
    last_copied_text: Option<String>,
    meter: Arc<VoiceTypingMeter>,
    history: Vec<VoiceTypingHistoryEntry>,
    opened_at: Instant,
    mode_changed_at: Instant,
    opacity: f32,
    /// Currently displayed upper panel (transitions cleanly to `0.0` before swapping).
    displayed_upper: UpperPanel,
    upper_op: f32,
    preview_dismissed: bool,
    closing: bool,
    hovered_bottom: bool,
    hovered_preview: bool,
    hovered_history_card: bool,
    hovered_history_id: Option<i64>,
    row_hovs: HashMap<i64, f32>,
    hovered_history_btn: bool,
    history_btn_hov: f32,
    hovered_close_btn: bool,
    close_btn_hov: f32,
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
            if let Some((wx, wy, ww, wh)) = crate::voice_typing_os::active_monitor_work_area() {
                (wx + (ww - HUD_WIN_W) * 0.5, wy + wh - HUD_WIN_H - 6.0)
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

        let handle = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: None,
                    focus: false,
                    show: true,
                    kind: WindowKind::PopUp,
                    is_movable: false,
                    is_resizable: false,
                    is_minimizable: false,
                    window_background: WindowBackgroundAppearance::Transparent,
                    ..Default::default()
                },
                move |window, cx| {
                    cx.new(|cx| {
                        let _anim_task =
                            cx.spawn_in(window, async move |this: WeakEntity<Self>, cx| {
                                loop {
                                    cx.background_executor()
                                        .timer(Duration::from_millis(16))
                                        .await;
                                    let keep_going = this
                                        .update_in(cx, |hud: &mut Self, window, cx| {
                                            // 1. Overall HUD fade in / out
                                            if hud.closing {
                                                hud.opacity = (hud.opacity - 0.09).max(0.0);
                                                if hud.opacity <= 0.005 {
                                                    let _ = hud.root.update(cx, |r, _| {
                                                        r.clear_voice_typing_hud_handle();
                                                    });
                                                    window.remove_window();
                                                    return false;
                                                }
                                            } else {
                                                hud.opacity = (hud.opacity + 0.11).min(1.0);
                                            }

                                            // 2. Two-stage auto-dismiss for Copied mode (ONLY paused while
                                            //    hovering an actual visible pill, never empty transparent space!)
                                            let hovering_pill = hud.hovered_bottom
                                                || hud.hovered_preview
                                                || hud.hovered_history_card;
                                            if !hud.closing && !hovering_pill {
                                                let elapsed = hud.mode_changed_at.elapsed();
                                                match hud.mode {
                                                    VoiceTypingHudMode::Copied { .. } => {
                                                        if elapsed >= Duration::from_millis(2200) {
                                                            hud.preview_dismissed = true;
                                                        }
                                                        if elapsed >= Duration::from_millis(3800) {
                                                            hud.closing = true;
                                                        }
                                                    }
                                                    VoiceTypingHudMode::Error { .. }
                                                        if elapsed
                                                            >= Duration::from_millis(3800) =>
                                                    {
                                                        hud.closing = true;
                                                    }
                                                    _ => {}
                                                }
                                            }

                                            // 3. Clean sequential upper-panel fade (fade out to 0 -> swap -> fade in)
                                            let desired_upper = match hud.mode {
                                                VoiceTypingHudMode::History => UpperPanel::History,
                                                VoiceTypingHudMode::Copied { .. }
                                                    if !hud.preview_dismissed
                                                        && hud.last_copied_text.is_some() =>
                                                {
                                                    UpperPanel::Preview
                                                }
                                                _ => UpperPanel::None,
                                            };

                                            if hud.displayed_upper == desired_upper {
                                                let target = if desired_upper == UpperPanel::None {
                                                    0.0
                                                } else {
                                                    1.0
                                                };
                                                if hud.upper_op < target {
                                                    hud.upper_op =
                                                        (hud.upper_op + 0.11).min(target);
                                                } else if hud.upper_op > target {
                                                    hud.upper_op =
                                                        (hud.upper_op - 0.11).max(target);
                                                }
                                            } else {
                                                // Fade current panel cleanly to 0 before switching
                                                hud.upper_op = (hud.upper_op - 0.13).max(0.0);
                                                if hud.upper_op <= 0.005 {
                                                    hud.upper_op = 0.0;
                                                    hud.displayed_upper = desired_upper;
                                                }
                                            }

                                            // 4. Smooth hover fades on buttons & history rows
                                            let hb_target =
                                                if hud.hovered_history_btn { 1.0 } else { 0.0 };
                                            hud.history_btn_hov +=
                                                (hb_target - hud.history_btn_hov) * 0.28;
                                            if (hb_target - hud.history_btn_hov).abs() < 0.01 {
                                                hud.history_btn_hov = hb_target;
                                            }

                                            let cb_target =
                                                if hud.hovered_close_btn { 1.0 } else { 0.0 };
                                            hud.close_btn_hov +=
                                                (cb_target - hud.close_btn_hov) * 0.28;
                                            if (cb_target - hud.close_btn_hov).abs() < 0.01 {
                                                hud.close_btn_hov = cb_target;
                                            }

                                            if let Some(hid) = hud.hovered_history_id {
                                                hud.row_hovs.entry(hid).or_insert(0.0);
                                            }
                                            let active_hid = hud.hovered_history_id;
                                            hud.row_hovs.retain(|&id, val| {
                                                let target =
                                                    if active_hid == Some(id) { 1.0 } else { 0.0 };
                                                *val += (target - *val) * 0.28;
                                                if (target - *val).abs() < 0.01 {
                                                    *val = target;
                                                }
                                                *val > 0.005 || active_hid == Some(id)
                                            });

                                            cx.notify();
                                            true
                                        })
                                        .unwrap_or(false);
                                    if !keep_going {
                                        break;
                                    }
                                }
                            });

                        Self {
                            root,
                            mode,
                            last_copied_text: initial_copied,
                            meter,
                            history,
                            opened_at: Instant::now(),
                            mode_changed_at: Instant::now(),
                            opacity: 0.0,
                            displayed_upper: initial_upper,
                            upper_op: initial_upper_op,
                            preview_dismissed: false,
                            closing: false,
                            hovered_bottom: false,
                            hovered_preview: false,
                            hovered_history_card: false,
                            hovered_history_id: None,
                            row_hovs: HashMap::new(),
                            hovered_history_btn: false,
                            history_btn_hov: 0.0,
                            hovered_close_btn: false,
                            close_btn_hov: 0.0,
                            _anim_task,
                        }
                    })
                },
            )
            .ok();
        if handle.is_some() {
            crate::voice_typing_os::show_hud_window_no_shadow(HUD_WIN_W, HUD_WIN_H);
        }
        handle
    }

    pub fn set_mode(
        &mut self,
        mode: VoiceTypingHudMode,
        history: Option<Vec<VoiceTypingHistoryEntry>>,
        cx: &mut Context<Self>,
    ) {
        if let VoiceTypingHudMode::Copied { ref text } = mode {
            self.last_copied_text = Some(text.clone());
            self.preview_dismissed = false;
        }
        self.mode = mode;
        if let Some(h) = history {
            self.history = h;
        }
        self.closing = false;
        self.mode_changed_at = Instant::now();
        cx.notify();
    }

    pub fn start_closing(&mut self, cx: &mut Context<Self>) {
        self.closing = true;
        cx.notify();
    }

    fn render_waveform_pill(&self, t: &Theme, op: f32, shimmering: bool) -> AnyElement {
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

        hud_box(
            t,
            op,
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
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_history_open = matches!(self.mode, VoiceTypingHudMode::History);
        let btn_k = if is_history_open {
            1.0
        } else {
            smoothstep(self.history_btn_hov)
        };

        hud_box(
            t,
            op,
            div()
                .id("vt-hud-bottom-pill")
                .h(px(30.))
                .pl(px(10.))
                .pr(px(4.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    this.hovered_bottom = *hovered;
                    cx.notify();
                }))
                .child(
                    svg()
                        .data(ICON_HUD_CHECK)
                        .w(px(13.))
                        .h(px(13.))
                        .flex_shrink_0()
                        .text_color(rgba(t.text_primary)),
                )
                .child(
                    div()
                        .font_family(FONT_UI)
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(12.5))
                        .text_color(rgba(t.text_primary))
                        .child("Copied"),
                )
                .child(
                    div()
                        .id("vt-hud-history-btn")
                        .w(px(22.))
                        .h(px(22.))
                        .rounded(px(7.))
                        .bg(rgba(with_alpha(t.bg_hover, btn_k)))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                            this.hovered_history_btn = *hovered;
                            cx.notify();
                        }))
                        .on_clickable(cx.listener(|this, _, _, cx| {
                            if matches!(this.mode, VoiceTypingHudMode::History) {
                                if let Some(prev) = this.last_copied_text.clone() {
                                    this.mode = VoiceTypingHudMode::Copied { text: prev };
                                    this.preview_dismissed = true;
                                    this.mode_changed_at = Instant::now();
                                } else {
                                    this.start_closing(cx);
                                }
                            } else {
                                this.mode = VoiceTypingHudMode::History;
                                this.mode_changed_at = Instant::now();
                            }
                            cx.notify();
                        }))
                        .child(
                            svg()
                                .data(ICON_HUD_HISTORY)
                                .w(px(13.5))
                                .h(px(13.5))
                                .text_color(rgba(lerp_rgb(t.text_muted, t.text_primary, btn_k))),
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
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let close_k = smoothstep(self.close_btn_hov);

        hud_box(
            t,
            op,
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
                    this.hovered_preview = *hovered;
                    cx.notify();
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
                        .bg(rgba(with_alpha(t.bg_hover, close_k)))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                            this.hovered_close_btn = *hovered;
                            cx.notify();
                        }))
                        .on_clickable(cx.listener(|this, _, _, cx| {
                            this.preview_dismissed = true;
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

    fn render_history_card(&self, t: &Theme, op: f32, cx: &mut Context<Self>) -> AnyElement {
        let now_ts = Local::now().timestamp();
        let right_fade_k = smoothstep(((op - 0.35) / 0.65).clamp(0.0, 1.0));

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
                    // Progressively fade dashed dividers toward the top (zero overlay quad needed!)
                    let div_col = lerp_rgb(t.bg_elevated, t.border_color, row_strength);
                    rows = rows.child(render_dashed_divider(div_col, 10.0, 0.0));
                }
                let is_first = i == 0;
                let is_last = i + 1 == count;
                let eid = entry.id;
                let text_owned = entry.text.clone();
                let hov = smoothstep(self.row_hovs.get(&eid).copied().unwrap_or(0.0));
                let row_bg = lerp_rgb(t.bg_elevated, t.bg_hover, hov);
                let eff_strength = row_strength + (1.0 - row_strength) * hov;
                let text_col = lerp_rgb(row_bg, t.text_primary, eff_strength);
                let time_col = lerp_rgb(row_bg, t.text_faint, eff_strength);
                let needs_right_fade = entry.text.chars().count() > 26;

                rows = rows.child(
                    div()
                        .id(format!("vt-hist-row-{eid}"))
                        .w_full()
                        .px(px(10.))
                        .py(px(7.))
                        .when(is_first, |el| el.rounded_t(px(HUD_INNER_RADIUS)))
                        .when(is_last, |el| el.rounded_b(px(HUD_INNER_RADIUS)))
                        .when(hov > 0.005, |el| el.bg(rgba(with_alpha(t.bg_hover, hov))))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .cursor_pointer()
                        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                            this.hovered_history_id = if *hovered { Some(eid) } else { None };
                            cx.notify();
                        }))
                        .on_clickable(cx.listener(move |this, _, _, cx| {
                            crate::voice_typing_os::copy_and_paste_text(text_owned.clone());
                            this.last_copied_text = Some(text_owned.clone());
                            this.preview_dismissed = false;
                            this.mode = VoiceTypingHudMode::Copied {
                                text: text_owned.clone(),
                            };
                            this.mode_changed_at = Instant::now();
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

        hud_box(
            t,
            op,
            div()
                .id("vt-hud-history-card")
                .relative()
                .w(px(312.))
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    this.hovered_history_card = *hovered;
                    cx.notify();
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
        let t = *theme::active(cx);
        let root_op = smoothstep(self.opacity);

        let content: AnyElement = match &self.mode {
            VoiceTypingHudMode::Listening => self.render_waveform_pill(&t, root_op, false),
            VoiceTypingHudMode::Transcribing => self.render_waveform_pill(&t, root_op, true),
            VoiceTypingHudMode::Copied { .. } | VoiceTypingHudMode::History => {
                let eff_upper_op = root_op * smoothstep(self.upper_op);
                let upper: Option<AnyElement> = if eff_upper_op > 0.01 {
                    match self.displayed_upper {
                        UpperPanel::History => {
                            Some(self.render_history_card(&t, eff_upper_op, cx))
                        }
                        UpperPanel::Preview => self
                            .last_copied_text
                            .as_deref()
                            .map(|txt| self.render_copied_preview_pill(&t, txt, eff_upper_op, cx)),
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
                    .child(self.render_copied_bottom_pill(&t, root_op, cx))
                    .into_any_element()
            }
            VoiceTypingHudMode::Error { message } => hud_box(
                &t,
                root_op,
                div()
                    .max_w(px(320.))
                    .min_h(px(30.))
                    .px(px(10.))
                    .py(px(5.))
                    .flex()
                    .items_center()
                    .font_family(FONT_UI)
                    .text_size(px(12.))
                    .text_color(rgba(t.error))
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
    }
}
