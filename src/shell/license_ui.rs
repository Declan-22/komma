//! GPUI UI components for Komma's 7-day free trial & Polar.sh license key system:
//! - Sidebar bottom-left countdown timer badge (clickable to open Settings > Billing)
//! - First-launch "Have a license key?" prompt modal
//! - Full-window hard lock screen when the 7-day trial expires
//! - Settings > Billing tab panel (status, activation, deactivation, checkout link)

use std::collections::HashMap;

use gpui::{AnyElement, FontWeight, MouseButton, WeakEntity, Window, deferred, div, prelude::*, px, rgba, svg};

use super::ClickableControl;
use super::root::RootView;
use super::text_field::{TextFieldState, render_text_field_content};
use crate::icons::ICON_LOCK;
use crate::license::{LicenseSnapshot, LicenseStatus};
use crate::theme::{FONT_SERIF, FONT_UI, Theme, WEIGHT_MEDIUM, lerp_rgb, rem, with_alpha};

pub const BILLING_TAB_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5">
		<rect x="2.5" y="5" width="19" height="14" rx="3" />
		<path d="M2.5 10h19M6.5 14.5h3" />
	</g>
</svg>"#;

const ARROW_UP_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="2.2" d="M12 5.5V19m6-8s-4.419-6-6-6s-6 6-6 6" />
</svg>"#;

/// Compact bottom-left sidebar Free trial pill (FONT_UI sans, text_secondary + text_muted).
/// Hidden automatically once licensed. Clicking opens Settings > Billing.
pub fn render_sidebar_trial_badge(
    t: &Theme,
    root: WeakEntity<RootView>,
    snap: &LicenseSnapshot,
    fades: &HashMap<String, f32>,
) -> Option<AnyElement> {
    if !matches!(snap.status, LicenseStatus::Trial { .. }) {
        return None;
    }

    let hov = fades.get("sb-trial-badge").copied().unwrap_or(0.0);
    let root_h = root.clone();
    let root_c = root;

    Some(
        div()
            .w_full()
            .mt(rem(4.))
            .mb(rem(-4.))
            .flex()
            .flex_row()
            .items_center()
            .child(
                div()
                    .id("sidebar-trial-badge")
                    .h(rem(22.))
                    .px(rem(6.))
                    .rounded(rem(7.))
                    .bg(rgba(with_alpha(t.bg_active, hov)))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem(6.))
                    .on_hover(move |hovered, _, cx| {
                        let _ = root_h.update(cx, |r, cx| {
                            r.animate_fade(
                                "sb-trial-badge",
                                if *hovered { 1.0 } else { 0.0 },
                                cx,
                            );
                        });
                    })
                    .on_clickable(move |_, _, cx| {
                        let _ = root_c.update(cx, |r, cx| {
                            r.open_billing_settings(cx);
                        });
                    })
                    .child(
                        div()
                            .font_family(FONT_UI)
                            .font_weight(FontWeight::NORMAL)
                            .text_size(rem(11.))
                            .text_color(rgba(t.text_secondary))
                            .child("Free trial"),
                    )
                    .child(
                        div()
                            .font_family(FONT_UI)
                            .font_weight(FontWeight::NORMAL)
                            .text_size(rem(10.5))
                            .text_color(rgba(t.text_muted))
                            .child(snap.countdown_short.clone()),
                    ),
            )
            .into_any_element(),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_license_key_input_box(
    id: &'static str,
    t: &Theme,
    field: &TextFieldState,
    focused: bool,
    caret_visible: bool,
    root: WeakEntity<RootView>,
) -> AnyElement {
    let root_down = root.clone();
    let root_move = root;

    div()
        .id(id)
        .w_full()
        .h(rem(32.))
        .px(rem(8.))
        .rounded(rem(8.))
        .bg(rgba(t.bg_sunken))
        .border_1()
        .border_color(rgba(t.border_color))
        .cursor_text()
        .flex()
        .flex_row()
        .items_center()
        .child(render_text_field_content(
            format!("{id}-inner"),
            t,
            field,
            "KOMMA-XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX",
            12.5,
            focused,
            caret_visible,
            move |x, clicks, shift, window, cx| {
                let _ = root_down.update(cx, |r, cx| {
                    r.license_input_mouse_down(x, clicks, shift, window, cx);
                });
            },
            move |x, window, cx| {
                let _ = root_move.update(cx, |r, cx| {
                    r.license_input_mouse_move(x, window, cx);
                });
            },
        ))
        .into_any_element()
}

/// First-launch onboarding prompt matching Komma's native modal design.
#[allow(clippy::too_many_arguments)]
pub fn render_initial_license_prompt(
    t: &Theme,
    root: WeakEntity<RootView>,
    _snap: &LicenseSnapshot,
    field: &TextFieldState,
    focused: bool,
    caret_visible: bool,
    busy: bool,
    error: Option<&str>,
    progress: f32,
    fades: &HashMap<String, f32>,
) -> AnyElement {
    let opacity = progress.clamp(0.0, 1.0);
    let can_submit = !field.as_str().trim().is_empty() && !busy;
    let act_hov = fades.get("lic-init-act").copied().unwrap_or(0.0);
    let trial_hov = fades.get("lic-init-trial").copied().unwrap_or(0.0);
    let buy_hov = fades.get("lic-init-buy").copied().unwrap_or(0.0);

    let root_act_h = root.clone();
    let root_act_c = root.clone();
    let root_trial_h = root.clone();
    let root_trial_c = root.clone();
    let root_buy_h = root.clone();

    deferred(
        div()
            .id("initial-license-prompt-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .bg(rgba(with_alpha(
                0x000000ff,
                (if t.is_dark() { 0.22 } else { 0.12 }) * opacity,
            )))
            .flex()
            .items_center()
            .justify_center()
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("initial-license-prompt-card")
                    .relative()
                    .w(rem(356.))
                    .p(rem(10.))
                    .rounded(rem(13.))
                    .bg(rgba(t.bg_canvas))
                    .border_1()
                    .border_color(rgba(t.border_color))
                    .shadow(vec![t.shadow_lg()])
                    .opacity(opacity)
                    .flex()
                    .flex_col()
                    .gap(rem(8.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    // Header
                    .child(
                        div()
                            .pl(rem(2.))
                            .font_family(FONT_UI)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(rem(14.5))
                            .text_color(rgba(t.text_primary))
                            .child("Welcome to Komma"),
                    )
                    // Copy with inline underlined "here" link (period stays attached to "here")
                    .child(
                        div()
                            .pl(rem(2.))
                            .flex()
                            .flex_col()
                            .gap(rem(1.))
                            .font_family(FONT_UI)
                            .text_size(rem(12.5))
                            .line_height(rem(17.5))
                            .text_color(rgba(t.text_secondary))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_baseline()
                                    .child("Have a license key? If not, buy it ")
                                    .child(
                                        div()
                                            .id("initial-license-buy-here")
                                            .cursor_pointer()
                                            .text_decoration_1()
                                            .text_color(rgba(lerp_rgb(
                                                t.text_primary,
                                                t.accent,
                                                buy_hov * 0.5,
                                            )))
                                            .on_hover(move |hovered, _, cx| {
                                                let _ = root_buy_h.update(cx, |r, cx| {
                                                    r.animate_fade(
                                                        "lic-init-buy",
                                                        if *hovered { 1.0 } else { 0.0 },
                                                        cx,
                                                    );
                                                });
                                            })
                                            .on_clickable(move |_, _, _| {
                                                crate::license::open_checkout_url();
                                            })
                                            .child("here"),
                                    )
                                    .child("."),
                            )
                            .child("Enter it below, or start your 7-day free trial."),
                    )
                    // Input + smooth zero-flicker sliding inline error reveal
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .child(render_license_key_input_box(
                                "initial-license-input",
                                t,
                                field,
                                focused,
                                caret_visible,
                                root.clone(),
                            ))
                            .when_some(error, |el, msg| {
                                let p = fades
                                    .get("lic-err-vis")
                                    .copied()
                                    .unwrap_or(0.0)
                                    .clamp(0.0, 1.0);
                                let eased = p * p * (3.0 - 2.0 * p);
                                el.when(eased > 0.005, |el| {
                                    el.child(
                                        div()
                                            .w_full()
                                            .pt(rem(6.0 * eased))
                                            .h(rem(22.0 * eased))
                                            .overflow_hidden()
                                            .opacity(eased)
                                            .child(
                                                div()
                                                    .pl(rem(2.))
                                                    .font_family(FONT_UI)
                                                    .text_size(rem(11.5))
                                                    .line_height(rem(16.))
                                                    .text_color(rgba(t.error))
                                                    .child(msg.to_string()),
                                            ),
                                    )
                                })
                            }),
                    )
                    // Footer buttons matching modals.rs
                    .child(
                        div()
                            .pt(rem(2.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap(rem(6.))
                            .child(
                                div()
                                    .id("initial-license-trial-btn")
                                    .h(rem(28.))
                                    .px(rem(12.))
                                    .rounded(rem(8.))
                                    .bg(rgba(lerp_rgb(t.bg_canvas, t.bg_hover, trial_hov)))
                                    .border_1()
                                    .border_color(rgba(lerp_rgb(
                                        t.border_color,
                                        t.border_strong,
                                        trial_hov,
                                    )))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .font_family(FONT_UI)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(rem(12.5))
                                    .text_color(rgba(t.text_primary))
                                    .on_hover(move |hovered, _, cx| {
                                        let _ = root_trial_h.update(cx, |r, cx| {
                                            r.animate_fade(
                                                "lic-init-trial",
                                                if *hovered { 1.0 } else { 0.0 },
                                                cx,
                                            );
                                        });
                                    })
                                    .on_clickable(move |_, _, cx| {
                                        let _ = root_trial_c.update(cx, |r, cx| {
                                            r.dismiss_initial_license_prompt(cx);
                                        });
                                    })
                                    .child("Start 7-day trial"),
                            )
                            .child(
                                div()
                                    .id("initial-license-activate-btn")
                                    .h(rem(28.))
                                    .px(rem(14.))
                                    .rounded(rem(8.))
                                    .bg(rgba(if can_submit {
                                        lerp_rgb(t.accent, t.bg_elevated, act_hov * 0.14)
                                    } else {
                                        t.bg_active
                                    }))
                                    .when(can_submit, |el| el.cursor_pointer())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .font_family(FONT_UI)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(rem(12.5))
                                    .text_color(rgba(if can_submit {
                                        0xffffffff
                                    } else {
                                        t.text_muted
                                    }))
                                    .on_hover(move |hovered, _, cx| {
                                        let _ = root_act_h.update(cx, |r, cx| {
                                            r.animate_fade(
                                                "lic-init-act",
                                                if *hovered { 1.0 } else { 0.0 },
                                                cx,
                                            );
                                        });
                                    })
                                    .on_clickable(move |_, _, cx| {
                                        if can_submit {
                                            let _ = root_act_c.update(cx, |r, cx| {
                                                r.submit_license_activation(cx);
                                            });
                                        }
                                    })
                                    .child(if busy { "Activating..." } else { "Activate" }),
                            ),
                    ),
            ),
    )
    .with_priority(1200)
    .into_any_element()
}

/// Hard full-window lock screen rendered in place of the entire app once the 7-day trial ends.
#[allow(clippy::too_many_arguments)]
pub fn render_license_lock_screen(
    t: &Theme,
    root: WeakEntity<RootView>,
    snap: &LicenseSnapshot,
    field: &TextFieldState,
    focused: bool,
    caret_visible: bool,
    busy: bool,
    error: Option<&str>,
    fades: &HashMap<String, f32>,
) -> AnyElement {
    let act_hov = fades.get("lic-lock-act").copied().unwrap_or(0.0);
    let buy_hov = fades.get("lic-lock-buy").copied().unwrap_or(0.0);
    let root_act_h = root.clone();
    let root_act_c = root.clone();
    let root_buy_h = root.clone();

    div()
        .id("license-lock-screen")
        .size_full()
        .bg(rgba(t.bg_canvas))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .p(rem(28.))
        .child(
            div()
                .w_full()
                .max_w(rem(430.))
                .rounded(rem(20.))
                .bg(rgba(t.bg_sunken))
                .border_1()
                .border_color(rgba(t.border_color))
                .p(rem(28.))
                .flex()
                .flex_col()
                .gap(rem(16.))
                .child(
                    div()
                        .w(rem(40.))
                        .h(rem(40.))
                        .rounded(rem(11.))
                        .bg(rgba(t.bg_elevated))
                        .border_1()
                        .border_color(rgba(t.border_color))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .data(ICON_LOCK)
                                .w(rem(20.))
                                .h(rem(20.))
                                .text_color(rgba(t.text_primary)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(rem(6.))
                        .child(
                            div()
                                .font_family(FONT_SERIF)
                                .text_size(rem(23.))
                                .line_height(rem(28.))
                                .text_color(rgba(t.text_primary))
                                .child("Your 7-day free trial has ended"),
                        )
                        .child(
                            div()
                                .font_family(FONT_UI)
                                .text_size(rem(13.))
                                .line_height(rem(19.))
                                .text_color(rgba(t.text_secondary))
                                .child(if snap.clock_tampered {
                                    "Trial verification failed or system clock rollback was detected. Enter a valid Komma license key to continue."
                                } else {
                                    "Enter your Komma license key below to unlock the app and keep using all of your local notes, voice typing, and transcription offline."
                                }),
                        ),
                )
                .child(render_license_key_input_box(
                    "lock-screen-license-input",
                    t,
                    field,
                    focused,
                    caret_visible,
                    root.clone(),
                ))
                .when_some(error, |el, msg| {
                    el.child(
                        div()
                            .font_family(FONT_UI)
                            .text_size(rem(12.))
                            .line_height(rem(17.))
                            .text_color(rgba(t.error))
                            .child(msg.to_string()),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(rem(8.))
                        .child(
                            div()
                                .id("lock-screen-activate-btn")
                                .w_full()
                                .h(rem(38.))
                                .rounded(rem(11.))
                                .bg(rgba(lerp_rgb(t.accent, t.accent_border, act_hov)))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_family(FONT_UI)
                                .font_weight(WEIGHT_MEDIUM)
                                .text_size(rem(13.5))
                                .text_color(rgba(t.accent_text))
                                .on_hover(move |hovered, _, cx| {
                                    let _ = root_act_h.update(cx, |r, cx| {
                                        r.animate_fade(
                                            "lic-lock-act",
                                            if *hovered { 1.0 } else { 0.0 },
                                            cx,
                                        );
                                    });
                                })
                                .on_clickable(move |_, _, cx| {
                                    let _ = root_act_c.update(cx, |r, cx| {
                                        r.submit_license_activation(cx);
                                    });
                                })
                                .child(if busy {
                                    "Activating..."
                                } else {
                                    "Activate License"
                                }),
                        )
                        .child(
                            div()
                                .id("lock-screen-purchase-btn")
                                .w_full()
                                .h(rem(36.))
                                .rounded(rem(11.))
                                .bg(rgba(lerp_rgb(t.bg_elevated, t.bg_hover, buy_hov)))
                                .border_1()
                                .border_color(rgba(t.border_color))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_family(FONT_UI)
                                .font_weight(WEIGHT_MEDIUM)
                                .text_size(rem(13.))
                                .text_color(rgba(t.text_primary))
                                .on_hover(move |hovered, _, cx| {
                                    let _ = root_buy_h.update(cx, |r, cx| {
                                        r.animate_fade(
                                            "lic-lock-buy",
                                            if *hovered { 1.0 } else { 0.0 },
                                            cx,
                                        );
                                    });
                                })
                                .on_clickable(move |_, _, _| {
                                    crate::license::open_checkout_url();
                                })
                                .child("Purchase License ($39 one-time)"),
                        ),
                )
                .child(
                    div()
                        .font_family(FONT_UI)
                        .text_size(rem(11.5))
                        .text_color(rgba(t.text_muted))
                        .child("One-time purchase · 2 personal computers · Instant emailed key via Polar"),
                ),
        )
        .into_any_element()
}

/// Settings > Billing tab panel styled identically to Appearance and Calendar tabs.
#[allow(clippy::too_many_arguments)]
pub fn render_billing_settings_panel(
    t: &Theme,
    root: WeakEntity<RootView>,
    snap: &LicenseSnapshot,
    field: &TextFieldState,
    focused: bool,
    caret_visible: bool,
    busy: bool,
    error: Option<&str>,
    fades: &HashMap<String, f32>,
    _window: &Window,
) -> AnyElement {
    let can_submit = !field.as_str().trim().is_empty() && !busy;
    let act_hov = fades.get("lic-set-act").copied().unwrap_or(0.0);
    let buy_hov = fades.get("lic-set-buy").copied().unwrap_or(0.0);
    let deact_hov = fades.get("lic-set-deact").copied().unwrap_or(0.0);

    let root_act_h = root.clone();
    let root_act_c = root.clone();
    let root_buy_h = root.clone();
    let root_deact_h = root.clone();
    let root_deact_c = root.clone();

    let mut card = div()
        .w_full()
        .rounded(rem(16.))
        .bg(rgba(t.bg_elevated))
        .border_1()
        .border_color(rgba(t.border_color))
        .overflow_hidden()
        .flex()
        .flex_col();

    if snap.is_licensed() {
        // Row 1: Active license status + Deactivate button
        card = card.child(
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
                                        .data(BILLING_TAB_SVG)
                                        .w(rem(16.))
                                        .h(rem(16.))
                                        .text_color(rgba(t.text_secondary)),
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
                                        .line_height(rem(15.))
                                        .text_color(rgba(t.text_primary))
                                        .child("Active license"),
                                )
                                .child(
                                    div()
                                        .font_family(FONT_UI)
                                        .text_size(rem(11.5))
                                        .line_height(rem(14.))
                                        .text_color(rgba(t.text_muted))
                                        .child(snap.masked_key.clone().unwrap_or_default()),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("settings-billing-deactivate-btn")
                        .h(rem(28.))
                        .px(rem(10.))
                        .rounded(rem(8.))
                        .bg(rgba(lerp_rgb(t.bg_canvas, t.bg_hover, deact_hov)))
                        .border_1()
                        .border_color(rgba(t.border_color))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .font_family(FONT_UI)
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(rem(12.))
                        .text_color(rgba(t.error))
                        .on_hover(move |hovered, _, cx| {
                            let _ = root_deact_h.update(cx, |r, cx| {
                                r.animate_fade(
                                    "lic-set-deact",
                                    if *hovered { 1.0 } else { 0.0 },
                                    cx,
                                );
                            });
                        })
                        .on_clickable(move |_, _, cx| {
                            let _ = root_deact_c.update(cx, |r, cx| {
                                r.submit_license_deactivation(cx);
                            });
                        })
                        .child(if busy { "Deactivating..." } else { "Deactivate" }),
                ),
        );

        if let Some(summary) = snap.activations_summary() {
            card = card
                .child(super::render_dashed_divider(t.border_color, 14.0, 0.0))
                .child(
                    div()
                        .w_full()
                        .px(rem(14.))
                        .py(rem(10.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(rem(10.))
                        .child(
                            div()
                                .font_family(FONT_UI)
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(rem(12.))
                                .text_color(rgba(t.text_secondary))
                                .child("Activations"),
                        )
                        .child(
                            div()
                                .font_family(FONT_UI)
                                .text_size(rem(12.))
                                .text_color(rgba(t.text_muted))
                                .child(summary),
                        ),
                );
        }
    } else {
        // Row 1: Trial status + Purchase button
        card = card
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
                                            .data(BILLING_TAB_SVG)
                                            .w(rem(16.))
                                            .h(rem(16.))
                                            .text_color(rgba(t.text_secondary)),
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
                                            .line_height(rem(15.))
                                            .text_color(rgba(t.text_primary))
                                            .child("Free trial"),
                                    )
                                    .child(
                                        div()
                                            .font_family(FONT_UI)
                                            .text_size(rem(11.5))
                                            .line_height(rem(14.))
                                            .text_color(rgba(t.text_muted))
                                            .child(snap.countdown_short.clone()),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("settings-billing-buy-btn")
                            .h(rem(28.))
                            .px(rem(10.))
                            .rounded(rem(8.))
                            .bg(rgba(lerp_rgb(t.bg_canvas, t.bg_hover, buy_hov)))
                            .border_1()
                            .border_color(rgba(t.border_color))
                            .cursor_pointer()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(rem(4.))
                            .flex_shrink_0()
                            .font_family(FONT_UI)
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(rem(12.))
                            .on_hover(move |hovered, _, cx| {
                                let _ = root_buy_h.update(cx, |r, cx| {
                                    r.animate_fade(
                                        "lic-set-buy",
                                        if *hovered { 1.0 } else { 0.0 },
                                        cx,
                                    );
                                });
                            })
                            .on_clickable(move |_, _, _| {
                                crate::license::open_checkout_url();
                            })
                            .child(
                                div()
                                    .text_color(rgba(t.text_primary))
                                    .child("Purchase"),
                            )
                            .child(
                                div()
                                    .text_color(rgba(t.text_secondary))
                                    .child("$39"),
                            ),
                    ),
            )
            .child(super::render_dashed_divider(t.border_color, 14.0, 0.0))
            // Row 2: Dictionary-style License key input with nested up-arrow submit button inside
            .child({
                let root_in_d = root.clone();
                let root_in_m = root.clone();
                div()
                    .w_full()
                    .px(rem(14.))
                    .py(rem(12.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("settings-billing-license-input")
                            .w_full()
                            .h(rem(32.))
                            .pl(rem(9.))
                            .pr(rem(3.5))
                            .rounded(rem(9.))
                            .bg(rgba(t.bg_sunken))
                            .border_1()
                            .border_color(rgba(t.border_color))
                            .cursor_text()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(rem(6.))
                            .child(render_text_field_content(
                                "settings-billing-license-input-inner",
                                t,
                                field,
                                "KOMMA-XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX",
                                12.5,
                                focused,
                                caret_visible,
                                move |x, clicks, shift, window, cx| {
                                    let _ = root_in_d.update(cx, |r, cx| {
                                        r.license_input_mouse_down(x, clicks, shift, window, cx);
                                    });
                                },
                                move |x, window, cx| {
                                    let _ = root_in_m.update(cx, |r, cx| {
                                        r.license_input_mouse_move(x, window, cx);
                                    });
                                },
                            ))
                            .child(
                                div()
                                    .id("settings-billing-activate-btn")
                                    .w(rem(23.))
                                    .h(rem(23.))
                                    .rounded(rem(5.5))
                                    .bg(rgba(if can_submit {
                                        lerp_rgb(t.accent, t.bg_elevated, act_hov * 0.14)
                                    } else {
                                        t.bg_active
                                    }))
                                    .flex_shrink_0()
                                    .when(can_submit, |el| el.cursor_pointer())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .on_hover(move |hovered, _, cx| {
                                        let _ = root_act_h.update(cx, |r, cx| {
                                            r.animate_fade(
                                                "lic-set-act",
                                                if *hovered { 1.0 } else { 0.0 },
                                                cx,
                                            );
                                        });
                                    })
                                    .on_clickable(move |_, _, cx| {
                                        if can_submit {
                                            let _ = root_act_c.update(cx, |r, cx| {
                                                r.submit_license_activation(cx);
                                            });
                                        }
                                    })
                                    .child(
                                        svg()
                                            .data(ARROW_UP_SVG)
                                            .w(rem(13.))
                                            .h(rem(13.))
                                            .text_color(rgba(if can_submit {
                                                0xffffffff
                                            } else {
                                                t.text_muted
                                            })),
                                    ),
                            ),
                    )
                    .when_some(error, |el, msg| {
                        let p = fades
                            .get("lic-err-vis")
                            .copied()
                            .unwrap_or(0.0)
                            .clamp(0.0, 1.0);
                        let eased = p * p * (3.0 - 2.0 * p);
                        el.when(eased > 0.005, |el| {
                            el.child(
                                div()
                                    .w_full()
                                    .pt(rem(6.0 * eased))
                                    .h(rem(22.0 * eased))
                                    .overflow_hidden()
                                    .opacity(eased)
                                    .child(
                                        div()
                                            .font_family(FONT_UI)
                                            .text_size(rem(11.5))
                                            .line_height(rem(16.))
                                            .text_color(rgba(t.error))
                                            .child(msg.to_string()),
                                    ),
                            )
                        })
                    })
            });
    }

    div()
        .id("settings-billing-panel")
        .flex_1()
        .min_w(px(0.))
        .min_h(px(0.))
        .p(rem(14.))
        .flex()
        .flex_col()
        .gap(rem(8.))
        .child(
            div()
                .pl(rem(6.))
                .font_family(FONT_SERIF)
                .font_weight(FontWeight::NORMAL)
                .text_size(rem(19.))
                .line_height(rem(23.))
                .text_color(rgba(t.text_primary))
                .child("Billing"),
        )
        .child(card)
        .into_any_element()
}
