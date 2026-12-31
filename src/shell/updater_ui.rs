//! GPUI UI components for Komma's Zed-style auto-updater:
//! - Sidebar bottom-left "Restart to update" pill (shown only when a verified update is staged)
//! - Settings > Updates tab panel (version info, check button, progress bar, release notes, restart)

use std::collections::HashMap;

use gpui::{AnyElement, FontWeight, WeakEntity, div, prelude::*, px, rgba, svg};

use super::ClickableControl;
use super::root::RootView;
use crate::theme::{FONT_MONO, FONT_UI, Theme, lerp_rgb, rem, with_alpha};
use crate::updater::{UpdateStatus, UpdaterSnapshot, current_platform_key};

pub const UPDATES_TAB_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5">
		<path d="M20 11a8.1 8.1 0 0 0-15.5-2m-.5-4v4h4" />
		<path d="M4 13a8.1 8.1 0 0 0 15.5 2m.5 4v-4h-4" />
	</g>
</svg>"#;

const RESTART_ARROW_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" d="M12 5v14m5-9l-5-5l-5 5" />
</svg>"#;

/// Zed-style compact sidebar pill shown only once an update has been downloaded and verified.
/// Clicking it immediately applies the update and restarts Komma (or opens Settings > Updates
/// if a recording/enhancement is currently active).
pub fn render_sidebar_update_badge(
    t: &Theme,
    root: WeakEntity<RootView>,
    snap: &UpdaterSnapshot,
    fades: &HashMap<String, f32>,
) -> Option<AnyElement> {
    let version = snap.ready_version()?.to_string();
    let hov = fades.get("sb-update-badge").copied().unwrap_or(0.0);
    let root_h = root.clone();
    let root_c = root;

    Some(
        div()
            .w_full()
            .mt(rem(4.))
            .flex()
            .flex_row()
            .items_center()
            .child(
                div()
                    .id("sidebar-update-badge")
                    .w_full()
                    .h(rem(26.))
                    .px(rem(8.))
                    .rounded(rem(8.))
                    .bg(rgba(lerp_rgb(t.bg_elevated, t.bg_active, hov)))
                    .border_1()
                    .border_color(rgba(t.border_color))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(rem(6.))
                    .on_hover(move |hovered, _, cx| {
                        let _ = root_h.update(cx, |r, cx| {
                            r.animate_fade(
                                "sb-update-badge",
                                if *hovered { 1.0 } else { 0.0 },
                                cx,
                            );
                        });
                    })
                    .on_clickable(move |_, _, cx| {
                        let _ = root_c.update(cx, |r, cx| {
                            r.install_update_and_restart(cx);
                        });
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(rem(5.))
                            .child(
                                svg()
                                    .data(RESTART_ARROW_SVG)
                                    .w(rem(12.))
                                    .h(rem(12.))
                                    .text_color(rgba(t.accent)),
                            )
                            .child(
                                div()
                                    .font_family(FONT_UI)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(rem(11.5))
                                    .text_color(rgba(t.text_primary))
                                    .child("Restart to update"),
                            ),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(rem(10.))
                            .text_color(rgba(t.text_muted))
                            .child(format!("v{version}")),
                    ),
            )
            .into_any_element(),
    )
}

/// Settings > Updates panel matching Komma's elevated card + dashed divider design.
pub fn render_updates_settings_panel(
    t: &Theme,
    root: WeakEntity<RootView>,
    snap: &UpdaterSnapshot,
    fades: &HashMap<String, f32>,
) -> AnyElement {
    let btn_hov = fades.get("upd-action-btn").copied().unwrap_or(0.0);
    let root_btn_h = root.clone();
    let root_btn_c = root.clone();

    let (status_title, status_sub, is_error) = match &snap.status {
        UpdateStatus::Idle => (
            format!("Komma v{}", snap.current_version),
            format!("Platform: {} · Auto-updates enabled", current_platform_key()),
            false,
        ),
        UpdateStatus::Checking => (
            format!("Komma v{}", snap.current_version),
            "Checking for updates…".to_string(),
            false,
        ),
        UpdateStatus::UpToDate => (
            format!("Komma v{}", snap.current_version),
            "You’re up to date.".to_string(),
            false,
        ),
        UpdateStatus::Downloading {
            version,
            downloaded_bytes,
            total_bytes,
        } => {
            let sub = if *total_bytes > 0 {
                let pct = ((*downloaded_bytes as f64 / *total_bytes as f64) * 100.0).clamp(0.0, 100.0);
                format!(
                    "Downloading v{version} ({:.1} / {:.1} MB · {:.0}%)",
                    *downloaded_bytes as f64 / 1_048_576.0,
                    *total_bytes as f64 / 1_048_576.0,
                    pct
                )
            } else {
                format!(
                    "Downloading v{version} ({:.1} MB)…",
                    *downloaded_bytes as f64 / 1_048_576.0
                )
            };
            (format!("Updating to v{version}"), sub, false)
        }
        UpdateStatus::ReadyToRestart { version, .. } => (
            format!("Komma v{version} ready"),
            "Verified and staged. Restart Komma to finish installing.".to_string(),
            false,
        ),
        UpdateStatus::Installing { version } => (
            format!("Installing v{version}…"),
            "Komma will relaunch automatically.".to_string(),
            false,
        ),
        UpdateStatus::Error(msg) => (
            format!("Komma v{}", snap.current_version),
            msg.clone(),
            true,
        ),
    };

    let is_ready = matches!(snap.status, UpdateStatus::ReadyToRestart { .. });
    let is_busy = snap.is_busy();
    let btn_label = if is_ready {
        "Restart to update"
    } else if is_busy {
        "Working…"
    } else {
        "Check for updates"
    };

    let mut card = div()
        .w_full()
        .rounded(rem(12.))
        .bg(rgba(t.bg_elevated))
        .border_1()
        .border_color(rgba(t.border_subtle))
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(
            div()
                .w_full()
                .px(rem(14.))
                .py(rem(12.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(rem(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(rem(10.))
                        .child(
                            div()
                                .w(rem(30.))
                                .h(rem(30.))
                                .rounded(rem(8.))
                                .bg(rgba(t.bg_canvas))
                                .border_1()
                                .border_color(rgba(t.border_subtle))
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .child(
                                    svg()
                                        .data(if is_ready {
                                            RESTART_ARROW_SVG
                                        } else {
                                            UPDATES_TAB_SVG
                                        })
                                        .w(rem(16.))
                                        .h(rem(16.))
                                        .text_color(rgba(if is_ready {
                                            t.accent
                                        } else {
                                            t.text_secondary
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .justify_center()
                                .child(
                                    div()
                                        .font_family(FONT_UI)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_size(rem(13.))
                                        .line_height(rem(16.))
                                        .text_color(rgba(t.text_primary))
                                        .child(status_title),
                                )
                                .child(
                                    div()
                                        .font_family(FONT_UI)
                                        .text_size(rem(11.5))
                                        .line_height(rem(15.))
                                        .text_color(rgba(if is_error {
                                            t.error
                                        } else {
                                            t.text_muted
                                        }))
                                        .child(status_sub),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("settings-updates-action-btn")
                        .h(rem(28.))
                        .px(rem(10.))
                        .rounded(rem(8.))
                        .bg(rgba(if is_ready {
                            with_alpha(t.accent, 0.90 + 0.10 * btn_hov)
                        } else {
                            lerp_rgb(t.bg_canvas, t.bg_hover, btn_hov)
                        }))
                        .border_1()
                        .border_color(rgba(if is_ready {
                            t.accent
                        } else {
                            t.border_color
                        }))
                        .when(!is_busy, |el| el.cursor_pointer())
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .font_family(FONT_UI)
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(rem(12.))
                        .text_color(rgba(if is_ready {
                            0xffffffff
                        } else if is_busy {
                            t.text_muted
                        } else {
                            t.text_primary
                        }))
                        .on_hover(move |hovered, _, cx| {
                            let _ = root_btn_h.update(cx, |r, cx| {
                                r.animate_fade(
                                    "upd-action-btn",
                                    if *hovered { 1.0 } else { 0.0 },
                                    cx,
                                );
                            });
                        })
                        .on_clickable(move |_, _, cx| {
                            if is_busy {
                                return;
                            }
                            let _ = root_btn_c.update(cx, |r, cx| {
                                if is_ready {
                                    r.install_update_and_restart(cx);
                                } else {
                                    r.check_for_updates(cx);
                                }
                            });
                        })
                        .child(btn_label),
                ),
        );

    if let UpdateStatus::Downloading {
        downloaded_bytes,
        total_bytes,
        ..
    } = &snap.status
    {
        let frac = if *total_bytes > 0 {
            (*downloaded_bytes as f32 / *total_bytes as f32).clamp(0.02, 1.0)
        } else {
            0.25
        };
        card = card
            .child(super::render_dashed_divider(t.border_color, 14.0, 0.0))
            .child(
                div().w_full().px(rem(14.)).py(rem(10.)).child(
                    div()
                        .w_full()
                        .h(rem(5.))
                        .rounded(rem(3.))
                        .bg(rgba(t.bg_sunken))
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(frac))
                                .rounded(rem(3.))
                                .bg(rgba(t.accent)),
                        ),
                ),
            );
    }

    if let UpdateStatus::ReadyToRestart {
        version,
        notes,
        pub_date,
        ..
    } = &snap.status
    {
        if !notes.trim().is_empty() {
            card = card
                .child(super::render_dashed_divider(t.border_color, 14.0, 0.0))
                .child(
                    div()
                        .w_full()
                        .px(rem(14.))
                        .py(rem(12.))
                        .flex()
                        .flex_col()
                        .gap(rem(4.))
                        .child(
                            div()
                                .font_family(FONT_UI)
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(rem(11.5))
                                .text_color(rgba(t.text_secondary))
                                .child(if pub_date.is_empty() {
                                    format!("What’s new in v{version}")
                                } else {
                                    format!("What’s new in v{version} · {pub_date}")
                                }),
                        )
                        .child(
                            div()
                                .font_family(FONT_UI)
                                .text_size(rem(12.))
                                .line_height(rem(17.))
                                .text_color(rgba(t.text_primary))
                                .child(notes.trim().to_string()),
                        ),
                );
        }
    }

    div()
        .w_full()
        .h_full()
        .p(rem(16.))
        .flex()
        .flex_col()
        .gap(rem(12.))
        .child(
            div()
                .font_family(FONT_UI)
                .font_weight(FontWeight::MEDIUM)
                .text_size(rem(14.))
                .text_color(rgba(t.text_primary))
                .child("Updates"),
        )
        .child(card)
        .child(
            div()
                .font_family(FONT_UI)
                .text_size(rem(11.5))
                .line_height(rem(16.))
                .text_color(rgba(t.text_muted))
                .child(
                    "Komma checks for updates automatically in the background, verifies SHA-256 checksums, and waits until you click Restart to update.",
                ),
        )
        .into_any_element()
}
