//! Speakers management page:
//! - Matches komma's note-list layout (separated 12px-rounded rows, 30x30 icon badge,
//!   13.5/12 typography, 26x26 7px-rounded action buttons with 17px SVG icons & smooth hover fades).
//! - Clicking a speaker's Voice Clips button smoothly fades in an anchored `bg_canvas` popup modal
//!   with two 50%-width Record Mic / Record Desktop buttons (custom icons, `bg_canvas`/`border_subtle`
//!   -> `bg_hover`/`border_color` fade), `text_primary` hover overlay on Save, and a scrollable
//!   (`max_h(220)`) list of `bg_elevated` minimal waveform voice clips below.

use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use gpui::{
    AnyElement, FontWeight, MouseButton, ScrollHandle, WeakEntity, deferred, div, prelude::*, px,
    rgba, svg,
};

use super::ClickableControl;
use super::note_editor::{
    ENHANCE_BANNER_FADE_SECS, ENHANCE_BANNER_SLIDE_SECS, EnhanceStep, render_enhance_timeline,
};
use super::root::RootView;
use super::smooth_scroll::{SmoothScrollId, smooth_scroll_wrapper};
use chrono::{Datelike, Local, TimeZone};
use crate::diarize::SpeakerSampleFile;
use crate::icons::{
    ICON_NOTE, ICON_PLAY, ICON_PLUS, ICON_RECORD_DESKTOP, ICON_RECORD_MIC, ICON_RENAME,
    ICON_SPEAKERS, ICON_STOP, ICON_TRASH, ICON_VOICE_CLIPS, speaker_icon_by_name,
};
use crate::models::{DownloadProgress, WESPEAKER_RESNET34_ID};
use crate::persist::{MeetingRecord, SpeakerChannel, SpeakerProfileRecord, TabTarget};
use crate::theme::{FONT_MONO, FONT_SERIF, FONT_UI, Theme, lerp_rgb, rem, with_alpha};

const ICON_BACK_CHEVRON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" d="m15 6l-6 6l6 6" />
</svg>"#;

const ICON_REFRESH: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.6">
		<path d="M20 11a8.1 8.1 0 0 0-15.5-2m-.5-4v4h4" />
		<path d="M4 13a8.1 8.1 0 0 0 15.5 2m.5 4v-4h-4" />
	</g>
</svg>"#;

const ICON_EDIT_PENCIL: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 16 16">
	<path d="M0 0h16v16H0z" fill="none" />
	<path fill="currentColor" d="M14.236 1.764a2.62 2.62 0 0 0-3.707 0L2.657 9.635a2.96 2.96 0 0 0-.772 1.355l-.87 3.386a.5.5 0 0 0 .61.608l3.385-.869a2.95 2.95 0 0 0 1.354-.772l7.872-7.872a2.62 2.62 0 0 0 0-3.707m-3 .707a1.621 1.621 0 1 1 2.293 2.293l-.779.779l-2.293-2.293zM9.75 3.957l2.293 2.293l-6.386 6.386a1.95 1.95 0 0 1-.896.51l-2.567.66l.66-2.567a1.94 1.94 0 0 1 .51-.896z" />
</svg>"#;

/// Active voice-clip recording state passed into `render_speakers_page`.
#[derive(Clone, Debug)]
pub struct SpeakerEnrollUi {
    pub speaker_id: i64,
    pub source: SpeakerChannel,
    pub elapsed_secs: f32,
    pub level: f32,
    pub processing: bool,
}

#[allow(clippy::too_many_arguments)]
pub fn render_speakers_page(
    t: &Theme,
    root: WeakEntity<RootView>,
    scroll_handle: &ScrollHandle,
    clips_scroll: &ScrollHandle,
    speakers: &[SpeakerProfileRecord],
    popover_speaker_id: Option<i64>,
    popover_progress: f32,
    playing_clip: Option<(&Path, f32)>,
    enroll_ui: Option<&SpeakerEnrollUi>,
    enroll_status: Option<&str>,
    download: Option<&DownloadProgress>,
    model_readiness: &HashMap<String, bool>,
    speaker_clips: &HashMap<i64, Vec<SpeakerSampleFile>>,
    fades: &HashMap<String, f32>,
) -> AnyElement {
    let t_copy = *t;
    let model_ready = model_readiness
        .get(WESPEAKER_RESNET34_ID)
        .copied()
        .unwrap_or(false);
    let dl_state = download.filter(|d| d.model_id == WESPEAKER_RESNET34_ID);
    let is_downloading = dl_state.is_some_and(|d| !d.done);
    let dl_frac = dl_state.map(|d| d.fraction()).unwrap_or(0.0);
    let dl_label = dl_state.map(|d| {
        let mb_done = d.bytes_downloaded as f64 / (1024.0 * 1024.0);
        let mb_tot = d.total_bytes as f64 / (1024.0 * 1024.0);
        format!("{:.0}% · {:.0} / {:.0} MB", d.fraction() * 100.0, mb_done, mb_tot)
    });
    let add_fade = fades.get("speakers-add-btn").copied().unwrap_or(0.0);
    let dl_fade = fades.get("speakers-dl-btn").copied().unwrap_or(0.0);
    let root_bg_close = root.clone();
    let root_as = root.clone();
    let scroll_as = scroll_handle.clone();

    div()
        .id("speakers-page")
        .track_scroll(scroll_handle)
        .on_mouse_down(MouseButton::Middle, move |ev, _, cx| {
            let _ = root_as.update(cx, |r, cx| {
                r.start_autoscroll(scroll_as.clone(), ev.position, cx);
            });
            cx.stop_propagation();
        })
        .flex_1()
        .h_full()
        .overflow_y_scroll()
        .bg(rgba(t.bg_canvas))
        // ALLOW_LEFT_MOUSE_DOWN(backdrop): clicking canvas closes the open speaker voice clips popover
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            let _ = root_bg_close.update(cx, |r, cx| {
                r.close_speaker_clips_popover(cx);
            });
        })
        .child(
            smooth_scroll_wrapper(SmoothScrollId::Page, scroll_handle.clone(), root.clone())
                .flex()
                .flex_col()
                .items_center()
                .px(rem(32.))
                .py(rem(28.))
                .child(
                    div()
                        .w_full()
                        .max_w(rem(640.))
                        .flex()
                        .flex_col()
                        .gap(rem(18.))
                // Page header
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(rem(4.))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(rem(12.))
                                .child(
                                    div()
                                        .font_family(FONT_SERIF)
                                        .font_weight(FontWeight::NORMAL)
                                        .text_size(rem(25.))
                                        .line_height(rem(30.))
                                        .text_color(rgba(t.text_primary))
                                        .child("Speakers"),
                                )
                                .child({
                                    let root_add = root.clone();
                                    let root_hov = root.clone();
                                    let bg = lerp_rgb(
                                        t.subtle_btn_bg(),
                                        t.subtle_btn_hover(),
                                        add_fade,
                                    );
                                    let fg = lerp_rgb(t.text_secondary, t.text_primary, add_fade);
                                    div()
                                        .id("add-speaker-btn")
                                        .h(rem(28.))
                                        .px(rem(10.))
                                        .rounded(rem(7.5))
                                        .bg(rgba(bg))
                                        .border_1()
                                        .border_color(rgba(t.subtle_btn_border()))
                                        .cursor_pointer()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(rem(5.))
                                        .on_hover(move |hovered, _, cx| {
                                            let _ = root_hov.update(cx, |r, cx| {
                                                r.animate_fade(
                                                    "speakers-add-btn",
                                                    if *hovered { 1.0 } else { 0.0 },
                                                    cx,
                                                );
                                            });
                                        })
                                        .on_clickable(move |_, _, cx| {
                                            let _ = root_add.update(cx, |r, cx| {
                                                r.open_create_speaker_modal(cx);
                                            });
                                        })
                                        .child(
                                            svg()
                                                .data(ICON_PLUS)
                                                .w(rem(14.))
                                                .h(rem(14.))
                                                .text_color(rgba(fg)),
                                        )
                                        .child(
                                            div()
                                                .font_family(FONT_UI)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_size(rem(12.))
                                                .text_color(rgba(fg))
                                                .child("Add Speaker"),
                                        )
                                }),
                        )
                        .child(
                            div()
                                .font_family(FONT_UI)
                                .text_size(rem(13.))
                                .text_color(rgba(t.text_muted))
                                .child("Save short voice clips so Komma recognizes speakers in your transcripts."),
                        ),
                )
                // Model download callout if diarization models aren't downloaded yet
                .when(!model_ready, |el| {
                    let root_dl = root.clone();
                    let root_dl_h = root.clone();
                    let dl_bg = lerp_rgb(t.bg_canvas, t.bg_hover, dl_fade);
                    let dl_bd = lerp_rgb(t.border_subtle, t.border_color, dl_fade);
                    el.child(
                        div()
                            .w_full()
                            .px(rem(14.))
                            .py(rem(12.))
                            .rounded(rem(12.))
                            .bg(rgba(t.bg_elevated))
                            .border_1()
                            .border_color(rgba(t.border_color))
                            .flex()
                            .flex_col()
                            .gap(rem(8.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(rem(12.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap(rem(2.))
                                            .child(
                                                div()
                                                    .font_family(FONT_UI)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_size(rem(13.))
                                                    .text_color(rgba(t.text_primary))
                                                    .child("Speaker Diarization model required"),
                                            )
                                            .child(
                                                div()
                                                    .font_family(FONT_UI)
                                                    .text_size(rem(12.))
                                                    .text_color(rgba(t.text_muted))
                                                    .child("~32 MB · Runs locally · Unloads when idle"),
                                            ),
                                    )
                                    .when(!is_downloading, |b| {
                                        b.child(
                                            div()
                                                .id("speakers-dl-model-btn")
                                                .h(rem(28.))
                                                .px(rem(11.))
                                                .rounded(rem(7.))
                                                .bg(rgba(dl_bg))
                                                .border_1()
                                                .border_color(rgba(dl_bd))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .font_family(FONT_UI)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_size(rem(12.))
                                                .text_color(rgba(t.text_primary))
                                                .on_hover(move |hovered, _, cx| {
                                                    let _ = root_dl_h.update(cx, |r, cx| {
                                                        r.animate_fade(
                                                            "speakers-dl-btn",
                                                            if *hovered { 1.0 } else { 0.0 },
                                                            cx,
                                                        );
                                                    });
                                                })
                                                .on_clickable(move |_, _, cx| {
                                                    let _ = root_dl.update(cx, |r, cx| {
                                                        r.start_model_download(
                                                            WESPEAKER_RESNET34_ID,
                                                            cx,
                                                        );
                                                    });
                                                })
                                                .child("Download"),
                                        )
                                    }),
                            )
                            .when(is_downloading, |b| {
                                b.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(rem(4.))
                                        .child(
                                            div()
                                                .w_full()
                                                .h(rem(5.))
                                                .rounded(rem(4.))
                                                .bg(rgba(t.bg_active))
                                                .overflow_hidden()
                                                .child(
                                                    div()
                                                        .h_full()
                                                        .w(gpui::relative(dl_frac))
                                                        .rounded(rem(4.))
                                                        .bg(rgba(t.accent)),
                                                ),
                                        )
                                        .when_some(dl_label.clone(), |el2, lbl| {
                                            el2.child(
                                                div()
                                                    .font_family(FONT_UI)
                                                    .text_size(rem(11.5))
                                                    .text_color(rgba(t.text_muted))
                                                    .child(lbl),
                                            )
                                        }),
                                )
                            }),
                    )
                })
                // Optional status notice
                .when_some(enroll_status, |el, msg| {
                    el.child(
                        div()
                            .w_full()
                            .px(rem(12.))
                            .py(rem(8.))
                            .rounded(rem(9.))
                            .bg(rgba(t.bg_sunken))
                            .border_1()
                            .border_color(rgba(t.border_subtle))
                            .font_family(FONT_UI)
                            .text_size(rem(12.))
                            .text_color(rgba(t.text_secondary))
                            .child(msg.to_string()),
                    )
                })
                // Empty state
                .when(speakers.is_empty(), |el| {
                    el.child(
                        div()
                            .w_full()
                            .py(rem(40.))
                            .px(rem(20.))
                            .rounded(rem(12.))
                            .bg(rgba(t.bg_elevated))
                            .border_1()
                            .border_color(rgba(t.border_color))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(rem(8.))
                            .child(
                                svg()
                                    .data(ICON_SPEAKERS)
                                    .w(rem(24.))
                                    .h(rem(24.))
                                    .text_color(rgba(t.text_muted)),
                            )
                            .child(
                                div()
                                    .font_family(FONT_UI)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(rem(13.5))
                                    .text_color(rgba(t.text_primary))
                                    .child("No speakers yet"),
                            )
                            .child(
                                div()
                                    .font_family(FONT_UI)
                                    .text_size(rem(12.5))
                                    .text_color(rgba(t.text_muted))
                                    .text_center()
                                    .child("Add a speaker and record a short 3–5 second voice clip from your mic or desktop audio."),
                            ),
                    )
                })
                // Separated note-list-style speaker rows (bleed -8px each side so row px(8) aligns flush with header & Add Speaker)
                .when(!speakers.is_empty(), |el| {
                    el.child(
                        div()
                            .mx(rem(-8.))
                            .flex()
                            .flex_col()
                            .gap(rem(2.))
                            .children(speakers.iter().map(|sp| {
                                let show_pop = popover_speaker_id == Some(sp.id)
                                    && popover_progress > 0.005;
                                let cached_clips = speaker_clips
                                    .get(&sp.id)
                                    .map(Vec::as_slice)
                                    .unwrap_or(&[]);
                                render_speaker_row(
                                    &t_copy,
                                    root.clone(),
                                    clips_scroll,
                                    sp,
                                    show_pop,
                                    popover_progress,
                                    cached_clips,
                                    playing_clip,
                                    enroll_ui,
                                    fades,
                                )
                            })),
                    )
                }),
                ),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_speaker_row(
    t: &Theme,
    root: WeakEntity<RootView>,
    clips_scroll: &ScrollHandle,
    sp: &SpeakerProfileRecord,
    show_popover: bool,
    popover_progress: f32,
    clips: &[SpeakerSampleFile],
    playing_clip: Option<(&Path, f32)>,
    enroll_ui: Option<&SpeakerEnrollUi>,
    fades: &HashMap<String, f32>,
) -> AnyElement {
    let sp_id = sp.id;
    let acc = t.speaker_accent(sp.color_idx);
    let initial = sp
        .name
        .chars()
        .next()
        .unwrap_or('S')
        .to_uppercase()
        .to_string();
    let clip_count_label = if sp.sample_count <= 0 {
        "No voice clips".to_string()
    } else if sp.sample_count == 1 {
        "1 voice clip".to_string()
    } else {
        format!("{} voice clips", sp.sample_count)
    };

    let row_key = format!("sp-row-hov-{sp_id}");
    let clips_key = format!("sp-clips-hov-{sp_id}");
    let edit_key = format!("sp-edit-hov-{sp_id}");
    let del_key = format!("sp-del-hov-{sp_id}");

    let row_fade = fades.get(&row_key).copied().unwrap_or(0.0);
    let clips_fade = fades.get(&clips_key).copied().unwrap_or(0.0);
    let edit_fade = fades.get(&edit_key).copied().unwrap_or(0.0);
    let del_fade = fades.get(&del_key).copied().unwrap_or(0.0);

    let pop_k = if show_popover {
        popover_progress.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let row_bg = with_alpha(t.bg_hover, row_fade.max(pop_k));
    let btn_hov_bg = |k: f32| {
        if t.is_dark() {
            with_alpha(t.text_primary, 0.11 * k)
        } else {
            with_alpha(t.bg_active_hover, k)
        }
    };
    let clips_bg = btn_hov_bg(clips_fade.max(pop_k));
    let clips_fg = lerp_rgb(t.text_muted, t.text_primary, clips_fade.max(pop_k));
    let edit_bg = btn_hov_bg(edit_fade);
    let edit_fg = lerp_rgb(t.text_muted, t.text_primary, edit_fade);
    let del_bg = btn_hov_bg(del_fade);
    let del_fg = lerp_rgb(t.text_muted, t.error, del_fade);

    let root_row_h = root.clone();
    let root_row_click = root.clone();
    let root_clips_h = root.clone();
    let root_clips_c = root.clone();
    let root_edit_h = root.clone();
    let root_edit_c = root.clone();
    let root_del_h = root.clone();
    let root_del_c = root.clone();

    div()
        .id(format!("speaker-row-{sp_id}"))
        .relative()
        .w_full()
        .px(rem(8.))
        .py(rem(5.))
        .rounded(rem(12.))
        .bg(rgba(row_bg))
        .flex()
        .flex_row()
        .items_center()
        .gap(rem(10.))
        .cursor_pointer()
        .on_hover(move |hovered, _, cx| {
            let _ = root_row_h.update(cx, |r, cx| {
                r.animate_fade(&row_key, if *hovered { 1.0 } else { 0.0 }, cx);
            });
        })
        .on_clickable(move |_, _, cx| {
            let _ = root_row_click.update(cx, |r, cx| {
                r.open_speaker_page(sp_id, cx);
            });
        })
        // 30x30 double-bevel icon / initial badge
        .child(
            super::tinted_bevel_box(
                t,
                acc.bg,
                acc.border,
                acc.text,
                8.5,
                if !sp.icon.is_empty() {
                    svg()
                        .data(speaker_icon_by_name(&sp.icon))
                        .w(rem(16.))
                        .h(rem(16.))
                        .text_color(rgba(acc.text))
                        .into_any_element()
                } else {
                    div()
                        .font_family(FONT_SERIF)
                        .font_weight(FontWeight::BOLD)
                        .text_size(rem(12.))
                        .text_color(rgba(acc.text))
                        .child(initial)
                        .into_any_element()
                },
            )
            .w(rem(30.))
            .h(rem(30.)),
        )
        // Speaker name + clip count (exact match to note title + "Me" subtitle)
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .font_family(FONT_UI)
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(rem(13.5))
                        .line_height(rem(18.))
                        .text_color(rgba(t.text_primary))
                        .child(sp.name.clone()),
                )
                .child(
                    div()
                        .font_family(FONT_UI)
                        .text_size(rem(12.))
                        .line_height(rem(16.))
                        .text_color(rgba(t.text_muted))
                        .child(clip_count_label),
                ),
        )
        // Right action buttons: Voice Clips popover trigger, Edit modal, Delete (all 26x26 rounded(7), 17px icons)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem(3.))
                .flex_shrink_0()
                // Anchored Voice Clips button + animated popup modal
                .child(
                    div()
                        .relative()
                        .child(
                            div()
                                .id(format!("sp-clips-btn-{sp_id}"))
                                .w(rem(26.))
                                .h(rem(26.))
                                .rounded(rem(7.))
                                .bg(rgba(clips_bg))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_hover(move |hovered, _, cx| {
                                    let _ = root_clips_h.update(cx, |r, cx| {
                                        r.animate_fade(
                                            &clips_key,
                                            if *hovered { 1.0 } else { 0.0 },
                                            cx,
                                        );
                                    });
                                })
                                .on_clickable(move |_, _, cx| {
                                    cx.stop_propagation();
                                    let _ = root_clips_c.update(cx, |r, cx| {
                                        r.toggle_speaker_clips_popover(sp_id, cx);
                                    });
                                })
                                .child(
                                    svg()
                                        .data(ICON_VOICE_CLIPS)
                                        .w(rem(17.))
                                        .h(rem(17.))
                                        .text_color(rgba(clips_fg)),
                                ),
                        )
                        .when(show_popover, |el| {
                            el.child(render_voice_clips_popover(
                                t,
                                root.clone(),
                                clips_scroll,
                                sp,
                                popover_progress,
                                clips,
                                playing_clip,
                                enroll_ui,
                                fades,
                            ))
                        }),
                )
                // Edit speaker button (opens Edit Speaker modal)
                .child(
                    div()
                        .id(format!("sp-edit-{sp_id}"))
                        .w(rem(26.))
                        .h(rem(26.))
                        .rounded(rem(7.))
                        .bg(rgba(edit_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_hover(move |hovered, _, cx| {
                            let _ = root_edit_h.update(cx, |r, cx| {
                                r.animate_fade(&edit_key, if *hovered { 1.0 } else { 0.0 }, cx);
                            });
                        })
                        .on_clickable(move |_, _, cx| {
                            cx.stop_propagation();
                            let _ = root_edit_c.update(cx, |r, cx| {
                                r.open_edit_speaker_modal(sp_id, cx);
                            });
                        })
                        .child(
                            svg()
                                .data(ICON_RENAME)
                                .w(rem(17.))
                                .h(rem(17.))
                                .text_color(rgba(edit_fg)),
                        ),
                )
                // Delete speaker button (exact match to note delete button)
                .child(
                    div()
                        .id(format!("sp-del-{sp_id}"))
                        .w(rem(26.))
                        .h(rem(26.))
                        .rounded(rem(7.))
                        .bg(rgba(del_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_hover(move |hovered, _, cx| {
                            let _ = root_del_h.update(cx, |r, cx| {
                                r.animate_fade(&del_key, if *hovered { 1.0 } else { 0.0 }, cx);
                            });
                        })
                        .on_clickable(move |_, _, cx| {
                            cx.stop_propagation();
                            let _ = root_del_c.update(cx, |r, cx| {
                                r.open_delete_speaker_modal(sp_id, cx);
                            });
                        })
                        .child(
                            svg()
                                .data(ICON_TRASH)
                                .w(rem(17.))
                                .h(rem(17.))
                                .text_color(rgba(del_fg)),
                        ),
                ),
        )
        .into_any_element()
}

/// Anchored `bg_canvas` popup modal next to the Voice Clips button:
/// - Smooth fade in/out via `popover_progress`.
/// - Top: two 50%-width buttons (Record Mic / Record Desktop) with custom icons and
///   `bg_canvas`/`border_subtle` -> `bg_hover`/`border_color` fade transitions.
/// - Bottom: scrollable (`max_h(220)`) list of `bg_elevated` minimal waveform voice clips.
#[allow(clippy::too_many_arguments)]
fn render_voice_clips_popover(
    t: &Theme,
    root: WeakEntity<RootView>,
    clips_scroll: &ScrollHandle,
    sp: &SpeakerProfileRecord,
    popover_progress: f32,
    clips: &[SpeakerSampleFile],
    playing_clip: Option<(&Path, f32)>,
    enroll_ui: Option<&SpeakerEnrollUi>,
    fades: &HashMap<String, f32>,
) -> AnyElement {
    let sp_id = sp.id;
    let acc = t.speaker_accent(sp.color_idx);
    let active_enroll = enroll_ui.filter(|e| e.speaker_id == sp_id);
    let any_enrolling = enroll_ui.is_some();

    let p = popover_progress.clamp(0.0, 1.0);
    let eased = p * p * (3.0 - 2.0 * p);

    let mic_key = format!("sp-pop-mic-{sp_id}");
    let desk_key = format!("sp-pop-desk-{sp_id}");
    let cancel_key = format!("sp-pop-cancel-{sp_id}");
    let save_key = format!("sp-pop-save-{sp_id}");
    let mic_fade = fades.get(&mic_key).copied().unwrap_or(0.0);
    let desk_fade = fades.get(&desk_key).copied().unwrap_or(0.0);
    let cancel_fade = fades.get(&cancel_key).copied().unwrap_or(0.0);
    let save_fade = fades.get(&save_key).copied().unwrap_or(0.0);

    let root_mic_h = root.clone();
    let root_mic_c = root.clone();
    let root_desk_h = root.clone();
    let root_desk_c = root.clone();
    let root_cancel_h = root.clone();
    let root_cancel_c = root.clone();
    let root_save_h = root.clone();
    let root_save_c = root.clone();
    let t_copy = *t;

    deferred(
        div()
            .id(format!("sp-clips-popover-{sp_id}"))
            .occlude()
            .absolute()
            .top(rem(32.0 - 4.0 * (1.0 - eased)))
            .right_0()
            .w(rem(316.))
            .p(rem(10.))
            .rounded(rem(12.))
            .bg(rgba(t.bg_canvas))
            .border_1()
            .border_color(rgba(t.border_color))
            .shadow(vec![t.shadow_lg()])
            .opacity(eased)
            .flex()
            .flex_col()
            .gap(rem(8.))
            // ALLOW_LEFT_MOUSE_DOWN(propagation-guard): keep clicks inside voice clips popover from closing it
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            // Top bar: either live recording controls OR 50/50 Mic & Desktop record buttons
            .child(if let Some(en) = active_enroll {
                let bar_w = (en.level * 60.0).clamp(4.0, 60.0);
                let cancel_bg = lerp_rgb(t_copy.bg_canvas, t_copy.bg_hover, cancel_fade);
                let cancel_bd = lerp_rgb(t_copy.border_subtle, t_copy.border_color, cancel_fade);
                div()
                    .w_full()
                    .px(rem(9.))
                    .py(rem(8.))
                    .rounded(rem(9.))
                    .bg(rgba(t_copy.bg_elevated))
                    .border_1()
                    .border_color(rgba(t_copy.border_subtle))
                    .flex()
                    .flex_col()
                    .gap(rem(8.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(rem(8.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(rem(7.))
                                    .child(
                                        div()
                                            .w(rem(7.))
                                            .h(rem(7.))
                                            .rounded(rem(4.))
                                            .bg(rgba(if en.processing {
                                                t_copy.accent
                                            } else {
                                                t_copy.error
                                            })),
                                    )
                                    .child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .text_size(rem(11.5))
                                            .text_color(rgba(t_copy.text_primary))
                                            .child(if en.processing {
                                                "Saving voice clip…".to_string()
                                            } else {
                                                let src = match en.source {
                                                    SpeakerChannel::Mic => "Mic",
                                                    SpeakerChannel::Desktop => "Desktop",
                                                };
                                                format!("{src} · {:.1}s", en.elapsed_secs)
                                            }),
                                    ),
                            )
                            .when(!en.processing, |el_lv| {
                                el_lv.child(
                                    div()
                                        .w(rem(60.))
                                        .h(rem(4.))
                                        .rounded(rem(2.))
                                        .bg(rgba(t_copy.bg_sunken))
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .h_full()
                                                .w(rem(bar_w))
                                                .rounded(rem(2.))
                                                .bg(rgba(acc.text)),
                                        ),
                                )
                            }),
                    )
                    .when(!en.processing, |el_btns| {
                        el_btns.child(
                            div()
                                .w_full()
                                .flex()
                                .flex_row()
                                .gap(rem(6.))
                                .child(
                                    div()
                                        .id(format!("sp-en-cancel-{sp_id}"))
                                        .flex_1()
                                        .h(rem(28.))
                                        .rounded(rem(8.))
                                        .bg(rgba(cancel_bg))
                                        .border_1()
                                        .border_color(rgba(cancel_bd))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .font_family(FONT_UI)
                                        .text_size(rem(12.))
                                        .text_color(rgba(t_copy.text_secondary))
                                        .on_hover(move |hovered, _, cx| {
                                            let _ = root_cancel_h.update(cx, |r, cx| {
                                                r.animate_fade(
                                                    &cancel_key,
                                                    if *hovered { 1.0 } else { 0.0 },
                                                    cx,
                                                );
                                            });
                                        })
                                        .on_clickable(move |_, _, cx| {
                                            let _ = root_cancel_c.update(cx, |r, cx| {
                                                r.cancel_speaker_enroll(cx);
                                            });
                                        })
                                        .child("Cancel"),
                                )
                                .child(
                                    div()
                                        .id(format!("sp-en-done-{sp_id}"))
                                        .relative()
                                        .flex_1()
                                        .h(rem(28.))
                                        .rounded(rem(8.))
                                        .bg(rgba(acc.bg))
                                        .border_1()
                                        .border_color(rgba(acc.border))
                                        .overflow_hidden()
                                        .cursor_pointer()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_center()
                                        .gap(rem(5.))
                                        .font_family(FONT_UI)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_size(rem(12.))
                                        .text_color(rgba(acc.text))
                                        .on_hover(move |hovered, _, cx| {
                                            let _ = root_save_h.update(cx, |r, cx| {
                                                r.animate_fade(
                                                    &save_key,
                                                    if *hovered { 1.0 } else { 0.0 },
                                                    cx,
                                                );
                                            });
                                        })
                                        .on_clickable(move |_, _, cx| {
                                            let _ = root_save_c.update(cx, |r, cx| {
                                                r.finish_speaker_enroll(cx);
                                            });
                                        })
                                        .when(save_fade > 0.005, |b| {
                                            b.child(
                                                div()
                                                    .absolute()
                                                    .inset_0()
                                                    .bg(rgba(with_alpha(
                                                        t_copy.text_primary,
                                                        0.09 * save_fade,
                                                    ))),
                                            )
                                        })
                                        .child(
                                            svg()
                                                .data(ICON_STOP)
                                                .w(rem(10.))
                                                .h(rem(10.))
                                                .text_color(rgba(acc.text)),
                                        )
                                        .child("Save"),
                                ),
                        )
                    })
                    .into_any_element()
            } else {
                let mic_bg = lerp_rgb(
                    t_copy.subtle_btn_bg(),
                    t_copy.subtle_btn_hover(),
                    mic_fade,
                );
                let mic_bd = t_copy.subtle_btn_border();
                let desk_bg = lerp_rgb(
                    t_copy.subtle_btn_bg(),
                    t_copy.subtle_btn_hover(),
                    desk_fade,
                );
                let desk_bd = t_copy.subtle_btn_border();
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem(6.))
                    .child(
                        div()
                            .id(format!("sp-rec-mic-{sp_id}"))
                            .flex_1()
                            .h(rem(32.))
                            .rounded(rem(8.))
                            .bg(rgba(mic_bg))
                            .border_1()
                            .border_color(rgba(mic_bd))
                            .when(!any_enrolling, |b| {
                                b.cursor_pointer()
                                    .on_hover(move |hovered, _, cx| {
                                        let _ = root_mic_h.update(cx, |r, cx| {
                                            r.animate_fade(
                                                &mic_key,
                                                if *hovered { 1.0 } else { 0.0 },
                                                cx,
                                            );
                                        });
                                    })
                                    .on_clickable(move |_, _, cx| {
                                        let _ = root_mic_c.update(cx, |r, cx| {
                                            r.start_speaker_enroll(
                                                sp_id,
                                                SpeakerChannel::Mic,
                                                cx,
                                            );
                                        });
                                    })
                            })
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(rem(6.))
                            .font_family(FONT_UI)
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(rem(12.))
                            .text_color(rgba(t_copy.text_primary))
                            .child(
                                svg()
                                    .data(ICON_RECORD_MIC)
                                    .w(rem(16.))
                                    .h(rem(16.))
                                    .text_color(rgba(lerp_rgb(
                                        t_copy.text_secondary,
                                        t_copy.text_primary,
                                        mic_fade,
                                    ))),
                            )
                            .child("Record Mic"),
                    )
                    .child(
                        div()
                            .id(format!("sp-rec-desk-{sp_id}"))
                            .flex_1()
                            .h(rem(32.))
                            .rounded(rem(8.))
                            .bg(rgba(desk_bg))
                            .border_1()
                            .border_color(rgba(desk_bd))
                            .when(!any_enrolling, |b| {
                                b.cursor_pointer()
                                    .on_hover(move |hovered, _, cx| {
                                        let _ = root_desk_h.update(cx, |r, cx| {
                                            r.animate_fade(
                                                &desk_key,
                                                if *hovered { 1.0 } else { 0.0 },
                                                cx,
                                            );
                                        });
                                    })
                                    .on_clickable(move |_, _, cx| {
                                        let _ = root_desk_c.update(cx, |r, cx| {
                                            r.start_speaker_enroll(
                                                sp_id,
                                                SpeakerChannel::Desktop,
                                                cx,
                                            );
                                        });
                                    })
                            })
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(rem(6.))
                            .font_family(FONT_UI)
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(rem(12.))
                            .text_color(rgba(t_copy.text_primary))
                            .child(
                                svg()
                                    .data(ICON_RECORD_DESKTOP)
                                    .w(rem(16.))
                                    .h(rem(16.))
                                    .text_color(rgba(lerp_rgb(
                                        t_copy.text_secondary,
                                        t_copy.text_primary,
                                        desk_fade,
                                    ))),
                            )
                            .child("Record Desktop"),
                    )
                    .into_any_element()
            })
            // Scrollable voice clips list (max_h 220px)
            .child(
                div()
                    .id(format!("sp-clips-scroll-{sp_id}"))
                    .track_scroll(clips_scroll)
                    .w_full()
                    .max_h(rem(220.))
                    .overflow_y_scroll()
                    .on_scroll_wheel(|_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        smooth_scroll_wrapper(
                            SmoothScrollId::SpeakerClipsList,
                            clips_scroll.clone(),
                            root.clone(),
                        )
                        .flex()
                        .flex_col()
                        .gap(rem(6.))
                        .when(clips.is_empty(), |el_empty| {
                            el_empty.child(
                                div()
                                    .py(rem(14.))
                                    .text_center()
                                    .font_family(FONT_UI)
                                    .text_size(rem(12.))
                                    .text_color(rgba(t_copy.text_muted))
                                    .child("No voice clips yet."),
                            )
                        })
                        .children(clips.iter().enumerate().map(|(idx, clip)| {
                            render_voice_clip_row(
                                &t_copy,
                                root.clone(),
                                sp_id,
                                idx,
                                clip,
                                playing_clip,
                                fades,
                            )
                        })),
                    ),
            ),
    )
    .with_priority(900)
    .into_any_element()
}

/// Minimal `bg_elevated` waveform voice clip card with standard komma rounding (9px),
/// smooth button hover fades, play/stop on left, and live left-to-right progress.
fn render_voice_clip_row(
    t: &Theme,
    root: WeakEntity<RootView>,
    sp_id: i64,
    idx: usize,
    clip: &SpeakerSampleFile,
    playing_clip: Option<(&Path, f32)>,
    fades: &HashMap<String, f32>,
) -> AnyElement {
    let is_playing = playing_clip.is_some_and(|(p, _)| p == clip.path);
    let progress = if is_playing {
        playing_clip.map(|(_, frac)| frac).unwrap_or(0.0)
    } else {
        0.0
    };
    let play_path = clip.path.clone();
    let del_path = clip.path.clone();
    let play_key = format!("sp-wav-play-hov-{sp_id}-{idx}");
    let del_key = format!("sp-wav-del-hov-{sp_id}-{idx}");
    let play_fade = fades.get(&play_key).copied().unwrap_or(0.0);
    let del_fade = fades.get(&del_key).copied().unwrap_or(0.0);

    let root_play_h = root.clone();
    let root_play_c = root.clone();
    let root_del_h = root.clone();
    let root_del_c = root.clone();

    let total_bars = clip.peaks.len().max(1);
    let played_bar_color = t.text_primary;
    let unplayed_bar_color = with_alpha(t.text_muted, 0.34);

    div()
        .id(format!("sp-wav-{sp_id}-{idx}"))
        .w_full()
        .h(rem(38.))
        .px(rem(8.))
        .rounded(rem(9.))
        .bg(rgba(t.bg_elevated))
        .border_1()
        .border_color(rgba(if is_playing {
            t.border_color
        } else {
            t.border_subtle
        }))
        .flex()
        .flex_row()
        .items_center()
        .gap(rem(8.))
        // Play / Stop button on the left
        .child(
            div()
                .id(format!("sp-wav-play-{sp_id}-{idx}"))
                .w(rem(24.))
                .h(rem(24.))
                .rounded(rem(6.))
                .bg(rgba(with_alpha(t.bg_hover, play_fade)))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_hover(move |hovered, _, cx| {
                    let _ = root_play_h.update(cx, |r, cx| {
                        r.animate_fade(&play_key, if *hovered { 1.0 } else { 0.0 }, cx);
                    });
                })
                .on_clickable(move |_, _, cx| {
                    let p = play_path.clone();
                    let _ = root_play_c.update(cx, |r, cx| {
                        r.toggle_play_speaker_sample(p, cx);
                    });
                })
                .child(
                    svg()
                        .data(if is_playing { ICON_STOP } else { ICON_PLAY })
                        .w(rem(13.))
                        .h(rem(13.))
                        .text_color(rgba(t.text_primary)),
                ),
        )
        // Centered waveform bars with live left-to-right progress
        .child(
            div()
                .flex_1()
                .h(rem(22.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(rem(1.5))
                .children(clip.peaks.iter().enumerate().map(|(bi, &amp)| {
                    let bar_frac = (bi as f32 + 0.5) / (total_bars as f32);
                    let filled = is_playing && bar_frac <= progress;
                    let bar_h = (amp * 20.0).clamp(3.0, 20.0);
                    div()
                        .w(rem(2.))
                        .h(rem(bar_h))
                        .rounded(rem(2.))
                        .bg(rgba(if filled {
                            played_bar_color
                        } else {
                            unplayed_bar_color
                        }))
                })),
        )
        // Duration + delete button on the right
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem(4.))
                .flex_shrink_0()
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(rem(10.5))
                        .text_color(rgba(t.text_muted))
                        .child(format!("{:.1}s", clip.duration_secs)),
                )
                .child(
                    div()
                        .id(format!("sp-wav-del-{sp_id}-{idx}"))
                        .w(rem(22.))
                        .h(rem(22.))
                        .rounded(rem(6.))
                        .bg(rgba(with_alpha(t.bg_hover, del_fade)))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_hover(move |hovered, _, cx| {
                            let _ = root_del_h.update(cx, |r, cx| {
                                r.animate_fade(&del_key, if *hovered { 1.0 } else { 0.0 }, cx);
                            });
                        })
                        .on_clickable(move |_, _, cx| {
                            let p = del_path.clone();
                            let _ = root_del_c.update(cx, |r, cx| {
                                r.open_delete_speaker_sample_modal(p, cx);
                            });
                        })
                        .child(
                            svg()
                                .data(ICON_TRASH)
                                .w(rem(13.))
                                .h(rem(13.))
                                .text_color(rgba(lerp_rgb(t.text_muted, t.error, del_fade))),
                        ),
                ),
        )
        .into_any_element()
}

fn format_brief_updated_ago(now_ts: i64, updated_at: i64) -> String {
    if updated_at <= 0 {
        return String::new();
    }
    let delta = (now_ts - updated_at).max(0);
    if delta < 60 {
        "Updated just now".to_string()
    } else if delta < 3600 {
        format!("Updated {}m ago", delta / 60)
    } else if delta < 86_400 {
        format!("Updated {}h ago", delta / 3600)
    } else {
        format!("Updated {}d ago", delta / 86_400)
    }
}

fn format_speaker_note_date(ts: i64) -> (String, String) {
    let today = Local::now().date_naive();
    let Some(dt) = Local.timestamp_opt(ts, 0).single() else {
        return ("Earlier".to_string(), String::new());
    };
    let d = dt.date_naive();
    let bucket = if d == today {
        "Today".to_string()
    } else if today.pred_opt() == Some(d) {
        "Yesterday".to_string()
    } else {
        let days_from_mon = d.weekday().num_days_from_monday() as i64;
        let week_start = crate::events::saturating_shift_days(d, -days_from_mon);
        let week_end = crate::events::saturating_shift_days(week_start, 6);
        format!(
            "{} – {}",
            week_start.format("%b %-d"),
            week_end.format("%b %-d")
        )
    };
    let right_label = if d == today {
        dt.format("%-I:%M %p").to_string()
    } else {
        dt.format("%b %-d").to_string()
    };
    (bucket, right_label)
}

fn parse_brief_bullets(raw: &str) -> Vec<String> {
    let stripped = if let Some(end_idx) = raw.find("</think>") {
        &raw[end_idx + "</think>".len()..]
    } else {
        raw
    };
    stripped
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                return None;
            }
            let body = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
                .or_else(|| trimmed.strip_prefix("• "))
                .unwrap_or(trimmed)
                .trim()
                .replace("**", "");
            (!body.is_empty()).then_some(body)
        })
        .take(3)
        .collect()
}

/// Individual Speaker detail page — matches Folder & Home page layout (`640px` centered column):
/// - Folder-style header (`32x32` double-bevel icon with circular edit badge + hover overlay, 25px serif name, 13px subtitle)
/// - "Last talked about" 3-bullet catch-up card with the shared Enhanced Notes vertical shimmer timeline + smooth sliding height
/// - Home-style 25px serif "Notes" header + exact normal note rows (bg_sunken icon box, FONT_UI dates, native hover)
#[allow(clippy::too_many_arguments)]
pub fn render_speaker_detail_page(
    t: &Theme,
    root: WeakEntity<RootView>,
    scroll_handle: &ScrollHandle,
    sp: &SpeakerProfileRecord,
    meetings: &[&MeetingRecord],
    cached_brief: Option<(&str, i64)>,
    is_generating: bool,
    brief_anim_secs: f32,
    brief_steps: &[EnhanceStep],
    brief_banner_exit: Option<(&[EnhanceStep], f32, f32)>,
    bullet_times: &[Instant],
    stream_text: &str,
    status_text: Option<&str>,
    fades: &HashMap<String, f32>,
    reduced_motion: bool,
) -> AnyElement {
    let t_copy = *t;
    let sp_id = sp.id;
    let acc = t.speaker_accent(sp.color_idx);
    let initial = sp
        .name
        .chars()
        .next()
        .unwrap_or('S')
        .to_uppercase()
        .to_string();

    let back_hov = fades.get("sp-detail-back").copied().unwrap_or(0.0);
    let icon_hov = fades.get("sp-detail-icon-hov").copied().unwrap_or(0.0);
    let ref_hov = fades.get("sp-detail-refresh").copied().unwrap_or(0.0);
    let edit_icon_fg = if t.is_dark() { t.bg_canvas } else { 0xffffffff };

    let root_back_h = root.clone();
    let root_back_c = root.clone();
    let root_icon_h = root.clone();
    let root_icon_c = root.clone();
    let root_edit_badge_c = root.clone();
    let root_ref_h = root.clone();
    let root_ref_c = root.clone();

    let active_bullets: Vec<String> = if is_generating {
        parse_brief_bullets(stream_text)
    } else if let Some((summary, _)) = cached_brief {
        parse_brief_bullets(summary)
    } else {
        Vec::new()
    };

    let updated_label = if !is_generating {
        cached_brief
            .map(|(_, ts)| format_brief_updated_ago(Local::now().timestamp(), ts))
            .unwrap_or_default()
    } else {
        String::new()
    };

    let ease_out = |p: f32| {
        let inv = 1.0 - p.clamp(0.0, 1.0);
        1.0 - inv * inv * inv
    };

    // Group meetings by date bucket (preserving newest-first order)
    let mut grouped: Vec<(String, Vec<&MeetingRecord>)> = Vec::new();
    let mut sorted_meetings: Vec<&MeetingRecord> = meetings.to_vec();
    sorted_meetings.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    for m in sorted_meetings {
        let (bucket, _) = format_speaker_note_date(m.created_at);
        if let Some(last) = grouped.last_mut().filter(|(b, _)| b == &bucket) {
            last.1.push(m);
        } else {
            grouped.push((bucket, vec![m]));
        }
    }

    let mut notes_section = div().mx(rem(-8.)).flex().flex_col().gap(rem(2.));
    if grouped.is_empty() {
        notes_section = notes_section.child(
            div()
                .px(rem(8.))
                .py(rem(12.))
                .font_family(FONT_UI)
                .text_size(rem(13.))
                .text_color(rgba(t.text_muted))
                .child(format!(
                    "No notes with {} yet. Notes where they speak or are mentioned with @{} will appear here.",
                    sp.name, sp.name
                )),
        );
    } else {
        for (g_idx, (bucket_label, bucket_items)) in grouped.into_iter().enumerate() {
            notes_section = notes_section.child(
                div()
                    .w_full()
                    .px(rem(8.))
                    .when(g_idx > 0, |el| el.pt(rem(14.)))
                    .pb(rem(3.))
                    .font_family(FONT_UI)
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(rem(12.))
                    .text_color(rgba(t_copy.text_muted))
                    .child(bucket_label),
            );
            for m in bucket_items {
                let mid = m.id;
                let root_rc = root.clone();
                let (_, time_str) = format_speaker_note_date(m.created_at);
                let title = if m.title.trim().is_empty() {
                    "Untitled note".to_string()
                } else {
                    m.title.clone()
                };
                notes_section = notes_section.child(
                    div()
                        .id(format!("sp-detail-note-{mid}"))
                        .w_full()
                        .px(rem(8.))
                        .py(rem(5.))
                        .rounded(rem(12.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(rem(10.))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgba(t_copy.bg_hover)))
                        .on_clickable(move |_, _, cx| {
                            let _ = root_rc.update(cx, |r, cx| {
                                r.open_or_focus(TabTarget::Meeting(mid), cx);
                            });
                        })
                        .child(
                            div()
                                .w(rem(30.))
                                .h(rem(30.))
                                .rounded(rem(8.))
                                .bg(rgba(t_copy.bg_sunken))
                                .border_1()
                                .border_color(rgba(t_copy.border_subtle))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .data(ICON_NOTE)
                                        .w(rem(16.))
                                        .h(rem(16.))
                                        .text_color(rgba(t_copy.text_secondary)),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .font_family(FONT_UI)
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(rem(13.5))
                                .line_height(rem(18.))
                                .text_color(rgba(t_copy.text_primary))
                                .child(title),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .h(rem(26.))
                                .flex()
                                .items_center()
                                .justify_end()
                                .font_family(FONT_UI)
                                .text_size(rem(12.))
                                .text_color(rgba(t_copy.text_muted))
                                .child(time_str),
                        ),
                );
            }
        }
    }

    let mut brief_body = div().w_full().flex().flex_col().gap(rem(6.));
    if is_generating && !brief_steps.is_empty() {
        brief_body = brief_body.child(render_enhance_timeline(
            t,
            brief_steps,
            brief_anim_secs,
            1.0,
            1.0,
            reduced_motion,
        ));
    } else if let Some((exit_steps, frozen_secs, exit_t)) = brief_banner_exit {
        let (banner_opacity, height_frac) = if exit_t < ENHANCE_BANNER_FADE_SECS {
            let fade_p = (exit_t / ENHANCE_BANNER_FADE_SECS).clamp(0.0, 1.0);
            (1.0 - ease_out(fade_p), 1.0)
        } else {
            let slide_p =
                ((exit_t - ENHANCE_BANNER_FADE_SECS) / ENHANCE_BANNER_SLIDE_SECS).clamp(0.0, 1.0);
            (0.0, 1.0 - ease_out(slide_p))
        };
        brief_body = brief_body.child(render_enhance_timeline(
            t,
            exit_steps,
            frozen_secs,
            banner_opacity,
            height_frac,
            reduced_motion,
        ));
    }

    if !active_bullets.is_empty() {
        for (idx, b) in active_bullets.iter().enumerate() {
            let enter_p = if reduced_motion {
                1.0
            } else if let Some(t0) = bullet_times.get(idx) {
                ease_out((t0.elapsed().as_secs_f32() / 0.22).clamp(0.0, 1.0))
            } else {
                1.0
            };
            let row = div()
                .w_full()
                .opacity(enter_p)
                .flex()
                .flex_row()
                .items_start()
                .gap(rem(8.))
                .child(
                    div()
                        .mt(rem(7.0))
                        .w(rem(4.5))
                        .h(rem(4.5))
                        .rounded_full()
                        .bg(rgba(acc.text))
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .font_family(FONT_UI)
                        .font_weight(FontWeight::NORMAL)
                        .text_size(rem(13.))
                        .line_height(rem(18.5))
                        .text_color(rgba(t.text_secondary))
                        .child(b.clone()),
                );
            if enter_p < 0.995 {
                brief_body = brief_body.child(
                    div()
                        .w_full()
                        .max_h(rem(44.0 * enter_p))
                        .overflow_hidden()
                        .child(row),
                );
            } else {
                brief_body = brief_body.child(row);
            }
        }
    } else if !is_generating && brief_banner_exit.is_none() {
        let placeholder = status_text
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                if meetings.is_empty() {
                    format!("No transcripts or mentions for {} yet.", sp.name)
                } else {
                    format!(
                        "Click Refresh to get a 3-bullet recap of what {} was last talking about.",
                        sp.name
                    )
                }
            });
        brief_body = brief_body.child(
            div()
                .font_family(FONT_UI)
                .text_size(rem(12.5))
                .line_height(rem(17.5))
                .text_color(rgba(t.text_muted))
                .child(placeholder),
        );
    }

    let ref_bg = if t.is_dark() {
        lerp_rgb(t.bg_canvas, t.bg_hover, ref_hov)
    } else {
        lerp_rgb(t.subtle_btn_bg(), t.subtle_btn_hover(), ref_hov)
    };
    let ref_bd = if t.is_dark() {
        t.border_color
    } else {
        t.subtle_btn_border()
    };
    let ref_fg = lerp_rgb(t.text_secondary, t.text_primary, ref_hov);

    div()
        .id("speaker-detail-scroll")
        .track_scroll(scroll_handle)
        .flex_1()
        .h_full()
        .min_w(px(0.))
        .min_h(px(0.))
        .overflow_y_scroll()
        .bg(rgba(t.bg_canvas))
        .child(
            smooth_scroll_wrapper(SmoothScrollId::Page, scroll_handle.clone(), root.clone())
                .w_full()
                .px(rem(32.))
                .py(rem(28.))
                .flex()
                .flex_col()
                .items_center()
                .child(
                    div()
                        .w_full()
                        .max_w(rem(640.))
                        .flex()
                        .flex_col()
                        .gap(rem(14.))
                        // Back to Speakers button (exact Voice Typing settings back button style)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .child(
                                    div()
                                        .id("sp-detail-back-btn")
                                        .ml(rem(-4.))
                                        .h(rem(26.))
                                        .pl(rem(4.))
                                        .pr(rem(9.))
                                        .rounded(rem(8.))
                                        .bg(rgba(with_alpha(t.bg_hover, back_hov)))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(rem(3.))
                                        .cursor_pointer()
                                        .on_hover(move |hovered, _, cx| {
                                            let _ = root_back_h.update(cx, |r, cx| {
                                                r.animate_fade(
                                                    "sp-detail-back",
                                                    if *hovered { 1.0 } else { 0.0 },
                                                    cx,
                                                );
                                            });
                                        })
                                        .on_clickable(move |_, _, cx| {
                                            let _ = root_back_c.update(cx, |r, cx| {
                                                r.open_or_focus(TabTarget::Speakers, cx);
                                            });
                                        })
                                        .child(
                                            svg()
                                                .data(ICON_BACK_CHEVRON)
                                                .w(rem(14.))
                                                .h(rem(14.))
                                                .text_color(rgba(lerp_rgb(
                                                    t.text_muted,
                                                    t.text_primary,
                                                    back_hov,
                                                ))),
                                        )
                                        .child(
                                            div()
                                                .font_family(FONT_UI)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_size(rem(12.5))
                                                .text_color(rgba(lerp_rgb(
                                                    t.text_secondary,
                                                    t.text_primary,
                                                    back_hov,
                                                )))
                                                .child("Speakers"),
                                        ),
                                ),
                        )
                        // Exact Folder-style header: 32x32 icon with circular edit badge + 25px serif name
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(rem(10.))
                                .child(
                                    div()
                                        .id("sp-detail-icon-wrap")
                                        .relative()
                                        .on_hover(move |hovered, _, cx| {
                                            let _ = root_icon_h.update(cx, |r, cx| {
                                                r.animate_fade(
                                                    "sp-detail-icon-hov",
                                                    if *hovered { 1.0 } else { 0.0 },
                                                    cx,
                                                );
                                            });
                                        })
                                        .child(
                                            super::tinted_bevel_box_with_border(
                                                t,
                                                acc.bg,
                                                acc.border,
                                                acc.text,
                                                9.0,
                                                1.5,
                                                if !sp.icon.is_empty() {
                                                    svg()
                                                        .data(speaker_icon_by_name(&sp.icon))
                                                        .w(rem(16.))
                                                        .h(rem(16.))
                                                        .text_color(rgba(acc.text))
                                                        .into_any_element()
                                                } else {
                                                    div()
                                                        .font_family(FONT_SERIF)
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_size(rem(13.))
                                                        .text_color(rgba(acc.text))
                                                        .child(initial)
                                                        .into_any_element()
                                                },
                                            )
                                            .id("sp-detail-icon-badge")
                                            .relative()
                                            .w(rem(32.))
                                            .h(rem(32.))
                                            .cursor_pointer()
                                            .when(icon_hov > 0.005, |el| {
                                                el.child(
                                                    div()
                                                        .absolute()
                                                        .inset_0()
                                                        .rounded(rem(9.))
                                                        .bg(rgba(with_alpha(
                                                            t.text_primary,
                                                            icon_hov
                                                                * if t.is_dark() {
                                                                    0.14
                                                                } else {
                                                                    0.06
                                                                },
                                                        ))),
                                                )
                                            })
                                            .on_clickable(move |_, _, cx| {
                                                let _ = root_icon_c.update(cx, |r, cx| {
                                                    r.open_edit_speaker_modal(sp_id, cx);
                                                });
                                            }),
                                        )
                                        .child(
                                            div()
                                                .id("sp-detail-edit-badge")
                                                .absolute()
                                                .right(rem(-4.5))
                                                .bottom(rem(-4.5))
                                                .w(rem(16.))
                                                .h(rem(16.))
                                                .p(px(2.5))
                                                .rounded_full()
                                                .bg(rgba(t.bg_canvas))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .on_clickable(move |_, _, cx| {
                                                    let _ =
                                                        root_edit_badge_c.update(cx, |r, cx| {
                                                            r.open_edit_speaker_modal(sp_id, cx);
                                                        });
                                                })
                                                .child(
                                                    div()
                                                        .size_full()
                                                        .rounded_full()
                                                        .bg(rgba(lerp_rgb(
                                                            acc.text,
                                                            t.bg_elevated,
                                                            0.10,
                                                        )))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .child(
                                                            svg()
                                                                .data(ICON_EDIT_PENCIL)
                                                                .w(rem(7.5))
                                                                .h(rem(7.5))
                                                                .text_color(rgba(edit_icon_fg)),
                                                        ),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .font_family(FONT_SERIF)
                                        .font_weight(FontWeight::NORMAL)
                                        .text_size(rem(25.))
                                        .line_height(rem(30.))
                                        .text_color(rgba(t.text_primary))
                                        .child(sp.name.clone()),
                                ),
                        )
                        // "Last talked about" 3-bullet catch-up card
                        .child(
                            div()
                                .w_full()
                                .p(rem(14.))
                                .rounded(rem(14.))
                                .bg(rgba(t.bg_elevated))
                                .border_1()
                                .border_color(rgba(t.border_color))
                                .flex()
                                .flex_col()
                                .gap(rem(10.))
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap(rem(8.))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap(rem(8.))
                                                .child(
                                                    div()
                                                        .font_family(FONT_UI)
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_size(rem(13.))
                                                        .text_color(rgba(t.text_primary))
                                                        .child("Last talked about"),
                                                )
                                                .when(!updated_label.is_empty(), |el| {
                                                    el.child(
                                                        div()
                                                            .font_family(FONT_UI)
                                                            .text_size(rem(11.5))
                                                            .text_color(rgba(t.text_faint))
                                                            .child(updated_label),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .id("sp-detail-refresh-btn")
                                                .w(rem(24.))
                                                .h(rem(24.))
                                                .rounded(rem(7.))
                                                .bg(rgba(ref_bg))
                                                .border_1()
                                                .border_color(rgba(ref_bd))
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .on_hover(move |hovered, _, cx| {
                                                    let _ = root_ref_h.update(cx, |r, cx| {
                                                        r.animate_fade(
                                                            "sp-detail-refresh",
                                                            if *hovered { 1.0 } else { 0.0 },
                                                            cx,
                                                        );
                                                    });
                                                })
                                                .on_clickable(move |_, _, cx| {
                                                    let _ = root_ref_c.update(cx, |r, cx| {
                                                        if is_generating {
                                                            r.cancel_speaker_brief(cx);
                                                        } else {
                                                            r.refresh_speaker_brief(sp_id, cx);
                                                        }
                                                    });
                                                })
                                                .child(
                                                    svg()
                                                        .data(if is_generating {
                                                            ICON_STOP
                                                        } else {
                                                            ICON_REFRESH
                                                        })
                                                        .w(rem(13.5))
                                                        .h(rem(13.5))
                                                        .text_color(rgba(ref_fg)),
                                                ),
                                        ),
                                )
                                .child(brief_body),
                        )
                        // Home-style serif "Notes" header + exact normal note rows
                        .child(
                            div()
                                .w_full()
                                .mt(rem(6.))
                                .flex()
                                .flex_col()
                                .gap(rem(10.))
                                .child(
                                    div()
                                        .font_family(FONT_SERIF)
                                        .font_weight(FontWeight::NORMAL)
                                        .text_size(rem(25.))
                                        .line_height(rem(30.))
                                        .text_color(rgba(t.text_primary))
                                        .child("Notes"),
                                )
                                .child(notes_section),
                        ),
                ),
        )
        .into_any_element()
}
