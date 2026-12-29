//! Compact single-panel Day-Timeline floating popover for inline `@date` events:
//! - Top semantic natural-language date/time/range input (10.5rem, exact cursor hit-testing,
//!   non-cropping ghost autocomplete, smooth-sliding suggestions)
//! - Smooth-sliding multi-day capsule toggle (percentage-based so it never overflows)
//! - Smooth-sliding all-day / Day K/N banner strip
//! - Compact 24-hour vertical timeline with borderless top & rounded bottom GPU gradient fades,
//!   rich solid saturated folder/space-colored time blocks, live "now" line, smoothly gliding
//!   active block, and direct drag-to-move / edge-resize handles.

use std::collections::HashMap;

use chrono::{Datelike, Local, NaiveDate, NaiveTime, Timelike};
use gpui::{
    AnyElement, BoxShadow, FontWeight, MouseButton, Point, ScrollHandle, WeakEntity, Window,
    canvas, deferred, div, prelude::*, px, rgba, svg,
};

use super::ClickableControl;
use super::calendar_ui::{EventModalState, TimelineDragMode};
use super::root::RootView;
use super::smooth_scroll::{SmoothScrollId, smooth_scroll_wrapper};
use super::text_field::render_text_field_content_with_ghost;
use super::tooltip::render_anchored_tooltip;
use crate::events::{HomeEventItem, format_12h, parse_at_date_suggestions};
use crate::theme::{FONT_UI, Theme, lerp_rgb, rem, with_alpha};

pub const TIMELINE_HOUR_H_REM: f32 = 34.0;
pub const EP_INPUT_FONT_REM: f32 = 9.5;
pub const EP_SUGG_ROW_H_REM: f32 = 22.0;
pub const EP_MDAY_H_REM: f32 = 24.0;
const POPOVER_W_REM: f32 = 254.0;
const POPOVER_H_REM: f32 = 328.0;

/// Compute the clamped `(left_px, top_px)` screen position for the event popover given its anchor.
pub fn compute_event_popover_pos(anchor: Option<(f32, f32)>, window: &Window) -> (f32, f32) {
    let scale = (window.rem_size().as_f32() / 16.0).max(0.5);
    let vp = window.viewport_size();
    let max_w_px = (vp.width.as_f32() - 24.0).max(200.0);
    let max_h_px = (vp.height.as_f32() - 56.0).max(200.0);
    let pop_w_px = (POPOVER_W_REM * scale).min(max_w_px);
    let pop_h_px = (POPOVER_H_REM * scale).min(max_h_px);

    if let Some((ax, ay)) = anchor {
        let lx = ax.clamp(12.0, (vp.width.as_f32() - pop_w_px - 12.0).max(12.0));
        let ty = if ay + pop_h_px + 12.0 > vp.height.as_f32() {
            (ay - pop_h_px - 28.0).max(44.0)
        } else {
            ay.max(44.0)
        };
        (lx, ty)
    } else {
        (
            ((vp.width.as_f32() - pop_w_px) * 0.5).max(12.0),
            ((vp.height.as_f32() - pop_h_px) * 0.45).max(44.0),
        )
    }
}

const CLEAR_X_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" d="M18 6L6 18M6 6l12 12" />
</svg>"#;

const CHEV_L_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" d="m15 6l-6 6l6 6" />
</svg>"#;

const CHEV_R_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" d="m9 6l6 6l-6 6" />
</svg>"#;

const DCHEV_L_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" d="m11 6l-6 6l6 6m7-12l-6 6l6 6" />
</svg>"#;

const DCHEV_R_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" d="m6 6l6 6l-6 6m7-12l6 6l-6 6" />
</svg>"#;

const EP_EXPORT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.7" d="M12 14.5v-10m0 0l-3.5 3.5M12 4.5l3.5 3.5M4 15.5v1a3 3 0 0 0 3 3h10a3 3 0 0 0 3-3v-1" />
</svg>"#;

const EP_EXT_LINK_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.7" d="M10 6H6a2 2 0 0 0-2 2v10a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-4M14 4h6m0 0v6m0-6L10 14" />
</svg>"#;

const EP_TRASH_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.7" d="M4 7h16m-10 4v6m4-6v6M5 7l1 12a2 2 0 0 0 2 2h8a2 2 0 0 0 2-2l1-12M9 7V4a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v3" />
</svg>"#;

#[allow(clippy::too_many_arguments)]
pub fn render_event_popover(
    t: &Theme,
    root: WeakEntity<RootView>,
    state: &EventModalState,
    peer_events: &[&HomeEventItem],
    timeline_scroll: &ScrollHandle,
    fades: &HashMap<String, f32>,
    modal_fade: f32,
    sugg_h_anim: f32,
    mday_h_anim: f32,
    ad_h_anim: f32,
    date_anim: f32,
    date_dir: f32,
    tooltip_display: Option<&str>,
    tooltip_progress: f32,
    is_interactive: bool,
    caret_visible: bool,
    window: &Window,
) -> AnyElement {
    let t_copy = *t;
    let now = Local::now();
    let today = now.date_naive();

    let modal_p = {
        let c = modal_fade.clamp(0.0, 1.0);
        c * c * (3.0 - 2.0 * c)
    };

    let vp = window.viewport_size();
    let max_w_px = (vp.width.as_f32() - 24.0).max(200.0);
    let max_h_px = (vp.height.as_f32() - 56.0).max(200.0);

    let (base_left_px, base_top_px) = compute_event_popover_pos(state.anchor, window);
    let left_px = fades.get("ep-pos-x").copied().unwrap_or(base_left_px);
    let top_px = fades.get("ep-pos-y").copied().unwrap_or(base_top_px);

    // Live semantic parse of the top input box
    let query_str = state.query.as_str();
    let suggestions = if state.query_dirty {
        parse_at_date_suggestions(query_str, today)
    } else {
        Vec::new()
    };
    let ghost_suffix: Option<&str> = if state.query_dirty
        && state.query.selected_range().is_none()
        && state.query.cursor == query_str.chars().count()
    {
        suggestions
            .first()
            .and_then(|s| s.ghost_suffix.as_deref())
            .filter(|s| !s.is_empty())
    } else {
        None
    };

    let view_date = state.view_date;
    let is_view_today = view_date == today;
    let multi_end = state.end_date.filter(|&ed| ed > state.start_date);
    let is_multi_day = multi_end.is_some();

    // Peer events on `view_date` (pre-filtered via ScheduledDateIndex in RootView::render)
    let all_day_peers: Vec<&HomeEventItem> = peer_events
        .iter()
        .copied()
        .filter(|item| {
            item.schedule
                .as_ref()
                .is_some_and(|s| peer_day_block_range(s, view_date).is_none())
        })
        .collect();

    // Active block range on `view_date`
    let active_day_range = state.day_block_range();
    let active_occurs_on_view = state.has_date
        && view_date >= state.start_date
        && view_date <= multi_end.unwrap_or(state.start_date);
    let show_active_all_day_banner = active_occurs_on_view && active_day_range.is_none();
    let active_banner_sub = if let Some(ed) = multi_end {
        let total_days = (ed - state.start_date).num_days() + 1;
        let cur_day = (view_date - state.start_date).num_days() + 1;
        format!("Day {cur_day}/{total_days}")
    } else {
        "All day".to_string()
    };

    let date_p = {
        let c = date_anim.clamp(0.0, 1.0);
        c * c * (3.0 - 2.0 * c)
    };
    let date_slide_x = date_dir * 7.0 * (1.0 - date_p);

    let show_tt = |id: &str| tooltip_display == Some(id) && tooltip_progress > 0.005;

    let (active_bg, active_fg, now_dot_color) = t.time_block_color(state.container_color);

    let active_title = {
        let tr = state.title.as_str().trim();
        if tr.is_empty() {
            "Event".to_string()
        } else {
            tr.to_string()
        }
    };

    // Animated start/end minutes + opacity for smooth glide & fade when editing or switching days
    let blk_op = fades
        .get("ep-blk-op")
        .copied()
        .unwrap_or(if active_day_range.is_some() { 1.0 } else { 0.0 })
        .clamp(0.0, 1.0);
    let (anim_s_mins, anim_e_mins, can_resize_top, can_resize_bot) =
        if let Some((s, e, rt, rb)) = active_day_range {
            let as_m = fades
                .get("ep-blk-start")
                .copied()
                .unwrap_or(s)
                .clamp(0.0, 23.0 * 60.0 + 45.0);
            let ae_m = fades
                .get("ep-blk-end")
                .copied()
                .unwrap_or(e)
                .max(as_m + 15.0)
                .min(24.0 * 60.0);
            (as_m, ae_m, rt, rb)
        } else {
            let as_m = fades.get("ep-blk-start").copied().unwrap_or(540.0);
            let ae_m = fades.get("ep-blk-end").copied().unwrap_or(600.0).max(as_m + 15.0);
            (as_m, ae_m, false, false)
        };

    let active_top_rem = (anim_s_mins / 60.0) * TIMELINE_HOUR_H_REM;
    let active_h_rem = (((anim_e_mins - anim_s_mins) / 60.0) * TIMELINE_HOUR_H_REM).max(20.0);

    let active_time_label = if is_multi_day {
        if view_date == state.start_date {
            NaiveTime::from_hms_opt(state.start_hour.min(23), state.start_min.min(59), 0)
                .map(|st| format!("{} →", format_12h(st)))
                .unwrap_or_default()
        } else if Some(view_date) == multi_end {
            NaiveTime::from_hms_opt(state.end_hour.min(23), state.end_min.min(59), 0)
                .map(|et| format!("→ {}", format_12h(et)))
                .unwrap_or_default()
        } else {
            String::new()
        }
    } else {
        let st = NaiveTime::from_hms_opt(state.start_hour.min(23), state.start_min.min(59), 0);
        let et = if state.has_end_time {
            NaiveTime::from_hms_opt(state.end_hour.min(23), state.end_min.min(59), 0)
        } else {
            None
        };
        match (st, et) {
            (Some(s), Some(e)) => format!("{} – {}", format_12h(s), format_12h(e)),
            (Some(s), None) => format_12h(s),
            _ => String::new(),
        }
    };

    let now_mins = (now.hour() * 60 + now.minute()) as f32;
    let now_y_rem = (now_mins / 60.0) * TIMELINE_HOUR_H_REM;

    let blk_hov = fades.get("ep-blk-hov").copied().unwrap_or(0.0);
    let clear_hov = fades.get("ep-clear-hov").copied().unwrap_or(0.0);
    let total_grid_h_rem = 24.0 * TIMELINE_HOUR_H_REM;

    // Google Calendar-style cascading overlap layout for all timed blocks on `view_date`
    const ACTIVE_BLOCK_KEY: usize = usize::MAX;
    let mut timed_intervals: Vec<(usize, f32, f32, String)> = Vec::new();
    for (pi, item) in peer_events.iter().enumerate() {
        if let Some(sched) = item.schedule.as_ref() {
            if let Some((s, e)) = peer_day_block_range(sched, view_date) {
                timed_intervals.push((pi, s, e, item.title.clone()));
            }
        }
    }
    if active_day_range.is_some() {
        timed_intervals.push((ACTIVE_BLOCK_KEY, anim_s_mins, anim_e_mins, active_title.clone()));
    }
    let overlap_layout = compute_overlap_columns(&timed_intervals, POPOVER_W_REM - 42.0 - 8.0);

    let origin_ref = state.timeline_origin_y.clone();
    let root_bg = root.clone();
    let root_q_down = root.clone();
    let root_q_move = root.clone();
    let root_clear = root.clone();
    let root_clear_h = root.clone();
    let root_blk_h = root.clone();
    let root_drag_move = root.clone();
    let root_drag_top = root.clone();
    let root_drag_bot = root.clone();

    // Day navigator stays fixed height so the timeline never jumps when suggestions open
    let _ = mday_h_anim;
    let mut card = div()
        .id("event-popover-card")
        .absolute()
        .left(px(left_px))
        .top(px(top_px))
        .w(rem(POPOVER_W_REM))
        .h(rem(POPOVER_H_REM))
        .max_w(px(max_w_px))
        .max_h(px(max_h_px))
        .overflow_hidden()
        .rounded(rem(12.))
        .bg(rgba(t.bg_canvas))
        .border_1()
        .border_color(rgba(t.border_color))
        .shadow(vec![BoxShadow {
            color: rgba(with_alpha(
                0x000000ff,
                if t.is_dark() { 0.44 } else { 0.12 },
            ))
            .into(),
            offset: Point {
                x: px(0.),
                y: px(6.),
            },
            blur_radius: px(20.),
            spread_radius: px(0.),
            inset: false,
        }])
        .opacity(modal_p)
        .flex()
        .flex_col();

    if is_interactive {
        // ALLOW_LEFT_MOUSE_DOWN(propagation-guard): keep clicks inside popover card from triggering outside catcher
        card = card.on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        });
    }

    card = card
        // Top compact semantic input + smooth-sliding suggestions & multi-day capsule (NO bottom border — top gradient blends seamlessly!)
        .child(
            div()
                .w_full()
                .flex_shrink_0()
                .px(rem(8.))
                .pt(rem(8.))
                .pb(rem(4.))
                .flex()
                .flex_col()
                .gap(rem(5.))
                // Compact Semantic Input Box (10.5rem font, tight right padding, inline ghost right after cursor)
                .child(
                    div()
                        .id("ep-semantic-input")
                        .w_full()
                        .h(rem(26.))
                        .pl(rem(8.))
                        .pr(rem(2.5))
                        .rounded(rem(7.))
                        .bg(rgba(t.subtle_btn_bg()))
                        .border_1()
                        .border_color(rgba(if state.error_msg.is_some() {
                            t.error
                        } else {
                            t.subtle_btn_border()
                        }))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(rem(3.))
                        .child(render_text_field_content_with_ghost(
                            "ep-semantic-tf",
                            t,
                            &state.query,
                            "Sunday 11am -> 12pm",
                            ghost_suffix,
                            EP_INPUT_FONT_REM,
                            is_interactive,
                            caret_visible && is_interactive,
                            move |x, clicks, shift, window, cx| {
                                let _ = root_q_down.update(cx, |r, cx| {
                                    r.event_popover_query_mouse_down(
                                        x, clicks, shift, window, cx,
                                    );
                                });
                            },
                            move |x, window, cx| {
                                let _ = root_q_move.update(cx, |r, cx| {
                                    r.event_popover_query_mouse_move(x, window, cx);
                                });
                            },
                        ))
                        .child(
                            div()
                                .id("ep-clear-btn")
                                .relative()
                                .w(rem(19.))
                                .h(rem(19.))
                                .rounded(rem(5.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .bg(rgba(with_alpha(
                                    if t.is_dark() {
                                        t.bg_hover
                                    } else {
                                        t.bg_active_hover
                                    },
                                    clear_hov,
                                )))
                                .on_hover(move |hovered, _, cx| {
                                    let _ = root_clear_h.update(cx, |r, cx| {
                                        r.animate_fade(
                                            "ep-clear-hov",
                                            if *hovered { 1.0 } else { 0.0 },
                                            cx,
                                        );
                                        if *hovered {
                                            r.set_toolbar_tooltip_hover(Some("ep-clear-btn"), cx);
                                        } else {
                                            r.clear_toolbar_tooltip_hover("ep-clear-btn", cx);
                                        }
                                    });
                                })
                                .on_clickable(move |_, _, cx| {
                                    let _ = root_clear.update(cx, |r, cx| {
                                        r.dismiss_toolbar_tooltip("ep-clear-btn", cx);
                                        if let Some(m) = r.event_modal.as_mut() {
                                            m.has_date = false;
                                            m.has_time = false;
                                            m.range_mode = false;
                                            m.end_date = None;
                                        }
                                        r.save_event_modal(cx);
                                    });
                                })
                                .child(
                                    svg()
                                        .data(CLEAR_X_SVG)
                                        .w(rem(10.5))
                                        .h(rem(10.5))
                                        .text_color(rgba(lerp_rgb(
                                            t.text_muted,
                                            t.text_primary,
                                            clear_hov,
                                        ))),
                                )
                                .when(show_tt("ep-clear-btn"), |el| {
                                    el.child(render_anchored_tooltip(
                                        "Clear event",
                                        None,
                                        tooltip_progress,
                                        t,
                                    ))
                                }),
                        ),
                )
                // Styled inline validation error when Enter fails to parse/validate the date/time
                .when_some(state.error_msg.as_ref(), |el, err| {
                    el.child(
                        div()
                            .w_full()
                            .px(rem(7.))
                            .py(rem(4.))
                            .rounded(rem(6.))
                            .bg(rgba(with_alpha(
                                t.error,
                                if t.is_dark() { 0.16 } else { 0.10 },
                            )))
                            .border_1()
                            .border_color(rgba(with_alpha(
                                t.error,
                                if t.is_dark() { 0.42 } else { 0.30 },
                            )))
                            .font_family(FONT_UI)
                            .text_size(rem(10.))
                            .line_height(rem(13.))
                            .text_color(rgba(t.error))
                            .child(err.clone()),
                    )
                })
                // Fixed-height day navigator: [«] [<]  Sun, Dec 27  [>] [»]
                // Single chevrons always browse freely; double chevrons jump to start / end date.
                // Stays stationary so the timeline below never shifts when semantic suggestions appear.
                .when(true, |el| {
                    let start_d = state.start_date;
                    let end_d = multi_end.unwrap_or(start_d);
                    let can_jump_start = view_date != start_d;
                    let can_jump_end = view_date != end_d;
                    let date_lbl = if view_date.year() == today.year() {
                        view_date.format("%a, %b %-d").to_string()
                    } else {
                        view_date.format("%a, %b %-d, %Y").to_string()
                    };
                    let nav_hov_bg = if t.is_dark() {
                        t.bg_hover
                    } else {
                        t.bg_active_hover
                    };

                    let nav_btn = |id: &'static str,
                                   fade_key: &'static str,
                                   tip: &'static str,
                                   icon: &'static [u8],
                                   enabled: bool,
                                   target_d: NaiveDate,
                                   root_ref: WeakEntity<RootView>| {
                        let hov = if enabled {
                            fades.get(fade_key).copied().unwrap_or(0.0)
                        } else {
                            0.0
                        };
                        let fg = if !enabled {
                            with_alpha(t_copy.text_faint, 0.45)
                        } else {
                            lerp_rgb(t_copy.text_muted, t_copy.text_primary, hov)
                        };
                        let r_h = root_ref.clone();
                        let r_c = root_ref;
                        div()
                            .id(id)
                            .relative()
                            .w(rem(20.))
                            .h(rem(20.))
                            .rounded(rem(5.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(rgba(with_alpha(nav_hov_bg, hov)))
                            .when(enabled, |d| {
                                d.cursor_pointer()
                                    .on_hover(move |hovered, _, cx| {
                                        let _ = r_h.update(cx, |r, cx| {
                                            r.animate_fade(
                                                fade_key,
                                                if *hovered { 1.0 } else { 0.0 },
                                                cx,
                                            );
                                            if *hovered {
                                                r.set_toolbar_tooltip_hover(Some(id), cx);
                                            } else {
                                                r.clear_toolbar_tooltip_hover(id, cx);
                                            }
                                        });
                                    })
                                    .on_clickable(move |_, _, cx| {
                                        let _ = r_c.update(cx, |r, cx| {
                                            r.dismiss_toolbar_tooltip(id, cx);
                                            r.set_event_popover_view_date(target_d, cx);
                                        });
                                    })
                            })
                            .child(
                                svg()
                                    .data(icon)
                                    .w(rem(12.))
                                    .h(rem(12.))
                                    .text_color(rgba(fg)),
                            )
                            .when(enabled && show_tt(id), |d| {
                                d.child(render_anchored_tooltip(tip, None, tooltip_progress, t))
                            })
                    };

                    let prev_d = view_date.pred_opt();
                    let next_d = view_date.succ_opt();

                    el.child(
                        div()
                            .w_full()
                            .h(rem(EP_MDAY_H_REM))
                            .child(
                                div()
                                    .w_full()
                                    .h(rem(EP_MDAY_H_REM))
                                    .px(rem(2.))
                                    .rounded(rem(7.))
                                    .bg(rgba(t.bg_sunken))
                                    .border_1()
                                    .border_color(rgba(t.border_subtle))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(rem(1.))
                                    .child(nav_btn(
                                        "ep-nav-start",
                                        "ep-nav-ll",
                                        "Jump to start date",
                                        DCHEV_L_SVG,
                                        can_jump_start,
                                        start_d,
                                        root.clone(),
                                    ))
                                    .child(nav_btn(
                                        "ep-nav-prev",
                                        "ep-nav-l",
                                        "Previous day",
                                        CHEV_L_SVG,
                                        prev_d.is_some(),
                                        prev_d.unwrap_or(view_date),
                                        root.clone(),
                                    ))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .overflow_hidden()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                div()
                                                    .relative()
                                                    .left(rem(date_slide_x))
                                                    .opacity(date_p)
                                                    .whitespace_nowrap()
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .font_family(FONT_UI)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_size(rem(10.5))
                                                    .text_color(rgba(t_copy.text_primary))
                                                    .child(date_lbl),
                                            ),
                                    )
                                    .child(nav_btn(
                                        "ep-nav-next",
                                        "ep-nav-r",
                                        "Next day",
                                        CHEV_R_SVG,
                                        next_d.is_some(),
                                        next_d.unwrap_or(view_date),
                                        root.clone(),
                                    ))
                                    .child(nav_btn(
                                        "ep-nav-end",
                                        "ep-nav-rr",
                                        if is_multi_day {
                                            "Jump to end date"
                                        } else {
                                            "Jump to event date"
                                        },
                                        DCHEV_R_SVG,
                                        can_jump_end,
                                        end_d,
                                        root.clone(),
                                    )),
                            ),
                    )
                }),
        )
        // Smooth height-sliding All-day / Multi-day Day K/N banner strip
        .when(ad_h_anim > 0.5, |el| {
            let root_ad = root.clone();
            let ad_op = (ad_h_anim / 24.0).clamp(0.0, 1.0);
            el.child(
                div()
                    .w_full()
                    .h(rem(ad_h_anim))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .opacity(ad_op)
                    .px(rem(8.))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(rem(3.))
                    .when(show_active_all_day_banner, |e| {
                        e.child(
                            div()
                                .w_full()
                                .h(rem(21.))
                                .px(rem(7.))
                                .rounded(rem(6.))
                                .bg(rgba(active_bg))
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(rem(5.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .font_family(FONT_UI)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_size(rem(10.5))
                                        .text_color(rgba(active_fg))
                                        .child(active_title.clone()),
                                )
                                .child(
                                    div()
                                        .relative()
                                        .left(rem(date_slide_x * 0.7))
                                        .opacity(date_p)
                                        .flex_shrink_0()
                                        .font_family(FONT_UI)
                                        .text_size(rem(9.5))
                                        .text_color(rgba(with_alpha(active_fg, 0.78)))
                                        .child(active_banner_sub),
                                ),
                        )
                    })
                    .children(all_day_peers.iter().take(2).enumerate().map(|(pi, item)| {
                        let (bg, fg, _) = t_copy.time_block_color(item.container_color);
                        let item_switch = (*item).clone();
                        let r_jump = root_ad.clone();
                        div()
                            .id(format!("ep-ad-peer-{pi}"))
                            .w_full()
                            .h(rem(20.))
                            .px(rem(7.))
                            .rounded(rem(6.))
                            .bg(rgba(bg))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .on_clickable(move |_, window, cx| {
                                let switch_c = item_switch.clone();
                                let _ = r_jump.update(cx, |r, cx| {
                                    r.switch_event_popover_to_peer(switch_c, window, cx);
                                });
                            })
                            .font_family(FONT_UI)
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(rem(10.5))
                            .text_color(rgba(fg))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(item.title.clone())
                    })),
            )
        })
        // Scrollable 24-hour timeline with top & rounded-bottom GPU gradient fades
        .child(
            div()
                .relative()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .rounded_b(rem(11.))
                .overflow_hidden()
                .child(
                    div()
                        .id("ep-timeline-scroll")
                        .track_scroll(timeline_scroll)
                        .size_full()
                        .overflow_y_scroll()
                        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                        .child(
                            smooth_scroll_wrapper(
                                SmoothScrollId::EventPopover,
                                timeline_scroll.clone(),
                                root.clone(),
                            )
                            .relative()
                            .w_full()
                            .h(rem(total_grid_h_rem + 24.0))
                            .pt(rem(10.))
                            .pb(rem(14.))
                            .child(
                                div()
                                    .relative()
                                    .w_full()
                                    .h(rem(total_grid_h_rem))
                                    // Record hour 00:00 screen-space Y for drag/resize mapping
                                    .child(
                                        canvas(
                                            |_, _, _| {},
                                            move |bounds, _, _, _| {
                                                origin_ref.set(bounds.origin.y.as_f32());
                                            },
                                        )
                                        .absolute()
                                        .inset_0(),
                                    )
                                    // Vertical hairline separating timestamps from horizontal hour gridlines
                                    .child(
                                        div()
                                            .absolute()
                                            .top_0()
                                            .bottom_0()
                                            .left(rem(38.))
                                            .w(px(1.))
                                            .bg(rgba(t_copy.border_subtle)),
                                    )
                                    // 24 compact horizontal hour rows + labels
                                    .children((0..24u32).map(|h| {
                                        let lbl = match h {
                                            0 => "12 AM".to_string(),
                                            1..=11 => format!("{h} AM"),
                                            12 => "12 PM".to_string(),
                                            _ => format!("{} PM", h - 12),
                                        };
                                        let top_rem = (h as f32) * TIMELINE_HOUR_H_REM;
                                        div()
                                            .absolute()
                                            .top(rem(top_rem))
                                            .left_0()
                                            .right_0()
                                            .h(rem(TIMELINE_HOUR_H_REM))
                                            .flex()
                                            .flex_row()
                                            .items_start()
                                            .child(
                                                div()
                                                    .w(rem(38.))
                                                    .flex_shrink_0()
                                                    .pr(rem(6.))
                                                    .mt(rem(-5.))
                                                    .text_right()
                                                    .font_family(FONT_UI)
                                                    .text_size(rem(9.5))
                                                    .text_color(rgba(t_copy.text_faint))
                                                    .child(lbl),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .h(px(1.))
                                                    .bg(rgba(t_copy.border_subtle)),
                                            )
                                    }))
                                    // All timed blocks (peers + active), sorted largest-first so smaller events ALWAYS have highest z-order
                                    .children({
                                        let mut timed_els: Vec<(f32, f32, String, AnyElement)> =
                                            Vec::new();
                                        for (pi, item) in peer_events.iter().enumerate() {
                                            let Some(sched) = item.schedule.as_ref() else {
                                                continue;
                                            };
                                            let Some((s_mins, e_mins)) =
                                                peer_day_block_range(sched, view_date)
                                            else {
                                                continue;
                                            };
                                            let dur = (e_mins - s_mins).max(1.0);
                                            let top_r = (s_mins / 60.0) * TIMELINE_HOUR_H_REM;
                                            let h_r = ((dur / 60.0) * TIMELINE_HOUR_H_REM).max(18.0);
                                            let (bg, fg, _) =
                                                t_copy.time_block_color(item.container_color);
                                            let is_prev_active =
                                                state.prev_source.as_ref() == Some(&item.source);
                                            let prev_border_p = if is_prev_active {
                                                fades
                                                    .get("ep-prev-border")
                                                    .copied()
                                                    .unwrap_or(0.0)
                                                    .clamp(0.0, 1.0)
                                            } else {
                                                0.0
                                            };
                                            let prev_focus_col = if t_copy.is_dark() {
                                                lerp_rgb(bg, 0xFFFFFFff, 0.24)
                                            } else {
                                                lerp_rgb(bg, 0x000000ff, 0.20)
                                            };
                                            let (blk_left, blk_w, sep_border) = overlap_layout
                                                .get(&pi)
                                                .copied()
                                                .unwrap_or((42.0, POPOVER_W_REM - 50.0, false));
                                            let item_switch = (*item).clone();
                                            let r_jump = root.clone();
                                            let peer_el = div()
                                                .id(format!("ep-peer-blk-{pi}"))
                                                .absolute()
                                                .top(rem(top_r + 1.0))
                                                .left(rem(blk_left))
                                                .w(rem(blk_w))
                                                .h(rem((h_r - 2.0).max(16.0)))
                                                .px(rem(7.))
                                                .py(rem(3.5))
                                                .rounded(rem(6.5))
                                                .bg(rgba(bg))
                                                .when(prev_border_p > 0.01, |d| {
                                                    let base_col = if sep_border {
                                                        t_copy.bg_canvas
                                                    } else {
                                                        bg
                                                    };
                                                    d.border(px(2.))
                                                        .border_color(rgba(lerp_rgb(
                                                            base_col,
                                                            prev_focus_col,
                                                            prev_border_p,
                                                        )))
                                                })
                                                .when(prev_border_p <= 0.01 && sep_border, |d| {
                                                    d.border(px(1.5))
                                                        .border_color(rgba(t_copy.bg_canvas))
                                                })
                                                .overflow_hidden()
                                                .cursor_pointer()
                                                .on_clickable(move |_, window, cx| {
                                                    let switch_c = item_switch.clone();
                                                    let _ = r_jump.update(cx, |r, cx| {
                                                        r.switch_event_popover_to_peer(
                                                            switch_c, window, cx,
                                                        );
                                                    });
                                                })
                                                .child(
                                                    div()
                                                        .font_family(FONT_UI)
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_size(rem(10.5))
                                                        .line_height(rem(13.))
                                                        .text_color(rgba(fg))
                                                        .whitespace_nowrap()
                                                        .overflow_hidden()
                                                        .text_ellipsis()
                                                        .child(item.title.clone()),
                                                )
                                                .into_any_element();
                                            timed_els.push((
                                                dur,
                                                s_mins,
                                                item.title.clone(),
                                                peer_el,
                                            ));
                                        }

                                        if blk_op > 0.01 {
                                            let is_dragging = state.drag_mode.is_some();
                                            let can_move =
                                                !is_multi_day && active_day_range.is_some();
                                            let cur_start_i = anim_s_mins.round() as i32;
                                            let cur_dur_i =
                                                (anim_e_mins - anim_s_mins).round().max(15.0)
                                                    as i32;
                                            let (blk_left, blk_w, active_sep) = overlap_layout
                                                .get(&ACTIVE_BLOCK_KEY)
                                                .copied()
                                                .unwrap_or((42.0, POPOVER_W_REM - 50.0, false));
                                            let focus_border_col = if t_copy.is_dark() {
                                                lerp_rgb(active_bg, 0xFFFFFFff, 0.24)
                                            } else {
                                                lerp_rgb(active_bg, 0x000000ff, 0.20)
                                            };
                                            let active_border_p = fades
                                                .get("ep-active-border")
                                                .copied()
                                                .unwrap_or(1.0)
                                                .clamp(0.0, 1.0);
                                            let active_border_base = if active_sep {
                                                t_copy.bg_canvas
                                            } else {
                                                active_bg
                                            };
                                            let active_border_col = lerp_rgb(
                                                active_border_base,
                                                focus_border_col,
                                                active_border_p,
                                            );
                                            let active_z_title = active_title.clone();
                                            let active_el = div()
                                                .id("ep-active-blk")
                                                .absolute()
                                                .top(rem(active_top_rem + 1.0))
                                                .left(rem(blk_left))
                                                .w(rem(blk_w))
                                                .h(rem((active_h_rem - 2.0).max(20.0)))
                                                .rounded(rem(7.))
                                                .bg(rgba(active_bg))
                                                .border(px(2.))
                                                .border_color(rgba(active_border_col))
                                                .opacity(blk_op)
                                                .overflow_hidden()
                                                .when(can_move && is_dragging, |d| {
                                                    d.cursor_grabbing()
                                                })
                                                .when(can_move && !is_dragging, |d| {
                                                    d.cursor_grab()
                                                })
                                                .on_hover(move |hovered, _, cx| {
                                                    let _ = root_blk_h.update(cx, |r, cx| {
                                                        r.animate_fade(
                                                            "ep-blk-hov",
                                                            if *hovered { 1.0 } else { 0.0 },
                                                            cx,
                                                        );
                                                    });
                                                })
                                                // ALLOW_LEFT_MOUSE_DOWN(timeline-drag): drag single-day event block to reschedule
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    move |ev, window, cx| {
                                                        if !can_move {
                                                            cx.stop_propagation();
                                                            return;
                                                        }
                                                        let y = ev.position.y.as_f32();
                                                        let _ =
                                                            root_drag_move.update(cx, |r, cx| {
                                                                r.begin_event_timeline_drag(
                                                                    TimelineDragMode::Move {
                                                                        grab_offset_mins:
                                                                            cur_start_i,
                                                                        duration_mins: cur_dur_i,
                                                                    },
                                                                    y,
                                                                    window,
                                                                    cx,
                                                                );
                                                            });
                                                        cx.stop_propagation();
                                                    },
                                                )
                                                .child(
                                                    div()
                                                        .size_full()
                                                        .px(rem(6.))
                                                        .py(rem(3.))
                                                        .flex()
                                                        .flex_col()
                                                        .gap(rem(1.))
                                                        .child(
                                                            div()
                                                                .font_family(FONT_UI)
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_size(rem(11.))
                                                                .line_height(rem(13.5))
                                                                .text_color(rgba(active_fg))
                                                                .whitespace_nowrap()
                                                                .overflow_hidden()
                                                                .text_ellipsis()
                                                                .child(active_title),
                                                        )
                                                        .when(
                                                            active_h_rem >= 30.0
                                                                && !active_time_label.is_empty(),
                                                            |c| {
                                                                c.child(
                                                                    div()
                                                                        .font_family(FONT_UI)
                                                                        .text_size(rem(9.5))
                                                                        .line_height(rem(11.5))
                                                                        .text_color(rgba(
                                                                            with_alpha(
                                                                                active_fg, 0.80,
                                                                            ),
                                                                        ))
                                                                        .whitespace_nowrap()
                                                                        .overflow_hidden()
                                                                        .text_ellipsis()
                                                                        .child(active_time_label),
                                                                )
                                                            },
                                                        ),
                                                )
                                                // Top edge resize handle
                                                .when(can_resize_top, |d| {
                                                    d.child(
                                                        div()
                                                            .id("ep-blk-resize-top")
                                                            .absolute()
                                                            .top_0()
                                                            .left_0()
                                                            .right_0()
                                                            .h(rem(6.))
                                                            .cursor_ns_resize()
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            // ALLOW_LEFT_MOUSE_DOWN(timeline-resize): drag top edge to adjust start time
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                move |ev, window, cx| {
                                                                    let y =
                                                                        ev.position.y.as_f32();
                                                                    let _ = root_drag_top.update(
                                                                        cx,
                                                                        |r, cx| {
                                                                            r.begin_event_timeline_drag(
                                                                                TimelineDragMode::ResizeTop,
                                                                                y,
                                                                                window,
                                                                                cx,
                                                                            );
                                                                        },
                                                                    );
                                                                    cx.stop_propagation();
                                                                },
                                                            )
                                                            .when(
                                                                blk_hov > 0.01 || is_dragging,
                                                                |h| {
                                                                    h.child(
                                                                        div()
                                                                            .w(rem(18.))
                                                                            .h(px(2.))
                                                                            .rounded(rem(99.))
                                                                            .bg(rgba(with_alpha(
                                                                                active_fg,
                                                                                0.38 * blk_hov
                                                                                    .max(if is_dragging {
                                                                                        1.0
                                                                                    } else {
                                                                                        0.0
                                                                                    }),
                                                                            ))),
                                                                    )
                                                                },
                                                            ),
                                                    )
                                                })
                                                // Bottom edge resize handle
                                                .when(can_resize_bot, |d| {
                                                    d.child(
                                                        div()
                                                            .id("ep-blk-resize-bot")
                                                            .absolute()
                                                            .bottom_0()
                                                            .left_0()
                                                            .right_0()
                                                            .h(rem(6.))
                                                            .cursor_ns_resize()
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            // ALLOW_LEFT_MOUSE_DOWN(timeline-resize): drag bottom edge to adjust end time
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                move |ev, window, cx| {
                                                                    let y =
                                                                        ev.position.y.as_f32();
                                                                    let _ = root_drag_bot.update(
                                                                        cx,
                                                                        |r, cx| {
                                                                            r.begin_event_timeline_drag(
                                                                                TimelineDragMode::ResizeBottom,
                                                                                y,
                                                                                window,
                                                                                cx,
                                                                            );
                                                                        },
                                                                    );
                                                                    cx.stop_propagation();
                                                                },
                                                            )
                                                            .when(
                                                                blk_hov > 0.01 || is_dragging,
                                                                |h| {
                                                                    h.child(
                                                                        div()
                                                                            .w(rem(18.))
                                                                            .h(px(2.))
                                                                            .rounded(rem(99.))
                                                                            .bg(rgba(with_alpha(
                                                                                active_fg,
                                                                                0.38 * blk_hov
                                                                                    .max(if is_dragging {
                                                                                        1.0
                                                                                    } else {
                                                                                        0.0
                                                                                    }),
                                                                            ))),
                                                                    )
                                                                },
                                                            ),
                                                    )
                                                })
                                                .into_any_element();
                                            timed_els.push((
                                                (anim_e_mins - anim_s_mins).max(1.0),
                                                anim_s_mins,
                                                active_z_title,
                                                active_el,
                                            ));
                                        }

                                        // Largest duration paints first (lowest z-order); smallest paints last (highest z-order)
                                        timed_els.sort_by(|a, b| {
                                            b.0.partial_cmp(&a.0)
                                                .unwrap_or(std::cmp::Ordering::Equal)
                                                .then_with(|| {
                                                    a.1.partial_cmp(&b.1)
                                                        .unwrap_or(std::cmp::Ordering::Equal)
                                                })
                                                .then_with(|| a.2.cmp(&b.2))
                                        });
                                        timed_els.into_iter().map(|(_, _, _, el)| el)
                                    })
                                    // Live current time indicator line + dot
                                    .when(is_view_today, |el| {
                                        el.child(
                                            div()
                                                .absolute()
                                                .top(rem(now_y_rem - 3.5))
                                                .left(rem(38.))
                                                .right(rem(6.))
                                                .h(rem(7.))
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .child(
                                                    div()
                                                        .w(rem(6.5))
                                                        .h(rem(6.5))
                                                        .rounded(rem(99.))
                                                        .flex_shrink_0()
                                                        .bg(rgba(now_dot_color)),
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .h(px(1.5))
                                                        .bg(rgba(now_dot_color)),
                                                ),
                                        )
                                    }),
                            ),
                        ),
                )
                // Top eased 3-band gradient fade (painted in its own layer so it fades labels + grid + blocks smoothly)
                .child(super::paint_in_layer(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(rem(36.))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .w_full()
                                .h(rem(10.))
                                .bg(gpui::linear_gradient(
                                    180.0,
                                    gpui::linear_color_stop(rgba(t.bg_canvas), 0.0),
                                    gpui::linear_color_stop(
                                        rgba(with_alpha(t.bg_canvas, 0.56)),
                                        1.0,
                                    ),
                                )),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(rem(12.))
                                .bg(gpui::linear_gradient(
                                    180.0,
                                    gpui::linear_color_stop(
                                        rgba(with_alpha(t.bg_canvas, 0.56)),
                                        0.0,
                                    ),
                                    gpui::linear_color_stop(
                                        rgba(with_alpha(t.bg_canvas, 0.16)),
                                        1.0,
                                    ),
                                )),
                        )
                        .child(
                            div()
                                .w_full()
                                .flex_1()
                                .bg(gpui::linear_gradient(
                                    180.0,
                                    gpui::linear_color_stop(
                                        rgba(with_alpha(t.bg_canvas, 0.16)),
                                        0.0,
                                    ),
                                    gpui::linear_color_stop(
                                        rgba(with_alpha(t.bg_canvas, 0.0)),
                                        1.0,
                                    ),
                                )),
                        ),
                ))
                // Bottom eased 3-band gradient fade flush to bottom_0() with exact 12rem corner radius
                .child(super::paint_in_layer(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .h(rem(44.))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .w_full()
                                .h(rem(11.))
                                .bg(gpui::linear_gradient(
                                    180.0,
                                    gpui::linear_color_stop(
                                        rgba(with_alpha(t.bg_canvas, 0.0)),
                                        0.0,
                                    ),
                                    gpui::linear_color_stop(
                                        rgba(with_alpha(t.bg_canvas, 0.14)),
                                        1.0,
                                    ),
                                )),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(rem(11.))
                                .bg(gpui::linear_gradient(
                                    180.0,
                                    gpui::linear_color_stop(
                                        rgba(with_alpha(t.bg_canvas, 0.14)),
                                        0.0,
                                    ),
                                    gpui::linear_color_stop(
                                        rgba(with_alpha(t.bg_canvas, 0.42)),
                                        1.0,
                                    ),
                                )),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(rem(22.))
                                .rounded_b(rem(12.))
                                .bg(gpui::linear_gradient(
                                    180.0,
                                    gpui::linear_color_stop(
                                        rgba(with_alpha(t.bg_canvas, 0.42)),
                                        0.0,
                                    ),
                                    gpui::linear_color_stop(rgba(t.bg_canvas), 1.0),
                                )),
                        ),
                )),
        )
        // Compact bottom export & actions bar
        .child({
            let ics_hov = fades.get("ep-btn-ics").copied().unwrap_or(0.0);
            let gcal_hov = fades.get("ep-btn-gcal").copied().unwrap_or(0.0);
            let del_hov = fades.get("ep-btn-del").copied().unwrap_or(0.0);
            let is_standalone = matches!(
                state.source,
                Some(crate::events::EventSource::Standalone(_))
            );
            let r_ics_h = root.clone();
            let r_ics_c = root.clone();
            let r_gcal_h = root.clone();
            let r_gcal_c = root.clone();
            let r_del_h = root.clone();
            let r_del_c = root.clone();
            div()
                .w_full()
                .h(rem(32.))
                .flex_shrink_0()
                .pl(rem(8.))
                .pr(rem(6.))
                .border_t_1()
                .border_color(rgba(t_copy.border_subtle))
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .gap(rem(4.))
                .when(is_standalone, |d| {
                    d.child(
                        div()
                            .id("ep-delete-standalone-btn")
                            .mr_auto()
                            .w(rem(22.))
                            .h(rem(22.))
                            .rounded(rem(6.))
                            .bg(rgba(with_alpha(t_copy.bg_hover, del_hov)))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_hover(move |hovered, _, cx| {
                                let _ = r_del_h.update(cx, |r, cx| {
                                    r.animate_fade(
                                        "ep-btn-del",
                                        if *hovered { 1.0 } else { 0.0 },
                                        cx,
                                    );
                                });
                            })
                            .on_clickable(move |_, _, cx| {
                                let _ = r_del_c.update(cx, |r, cx| {
                                    r.open_delete_event_modal(cx);
                                });
                            })
                            .child(
                                svg()
                                    .data(EP_TRASH_SVG)
                                    .w(rem(12.))
                                    .h(rem(12.))
                                    .text_color(rgba(lerp_rgb(
                                        t_copy.text_muted,
                                        t_copy.error,
                                        del_hov,
                                    ))),
                            ),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(rem(4.))
                        .child(
                            div()
                                .id("ep-export-ics-btn")
                                .h(rem(22.))
                                .px(rem(7.))
                                .rounded(rem(6.))
                                .bg(rgba(lerp_rgb(
                                    t_copy.subtle_btn_bg(),
                                    t_copy.subtle_btn_hover(),
                                    ics_hov,
                                )))
                                .border_1()
                                .border_color(rgba(t_copy.subtle_btn_border()))
                                .cursor_pointer()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(rem(4.))
                                .on_hover(move |hovered, _, cx| {
                                    let _ = r_ics_h.update(cx, |r, cx| {
                                        r.animate_fade(
                                            "ep-btn-ics",
                                            if *hovered { 1.0 } else { 0.0 },
                                            cx,
                                        );
                                    });
                                })
                                .on_clickable(move |_, _, cx| {
                                    let _ = r_ics_c.update(cx, |r, cx| {
                                        r.export_active_event_ics(cx);
                                    });
                                })
                                .child(
                                    svg()
                                        .data(EP_EXPORT_SVG)
                                        .w(rem(11.5))
                                        .h(rem(11.5))
                                        .text_color(rgba(lerp_rgb(
                                            t_copy.text_muted,
                                            t_copy.text_primary,
                                            ics_hov,
                                        ))),
                                )
                                .child(
                                    div()
                                        .font_family(FONT_UI)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_size(rem(10.5))
                                        .text_color(rgba(lerp_rgb(
                                            t_copy.text_secondary,
                                            t_copy.text_primary,
                                            ics_hov,
                                        )))
                                        .child("Export .ics"),
                                ),
                        )
                        .child(
                            div()
                                .id("ep-export-gcal-btn")
                                .h(rem(22.))
                                .px(rem(7.))
                                .rounded(rem(6.))
                                .bg(rgba(lerp_rgb(
                                    t_copy.subtle_btn_bg(),
                                    t_copy.subtle_btn_hover(),
                                    gcal_hov,
                                )))
                                .border_1()
                                .border_color(rgba(t_copy.subtle_btn_border()))
                                .cursor_pointer()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(rem(4.))
                                .on_hover(move |hovered, _, cx| {
                                    let _ = r_gcal_h.update(cx, |r, cx| {
                                        r.animate_fade(
                                            "ep-btn-gcal",
                                            if *hovered { 1.0 } else { 0.0 },
                                            cx,
                                        );
                                    });
                                })
                                .on_clickable(move |_, _, cx| {
                                    let _ = r_gcal_c.update(cx, |r, cx| {
                                        r.open_active_event_in_google_calendar(cx);
                                    });
                                })
                                .child(
                                    svg()
                                        .data(EP_EXT_LINK_SVG)
                                        .w(rem(11.))
                                        .h(rem(11.))
                                        .text_color(rgba(lerp_rgb(
                                            t_copy.text_muted,
                                            t_copy.text_primary,
                                            gcal_hov,
                                        ))),
                                )
                                .child(
                                    div()
                                        .font_family(FONT_UI)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_size(rem(10.5))
                                        .text_color(rgba(lerp_rgb(
                                            t_copy.text_secondary,
                                            t_copy.text_primary,
                                            gcal_hov,
                                        )))
                                        .child("Google Cal"),
                                ),
                        ),
                )
        })
        // Floating semantic suggestions dropdown overlay right below the input box
        // (keeps the day navigator and timeline 100% stationary — zero vertical jitter!)
        .when(sugg_h_anim > 0.5 && !suggestions.is_empty(), |el| {
            let root_s = root.clone();
            let sugg_op = (sugg_h_anim / EP_SUGG_ROW_H_REM).clamp(0.0, 1.0);
            el.child(super::paint_in_layer(
                div()
                    .id("ep-sugg-dropdown")
                    .occlude()
                    .absolute()
                    .top(rem(38.))
                    .left(rem(8.))
                    .right(rem(8.))
                    .p(rem(4.))
                    .rounded(rem(8.))
                    .bg(rgba(t_copy.bg_canvas))
                    .border_1()
                    .border_color(rgba(t_copy.border_color))
                    .shadow(vec![BoxShadow {
                        color: rgba(with_alpha(
                            0x000000ff,
                            if t_copy.is_dark() { 0.42 } else { 0.12 },
                        ))
                        .into(),
                        offset: Point {
                            x: px(0.),
                            y: px(4.),
                        },
                        blur_radius: px(12.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .opacity(sugg_op)
                    .child(
                        div()
                            .w_full()
                            .h(rem(sugg_h_anim))
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .gap(rem(2.))
                            .children(suggestions.iter().take(3).enumerate().map(|(si, sugg)| {
                                let is_first = si == 0;
                                let hov_k = format!("ep-sugg-{si}");
                                let hov = fades.get(&hov_k).copied().unwrap_or(0.0);
                                let fg = if is_first {
                                    t_copy.text_primary
                                } else {
                                    lerp_rgb(t_copy.text_muted, t_copy.text_secondary, hov)
                                };
                                let r_h = root_s.clone();
                                let r_c = root_s.clone();
                                let sched_pick = sugg.schedule.clone();
                                div()
                                    .id(format!("ep-sugg-row-{si}"))
                                    .w_full()
                                    .h(rem(EP_SUGG_ROW_H_REM))
                                    .flex_shrink_0()
                                    .px(rem(6.))
                                    .rounded(rem(6.))
                                    .cursor_pointer()
                                    .bg(rgba(if is_first {
                                        t_copy.popup_item_active()
                                    } else {
                                        with_alpha(t_copy.popup_item_hover(), hov)
                                    }))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(rem(6.))
                                    .on_hover(move |hovered, _, cx| {
                                        let _ = r_h.update(cx, |r, cx| {
                                            r.animate_fade(
                                                &hov_k,
                                                if *hovered { 1.0 } else { 0.0 },
                                                cx,
                                            );
                                        });
                                    })
                                    .on_clickable(move |_, _, cx| {
                                        let sched_c = sched_pick.clone();
                                        let _ = r_c.update(cx, |r, cx| {
                                            r.apply_event_popover_suggestion(sched_c, cx);
                                        });
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .font_family(FONT_UI)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_size(rem(10.5))
                                            .text_color(rgba(fg))
                                            .child(sugg.label.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .font_family(FONT_UI)
                                            .text_size(rem(9.5))
                                            .text_color(rgba(t_copy.text_muted))
                                            .child(sugg.sublabel.clone()),
                                    )
                            })),
                    ),
            ))
        });

    let wrapper = if is_interactive {
        div()
            .id("event-popover-catcher")
            .occlude()
            .absolute()
            .inset_0()
            // ALLOW_LEFT_MOUSE_DOWN(backdrop): save and dismiss event popover on outside click
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                let _ = root_bg.update(cx, |r, cx| r.save_event_modal(cx));
                cx.stop_propagation();
            })
            .child(card)
    } else {
        // Closing fade-out: non-blocking overlay so user can immediately interact with the note!
        div()
            .id("event-popover-closing")
            .absolute()
            .inset_0()
            .child(card)
    };

    deferred(super::paint_in_layer(wrapper))
        .with_priority(1050)
        .into_any_element()
}

/// Google Calendar-style cascading overlap layout: assigns non-overlapping columns within each
/// connected overlap cluster, letting earlier columns tuck slightly behind later columns with
/// crisp `bg_canvas` separation borders on front blocks.
///
/// Column assignment is completely invariant to which event is focused:
/// - Tracks full interval lists per column (so two non-overlapping short events sharing a long
///   background event always share the same column).
/// - Uses deterministic `(duration desc, start asc, title asc)` tie-breaking independent of key.
fn compute_overlap_columns(
    intervals: &[(usize, f32, f32, String)],
    track_w: f32,
) -> HashMap<usize, (f32, f32, bool)> {
    const TRACK_LEFT: f32 = 42.0;
    let mut out = HashMap::new();
    if intervals.is_empty() {
        return out;
    }
    let mut sorted = intervals.to_vec();
    sorted.sort_by(|a, b| {
        a.1.partial_cmp(&b.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                (b.2 - b.1)
                    .partial_cmp(&(a.2 - a.1))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.3.cmp(&b.3))
    });

    // Partition into connected overlap clusters
    let mut idx = 0;
    while idx < sorted.len() {
        let cluster_start = idx;
        let mut cluster_end_t = sorted[idx].2;
        idx += 1;
        while idx < sorted.len() && sorted[idx].1 < cluster_end_t - 0.5 {
            if sorted[idx].2 > cluster_end_t {
                cluster_end_t = sorted[idx].2;
            }
            idx += 1;
        }
        let mut cluster_sorted = sorted[cluster_start..idx].to_vec();
        // Longer blocks take earlier (back/left) columns; shorter blocks cascade in front on the right
        cluster_sorted.sort_by(|a, b| {
            (b.2 - b.1)
                .partial_cmp(&(a.2 - a.1))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
                .then_with(|| a.3.cmp(&b.3))
        });
        let mut col_intervals: Vec<Vec<(f32, f32)>> = Vec::new();
        let mut assigned: Vec<(usize, usize)> = Vec::with_capacity(cluster_sorted.len());
        for &(key, s, e, _) in &cluster_sorted {
            let col = col_intervals
                .iter()
                .position(|cis| cis.iter().all(|&(cs, ce)| !(s < ce - 0.5 && cs < e - 0.5)))
                .unwrap_or_else(|| {
                    col_intervals.push(Vec::new());
                    col_intervals.len() - 1
                });
            col_intervals[col].push((s, e));
            assigned.push((key, col));
        }
        let n = col_intervals.len().max(1);
        if n == 1 {
            for (key, _) in assigned {
                out.insert(key, (TRACK_LEFT, track_w, false));
            }
        } else {
            let step_w = track_w / (n as f32);
            for (key, col) in assigned {
                let left = TRACK_LEFT + (col as f32) * step_w;
                let max_w = (TRACK_LEFT + track_w - left).max(24.0);
                let w = if col + 1 < n {
                    (step_w * 1.32).min(max_w)
                } else {
                    max_w
                };
                out.insert(key, (left, w, col > 0));
            }
        }
    }
    out
}

/// Compute `(start_mins, end_mins)` on `view_date` for a peer event (supporting multi-day spans).
pub fn peer_day_block_range(
    sched: &crate::events::EventSchedule,
    view_date: NaiveDate,
) -> Option<(f32, f32)> {
    let is_multi = sched.end_date.is_some_and(|ed| ed > sched.start_date);
    if !is_multi {
        let st = sched.start_time?;
        let s = (st.hour() * 60 + st.minute()) as f32;
        let e = sched
            .end_time
            .map(|et| (et.hour() * 60 + et.minute()) as f32)
            .unwrap_or(s + 60.0)
            .max(s + 15.0)
            .min(24.0 * 60.0);
        return Some((s, e));
    }
    let ed = sched.end_date?;
    if view_date == sched.start_date {
        let st = sched.start_time?;
        let s = (st.hour() * 60 + st.minute()) as f32;
        Some((s, 24.0 * 60.0))
    } else if view_date == ed {
        let et = sched.end_time?;
        let e = ((et.hour() * 60 + et.minute()) as f32).max(20.0);
        Some((0.0, e))
    } else {
        None
    }
}
