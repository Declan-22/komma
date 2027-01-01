//! RootView: coordinates Peeklet-identical TopBar + draggable/pinnable note TabBar,
//! Peeklet `dropdown.rs` AppMenu & `context_menu.rs` tab right-click menu,
//! collapsible sidebar (Home, Models, Spaces -> Folders), meeting view with live block editor,
//! and floating collapsible transcript card.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Local;
use gpui::{
    AnyElement, Bounds, ClipboardItem, Context, FocusHandle, Font, FontFeatures, FontStyle,
    FontWeight, HighlightStyle, KeyDownEvent, ModifiersChangedEvent, MouseButton, MouseMoveEvent,
    Point, Render,
    ScrollHandle, StyledText, TextRun, Window, canvas, deferred, div, fill, point, prelude::*, px,
    rgba, size as gpui_size, svg,
};

use super::ClickableControl;
use super::calendar_ui::{
    EventModalState, TimelineDragMode, compute_home_events_height, render_home_coming_up,
};
use super::chrome::{TOP_BAR_CONTROL_CLUSTER_WIDTH, TopBar};
use super::context_menu::{ContextMenuEntry, ContextMenuItem, render_context_menu};
use super::dropdown::{AppMenu, ENTRY_HEIGHT, PANEL_PADDING_X, PANEL_PADDING_Y};
use super::event_popover::{
    EP_INPUT_FONT_REM, EP_MDAY_H_REM, EP_SUGG_ROW_H_REM, TIMELINE_HOUR_H_REM,
    peer_day_block_range, render_event_popover,
};
use super::menu::{MenuItem, default_menus};
use super::modals::{
    CreateModalField, CreateModalKind, CreateModalState, DeleteConfirmModalState, DeleteTarget,
    SpeakerMergeModalState, SpeakerMergeScope, SpeakerMergeTarget, render_create_modal,
    render_delete_confirm_modal, render_speaker_merge_modal,
};
use super::overlay_manager::{
    CreateModalControl, DELETE_MODAL_RING, DeleteModalControl, EventPopoverControl, OverlayEntry,
    OverlayKind, OverlayManager, SettingsModalControl, SpeakerMergeControl,
    create_modal_focus_ring, event_popover_focus_ring, settings_modal_focus_ring,
};
use super::note_editor::{
    AtMenuState, BlockKind, ENHANCE_BANNER_EXIT_TOTAL_SECS, EnhanceStep, EnhanceStepKind, NoteDoc,
    SlashCommand, SlashMenuState, SpeakerPickerState, col_for_pos_in_block,
    col_for_pos_in_speaker_chip_block, estimate_block_editor_offset_rem,
    find_first_note_search_match, has_speaker_chips, render_block_editor, render_enhanced_view,
    shape_text_line,
};
use super::pages::{
    CollectionDisplayCache, CollectionKind, render_collection_page, render_models_page,
};
use super::settings_modal::{
    CalFeedField, DictField, RemovingVoiceTypingShortcut, RepField, SettingsTab, UI_SCALE_STEPS,
    VoiceTypingSubpage, clamp_ui_scale, render_settings_modal,
};
use super::voice_typing_hud::{VoiceTypingHudMode, VoiceTypingHudView};
use crate::calendar_sync;
use crate::persist::{CalendarFeedRecord, VoiceTypingHistoryEntry, VoiceTypingReplacement};
use crate::voice_typing::{
    ShortcutBinding, VoiceTypingAction, VoiceTypingShortcuts, apply_voice_typing_replacements,
    build_chord_from_gpui, find_reserved_app_conflict, is_modifier_key,
};
use crate::voice_typing_engine::{
    DictationResult, VoiceTypingAsrWorker, VoiceTypingCaptureWorker, VoiceTypingMeter,
};
use crate::voice_typing_os::{self, ForegroundFocusState, VoiceTypingHotkeyEvent};
use super::sidebar::{
    SIDEBAR_WIDTH, SidebarItemMenu, SidebarMenuTarget, render_sidebar, render_sidebar_item_menu,
};
use super::smooth_scroll::{SmoothScrollController, SmoothScrollId, smooth_scroll_wrapper};
use super::speakers_page::{
    SpeakerDetailDisplayCache, SpeakerEnrollUi, render_speaker_detail_page, render_speakers_page,
};
use super::text_field::TextFieldState;
use super::transcript_card::{
    DEFAULT_TRANSCRIPT_RAIL_WIDTH, MAX_TRANSCRIPT_RAIL_WIDTH, MIN_TRANSCRIPT_RAIL_WIDTH,
    TranscriptLayoutCache, TranscriptRowHeights, compute_sticky_timestamp_from_marks,
    effective_transcript_col_w_rem, render_live_waveform, render_recording_settings_modal,
    render_transcript_header_actions, render_transcript_jump_pill, render_transcript_page,
    render_transcript_selection_pill,
};
use super::tooltip::render_anchored_tooltip;
use crate::diarize::{
    DiarizerSync, EnrollEvent, SamplePlayer, SpeakerSampleFile, VoiceEnrollSession,
    delete_all_speaker_samples, delete_speaker_sample_wav, list_speaker_samples,
    merge_speaker_embedding, move_speaker_samples, save_speaker_sample_wav,
};
use crate::enhance::{EnhanceEvent, EnhanceSession, NOTE_TEMPLATES, NoteTemplate, template_by_id};
use crate::events::{
    EventSchedule, EventSource, HomeEventItem, PreparedExternalCalendarEvent, ScheduledDateIndex,
    collect_scheduled_home_items_with_external, prepare_external_calendar_events,
    update_note_markdown_block, upsert_scheduled_item_for_standalone,
    upsert_scheduled_items_for_meeting,
};
use crate::icons::{
    FILLED_ICONS, ICON_CHEVRON_DOWN, ICON_ENHANCE_STOP, ICON_FOLDER, ICON_LINES, ICON_PLAY,
    ICON_REGENERATE, ICON_STOP, ICON_TRANSCRIPT, SPEAKER_ICONS, icon_by_name,
};
use crate::models::{
    self, COHERE_NANO_Q4_ID, COHERE_NANO_Q8_ID, DownloadProgress, KOMMA_BRIEF_1_7B_ID,
    KOMMA_JOT_0_6B_ID, PARAKEET_V3_ID, WESPEAKER_RESNET34_ID,
};
use crate::persist::{
    DictionaryEntry, FolderRecord, MeetingRecord, SpaceRecord, SpeakerChannel,
    SpeakerProfileRecord, StandaloneEventRecord, Store, TabRecord, TabTarget, TranscriptSegment,
};
use crate::reduced_motion::{
    ReduceMotionMode, os_prefers_reduced_motion, os_probe_should_run_in_background,
};
use crate::theme::{
    self, FONT_MONO, FONT_SERIF, FONT_UI, Theme, ThemeMode, WEIGHT_MEDIUM, rem, with_alpha,
};
use crate::transcribe::{RecordingSession, TranscriptEvent};

pub const TAB_FALLBACK_WIDTH: f32 = 128.0;
const MAX_UNDO_HISTORY: usize = 200;
const SAVE_DEBOUNCE_MS: u64 = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EventSpanGeometryKey {
    block_idx: usize,
    text_hash: u64,
    heading_level: u8,
    event_span: (usize, usize),
    wrap_width_bits: u32,
    ui_scale_bits: u32,
}

impl EventSpanGeometryKey {
    fn new(
        block_idx: usize,
        text: &str,
        heading_level: u8,
        event_span: (usize, usize),
        wrap_width: f32,
        ui_scale: f32,
    ) -> Self {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut hasher);
        Self {
            block_idx,
            text_hash: hasher.finish(),
            heading_level,
            event_span,
            wrap_width_bits: if wrap_width > 10.0 {
                wrap_width.to_bits()
            } else {
                0
            },
            ui_scale_bits: ui_scale.to_bits(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct CachedEventSpanGeometry {
    key: EventSpanGeometryKey,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    line_h: f32,
}

impl CachedEventSpanGeometry {
    fn hit_test(&self, ox: f32, oy: f32, px_x: f32, px_y: f32) -> Option<(f32, f32)> {
        let rel_x = px_x - ox;
        let rel_y = px_y - oy;
        let hit = if (self.y0 - self.y1).abs() < 1.0 {
            rel_y >= self.y0 && rel_y < self.y0 + self.line_h && rel_x >= self.x0 && rel_x <= self.x1
        } else {
            (rel_y >= self.y0 && rel_y < self.y0 + self.line_h && rel_x >= self.x0)
                || (rel_y >= self.y1 && rel_y < self.y1 + self.line_h && rel_x <= self.x1)
                || (rel_y >= self.y0 + self.line_h && rel_y < self.y1)
        };
        if hit {
            Some((ox + self.x0, oy + self.y1 + self.line_h + 6.0))
        } else {
            None
        }
    }
}

/// Maximum per-tick delta time (50ms) for scroll animations so stalls never cause large jumps.
const SCROLL_ANIM_MAX_DT: f32 = 0.05;
/// Exponential settle time constant matching `SmoothScrollController`'s `DECAY_RATE = 32.0`
/// so discrete tab wheel impulses settle within 120–180ms across 60Hz, 120Hz, and 240Hz displays.
const TAB_SCROLL_TAU: f32 = 1.0 / 32.0;
/// Exponential settle time constant matching the 60Hz per-frame factor of `0.32`:
/// `tau = -(1/60) / ln(1 - 0.32)`.
const STICKY_TS_TAU: f32 = 0.043_215_68;
const AUTOSCROLL_DEADZONE_PX: f32 = 10.0;
const AUTOSCROLL_MOVE_EPSILON_PX: f32 = 0.05;

fn exp_settle_alpha(dt: f32, tau: f32) -> f32 {
    let clamped_dt = dt.clamp(0.0, SCROLL_ANIM_MAX_DT);
    1.0 - (-clamped_dt / tau).exp()
}

/// Computes the next clamped tab-strip scroll target for a discrete wheel impulse.
///
/// While an animation is in flight, same-direction impulses accumulate onto `target`,
/// whereas a direction reversal resets the base to the current `offset` so scrolling
/// responds immediately without fighting residual momentum.
fn next_tab_scroll_target(
    offset: f32,
    target: f32,
    animating: bool,
    delta: f32,
    max_scroll: f32,
) -> f32 {
    let max_scroll = if max_scroll.is_finite() {
        max_scroll.max(0.0)
    } else {
        0.0
    };
    let cur_offset = if offset.is_finite() {
        offset.clamp(0.0, max_scroll)
    } else {
        0.0
    };
    let cur_target = if target.is_finite() {
        target.clamp(0.0, max_scroll)
    } else {
        cur_offset
    };
    let base = if animating {
        let remaining = cur_target - cur_offset;
        if remaining * delta < 0.0 {
            cur_offset
        } else {
            cur_target
        }
    } else {
        cur_offset
    };
    (base + delta).clamp(0.0, max_scroll)
}

/// Advances a tab-strip scroll animation by `dt` seconds using frame-rate-independent
/// exponential decay, clamping both target and offset against the live `max_scroll`.
/// Returns `(next_offset, clamped_target, done)`.
fn step_tab_scroll_animation(
    offset: f32,
    target: f32,
    max_scroll: f32,
    dt: f32,
) -> (f32, f32, bool) {
    let max_scroll = if max_scroll.is_finite() {
        max_scroll.max(0.0)
    } else {
        0.0
    };
    let clamped_target = if target.is_finite() {
        target.clamp(0.0, max_scroll)
    } else {
        0.0
    };
    let clamped_offset = if offset.is_finite() {
        offset.clamp(0.0, max_scroll)
    } else {
        0.0
    };
    let delta = clamped_target - clamped_offset;
    if delta.abs() < 0.5 {
        return (clamped_target, clamped_target, true);
    }
    let safe_dt = if dt.is_finite() { dt } else { 0.0 };
    let alpha = exp_settle_alpha(safe_dt, TAB_SCROLL_TAU);
    let next = (clamped_offset + delta * alpha).clamp(0.0, max_scroll);
    if (clamped_target - next).abs() < 0.5 {
        (clamped_target, clamped_target, true)
    } else {
        (next, clamped_target, false)
    }
}

fn autoscroll_speed_px_per_sec(abs_dy: f32) -> f32 {
    if abs_dy <= AUTOSCROLL_DEADZONE_PX {
        return 0.0;
    }
    let eff = abs_dy - AUTOSCROLL_DEADZONE_PX;
    (eff * 0.12 + eff * eff * 0.0014).min(64.0) * 60.0
}

fn autoscroll_can_scroll(dy: f32, cur_y: f32, max_y: f32) -> bool {
    if max_y <= 0.5 || dy.abs() <= AUTOSCROLL_DEADZONE_PX {
        return false;
    }
    if dy > 0.0 {
        cur_y > -max_y + AUTOSCROLL_MOVE_EPSILON_PX
    } else {
        cur_y < -AUTOSCROLL_MOVE_EPSILON_PX
    }
}

/// Computes the next autoscroll Y offset and whether scrolling can continue on subsequent ticks.
/// Returns `None` when the pointer is inside the deadzone or already pinned at a scroll limit.
fn autoscroll_step(dy: f32, cur_y: f32, max_y: f32, dt: f32) -> Option<(f32, bool)> {
    if !autoscroll_can_scroll(dy, cur_y, max_y) {
        return None;
    }
    let clamped_dt = dt.clamp(0.0, SCROLL_ANIM_MAX_DT);
    let speed_px_per_sec = autoscroll_speed_px_per_sec(dy.abs());
    let step_px = speed_px_per_sec * clamped_dt;
    let mut next_y = (cur_y - dy.signum() * step_px).clamp(-max_y, 0.0);
    if dy > 0.0 && next_y <= -max_y + AUTOSCROLL_MOVE_EPSILON_PX {
        next_y = -max_y;
    } else if dy < 0.0 && next_y >= -AUTOSCROLL_MOVE_EPSILON_PX {
        next_y = 0.0;
    }
    let keep_going = autoscroll_can_scroll(dy, next_y, max_y);
    Some((next_y, keep_going))
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
struct PendingSaveState {
    notes_meeting_id: Option<i64>,
    title_meeting_id: Option<i64>,
    generation: u64,
}

impl PendingSaveState {
    fn mark_notes_dirty(&mut self, mid: i64) -> u64 {
        self.notes_meeting_id = Some(mid);
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    fn mark_title_dirty(&mut self, mid: i64) -> u64 {
        self.title_meeting_id = Some(mid);
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    fn has_pending_for(&self, mid: i64) -> bool {
        self.notes_meeting_id == Some(mid) || self.title_meeting_id == Some(mid)
    }

    fn clear_for(&mut self, mid: i64) {
        let mut cleared = false;
        if self.notes_meeting_id == Some(mid) {
            self.notes_meeting_id = None;
            cleared = true;
        }
        if self.title_meeting_id == Some(mid) {
            self.title_meeting_id = None;
            cleared = true;
        }
        if cleared {
            self.generation = self.generation.wrapping_add(1);
        }
    }

    fn clear_title_for(&mut self, mid: i64) {
        if self.title_meeting_id == Some(mid) {
            self.title_meeting_id = None;
            self.generation = self.generation.wrapping_add(1);
        }
    }

    fn take_if_epoch(&mut self, epoch: u64) -> Option<(Option<i64>, Option<i64>)> {
        if self.generation != epoch {
            return None;
        }
        Some(self.take_all())
    }

    fn take_all(&mut self) -> (Option<i64>, Option<i64>) {
        let notes_mid = self.notes_meeting_id.take();
        let title_mid = self.title_meeting_id.take();
        if notes_mid.is_some() || title_mid.is_some() {
            self.generation = self.generation.wrapping_add(1);
        }
        (notes_mid, title_mid)
    }
}

fn push_undo_capped(stack: &mut VecDeque<String>, snapshot: String, max_len: usize) {
    if max_len == 0 {
        stack.clear();
        return;
    }
    while stack.len() >= max_len {
        stack.pop_front();
    }
    stack.push_back(snapshot);
}

/// Dispatch a keydown event against `note_doc`, invoking `snapshot_before_edit`
/// only for mutating keys (`tab`, `enter`, `backspace`, `space`, printable chars)
/// and never for cursor movement keys (`left`, `right`, `up`, `down`, `home`, `end`).
/// Returns `(pre_edit_snapshot, changed, clear_slash_menu)`.
fn apply_note_key(
    note_doc: &mut NoteDoc,
    key: &str,
    key_char: Option<&str>,
    shift: bool,
    mut snapshot_before_edit: impl FnMut(&NoteDoc) -> String,
) -> (Option<String>, bool, bool) {
    match key {
        "left" => {
            note_doc.move_left(shift);
            (None, false, false)
        }
        "right" => {
            note_doc.move_right(shift);
            (None, false, false)
        }
        "up" => {
            note_doc.move_up(shift);
            (None, false, false)
        }
        "down" => {
            note_doc.move_down(shift);
            (None, false, false)
        }
        "home" => {
            note_doc.move_home(shift);
            (None, false, false)
        }
        "end" => {
            note_doc.move_end(shift);
            (None, false, false)
        }
        "tab" => {
            let prev = snapshot_before_edit(note_doc);
            let changed = note_doc.indent_current(shift);
            (Some(prev), changed, false)
        }
        "enter" => {
            let prev = snapshot_before_edit(note_doc);
            let changed = note_doc.enter();
            (Some(prev), changed, false)
        }
        "backspace" => {
            let prev = snapshot_before_edit(note_doc);
            let changed = note_doc.backspace();
            (Some(prev), changed, false)
        }
        "space" => {
            let prev = snapshot_before_edit(note_doc);
            let changed = note_doc.insert_str(" ");
            (Some(prev), changed, true)
        }
        _ => {
            if let Some(ch) = key_char.filter(|s| !s.chars().any(|c| c.is_control())) {
                let prev = snapshot_before_edit(note_doc);
                let changed = note_doc.insert_str(ch);
                (Some(prev), changed, false)
            } else {
                (None, false, false)
            }
        }
    }
}

#[derive(Clone)]
pub struct NoteTab {
    pub meeting_id: i64,
    pub title: String,
    pub pinned: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct TabReorderDrag {
    pub tab_id: i64,
    pub origin_x: f32,
    pub offset_x: f32,
    pub active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteViewMode {
    MyNotes,
    Enhanced,
    Transcript,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusTarget {
    Title,
    Notes,
    TranscriptSearch,
    SpeakerName,
    DiarizeCount,
}

struct EnhanceBannerExit {
    meeting_id: i64,
    steps: Vec<EnhanceStep>,
    frozen_elapsed_secs: f32,
    started_at: Instant,
}

struct AutoScrollState {
    handle: ScrollHandle,
    origin: Point<gpui::Pixels>,
    cursor: Point<gpui::Pixels>,
    started_at: Instant,
    dragged: bool,
}

struct MeetingToolbarWidthCache {
    scale_bits: u32,
    scale_factor_bits: u32,
    template_name: &'static str,
    folder_label: String,
    notes_txt_w: f32,
    enh_txt_w: f32,
    tr_txt_w: f32,
    folder_txt_w: f32,
}

impl MeetingToolbarWidthCache {
    fn get_or_measure(
        slot: &RefCell<Option<Self>>,
        scale: f32,
        scale_factor: f32,
        template_name: &'static str,
        folder_label: &str,
        measure: impl FnOnce() -> (f32, f32, f32, f32),
    ) -> (f32, f32, f32, f32) {
        let scale_bits = scale.to_bits();
        let scale_factor_bits = scale_factor.to_bits();
        if let Some(cached) = slot.borrow().as_ref() {
            if cached.scale_bits == scale_bits
                && cached.scale_factor_bits == scale_factor_bits
                && cached.template_name == template_name
                && cached.folder_label == folder_label
            {
                return (
                    cached.notes_txt_w,
                    cached.enh_txt_w,
                    cached.tr_txt_w,
                    cached.folder_txt_w,
                );
            }
        }
        let (notes_txt_w, enh_txt_w, tr_txt_w, folder_txt_w) = measure();
        *slot.borrow_mut() = Some(Self {
            scale_bits,
            scale_factor_bits,
            template_name,
            folder_label: folder_label.to_string(),
            notes_txt_w,
            enh_txt_w,
            tr_txt_w,
            folder_txt_w,
        });
        (notes_txt_w, enh_txt_w, tr_txt_w, folder_txt_w)
    }
}

const VOICE_TYPING_MODEL_CANDIDATES: [&str; 3] = [
    PARAKEET_V3_ID,
    COHERE_NANO_Q8_ID,
    COHERE_NANO_Q4_ID,
];

struct ActiveVoiceTypingSession {
    hands_free: bool,
    model_path: Option<std::path::PathBuf>,
}

fn resolve_voice_typing_model_path_blocking() -> Option<std::path::PathBuf> {
    for id in VOICE_TYPING_MODEL_CANDIDATES {
        if models::is_model_downloaded(id) {
            if let Some(spec) = models::files_for_model(id).first() {
                let path = models::model_dir(id).join(spec.filename);
                if path.exists() {
                    return Some(path);
                }
            }
        }
    }
    None
}

fn resolve_text_input_focused(
    foreground: ForegroundFocusState,
    self_focused: bool,
) -> bool {
    match foreground {
        ForegroundFocusState::ExternalTextInput => true,
        ForegroundFocusState::ExternalNonInput => false,
        ForegroundFocusState::SelfApp => self_focused,
    }
}

pub struct RootView {
    pub focus: FocusHandle,
    store: Store,
    spaces: Vec<SpaceRecord>,
    folders: Vec<FolderRecord>,
    meetings: Vec<MeetingRecord>,

    /// Open meeting note tabs (strictly notes only — identical to Peeklet's tab model).
    tabs: Vec<NoteTab>,
    active_tab: usize,
    /// When viewing a sidebar page (Home, Models, Space, Folder) instead of a note tab.
    active_page: Option<TabTarget>,

    // Peeklet-identical tab bar state
    pub hovered_tab: Option<i64>,
    pub hovered_pin_tab: Option<i64>,
    pub hovered_close_tab: Option<i64>,
    pub tab_scroll_offset: f32,
    tab_scroll_target: f32,
    tab_scroll_animating: bool,
    tab_scroll_frame_scheduled: bool,
    tab_scroll_last_frame: Option<Instant>,
    tab_scroll_fallback_vp_w: f32,
    tab_scroll_drag: Option<(f32, f32)>,
    pub tab_reorder: Option<TabReorderDrag>,
    pub tab_slide_offsets: HashMap<i64, f32>,
    tab_slide_animating: bool,
    pub tab_widths: Rc<RefCell<HashMap<i64, f32>>>,
    pub tab_viewport_width: Rc<Cell<f32>>,

    // Unified overlay stack & focus-trap manager
    pub overlays: OverlayManager,

    // Peeklet-identical AppMenu (`dropdown.rs`) & ContextMenu (`context_menu.rs`) state
    pub menu_open: bool,
    pub active_menu: Option<usize>,
    pub hovered_entry: Option<usize>,
    menu_animation: f32,
    cursor_history: Vec<(Point<gpui::Pixels>, Instant)>,
    tab_context_menu: Option<(i64, f32, f32)>,
    tab_context_menu_progress: f32,

    // Smooth hover fade tweens (Peeklet pattern)
    fades: HashMap<String, f32>,
    fade_targets: HashMap<String, f32>,
    fade_animating: bool,

    sidebar_open: bool,
    sidebar_progress: f32,
    sidebar_target: f32,
    sidebar_animating: bool,
    collapsed_spaces: HashSet<i64>,
    folder_picker_open: bool,
    enhanced_menu_open: bool,
    copy_menu_open: bool,
    copy_wrap_hovered: bool,
    diarize_menu_open: bool,
    diarize_wrap_hovered: bool,
    diarize_count_editor_open: bool,
    diarize_count_draft: String,
    copy_notes_raw_default: bool,
    copy_transcript_raw_default: bool,
    icon_picker_open: bool,
    create_modal: Option<CreateModalState>,
    delete_modal: Option<DeleteConfirmModalState>,
    speaker_merge_modal: Option<SpeakerMergeModalState>,
    sidebar_item_menu: Option<SidebarItemMenu>,
    last_sidebar_item_menu: Option<SidebarItemMenu>,
    sidebar_item_menu_progress: f32,
    last_tab_context_menu: Option<(i64, f32, f32)>,

    // Peeklet-identical delayed + fade-in tooltip state
    toolbar_tooltip_hover: Option<String>,
    pub toolbar_tooltip_display: Option<String>,
    toolbar_tooltip_visible: Option<String>,
    toolbar_tooltip_suppressed: Option<String>,
    toolbar_tooltip_warm: bool,
    toolbar_tooltip_gen: u64,
    toolbar_tooltip_cool_gen: u64,
    pub toolbar_tooltip_progress: f32,
    toolbar_tooltip_animating: bool,

    // Active meeting state
    active_meeting_id: Option<i64>,
    note_doc: NoteDoc,
    note_selecting: bool,
    slash_menu: Option<SlashMenuState>,
    speaker_picker: Option<SpeakerPickerState>,
    at_menu: Option<AtMenuState>,
    last_at_menu: Option<(AtMenuState, Vec<crate::events::DateSuggestion>)>,
    block_text_bounds: Rc<RefCell<HashMap<usize, (f32, f32, f32, f32)>>>,
    event_span_geometry_cache: RefCell<HashMap<usize, CachedEventSpanGeometry>>,
    title_cursor: usize,
    title_anchor: Option<usize>,
    title_selecting: bool,
    title_bounds: Rc<Cell<(f32, f32, f32)>>,
    undo_stack: VecDeque<String>,
    redo_stack: Vec<String>,
    pending_saves: PendingSaveState,
    view_mode: NoteViewMode,
    view_mode_progress: f32,
    view_mode_target: f32,
    view_mode_animating: bool,
    focus_target: FocusTarget,
    // Peeklet-identical 530ms blinking cursor state
    caret_blink_epoch: Instant,
    last_caret_visible: bool,
    blink_task: Option<gpui::Task<()>>,
    segments: Vec<TranscriptSegment>,
    selected_segments: HashSet<i64>,
    transcript_sel_last_had_desktop: bool,
    transcript_expanded: bool,
    transcript_progress: f32,
    transcript_target: f32,
    transcript_animating: bool,
    note_col_width: f32,
    transcript_rail_width: f32,
    /// `(origin_mouse_x, origin_note_width, origin_rail_width)` while dragging the divider between notes and transcript.
    transcript_resize_drag: Option<(f32, f32, f32)>,
    recording_meeting_id: Option<i64>,
    sticky_pill_meeting_id: Option<i64>,
    recording_session: Option<RecordingSession>,
    recording_poll_task: Option<gpui::Task<()>>,
    recording_status: Option<String>,
    recording_start_gen: u64,
    recording_start_pending: Option<i64>,
    recording_active_channel: Option<SpeakerChannel>,
    recording_partial: Option<(SpeakerChannel, String)>,
    live_bubble_size: (f32, f32),
    live_bubble_target: Rc<Cell<(f32, f32)>>,
    live_bubble_animating: bool,
    recording_anim_epoch: Instant,
    audio_level: f32,
    transcript_search_open: bool,
    transcript_search_progress: f32,
    transcript_search_target: f32,
    transcript_search_animating: bool,
    transcript_search_query: String,
    meeting_scroll: ScrollHandle,
    page_scroll: ScrollHandle,
    sidebar_scroll: ScrollHandle,
    settings_dict_scroll: ScrollHandle,
    settings_appearance_scroll: ScrollHandle,
    settings_dict_panel_scroll: ScrollHandle,
    settings_voice_typing_scroll: ScrollHandle,
    settings_calendar_scroll: ScrollHandle,
    settings_vt_lang_scroll: ScrollHandle,
    settings_vt_mic_scroll: ScrollHandle,
    speaker_clips_scroll: ScrollHandle,
    #[allow(dead_code)]
    audio_settings_scroll: ScrollHandle,
    recording_settings_scroll: ScrollHandle,
    diarize_speakers_scroll: ScrollHandle,
    event_popover_scroll: ScrollHandle,
    home_events_scroll: ScrollHandle,
    #[allow(dead_code)]
    event_modal_scroll: ScrollHandle,
    smooth_scroll: SmoothScrollController,
    autoscroll: Option<AutoScrollState>,
    autoscroll_animating: bool,
    autoscroll_frame_scheduled: bool,
    autoscroll_last_frame: Option<Instant>,
    transcript_scroll_pending: bool,
    transcript_last_scroll_y: f32,
    /// `Some(-1)` = Jump to top, `Some(1)` = Jump to bottom, `None` = hidden.
    transcript_jump_dir: Option<i8>,
    transcript_jump_last_dir: i8,
    transcript_layout_cache: RefCell<TranscriptLayoutCache>,
    transcript_segments_gen: u64,
    transcript_row_heights: Rc<RefCell<TranscriptRowHeights>>,
    meetings_rev: u64,
    collection_display_cache: RefCell<CollectionDisplayCache>,
    speaker_detail_display_cache: RefCell<SpeakerDetailDisplayCache>,
    sticky_ts_last_idx: Cell<Option<usize>>,
    sticky_ts_display_y: Cell<f32>,
    sticky_ts_target_y: Cell<f32>,
    sticky_ts_animating: bool,
    sticky_ts_frame_scheduled: bool,
    sticky_ts_last_frame: Option<Instant>,
    transcript_scroll: ScrollHandle,
    /// `(origin_mouse_y, origin_scroll_y, track_travel, max_scroll_y)` while dragging the transcript scrollbar thumb.
    transcript_scrollbar_drag: Option<(f32, f32, f32, f32)>,
    speaker_merge_scrollbar_drag: Option<(f32, f32, f32, f32)>,
    audio_settings_open: bool,
    model_picker_open: bool,
    transcript_popover_progress: f32,
    audio_inputs: Vec<String>,
    audio_outputs: Vec<String>,
    audio_devices_loaded: bool,
    audio_devices_gen: u64,
    audio_devices_in_flight: bool,
    audio_devices_rerun_queued: bool,
    selected_input_device: Option<String>,
    selected_output_device: Option<String>,

    // Persisted model selections & download state
    selected_asr: String,
    selected_llm: String,
    asr_select_gen: u64,
    llm_select_gen: u64,
    diarize_check_gen: u64,
    model_download: Option<Arc<Mutex<DownloadProgress>>>,
    model_download_snapshot: Option<DownloadProgress>,
    model_readiness: HashMap<String, bool>,
    model_readiness_loaded: bool,
    model_readiness_gen: u64,
    model_readiness_in_flight: bool,
    model_readiness_rerun_queued: bool,

    // Speaker diarization & voiceprint profile state
    speakers: Vec<SpeakerProfileRecord>,
    speaker_clips_cache: HashMap<i64, Vec<SpeakerSampleFile>>,
    speaker_clips_gen: HashMap<i64, u64>,
    speaker_clips_popover_gen: u64,

    // Offline Events & Home Calendar state
    standalone_events: Vec<StandaloneEventRecord>,
    home_scheduled_cache: Vec<HomeEventItem>,
    home_scheduled_date_index: ScheduledDateIndex,
    home_events_dirty: bool,
    home_calendar_date: chrono::NaiveDate,
    home_week_prev_start: Option<chrono::NaiveDate>,
    home_week_slide_dir: f32,
    pub event_modal: Option<EventModalState>,
    last_event_modal: Option<EventModalState>,
    /// Stage while editing an inline Event block:
    /// 0 = typing event name before `@date`, 1 = inside `@date` modal, 2 = after `@date` on same line.
    event_edit_stage: u8,
    event_edit_block: Option<usize>,

    // Settings modal & persisted UI scale
    settings_modal_open: bool,
    settings_tab: SettingsTab,
    voice_typing_enabled: bool,
    voice_typing_subpage: VoiceTypingSubpage,
    voice_typing_shortcuts: VoiceTypingShortcuts,
    voice_typing_recording: Option<(VoiceTypingAction, Option<usize>)>,
    voice_typing_recording_last: Option<(VoiceTypingAction, Option<usize>)>,
    voice_typing_recording_keys: Vec<String>,
    voice_typing_removing: Vec<RemovingVoiceTypingShortcut>,
    voice_typing_removing_seq: u64,
    voice_typing_shortcut_error: Option<String>,
    voice_typing_meter: Arc<VoiceTypingMeter>,
    voice_typing_asr: VoiceTypingAsrWorker,
    voice_typing_capture_worker: VoiceTypingCaptureWorker,
    voice_typing_session: Option<ActiveVoiceTypingSession>,
    voice_typing_transcribing: bool,
    voice_typing_cancel_gen: u64,
    voice_typing_hud_window: Option<gpui::WindowHandle<VoiceTypingHudView>>,
    voice_typing_history: Vec<VoiceTypingHistoryEntry>,
    voice_typing_replacements: Vec<VoiceTypingReplacement>,
    rep_trigger_input: TextFieldState,
    rep_value_input: TextFieldState,
    rep_focus_field: RepField,
    calendar_feeds: Vec<CalendarFeedRecord>,
    external_calendar_events: Vec<PreparedExternalCalendarEvent>,
    cal_feed_name_input: TextFieldState,
    cal_feed_url_input: TextFieldState,
    cal_feed_focus: CalFeedField,
    cal_syncing_feeds: HashSet<i64>,
    cal_sync_in_flight: HashSet<i64>,
    cal_sync_queue: VecDeque<CalendarFeedRecord>,
    cal_feed_fetcher_override: Option<
        Arc<dyn Fn(&str) -> Result<calendar_sync::FetchedIcsFeed, String> + Send + Sync>,
    >,
    cal_status_msg: Option<String>,
    voice_typing_languages: Vec<String>,
    voice_typing_mic: Option<String>,
    voice_typing_lang_picker_open: bool,
    voice_typing_mic_picker_open: bool,
    voice_typing_hook_task: Option<gpui::Task<()>>,
    voice_typing_start_task: Option<gpui::Task<()>>,
    voice_typing_model_probe_task: Option<gpui::Task<()>>,
    voice_typing_transcribe_task: Option<gpui::Task<()>>,
    voice_typing_paste_task: Option<gpui::Task<()>>,
    dictionary: Vec<DictionaryEntry>,
    compiled_dictionary: crate::dictionary::CompiledDictionary,
    dict_term_input: TextFieldState,
    dict_hint_input: TextFieldState,
    dict_aliases_input: TextFieldState,
    dict_focus_field: DictField,
    ui_scale: f32,
    hide_tab_bar: bool,
    pub close_to_tray: bool,
    pub reduce_motion_mode: ReduceMotionMode,
    os_reduced_motion: bool,
    os_reduced_motion_in_flight: bool,
    os_reduced_motion_rerun_queued: bool,
    window_active: bool,
    tray_menu_window: Option<gpui::WindowHandle<super::tray_menu::TrayMenuView>>,
    tray_command_task: Option<gpui::Task<()>>,
    /// Tracks a freshly created meeting that has not yet been edited; if the user leaves
    /// its tab without typing a title/notes or recording anything, it is auto-deleted.
    untouched_new_meeting_id: Option<i64>,
    diarize_enabled: bool,
    open_speaker_clips_id: Option<i64>,
    last_speaker_clips_id: Option<i64>,
    sample_player: Option<SamplePlayer>,
    sample_poll_task: Option<gpui::Task<()>>,
    editing_speaker_id: Option<i64>,
    editing_speaker_name: String,
    enroll_session: Option<VoiceEnrollSession>,
    enroll_ui: Option<SpeakerEnrollUi>,
    enroll_status: Option<String>,
    enroll_start_gen: u64,
    enroll_start_pending: Option<i64>,

    // On-demand local AI note enhancement session (dropped immediately on completion)
    enhance_session: Option<EnhanceSession>,
    enhance_started_at: Instant,
    enhance_banner_exit: Option<EnhanceBannerExit>,
    enhance_status: Option<String>,
    enhance_steps: Vec<EnhanceStep>,
    enhance_context_summary: String,
    enhance_backend_label: Option<String>,
    speaker_brief_session: Option<EnhanceSession>,
    speaker_brief_start_gen: u64,
    speaker_brief_start_pending: Option<i64>,
    speaker_brief_stream: String,
    speaker_brief_status: Option<String>,
    speaker_brief_steps: Vec<EnhanceStep>,
    speaker_brief_started_at: Instant,
    speaker_brief_banner_exit: Option<EnhanceBannerExit>,
    speaker_brief_context_summary: String,
    speaker_brief_backend_label: Option<String>,
    speaker_brief_bullet_times: Vec<Instant>,
    speaker_briefs_cache: HashMap<i64, (String, i64)>,
    speaker_meetings_cache: HashMap<i64, HashSet<i64>>,
    speaker_meetings_rev: u64,
    enhance_start_gen: u64,
    enhance_start_pending: bool,
    hovered_enhanced_bullet: Option<usize>,
    enhanced_doc: NoteDoc,
    enhanced_from_user: Vec<bool>,
    enhanced_grounded: Vec<Option<crate::enhance::GroundedQuote>>,
    enhanced_selecting: bool,
    enhanced_text_bounds: Rc<RefCell<HashMap<usize, (f32, f32, f32, f32)>>>,
    enhanced_row_heights: Rc<RefCell<HashMap<usize, f32>>>,
    block_row_heights: Rc<RefCell<HashMap<usize, f32>>>,
    last_note_col_width: Cell<f32>,
    meeting_toolbar_widths: RefCell<Option<MeetingToolbarWidthCache>>,
    license_snapshot: crate::license::LicenseSnapshot,
    license_key_input: TextFieldState,
    license_input_focused: bool,
    license_busy: bool,
    license_error: Option<String>,
    license_last_error: Option<String>,
    license_timer_task: Option<gpui::Task<()>>,
    updater_snapshot: crate::updater::UpdaterSnapshot,
    updater_watch_task: Option<gpui::Task<()>>,
}

fn link_external_event_in_memory(
    events: &mut [PreparedExternalCalendarEvent],
    event_id: i64,
    meeting_id: i64,
) -> bool {
    if let Some(ev) = events.iter_mut().find(|ev| ev.id == event_id) {
        ev.linked_meeting_id = Some(meeting_id);
        true
    } else {
        false
    }
}

/// Awaits whichever completes first: `timer` (returns `true`) or `change` (returns `false`).
fn race_timer_or_change<T, C>(timer: T, change: C) -> impl std::future::Future<Output = bool>
where
    T: std::future::Future<Output = ()> + Unpin,
    C: std::future::Future<Output = u64> + Unpin,
{
    struct Race<T, C> {
        timer: T,
        change: C,
    }
    impl<T, C> std::future::Future for Race<T, C>
    where
        T: std::future::Future<Output = ()> + Unpin,
        C: std::future::Future<Output = u64> + Unpin,
    {
        type Output = bool;
        fn poll(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Self::Output> {
            if std::pin::Pin::new(&mut self.change).poll(cx).is_ready() {
                return std::task::Poll::Ready(false);
            }
            if std::pin::Pin::new(&mut self.timer).poll(cx).is_ready() {
                return std::task::Poll::Ready(true);
            }
            std::task::Poll::Pending
        }
    }
    Race { timer, change }
}

impl RootView {
    pub fn new(cx: &mut Context<Self>, store: Store) -> Self {
        let spaces = store.spaces();
        let folders = store.folders();
        let meetings = store.meetings();
        let speakers = store.speakers();
        let diarize_enabled = store.get("diarize.enabled").as_deref() == Some("true");

        let tabs: Vec<NoteTab> = store
            .tabs()
            .into_iter()
            .filter_map(|t| match t.target {
                TabTarget::Meeting(mid) => meetings.iter().find(|m| m.id == mid).map(|m| NoteTab {
                    meeting_id: mid,
                    title: if m.title.trim().is_empty() {
                        "Untitled meeting".into()
                    } else {
                        m.title.clone()
                    },
                    pinned: t.pinned,
                }),
                _ => None,
            })
            .collect();

        let active_page = if tabs.is_empty() {
            Some(TabTarget::Home)
        } else {
            None
        };
        let sidebar_open = store.get("ui.sidebar_open").as_deref() != Some("false");
        let selected_asr = store
            .get("model.asr")
            .unwrap_or_else(|| PARAKEET_V3_ID.to_string());
        let selected_llm = store
            .get("model.llm")
            .map(|id| match id.as_str() {
                "blurb-jot-0.6b-q4" => KOMMA_JOT_0_6B_ID.to_string(),
                "blurb-brief-0.6b-q8" | "komma-brief-0.6b-q8" => KOMMA_BRIEF_1_7B_ID.to_string(),
                _ => id,
            })
            .filter(|id| {
                matches!(id.as_str(), KOMMA_JOT_0_6B_ID | KOMMA_BRIEF_1_7B_ID)
                    || !models::files_for_model(id).is_empty()
            })
            .unwrap_or_else(|| {
                if models::is_model_downloaded(KOMMA_BRIEF_1_7B_ID) {
                    KOMMA_BRIEF_1_7B_ID.to_string()
                } else {
                    KOMMA_JOT_0_6B_ID.to_string()
                }
            });
        let selected_input_device = store
            .get("audio.input_device")
            .filter(|s| !s.trim().is_empty());
        let selected_output_device = store
            .get("audio.output_device")
            .filter(|s| !s.trim().is_empty());

        let standalone_events = store.list_standalone_events();
        let home_calendar_date = chrono::Local::now().date_naive();
        let ui_scale = store
            .get("ui.scale")
            .and_then(|v| v.parse::<f32>().ok())
            .map(clamp_ui_scale)
            .unwrap_or(1.0);
        let hide_tab_bar = store.get("ui.hide_tab_bar").as_deref() == Some("1");
        let close_to_tray = store.get("ui.close_to_tray").as_deref() != Some("0");
        let voice_typing_enabled = store.get("voice_typing.enabled").as_deref() == Some("1");
        let voice_typing_shortcuts = store
            .get("voice_typing.shortcuts")
            .as_deref()
            .map(VoiceTypingShortcuts::decode)
            .unwrap_or_default();
        let voice_typing_history = store.list_voice_typing_history(50);
        let voice_typing_replacements = store.list_voice_typing_replacements();
        let voice_typing_languages = crate::voice_typing::decode_voice_typing_languages(
            store.get("voice_typing.languages").as_deref(),
        );
        let voice_typing_mic = store
            .get("voice_typing.mic")
            .filter(|s| !s.trim().is_empty());
        let voice_typing_asr = VoiceTypingAsrWorker::new();
        let voice_typing_capture_worker = VoiceTypingCaptureWorker::new();
        voice_typing_os::update_hook_shortcuts(&voice_typing_shortcuts);
        voice_typing_os::set_hook_enabled(voice_typing_enabled);
        if voice_typing_enabled {
            voice_typing_asr.preinit_backends();
        }
        let reduce_motion_mode = store
            .get("ui.reduce_motion")
            .as_deref()
            .map(ReduceMotionMode::from_str)
            .unwrap_or(ReduceMotionMode::System);
        let os_reduced_motion =
            if reduce_motion_mode == ReduceMotionMode::System && !os_probe_should_run_in_background()
            {
                os_prefers_reduced_motion()
            } else {
                false
            };
        let copy_notes_raw_default = store
            .get("copy.notes_default")
            .is_some_and(|v| v == "raw");
        let copy_transcript_raw_default = store
            .get("copy.transcript_default")
            .is_some_and(|v| v == "raw");
        let dictionary = store.dictionary_entries();
        let compiled_dictionary = crate::dictionary::CompiledDictionary::new(&dictionary);
        let calendar_feeds = store.list_calendar_feeds();
        let external_calendar_events =
            prepare_external_calendar_events(store.list_external_calendar_events());

        let initial_license_rev = crate::license::change_rev();
        let initial_license_snap = crate::license::snapshot();
        let initial_updater_rev = crate::updater::change_rev();
        let initial_updater_snap = crate::updater::snapshot();
        let mut view = Self {
            focus: cx.focus_handle(),
            store,
            spaces,
            folders,
            meetings,
            tabs,
            active_tab: 0,
            active_page,
            hovered_tab: None,
            hovered_pin_tab: None,
            hovered_close_tab: None,
            tab_scroll_offset: 0.0,
            tab_scroll_target: 0.0,
            tab_scroll_animating: false,
            tab_scroll_frame_scheduled: false,
            tab_scroll_last_frame: None,
            tab_scroll_fallback_vp_w: 0.0,
            tab_scroll_drag: None,
            tab_reorder: None,
            tab_slide_offsets: HashMap::new(),
            tab_slide_animating: false,
            tab_widths: Rc::new(RefCell::new(HashMap::new())),
            tab_viewport_width: Rc::new(Cell::new(0.0)),
            overlays: OverlayManager::new(),
            menu_open: false,
            active_menu: None,
            hovered_entry: None,
            menu_animation: 0.0,
            cursor_history: Vec::new(),
            tab_context_menu: None,
            tab_context_menu_progress: 0.0,
            fades: HashMap::new(),
            fade_targets: HashMap::new(),
            fade_animating: false,
            sidebar_open,
            sidebar_progress: if sidebar_open { 1.0 } else { 0.0 },
            sidebar_target: if sidebar_open { 1.0 } else { 0.0 },
            sidebar_animating: false,
            collapsed_spaces: HashSet::new(),
            folder_picker_open: false,
            enhanced_menu_open: false,
            copy_menu_open: false,
            copy_wrap_hovered: false,
            diarize_menu_open: false,
            diarize_wrap_hovered: false,
            diarize_count_editor_open: false,
            diarize_count_draft: String::new(),
            copy_notes_raw_default,
            copy_transcript_raw_default,
            icon_picker_open: false,
            create_modal: None,
            delete_modal: None,
            speaker_merge_modal: None,
            standalone_events,
            home_scheduled_cache: Vec::new(),
            home_scheduled_date_index: ScheduledDateIndex::default(),
            home_events_dirty: true,
            home_calendar_date,
            home_week_prev_start: None,
            home_week_slide_dir: 1.0,
            event_modal: None,
            last_event_modal: None,
            event_edit_stage: 0,
            event_edit_block: None,
            settings_modal_open: false,
            settings_tab: SettingsTab::Appearance,
            voice_typing_enabled,
            voice_typing_subpage: VoiceTypingSubpage::Main,
            voice_typing_shortcuts,
            voice_typing_recording: None,
            voice_typing_recording_last: None,
            voice_typing_recording_keys: Vec::new(),
            voice_typing_removing: Vec::new(),
            voice_typing_removing_seq: 0,
            voice_typing_shortcut_error: None,
            voice_typing_meter: Arc::new(VoiceTypingMeter::default()),
            voice_typing_asr,
            voice_typing_capture_worker,
            voice_typing_session: None,
            voice_typing_transcribing: false,
            voice_typing_cancel_gen: 0,
            voice_typing_hud_window: None,
            voice_typing_history,
            voice_typing_replacements,
            rep_trigger_input: TextFieldState::default(),
            rep_value_input: TextFieldState::default(),
            rep_focus_field: RepField::Trigger,
            calendar_feeds,
            external_calendar_events,
            cal_feed_name_input: TextFieldState::default(),
            cal_feed_url_input: TextFieldState::default(),
            cal_feed_focus: CalFeedField::None,
            cal_syncing_feeds: HashSet::new(),
            cal_sync_in_flight: HashSet::new(),
            cal_sync_queue: VecDeque::new(),
            cal_feed_fetcher_override: None,
            cal_status_msg: None,
            voice_typing_languages,
            voice_typing_mic,
            voice_typing_lang_picker_open: false,
            voice_typing_mic_picker_open: false,
            voice_typing_hook_task: None,
            voice_typing_start_task: None,
            voice_typing_model_probe_task: None,
            voice_typing_transcribe_task: None,
            voice_typing_paste_task: None,
            dictionary,
            compiled_dictionary,
            dict_term_input: TextFieldState::default(),
            dict_hint_input: TextFieldState::default(),
            dict_aliases_input: TextFieldState::default(),
            dict_focus_field: DictField::Term,
            ui_scale,
            hide_tab_bar,
            close_to_tray,
            reduce_motion_mode,
            os_reduced_motion,
            os_reduced_motion_in_flight: false,
            os_reduced_motion_rerun_queued: false,
            window_active: true,
            tray_menu_window: None,
            tray_command_task: None,
            untouched_new_meeting_id: None,
            sidebar_item_menu: None,
            last_sidebar_item_menu: None,
            sidebar_item_menu_progress: 0.0,
            last_tab_context_menu: None,
            toolbar_tooltip_hover: None,
            toolbar_tooltip_display: None,
            toolbar_tooltip_visible: None,
            toolbar_tooltip_suppressed: None,
            toolbar_tooltip_warm: false,
            toolbar_tooltip_gen: 0,
            toolbar_tooltip_cool_gen: 0,
            toolbar_tooltip_progress: 0.0,
            toolbar_tooltip_animating: false,
            active_meeting_id: None,
            note_doc: NoteDoc::from_markdown(""),
            note_selecting: false,
            slash_menu: None,
            speaker_picker: None,
            at_menu: None,
            last_at_menu: None,
            block_text_bounds: Rc::new(RefCell::new(HashMap::new())),
            event_span_geometry_cache: RefCell::new(HashMap::new()),
            title_cursor: 0,
            title_anchor: None,
            title_selecting: false,
            title_bounds: Rc::new(Cell::new((0.0, 0.0, 0.0))),
            undo_stack: VecDeque::new(),
            redo_stack: Vec::new(),
            pending_saves: PendingSaveState::default(),
            view_mode: NoteViewMode::MyNotes,
            view_mode_progress: 0.0,
            view_mode_target: 0.0,
            view_mode_animating: false,
            focus_target: FocusTarget::Notes,
            caret_blink_epoch: Instant::now(),
            last_caret_visible: true,
            blink_task: None,
            segments: Vec::new(),
            selected_segments: HashSet::new(),
            transcript_sel_last_had_desktop: false,
            transcript_expanded: false,
            transcript_progress: 0.0,
            transcript_target: 0.0,
            transcript_animating: false,
            note_col_width: 610.0,
            transcript_rail_width: DEFAULT_TRANSCRIPT_RAIL_WIDTH,
            transcript_resize_drag: None,
            recording_meeting_id: None,
            sticky_pill_meeting_id: None,
            recording_session: None,
            recording_poll_task: None,
            recording_status: None,
            recording_start_gen: 0,
            recording_start_pending: None,
            recording_active_channel: None,
            recording_partial: None,
            live_bubble_size: (48.0, 35.5),
            live_bubble_target: Rc::new(Cell::new((48.0, 35.5))),
            live_bubble_animating: false,
            recording_anim_epoch: Instant::now(),
            audio_level: 0.0,
            transcript_search_open: false,
            transcript_search_progress: 0.0,
            transcript_search_target: 0.0,
            transcript_search_animating: false,
            transcript_search_query: String::new(),
            meeting_scroll: ScrollHandle::new(),
            page_scroll: ScrollHandle::new(),
            sidebar_scroll: ScrollHandle::new(),
            settings_dict_scroll: ScrollHandle::new(),
            settings_appearance_scroll: ScrollHandle::new(),
            settings_dict_panel_scroll: ScrollHandle::new(),
            settings_voice_typing_scroll: ScrollHandle::new(),
            settings_calendar_scroll: ScrollHandle::new(),
            settings_vt_lang_scroll: ScrollHandle::new(),
            settings_vt_mic_scroll: ScrollHandle::new(),
            speaker_clips_scroll: ScrollHandle::new(),
            audio_settings_scroll: ScrollHandle::new(),
            recording_settings_scroll: ScrollHandle::new(),
            diarize_speakers_scroll: ScrollHandle::new(),
            event_popover_scroll: ScrollHandle::new(),
            home_events_scroll: ScrollHandle::new(),
            event_modal_scroll: ScrollHandle::new(),
            smooth_scroll: SmoothScrollController::new(),
            autoscroll: None,
            autoscroll_animating: false,
            autoscroll_frame_scheduled: false,
            autoscroll_last_frame: None,
            transcript_scroll_pending: false,
            transcript_last_scroll_y: 0.0,
            transcript_jump_dir: None,
            transcript_jump_last_dir: 1,
            transcript_layout_cache: RefCell::new(TranscriptLayoutCache::new()),
            transcript_segments_gen: 0,
            transcript_row_heights: Rc::new(RefCell::new(TranscriptRowHeights::new())),
            meetings_rev: 0,
            collection_display_cache: RefCell::new(CollectionDisplayCache::new()),
            speaker_detail_display_cache: RefCell::new(SpeakerDetailDisplayCache::new()),
            sticky_ts_last_idx: Cell::new(None),
            sticky_ts_display_y: Cell::new(11.0),
            sticky_ts_target_y: Cell::new(11.0),
            sticky_ts_animating: false,
            sticky_ts_frame_scheduled: false,
            sticky_ts_last_frame: None,
            transcript_scroll: ScrollHandle::new(),
            transcript_scrollbar_drag: None,
            speaker_merge_scrollbar_drag: None,
            audio_settings_open: false,
            model_picker_open: false,
            transcript_popover_progress: 0.0,
            audio_inputs: Vec::new(),
            audio_outputs: Vec::new(),
            audio_devices_loaded: false,
            audio_devices_gen: 0,
            audio_devices_in_flight: false,
            audio_devices_rerun_queued: false,
            selected_input_device,
            selected_output_device,
            selected_asr,
            selected_llm,
            asr_select_gen: 0,
            llm_select_gen: 0,
            diarize_check_gen: 0,
            model_download: None,
            model_download_snapshot: None,
            model_readiness: HashMap::new(),
            model_readiness_loaded: false,
            model_readiness_gen: 0,
            model_readiness_in_flight: false,
            model_readiness_rerun_queued: false,
            speakers,
            speaker_clips_cache: HashMap::new(),
            speaker_clips_gen: HashMap::new(),
            speaker_clips_popover_gen: 0,
            diarize_enabled,
            open_speaker_clips_id: None,
            last_speaker_clips_id: None,
            sample_player: None,
            sample_poll_task: None,
            editing_speaker_id: None,
            editing_speaker_name: String::new(),
            enroll_session: None,
            enroll_ui: None,
            enroll_status: None,
            enroll_start_gen: 0,
            enroll_start_pending: None,
            enhance_session: None,
            enhance_started_at: Instant::now(),
            enhance_banner_exit: None,
            enhance_status: None,
            enhance_steps: Vec::new(),
            enhance_context_summary: String::new(),
            enhance_backend_label: None,
            speaker_brief_session: None,
            speaker_brief_start_gen: 0,
            speaker_brief_start_pending: None,
            speaker_brief_stream: String::new(),
            speaker_brief_status: None,
            speaker_brief_steps: Vec::new(),
            speaker_brief_started_at: Instant::now(),
            speaker_brief_banner_exit: None,
            speaker_brief_context_summary: String::new(),
            speaker_brief_backend_label: None,
            speaker_brief_bullet_times: Vec::new(),
            speaker_briefs_cache: HashMap::new(),
            speaker_meetings_cache: HashMap::new(),
            speaker_meetings_rev: 0,
            enhance_start_gen: 0,
            enhance_start_pending: false,
            hovered_enhanced_bullet: None,
            enhanced_doc: NoteDoc::from_markdown(""),
            enhanced_from_user: Vec::new(),
            enhanced_grounded: Vec::new(),
            enhanced_selecting: false,
            enhanced_text_bounds: Rc::new(RefCell::new(HashMap::new())),
            enhanced_row_heights: Rc::new(RefCell::new(HashMap::new())),
            block_row_heights: Rc::new(RefCell::new(HashMap::new())),
            last_note_col_width: Cell::new(610.0),
            meeting_toolbar_widths: RefCell::new(None),
            license_snapshot: initial_license_snap.clone(),
            license_key_input: TextFieldState::default(),
            license_input_focused: true,
            license_busy: false,
            license_error: None,
            license_last_error: None,
            license_timer_task: None,
            updater_snapshot: initial_updater_snap,
            updater_watch_task: None,
        };
        view.fades.insert(
            "tr-diarize-act".to_string(),
            if diarize_enabled { 1.0 } else { 0.0 },
        );
        view.fades.insert(
            "lic-init-modal".to_string(),
            if view.license_snapshot.show_initial_prompt {
                1.0
            } else {
                0.0
            },
        );
        view.sync_active_meeting();
        view.refresh_model_readiness(cx);
        if os_probe_should_run_in_background()
            && view.reduce_motion_mode == ReduceMotionMode::System
        {
            view.refresh_os_reduced_motion(cx);
        }
        view.sync_tray_recording_state();
        // Adaptive trial countdown watcher + zero-wakeup licensed/expired change watcher
        view.license_timer_task = Some(cx.spawn(async move |this, cx| {
            let mut last_rev = initial_license_rev;
            let mut current_snap = initial_license_snap;
            loop {
                if !crate::license::is_reconciled() {
                    let _ = crate::license::next_change(last_rev).await;
                } else if let Some(interval) = crate::license::next_poll_interval(&current_snap) {
                    let timer = cx.background_executor().timer(interval);
                    let change = crate::license::next_change(last_rev);
                    if race_timer_or_change(timer, change).await {
                        crate::license::touch_high_water();
                    }
                } else {
                    let _ = crate::license::next_change(last_rev).await;
                }
                last_rev = crate::license::change_rev();
                let next_snap = crate::license::snapshot();
                let alive = this
                    .update(cx, |root, cx| {
                        let changed = !root.license_snapshot.ui_eq(&next_snap);
                        let just_expired =
                            root.license_snapshot.is_unlocked() && !next_snap.is_unlocked();
                        let prompt_just_shown = !root.license_snapshot.show_initial_prompt
                            && next_snap.show_initial_prompt;
                        let prompt_just_hidden = root.license_snapshot.show_initial_prompt
                            && !next_snap.show_initial_prompt;
                        root.license_snapshot = next_snap.clone();
                        if prompt_just_shown {
                            root.animate_fade("lic-init-modal", 1.0, cx);
                        } else if prompt_just_hidden {
                            root.animate_fade("lic-init-modal", 0.0, cx);
                        }
                        if just_expired {
                            if root.recording_session.is_some() {
                                root.stop_active_recording(cx);
                            }
                            root.voice_typing_session = None;
                            root.settings_modal_open = false;
                            root.overlays.clear();
                            root.license_input_focused = true;
                        }
                        if changed || just_expired {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
                current_snap = next_snap;
            }
        }));
        // Owned async updater watcher — zero idle wakeups, woken immediately on status changes
        view.updater_watch_task = Some(cx.spawn(async move |this, cx| {
            let mut last_rev = initial_updater_rev;
            loop {
                let (next_rev, next_upd) = crate::updater::next_change(last_rev).await;
                last_rev = next_rev;
                let alive = this
                    .update(cx, |root, cx| {
                        if root.updater_snapshot != next_upd {
                            root.updater_snapshot = next_upd;
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        }));
        // Owned async tray command receiver — zero idle wakeups, woken immediately on tray events
        view.tray_command_task = Some(cx.spawn(async move |this, cx| {
            while let Some(cmds) = crate::tray::next_commands().await {
                let alive = this
                    .update(cx, |root, cx| {
                        for cmd in cmds {
                            root.handle_tray_command(cmd, cx);
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        }));
        // Owned async Voice Typing global hotkey receiver — zero idle wakeups
        view.voice_typing_hook_task = Some(cx.spawn(async move |this, cx| {
            while let Some(events) = voice_typing_os::next_hotkey_events().await {
                let alive = this
                    .update(cx, |root, cx| {
                        for ev in events {
                            root.handle_voice_typing_hotkey(ev, cx);
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        }));
        view
    }

    fn current_target(&self) -> Option<TabTarget> {
        self.active_page
            .or_else(|| self.tabs.get(self.active_tab).map(|t| TabTarget::Meeting(t.meeting_id)))
    }

    /// Mark the cached Home scheduled events list dirty so the next Home render
    /// recomputes it from `meetings`, `standalone_events`, `spaces`, and `folders`.
    fn mark_home_events_dirty(&mut self) {
        self.home_events_dirty = true;
        self.meetings_rev = self.meetings_rev.wrapping_add(1);
    }

    /// Reload cached external calendar events from SQLite and pre-parse their schedules once.
    fn reload_external_calendar_events(&mut self) {
        self.external_calendar_events =
            prepare_external_calendar_events(self.store.list_external_calendar_events());
    }

    /// Rebuild `home_scheduled_cache` and its `home_scheduled_date_index` from
    /// scratch and mark the cache clean.
    fn rebuild_home_scheduled_cache(&mut self) {
        self.home_scheduled_cache = collect_scheduled_home_items_with_external(
            &self.meetings,
            &self.standalone_events,
            &self.spaces,
            &self.folders,
            &self.calendar_feeds,
            &self.external_calendar_events,
        );
        self.home_scheduled_date_index =
            ScheduledDateIndex::from_items(&self.home_scheduled_cache);
        self.home_events_dirty = false;
    }

    fn bump_transcript_segments_gen(&mut self) {
        self.transcript_segments_gen = self.transcript_segments_gen.wrapping_add(1);
    }

    /// Decide whether a render frame should refresh `home_scheduled_cache`.
    /// Only Home frames consume `home_scheduled_cache`; `render_event_popover` does not.
    pub(crate) fn should_refresh_home_events(on_home: bool, home_events_dirty: bool) -> bool {
        on_home && home_events_dirty
    }

    /// Decide whether a 32 ms enhancement polling tick should trigger `cx.notify()`.
    /// Only notify while actively viewing the enhancing meeting's `Enhanced` tab or when
    /// the session settles (`finished`), avoiding redundant redraws on unrelated views.
    pub(crate) fn should_notify_enhancement_tick(
        is_active: bool,
        view_mode: NoteViewMode,
        finished: bool,
    ) -> bool {
        finished || (is_active && view_mode == NoteViewMode::Enhanced)
    }

    /// Decide whether a 32 ms speaker brief polling tick should trigger `cx.notify()`.
    /// Only notify while actively viewing the target speaker page or when the session
    /// settles (`finished`), avoiding redundant redraws on unrelated views.
    pub(crate) fn should_notify_speaker_brief_tick(
        active_page: Option<&TabTarget>,
        speaker_id: i64,
        finished: bool,
    ) -> bool {
        finished || active_page == Some(&TabTarget::Speaker(speaker_id))
    }

    /// Returns whether a 65ms recording poll tick should trigger a UI redraw.
    /// Under reduced motion, skips animation-only waveform/dot redraws and only
    /// notifies on real transcript events or active-channel transitions.
    pub(crate) fn should_notify_recording_tick(
        any_event: bool,
        level_changed: bool,
        active_changed: bool,
        has_live_indicator: bool,
        reduced_motion: bool,
    ) -> bool {
        if reduced_motion {
            any_event || active_changed
        } else {
            any_event || level_changed || active_changed || has_live_indicator
        }
    }

    /// Single global reduced-motion gate combining persisted `ui.reduce_motion`
    /// (`system` / `on` / `off`) with the cached OS reduced-motion preference.
    pub fn reduced_motion_enabled(&self) -> bool {
        self.reduce_motion_mode.is_reduced(self.os_reduced_motion)
    }

    pub fn set_reduce_motion_mode(&mut self, mode: ReduceMotionMode, cx: &mut Context<Self>) {
        let prev = self.reduce_motion_mode;
        let was_reduced = self.reduced_motion_enabled();
        self.reduce_motion_mode = mode;
        self.store.set("ui.reduce_motion", mode.as_str());
        let to_pos = |m: ReduceMotionMode| match m {
            ReduceMotionMode::System => 0.0_f32,
            ReduceMotionMode::On => 1.0_f32,
            ReduceMotionMode::Off => 2.0_f32,
        };
        if !was_reduced && self.reduced_motion_enabled() {
            self.snap_active_animations_for_reduced_motion(cx);
        }
        if prev != mode {
            self.fades
                .entry("settings-motion-pos".to_string())
                .or_insert(to_pos(prev));
            // Always slide the Reduce Motion toggle's own pill smoothly for tactile feedback,
            // even when transitioning into `On`.
            self.animate_fade_always("settings-motion-pos", to_pos(mode), cx);
        } else {
            cx.notify();
        }
        if mode == ReduceMotionMode::System {
            self.refresh_os_reduced_motion(cx);
        }
    }

    fn apply_os_reduced_motion(&mut self, next_os: bool, cx: &mut Context<Self>) {
        if next_os == self.os_reduced_motion {
            return;
        }
        let was_reduced = self.reduced_motion_enabled();
        self.os_reduced_motion = next_os;
        if self.reduce_motion_mode != ReduceMotionMode::System {
            return;
        }
        if !was_reduced && self.reduced_motion_enabled() {
            self.snap_active_animations_for_reduced_motion(cx);
        } else {
            cx.notify();
        }
    }

    /// Refreshes the cached OS reduced-motion preference (e.g. on window focus).
    ///
    /// Skips probing when `reduce_motion_mode` overrides the OS preference (`On`/`Off`).
    /// On Linux, offloads the blocking subprocess/file probe to the background executor
    /// with single-flight coalescing; macOS and Windows stay synchronous on the main thread.
    pub fn refresh_os_reduced_motion(&mut self, cx: &mut Context<Self>) {
        if self.reduce_motion_mode != ReduceMotionMode::System {
            return;
        }
        if !os_probe_should_run_in_background() {
            let next_os = os_prefers_reduced_motion();
            self.apply_os_reduced_motion(next_os, cx);
            return;
        }
        if !begin_os_reduced_motion_refresh(
            &mut self.os_reduced_motion_in_flight,
            &mut self.os_reduced_motion_rerun_queued,
        ) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let next_os = cx
                .background_executor()
                .spawn(async move { os_prefers_reduced_motion() })
                .await;
            let _ = this.update(cx, |root, cx| {
                let should_rerun = finish_os_reduced_motion_refresh(
                    &mut root.os_reduced_motion_in_flight,
                    &mut root.os_reduced_motion_rerun_queued,
                );
                if root.reduce_motion_mode != ReduceMotionMode::System {
                    return;
                }
                root.apply_os_reduced_motion(next_os, cx);
                if should_rerun {
                    root.refresh_os_reduced_motion(cx);
                }
            });
        })
        .detach();
    }

    fn snap_active_animations_for_reduced_motion(&mut self, cx: &mut Context<Self>) {
        self.cancel_all_scroll_animations();
        self.cancel_tab_scroll_animation();
        self.tab_scroll_offset = self.tab_scroll_target;
        self.cancel_sticky_ts_animation();
        self.sticky_ts_display_y.set(self.sticky_ts_target_y.get());

        // Snap all pending fade tweens to their targets immediately.
        let pending_fades: Vec<(String, f32)> = self.fade_targets.drain().collect();
        for (key, target) in pending_fades {
            if target == 0.0 {
                self.fades.remove(&key);
            } else {
                self.fades.insert(key, target);
            }
        }
        self.fade_animating = false;

        // Snap panels and view transitions.
        self.sidebar_progress = self.sidebar_target;
        self.sidebar_animating = false;
        self.view_mode_progress = self.view_mode_target;
        self.view_mode_animating = false;
        self.transcript_progress = self.transcript_target;
        self.transcript_animating = false;
        self.transcript_search_progress = self.transcript_search_target;
        self.transcript_search_animating = false;

        // Snap menus, tooltips, popovers, and tab slides.
        if self.menu_open {
            self.menu_animation = 1.0;
        } else {
            self.menu_animation = 0.0;
            self.active_menu = None;
        }
        self.tab_context_menu_progress = if self.tab_context_menu.is_some() { 1.0 } else { 0.0 };
        self.sidebar_item_menu_progress = if self.sidebar_item_menu.is_some() { 1.0 } else { 0.0 };
        if self.toolbar_tooltip_visible.is_some() {
            self.toolbar_tooltip_progress = 1.0;
        } else {
            self.toolbar_tooltip_progress = 0.0;
            self.toolbar_tooltip_display = None;
        }
        self.toolbar_tooltip_animating = false;
        self.tab_slide_offsets.clear();
        self.tab_slide_animating = false;
        self.live_bubble_size = self.live_bubble_target.get();
        self.live_bubble_animating = false;
        self.transcript_popover_progress =
            if self.audio_settings_open || self.model_picker_open {
                1.0
            } else {
                0.0
            };

        // Snap modals while preserving closing cleanup logic.
        if let Some(modal) = self.create_modal.as_mut() {
            if modal.closing {
                self.create_modal = None;
            } else {
                modal.progress = 1.0;
            }
        }
        if let Some(modal) = self.delete_modal.as_mut() {
            if modal.closing {
                self.delete_modal = None;
            } else {
                modal.progress = 1.0;
            }
        }
        if let Some(modal) = self.speaker_merge_modal.as_mut() {
            if modal.closing {
                self.speaker_merge_modal = None;
                self.cancel_scroll_animation(SmoothScrollId::SpeakerMergeList);
            } else {
                modal.progress = 1.0;
            }
        }
        self.enhance_banner_exit = None;

        // Stop caret blink loop and keep caret steadily visible.
        self.blink_task = None;
        self.last_caret_visible = true;

        cx.notify();
    }

    fn commit_placeholder_title_if_empty(&mut self) {
        let Some(mid) = self.active_meeting_id else {
            return;
        };
        let needs_commit = self
            .meetings
            .iter()
            .find(|m| m.id == mid)
            .is_some_and(|m| m.title.trim().is_empty());
        if needs_commit {
            if let Some(m) = self.meetings.iter_mut().find(|m| m.id == mid) {
                m.title = "Untitled meeting".into();
            }
            self.mark_home_events_dirty();
            self.store.update_meeting_title(mid, "Untitled meeting");
            self.pending_saves.clear_title_for(mid);
            self.sync_tab_title_for(mid, "Untitled meeting");
            self.title_cursor = "Untitled meeting".len();
            self.title_anchor = None;
        }
    }

    fn sync_active_meeting(&mut self) {
        let target = self.current_target();
        if let Some(TabTarget::Meeting(mid)) = target {
            if self.active_meeting_id != Some(mid) {
                self.commit_placeholder_title_if_empty();
                self.flush_pending_saves();
                self.active_meeting_id = Some(mid);
                self.invalidate_note_block_layout();
                self.enhanced_text_bounds.borrow_mut().clear();
        self.enhanced_row_heights.borrow_mut().clear();
                self.enhanced_selecting = false;
                if let Some(m) = self.meetings.iter().find(|m| m.id == mid) {
                    self.note_doc = NoteDoc::from_markdown(&m.raw_notes);
                    self.enhanced_doc = NoteDoc::from_enhanced_markdown(&m.enhanced_notes);
                    self.title_cursor = m.title.chars().count();
                } else {
                    self.note_doc = NoteDoc::from_markdown("");
                    self.enhanced_doc = NoteDoc::from_enhanced_markdown("");
                    self.title_cursor = 0;
                }
                self.title_anchor = None;
                self.title_selecting = false;
                self.slash_menu = None;
                self.undo_stack.clear();
                self.redo_stack.clear();
                self.clear_fades_with_prefix("chk-");
                self.clear_fades_with_prefix("tr-bub-");
                self.clear_fades_with_prefix("tr-gut-");
                self.clear_fades_with_prefix("tr-chk-");
                self.selected_segments.clear();
                self.segments = self.store.segments_for_meeting(mid);
                self.bump_transcript_segments_gen();
                self.refresh_enhanced_caches();
                self.view_mode = NoteViewMode::MyNotes;
                self.transcript_row_heights.borrow_mut().clear();
                self.sticky_ts_last_idx.set(None);
                self.sticky_ts_display_y.set(11.0);
                self.sticky_ts_target_y.set(11.0);
                self.cancel_sticky_ts_animation();
                self.cancel_all_scroll_animations();
                self.meeting_scroll.set_offset(point(px(0.), px(0.)));
                self.fades.insert("vtab-exp-notes".to_string(), 1.0);
                self.fades.insert("vtab-exp-enhanced".to_string(), 0.0);
                self.fades.insert("vtab-exp-transcript".to_string(), 0.0);
                self.fade_targets.remove("vtab-exp-notes");
                self.fade_targets.remove("vtab-exp-enhanced");
                self.fade_targets.remove("vtab-exp-transcript");
                self.view_mode_progress = 0.0;
                self.view_mode_target = 0.0;
                self.focus_target = FocusTarget::Notes;
                self.reset_caret_blink();
                self.transcript_search_open = false;
                self.transcript_search_query.clear();
                self.folder_picker_open = false;
                self.remove_overlay(OverlayKind::FolderPicker);
            }
        } else {
            self.commit_placeholder_title_if_empty();
            self.flush_pending_saves();
            self.cancel_all_scroll_animations();
            self.active_meeting_id = None;
            self.selected_segments.clear();
            self.clear_fades_with_prefix("tr-bub-");
            self.clear_fades_with_prefix("tr-chk-");
            self.folder_picker_open = false;
            self.remove_overlay(OverlayKind::FolderPicker);
        }
    }

    fn refresh_enhanced_caches(&mut self) {
        if self.enhanced_doc.blocks.is_empty() {
            self.enhanced_from_user.clear();
            self.enhanced_grounded.clear();
            return;
        }
        let user_notes_index = super::note_editor::UserNotesIndex::new(&self.note_doc);
        let segment_index = crate::enhance::SegmentTokenIndex::new(&self.segments);
        self.enhanced_from_user = self
            .enhanced_doc
            .blocks
            .iter()
            .map(|b| user_notes_index.matches(&b.text))
            .collect();
        self.enhanced_grounded = self
            .enhanced_doc
            .blocks
            .iter()
            .map(|b| {
                if b.kind.heading_level() == 0 && !b.text.trim().is_empty() {
                    segment_index.ground_bullet(&b.text)
                } else {
                    None
                }
            })
            .collect();
    }

    fn persist_tabs(&self) {
        let records: Vec<TabRecord> = self
            .tabs
            .iter()
            .map(|t| TabRecord {
                target: TabTarget::Meeting(t.meeting_id),
                pinned: t.pinned,
            })
            .collect();
        self.store.set_tabs(&records);
    }

    // ---------- Peeklet Fade Tweens ----------

    pub fn fade(&self, key: &str) -> f32 {
        self.fades.get(key).copied().unwrap_or(0.0)
    }

    pub fn fade_opt(&self, key: &str) -> Option<f32> {
        self.fades.get(key).copied()
    }

    pub fn animate_fade(&mut self, key: &str, target: f32, cx: &mut Context<Self>) {
        if self.reduced_motion_enabled() {
            if target == 0.0 {
                self.fades.remove(key);
            } else {
                self.fades.insert(key.to_string(), target);
            }
            self.fade_targets.remove(key);
            cx.notify();
            return;
        }
        self.animate_fade_always(key, target, cx);
    }

    fn animate_fade_always(&mut self, key: &str, target: f32, cx: &mut Context<Self>) {
        self.fade_targets.insert(key.to_string(), target);
        if self.fade_animating {
            return;
        }
        self.fade_animating = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let mut done = false;
                let alive = this
                    .update(cx, |root, cx| {
                        let mut any_active = false;
                        let keys: Vec<String> = root.fade_targets.keys().cloned().collect();
                        for k in keys {
                            let target = root.fade_targets[&k];
                            let cur = root.fades.get(&k).copied().unwrap_or(0.0);
                            let diff = target - cur;
                            let step = if k == "tb-folder-btn" {
                                0.14
                            } else if k == "rec-pill-exp" || k == "tab-left-fade" {
                                0.18
                            } else if k.starts_with("vtab-exp-")
                                || k == "settings-motion-pos"
                                || k == "settings-vt-rec-prog"
                                || k == "vt-err-prog"
                                || k.starts_with("vt-rem-")
                                || k.starts_with("vt-bind-in-")
                            {
                                0.24
                            } else if k.starts_with("tr-chk-val-") {
                                0.26
                            } else if k == "tr-jump-pill" {
                                0.28
                            } else if k == "home-wk-slide"
                                || k == "home-ev-h"
                                || k == "ep-drawer-w"
                                || k == "ep-modal-fade"
                                || k == "ep-sugg-h"
                                || k == "ep-mday-h"
                                || k == "ep-ad-h"
                                || k == "ep-mday-pos"
                                || k == "ep-date-anim"
                                || k == "ep-blk-op"
                                || k == "ep-blk-start"
                                || k == "ep-blk-end"
                                || k == "ep-pos-x"
                                || k == "ep-pos-y"
                                || k == "ep-active-border"
                                || k == "ep-prev-border"
                                || k == "sm-new-inp-open"
                                || k == "sm-scope-open"
                                || k == "sm-scope-merge-open"
                                || k == "sm-apply-w"
                            {
                                0.24
                            } else {
                                0.44
                            };
                            let eps = if k == "tb-folder-btn"
                                || k == "rec-pill-exp"
                                || k == "tab-left-fade"
                                || k == "tr-jump-pill"
                                || k.starts_with("vtab-exp-")
                                || k.starts_with("tr-chk-val-")
                                || k == "home-wk-slide"
                                || k == "ep-drawer-w"
                                || k == "ep-modal-fade"
                                || k == "ep-mday-pos"
                                || k == "ep-date-anim"
                                || k == "ep-blk-op"
                                || k == "settings-vt-rec-prog"
                                || k == "vt-err-prog"
                                || k.starts_with("vt-rem-")
                                || k.starts_with("vt-bind-in-")
                            {
                                0.01
                            } else if k == "sm-new-inp-open"
                                || k == "sm-scope-open"
                                || k == "sm-scope-merge-open"
                            {
                                0.005
                            } else if k == "home-ev-h"
                                || k == "ep-sugg-h"
                                || k == "ep-mday-h"
                                || k == "ep-ad-h"
                                || k == "ep-blk-start"
                                || k == "ep-blk-end"
                                || k == "ep-pos-x"
                                || k == "ep-pos-y"
                                || k == "sm-apply-w"
                            {
                                0.5
                            } else {
                                0.02
                            };
                            if diff.abs() < eps {
                                if target == 0.0 {
                                    root.fades.remove(&k);
                                    root.fade_targets.remove(&k);
                                    if k.starts_with("vt-rem-") {
                                        root.voice_typing_removing.retain(|r| r.fade_key != k);
                                    } else if k == "vt-err-prog" {
                                        root.voice_typing_shortcut_error = None;
                                    }
                                } else {
                                    root.fades.insert(k.clone(), target);
                                    root.fade_targets.remove(&k);
                                }
                            } else {
                                let mut delta = diff * step;
                                if k == "sm-new-inp-open"
                                    || k == "sm-scope-open"
                                    || k == "sm-scope-merge-open"
                                {
                                    let min_step = 0.008;
                                    if delta.abs() < min_step {
                                        delta = diff.signum() * min_step.min(diff.abs());
                                    }
                                } else if k == "sm-apply-w" {
                                    let min_step = 0.35;
                                    if delta.abs() < min_step {
                                        delta = diff.signum() * min_step.min(diff.abs());
                                    }
                                }
                                root.fades.insert(k.clone(), cur + delta);
                                any_active = true;
                            }
                        }
                        if !any_active {
                            root.fade_animating = false;
                            done = true;
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !alive || done {
                    break;
                }
            }
        })
        .detach();
    }

    fn clear_fades_with_prefix(&mut self, prefix: &str) {
        self.fades.retain(|k, _| !k.starts_with(prefix));
        self.fade_targets.retain(|k, _| !k.starts_with(prefix));
    }

    // ---------- Unified Overlay Stack & Focus-Trap Coordinator ----------

    fn push_overlay(&mut self, kind: OverlayKind, initial_focus: usize) {
        self.overlays.push(kind, initial_focus, self.focus_target);
    }

    fn remove_overlay(&mut self, kind: OverlayKind) {
        if let Some(saved) = self.overlays.remove(kind) {
            self.focus_target = saved;
            self.reset_caret_blink();
        }
    }

    fn remove_overlays_matching(&mut self, predicate: impl FnMut(OverlayKind) -> bool) {
        if let Some(saved) = self.overlays.remove_matching(predicate) {
            self.focus_target = saved;
            self.reset_caret_blink();
        }
    }

    pub fn close_folder_picker(&mut self, cx: &mut Context<Self>) {
        if self.folder_picker_open {
            self.folder_picker_open = false;
            self.remove_overlay(OverlayKind::FolderPicker);
            cx.notify();
        }
    }

    pub fn toggle_folder_picker(&mut self, cx: &mut Context<Self>) {
        if self.folder_picker_open {
            self.close_folder_picker(cx);
        } else {
            self.close_enhanced_menu(cx);
            self.folder_picker_open = true;
            let initial_idx = self.current_folder_picker_index();
            self.push_overlay(OverlayKind::FolderPicker, initial_idx);
            cx.notify();
        }
    }

    pub fn close_enhanced_menu(&mut self, cx: &mut Context<Self>) {
        if self.enhanced_menu_open {
            self.enhanced_menu_open = false;
            self.remove_overlay(OverlayKind::EnhancedMenu);
            self.animate_fade("enh-menu-fade", 0.0, cx);
            cx.notify();
        }
    }

    pub fn toggle_enhanced_menu(&mut self, cx: &mut Context<Self>) {
        if self.enhanced_menu_open {
            self.close_enhanced_menu(cx);
        } else {
            self.close_folder_picker(cx);
            self.enhanced_menu_open = true;
            self.clear_fades_with_prefix("enh-tpl-hov-");
            self.clear_fades_with_prefix("enh-menu-regen");
            let initial_idx = self
                .active_meeting_id
                .and_then(|mid| self.meetings.iter().find(|m| m.id == mid))
                .and_then(|m| NOTE_TEMPLATES.iter().position(|t| t.id == m.template_id))
                .unwrap_or(0);
            self.push_overlay(OverlayKind::EnhancedMenu, initial_idx);
            self.animate_fade("enh-menu-fade", 1.0, cx);
            cx.notify();
        }
    }

    fn folder_picker_targets(&self) -> Vec<(i64, Option<i64>)> {
        let mut items = Vec::new();
        for sp in &self.spaces {
            items.push((sp.id, None));
            for f in self.folders.iter().filter(|f| f.space_id == sp.id) {
                items.push((sp.id, Some(f.id)));
            }
        }
        items
    }

    fn current_folder_picker_index(&self) -> usize {
        let Some(mid) = self.active_meeting_id else {
            return 0;
        };
        let Some(m) = self.meetings.iter().find(|m| m.id == mid) else {
            return 0;
        };
        self.folder_picker_targets()
            .iter()
            .position(|&(sid, fid)| sid == m.space_id && fid == m.folder_id)
            .unwrap_or(0)
    }

    fn speaker_merge_focus_ring(&self) -> Vec<SpeakerMergeControl> {
        let Some(modal) = self.speaker_merge_modal.as_ref() else {
            return Vec::new();
        };
        let mut ring = vec![
            SpeakerMergeControl::Target(SpeakerMergeTarget::NewSpeaker),
            SpeakerMergeControl::Target(SpeakerMergeTarget::Unknown),
        ];
        for sp in &self.speakers {
            ring.push(SpeakerMergeControl::Target(SpeakerMergeTarget::SavedSpeaker(
                sp.id,
            )));
        }
        for g in modal
            .groups
            .iter()
            .filter(|g| g.speaker_id.is_none() && !g.is_unknown)
        {
            ring.push(SpeakerMergeControl::Target(
                SpeakerMergeTarget::TranscriptSpeaker {
                    label: g.label.clone(),
                    color_idx: g.color_idx.unwrap_or(0),
                },
            ));
        }
        if matches!(modal.target, SpeakerMergeTarget::NewSpeaker) {
            ring.push(SpeakerMergeControl::NewSpeakerNameInput);
        }
        ring.push(SpeakerMergeControl::Scope(SpeakerMergeScope::SelectedOnly));
        if modal.can_expand_to_note() {
            ring.push(SpeakerMergeControl::Scope(
                SpeakerMergeScope::AllMatchingInNote,
            ));
        }
        if modal.can_merge_profiles_everywhere() {
            ring.push(SpeakerMergeControl::Scope(
                SpeakerMergeScope::MergeProfilesEverywhere,
            ));
        }
        ring.push(SpeakerMergeControl::CancelButton);
        ring.push(SpeakerMergeControl::ApplyButton);
        ring.push(SpeakerMergeControl::CloseButton);
        ring
    }

    fn current_create_modal_control(&self) -> Option<CreateModalControl> {
        let modal = self.create_modal.as_ref()?;
        let ring = create_modal_focus_ring(modal.kind);
        let idx = self.overlays.focus_index_of(OverlayKind::CreateModal)?;
        ring.get(idx % ring.len()).copied()
    }

    fn current_delete_modal_control(&self) -> Option<DeleteModalControl> {
        let idx = self.overlays.focus_index_of(OverlayKind::DeleteModal)?;
        DELETE_MODAL_RING.get(idx % DELETE_MODAL_RING.len()).copied()
    }

    fn current_speaker_merge_control(&self) -> Option<SpeakerMergeControl> {
        let ring = self.speaker_merge_focus_ring();
        if ring.is_empty() {
            return None;
        }
        let idx = self.overlays.focus_index_of(OverlayKind::SpeakerMergeModal)?;
        ring.get(idx % ring.len()).cloned()
    }

    fn current_settings_modal_control(&self) -> Option<SettingsModalControl> {
        let dict_ids: Vec<i64> = self.dictionary.iter().map(|e| e.id).collect();
        let is_default = (self.ui_scale - 1.0).abs() < 0.01;
        let ring = settings_modal_focus_ring(
            self.settings_tab,
            self.voice_typing_subpage,
            is_default,
            &dict_ids,
        );
        let idx = self.overlays.focus_index_of(OverlayKind::SettingsModal)?;
        ring.get(idx % ring.len()).copied()
    }

    fn current_event_popover_control(&self) -> Option<EventPopoverControl> {
        let modal = self.event_modal.as_ref()?;
        let ring = event_popover_focus_ring(modal.has_time, modal.has_end_time, modal.range_mode);
        let idx = self.overlays.focus_index_of(OverlayKind::EventPopover)?;
        ring.get(idx % ring.len()).copied()
    }

    fn dismiss_top_overlay(&mut self, cx: &mut Context<Self>) {
        let Some(top) = self.overlays.top().copied() else {
            return;
        };
        match top.kind {
            OverlayKind::CreateModalIconPicker => {
                if let Some(modal) = self.create_modal.as_mut() {
                    modal.picker_open = false;
                }
                self.remove_overlay(OverlayKind::CreateModalIconPicker);
                cx.notify();
            }
            OverlayKind::CreateModalSpaceDropdown => {
                if let Some(modal) = self.create_modal.as_mut() {
                    modal.space_dropdown_open = false;
                }
                self.remove_overlay(OverlayKind::CreateModalSpaceDropdown);
                cx.notify();
            }
            OverlayKind::CreateModalTemplateDropdown => {
                if let Some(modal) = self.create_modal.as_mut() {
                    modal.template_dropdown_open = false;
                }
                self.remove_overlay(OverlayKind::CreateModalTemplateDropdown);
                cx.notify();
            }
            OverlayKind::CreateModal => self.close_create_modal(cx),
            OverlayKind::AppMenuSubmenu { .. } => {
                self.active_menu = None;
                self.clear_fades_with_prefix("submenu-");
                self.remove_overlays_matching(|k| matches!(k, OverlayKind::AppMenuSubmenu { .. }));
                cx.notify();
            }
            OverlayKind::AppMenu => self.close_menu(cx),
            OverlayKind::TabContextMenu => self.close_tab_context_menu(cx),
            OverlayKind::SidebarItemMenu => self.close_sidebar_item_menu(cx),
            OverlayKind::EnhancedMenu => self.close_enhanced_menu(cx),
            OverlayKind::FolderPicker => self.close_folder_picker(cx),
            OverlayKind::AudioSettings | OverlayKind::ModelPicker => {
                self.close_transcript_popovers(cx);
            }
            OverlayKind::EventPopover => {
                self.event_edit_stage = 0;
                self.event_edit_block = None;
                self.close_event_modal(cx);
            }
            OverlayKind::DeleteModal => self.close_delete_modal(cx),
            OverlayKind::SpeakerMergeModal => self.close_speaker_merge_modal(cx),
            OverlayKind::SettingsModal => self.close_settings(cx),
        }
    }

    // ---------- Peeklet AppMenu (`dropdown.rs`) ----------

    pub fn toggle_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu_open {
            self.close_menu(cx);
        } else {
            self.close_tab_context_menu(cx);
            self.close_folder_picker(cx);
            self.menu_open = true;
            self.active_menu = None;
            self.hovered_entry = None;
            self.push_overlay(OverlayKind::AppMenu, 0);
            if self.reduced_motion_enabled() {
                self.menu_animation = 1.0;
                cx.notify();
                return;
            }
            self.menu_animation = 0.0;
            cx.notify();
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(12))
                        .await;
                    let mut done = false;
                    let alive = this
                        .update(cx, |root, cx| {
                            if !root.menu_open {
                                done = true;
                                return;
                            }
                            let delta = 1.0 - root.menu_animation;
                            if delta.abs() < 0.01 {
                                root.menu_animation = 1.0;
                                done = true;
                            } else {
                                root.menu_animation += delta * 0.34;
                            }
                            cx.notify();
                        })
                        .is_ok();
                    if !alive || done {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu_open {
            self.menu_open = false;
            self.hovered_entry = None;
            self.remove_overlays_matching(OverlayKind::is_app_menu);
            self.clear_fades_with_prefix("menu-entry-");
            self.clear_fades_with_prefix("submenu-");
            if self.reduced_motion_enabled() {
                self.menu_animation = 0.0;
                self.active_menu = None;
                cx.notify();
                return;
            }
            cx.notify();
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(12))
                        .await;
                    let mut done = false;
                    let alive = this
                        .update(cx, |root, cx| {
                            if root.menu_open {
                                done = true;
                                return;
                            }
                            if root.menu_animation < 0.01 {
                                root.menu_animation = 0.0;
                                root.active_menu = None;
                                done = true;
                            } else {
                                root.menu_animation *= 0.66;
                            }
                            cx.notify();
                        })
                        .is_ok();
                    if !alive || done {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    pub fn set_active_menu(&mut self, idx: Option<usize>, cx: &mut Context<Self>) {
        if self.active_menu != idx {
            self.active_menu = idx;
            self.clear_fades_with_prefix("submenu-");
            self.remove_overlays_matching(|k| matches!(k, OverlayKind::AppMenuSubmenu { .. }));
            if let Some(menu_index) = idx {
                if self.menu_open {
                    self.overlays.set_focus_index(OverlayKind::AppMenu, menu_index);
                    self.push_overlay(OverlayKind::AppMenuSubmenu { menu_index }, 0);
                }
            }
            cx.notify();
        }
    }

    pub fn record_cursor(&mut self, pos: Point<gpui::Pixels>) {
        let now = Instant::now();
        self.cursor_history.push((pos, now));
        if self.cursor_history.len() > 8 {
            self.cursor_history.remove(0);
        }
    }

    pub fn cursor_velocity(&self) -> (f32, f32) {
        if self.cursor_history.len() < 2 {
            return (0.0, 0.0);
        }
        let (p0, t0) = self.cursor_history[0];
        let (p1, t1) = self.cursor_history[self.cursor_history.len() - 1];
        let dt = (t1 - t0).as_secs_f32().max(0.001) * 1000.0;
        ((f32::from(p1.x) - f32::from(p0.x)) / dt, (f32::from(p1.y) - f32::from(p0.y)) / dt)
    }

    // ---------- Peeklet TabBar Methods (Scroll, Drag-Reorder, Pin, Right-Click Menu) ----------

    pub fn left_occupancy(&self) -> f32 {
        (SIDEBAR_WIDTH * self.sidebar_progress).max(TOP_BAR_CONTROL_CLUSTER_WIDTH)
    }

    fn tab_width_of(&self, tab_id: i64) -> f32 {
        self.tab_widths
            .borrow()
            .get(&tab_id)
            .copied()
            .unwrap_or(TAB_FALLBACK_WIDTH)
    }

    pub fn total_tabs_width(&self) -> f32 {
        let map = self.tab_widths.borrow();
        let count = self.tabs.len();
        let overlap = if count > 1 { (count - 1) as f32 } else { 0.0 };
        let strip_pad = (28.0 * 1.15 * self.ui_scale).ceil();
        strip_pad
            + self
                .tabs
                .iter()
                .map(|t| map.get(&t.meeting_id).copied().unwrap_or(TAB_FALLBACK_WIDTH))
                .sum::<f32>()
            - overlap
    }

    fn max_tab_scroll(&self, viewport_w: f32) -> f32 {
        (self.total_tabs_width() - viewport_w).max(0.0)
    }

    fn cancel_tab_scroll_animation(&mut self) {
        self.tab_scroll_animating = false;
        self.tab_scroll_last_frame = None;
    }

    pub fn scroll_tabs(&mut self, delta: f32, viewport_w: f32, cx: &mut Context<Self>) {
        self.tab_scroll_drag = None;
        self.cancel_tab_scroll_animation();
        let max = self.max_tab_scroll(viewport_w);
        let next = (self.tab_scroll_offset + delta).clamp(0.0, max);
        self.tab_scroll_target = next;
        if (next - self.tab_scroll_offset).abs() > 0.01 {
            self.tab_scroll_offset = next;
            cx.notify();
        }
    }

    /// Accumulates a discrete wheel impulse (`ScrollDelta::Lines`) onto `tab_scroll_target`
    /// and drives it through the shared frame-rate-independent tab scroll animation loop.
    pub fn scroll_tabs_animated(
        &mut self,
        delta: f32,
        viewport_w: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tab_scroll_drag = None;
        if !delta.is_finite() || delta.abs() < 0.001 {
            return;
        }
        if self.reduced_motion_enabled() {
            self.scroll_tabs(delta, viewport_w, cx);
            return;
        }
        let max = self.max_tab_scroll(viewport_w);
        let target = next_tab_scroll_target(
            self.tab_scroll_offset,
            self.tab_scroll_target,
            self.tab_scroll_animating,
            delta,
            max,
        );
        self.tab_scroll_target = target;
        self.start_tab_scroll_animation(viewport_w, Some(window), cx);
    }

    pub fn begin_tab_scroll(&mut self, x: f32) {
        self.cancel_tab_scroll_animation();
        self.tab_scroll_target = self.tab_scroll_offset;
        self.tab_scroll_drag = Some((x, self.tab_scroll_offset));
    }

    /// Advances the tab-strip scroll animation by one frame (`dt` seconds).
    /// Returns `true` while the animation remains active and needs another frame.
    fn step_tab_scroll_frame(&mut self, dt: f32, cx: &mut Context<Self>) -> bool {
        if !self.tab_scroll_animating {
            return false;
        }
        let measured_vp_w = self.tab_viewport_width.get();
        let live_vp_w = if measured_vp_w > 1.0 {
            measured_vp_w
        } else {
            self.tab_scroll_fallback_vp_w
        };
        let max_scroll = self.max_tab_scroll(live_vp_w);
        let (next_offset, clamped_target, finished) = step_tab_scroll_animation(
            self.tab_scroll_offset,
            self.tab_scroll_target,
            max_scroll,
            dt,
        );
        self.tab_scroll_target = clamped_target;
        self.tab_scroll_offset = next_offset;
        if finished {
            self.cancel_tab_scroll_animation();
        }
        cx.notify();
        !finished
    }

    fn schedule_tab_scroll_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tab_scroll_animating || self.tab_scroll_frame_scheduled {
            return;
        }
        self.tab_scroll_frame_scheduled = true;
        if self.tab_scroll_last_frame.is_none() {
            self.tab_scroll_last_frame = Some(Instant::now());
        }
        cx.on_next_frame(window, |this, window, cx| {
            this.tab_scroll_frame_scheduled = false;
            if !this.tab_scroll_animating {
                return;
            }
            let now = Instant::now();
            let dt = this
                .tab_scroll_last_frame
                .replace(now)
                .map(|last| now.saturating_duration_since(last).as_secs_f32())
                .unwrap_or(1.0 / 60.0)
                .clamp(0.0, SCROLL_ANIM_MAX_DT);
            if this.step_tab_scroll_frame(dt, cx) {
                this.schedule_tab_scroll_frame(window, cx);
            }
        });
    }

    /// Starts (or continues) the shared frame-rate-independent tab-strip scroll animation
    /// toward `self.tab_scroll_target`, clamping against the live `max_tab_scroll` on each frame.
    fn start_tab_scroll_animation(
        &mut self,
        fallback_vp_w: f32,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.tab_scroll_fallback_vp_w = fallback_vp_w;
        let measured_vp_w = self.tab_viewport_width.get();
        let live_vp_w = if measured_vp_w > 1.0 {
            measured_vp_w
        } else {
            fallback_vp_w
        };
        let max_scroll = self.max_tab_scroll(live_vp_w);
        self.tab_scroll_target = self.tab_scroll_target.clamp(0.0, max_scroll);
        if self.reduced_motion_enabled()
            || (self.tab_scroll_offset - self.tab_scroll_target).abs() < 0.5
        {
            let changed = (self.tab_scroll_offset - self.tab_scroll_target).abs() > 0.01;
            self.tab_scroll_offset = self.tab_scroll_target;
            self.cancel_tab_scroll_animation();
            if changed {
                cx.notify();
            }
            return;
        }
        if !self.tab_scroll_animating {
            self.tab_scroll_animating = true;
            self.tab_scroll_last_frame = Some(Instant::now());
        }
        if let Some(window) = window {
            self.schedule_tab_scroll_frame(window, cx);
        } else {
            cx.notify();
        }
    }

    /// Smoothly animates `tab_scroll_offset` so `tab_id` (if unpinned) lands centered
    /// within the visible unpinned portion of `#tab-viewport`, clamped to `[0, max_scroll]`.
    fn animate_center_tab(&mut self, tab_id: i64, cx: &mut Context<Self>) {
        let Some(idx) = self.tabs.iter().position(|t| t.meeting_id == tab_id) else {
            return;
        };
        if self.tabs[idx].pinned {
            return;
        }
        let vp_w = self.tab_viewport_width.get();
        if vp_w <= 1.0 {
            return;
        }
        let map = self.tab_widths.borrow();
        let mut pinned_w = 0.0_f32;
        let mut unpinned_left = 0.0_f32;
        for (i, t) in self.tabs.iter().enumerate() {
            let w = map.get(&t.meeting_id).copied().unwrap_or(TAB_FALLBACK_WIDTH);
            if t.pinned {
                pinned_w += w;
            } else if i < idx {
                unpinned_left += w;
            }
        }
        let tab_w = map.get(&tab_id).copied().unwrap_or(TAB_FALLBACK_WIDTH);
        drop(map);

        let visible_unpinned_w = (vp_w - pinned_w).max(80.0);
        let tab_center = unpinned_left + tab_w * 0.5;
        let max_scroll = self.max_tab_scroll(vp_w);
        self.tab_scroll_target = (tab_center - visible_unpinned_w * 0.5).clamp(0.0, max_scroll);
        self.start_tab_scroll_animation(vp_w, None, cx);
    }

    pub fn update_tab_scroll(&mut self, x: f32, viewport_w: f32, cx: &mut Context<Self>) {
        let Some((start_x, start_offset)) = self.tab_scroll_drag else {
            return;
        };
        let max = self.max_tab_scroll(viewport_w);
        let next = (start_offset + start_x - x).clamp(0.0, max);
        self.tab_scroll_offset = next;
        self.tab_scroll_target = next;
        cx.notify();
    }

    pub fn end_tab_scroll(&mut self, cx: &mut Context<Self>) {
        if self.tab_scroll_drag.take().is_some() {
            cx.notify();
        }
    }

    pub fn set_hovered_tab(&mut self, id: Option<i64>, cx: &mut Context<Self>) {
        if self.hovered_tab != id {
            self.hovered_tab = id;
            cx.notify();
        }
    }

    pub fn clear_hovered_tab(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.hovered_tab == Some(id) {
            self.hovered_tab = None;
            cx.notify();
        }
    }

    /// If `leaving_mid` is a freshly created note with zero edits (no title, no notes,
    /// no enhanced notes, no transcript, not currently recording), delete it and remove its tab.
    fn cleanup_untouched_meeting(&mut self, leaving_mid: i64) -> bool {
        if self.untouched_new_meeting_id != Some(leaving_mid) {
            return false;
        }
        self.untouched_new_meeting_id = None;
        if self.recording_meeting_id == Some(leaving_mid) {
            return false;
        }
        if self.pending_saves.has_pending_for(leaving_mid) {
            self.flush_pending_saves();
        }
        let is_empty = self
            .meetings
            .iter()
            .find(|m| m.id == leaving_mid)
            .is_some_and(|m| {
                m.title.trim().is_empty()
                    && m.raw_notes.trim().is_empty()
                    && m.enhanced_notes.trim().is_empty()
                    && self.store.segments_for_meeting(leaving_mid).is_empty()
            });
        if !is_empty {
            return false;
        }
        self.pending_saves.clear_for(leaving_mid);
        self.store.delete_meeting(leaving_mid);
        self.meetings.retain(|m| m.id != leaving_mid);
        self.mark_home_events_dirty();
        if let Some(pos) = self.tabs.iter().position(|t| t.meeting_id == leaving_mid) {
            self.tabs.remove(pos);
            if self.tabs.is_empty() {
                self.active_tab = 0;
            } else if self.active_tab >= self.tabs.len() {
                self.active_tab = self.tabs.len() - 1;
            } else if pos < self.active_tab {
                self.active_tab -= 1;
            }
            self.persist_tabs();
        }
        true
    }

    pub fn activate_tab(&mut self, tab_id: i64, cx: &mut Context<Self>) {
        let prev_mid = if self.active_page.is_none() {
            self.tabs.get(self.active_tab).map(|t| t.meeting_id)
        } else {
            None
        };
        if prev_mid != Some(tab_id) {
            if let Some(pmid) = prev_mid {
                self.cleanup_untouched_meeting(pmid);
            }
        }
        if let Some(idx) = self.tabs.iter().position(|t| t.meeting_id == tab_id) {
            self.active_tab = idx;
            self.set_active_page(None);
            self.close_menu(cx);
            self.icon_picker_open = false;
            self.sync_active_meeting();
            self.animate_center_tab(tab_id, cx);
            cx.notify();
        }
    }

    pub fn begin_tab_reorder(&mut self, tab_id: i64, x: f32, cx: &mut Context<Self>) {
        self.tab_reorder = Some(TabReorderDrag {
            tab_id,
            origin_x: x,
            offset_x: 0.0,
            active: false,
        });
        cx.notify();
    }

    pub fn update_tab_reorder(&mut self, x: f32, cx: &mut Context<Self>) {
        let Some(mut drag) = self.tab_reorder else {
            return;
        };
        let dx = x - drag.origin_x;
        if !drag.active {
            if dx.abs() < 6.0 {
                return;
            }
            drag.active = true;
        }
        drag.offset_x = dx;

        let Some(mut idx) = self.tabs.iter().position(|t| t.meeting_id == drag.tab_id) else {
            self.tab_reorder = None;
            return;
        };
        let dragged_pinned = self.tabs[idx].pinned;
        let dragged_w = self.tab_width_of(drag.tab_id);
        let mut swapped = false;

        while idx + 1 < self.tabs.len() {
            if self.tabs[idx + 1].pinned != dragged_pinned {
                break;
            }
            let neighbor_id = self.tabs[idx + 1].meeting_id;
            let neighbor_w = self.tab_width_of(neighbor_id);
            if drag.offset_x <= neighbor_w * 0.5 {
                break;
            }
            self.tabs.swap(idx, idx + 1);
            if self.active_tab == idx {
                self.active_tab = idx + 1;
            } else if self.active_tab == idx + 1 {
                self.active_tab = idx;
            }
            *self.tab_slide_offsets.entry(neighbor_id).or_insert(0.0) += dragged_w;
            drag.origin_x += neighbor_w;
            drag.offset_x -= neighbor_w;
            idx += 1;
            swapped = true;
        }
        while idx > 0 {
            if self.tabs[idx - 1].pinned != dragged_pinned {
                break;
            }
            let neighbor_id = self.tabs[idx - 1].meeting_id;
            let neighbor_w = self.tab_width_of(neighbor_id);
            if drag.offset_x >= -neighbor_w * 0.5 {
                break;
            }
            self.tabs.swap(idx, idx - 1);
            if self.active_tab == idx {
                self.active_tab = idx - 1;
            } else if self.active_tab == idx - 1 {
                self.active_tab = idx;
            }
            *self.tab_slide_offsets.entry(neighbor_id).or_insert(0.0) -= dragged_w;
            drag.origin_x -= neighbor_w;
            drag.offset_x += neighbor_w;
            idx -= 1;
            swapped = true;
        }
        self.tab_reorder = Some(drag);
        if swapped {
            self.persist_tabs();
            self.animate_tab_slides(cx);
        }
        cx.notify();
    }

    pub fn end_tab_reorder(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.tab_reorder.take() {
            if !drag.active {
                self.activate_tab(drag.tab_id, cx);
            } else if drag.offset_x.abs() > 0.5 {
                *self.tab_slide_offsets.entry(drag.tab_id).or_insert(0.0) += drag.offset_x;
                self.animate_tab_slides(cx);
            }
            cx.notify();
        }
    }

    fn animate_tab_slides(&mut self, cx: &mut Context<Self>) {
        if self.reduced_motion_enabled() {
            self.tab_slide_offsets.clear();
            self.tab_slide_animating = false;
            cx.notify();
            return;
        }
        if self.tab_slide_animating {
            return;
        }
        self.tab_slide_animating = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let mut done = false;
                let alive = this
                    .update(cx, |root, cx| {
                        root.tab_slide_offsets.retain(|_, v| {
                            *v *= 0.70;
                            v.abs() >= 0.4
                        });
                        if root.tab_slide_offsets.is_empty() {
                            root.tab_slide_animating = false;
                            done = true;
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !alive || done {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn toggle_pin_tab(&mut self, tab_id: i64, cx: &mut Context<Self>) {
        let Some(idx) = self.tabs.iter().position(|t| t.meeting_id == tab_id) else {
            return;
        };
        let active_id = self.tabs.get(self.active_tab).map(|t| t.meeting_id);
        let mut tab = self.tabs.remove(idx);
        tab.pinned = !tab.pinned;
        let pinned_count = self.tabs.iter().filter(|t| t.pinned).count();
        self.tabs.insert(pinned_count, tab);
        if let Some(aid) = active_id {
            if let Some(new_active) = self.tabs.iter().position(|t| t.meeting_id == aid) {
                self.active_tab = new_active;
            }
        }
        self.persist_tabs();
        cx.notify();
    }

    pub fn close_tab_by_id(&mut self, tab_id: i64, cx: &mut Context<Self>) {
        if self.cleanup_untouched_meeting(tab_id) {
            if self.tabs.is_empty() {
                self.set_active_page(Some(TabTarget::Home));
            }
            self.sync_active_meeting();
            cx.notify();
            return;
        }
        if self.active_meeting_id == Some(tab_id) {
            self.flush_pending_saves();
        }
        if let Some(m) = self.meetings.iter_mut().find(|m| m.id == tab_id && m.title.trim().is_empty()) {
            m.title = "Untitled meeting".into();
            self.store.update_meeting_title(tab_id, "Untitled meeting");
            self.pending_saves.clear_title_for(tab_id);
            self.mark_home_events_dirty();
            if self.recording_meeting_id == Some(tab_id) {
                self.sync_tray_recording_state();
            }
        }
        if let Some(idx) = self.tabs.iter().position(|t| t.meeting_id == tab_id) {
            self.tabs.remove(idx);
            if self.tabs.is_empty() {
                self.active_tab = 0;
                self.set_active_page(Some(TabTarget::Home));
            } else if self.active_tab >= self.tabs.len() {
                self.active_tab = self.tabs.len() - 1;
            }
            self.persist_tabs();
            self.sync_active_meeting();
            cx.notify();
        }
    }

    pub fn close_other_tabs(&mut self, keep_id: i64, cx: &mut Context<Self>) {
        self.tabs.retain(|t| t.meeting_id == keep_id || t.pinned);
        if let Some(pos) = self.tabs.iter().position(|t| t.meeting_id == keep_id) {
            self.active_tab = pos;
            self.set_active_page(None);
        }
        self.persist_tabs();
        self.sync_active_meeting();
        if self.transcript_expanded {
            self.schedule_transcript_scroll_bottom(cx);
        }
        cx.notify();
    }

    pub fn close_active_tab(&mut self, cx: &mut Context<Self>) {
        if self.active_page.is_none() {
            if let Some(tab) = self.tabs.get(self.active_tab) {
                let id = tab.meeting_id;
                self.close_tab_by_id(id, cx);
            }
        }
    }

    pub fn open_tab_context_menu(&mut self, tab_id: i64, x: f32, y: f32, cx: &mut Context<Self>) {
        self.close_menu(cx);
        self.clear_fades_with_prefix("ctx-item-");
        self.tab_context_menu = Some((tab_id, x, y));
        self.push_overlay(OverlayKind::TabContextMenu, 0);
        if self.reduced_motion_enabled() {
            self.tab_context_menu_progress = 1.0;
            cx.notify();
            return;
        }
        self.tab_context_menu_progress = 0.0;
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let mut done = false;
                let alive = this
                    .update(cx, |root, cx| {
                        if root.tab_context_menu.is_none() {
                            done = true;
                            return;
                        }
                        let delta = 1.0 - root.tab_context_menu_progress;
                        if delta.abs() < 0.01 {
                            root.tab_context_menu_progress = 1.0;
                            done = true;
                        } else {
                            root.tab_context_menu_progress += delta * 0.34;
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !alive || done {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn close_tab_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.tab_context_menu.is_some() {
            self.tab_context_menu = None;
            self.remove_overlay(OverlayKind::TabContextMenu);
            self.clear_fades_with_prefix("ctx-item-");
            cx.notify();
        }
    }

    // ---------- Global Actions ----------

    pub fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        theme::toggle(cx);
        let mode_str = match theme::mode(cx) {
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        };
        self.store.set("theme.mode", mode_str);
        cx.notify();
    }

    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
        self.store
            .set("ui.sidebar_open", if self.sidebar_open { "true" } else { "false" });
        let target = if self.sidebar_open { 1.0 } else { 0.0 };
        self.animate_sidebar(target, cx);
    }

    fn animate_sidebar(&mut self, target: f32, cx: &mut Context<Self>) {
        self.sidebar_target = target;
        if self.reduced_motion_enabled() || (self.sidebar_progress - target).abs() < 0.001 {
            self.sidebar_progress = target;
            self.sidebar_animating = false;
            cx.notify();
            return;
        }
        if self.sidebar_animating {
            cx.notify();
            return;
        }
        self.sidebar_animating = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let mut done = false;
                let alive = this
                    .update(cx, |root, cx| {
                        let delta = root.sidebar_target - root.sidebar_progress;
                        if delta.abs() < 0.005 {
                            root.sidebar_progress = root.sidebar_target;
                            root.sidebar_animating = false;
                            done = true;
                        } else {
                            root.sidebar_progress += delta * 0.28;
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !alive || done {
                    break;
                }
            }
        })
        .detach();
    }

    // ---------- Peeklet Delayed + Fade-In Tooltip System ----------

    pub fn set_toolbar_tooltip_hover(
        &mut self,
        id: Option<impl Into<String>>,
        cx: &mut Context<Self>,
    ) {
        let id = id.map(Into::into);
        if let Some(target_id) = id {
            if self.toolbar_tooltip_suppressed.as_deref() == Some(target_id.as_str())
                || self.toolbar_tooltip_hover.as_deref() == Some(target_id.as_str())
            {
                return;
            }
            self.toolbar_tooltip_suppressed = None;
            self.toolbar_tooltip_hover = Some(target_id.clone());
            self.toolbar_tooltip_gen = self.toolbar_tooltip_gen.wrapping_add(1);
            self.toolbar_tooltip_cool_gen = self.toolbar_tooltip_cool_gen.wrapping_add(1);
            let epoch = self.toolbar_tooltip_gen;

            if self.toolbar_tooltip_warm {
                self.toolbar_tooltip_display = Some(target_id.clone());
                self.toolbar_tooltip_visible = Some(target_id);
                self.toolbar_tooltip_progress = 1.0;
                self.toolbar_tooltip_animating = false;
                cx.notify();
                return;
            }

            if self.toolbar_tooltip_visible.is_some() {
                self.toolbar_tooltip_visible = None;
                self.animate_toolbar_tooltip(cx);
            }

            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(650))
                    .await;
                let _ = this.update(cx, |root, cx| {
                    if root.toolbar_tooltip_gen == epoch
                        && root.toolbar_tooltip_hover.as_deref() == Some(target_id.as_str())
                        && root.toolbar_tooltip_suppressed.as_deref() != Some(target_id.as_str())
                    {
                        root.toolbar_tooltip_warm = true;
                        if root.toolbar_tooltip_display.as_deref() != Some(target_id.as_str()) {
                            root.toolbar_tooltip_display = Some(target_id.clone());
                            root.toolbar_tooltip_progress = 0.0;
                        }
                        root.toolbar_tooltip_visible = Some(target_id);
                        root.animate_toolbar_tooltip(cx);
                    }
                });
            })
            .detach();
        } else {
            self.toolbar_tooltip_suppressed = None;
            if self.toolbar_tooltip_hover.is_none() {
                return;
            }
            self.toolbar_tooltip_hover = None;
            self.toolbar_tooltip_gen = self.toolbar_tooltip_gen.wrapping_add(1);
            if self.toolbar_tooltip_visible.is_some() {
                self.toolbar_tooltip_visible = None;
                self.animate_toolbar_tooltip(cx);
            }
            if self.toolbar_tooltip_warm {
                self.toolbar_tooltip_cool_gen = self.toolbar_tooltip_cool_gen.wrapping_add(1);
                let cool_epoch = self.toolbar_tooltip_cool_gen;
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    let _ = this.update(cx, |root, _| {
                        if root.toolbar_tooltip_cool_gen == cool_epoch
                            && root.toolbar_tooltip_hover.is_none()
                        {
                            root.toolbar_tooltip_warm = false;
                        }
                    });
                })
                .detach();
            }
        }
    }

    pub fn clear_toolbar_tooltip_hover(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.toolbar_tooltip_suppressed.as_deref() == Some(id) {
            self.toolbar_tooltip_suppressed = None;
        }
        if self.toolbar_tooltip_hover.as_deref() == Some(id) {
            self.set_toolbar_tooltip_hover(None::<String>, cx);
        }
    }

    pub fn dismiss_toolbar_tooltip(&mut self, id: &str, cx: &mut Context<Self>) {
        self.toolbar_tooltip_hover = None;
        self.toolbar_tooltip_suppressed = Some(id.to_string());
        self.toolbar_tooltip_warm = false;
        self.toolbar_tooltip_gen = self.toolbar_tooltip_gen.wrapping_add(1);
        self.toolbar_tooltip_cool_gen = self.toolbar_tooltip_cool_gen.wrapping_add(1);
        self.toolbar_tooltip_visible = None;
        self.toolbar_tooltip_display = None;
        self.toolbar_tooltip_progress = 0.0;
        self.toolbar_tooltip_animating = false;
        cx.notify();
    }

    fn animate_toolbar_tooltip(&mut self, cx: &mut Context<Self>) {
        if self.reduced_motion_enabled() {
            let target = if self.toolbar_tooltip_visible.is_some() {
                1.0
            } else {
                0.0
            };
            self.toolbar_tooltip_progress = target;
            if target == 0.0 {
                self.toolbar_tooltip_display = None;
            }
            self.toolbar_tooltip_animating = false;
            cx.notify();
            return;
        }
        if self.toolbar_tooltip_animating {
            return;
        }
        self.toolbar_tooltip_animating = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let mut done = false;
                let alive = this
                    .update(cx, |root, cx| {
                        let target = if root.toolbar_tooltip_visible.is_some() {
                            1.0
                        } else {
                            0.0
                        };
                        let delta = target - root.toolbar_tooltip_progress;
                        if delta.abs() < 0.015 {
                            root.toolbar_tooltip_progress = target;
                            if target == 0.0 {
                                root.toolbar_tooltip_display = None;
                            }
                            root.toolbar_tooltip_animating = false;
                            done = true;
                        } else {
                            root.toolbar_tooltip_progress += delta * 0.32;
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !alive || done {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_modal_open {
            self.close_settings(cx);
        } else {
            self.close_menu(cx);
            self.settings_modal_open = true;
            let initial_focus = match self.settings_tab {
                SettingsTab::Appearance => 0,
                SettingsTab::Dictionary => 4, // DictTermInput
                SettingsTab::VoiceTyping => 2, // NavVoiceTyping
                SettingsTab::Calendar => 3, // NavCalendar
                SettingsTab::Billing => 4,  // NavBilling
                SettingsTab::Updates => 5,  // NavUpdates
            };
            self.push_overlay(OverlayKind::SettingsModal, initial_focus);
            cx.notify();
        }
    }

    pub fn close_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_modal_open {
            self.settings_modal_open = false;
            self.voice_typing_recording = None;
            self.voice_typing_recording_last = None;
            self.voice_typing_recording_keys.clear();
            voice_typing_os::set_hook_paused_for_recording(false);
            self.voice_typing_removing.clear();
            self.voice_typing_shortcut_error = None;
            self.voice_typing_subpage = VoiceTypingSubpage::Main;
            self.voice_typing_lang_picker_open = false;
            self.voice_typing_mic_picker_open = false;
            self.fades.remove("settings-vt-rec-prog");
            self.fade_targets.remove("settings-vt-rec-prog");
            self.fades.remove("vt-err-prog");
            self.fade_targets.remove("vt-err-prog");
            self.clear_fades_with_prefix("vt-hov-");
            self.clear_fades_with_prefix("vt-rem-");
            self.clear_fades_with_prefix("vt-bind-in-");
            self.cancel_scroll_animation(SmoothScrollId::SettingsDictList);
            self.cancel_scroll_animation(SmoothScrollId::SettingsAppearance);
            self.cancel_scroll_animation(SmoothScrollId::SettingsDictPanel);
            self.cancel_scroll_animation(SmoothScrollId::SettingsVoiceTyping);
            self.cancel_scroll_animation(SmoothScrollId::SettingsCalendar);
            self.cancel_scroll_animation(SmoothScrollId::SettingsVtLangDropdown);
            self.cancel_scroll_animation(SmoothScrollId::SettingsVtMicDropdown);
            self.remove_overlay(OverlayKind::SettingsModal);
            cx.notify();
        }
    }

    pub fn set_settings_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        if self.settings_tab == SettingsTab::Appearance && tab != SettingsTab::Appearance {
            self.cancel_scroll_animation(SmoothScrollId::SettingsAppearance);
        }
        if self.settings_tab == SettingsTab::Dictionary && tab != SettingsTab::Dictionary {
            self.cancel_scroll_animation(SmoothScrollId::SettingsDictList);
            self.cancel_scroll_animation(SmoothScrollId::SettingsDictPanel);
        }
        if self.settings_tab == SettingsTab::VoiceTyping && tab != SettingsTab::VoiceTyping {
            self.cancel_scroll_animation(SmoothScrollId::SettingsVoiceTyping);
            self.cancel_scroll_animation(SmoothScrollId::SettingsCalendar);
            self.cancel_scroll_animation(SmoothScrollId::SettingsVtLangDropdown);
            self.cancel_scroll_animation(SmoothScrollId::SettingsVtMicDropdown);
            self.voice_typing_recording = None;
            self.voice_typing_recording_last = None;
            self.voice_typing_recording_keys.clear();
            voice_typing_os::set_hook_paused_for_recording(false);
            self.voice_typing_removing.clear();
            self.voice_typing_shortcut_error = None;
            self.voice_typing_subpage = VoiceTypingSubpage::Main;
            self.voice_typing_lang_picker_open = false;
            self.voice_typing_mic_picker_open = false;
            self.fades.remove("settings-vt-rec-prog");
            self.fade_targets.remove("settings-vt-rec-prog");
            self.fades.remove("vt-err-prog");
            self.fade_targets.remove("vt-err-prog");
            self.clear_fades_with_prefix("vt-hov-");
            self.clear_fades_with_prefix("vt-rem-");
            self.clear_fades_with_prefix("vt-bind-in-");
        }
        if self.settings_tab == SettingsTab::Calendar && tab != SettingsTab::Calendar {
            self.cancel_scroll_animation(SmoothScrollId::SettingsCalendar);
            self.cal_feed_focus = CalFeedField::None;
        }
        self.settings_tab = tab;
        if tab == SettingsTab::Dictionary {
            self.dict_focus_field = DictField::Term;
            self.overlays.set_focus_index(OverlayKind::SettingsModal, 4);
            self.reset_caret_blink();
        } else if tab == SettingsTab::Calendar {
            self.cal_feed_focus = CalFeedField::Url;
            self.overlays.set_focus_index(OverlayKind::SettingsModal, 3);
            self.reset_caret_blink();
        } else if tab == SettingsTab::VoiceTyping {
            self.clear_fades_with_prefix("vt-hov-");
            self.voice_typing_lang_picker_open = false;
            self.voice_typing_mic_picker_open = false;
            self.refresh_audio_devices(cx);
            self.overlays.set_focus_index(OverlayKind::SettingsModal, 2);
        } else {
            self.overlays.set_focus_index(OverlayKind::SettingsModal, 0);
        }
        cx.notify();
    }

    pub fn set_voice_typing_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.voice_typing_enabled != enabled {
            let from = if self.voice_typing_enabled { 1.0 } else { 0.0 };
            let to = if enabled { 1.0 } else { 0.0 };
            self.fades
                .entry("settings-vt-enable-pos".to_string())
                .or_insert(from);
            self.animate_fade("settings-vt-enable-pos", to, cx);
            self.voice_typing_enabled = enabled;
            self.store
                .set("voice_typing.enabled", if enabled { "1" } else { "0" });
            voice_typing_os::set_hook_enabled(enabled);
            if enabled {
                self.voice_typing_asr.preinit_backends();
            } else {
                self.cancel_voice_typing_dictation(cx);
                self.voice_typing_asr.unload();
            }
            cx.notify();
        }
    }

    pub fn set_voice_typing_subpage(
        &mut self,
        subpage: VoiceTypingSubpage,
        cx: &mut Context<Self>,
    ) {
        self.voice_typing_recording = None;
        self.voice_typing_recording_last = None;
        self.voice_typing_recording_keys.clear();
        voice_typing_os::set_hook_paused_for_recording(false);
        self.voice_typing_removing.clear();
        self.voice_typing_shortcut_error = None;
        self.fades.remove("settings-vt-rec-prog");
        self.fade_targets.remove("settings-vt-rec-prog");
        self.fades.remove("vt-err-prog");
        self.fade_targets.remove("vt-err-prog");
        self.clear_fades_with_prefix("vt-hov-");
        self.clear_fades_with_prefix("vt-rem-");
        self.clear_fades_with_prefix("vt-bind-in-");
        self.cancel_scroll_animation(SmoothScrollId::SettingsVoiceTyping);
        self.settings_voice_typing_scroll
            .set_offset(point(px(0.), px(0.)));
        self.voice_typing_subpage = subpage;
        self.voice_typing_lang_picker_open = false;
        self.voice_typing_mic_picker_open = false;
        if subpage == VoiceTypingSubpage::Replacements {
            self.rep_focus_field = RepField::Trigger;
            self.overlays.set_focus_index(OverlayKind::SettingsModal, 4);
            self.reset_caret_blink();
        } else {
            self.overlays.set_focus_index(OverlayKind::SettingsModal, 3);
        }
        cx.notify();
    }

    pub fn toggle_voice_typing_lang_picker(&mut self, cx: &mut Context<Self>) {
        self.voice_typing_lang_picker_open = !self.voice_typing_lang_picker_open;
        self.fades.entry("vt-lang-dd-op".to_string()).or_insert(0.0);
        self.animate_fade(
            "vt-lang-dd-op",
            if self.voice_typing_lang_picker_open {
                1.0
            } else {
                0.0
            },
            cx,
        );
        if self.voice_typing_lang_picker_open && self.voice_typing_mic_picker_open {
            self.voice_typing_mic_picker_open = false;
            self.animate_fade("vt-mic-dd-op", 0.0, cx);
        }
        cx.notify();
    }

    pub fn add_voice_typing_language(&mut self, lang: String, cx: &mut Context<Self>) {
        let trimmed = lang.trim().to_string();
        if !trimmed.is_empty() && !self.voice_typing_languages.iter().any(|l| l == &trimmed) {
            self.voice_typing_languages.push(trimmed);
            let encoded =
                crate::voice_typing::encode_voice_typing_languages(&self.voice_typing_languages);
            self.store.set("voice_typing.languages", &encoded);
        }
        self.voice_typing_lang_picker_open = false;
        self.animate_fade("vt-lang-dd-op", 0.0, cx);
        cx.notify();
    }

    pub fn remove_voice_typing_language(&mut self, lang: &str, cx: &mut Context<Self>) {
        if self.voice_typing_languages.len() <= 1 {
            return;
        }
        self.voice_typing_languages.retain(|l| l != lang);
        if self.voice_typing_languages.is_empty() {
            self.voice_typing_languages.push("English".to_string());
        }
        let encoded =
            crate::voice_typing::encode_voice_typing_languages(&self.voice_typing_languages);
        self.store.set("voice_typing.languages", &encoded);
        cx.notify();
    }

    pub fn toggle_voice_typing_mic_picker(&mut self, cx: &mut Context<Self>) {
        self.voice_typing_mic_picker_open = !self.voice_typing_mic_picker_open;
        self.fades.entry("vt-mic-dd-op".to_string()).or_insert(0.0);
        self.animate_fade(
            "vt-mic-dd-op",
            if self.voice_typing_mic_picker_open {
                1.0
            } else {
                0.0
            },
            cx,
        );
        if self.voice_typing_mic_picker_open {
            if self.voice_typing_lang_picker_open {
                self.voice_typing_lang_picker_open = false;
                self.animate_fade("vt-lang-dd-op", 0.0, cx);
            }
            self.refresh_audio_devices(cx);
        }
        cx.notify();
    }

    pub fn set_voice_typing_mic(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        self.store
            .set("voice_typing.mic", name.as_deref().unwrap_or(""));
        self.voice_typing_mic = name;
        self.voice_typing_mic_picker_open = false;
        self.animate_fade("vt-mic-dd-op", 0.0, cx);
        cx.notify();
    }

    pub fn close_voice_typing_pickers(&mut self, cx: &mut Context<Self>) {
        if self.voice_typing_lang_picker_open || self.voice_typing_mic_picker_open {
            self.voice_typing_lang_picker_open = false;
            self.voice_typing_mic_picker_open = false;
            self.cancel_scroll_animation(SmoothScrollId::SettingsVtLangDropdown);
            self.cancel_scroll_animation(SmoothScrollId::SettingsVtMicDropdown);
            self.animate_fade("vt-lang-dd-op", 0.0, cx);
            self.animate_fade("vt-mic-dd-op", 0.0, cx);
            cx.notify();
        }
    }

    pub fn rep_field_mouse_down(
        &mut self,
        field: RepField,
        abs_x: f32,
        clicks: usize,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.rep_focus_field = field;
        self.overlays.set_keyboard_focus_visible(false);
        let idx = match field {
            RepField::Trigger => 4,
            RepField::Value => 5,
        };
        self.overlays.set_focus_index(OverlayKind::SettingsModal, idx);
        let state = match field {
            RepField::Trigger => &mut self.rep_trigger_input,
            RepField::Value => &mut self.rep_value_input,
        };
        state.handle_mouse_down(window, abs_x, 12.5, clicks, shift);
        self.reset_caret_blink();
        cx.notify();
    }

    pub fn rep_field_mouse_move(
        &mut self,
        field: RepField,
        abs_x: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = match field {
            RepField::Trigger => &mut self.rep_trigger_input,
            RepField::Value => &mut self.rep_value_input,
        };
        if state.handle_mouse_move(window, abs_x, 12.5) {
            self.reset_caret_blink();
            cx.notify();
        }
    }

    pub fn submit_voice_typing_replacement(&mut self, cx: &mut Context<Self>) {
        let trigger = self.rep_trigger_input.as_str().trim().to_string();
        let value = self.rep_value_input.as_str().trim().to_string();
        if trigger.is_empty() || value.is_empty() {
            return;
        }
        let entry = self.store.add_voice_typing_replacement(&trigger, &value);
        self.voice_typing_replacements.insert(0, entry);
        self.rep_trigger_input.clear();
        self.rep_value_input.clear();
        self.rep_focus_field = RepField::Trigger;
        self.overlays.set_focus_index(OverlayKind::SettingsModal, 4);
        self.reset_caret_blink();
        cx.notify();
    }

    pub fn delete_voice_typing_replacement(&mut self, id: i64, cx: &mut Context<Self>) {
        self.store.delete_voice_typing_replacement(id);
        self.voice_typing_replacements.retain(|r| r.id != id);
        self.clear_fades_with_prefix("vt-hov-rep-del-");
        cx.notify();
    }

    pub fn is_recording_voice_typing_shortcut(&self) -> bool {
        self.settings_modal_open && self.voice_typing_recording.is_some()
    }

    pub fn dismiss_voice_typing_shortcut_error(&mut self, cx: &mut Context<Self>) {
        if self.voice_typing_shortcut_error.is_some() {
            self.clear_fades_with_prefix("vt-hov-err");
            if self.reduced_motion_enabled() {
                self.voice_typing_shortcut_error = None;
                self.fades.remove("vt-err-prog");
                self.fade_targets.remove("vt-err-prog");
                cx.notify();
            } else {
                self.animate_fade("vt-err-prog", 0.0, cx);
            }
        }
    }

    fn show_voice_typing_shortcut_error(&mut self, msg: String, cx: &mut Context<Self>) {
        let already_visible = self.voice_typing_shortcut_error.is_some()
            && self.fades.get("vt-err-prog").copied().unwrap_or(0.0) > 0.5;
        self.voice_typing_shortcut_error = Some(msg);
        if !already_visible {
            self.fades.insert("vt-err-prog".to_string(), 0.0);
        }
        self.animate_fade("vt-err-prog", 1.0, cx);
        cx.notify();
    }

    pub fn start_voice_typing_shortcut_recording(
        &mut self,
        action: VoiceTypingAction,
        slot: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        self.clear_fades_with_prefix("vt-hov-");
        self.dismiss_voice_typing_shortcut_error(cx);
        self.voice_typing_recording = Some((action, slot));
        self.voice_typing_recording_last = Some((action, slot));
        self.voice_typing_recording_keys.clear();
        voice_typing_os::set_hook_paused_for_recording(true);
        self.fades.insert("settings-vt-rec-prog".to_string(), 0.0);
        self.animate_fade("settings-vt-rec-prog", 1.0, cx);
        cx.notify();
    }

    pub fn cancel_voice_typing_shortcut_recording(&mut self, cx: &mut Context<Self>) {
        if self.voice_typing_recording.is_some() || !self.voice_typing_recording_keys.is_empty() {
            self.voice_typing_recording = None;
            self.voice_typing_recording_keys.clear();
            voice_typing_os::set_hook_paused_for_recording(false);
            self.clear_fades_with_prefix("vt-hov-");
            self.animate_fade("settings-vt-rec-prog", 0.0, cx);
            cx.notify();
        }
    }

    fn commit_voice_typing_shortcut(&mut self, keys: Vec<String>, cx: &mut Context<Self>) {
        let Some((action, slot)) = self.voice_typing_recording else {
            return;
        };
        if keys.is_empty() {
            self.voice_typing_recording = None;
            self.voice_typing_recording_last = None;
            self.voice_typing_recording_keys.clear();
            self.fades.remove("settings-vt-rec-prog");
            self.fade_targets.remove("settings-vt-rec-prog");
            cx.notify();
            return;
        }
        if let Some(existing_action) = find_reserved_app_conflict(&keys) {
            self.voice_typing_recording = None;
            self.voice_typing_recording_keys.clear();
            self.clear_fades_with_prefix("vt-hov-");
            self.animate_fade("settings-vt-rec-prog", 0.0, cx);
            let msg = format!(
                "{} is already used by {}.",
                keys.join(" + "),
                existing_action,
            );
            self.show_voice_typing_shortcut_error(msg, cx);
            return;
        }
        let binding = ShortcutBinding::single(keys.clone());
        let exclude = slot.map(|i| (action, i));
        if let Some(conflict_action) = self.voice_typing_shortcuts.find_conflict(&binding, exclude)
        {
            // Block duplicate keybind, clear/close the pending recording slot completely,
            // and display an animated error naming the full keybind and what it already does.
            self.voice_typing_recording = None;
            self.voice_typing_recording_keys.clear();
            self.clear_fades_with_prefix("vt-hov-");
            self.animate_fade("settings-vt-rec-prog", 0.0, cx);
            let msg = format!(
                "{} is already used by {} — {}",
                keys.join(" + "),
                conflict_action.title(),
                conflict_action.description(),
            );
            self.show_voice_typing_shortcut_error(msg, cx);
            return;
        }

        self.voice_typing_recording = None;
        self.voice_typing_recording_last = None;
        self.voice_typing_recording_keys.clear();
        self.fades.remove("settings-vt-rec-prog");
        self.fade_targets.remove("settings-vt-rec-prog");
        self.clear_fades_with_prefix("vt-hov-");
        self.dismiss_voice_typing_shortcut_error(cx);

        let list = self.voice_typing_shortcuts.bindings_mut(action);
        let committed_idx = match slot {
            Some(idx) if idx < list.len() => {
                list[idx] = binding;
                Some(idx)
            }
            _ => {
                list.push(binding);
                Some(list.len() - 1)
            }
        };
        if let Some(ci) = committed_idx {
            let in_key = format!("vt-bind-in-{}-{ci}", action.id());
            self.fades.insert(in_key.clone(), 0.0);
            self.animate_fade(&in_key, 1.0, cx);
        }
        self.store
            .set("voice_typing.shortcuts", &self.voice_typing_shortcuts.encode());
        voice_typing_os::update_hook_shortcuts(&self.voice_typing_shortcuts);
        voice_typing_os::set_hook_paused_for_recording(false);
        cx.notify();
    }

    fn handle_capture_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_recording_voice_typing_shortcut() {
            return;
        }
        let Some((action, _)) = self.voice_typing_recording else {
            return;
        };
        let mods = ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();

        // Intercept before GPUI global keybindings (Ctrl+W, Ctrl+N, Ctrl+Q, etc.) can fire.
        cx.stop_propagation();
        window.prevent_default();

        if key == "escape"
            && !mods.control
            && !mods.alt
            && !mods.shift
            && !mods.platform
            && action != VoiceTypingAction::CancelVoiceTyping
        {
            self.cancel_voice_typing_shortcut_recording(cx);
            return;
        }
        // Never commit on a standalone modifier key press (Ctrl, Shift, Alt, Win):
        // update the live preview and wait for either a non-modifier key or full release.
        if is_modifier_key(key) {
            let current = build_chord_from_gpui(mods, Some(key));
            if current.len() >= self.voice_typing_recording_keys.len() {
                self.voice_typing_recording_keys = current;
                cx.notify();
            }
            return;
        }
        if ev.is_held {
            return;
        }
        let keys = build_chord_from_gpui(mods, Some(key));
        if !keys.is_empty() {
            self.commit_voice_typing_shortcut(keys, cx);
            voice_typing_os::set_hook_paused_for_recording(self.is_recording_voice_typing_shortcut());
        }
    }

    pub fn clear_voice_typing_hud_handle(&mut self) {
        self.voice_typing_hud_window = None;
    }

    fn resolve_voice_typing_model_path(&self) -> Option<std::path::PathBuf> {
        for id in VOICE_TYPING_MODEL_CANDIDATES {
            if self.is_model_ready(id) {
                if let Some(spec) = models::files_for_model(id).first() {
                    return Some(models::model_dir(id).join(spec.filename));
                }
            }
        }
        None
    }

    fn show_voice_typing_hud(&mut self, mode: VoiceTypingHudMode, cx: &mut Context<Self>) {
        let history = self.voice_typing_history.clone();
        if let Some(handle) = self.voice_typing_hud_window {
            let ok = handle
                .update(cx, |hud, _, cx| {
                    hud.reposition_to_active_monitor(cx);
                    hud.set_mode(mode.clone(), Some(history.clone()), cx);
                })
                .is_ok();
            if ok {
                voice_typing_os::reveal_hud_window_no_activate();
                return;
            }
            self.voice_typing_hud_window = None;
        }
        let weak = cx.entity().downgrade();
        let meter = Arc::clone(&self.voice_typing_meter);
        self.voice_typing_hud_window =
            VoiceTypingHudView::open(weak, mode, meter, history, cx);
    }

    fn close_voice_typing_hud(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.voice_typing_hud_window {
            let _ = handle.update(cx, |hud, _, cx| {
                hud.start_closing(cx);
            });
        }
    }

    fn handle_voice_typing_hotkey(
        &mut self,
        ev: VoiceTypingHotkeyEvent,
        cx: &mut Context<Self>,
    ) {
        if !crate::license::is_unlocked() {
            return;
        }
        if !self.voice_typing_enabled || self.is_recording_voice_typing_shortcut() {
            return;
        }
        match ev {
            VoiceTypingHotkeyEvent::HoldStart => {
                if self.voice_typing_session.is_none() && !self.voice_typing_transcribing {
                    self.start_voice_typing_dictation(false, cx);
                }
            }
            VoiceTypingHotkeyEvent::HoldRelease => {
                if self
                    .voice_typing_session
                    .as_ref()
                    .is_some_and(|s| !s.hands_free)
                {
                    self.finish_voice_typing_dictation(cx);
                }
            }
            VoiceTypingHotkeyEvent::HandsFreeToggle => {
                if let Some(session) = self.voice_typing_session.as_mut() {
                    if session.hands_free {
                        self.finish_voice_typing_dictation(cx);
                    } else {
                        // Promote just-started hold capture into Hands-free mode (double-tap).
                        session.hands_free = true;
                    }
                } else if !self.voice_typing_transcribing {
                    self.start_voice_typing_dictation(true, cx);
                }
            }
            VoiceTypingHotkeyEvent::Cancel => {
                self.cancel_voice_typing_dictation(cx);
            }
            VoiceTypingHotkeyEvent::PasteLast => {
                if let Some(last) = self.voice_typing_history.first().cloned() {
                    let cancel_gen = self.voice_typing_cancel_gen;
                    self.voice_typing_paste_task = Some(cx.spawn(async move |this, cx| {
                        let focus_state = cx
                            .background_executor()
                            .spawn(async move { voice_typing_os::foreground_focus_state() })
                            .await;
                        let _ = this.update(cx, |root, cx| {
                            if root.voice_typing_cancel_gen != cancel_gen {
                                return;
                            }
                            if resolve_text_input_focused(
                                focus_state,
                                root.is_self_text_input_focused(),
                            ) {
                                voice_typing_os::copy_and_paste_text(last.text);
                                root.show_voice_typing_hud(VoiceTypingHudMode::Pasted, cx);
                            } else {
                                voice_typing_os::copy_text_only(last.text.clone());
                                root.show_voice_typing_hud(
                                    VoiceTypingHudMode::Copied { text: last.text },
                                    cx,
                                );
                            }
                        });
                    }));
                }
            }
            VoiceTypingHotkeyEvent::OpenHistory => {
                self.show_voice_typing_hud(VoiceTypingHudMode::History, cx);
            }
        }
    }

    fn start_voice_typing_dictation(&mut self, hands_free: bool, cx: &mut Context<Self>) {
        let resolved_model_path = if self.model_readiness_loaded {
            match self.resolve_voice_typing_model_path() {
                Some(path) => Some(path),
                None => {
                    self.show_voice_typing_hud(
                        VoiceTypingHudMode::Error {
                            message: "Download Parakeet in Local Models to use Voice typing."
                                .to_string(),
                        },
                        cx,
                    );
                    return;
                }
            }
        } else {
            None
        };

        let cancel_gen = self.voice_typing_cancel_gen;

        // 1. Enqueue mic capture off-thread immediately so the UI thread never blocks on CPAL.
        self.voice_typing_meter.reset();
        let input_device = self
            .voice_typing_mic
            .as_deref()
            .or(self.selected_input_device.as_deref())
            .map(str::to_string);
        let start_rx = self
            .voice_typing_capture_worker
            .start(input_device, Arc::clone(&self.voice_typing_meter));

        self.voice_typing_session = Some(ActiveVoiceTypingSession {
            hands_free,
            model_path: resolved_model_path.clone(),
        });
        self.voice_typing_transcribing = false;
        voice_typing_os::set_dictation_active(true);

        // 2. Open/show the HUD window BEFORE kicking off Vulkan model load so D3D11
        //    SwapChain creation and Vulkan backend initialization never race on the GPU driver.
        self.show_voice_typing_hud(VoiceTypingHudMode::Listening, cx);

        // Surface any async audio capture startup errors on the UI thread, gated by cancel_gen.
        self.voice_typing_start_task = Some(cx.spawn(async move |this, cx| {
            let start_res = cx
                .background_executor()
                .spawn(async move {
                    start_rx
                        .recv()
                        .unwrap_or_else(|_| Err("Audio capture worker unavailable.".to_string()))
                })
                .await;
            if let Err(message) = start_res {
                let _ = this.update(cx, |root, cx| {
                    if root.voice_typing_cancel_gen != cancel_gen {
                        return;
                    }
                    root.voice_typing_cancel_gen = root.voice_typing_cancel_gen.wrapping_add(1);
                    root.voice_typing_session = None;
                    root.voice_typing_transcribing = false;
                    root.voice_typing_model_probe_task = None;
                    root.voice_typing_transcribe_task = None;
                    root.voice_typing_meter.reset();
                    voice_typing_os::set_dictation_active(false);
                    root.show_voice_typing_hud(VoiceTypingHudMode::Error { message }, cx);
                });
            }
        }));

        // 3. Warm up Parakeet on the background worker thread while the user speaks.
        //    If startup model readiness has not loaded yet, resolve the ready model path on
        //    the background executor before warming up.
        if let Some(model_path) = resolved_model_path {
            self.voice_typing_model_probe_task = None;
            self.voice_typing_asr.warm_up(model_path);
        } else {
            self.voice_typing_model_probe_task = Some(cx.spawn(async move |this, cx| {
                let probed = cx
                    .background_executor()
                    .spawn(async move { resolve_voice_typing_model_path_blocking() })
                    .await;
                let _ = this.update(cx, |root, cx| {
                    if root.voice_typing_cancel_gen != cancel_gen {
                        return;
                    }
                    match probed {
                        Some(path) => {
                            if let Some(session) = root.voice_typing_session.as_mut() {
                                session.model_path = Some(path.clone());
                                root.voice_typing_asr.warm_up(path);
                            }
                        }
                        None => {
                            if root.voice_typing_session.take().is_some() {
                                root.voice_typing_cancel_gen =
                                    root.voice_typing_cancel_gen.wrapping_add(1);
                                root.voice_typing_capture_worker.cancel();
                                root.voice_typing_start_task = None;
                                root.voice_typing_transcribing = false;
                                root.voice_typing_meter.reset();
                                voice_typing_os::set_dictation_active(false);
                                root.show_voice_typing_hud(
                                    VoiceTypingHudMode::Error {
                                        message:
                                            "Download Parakeet in Local Models to use Voice typing."
                                                .to_string(),
                                    },
                                    cx,
                                );
                            }
                        }
                    }
                });
            }));
        }
    }

    fn finish_voice_typing_dictation(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.voice_typing_session.take() else {
            return;
        };
        self.voice_typing_model_probe_task = None;
        let samples_rx = self.voice_typing_capture_worker.finish();
        self.voice_typing_meter.reset();

        // Immediately switch the 9 waveform bars into the left-to-right shimmer wave!
        self.voice_typing_transcribing = true;
        self.show_voice_typing_hud(VoiceTypingHudMode::Transcribing, cx);

        let cancel_gen = self.voice_typing_cancel_gen;
        let dict = self.compiled_dictionary.clone();
        let asr = self.voice_typing_asr.clone();
        let session_model_path = session.model_path;

        self.voice_typing_transcribe_task = Some(cx.spawn(async move |this, cx| {
            let (result, focus_state) = cx
                .background_executor()
                .spawn(async move {
                    let samples = samples_rx.recv().unwrap_or_default();
                    let model_path = match session_model_path {
                        Some(path) => Some(path),
                        None => resolve_voice_typing_model_path_blocking(),
                    };
                    let Some(model_path) = model_path else {
                        return (
                            DictationResult::Error(
                                "Download Parakeet in Local Models to use Voice typing."
                                    .to_string(),
                            ),
                            ForegroundFocusState::ExternalNonInput,
                        );
                    };
                    let reply_rx = asr.transcribe(model_path, samples, dict);
                    let result = reply_rx.recv().unwrap_or(DictationResult::Empty);
                    let focus_state = if matches!(result, DictationResult::Text(_)) {
                        voice_typing_os::foreground_focus_state()
                    } else {
                        ForegroundFocusState::ExternalNonInput
                    };
                    (result, focus_state)
                })
                .await;

            let _ = this.update(cx, |root, cx| {
                if root.voice_typing_cancel_gen != cancel_gen {
                    return;
                }
                root.voice_typing_transcribing = false;
                voice_typing_os::set_dictation_active(false);

                match result {
                    DictationResult::Text(raw_text) => {
                        let text = apply_voice_typing_replacements(
                            &raw_text,
                            &root.voice_typing_replacements,
                        );
                        let entry = root.store.add_voice_typing_history(&text);
                        root.voice_typing_history.insert(0, entry);
                        root.voice_typing_history.truncate(50);
                        if resolve_text_input_focused(
                            focus_state,
                            root.is_self_text_input_focused(),
                        ) {
                            voice_typing_os::copy_and_paste_text(text);
                            root.show_voice_typing_hud(VoiceTypingHudMode::Pasted, cx);
                        } else {
                            voice_typing_os::copy_text_only(text.clone());
                            root.show_voice_typing_hud(VoiceTypingHudMode::Copied { text }, cx);
                        }
                    }
                    DictationResult::Empty => {
                        root.close_voice_typing_hud(cx);
                    }
                    DictationResult::Error(message) => {
                        root.show_voice_typing_hud(VoiceTypingHudMode::Error { message }, cx);
                    }
                }
            });
        }));
    }

    fn is_self_text_input_focused(&self) -> bool {
        self.create_modal.is_some()
            || self.transcript_search_open
            || self.editing_speaker_id.is_some()
            || (self.settings_modal_open
                && (self.settings_tab == SettingsTab::Dictionary
                    || (self.settings_tab == SettingsTab::Calendar
                        && self.cal_feed_focus != CalFeedField::None)
                    || (self.settings_tab == SettingsTab::VoiceTyping
                        && self.voice_typing_subpage == VoiceTypingSubpage::Replacements)))
            || (self.overlays.is_empty() && self.active_meeting_id.is_some())
    }

    fn cancel_voice_typing_dictation(&mut self, cx: &mut Context<Self>) {
        self.voice_typing_cancel_gen = self.voice_typing_cancel_gen.wrapping_add(1);
        if self.voice_typing_session.take().is_some() {
            self.voice_typing_capture_worker.cancel();
        }
        self.voice_typing_transcribing = false;
        self.voice_typing_start_task = None;
        self.voice_typing_model_probe_task = None;
        self.voice_typing_transcribe_task = None;
        self.voice_typing_paste_task = None;
        self.voice_typing_meter.reset();
        voice_typing_os::set_dictation_active(false);
        self.close_voice_typing_hud(cx);
    }

    pub fn remove_voice_typing_shortcut(
        &mut self,
        action: VoiceTypingAction,
        idx: usize,
        cx: &mut Context<Self>,
    ) {
        let list = self.voice_typing_shortcuts.bindings_mut(action);
        if list.len() <= 1 || idx >= list.len() {
            return;
        }
        let removed = list.remove(idx);
        self.voice_typing_recording = None;
        self.voice_typing_recording_last = None;
        self.voice_typing_recording_keys.clear();
        self.fades.remove("settings-vt-rec-prog");
        self.fade_targets.remove("settings-vt-rec-prog");
        self.clear_fades_with_prefix("vt-hov-");
        self.store
            .set("voice_typing.shortcuts", &self.voice_typing_shortcuts.encode());
        voice_typing_os::update_hook_shortcuts(&self.voice_typing_shortcuts);
        voice_typing_os::set_hook_paused_for_recording(false);
        if !self.reduced_motion_enabled() {
            for r in &mut self.voice_typing_removing {
                if r.action == action && r.idx > idx {
                    r.idx -= 1;
                }
            }
            self.voice_typing_removing_seq = self.voice_typing_removing_seq.wrapping_add(1);
            let fade_key = format!("vt-rem-{}", self.voice_typing_removing_seq);
            self.fades.insert(fade_key.clone(), 1.0);
            self.voice_typing_removing.push(RemovingVoiceTypingShortcut {
                action,
                idx,
                binding: removed,
                fade_key: fade_key.clone(),
            });
            self.animate_fade(&fade_key, 0.0, cx);
        }
        cx.notify();
    }

    fn handle_modifiers_changed(
        &mut self,
        ev: &ModifiersChangedEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.voice_typing_recording.is_none() {
            return;
        }
        let current = build_chord_from_gpui(ev.modifiers, None);
        if !current.is_empty() {
            if current.len() >= self.voice_typing_recording_keys.len() {
                self.voice_typing_recording_keys = current;
                cx.notify();
            }
        } else if self.voice_typing_recording_keys.len() >= 2 {
            // Modifier-only combo (e.g. Ctrl + Win): commit when all modifiers are released.
            let committed = std::mem::take(&mut self.voice_typing_recording_keys);
            self.commit_voice_typing_shortcut(committed, cx);
        } else if !self.voice_typing_recording_keys.is_empty() {
            // Single lone modifier tap (e.g. tapping Ctrl alone): reset preview without committing.
            self.voice_typing_recording_keys.clear();
            cx.notify();
        }
    }

    pub fn set_dict_field(&mut self, field: DictField, cx: &mut Context<Self>) {
        self.dict_focus_field = field;
        self.overlays.set_keyboard_focus_visible(false);
        let idx = match field {
            DictField::Term => 3,
            DictField::Hint => 5,
            DictField::Aliases => 6,
        };
        self.overlays.set_focus_index(OverlayKind::SettingsModal, idx);
        self.reset_caret_blink();
        cx.notify();
    }

    pub fn dict_field_mouse_down(
        &mut self,
        field: DictField,
        abs_x: f32,
        clicks: usize,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dict_focus_field = field;
        self.overlays.set_keyboard_focus_visible(false);
        let idx = match field {
            DictField::Term => 2,
            DictField::Hint => 4,
            DictField::Aliases => 5,
        };
        self.overlays.set_focus_index(OverlayKind::SettingsModal, idx);
        let state = match field {
            DictField::Term => &mut self.dict_term_input,
            DictField::Hint => &mut self.dict_hint_input,
            DictField::Aliases => &mut self.dict_aliases_input,
        };
        state.handle_mouse_down(window, abs_x, 12.5, clicks, shift);
        self.reset_caret_blink();
        cx.notify();
    }

    pub fn dict_field_mouse_move(
        &mut self,
        field: DictField,
        abs_x: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = match field {
            DictField::Term => &mut self.dict_term_input,
            DictField::Hint => &mut self.dict_hint_input,
            DictField::Aliases => &mut self.dict_aliases_input,
        };
        if state.handle_mouse_move(window, abs_x, 12.5) {
            self.reset_caret_blink();
            cx.notify();
        }
    }

    pub fn create_modal_field_mouse_down(
        &mut self,
        field: CreateModalField,
        abs_x: f32,
        clicks: usize,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(modal) = self.create_modal.as_mut() {
            let kind = modal.kind;
            modal.focused_field = field;
            modal.picker_open = false;
            modal.space_dropdown_open = false;
            modal.template_dropdown_open = false;
            let (state, fsize) = match field {
                CreateModalField::Name => (&mut modal.name, 13.5),
                CreateModalField::Description => (&mut modal.description, 13.0),
            };
            state.handle_mouse_down(window, abs_x, fsize, clicks, shift);
            self.remove_overlays_matching(OverlayKind::is_create_modal_popover);
            let ring = create_modal_focus_ring(kind);
            let target_ctrl = match field {
                CreateModalField::Name => CreateModalControl::NameInput,
                CreateModalField::Description => CreateModalControl::DescriptionInput,
            };
            if let Some(idx) = ring.iter().position(|&c| c == target_ctrl) {
                self.overlays.set_focus_index(OverlayKind::CreateModal, idx);
            }
            self.overlays.set_keyboard_focus_visible(false);
            self.reset_caret_blink();
            cx.notify();
        }
    }

    pub fn create_modal_field_mouse_move(
        &mut self,
        field: CreateModalField,
        abs_x: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(modal) = self.create_modal.as_mut() {
            let (state, fsize) = match field {
                CreateModalField::Name => (&mut modal.name, 13.5),
                CreateModalField::Description => (&mut modal.description, 13.0),
            };
            if state.handle_mouse_move(window, abs_x, fsize) {
                self.reset_caret_blink();
                cx.notify();
            }
        }
    }

    pub fn merge_modal_field_mouse_down(
        &mut self,
        abs_x: f32,
        clicks: usize,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(modal) = self.speaker_merge_modal.as_mut() {
            modal.new_speaker_name
                .handle_mouse_down(window, abs_x, 13.0, clicks, shift);
            let ring = self.speaker_merge_focus_ring();
            if let Some(idx) = ring
                .iter()
                .position(|c| matches!(c, SpeakerMergeControl::NewSpeakerNameInput))
            {
                self.overlays
                    .set_focus_index(OverlayKind::SpeakerMergeModal, idx);
            }
            self.overlays.set_keyboard_focus_visible(false);
            self.reset_caret_blink();
            cx.notify();
        }
    }

    pub fn merge_modal_field_mouse_move(
        &mut self,
        abs_x: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(modal) = self.speaker_merge_modal.as_mut() {
            if modal.new_speaker_name.handle_mouse_move(window, abs_x, 13.0) {
                self.reset_caret_blink();
                cx.notify();
            }
        }
    }

    pub fn event_modal_title_mouse_down(
        &mut self,
        abs_x: f32,
        clicks: usize,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(modal) = self.event_modal.as_mut() {
            modal
                .title
                .handle_mouse_down(window, abs_x, 15.0, clicks, shift);
            self.overlays.set_keyboard_focus_visible(false);
            self.reset_caret_blink();
            cx.notify();
        }
    }

    pub fn event_modal_title_mouse_move(
        &mut self,
        abs_x: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(modal) = self.event_modal.as_mut() {
            if modal.title.handle_mouse_move(window, abs_x, 15.0) {
                self.reset_caret_blink();
                cx.notify();
            }
        }
    }

    pub fn submit_dictionary_entry(&mut self, cx: &mut Context<Self>) {
        let term = self.dict_term_input.as_str().trim();
        if term.is_empty() {
            return;
        }
        self.store.add_dictionary_entry(
            term,
            self.dict_hint_input.as_str().trim(),
            self.dict_aliases_input.as_str().trim(),
        );
        self.dictionary = self.store.dictionary_entries();
        self.compiled_dictionary = crate::dictionary::CompiledDictionary::new(&self.dictionary);
        self.dict_term_input.clear();
        self.dict_hint_input.clear();
        self.dict_aliases_input.clear();
        self.dict_focus_field = DictField::Term;
        self.reset_caret_blink();
        cx.notify();
    }

    pub fn delete_dictionary_entry(&mut self, id: i64, cx: &mut Context<Self>) {
        self.store.delete_dictionary_entry(id);
        self.dictionary = self.store.dictionary_entries();
        self.compiled_dictionary = crate::dictionary::CompiledDictionary::new(&self.dictionary);
        self.clear_fades_with_prefix(&format!("dict-del-{id}"));
        cx.notify();
    }

    pub fn set_theme_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        let prev = theme::mode(cx);
        if prev != mode {
            let from = if prev == ThemeMode::Dark { 1.0 } else { 0.0 };
            let to = if mode == ThemeMode::Dark { 1.0 } else { 0.0 };
            self.fades
                .entry("settings-theme-pos".to_string())
                .or_insert(from);
            self.animate_fade("settings-theme-pos", to, cx);
            theme::state::set_mode(mode, cx);
            self.store.set(
                "theme.mode",
                match mode {
                    ThemeMode::Dark => "dark",
                    ThemeMode::Light => "light",
                },
            );
            cx.notify();
        }
    }

    fn invalidate_note_block_layout(&self) {
        self.block_row_heights.borrow_mut().clear();
        self.block_text_bounds.borrow_mut().clear();
        self.event_span_geometry_cache.borrow_mut().clear();
    }

    fn invalidate_note_block_height(&self, idx: usize) {
        self.block_row_heights.borrow_mut().remove(&idx);
        self.event_span_geometry_cache.borrow_mut().remove(&idx);
    }

    fn scroll_note_block_into_view(&mut self, target_idx: usize, window: &Window) {
        let Some((top_rem, h_rem)) = estimate_block_editor_offset_rem(
            &self.note_doc.blocks,
            &self.block_row_heights.borrow(),
            self.note_col_width,
            target_idx,
        ) else {
            return;
        };
        let scale = (window.rem_size().as_f32() / 16.0).max(0.5);
        let vp_h_rem = (self.meeting_scroll.bounds().size.height.as_f32() / scale).max(700.0);
        let scroll_y_rem = (-self.meeting_scroll.offset().y.as_f32() / scale).max(0.0);
        let pad_rem = 60.0_f32;
        if top_rem < scroll_y_rem {
            let target_y = (top_rem - pad_rem).max(0.0);
            self.cancel_scroll_animation(SmoothScrollId::Meeting);
            self.meeting_scroll
                .set_offset(point(px(0.0), px(-target_y * scale)));
        } else if top_rem + h_rem > scroll_y_rem + vp_h_rem {
            let target_y = (top_rem + h_rem - vp_h_rem + pad_rem).max(0.0);
            self.cancel_scroll_animation(SmoothScrollId::Meeting);
            self.meeting_scroll
                .set_offset(point(px(0.0), px(-target_y * scale)));
        }
    }

    pub fn set_ui_scale(&mut self, scale: f32, cx: &mut Context<Self>) {
        let clamped = clamp_ui_scale(scale);
        self.ui_scale = clamped;
        self.invalidate_note_block_layout();
        self.store.set("ui.scale", &format!("{clamped:.2}"));
        cx.notify();
    }

    pub fn set_hide_tab_bar(&mut self, hide: bool, cx: &mut Context<Self>) {
        if self.hide_tab_bar != hide {
            let from = if self.hide_tab_bar { 1.0 } else { 0.0 };
            let to = if hide { 1.0 } else { 0.0 };
            self.fades
                .entry("settings-hide-tabs-pos".to_string())
                .or_insert(from);
            self.animate_fade("settings-hide-tabs-pos", to, cx);
            self.hide_tab_bar = hide;
            self.store
                .set("ui.hide_tab_bar", if hide { "1" } else { "0" });
            cx.notify();
        }
    }

    pub fn set_close_to_tray(&mut self, keep: bool, cx: &mut Context<Self>) {
        if self.close_to_tray != keep {
            let from = if self.close_to_tray { 1.0 } else { 0.0 };
            let to = if keep { 1.0 } else { 0.0 };
            self.fades
                .entry("settings-close-tray-pos".to_string())
                .or_insert(from);
            self.animate_fade("settings-close-tray-pos", to, cx);
            self.close_to_tray = keep;
            self.store
                .set("ui.close_to_tray", if keep { "1" } else { "0" });
            cx.notify();
        }
    }

    fn sync_tray_recording_state(&self) {
        if let Some(rmid) = self.recording_meeting_id {
            let title = self
                .meetings
                .iter()
                .find(|m| m.id == rmid)
                .map(|m| m.title.as_str())
                .unwrap_or("Untitled meeting");
            crate::tray::set_recording_state(true, title);
        } else {
            crate::tray::set_recording_state(false, "");
        }
    }

    pub fn handle_tray_command(&mut self, cmd: crate::tray::TrayCommand, cx: &mut Context<Self>) {
        use crate::tray::TrayCommand;
        match cmd {
            TrayCommand::OpenContextMenu { x, y } => {
                if let Some(prev) = self.tray_menu_window.take() {
                    let _ = prev.update(cx, |_, window, _| window.remove_window());
                }
                let is_rec = self.recording_meeting_id.is_some();
                let rec_title = self
                    .recording_meeting_id
                    .and_then(|rmid| self.meetings.iter().find(|m| m.id == rmid))
                    .map(|m| m.title.clone())
                    .unwrap_or_default();
                self.tray_menu_window = super::tray_menu::TrayMenuView::open(
                    cx.entity().downgrade(),
                    is_rec,
                    rec_title,
                    x,
                    y,
                    cx,
                );
            }
            TrayCommand::ShowWindow => {
                if let Some(prev) = self.tray_menu_window.take() {
                    let _ = prev.update(cx, |_, window, _| window.remove_window());
                }
                cx.activate(true);
                cx.notify();
            }
            TrayCommand::NewNote => {
                if !crate::license::is_unlocked() {
                    crate::tray::show_main_window();
                    cx.activate(true);
                    cx.notify();
                    return;
                }
                self.create_and_open_meeting(cx);
                cx.activate(true);
            }
            TrayCommand::NewNoteAndRecord => {
                if !crate::license::is_unlocked() {
                    crate::tray::show_main_window();
                    cx.activate(true);
                    cx.notify();
                    return;
                }
                // Headless: create a new note and immediately start recording without showing the window
                if self.recording_session.is_some() {
                    self.stop_active_recording(cx);
                }
                self.create_and_open_meeting(cx);
                self.untouched_new_meeting_id = None;
                self.toggle_recording(cx);
            }
            TrayCommand::StopRecording => {
                self.stop_active_recording(cx);
            }
            TrayCommand::OpenSettings => {
                if !crate::license::is_unlocked() {
                    crate::tray::show_main_window();
                    cx.activate(true);
                    cx.notify();
                    return;
                }
                self.settings_modal_open = true;
                self.menu_open = false;
                self.active_menu = None;
                cx.activate(true);
                cx.notify();
            }
            TrayCommand::Quit => {
                self.flush_pending_saves();
                if self.recording_session.is_some() {
                    self.stop_active_recording(cx);
                }
                crate::tray::shutdown();
                cx.quit();
            }
        }
    }

    pub fn step_ui_scale(&mut self, delta: i32, cx: &mut Context<Self>) {
        let cur_idx = UI_SCALE_STEPS
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                ((**a - self.ui_scale).abs())
                    .partial_cmp(&((**b - self.ui_scale).abs()))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(i, _)| i)
            .unwrap_or(3);
        let next_idx = (cur_idx as i32 + delta)
            .clamp(0, (UI_SCALE_STEPS.len() - 1) as i32) as usize;
        self.set_ui_scale(UI_SCALE_STEPS[next_idx], cx);
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if let Some(prev) = self.undo_stack.pop_back() {
            self.redo_stack.push(self.note_doc.to_markdown());
            self.note_doc = NoteDoc::from_markdown(&prev);
            self.invalidate_note_block_layout();
            self.save_active_notes(cx);
            cx.notify();
        }
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        if let Some(next) = self.redo_stack.pop() {
            self.push_undo(self.note_doc.to_markdown());
            self.note_doc = NoteDoc::from_markdown(&next);
            self.invalidate_note_block_layout();
            self.save_active_notes(cx);
            cx.notify();
        }
    }

    pub fn toggle_icon_picker(&mut self, cx: &mut Context<Self>) {
        self.icon_picker_open = !self.icon_picker_open;
        cx.notify();
    }

    pub fn set_custom_icon(
        &mut self,
        is_space: bool,
        id: i64,
        icon: &str,
        color: u32,
        cx: &mut Context<Self>,
    ) {
        if is_space {
            self.store.update_space_icon(id, icon, color);
            self.spaces = self.store.spaces();
        } else {
            self.store.update_folder_icon(id, icon, color);
            self.folders = self.store.folders();
        }
        self.mark_home_events_dirty();
        cx.notify();
    }

    fn set_active_page(&mut self, next: Option<TabTarget>) {
        if self.active_page == next {
            return;
        }
        self.active_page = next;
        self.cancel_scroll_animation(SmoothScrollId::Page);
        self.page_scroll.set_offset(point(px(0.), px(0.)));
    }

    /// Sidebar navigation: Home / Models / Space / Folder render directly in the main
    /// canvas without adding tabs to the note tab bar. Only Meeting notes live in tabs.
    pub fn open_or_focus(&mut self, target: TabTarget, cx: &mut Context<Self>) {
        self.cancel_all_scroll_animations();
        self.close_menu(cx);
        self.icon_picker_open = false;
        let prev_mid = if self.active_page.is_none() {
            self.tabs.get(self.active_tab).map(|t| t.meeting_id)
        } else {
            None
        };
        if let Some(pmid) = prev_mid {
            if target != TabTarget::Meeting(pmid) {
                self.cleanup_untouched_meeting(pmid);
            }
        }
        self.clear_page_hover_fades();
        match target {
            TabTarget::Meeting(mid) => {
                self.set_active_page(None);
                if let Some(pos) = self.tabs.iter().position(|t| t.meeting_id == mid) {
                    self.active_tab = pos;
                } else {
                    let title = self
                        .meetings
                        .iter()
                        .find(|m| m.id == mid)
                        .map(|m| {
                            if m.title.trim().is_empty() {
                                "Untitled meeting".into()
                            } else {
                                m.title.clone()
                            }
                        })
                        .unwrap_or_else(|| "Meeting".into());
                    self.tabs.push(NoteTab {
                        meeting_id: mid,
                        title,
                        pinned: false,
                    });
                    self.active_tab = self.tabs.len() - 1;
                    self.persist_tabs();
                }
                self.animate_center_tab(mid, cx);
            }
            page => {
                self.clear_page_hover_fades();
                self.set_active_page(Some(page));
                if page == TabTarget::Models {
                    self.refresh_model_readiness(cx);
                } else if let TabTarget::Speaker(sp_id) = page {
                    let mids = self.store.speaker_meeting_ids(sp_id);
                    self.speaker_meetings_cache.insert(sp_id, mids);
                    self.speaker_meetings_rev = self.speaker_meetings_rev.wrapping_add(1);
                    if !self.speaker_briefs_cache.contains_key(&sp_id) {
                        if let Some(brief) = self.store.get_speaker_brief(sp_id) {
                            self.speaker_briefs_cache.insert(sp_id, brief);
                        }
                    }
                }
            }
        }
        self.sync_active_meeting();
        if self.transcript_expanded {
            self.schedule_transcript_scroll_bottom(cx);
        }
        cx.notify();
    }

    pub fn create_and_open_meeting(&mut self, cx: &mut Context<Self>) {
        let default_space = match self.current_target() {
            Some(TabTarget::Space(sid)) => (sid, None),
            Some(TabTarget::Folder(fid)) => {
                let sid = self
                    .folders
                    .iter()
                    .find(|f| f.id == fid)
                    .map(|f| f.space_id)
                    .unwrap_or_else(|| self.spaces.first().map(|s| s.id).unwrap_or(1));
                (sid, Some(fid))
            }
            _ => (self.spaces.first().map(|s| s.id).unwrap_or(1), None),
        };
        let now = Local::now().timestamp();
        // Start with an empty title so "Untitled meeting" renders as faint placeholder text
        // with the cursor at column 0 until the user types or leaves the title.
        let mid = self.store.create_meeting(
            default_space.0,
            default_space.1,
            "",
            now,
            "Me",
            1,
            "",
            "",
        );
        self.meetings = self.store.meetings();
        self.mark_home_events_dirty();
        self.open_or_focus(TabTarget::Meeting(mid), cx);
        self.untouched_new_meeting_id = Some(mid);
        self.focus_target = FocusTarget::Title;
        self.title_cursor = 0;
        self.title_anchor = None;
        self.reset_caret_blink();
        cx.notify();
    }

    pub fn toggle_space_collapsed(&mut self, space_id: i64, cx: &mut Context<Self>) {
        let now_collapsed = if self.collapsed_spaces.contains(&space_id) {
            self.collapsed_spaces.remove(&space_id);
            false
        } else {
            self.collapsed_spaces.insert(space_id);
            true
        };
        let key = format!("sb-space-closed-{space_id}");
        self.animate_fade(&key, if now_collapsed { 1.0 } else { 0.0 }, cx);
        cx.notify();
    }

    pub fn open_create_space_modal(&mut self, cx: &mut Context<Self>) {
        self.close_menu(cx);
        self.close_sidebar_item_menu(cx);
        self.close_folder_picker(cx);
        self.icon_picker_open = false;
        self.create_modal = Some(CreateModalState::new_space());
        self.push_overlay(OverlayKind::CreateModal, 0);
        self.reset_caret_blink();
        self.start_create_modal_fade(cx);
        cx.notify();
    }

    pub fn open_create_speaker_modal(&mut self, cx: &mut Context<Self>) {
        self.close_menu(cx);
        self.close_sidebar_item_menu(cx);
        self.close_folder_picker(cx);
        self.icon_picker_open = false;
        let used: Vec<u32> = self.speakers.iter().map(|s| s.color_idx).collect();
        let default_color = (0..(theme::SPEAKER_ACCENT_COUNT as u32))
            .find(|c| !used.contains(c))
            .unwrap_or((self.speakers.len() % theme::SPEAKER_ACCENT_COUNT) as u32);
        self.create_modal = Some(CreateModalState::new_speaker(default_color));
        self.push_overlay(OverlayKind::CreateModal, 0);
        self.reset_caret_blink();
        self.start_create_modal_fade(cx);
        cx.notify();
    }

    pub fn open_edit_speaker_modal(&mut self, speaker_id: i64, cx: &mut Context<Self>) {
        let Some(sp) = self.speakers.iter().find(|s| s.id == speaker_id).cloned() else {
            return;
        };
        self.close_menu(cx);
        self.close_sidebar_item_menu(cx);
        self.close_folder_picker(cx);
        self.icon_picker_open = false;
        self.create_modal = Some(CreateModalState::edit_speaker(&sp));
        self.push_overlay(OverlayKind::CreateModal, 0);
        self.reset_caret_blink();
        self.start_create_modal_fade(cx);
        cx.notify();
    }

    pub fn open_create_folder_modal(&mut self, space_id: i64, cx: &mut Context<Self>) {
        self.close_menu(cx);
        self.close_sidebar_item_menu(cx);
        self.close_folder_picker(cx);
        self.icon_picker_open = false;
        self.create_modal = Some(CreateModalState::new_folder(space_id));
        self.push_overlay(OverlayKind::CreateModal, 0);
        self.reset_caret_blink();
        self.start_create_modal_fade(cx);
        cx.notify();
    }

    pub fn open_rename_space_modal(&mut self, space_id: i64, cx: &mut Context<Self>) {
        let Some(space) = self.spaces.iter().find(|s| s.id == space_id).cloned() else {
            return;
        };
        self.close_menu(cx);
        self.close_sidebar_item_menu(cx);
        self.close_folder_picker(cx);
        self.icon_picker_open = false;
        self.create_modal = Some(CreateModalState::edit_space(&space));
        self.push_overlay(OverlayKind::CreateModal, 0);
        self.reset_caret_blink();
        self.start_create_modal_fade(cx);
        cx.notify();
    }

    pub fn open_rename_folder_modal(&mut self, folder_id: i64, cx: &mut Context<Self>) {
        self.open_rename_folder_modal_with_field(folder_id, CreateModalField::Name, cx);
    }

    pub fn open_rename_folder_modal_on_description(
        &mut self,
        folder_id: i64,
        cx: &mut Context<Self>,
    ) {
        self.open_rename_folder_modal_with_field(folder_id, CreateModalField::Description, cx);
    }

    fn open_rename_folder_modal_with_field(
        &mut self,
        folder_id: i64,
        field: CreateModalField,
        cx: &mut Context<Self>,
    ) {
        let Some(folder) = self.folders.iter().find(|f| f.id == folder_id).cloned() else {
            return;
        };
        self.close_menu(cx);
        self.close_sidebar_item_menu(cx);
        self.close_folder_picker(cx);
        self.icon_picker_open = false;
        let mut state = CreateModalState::edit_folder(&folder);
        state.focused_field = field;
        let initial_idx = match field {
            CreateModalField::Name => 0,
            CreateModalField::Description => 2,
        };
        self.create_modal = Some(state);
        self.push_overlay(OverlayKind::CreateModal, initial_idx);
        self.reset_caret_blink();
        self.start_create_modal_fade(cx);
        cx.notify();
    }

    pub fn toggle_sidebar_item_menu(
        &mut self,
        target: SidebarMenuTarget,
        x: f32,
        y: f32,
        cx: &mut Context<Self>,
    ) {
        if self.sidebar_item_menu.is_some_and(|m| m.target == target) {
            self.close_sidebar_item_menu(cx);
            return;
        }
        self.close_menu(cx);
        self.close_tab_context_menu(cx);
        self.sidebar_item_menu = Some(SidebarItemMenu { target, x, y });
        self.sidebar_item_menu_progress = 0.0;
        self.push_overlay(OverlayKind::SidebarItemMenu, 0);
        // Reset item hover fades for a clean opening state
        for key in ["sb-menu-create-folder", "sb-menu-rename", "sb-menu-delete"] {
            self.fades.insert(key.to_string(), 0.0);
            self.fade_targets.insert(key.to_string(), 0.0);
        }
        if self.reduced_motion_enabled() {
            self.sidebar_item_menu_progress = 1.0;
            cx.notify();
            return;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let keep_going = this
                    .update(cx, |root, cx| {
                        if root.sidebar_item_menu.is_none() {
                            return false;
                        }
                        root.sidebar_item_menu_progress +=
                            (1.0 - root.sidebar_item_menu_progress) * 0.36;
                        if (1.0 - root.sidebar_item_menu_progress).abs() < 0.01 {
                            root.sidebar_item_menu_progress = 1.0;
                            cx.notify();
                            return false;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn close_sidebar_item_menu(&mut self, cx: &mut Context<Self>) {
        if self.sidebar_item_menu.take().is_some() {
            self.sidebar_item_menu_progress = 0.0;
            self.remove_overlay(OverlayKind::SidebarItemMenu);
            cx.notify();
        }
    }

    pub fn delete_space(&mut self, space_id: i64, cx: &mut Context<Self>) {
        self.store.delete_space(space_id);
        self.spaces = self.store.spaces();
        self.folders = self.store.folders();
        self.meetings = self.store.meetings();
        self.mark_home_events_dirty();
        // Prune open tabs whose meeting was cascaded away
        let valid_ids: std::collections::HashSet<i64> =
            self.meetings.iter().map(|m| m.id).collect();
        let before = self.tabs.len();
        self.tabs.retain(|t| valid_ids.contains(&t.meeting_id));
        if self.tabs.len() != before {
            if self.active_tab >= self.tabs.len() && !self.tabs.is_empty() {
                self.active_tab = self.tabs.len() - 1;
            }
            self.persist_tabs();
        }
        if matches!(self.active_page, Some(TabTarget::Space(sid)) if sid == space_id)
            || matches!(self.active_page, Some(TabTarget::Folder(fid)) if !self.folders.iter().any(|f| f.id == fid))
        {
            self.set_active_page(Some(TabTarget::Home));
        }
        self.sync_active_meeting();
        if self.transcript_expanded {
            self.schedule_transcript_scroll_bottom(cx);
        }
        cx.notify();
    }

    pub fn delete_folder(&mut self, folder_id: i64, cx: &mut Context<Self>) {
        self.store.delete_folder(folder_id);
        self.folders = self.store.folders();
        self.meetings = self.store.meetings();
        self.mark_home_events_dirty();
        if matches!(self.active_page, Some(TabTarget::Folder(fid)) if fid == folder_id) {
            self.set_active_page(Some(TabTarget::Home));
        }
        cx.notify();
    }

    fn start_create_modal_fade(&mut self, cx: &mut Context<Self>) {
        if self.reduced_motion_enabled() {
            if let Some(modal) = self.create_modal.as_mut() {
                if modal.closing {
                    self.create_modal = None;
                } else {
                    modal.progress = 1.0;
                }
                cx.notify();
            }
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let keep_going = this
                    .update(cx, |root, cx| {
                        let Some(modal) = root.create_modal.as_mut() else {
                            return false;
                        };
                        let target = if modal.closing { 0.0 } else { 1.0 };
                        modal.progress += (target - modal.progress) * 0.34;
                        if (target - modal.progress).abs() < 0.01 {
                            modal.progress = target;
                            if modal.closing {
                                root.create_modal = None;
                            }
                            cx.notify();
                            return false;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn close_create_modal(&mut self, cx: &mut Context<Self>) {
        if let Some(modal) = self.create_modal.as_mut() {
            if modal.closing {
                return;
            }
            modal.closing = true;
            modal.picker_open = false;
            modal.space_dropdown_open = false;
            modal.template_dropdown_open = false;
            self.remove_overlays_matching(|k| {
                k == OverlayKind::CreateModal || k.is_create_modal_popover()
            });
            self.start_create_modal_fade(cx);
            cx.notify();
        }
    }

    pub fn close_modal_popovers(&mut self, cx: &mut Context<Self>) {
        if let Some(modal) = self.create_modal.as_mut() {
            if modal.picker_open || modal.space_dropdown_open || modal.template_dropdown_open {
                modal.picker_open = false;
                modal.space_dropdown_open = false;
                modal.template_dropdown_open = false;
                self.remove_overlays_matching(OverlayKind::is_create_modal_popover);
                self.animate_fade("cm-icon-pop", 0.0, cx);
                self.animate_fade("cm-space-dd", 0.0, cx);
                self.animate_fade("cm-tpl-dd", 0.0, cx);
                cx.notify();
            }
        }
    }

    pub fn set_modal_field(&mut self, field: CreateModalField, cx: &mut Context<Self>) {
        if let Some(modal) = self.create_modal.as_mut() {
            let kind = modal.kind;
            modal.focused_field = field;
            modal.picker_open = false;
            modal.space_dropdown_open = false;
            modal.template_dropdown_open = false;
            self.remove_overlays_matching(OverlayKind::is_create_modal_popover);
            let ring = create_modal_focus_ring(kind);
            let target_ctrl = match field {
                CreateModalField::Name => CreateModalControl::NameInput,
                CreateModalField::Description => CreateModalControl::DescriptionInput,
            };
            if let Some(idx) = ring.iter().position(|&c| c == target_ctrl) {
                self.overlays.set_focus_index(OverlayKind::CreateModal, idx);
            }
            self.overlays.set_keyboard_focus_visible(false);
            self.reset_caret_blink();
            cx.notify();
        }
    }

    pub fn toggle_modal_icon_picker(&mut self, cx: &mut Context<Self>) {
        let opened = if let Some(modal) = self.create_modal.as_mut() {
            modal.picker_open = !modal.picker_open;
            modal.space_dropdown_open = false;
            modal.template_dropdown_open = false;
            if modal.picker_open {
                modal.popover_progress = 0.0;
                true
            } else {
                false
            }
        } else {
            false
        };
        self.remove_overlays_matching(OverlayKind::is_create_modal_popover);
        self.fades.entry("cm-icon-pop".to_string()).or_insert(0.0);
        self.animate_fade("cm-icon-pop", if opened { 1.0 } else { 0.0 }, cx);
        self.animate_fade("cm-space-dd", 0.0, cx);
        self.animate_fade("cm-tpl-dd", 0.0, cx);
        if opened {
            self.push_overlay(OverlayKind::CreateModalIconPicker, 0);
            self.start_modal_popover_fade(cx);
        }
        cx.notify();
    }

    pub fn toggle_modal_space_dropdown(&mut self, cx: &mut Context<Self>) {
        let (opened, initial_idx) = if let Some(modal) = self.create_modal.as_mut() {
            modal.space_dropdown_open = !modal.space_dropdown_open;
            modal.picker_open = false;
            modal.template_dropdown_open = false;
            if modal.space_dropdown_open {
                modal.popover_progress = 0.0;
                let idx = match modal.kind {
                    CreateModalKind::Folder { space_id } => self
                        .spaces
                        .iter()
                        .position(|s| s.id == space_id)
                        .unwrap_or(0),
                    _ => 0,
                };
                (true, idx)
            } else {
                (false, 0)
            }
        } else {
            (false, 0)
        };
        self.remove_overlays_matching(OverlayKind::is_create_modal_popover);
        self.fades.entry("cm-space-dd".to_string()).or_insert(0.0);
        self.animate_fade("cm-space-dd", if opened { 1.0 } else { 0.0 }, cx);
        self.animate_fade("cm-icon-pop", 0.0, cx);
        self.animate_fade("cm-tpl-dd", 0.0, cx);
        if opened {
            self.push_overlay(OverlayKind::CreateModalSpaceDropdown, initial_idx);
            self.clear_fades_with_prefix("modal-sp-opt-");
            self.start_modal_popover_fade(cx);
        }
        cx.notify();
    }

    pub fn toggle_modal_template_dropdown(&mut self, cx: &mut Context<Self>) {
        let (opened, initial_idx) = if let Some(modal) = self.create_modal.as_mut() {
            modal.template_dropdown_open = !modal.template_dropdown_open;
            modal.picker_open = false;
            modal.space_dropdown_open = false;
            if modal.template_dropdown_open {
                modal.popover_progress = 0.0;
                let idx = NOTE_TEMPLATES
                    .iter()
                    .position(|t| t.id == modal.default_template)
                    .unwrap_or(0);
                (true, idx)
            } else {
                (false, 0)
            }
        } else {
            (false, 0)
        };
        self.remove_overlays_matching(OverlayKind::is_create_modal_popover);
        self.fades.entry("cm-tpl-dd".to_string()).or_insert(0.0);
        self.animate_fade("cm-tpl-dd", if opened { 1.0 } else { 0.0 }, cx);
        self.animate_fade("cm-icon-pop", 0.0, cx);
        self.animate_fade("cm-space-dd", 0.0, cx);
        if opened {
            self.push_overlay(OverlayKind::CreateModalTemplateDropdown, initial_idx);
            self.clear_fades_with_prefix("modal-tpl-opt-");
            self.start_modal_popover_fade(cx);
        }
        cx.notify();
    }

    fn start_modal_popover_fade(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let keep_going = this
                    .update(cx, |root, cx| {
                        let Some(modal) = root.create_modal.as_mut() else {
                            return false;
                        };
                        if !modal.picker_open
                            && !modal.space_dropdown_open
                            && !modal.template_dropdown_open
                        {
                            return false;
                        }
                        modal.popover_progress += (1.0 - modal.popover_progress) * 0.36;
                        if (1.0 - modal.popover_progress).abs() < 0.01 {
                            modal.popover_progress = 1.0;
                            cx.notify();
                            return false;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn set_modal_color(&mut self, idx: usize, cx: &mut Context<Self>) {
        if let Some(modal) = self.create_modal.as_mut() {
            modal.color_idx = idx.min(crate::theme::TAG_COLOR_COUNT - 1);
            cx.notify();
        }
    }

    pub fn set_modal_icon(&mut self, icon: &str, cx: &mut Context<Self>) {
        if let Some(modal) = self.create_modal.as_mut() {
            modal.icon = icon.to_string();
            modal.picker_open = false;
            self.remove_overlay(OverlayKind::CreateModalIconPicker);
            cx.notify();
        }
    }

    pub fn set_modal_space(&mut self, space_id: i64, cx: &mut Context<Self>) {
        if let Some(modal) = self.create_modal.as_mut() {
            modal.kind = CreateModalKind::Folder { space_id };
            modal.space_dropdown_open = false;
            self.remove_overlay(OverlayKind::CreateModalSpaceDropdown);
            self.animate_fade("cm-space-dd", 0.0, cx);
            cx.notify();
        }
    }

    pub fn set_modal_template(&mut self, template_id: &str, cx: &mut Context<Self>) {
        if let Some(modal) = self.create_modal.as_mut() {
            modal.default_template = template_id.to_string();
            modal.template_dropdown_open = false;
            self.remove_overlay(OverlayKind::CreateModalTemplateDropdown);
            self.animate_fade("cm-tpl-dd", 0.0, cx);
            cx.notify();
        }
    }

    pub fn submit_create_modal(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.create_modal.as_ref().cloned() else {
            return;
        };
        if modal.closing {
            return;
        }
        let name = modal.name.as_str().trim();
        if name.is_empty() {
            return;
        }
        let desc = modal.description.as_str().trim();
        let color = modal.color_idx.min(crate::theme::TAG_COLOR_COUNT - 1) as u32;
        let tpl = modal.default_template.as_str();
        match (modal.editing_id, modal.kind) {
            (Some(sid), CreateModalKind::Space) => {
                self.store
                    .update_space(sid, name, &modal.icon, color, desc, tpl);
                self.spaces = self.store.spaces();
                self.mark_home_events_dirty();
            }
            (Some(fid), CreateModalKind::Folder { space_id }) => {
                self.store
                    .update_folder(fid, space_id, name, &modal.icon, color, desc, tpl);
                self.folders = self.store.folders();
                self.mark_home_events_dirty();
            }
            (None, CreateModalKind::Space) => {
                let sid = self
                    .store
                    .create_space(name, &modal.icon, color, desc, tpl);
                self.spaces = self.store.spaces();
                self.mark_home_events_dirty();
                self.open_or_focus(TabTarget::Space(sid), cx);
            }
            (None, CreateModalKind::Folder { space_id }) => {
                let fid = self
                    .store
                    .create_folder(space_id, name, &modal.icon, color, desc, tpl);
                self.folders = self.store.folders();
                self.mark_home_events_dirty();
                self.open_or_focus(TabTarget::Folder(fid), cx);
            }
            (Some(sp_id), CreateModalKind::Speaker) => {
                let sp_color = (modal.color_idx % theme::SPEAKER_ACCENT_COUNT) as u32;
                self.store
                    .update_speaker_profile(sp_id, name, &modal.icon, sp_color);
                self.speakers = self.store.speakers();
                if let Some(session) = self.recording_session.as_ref() {
                    session.push_diarizer_sync(DiarizerSync::UpdateProfile {
                        speaker_id: sp_id,
                        name: name.to_string(),
                        color_idx: sp_color,
                        saved_profiles: self.speakers.clone(),
                    });
                }
                if let Some(mid) = self.active_meeting_id {
                    self.segments = self.store.segments_for_meeting(mid);
                    self.bump_transcript_segments_gen();
                }
            }
            (None, CreateModalKind::Speaker) => {
                let sp_color = (modal.color_idx % theme::SPEAKER_ACCENT_COUNT) as u32;
                let sp_id = self
                    .store
                    .create_speaker_with_icon(name, &modal.icon, sp_color, &[], 0);
                self.speakers = self.store.speakers();
                self.cancel_scroll_animation(SmoothScrollId::SpeakerClipsList);
                if self.last_speaker_clips_id != Some(sp_id) {
                    self.speaker_clips_scroll.set_offset(point(px(0.), px(0.)));
                }
                self.open_speaker_clips_id = Some(sp_id);
                self.last_speaker_clips_id = Some(sp_id);
                self.speaker_clips_popover_gen = self.speaker_clips_popover_gen.wrapping_add(1);
                self.animate_fade("sp-clips-pop", 1.0, cx);
                self.enroll_status = None;
                self.refresh_speaker_clips(sp_id, true, cx);
            }
        }
        self.close_create_modal(cx);
    }

    pub fn set_selected_asr(&mut self, id: &str, cx: &mut Context<Self>) {
        self.asr_select_gen = self.asr_select_gen.wrapping_add(1);
        let task_gen = self.asr_select_gen;
        let id_owned = id.to_string();
        let id_bg = id_owned.clone();
        cx.spawn(async move |this, cx| {
            let ready = cx
                .background_executor()
                .spawn(async move { models::is_model_downloaded(&id_bg) })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.model_readiness.insert(id_owned.clone(), ready);
                if root.asr_select_gen == task_gen && ready {
                    root.selected_asr = id_owned.clone();
                    root.store.set("model.asr", &id_owned);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn set_selected_llm(&mut self, id: &str, cx: &mut Context<Self>) {
        self.llm_select_gen = self.llm_select_gen.wrapping_add(1);
        let task_gen = self.llm_select_gen;
        let id_owned = id.to_string();
        let id_bg = id_owned.clone();
        cx.spawn(async move |this, cx| {
            let ready = cx
                .background_executor()
                .spawn(async move { models::is_model_downloaded(&id_bg) })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.model_readiness.insert(id_owned.clone(), ready);
                if root.llm_select_gen == task_gen && ready {
                    root.selected_llm = id_owned.clone();
                    root.store.set("model.llm", &id_owned);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn is_model_ready(&self, model_id: &str) -> bool {
        self.model_readiness.get(model_id).copied().unwrap_or(false)
    }

    pub fn refresh_model_readiness(&mut self, cx: &mut Context<Self>) {
        let Some(task_gen) = begin_model_readiness_refresh(
            &mut self.model_readiness_in_flight,
            &mut self.model_readiness_rerun_queued,
            &mut self.model_readiness_gen,
        ) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let refreshed = cx
                .background_executor()
                .spawn(async move { models::probe_all_models_readiness() })
                .await;
            let _ = this.update(cx, |root, cx| {
                let should_notify = apply_model_readiness_snapshot(
                    &mut root.model_readiness,
                    &mut root.model_readiness_loaded,
                    root.model_readiness_gen,
                    task_gen,
                    refreshed,
                );
                let should_rerun = finish_model_readiness_refresh(
                    &mut root.model_readiness_in_flight,
                    &mut root.model_readiness_rerun_queued,
                );
                if should_notify {
                    cx.notify();
                }
                if should_rerun {
                    root.refresh_model_readiness(cx);
                }
            });
        })
        .detach();
    }

    pub fn refresh_audio_devices(&mut self, cx: &mut Context<Self>) {
        let Some(task_gen) = begin_audio_devices_refresh(
            &mut self.audio_devices_in_flight,
            &mut self.audio_devices_rerun_queued,
            &mut self.audio_devices_gen,
        ) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let (ins, outs) = cx
                .background_executor()
                .spawn(async move { crate::audio::list_audio_devices() })
                .await;
            let _ = this.update(cx, |root, cx| {
                let should_notify = apply_audio_devices_snapshot(
                    &mut root.audio_inputs,
                    &mut root.audio_outputs,
                    &mut root.audio_devices_loaded,
                    root.audio_devices_gen,
                    task_gen,
                    ins,
                    outs,
                );
                let should_rerun = finish_audio_devices_refresh(
                    &mut root.audio_devices_in_flight,
                    &mut root.audio_devices_rerun_queued,
                );
                if should_notify {
                    cx.notify();
                }
                if should_rerun {
                    root.refresh_audio_devices(cx);
                }
            });
        })
        .detach();
    }

    pub fn open_models_folder(&mut self, cx: &mut Context<Self>) {
        models::open_models_folder();
        self.refresh_model_readiness(cx);
    }

    pub fn refresh_speaker_clips(
        &mut self,
        speaker_id: i64,
        require_open_popover: bool,
        cx: &mut Context<Self>,
    ) {
        let next_gen = self
            .speaker_clips_gen
            .get(&speaker_id)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        self.speaker_clips_gen.insert(speaker_id, next_gen);
        let popover_gen = self.speaker_clips_popover_gen;
        cx.spawn(async move |this, cx| {
            let refreshed = cx
                .background_executor()
                .spawn(async move { list_speaker_samples(speaker_id) })
                .await;
            let _ = this.update(cx, |root, cx| {
                let speaker_exists = root.speakers.iter().any(|s| s.id == speaker_id);
                if apply_speaker_clips_snapshot(
                    &mut root.speaker_clips_cache,
                    &root.speaker_clips_gen,
                    root.open_speaker_clips_id,
                    root.speaker_clips_popover_gen,
                    speaker_id,
                    next_gen,
                    require_open_popover,
                    popover_gen,
                    speaker_exists,
                    refreshed,
                ) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn uninstall_model(&mut self, model_id: &str, cx: &mut Context<Self>) {
        models::delete_model_files(model_id);
        self.model_readiness.insert(model_id.to_string(), false);
        if self
            .model_download_snapshot
            .as_ref()
            .is_some_and(|s| s.model_id == model_id)
        {
            self.model_download_snapshot = None;
        }
        cx.notify();
        self.refresh_model_readiness(cx);
    }

    // ---------- Meeting Editor & Transcript Controls ----------

    pub fn execute_slash_command(&mut self, cmd: SlashCommand, cx: &mut Context<Self>) {
        if let Some(sm) = self.slash_menu.take() {
            let prev = self.note_doc.to_markdown();
            let len_before = self.note_doc.blocks.len();
            if self.note_doc.apply_slash_command(sm.block_idx, sm.slash_col, cmd) {
                if self.note_doc.blocks.len() != len_before {
                    self.invalidate_note_block_layout();
                } else {
                    self.invalidate_note_block_height(sm.block_idx);
                }
                if cmd == SlashCommand::Speaker {
                    if !self.speakers.is_empty() {
                        self.cancel_scroll_animation(SmoothScrollId::SpeakerPickerMenu);
                        self.speaker_picker = Some(SpeakerPickerState {
                            block_idx: sm.block_idx,
                            col: self.note_doc.cursor_col,
                            selected: 0,
                            scroll_handle: ScrollHandle::new(),
                        });
                    } else {
                        self.note_doc.insert_str("@speaker[]");
                        self.invalidate_note_block_height(self.note_doc.cursor_block);
                        if self.note_doc.cursor_col > 0 {
                            self.note_doc.cursor_col -= 1;
                        }
                        self.push_undo(prev);
                        self.redo_stack.clear();
                        self.save_active_notes(cx);
                    }
                } else {
                    self.push_undo(prev);
                    self.redo_stack.clear();
                    self.save_active_notes(cx);
                }
            }
            self.reset_caret_blink();
            cx.notify();
        }
    }

    pub fn insert_speaker_chip(&mut self, name: &str, cx: &mut Context<Self>) {
        let prev = self.note_doc.to_markdown();
        let len_before = self.note_doc.blocks.len();
        if let Some(sp) = self.speaker_picker.take() {
            self.cancel_scroll_animation(SmoothScrollId::SpeakerPickerMenu);
            self.note_doc.cursor_block = sp.block_idx.min(self.note_doc.blocks.len().saturating_sub(1));
            let max_col = self.note_doc.blocks[self.note_doc.cursor_block]
                .text
                .chars()
                .count();
            self.note_doc.cursor_col = sp.col.min(max_col);
            self.note_doc.anchor = None;
        }
        self.note_doc.insert_str(&format!("@speaker[{name}] "));
        if self.note_doc.blocks.len() != len_before {
            self.invalidate_note_block_layout();
        } else {
            self.invalidate_note_block_height(self.note_doc.cursor_block);
        }
        self.push_undo(prev);
        self.redo_stack.clear();
        self.save_active_notes(cx);
        self.focus_target = FocusTarget::Notes;
        self.reset_caret_blink();
        cx.notify();
    }

    fn clear_page_hover_fades(&mut self) {
        for prefix in [
            "sp-row-hov-",
            "sp-clips-hov-",
            "sp-edit-hov-",
            "sp-del-hov-",
            "sp-detail-",
            "sp-note-row-",
            "sp-pop-",
            "col-icon-badge-hov",
            "col-desc-btn",
            "speakers-add-btn",
            "speakers-dl-btn",
            "row-hov-",
            "row-del-",
        ] {
            self.clear_fades_with_prefix(prefix);
        }
    }

    pub fn open_speaker_page(&mut self, speaker_id: i64, cx: &mut Context<Self>) {
        if self.open_speaker_clips_id.is_some() {
            self.open_speaker_clips_id = None;
            self.cancel_scroll_animation(SmoothScrollId::SpeakerClipsList);
            self.animate_fade("sp-clips-pop", 0.0, cx);
        }
        self.clear_page_hover_fades();
        self.speaker_brief_status = None;
        self.speaker_brief_bullet_times.clear();
        self.open_or_focus(TabTarget::Speaker(speaker_id), cx);
    }

    fn begin_speaker_brief_banner_exit(
        &mut self,
        speaker_id: i64,
        mut steps: Vec<EnhanceStep>,
        frozen_elapsed_secs: f32,
        cx: &mut Context<Self>,
    ) {
        if self.reduced_motion_enabled() || steps.is_empty() {
            self.speaker_brief_banner_exit = None;
            cx.notify();
            return;
        }
        for s in &mut steps {
            s.active = false;
        }
        let started_at = Instant::now();
        self.speaker_brief_banner_exit = Some(EnhanceBannerExit {
            meeting_id: speaker_id,
            steps,
            frozen_elapsed_secs,
            started_at,
        });
        cx.notify();

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let keep_going = this
                    .update(cx, |root, cx| {
                        let Some(exit) = root.speaker_brief_banner_exit.as_ref() else {
                            return false;
                        };
                        if exit.started_at != started_at {
                            return false;
                        }
                        if exit.started_at.elapsed().as_secs_f32() >= ENHANCE_BANNER_EXIT_TOTAL_SECS
                        {
                            root.speaker_brief_banner_exit = None;
                            cx.notify();
                            return false;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn push_or_update_speaker_brief_step(
        &mut self,
        kind: EnhanceStepKind,
        label: impl Into<String>,
        detail: Option<String>,
    ) {
        let label = label.into();
        if let Some(existing) = self.speaker_brief_steps.iter_mut().find(|s| s.kind == kind) {
            existing.label = label;
            if detail.is_some() {
                existing.detail = detail;
            }
            existing.active = true;
            return;
        }
        for prev in &mut self.speaker_brief_steps {
            if prev.active {
                prev.active = false;
                match prev.kind {
                    EnhanceStepKind::LoadModel => {
                        prev.label = "Loaded local model".to_string();
                        if prev.detail.is_none() {
                            prev.detail = self.speaker_brief_backend_label.clone();
                        }
                    }
                    EnhanceStepKind::ReadContext => {
                        prev.label = "Read recent conversations".to_string();
                        if !self.speaker_brief_context_summary.is_empty() {
                            prev.detail = Some(self.speaker_brief_context_summary.clone());
                        }
                    }
                    EnhanceStepKind::Draft => {
                        prev.label = "Drafted catch-up".to_string();
                    }
                    EnhanceStepKind::WriteNotes => {
                        prev.label = "Wrote catch-up".to_string();
                    }
                    EnhanceStepKind::GroundCitations => {}
                }
            }
        }
        self.speaker_brief_steps.push(EnhanceStep {
            kind,
            label,
            detail,
            active: true,
            appeared_at: Instant::now(),
        });
    }

    fn apply_speaker_brief_status_to_steps(&mut self, msg: &str) {
        let trimmed = msg.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(backend) = trimmed.strip_prefix("Loaded model · ") {
            let nice = if backend.eq_ignore_ascii_case("GPU") {
                if cfg!(target_os = "macos") {
                    "Metal GPU"
                } else {
                    "Vulkan GPU"
                }
            } else {
                backend
            };
            self.speaker_brief_backend_label = Some(nice.to_string());
            if let Some(s) = self
                .speaker_brief_steps
                .iter_mut()
                .find(|s| s.kind == EnhanceStepKind::LoadModel)
            {
                s.detail = Some(nice.to_string());
            }
        } else if trimmed.starts_with("Loading model on CPU") {
            self.speaker_brief_backend_label = Some("CPU".to_string());
            self.push_or_update_speaker_brief_step(
                EnhanceStepKind::LoadModel,
                "Loading local model",
                Some("CPU fallback".to_string()),
            );
        } else if trimmed.starts_with("Loading local model") {
            self.push_or_update_speaker_brief_step(
                EnhanceStepKind::LoadModel,
                "Loading local model",
                None,
            );
        } else if trimmed.starts_with("Preparing notes") {
            let detail = (!self.speaker_brief_context_summary.is_empty())
                .then(|| self.speaker_brief_context_summary.clone());
            self.push_or_update_speaker_brief_step(
                EnhanceStepKind::ReadContext,
                "Reading recent conversations",
                detail,
            );
        } else if let Some(pct) = trimmed.strip_prefix("Reading transcript · ") {
            let detail = if !self.speaker_brief_context_summary.is_empty() {
                Some(format!("{} · {pct}", self.speaker_brief_context_summary))
            } else {
                Some(pct.to_string())
            };
            self.push_or_update_speaker_brief_step(
                EnhanceStepKind::ReadContext,
                "Reading recent conversations",
                detail,
            );
        } else if trimmed.starts_with("Drafting enhanced notes") {
            self.push_or_update_speaker_brief_step(
                EnhanceStepKind::Draft,
                "Drafting catch-up",
                None,
            );
        } else if trimmed.starts_with("Writing enhanced notes") {
            self.push_or_update_speaker_brief_step(
                EnhanceStepKind::WriteNotes,
                "Writing catch-up",
                None,
            );
        }
    }

    pub fn cancel_speaker_brief(&mut self, cx: &mut Context<Self>) {
        let mut had_pending = false;
        if self.speaker_brief_start_pending.take().is_some() {
            self.speaker_brief_start_gen = self.speaker_brief_start_gen.wrapping_add(1);
            self.speaker_brief_status = None;
            had_pending = true;
        }
        if let Some(session) = self.speaker_brief_session.take() {
            let sp_id = session.meeting_id;
            let frozen_steps = std::mem::take(&mut self.speaker_brief_steps);
            let frozen_secs = self.speaker_brief_started_at.elapsed().as_secs_f32();
            session.stop();
            self.speaker_brief_stream.clear();
            self.speaker_brief_status = None;
            self.begin_speaker_brief_banner_exit(sp_id, frozen_steps, frozen_secs, cx);
        } else if had_pending {
            cx.notify();
        }
    }

    pub fn refresh_speaker_brief(&mut self, speaker_id: i64, cx: &mut Context<Self>) {
        if !self.speakers.iter().any(|s| s.id == speaker_id) {
            return;
        }
        if let Some(prev) = self.speaker_brief_session.take() {
            prev.stop();
            self.speaker_brief_steps.clear();
        }
        let start_gen = begin_pending_id(
            &mut self.speaker_brief_start_pending,
            &mut self.speaker_brief_start_gen,
            speaker_id,
        );
        let llm_id = self.selected_llm.clone();
        let llm_id_bg = llm_id.clone();
        self.speaker_brief_status = Some("Verifying local model…".to_string());
        cx.notify();

        cx.spawn(async move |this, cx| {
            let (downloaded, gguf_path) = cx
                .background_executor()
                .spawn(async move {
                    let downloaded = models::is_model_downloaded(&llm_id_bg);
                    let path = if downloaded {
                        models::llm_gguf_path(&llm_id_bg)
                    } else {
                        None
                    };
                    (downloaded, path)
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.model_readiness
                    .insert(llm_id.clone(), downloaded && gguf_path.is_some());
                if !complete_pending_id(
                    &mut root.speaker_brief_start_pending,
                    root.speaker_brief_start_gen,
                    speaker_id,
                    start_gen,
                ) {
                    return;
                }
                if root.speaker_brief_session.is_some() {
                    return;
                }
                let Some(gguf_path) = gguf_path.filter(|_| downloaded) else {
                    root.speaker_brief_status = Some(
                        "Download an Enhanced Notes model in Local Models to generate catch-up briefs."
                            .to_string(),
                    );
                    cx.notify();
                    return;
                };
                root.begin_speaker_brief_session(speaker_id, gguf_path, cx);
            });
        })
        .detach();
    }

    fn begin_speaker_brief_session(
        &mut self,
        speaker_id: i64,
        gguf_path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        let Some(sp) = self.speakers.iter().find(|s| s.id == speaker_id).cloned() else {
            self.speaker_brief_status = None;
            cx.notify();
            return;
        };

        let recent_context = self
            .store
            .recent_speaker_transcript_context(speaker_id, 6);
        let mention_needle = format!("@{}", sp.name.to_ascii_lowercase());
        let mut mentioned_notes: Vec<(String, i64, String)> = self
            .meetings
            .iter()
            .filter(|m| {
                m.raw_notes.to_ascii_lowercase().contains(&mention_needle)
                    || m.enhanced_notes
                        .to_ascii_lowercase()
                        .contains(&mention_needle)
            })
            .map(|m| {
                let body = if !m.enhanced_notes.trim().is_empty() {
                    m.enhanced_notes.clone()
                } else {
                    m.raw_notes.clone()
                };
                let snippet: String = body.chars().take(1200).collect();
                (m.title.clone(), m.created_at, snippet)
            })
            .collect();
        mentioned_notes.sort_by(|a, b| b.1.cmp(&a.1));
        mentioned_notes.truncate(4);

        if recent_context.is_empty() && mentioned_notes.is_empty() {
            self.speaker_brief_status = Some(format!(
                "No transcripts or mentions for {} yet.",
                sp.name
            ));
            cx.notify();
            return;
        }

        let total_lines: usize = recent_context.iter().map(|(_, _, l)| l.len()).sum();
        let total_sources = recent_context.len().max(mentioned_notes.len());
        self.speaker_brief_context_summary = if total_lines > 0 {
            format!(
                "{total_lines} lines across {} {}",
                recent_context.len(),
                if recent_context.len() == 1 {
                    "note"
                } else {
                    "notes"
                }
            )
        } else {
            format!(
                "{total_sources} {}",
                if total_sources == 1 { "note" } else { "notes" }
            )
        };
        self.speaker_brief_backend_label = None;
        self.speaker_brief_banner_exit = None;
        self.speaker_brief_bullet_times.clear();
        self.speaker_brief_stream.clear();
        self.speaker_brief_status = Some("Loading local model…".to_string());
        self.speaker_brief_started_at = Instant::now();
        self.speaker_brief_steps = vec![EnhanceStep {
            kind: EnhanceStepKind::LoadModel,
            label: "Loading local model".to_string(),
            detail: None,
            active: true,
            appeared_at: Instant::now(),
        }];
        self.speaker_brief_session = Some(EnhanceSession::start_speaker_brief(
            speaker_id,
            gguf_path,
            sp.name.clone(),
            recent_context,
            mentioned_notes,
        ));
        cx.notify();

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(32))
                    .await;
                let keep_going = this
                    .update(cx, |root, cx| {
                        let Some(session) = root.speaker_brief_session.as_ref() else {
                            return false;
                        };
                        if session.meeting_id != speaker_id {
                            return false;
                        }
                        let events = session.drain_events();
                        let mut finished = false;
                        let mut state_changed = false;
                        for ev in events {
                            match ev {
                                EnhanceEvent::Status(msg) => {
                                    root.apply_speaker_brief_status_to_steps(&msg);
                                    root.speaker_brief_status =
                                        if msg.is_empty() { None } else { Some(msg) };
                                    state_changed = true;
                                }
                                EnhanceEvent::Token(tok) => {
                                    root.speaker_brief_stream.push_str(&tok);
                                    let bullet_cnt = root
                                        .speaker_brief_stream
                                        .lines()
                                        .filter(|l| {
                                            let tr = l.trim();
                                            !tr.is_empty() && !tr.starts_with('#')
                                        })
                                        .count()
                                        .min(3);
                                    while root.speaker_brief_bullet_times.len() < bullet_cnt {
                                        root.speaker_brief_bullet_times.push(Instant::now());
                                    }
                                    state_changed = true;
                                }
                                EnhanceEvent::Finished(final_text) => {
                                    root.speaker_brief_status = None;
                                    let frozen_secs =
                                        root.speaker_brief_started_at.elapsed().as_secs_f32();
                                    let mut frozen_steps =
                                        std::mem::take(&mut root.speaker_brief_steps);
                                    for s in &mut frozen_steps {
                                        s.active = false;
                                        if s.kind == EnhanceStepKind::WriteNotes {
                                            s.label = "Wrote catch-up".to_string();
                                        }
                                    }
                                    if !final_text.trim().is_empty() {
                                        let now_ts = chrono::Local::now().timestamp();
                                        root.store.set_speaker_brief(
                                            speaker_id,
                                            &final_text,
                                            now_ts,
                                        );
                                        root.speaker_briefs_cache
                                            .insert(speaker_id, (final_text, now_ts));
                                    }
                                    root.speaker_brief_stream.clear();
                                    root.begin_speaker_brief_banner_exit(
                                        speaker_id,
                                        frozen_steps,
                                        frozen_secs,
                                        cx,
                                    );
                                    state_changed = true;
                                    finished = true;
                                }
                                EnhanceEvent::Error(err) => {
                                    root.speaker_brief_steps.clear();
                                    root.speaker_brief_status = Some(err);
                                    root.speaker_brief_stream.clear();
                                    state_changed = true;
                                    finished = true;
                                }
                            }
                        }
                        if finished {
                            root.speaker_brief_session = None;
                        }
                        if Self::should_notify_speaker_brief_tick(
                            root.active_page.as_ref(),
                            speaker_id,
                            finished,
                        ) && (!root.reduced_motion_enabled() || state_changed || finished)
                        {
                            cx.notify();
                        }
                        !finished
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn open_speaker_from_chip(&mut self, name: &str, cx: &mut Context<Self>) {
        let matched_id = self
            .speakers
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(name))
            .map(|s| s.id);
        if let Some(sp_id) = matched_id {
            self.open_speaker_page(sp_id, cx);
        } else {
            self.open_or_focus(TabTarget::Speakers, cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn commit_at_date_suggestion(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(am) = self.at_menu.take() else {
            return;
        };
        let Some(query) = self.note_doc.at_query(am.block_idx, am.at_col) else {
            cx.notify();
            return;
        };
        let today = chrono::Local::now().date_naive();
        let suggs = crate::events::parse_at_date_suggestions(&query, today);
        let Some(chosen) = suggs.get(index).or_else(|| suggs.first()).cloned() else {
            cx.notify();
            return;
        };

        let prev = self.note_doc.to_markdown();
        if let Some(b) = self.note_doc.blocks.get_mut(am.block_idx) {
            let s_byte = NoteDoc::byte_index_at(&b.text, am.at_col);
            let e_byte = NoteDoc::byte_index_at(&b.text, self.note_doc.cursor_col);
            let token = format!("@{}", chosen.schedule.format_chip(today));
            let token_chars = token.chars().count();
            let needs_trailing_space = b
                .text
                .get(e_byte..)
                .is_none_or(|rest| !rest.starts_with(char::is_whitespace));
            let replacement = if needs_trailing_space {
                format!("{token} ")
            } else {
                token
            };
            b.text.replace_range(s_byte..e_byte, &replacement);
            let checked = match b.kind {
                super::note_editor::BlockKind::Checklist { checked } => Some(checked),
                super::note_editor::BlockKind::Event { checked } => checked,
                _ => None,
            };
            b.kind = super::note_editor::BlockKind::Event { checked };
            b.schedule = Some(chosen.schedule);
            b.event_span = Some((am.at_col, am.at_col + token_chars));
            b.trailing_text.clear();
            self.note_doc.cursor_block = am.block_idx;
            self.note_doc.cursor_col = am.at_col + token_chars + usize::from(needs_trailing_space);
            self.note_doc.anchor = None;
        }
        self.event_edit_block = None;
        self.event_edit_stage = 0;
        self.invalidate_note_block_height(am.block_idx);
        self.push_undo(prev);
        self.redo_stack.clear();
        self.save_active_notes(cx);
        self.mark_home_events_dirty();
        self.reset_caret_blink();
        cx.notify();
    }

    pub fn begin_note_block_select(
        &mut self,
        idx: usize,
        click_x: f32,
        click_y: f32,
        click_count: usize,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_rendered_chips = (self.focus_target != FocusTarget::Notes
            || self.note_doc.cursor_block != idx)
            && self.note_doc.block_selection_cols(idx).is_none();
        if self.focus_target == FocusTarget::Title {
            self.commit_placeholder_title_if_empty();
        }
        // Clicking the event title before `@[date]` exits trailing-text mode
        self.event_edit_stage = 0;
        self.event_edit_block = None;
        self.folder_picker_open = false;
        self.remove_overlay(OverlayKind::FolderPicker);
        self.slash_menu = None;
        self.at_menu = None;
        self.close_speaker_picker();
        self.close_menu(cx);
        self.focus_target = FocusTarget::Notes;
        if click_count >= 3 {
            self.note_doc.select_block(idx);
            self.note_selecting = false;
        } else {
            let col = if let Some(b) = self.note_doc.blocks.get(idx) {
                let (ox, oy, w, _) = self
                    .block_text_bounds
                    .borrow()
                    .get(&idx)
                    .copied()
                    .unwrap_or((click_x, click_y, 0.0, click_y));
                let rel_x = (click_x - ox).max(0.0);
                let rel_y = (click_y - oy).max(0.0);
                if was_rendered_chips && has_speaker_chips(&b.text) {
                    col_for_pos_in_speaker_chip_block(
                        window,
                        &b.text,
                        b.kind.heading_level(),
                        rel_x,
                        rel_y,
                        w,
                    )
                } else {
                    col_for_pos_in_block(
                        window,
                        &b.text,
                        b.kind.heading_level(),
                        rel_x,
                        rel_y,
                        w,
                    )
                }
            } else {
                0
            };
            if click_count == 2 {
                self.note_doc.select_word_at(idx, col);
                self.note_selecting = false;
            } else if let Some(anchor_pos) = if click_count == 1 && !shift {
                self.is_pos_in_event_span(idx, click_x, click_y, window)
            } else {
                None
            } {
                // Act like a clickable button: open the event popover WITHOUT placing a text caret inside `@date`.
                self.note_selecting = false;
                self.open_event_modal_for_current_note_block_at(
                    idx,
                    false,
                    Some(anchor_pos),
                    cx,
                );
                return;
            } else {
                self.note_doc.set_cursor(idx, col, shift);
                self.note_selecting = true;
            }
        }
        self.reset_caret_blink();
        cx.notify();
    }

    /// Returns `Some((anchor_x, anchor_bottom_y))` if `(px_x, px_y)` lies directly over
    /// block `idx`'s committed inline `@date` token, or `None` otherwise.
    fn is_pos_in_event_span(
        &self,
        idx: usize,
        px_x: f32,
        px_y: f32,
        window: &mut Window,
    ) -> Option<(f32, f32)> {
        let b = self.note_doc.blocks.get(idx)?;
        let (es, ee) = b.event_span?;
        let (ox, oy, w, _) = self.block_text_bounds.borrow().get(&idx).copied()?;
        let scale = window.rem_size().as_f32() / 16.0;
        let heading_level = b.kind.heading_level();
        let key = EventSpanGeometryKey::new(idx, &b.text, heading_level, (es, ee), w, scale);

        if let Some(cached) = self.event_span_geometry_cache.borrow().get(&idx).copied() {
            if cached.key == key {
                return cached.hit_test(ox, oy, px_x, px_y);
            }
        }

        let (base_size, base_line_h, weight) = match heading_level {
            1 => (17.5, 26.0, FontWeight::BOLD),
            2 => (15.0, 23.0, FontWeight::SEMIBOLD),
            _ => (14.5, 22.0, FontWeight::NORMAL),
        };
        let line_h = base_line_h * scale;
        let s_b = NoteDoc::byte_index_at(&b.text, es);
        let e_b = NoteDoc::byte_index_at(&b.text, ee);
        let font = Font {
            family: FONT_UI.into(),
            features: FontFeatures::default(),
            fallbacks: None,
            weight,
            style: FontStyle::Normal,
        };
        let run = TextRun {
            len: b.text.len(),
            font,
            color: rgba(0xffffffff).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let wrap_opt = if w > 10.0 { Some(px(w)) } else { None };
        let lines = window
            .text_system()
            .shape_text(
                b.text.clone().into(),
                px(base_size * scale),
                &[run],
                wrap_opt,
                None,
            )
            .ok()?;
        let wl = lines.first()?;
        let p0 = wl.position_for_index(s_b, px(line_h))?;
        let p1 = wl.position_for_index(e_b, px(line_h))?;
        let cached = CachedEventSpanGeometry {
            key,
            x0: p0.x.as_f32(),
            y0: p0.y.as_f32(),
            x1: p1.x.as_f32(),
            y1: p1.y.as_f32(),
            line_h,
        };
        self.event_span_geometry_cache
            .borrow_mut()
            .insert(idx, cached);
        cached.hit_test(ox, oy, px_x, px_y)
    }

    pub fn update_event_span_hover(
        &mut self,
        idx: usize,
        move_x: f32,
        move_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inside = self.is_pos_in_event_span(idx, move_x, move_y, window).is_some();
        let key = format!("evt-span-hov-{idx}");
        let target = if inside { 1.0 } else { 0.0 };
        let cur = self
            .fade_targets
            .get(&key)
            .copied()
            .unwrap_or_else(|| self.fade(&key));
        if (cur - target).abs() > 0.001 {
            self.animate_fade(&key, target, cx);
        }
    }

    pub fn clear_event_span_hover(&mut self, idx: usize, cx: &mut Context<Self>) {
        let key = format!("evt-span-hov-{idx}");
        let cur = self
            .fade_targets
            .get(&key)
            .copied()
            .unwrap_or_else(|| self.fade(&key));
        if cur > 0.001 {
            self.animate_fade(&key, 0.0, cx);
        }
    }

    pub fn drag_extend_note_select(
        &mut self,
        idx: usize,
        move_x: f32,
        move_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.note_selecting || self.focus_target != FocusTarget::Notes {
            return;
        }
        let col = if let Some(b) = self.note_doc.blocks.get(idx) {
            let (ox, oy, w, _) = self
                .block_text_bounds
                .borrow()
                .get(&idx)
                .copied()
                .unwrap_or((move_x, move_y, 0.0, move_y));
            col_for_pos_in_block(
                window,
                &b.text,
                b.kind.heading_level(),
                (move_x - ox).max(0.0),
                (move_y - oy).max(0.0),
                w,
            )
        } else {
            0
        };
        if self.note_doc.cursor_block != idx || self.note_doc.cursor_col != col {
            self.note_doc.set_cursor(idx, col, true);
            cx.notify();
        }
    }

    /// Global drag-select across margins: resolves whichever block is closest to `pos.y`
    /// (clamping to first/last block when above/below) and computes the column from `(pos.x, pos.y)`.
    fn drag_extend_note_from_point(
        &mut self,
        pos: Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.note_selecting || self.focus_target != FocusTarget::Notes {
            return;
        }
        let y = pos.y.as_f32();
        let x = pos.x.as_f32();
        let best_idx = {
            let map = self.block_text_bounds.borrow();
            let mut best: Option<(usize, f32)> = None;
            for (&idx, &(_, top, _, bottom)) in map.iter() {
                if idx >= self.note_doc.blocks.len() {
                    continue;
                }
                let dist = if y < top {
                    top - y
                } else if y > bottom {
                    y - bottom
                } else {
                    0.0
                };
                if best.is_none_or(|(_, bd)| dist < bd) {
                    best = Some((idx, dist));
                }
            }
            best.map(|(i, _)| i)
        };
        if let Some(idx) = best_idx {
            self.drag_extend_note_select(idx, x, y, window, cx);
        }
    }

    pub fn set_window_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.window_active != active {
            self.window_active = active;
            if active {
                self.reset_caret_blink();
            }
            cx.notify();
        }
    }

    pub fn caret_visible(&self) -> bool {
        if !self.window_active {
            return false;
        }
        if self.reduced_motion_enabled() {
            return true;
        }
        ((self.caret_blink_epoch.elapsed().as_millis() / 530) % 2) == 0
    }

    pub fn reset_caret_blink(&mut self) {
        self.caret_blink_epoch = Instant::now();
        self.last_caret_visible = true;
    }

    fn next_caret_blink_delay(&self) -> Duration {
        const PERIOD_MS: u128 = 530;
        let elapsed_ms = self.caret_blink_epoch.elapsed().as_millis();
        let rem_ms = PERIOD_MS - (elapsed_ms % PERIOD_MS);
        Duration::from_millis(rem_ms.max(1) as u64)
    }

    /// True when no modal/popover dialog is currently open on top of the main view.
    fn no_modal_open(&self) -> bool {
        self.create_modal.as_ref().is_none_or(|m| m.closing)
            && self.speaker_merge_modal.as_ref().is_none_or(|m| m.closing)
            && !self.settings_modal_open
            && self.delete_modal.is_none()
            && self.event_modal.is_none()
    }

    /// True only when no modal or overlay is occluding the main page's text inputs.
    fn background_inputs_active(&self) -> bool {
        self.no_modal_open() && self.overlays.is_empty()
    }

    fn has_active_caret(&self, window: &Window) -> bool {
        self.has_active_caret_for_focus(window.is_window_active(), self.focus.is_focused(window))
    }

    fn has_active_caret_for_focus(&self, window_active: bool, root_focused: bool) -> bool {
        if !window_active || !root_focused {
            return false;
        }
        if (!self.license_snapshot.is_unlocked() || self.license_snapshot.show_initial_prompt)
            && self.license_input_focused
        {
            return true;
        }
        if let Some(modal) = self.create_modal.as_ref() {
            return !modal.closing
                && (modal.focused_field == CreateModalField::Name
                    || (modal.focused_field == CreateModalField::Description
                        && modal.kind != CreateModalKind::Speaker));
        }
        if let Some(modal) = self.speaker_merge_modal.as_ref() {
            return !modal.closing && matches!(modal.target, SpeakerMergeTarget::NewSpeaker);
        }
        if self.settings_modal_open {
            return self.settings_tab == SettingsTab::Dictionary
                || (self.settings_tab == SettingsTab::Calendar
                    && self.cal_feed_focus != CalFeedField::None)
                || (self.settings_tab == SettingsTab::VoiceTyping
                    && self.voice_typing_subpage == VoiceTypingSubpage::Replacements)
                || (self.settings_tab == SettingsTab::Billing
                    && self.license_input_focused
                    && !self.license_snapshot.is_licensed());
        }
        if self.delete_modal.is_some() {
            return false;
        }
        if self.event_modal.is_some() {
            return true;
        }
        if !self.overlays.is_empty() {
            return false;
        }
        if !matches!(self.current_target(), Some(TabTarget::Meeting(_)))
            || self.active_meeting_id.is_none()
        {
            return false;
        }
        match self.focus_target {
            FocusTarget::Title => self.title_selection_range().is_none(),
            FocusTarget::Notes => self.view_mode == NoteViewMode::MyNotes,
            FocusTarget::TranscriptSearch => self.transcript_search_open,
            FocusTarget::SpeakerName => false,
            FocusTarget::DiarizeCount => self.diarize_menu_open && self.diarize_count_editor_open,
        }
    }

    fn sync_blink_loop(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.reduced_motion_enabled() || !self.has_active_caret(window) {
            self.blink_task = None;
            self.last_caret_visible = true;
            return;
        }
        if self.blink_task.is_some() {
            return;
        }
        self.last_caret_visible = self.caret_visible();
        let initial_delay = self.next_caret_blink_delay();
        self.blink_task = Some(cx.spawn_in(window, async move |this, cx| {
            let mut delay = initial_delay;
            loop {
                cx.background_executor().timer(delay).await;
                let next_delay = this
                    .update_in(cx, |root, window, cx| {
                        if !root.has_active_caret(window) {
                            root.blink_task = None;
                            return None;
                        }
                        let vis = root.caret_visible();
                        if vis != root.last_caret_visible {
                            root.last_caret_visible = vis;
                            cx.notify();
                        }
                        Some(root.next_caret_blink_delay())
                    })
                    .ok()
                    .flatten();
                let Some(next) = next_delay else {
                    break;
                };
                delay = next;
            }
        }));
    }

    fn sync_view_tab_expands(&mut self, cx: &mut Context<Self>) {
        self.animate_fade(
            "vtab-exp-notes",
            if self.view_mode == NoteViewMode::MyNotes { 1.0 } else { 0.0 },
            cx,
        );
        self.animate_fade(
            "vtab-exp-enhanced",
            if self.view_mode == NoteViewMode::Enhanced { 1.0 } else { 0.0 },
            cx,
        );
        self.animate_fade(
            "vtab-exp-transcript",
            if self.view_mode == NoteViewMode::Transcript { 1.0 } else { 0.0 },
            cx,
        );
    }

    fn schedule_meeting_scroll_bottom(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(10))
                .await;
            let _ = this.update(cx, |r, cx| {
                let new_max = r.meeting_scroll.max_offset().y.as_f32().max(0.0);
                r.cancel_scroll_animation(SmoothScrollId::Meeting);
                r.meeting_scroll.set_offset(point(px(0.0), px(-new_max)));
                r.transcript_scroll_pending = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn animate_live_bubble(&mut self, cx: &mut Context<Self>) {
        if self.reduced_motion_enabled() {
            self.live_bubble_size = self.live_bubble_target.get();
            self.live_bubble_animating = false;
            cx.notify();
            return;
        }
        if self.live_bubble_animating {
            return;
        }
        self.live_bubble_animating = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let keep_going = this
                    .update(cx, |root, cx| {
                        let (tw, th) = root.live_bubble_target.get();
                        let dw = tw - root.live_bubble_size.0;
                        let dh = th - root.live_bubble_size.1;
                        if dw.abs() < 0.4 && dh.abs() < 0.4 {
                            root.live_bubble_size = (tw, th);
                            root.live_bubble_animating = false;
                            cx.notify();
                            return false;
                        }
                        root.live_bubble_size.0 += dw * 0.22;
                        root.live_bubble_size.1 += dh * 0.22;
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn cancel_sticky_ts_animation(&mut self) {
        self.sticky_ts_animating = false;
        self.sticky_ts_last_frame = None;
    }

    fn step_sticky_ts_frame(&mut self, dt: f32, cx: &mut Context<Self>) -> bool {
        if !self.sticky_ts_animating {
            return false;
        }
        if self.view_mode != NoteViewMode::Transcript {
            self.cancel_sticky_ts_animation();
            return false;
        }
        let target = self.sticky_ts_target_y.get();
        let cur = self.sticky_ts_display_y.get();
        let diff = target - cur;
        if diff.abs() < 0.35 {
            self.sticky_ts_display_y.set(target);
            self.cancel_sticky_ts_animation();
            return false;
        }
        let safe_dt = if dt.is_finite() { dt } else { 0.0 };
        let alpha = exp_settle_alpha(safe_dt, STICKY_TS_TAU);
        let next = cur + diff * alpha;
        if (target - next).abs() < 0.35 {
            self.sticky_ts_display_y.set(target);
            self.cancel_sticky_ts_animation();
            cx.notify();
            return false;
        }
        self.sticky_ts_display_y.set(next);
        cx.notify();
        true
    }

    fn schedule_sticky_ts_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sticky_ts_animating || self.sticky_ts_frame_scheduled {
            return;
        }
        self.sticky_ts_frame_scheduled = true;
        if self.sticky_ts_last_frame.is_none() {
            self.sticky_ts_last_frame = Some(Instant::now());
        }
        cx.on_next_frame(window, |this, window, cx| {
            this.sticky_ts_frame_scheduled = false;
            if !this.sticky_ts_animating {
                return;
            }
            let now = Instant::now();
            let dt = this
                .sticky_ts_last_frame
                .replace(now)
                .map(|last| now.saturating_duration_since(last).as_secs_f32())
                .unwrap_or(1.0 / 60.0)
                .clamp(0.0, SCROLL_ANIM_MAX_DT);
            if this.step_sticky_ts_frame(dt, cx) {
                this.schedule_sticky_ts_frame(window, cx);
            }
        });
    }

    fn animate_sticky_ts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.view_mode != NoteViewMode::Transcript {
            self.cancel_sticky_ts_animation();
            return;
        }
        let target = self.sticky_ts_target_y.get();
        let cur = self.sticky_ts_display_y.get();
        if self.reduced_motion_enabled() || (target - cur).abs() < 0.35 {
            self.sticky_ts_display_y.set(target);
            self.cancel_sticky_ts_animation();
            if (target - cur).abs() >= 0.35 {
                cx.notify();
            }
            return;
        }
        if !self.sticky_ts_animating {
            self.sticky_ts_animating = true;
            self.sticky_ts_last_frame = Some(Instant::now());
        }
        self.schedule_sticky_ts_frame(window, cx);
    }

    fn set_view_mode(&mut self, mode: NoteViewMode, cx: &mut Context<Self>) {
        self.view_mode = mode;
        self.sticky_ts_last_idx.set(None);
        self.sticky_ts_display_y.set(11.0);
        self.sticky_ts_target_y.set(11.0);
        self.cancel_sticky_ts_animation();
        self.cancel_scroll_animation(SmoothScrollId::Meeting);
        if mode == NoteViewMode::Transcript {
            self.transcript_scroll_pending = true;
            self.schedule_meeting_scroll_bottom(cx);
        } else {
            self.transcript_scroll_pending = false;
            self.meeting_scroll.set_offset(point(px(0.), px(0.)));
        }
        if mode != NoteViewMode::Enhanced {
            self.close_enhanced_menu(cx);
        }
        if self.copy_menu_open {
            self.close_copy_menu(cx);
        }
        if self.diarize_menu_open {
            self.close_diarize_menu(cx);
        }
        if mode != NoteViewMode::Transcript && !self.selected_segments.is_empty() {
            self.selected_segments.clear();
            self.clear_fades_with_prefix("tr-chk-val-");
        }
        if mode == NoteViewMode::MyNotes && self.focus_target != FocusTarget::TranscriptSearch {
            self.focus_target = FocusTarget::Notes;
            self.reset_caret_blink();
        }
        self.sync_view_tab_expands(cx);
        let target = match mode {
            NoteViewMode::MyNotes => 0.0,
            NoteViewMode::Enhanced => 1.0,
            NoteViewMode::Transcript => 2.0,
        };
        self.view_mode_target = target;
        if self.reduced_motion_enabled() || (self.view_mode_progress - target).abs() < 0.001 {
            self.view_mode_progress = target;
            self.view_mode_animating = false;
            cx.notify();
            return;
        }
        if self.view_mode_animating {
            cx.notify();
            return;
        }
        self.view_mode_animating = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let mut done = false;
                let alive = this
                    .update(cx, |root, cx| {
                        let delta = root.view_mode_target - root.view_mode_progress;
                        if delta.abs() < 0.005 {
                            root.view_mode_progress = root.view_mode_target;
                            root.view_mode_animating = false;
                            done = true;
                        } else {
                            root.view_mode_progress += delta * 0.26;
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !alive || done {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn toggle_note_checkbox(&mut self, idx: usize, cx: &mut Context<Self>) {
        let prev = self.note_doc.to_markdown();
        if self.note_doc.toggle_checkbox(idx) {
            self.invalidate_note_block_height(idx);
            let now_checked = matches!(
                self.note_doc.blocks.get(idx).map(|b| &b.kind),
                Some(
                    super::note_editor::BlockKind::Checklist { checked: true }
                        | super::note_editor::BlockKind::Event {
                            checked: Some(true)
                        }
                )
            );
            let val_key = format!("chk-val-{idx}");
            // Seed starting point so the fade smoothly animates 0 -> 1 or 1 -> 0.
            self.fades
                .entry(val_key.clone())
                .or_insert(if now_checked { 0.0 } else { 1.0 });
            self.animate_fade(&val_key, if now_checked { 1.0 } else { 0.0 }, cx);
            self.push_undo(prev);
            self.redo_stack.clear();
            self.save_active_notes(cx);
            cx.notify();
        }
    }

    pub fn toggle_enhanced_checkbox(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(mid) = self.active_meeting_id else {
            return;
        };
        let Some(m) = self.meetings.iter_mut().find(|m| m.id == mid) else {
            return;
        };
        let now_checked = !matches!(
            self.enhanced_doc.blocks.get(idx).map(|b| &b.kind),
            Some(
                super::note_editor::BlockKind::Checklist { checked: true }
                    | super::note_editor::BlockKind::Event {
                        checked: Some(true)
                    }
            )
        );
        let updated = update_note_markdown_block(
            &m.enhanced_notes,
            idx,
            None,
            None,
            Some(Some(now_checked)),
        );
        m.enhanced_notes = updated.clone();
        self.store.update_meeting_enhanced_notes(mid, &updated);
        self.mark_home_events_dirty();
        self.enhanced_doc = NoteDoc::from_enhanced_markdown(&updated);
        cx.notify();
    }

    pub fn set_home_calendar_date(&mut self, date: chrono::NaiveDate, cx: &mut Context<Self>) {
        use chrono::Datelike;
        let old_date = self.home_calendar_date;
        let old_dow = old_date.weekday().num_days_from_monday();
        let new_dow = date.weekday().num_days_from_monday();
        let changed_week = (old_date - date).num_days().abs() >= 7
            || old_date.iso_week() != date.iso_week();
        if changed_week {
            let old_week_start =
                crate::events::saturating_shift_days(old_date, -(old_dow as i64));
            self.home_week_prev_start = Some(old_week_start);
            self.home_week_slide_dir = if date > old_date { 1.0 } else { -1.0 };
            self.fades.insert("home-wk-slide".to_string(), 0.0);
            self.animate_fade("home-wk-slide", 1.0, cx);
        }
        self.home_calendar_date = date;
        self.cancel_scroll_animation(SmoothScrollId::HomeEventsList);
        self.home_events_scroll.set_offset(point(px(0.), px(0.)));
        for i in 0..7u32 {
            let key = format!("home-wk-sel-{i}");
            self.fades
                .entry(key.clone())
                .or_insert(if i == old_dow { 1.0 } else { 0.0 });
            self.animate_fade(&key, if i == new_dow { 1.0 } else { 0.0 }, cx);
        }
        cx.notify();
    }

    pub fn shift_home_calendar_day(&mut self, delta_days: i64, cx: &mut Context<Self>) {
        let next = crate::events::saturating_shift_days(self.home_calendar_date, delta_days);
        self.set_home_calendar_date(next, cx);
    }

    fn container_color_for_meeting(&self, meeting_id: i64) -> Option<u32> {
        let m = self.meetings.iter().find(|m| m.id == meeting_id)?;
        if let Some(fid) = m.folder_id {
            if let Some(f) = self.folders.iter().find(|f| f.id == fid) {
                return Some(f.color);
            }
        }
        if let Some(s) = self.spaces.iter().find(|s| s.id == m.space_id) {
            return Some(s.color);
        }
        None
    }

    fn init_event_popover_state(&mut self, mut st: EventModalState, cx: &mut Context<Self>) {
        // Clear any lingering tooltip from background buttons before opening the popover
        self.toolbar_tooltip_hover = None;
        self.toolbar_tooltip_display = None;
        self.toolbar_tooltip_progress = 0.0;
        if self.home_events_dirty {
            self.rebuild_home_scheduled_cache();
        }
        let has_blk = st.day_block_range().is_some();
        let (s_mins, e_mins) = st
            .day_block_range()
            .map(|(s, e, _, _)| (s, e))
            .unwrap_or_else(|| (st.start_minutes(), st.end_minutes()));
        self.fades.insert("ep-blk-start".to_string(), s_mins);
        self.fade_targets.insert("ep-blk-start".to_string(), s_mins);
        self.fades.insert("ep-blk-end".to_string(), e_mins);
        self.fade_targets.insert("ep-blk-end".to_string(), e_mins);
        let blk_op = if has_blk { 1.0 } else { 0.0 };
        self.fades.insert("ep-blk-op".to_string(), blk_op);
        self.fade_targets.insert("ep-blk-op".to_string(), blk_op);
        self.fades.remove("ep-pos-x");
        self.fade_targets.remove("ep-pos-x");
        self.fades.remove("ep-pos-y");
        self.fade_targets.remove("ep-pos-y");
        self.fades.insert("ep-active-border".to_string(), 1.0);
        self.fade_targets.remove("ep-active-border");
        self.fades.remove("ep-prev-border");
        self.fade_targets.remove("ep-prev-border");
        self.fades.insert("ep-sugg-h".to_string(), 0.0);
        self.fade_targets.insert("ep-sugg-h".to_string(), 0.0);
        let init_mday_h = EP_MDAY_H_REM;
        self.fades.insert("ep-mday-h".to_string(), init_mday_h);
        self.fade_targets.insert("ep-mday-h".to_string(), init_mday_h);
        self.fades.insert("ep-date-anim".to_string(), 1.0);
        self.fade_targets.insert("ep-date-anim".to_string(), 1.0);
        self.fades.insert("ep-date-dir".to_string(), 1.0);
        let init_ad_h = if st.has_date && !has_blk { 29.0 } else { 0.0 };
        self.fades.insert("ep-ad-h".to_string(), init_ad_h);
        self.fade_targets.insert("ep-ad-h".to_string(), init_ad_h);
        if self.fade("ep-modal-fade") <= 0.01 {
            self.fades.insert("ep-modal-fade".to_string(), 0.0);
        }
        // Auto-scroll timeline so ~1.5 hours above the event's start hour are visible
        let scroll_hours = ((s_mins / 60.0) - 1.5).clamp(0.0, 17.0);
        let scale = (18.4 * self.ui_scale) / 16.0;
        self.event_popover_scroll
            .set_offset(point(px(0.0), px(-(scroll_hours * TIMELINE_HOUR_H_REM * scale))));
        st.progress = 1.0;
        self.last_event_modal = Some(st.clone());
        self.event_modal = Some(st);
        self.push_overlay(OverlayKind::EventPopover, 0);
        self.animate_fade("ep-modal-fade", 1.0, cx);
        self.reset_caret_blink();
        cx.notify();
    }

    pub fn event_popover_query_mouse_down(
        &mut self,
        abs_x: f32,
        clicks: usize,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(m) = self.event_modal.as_mut() {
            m.query
                .handle_mouse_down(window, abs_x, EP_INPUT_FONT_REM, clicks, shift);
        }
        self.reset_caret_blink();
        cx.notify();
    }

    pub fn event_popover_query_mouse_move(
        &mut self,
        abs_x: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(m) = self.event_modal.as_mut() {
            if m.query
                .handle_mouse_move(window, abs_x, EP_INPUT_FONT_REM)
            {
                cx.notify();
            }
        }
    }

    pub fn apply_event_popover_suggestion(&mut self, sched: EventSchedule, cx: &mut Context<Self>) {
        if let Some(m) = self.event_modal.as_mut() {
            m.apply_schedule(&sched);
            m.sync_query_from_schedule();
        }
        self.sync_event_block_anim(cx);
    }

    pub fn set_event_popover_view_date(
        &mut self,
        d: chrono::NaiveDate,
        cx: &mut Context<Self>,
    ) {
        let dir = self
            .event_modal
            .as_ref()
            .map(|m| if d >= m.view_date { 1.0 } else { -1.0 })
            .unwrap_or(1.0);
        if let Some(m) = self.event_modal.as_mut() {
            if m.view_date == d {
                return;
            }
            m.view_date = d;
            if let Some((s, e, _, _)) = m.day_block_range() {
                self.animate_fade("ep-blk-op", 1.0, cx);
                self.animate_fade("ep-blk-start", s, cx);
                self.animate_fade("ep-blk-end", e, cx);
                let scroll_hours = ((s / 60.0) - 1.5).clamp(0.0, 17.0);
                let scale = (18.4 * self.ui_scale) / 16.0;
                self.event_popover_scroll
                    .set_offset(point(px(0.0), px(-(scroll_hours * TIMELINE_HOUR_H_REM * scale))));
            } else {
                self.animate_fade("ep-blk-op", 0.0, cx);
            }
        }
        self.fades.insert("ep-date-dir".to_string(), dir);
        self.fades.insert("ep-date-anim".to_string(), 0.0);
        self.animate_fade("ep-date-anim", 1.0, cx);
        cx.notify();
    }

    pub fn sync_event_block_anim(&mut self, cx: &mut Context<Self>) {
        if let Some(m) = self.event_modal.as_ref() {
            if let Some((s, e, _, _)) = m.day_block_range() {
                self.animate_fade("ep-blk-op", 1.0, cx);
                self.animate_fade("ep-blk-start", s, cx);
                self.animate_fade("ep-blk-end", e, cx);
                return;
            } else {
                self.animate_fade("ep-blk-op", 0.0, cx);
                return;
            }
        }
        cx.notify();
    }

    pub fn open_event_modal(
        &mut self,
        source: EventSource,
        title: String,
        schedule: Option<EventSchedule>,
        checkable: bool,
        checked: bool,
        cx: &mut Context<Self>,
    ) {
        let container_color = match source {
            EventSource::NoteBlock { meeting_id, .. } => self.container_color_for_meeting(meeting_id),
            EventSource::Standalone(_) | EventSource::External { .. } => None,
        };
        let mut st = EventModalState::from_item(source, title, schedule, checkable, checked);
        st.container_color = container_color;
        self.init_event_popover_state(st, cx);
    }

    pub fn begin_event_timeline_drag(
        &mut self,
        mode: TimelineDragMode,
        mouse_y: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(m) = self.event_modal.as_mut() else {
            return;
        };
        let scale = (window.rem_size().as_f32() / 16.0).max(0.5);
        let px_per_min = (TIMELINE_HOUR_H_REM * scale) / 60.0;
        let clicked_mins = ((mouse_y - m.timeline_origin_y.get()) / px_per_min).round() as i32;
        m.drag_mode = Some(match mode {
            TimelineDragMode::Move {
                grab_offset_mins: cur_start,
                duration_mins,
            } => TimelineDragMode::Move {
                grab_offset_mins: clicked_mins - cur_start,
                duration_mins,
            },
            other => other,
        });
        cx.notify();
    }

    pub fn update_event_timeline_drag(
        &mut self,
        mouse_y: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(m) = self.event_modal.as_mut() else {
            return;
        };
        let Some(mode) = m.drag_mode else {
            return;
        };
        let scale = (window.rem_size().as_f32() / 16.0).max(0.5);
        let px_per_min = (TIMELINE_HOUR_H_REM * scale) / 60.0;
        let raw_mins = (mouse_y - m.timeline_origin_y.get()) / px_per_min;
        let Some((vis_start, vis_end)) = m.apply_timeline_drag(mode, raw_mins) else {
            return;
        };

        m.sync_query_from_schedule();

        // Track 1:1 immediately while dragging (no lag)
        self.fades.insert("ep-blk-start".to_string(), vis_start as f32);
        self.fade_targets.insert("ep-blk-start".to_string(), vis_start as f32);
        self.fades.insert("ep-blk-end".to_string(), vis_end as f32);
        self.fade_targets.insert("ep-blk-end".to_string(), vis_end as f32);
        cx.notify();
    }

    pub fn focus_event_trailing(&mut self, block_idx: usize, cx: &mut Context<Self>) {
        self.focus_target = FocusTarget::Notes;
        self.slash_menu = None;
        if let Some(b) = self.note_doc.blocks.get(block_idx) {
            let len = b.text.chars().count();
            self.note_doc.set_cursor(block_idx, len, false);
            self.event_edit_block = Some(block_idx);
            self.event_edit_stage = 2;
        }
        self.reset_caret_blink();
        cx.notify();
    }

    pub fn open_event_modal_for_current_note_block(
        &mut self,
        block_idx: usize,
        is_enhanced: bool,
        cx: &mut Context<Self>,
    ) {
        self.open_event_modal_for_current_note_block_at(block_idx, is_enhanced, None, cx);
    }

    pub fn open_event_modal_for_current_note_block_at(
        &mut self,
        block_idx: usize,
        is_enhanced: bool,
        anchor_override: Option<(f32, f32)>,
        cx: &mut Context<Self>,
    ) {
        let Some(mid) = self.active_meeting_id else {
            return;
        };
        let doc = if is_enhanced {
            &self.enhanced_doc
        } else {
            &self.note_doc
        };
        let Some(b) = doc.blocks.get(block_idx) else {
            return;
        };
        let (checkable, checked) = match b.kind {
            super::note_editor::BlockKind::Checklist { checked } => (true, checked),
            super::note_editor::BlockKind::Event { checked } => {
                (checked.is_some(), checked.unwrap_or(false))
            }
            _ => (false, false),
        };
        let anchor = anchor_override.or_else(|| {
            if is_enhanced {
                self.enhanced_text_bounds
                    .borrow()
                    .get(&block_idx)
                    .map(|&(x, _, w, bottom)| (x + w + 4.0, bottom + 4.0))
            } else {
                self.block_text_bounds
                    .borrow()
                    .get(&block_idx)
                    .map(|&(x, _, w, bottom)| (x + w + 4.0, bottom + 4.0))
            }
        });
        let event_title = if matches!(b.kind, super::note_editor::BlockKind::Event { .. }) {
            b.split_event_text().0
        } else {
            b.text.clone()
        };
        let mut st = EventModalState::from_item(
            EventSource::NoteBlock {
                meeting_id: mid,
                is_enhanced,
                block_idx,
            },
            event_title,
            b.schedule.clone(),
            checkable,
            checked,
        );
        st.anchor = anchor;
        st.container_color = self.container_color_for_meeting(mid);
        self.init_event_popover_state(st, cx);
    }

    pub fn close_event_modal(&mut self, cx: &mut Context<Self>) {
        if let Some(modal) = self.event_modal.take() {
            self.last_event_modal = Some(modal);
            self.cancel_event_overlay_scroll();
            self.remove_overlay(OverlayKind::EventPopover);
            self.animate_fade("ep-modal-fade", 0.0, cx);
            cx.notify();
        }
    }

    /// Persist edits from `modal` without closing the event popover.
    ///
    /// Returns `true` if data was written/created, or `false` when an existing
    /// `EventSource` had no net change (or a new standalone event had an empty title).
    fn persist_event_modal(&mut self, modal: &mut EventModalState) -> bool {
        if modal.query_dirty {
            let today = Local::now().date_naive();
            if let Ok(parsed) = crate::events::validate_at_date_query(modal.query.as_str(), today) {
                modal.apply_schedule(&parsed);
            }
        }
        if modal.source.is_some() && !modal.is_dirty() {
            return false;
        }
        let title = modal.title.as_str().trim().to_string();
        let sched = modal.to_schedule();
        let tag_str = sched.as_ref().map(|s| s.to_tag_string()).unwrap_or_default();

        match modal.source {
            None => {
                if title.is_empty() {
                    return false;
                }
                let new_id = self.store.create_standalone_event(
                    &title,
                    &tag_str,
                    modal.checkable,
                    modal.checked,
                );
                self.standalone_events = self.store.list_standalone_events();
                if !self.home_events_dirty {
                    let ev = self.standalone_events.iter().find(|e| e.id == new_id);
                    upsert_scheduled_item_for_standalone(
                        &mut self.home_scheduled_cache,
                        &mut self.home_scheduled_date_index,
                        new_id,
                        ev,
                    );
                }
            }
            Some(EventSource::Standalone(id)) => {
                let final_title = if title.is_empty() {
                    "Untitled event".to_string()
                } else {
                    title
                };
                self.store.update_standalone_event(
                    id,
                    &final_title,
                    &tag_str,
                    modal.checkable,
                    modal.checked,
                );
                self.standalone_events = self.store.list_standalone_events();
                if !self.home_events_dirty {
                    let ev = self.standalone_events.iter().find(|e| e.id == id);
                    upsert_scheduled_item_for_standalone(
                        &mut self.home_scheduled_cache,
                        &mut self.home_scheduled_date_index,
                        id,
                        ev,
                    );
                }
            }
            Some(EventSource::External { .. }) => {
                // External calendar events are read-only pull feeds.
                return false;
            }
            Some(EventSource::NoteBlock {
                meeting_id,
                is_enhanced,
                block_idx,
            }) => {
                let new_title_opt = if title.is_empty() {
                    None
                } else {
                    Some(title.as_str())
                };
                let new_checked_opt = if modal.checkable {
                    Some(modal.checked)
                } else {
                    None
                };
                let mut updated_meeting = false;
                if !is_enhanced && self.active_meeting_id == Some(meeting_id) {
                    if let Some(b) = self.note_doc.blocks.get_mut(block_idx) {
                        let (before, after) = b.split_event_text();
                        let final_title = new_title_opt.unwrap_or(&before).to_string();
                        if let Some(ref s) = sched {
                            let (new_text, new_span) =
                                super::note_editor::NoteBlock::build_inline_event_text(
                                    &final_title,
                                    Some(s),
                                    &after,
                                );
                            b.kind = super::note_editor::BlockKind::Event {
                                checked: new_checked_opt,
                            };
                            b.text = new_text;
                            b.trailing_text.clear();
                            b.schedule = Some(s.clone());
                            b.event_span = Some(new_span);
                        } else {
                            b.kind = match new_checked_opt {
                                Some(c) => super::note_editor::BlockKind::Checklist { checked: c },
                                None => super::note_editor::BlockKind::Paragraph,
                            };
                            b.text = format!("{final_title} {after}").trim().to_string();
                            b.trailing_text.clear();
                            b.schedule = None;
                            b.event_span = None;
                        }
                    }
                    self.invalidate_note_block_height(block_idx);
                    let updated = self.note_doc.to_markdown();
                    self.pending_saves.take_all();
                    if let Some(m) = self.meetings.iter_mut().find(|m| m.id == meeting_id) {
                        m.raw_notes = updated.clone();
                        updated_meeting = true;
                    }
                    self.store.update_meeting_raw_notes(meeting_id, &updated);
                    let end_col = self
                        .note_doc
                        .blocks
                        .get(block_idx)
                        .map(|b| {
                            b.event_span
                                .map(|(_, ee)| ee)
                                .unwrap_or_else(|| b.text.chars().count())
                        })
                        .unwrap_or(0);
                    self.note_doc.set_cursor(block_idx, end_col, false);
                    self.event_edit_block = None;
                    self.event_edit_stage = 0;
                } else if let Some(m) = self.meetings.iter_mut().find(|m| m.id == meeting_id) {
                    if is_enhanced {
                        let updated = update_note_markdown_block(
                            &m.enhanced_notes,
                            block_idx,
                            new_title_opt,
                            Some(sched.as_ref()),
                            Some(new_checked_opt),
                        );
                        m.enhanced_notes = updated.clone();
                        self.store.update_meeting_enhanced_notes(meeting_id, &updated);
                        if self.active_meeting_id == Some(meeting_id) {
                            self.enhanced_doc = NoteDoc::from_enhanced_markdown(&updated);
                        }
                    } else {
                        let updated = update_note_markdown_block(
                            &m.raw_notes,
                            block_idx,
                            new_title_opt,
                            Some(sched.as_ref()),
                            Some(new_checked_opt),
                        );
                        m.raw_notes = updated.clone();
                        self.store.update_meeting_raw_notes(meeting_id, &updated);
                    }
                    updated_meeting = true;
                }
                if updated_meeting {
                    self.meetings_rev = self.meetings_rev.wrapping_add(1);
                    if !self.home_events_dirty {
                        if let Some(m) = self.meetings.iter().find(|m| m.id == meeting_id) {
                            upsert_scheduled_items_for_meeting(
                                &mut self.home_scheduled_cache,
                                &mut self.home_scheduled_date_index,
                                m,
                                &self.spaces,
                                &self.folders,
                            );
                        }
                    }
                }
            }
        }
        true
    }

    /// Click a peer timeblock inside the event popover: persist current edits, open the clicked
    /// event's note, keep the popover open, cross-fade the active focus border, and smoothly slide
    /// the popover to the new event's screen location in that note.
    pub fn switch_event_popover_to_peer(
        &mut self,
        item: crate::events::HomeEventItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut old_modal) = self.event_modal.take() else {
            return;
        };
        let old_pos = {
            let (bx, by) =
                super::event_popover::compute_event_popover_pos(old_modal.anchor, window);
            (
                self.fades.get("ep-pos-x").copied().unwrap_or(bx),
                self.fades.get("ep-pos-y").copied().unwrap_or(by),
            )
        };
        let old_view_date = old_modal.view_date;
        let old_anchor = old_modal.anchor;
        let old_source = old_modal.source.clone();

        // Persist any pending changes on the previously focused event
        self.persist_event_modal(&mut old_modal);

        // Navigate to the clicked peer's note (if it lives in a note)
        let mut switched_meeting = false;
        if let EventSource::NoteBlock {
            meeting_id,
            is_enhanced,
            block_idx,
        } = item.source
        {
            let target_mode = if is_enhanced {
                NoteViewMode::Enhanced
            } else {
                NoteViewMode::MyNotes
            };
            if self.active_meeting_id != Some(meeting_id)
                || !matches!(self.current_target(), Some(TabTarget::Meeting(id)) if id == meeting_id)
            {
                switched_meeting = true;
                self.open_or_focus(TabTarget::Meeting(meeting_id), cx);
                self.block_text_bounds.borrow_mut().clear();
                self.event_span_geometry_cache.borrow_mut().clear();
                self.enhanced_text_bounds.borrow_mut().clear();
            }
            if self.view_mode != target_mode {
                self.view_mode = target_mode;
                self.block_text_bounds.borrow_mut().clear();
                self.event_span_geometry_cache.borrow_mut().clear();
                self.enhanced_text_bounds.borrow_mut().clear();
                switched_meeting = true;
            }
            if !is_enhanced {
                self.scroll_note_block_into_view(block_idx, window);
            }
        }

        // Only rebuild if dirtied externally; persist_event_modal keeps the cache & index
        // synchronized incrementally for single-event edits and skips no-ops entirely.
        if self.home_events_dirty {
            self.rebuild_home_scheduled_cache();
        }

        let mut next = EventModalState::from_item(
            item.source.clone(),
            item.title,
            item.schedule,
            item.checkable,
            item.checked,
        );
        next.view_date = old_view_date;
        next.anchor = old_anchor;
        next.container_color = item.container_color;
        next.progress = 1.0;
        next.prev_source = old_source;
        next.pending_reanchor = if matches!(item.source, EventSource::NoteBlock { .. }) {
            if switched_meeting { 6 } else { 2 }
        } else {
            0
        };

        // Snap the new active block directly to its own time slot (so only the border transitions)
        let has_blk = next.day_block_range().is_some();
        let (s_mins, e_mins) = next
            .day_block_range()
            .map(|(s, e, _, _)| (s, e))
            .unwrap_or_else(|| (next.start_minutes(), next.end_minutes()));
        self.fades.insert("ep-blk-start".to_string(), s_mins);
        self.fade_targets.insert("ep-blk-start".to_string(), s_mins);
        self.fades.insert("ep-blk-end".to_string(), e_mins);
        self.fade_targets.insert("ep-blk-end".to_string(), e_mins);
        let blk_op = if has_blk { 1.0 } else { 0.0 };
        self.fades.insert("ep-blk-op".to_string(), blk_op);
        self.fade_targets.insert("ep-blk-op".to_string(), blk_op);

        // Seed current screen coordinates so the upcoming re-anchor glides smoothly from here
        self.fades.insert("ep-pos-x".to_string(), old_pos.0);
        self.fade_targets.insert("ep-pos-x".to_string(), old_pos.0);
        self.fades.insert("ep-pos-y".to_string(), old_pos.1);
        self.fade_targets.insert("ep-pos-y".to_string(), old_pos.1);

        // Cross-fade the 2px focus border from the old block to the new block
        self.fades.insert("ep-active-border".to_string(), 0.0);
        self.animate_fade("ep-active-border", 1.0, cx);
        self.fades.insert("ep-prev-border".to_string(), 1.0);
        self.animate_fade("ep-prev-border", 0.0, cx);

        self.last_event_modal = Some(next.clone());
        self.event_modal = Some(next);
        self.reset_caret_blink();
        cx.notify();
    }

    pub fn save_event_modal(&mut self, cx: &mut Context<Self>) {
        let Some(mut modal) = self.event_modal.take() else {
            return;
        };
        self.persist_event_modal(&mut modal);
        self.last_event_modal = Some(modal);
        self.cancel_event_overlay_scroll();
        self.remove_overlay(OverlayKind::EventPopover);
        self.animate_fade("ep-modal-fade", 0.0, cx);
        cx.notify();
    }

    pub fn delete_event_modal(&mut self, cx: &mut Context<Self>) {
        if let Some(modal) = self.event_modal.take() {
            self.cancel_event_overlay_scroll();
            self.remove_overlay(OverlayKind::EventPopover);
            if let Some(EventSource::Standalone(id)) = modal.source {
                self.store.delete_standalone_event(id);
                self.standalone_events = self.store.list_standalone_events();
            }
        }
        self.mark_home_events_dirty();
        cx.notify();
    }

    pub fn open_event_modal_source_note(&mut self, cx: &mut Context<Self>) {
        if let Some(modal) = self.event_modal.take() {
            self.cancel_event_overlay_scroll();
            if let Some(EventSource::NoteBlock { meeting_id, .. }) = modal.source {
                self.open_or_focus(TabTarget::Meeting(meeting_id), cx);
            }
        }
        cx.notify();
    }

    pub fn toggle_home_event_checked(&mut self, source: &EventSource, cx: &mut Context<Self>) {
        match *source {
            EventSource::Standalone(id) => {
                if let Some(ev) = self.standalone_events.iter().find(|e| e.id == id).cloned() {
                    self.store.update_standalone_event(
                        ev.id,
                        &ev.title,
                        &ev.schedule_tag,
                        ev.checkable,
                        !ev.checked,
                    );
                    self.standalone_events = self.store.list_standalone_events();
                }
            }
            EventSource::External { .. } => {}
            EventSource::NoteBlock {
                meeting_id,
                is_enhanced,
                block_idx,
            } => {
                if !is_enhanced && self.active_meeting_id == Some(meeting_id) {
                    self.flush_pending_saves();
                }
                if let Some(m) = self.meetings.iter_mut().find(|m| m.id == meeting_id) {
                    let src = if is_enhanced {
                        &m.enhanced_notes
                    } else {
                        &m.raw_notes
                    };
                    let currently_checked = src
                        .lines()
                        .nth(block_idx)
                        .map(|l| {
                            let t = l.trim_start();
                            t.starts_with("- [x] ")
                                || t.starts_with("- [X] ")
                                || t.starts_with("[x] ")
                                || t.starts_with("[X] ")
                        })
                        .unwrap_or(false);
                    let updated = update_note_markdown_block(
                        src,
                        block_idx,
                        None,
                        None,
                        Some(Some(!currently_checked)),
                    );
                    if is_enhanced {
                        m.enhanced_notes = updated.clone();
                        self.store.update_meeting_enhanced_notes(meeting_id, &updated);
                        if self.active_meeting_id == Some(meeting_id) {
                            self.enhanced_doc = NoteDoc::from_enhanced_markdown(&updated);
                        }
                    } else {
                        m.raw_notes = updated.clone();
                        self.store.update_meeting_raw_notes(meeting_id, &updated);
                        if self.active_meeting_id == Some(meeting_id) {
                            self.note_doc = NoteDoc::from_markdown(&updated);
                            self.invalidate_note_block_layout();
                        }
                    }
                }
            }
        }
        self.mark_home_events_dirty();
        cx.notify();
    }

    // ---------- Local-first Calendar Export & Opt-in .ics Feed Sync ----------

    pub fn open_calendar_settings(&mut self, cx: &mut Context<Self>) {
        self.close_menu(cx);
        self.settings_tab = SettingsTab::Calendar;
        self.cal_feed_focus = CalFeedField::Url;
        if !self.settings_modal_open {
            self.settings_modal_open = true;
            self.push_overlay(OverlayKind::SettingsModal, 3);
        } else {
            self.overlays.set_focus_index(OverlayKind::SettingsModal, 3);
        }
        self.reset_caret_blink();
        cx.notify();
    }

    pub fn open_new_event_modal_on_date(
        &mut self,
        date: chrono::NaiveDate,
        cx: &mut Context<Self>,
    ) {
        let st = EventModalState::new_standalone(date);
        self.init_event_popover_state(st, cx);
    }

    pub fn export_active_event_ics(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.event_modal.as_ref() else {
            return;
        };
        let Some(sched) = modal.to_schedule() else {
            return;
        };
        let title = modal.title.as_str().trim();
        let title = if title.is_empty() {
            "Komma Event"
        } else {
            title
        };
        let ics = calendar_sync::export_event_to_ics(title, &sched, Some("Exported from Komma"));
        match calendar_sync::write_ics_file(title, &ics) {
            Ok(path) => {
                let path_str = path.to_string_lossy().to_string();
                let _ = calendar_sync::open_with_os(&path_str);
                self.cal_status_msg = Some(format!("Exported to {}", path.display()));
            }
            Err(e) => {
                self.cal_status_msg = Some(e);
            }
        }
        cx.notify();
    }

    pub fn open_active_event_in_google_calendar(&mut self, _cx: &mut Context<Self>) {
        let Some(modal) = self.event_modal.as_ref() else {
            return;
        };
        let Some(sched) = modal.to_schedule() else {
            return;
        };
        let title = modal.title.as_str().trim();
        let title = if title.is_empty() {
            "Komma Event"
        } else {
            title
        };
        let url = calendar_sync::google_calendar_url(title, &sched, Some("From Komma"));
        let _ = calendar_sync::open_with_os(&url);
    }

    pub fn export_all_events_ics(&mut self, cx: &mut Context<Self>) {
        if self.home_events_dirty {
            self.rebuild_home_scheduled_cache();
        }
        let native_items: Vec<HomeEventItem> = self
            .home_scheduled_cache
            .iter()
            .filter(|i| !matches!(i.source, EventSource::External { .. }))
            .cloned()
            .collect();
        let ics = calendar_sync::export_events_to_ics(&native_items, "Komma Events");
        let fname = format!("komma-events-{}", Local::now().format("%Y%m%d"));
        match calendar_sync::write_ics_file(&fname, &ics) {
            Ok(path) => {
                let path_str = path.to_string_lossy().to_string();
                let _ = calendar_sync::open_with_os(&path_str);
                self.cal_status_msg = Some(format!(
                    "Exported {} events to {}",
                    native_items.len(),
                    path.display()
                ));
            }
            Err(e) => {
                self.cal_status_msg = Some(e);
            }
        }
        cx.notify();
    }

    pub fn cal_feed_field_mouse_down(
        &mut self,
        field: CalFeedField,
        abs_x: f32,
        clicks: usize,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cal_feed_focus = field;
        let state = match field {
            CalFeedField::Name => &mut self.cal_feed_name_input,
            CalFeedField::Url | CalFeedField::None => &mut self.cal_feed_url_input,
        };
        state.handle_mouse_down(window, abs_x, 12.5, clicks, shift);
        self.reset_caret_blink();
        cx.notify();
    }

    pub fn cal_feed_field_mouse_move(
        &mut self,
        field: CalFeedField,
        abs_x: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = match field {
            CalFeedField::Name => &mut self.cal_feed_name_input,
            CalFeedField::Url | CalFeedField::None => &mut self.cal_feed_url_input,
        };
        if state.handle_mouse_move(window, abs_x, 12.5) {
            cx.notify();
        }
    }

    pub fn add_calendar_feed_from_input(&mut self, cx: &mut Context<Self>) {
        let url = self.cal_feed_url_input.as_str().trim().to_string();
        if url.is_empty() {
            return;
        }
        let raw_name = self.cal_feed_name_input.as_str().trim().to_string();
        let name = if raw_name.is_empty() {
            "Calendar".to_string()
        } else {
            raw_name
        };
        let color = (self.calendar_feeds.len() as u32) % (crate::theme::TAG_COLOR_COUNT as u32);
        let feed = self.store.create_calendar_feed(&name, &url, color);
        let fid = feed.id;
        self.calendar_feeds.push(feed);
        self.cal_feed_name_input.clear();
        self.cal_feed_url_input.clear();
        self.cal_feed_focus = CalFeedField::Url;
        self.reset_caret_blink();
        cx.notify();
        self.sync_calendar_feed_by_id(fid, cx);
    }

    pub fn toggle_calendar_feed_enabled(
        &mut self,
        id: i64,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        self.store.set_calendar_feed_enabled(id, enabled);
        if let Some(f) = self.calendar_feeds.iter_mut().find(|f| f.id == id) {
            f.enabled = enabled;
        }
        if enabled {
            self.reload_external_calendar_events();
        } else {
            self.external_calendar_events.retain(|ev| ev.feed_id != id);
        }
        self.mark_home_events_dirty();
        cx.notify();
    }

    pub fn delete_calendar_feed(&mut self, id: i64, cx: &mut Context<Self>) {
        self.store.delete_calendar_feed(id);
        self.calendar_feeds.retain(|f| f.id != id);
        self.external_calendar_events.retain(|ev| ev.feed_id != id);
        self.cal_sync_queue.retain(|f| f.id != id);
        self.cal_syncing_feeds.remove(&id);
        self.mark_home_events_dirty();
        cx.notify();
    }

    #[allow(dead_code)]
    pub fn is_calendar_syncing(&self) -> bool {
        !self.cal_syncing_feeds.is_empty()
    }

    #[allow(dead_code)]
    pub fn is_calendar_feed_syncing(&self, id: i64) -> bool {
        self.cal_syncing_feeds.contains(&id)
    }

    pub fn sync_calendar_feed_by_id(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(feed) = self.calendar_feeds.iter().find(|f| f.id == id).cloned() else {
            return;
        };
        self.spawn_calendar_feeds_sync(vec![feed], cx);
    }

    pub fn sync_all_calendar_feeds(&mut self, cx: &mut Context<Self>) {
        let enabled_feeds: Vec<CalendarFeedRecord> = self
            .calendar_feeds
            .iter()
            .filter(|f| f.enabled)
            .cloned()
            .collect();
        if enabled_feeds.is_empty() {
            return;
        }
        self.spawn_calendar_feeds_sync(enabled_feeds, cx);
    }

    fn spawn_calendar_feeds_sync(
        &mut self,
        feeds: Vec<CalendarFeedRecord>,
        cx: &mut Context<Self>,
    ) {
        let mut enqueued_any = false;
        for feed in feeds {
            if self.cal_syncing_feeds.contains(&feed.id)
                || self.cal_sync_in_flight.contains(&feed.id)
            {
                continue;
            }
            self.cal_syncing_feeds.insert(feed.id);
            self.cal_sync_queue.push_back(feed);
            enqueued_any = true;
        }

        let mut started_any = false;
        while self.cal_sync_in_flight.len() < calendar_sync::MAX_CONCURRENT_FEED_SYNCS {
            let Some(feed) = self.cal_sync_queue.pop_front() else {
                break;
            };
            if !self.calendar_feeds.iter().any(|f| f.id == feed.id) {
                self.cal_syncing_feeds.remove(&feed.id);
                continue;
            }
            let fid = feed.id;
            let url = feed.url.clone();
            self.cal_sync_in_flight.insert(fid);
            started_any = true;

            let agent = calendar_sync::shared_http_agent();
            let fetcher_override = self.cal_feed_fetcher_override.clone();

            cx.spawn(async move |this, cx| {
                let res: Result<calendar_sync::FetchedIcsFeed, String> = cx
                    .background_executor()
                    .spawn(async move {
                        if let Some(fetcher) = fetcher_override {
                            return fetcher(&url);
                        }
                        calendar_sync::fetch_ics_feed_with_agent(&url, &agent)
                    })
                    .await;

                let _ = this.update(cx, |root, cx| {
                    root.cal_sync_in_flight.remove(&fid);
                    root.cal_syncing_feeds.remove(&fid);

                    // Guard against feeds deleted while their network fetch was in flight.
                    if let Some(feed) = root.calendar_feeds.iter().find(|f| f.id == fid).cloned() {
                        let now_ts = chrono::Utc::now().timestamp();
                        match res {
                            Ok(fetched) => {
                                let tuples: Vec<(String, String, String, String, String)> = fetched
                                    .events
                                    .into_iter()
                                    .map(|ev| {
                                        (
                                            ev.uid,
                                            ev.title,
                                            ev.schedule.to_tag_string(),
                                            ev.location,
                                            ev.description,
                                        )
                                    })
                                    .collect();
                                root.store.replace_external_events_for_feed(fid, &tuples);
                                root.store.update_calendar_feed_sync_status(
                                    fid,
                                    fetched.cal_name.as_deref(),
                                    now_ts,
                                    "",
                                );
                                // Ensure this calendar has its own Space on first successful sync
                                let has_valid_space = feed
                                    .space_id
                                    .is_some_and(|sid| root.spaces.iter().any(|s| s.id == sid));
                                if !has_valid_space {
                                    let sp_name = if feed.name.trim().is_empty()
                                        || feed.name == "Calendar"
                                    {
                                        fetched
                                            .cal_name
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|n| !n.is_empty())
                                            .unwrap_or("Calendar")
                                            .to_string()
                                    } else {
                                        feed.name.trim().to_string()
                                    };
                                    let sid = root.store.create_space(
                                        &sp_name,
                                        "calendar",
                                        feed.color,
                                        "",
                                        "",
                                    );
                                    root.store.set_calendar_feed_space(fid, sid);
                                    root.spaces = root.store.spaces();
                                }
                            }
                            Err(err) => {
                                root.store
                                    .update_calendar_feed_sync_status(fid, None, now_ts, &err);
                            }
                        }
                        root.calendar_feeds = root.store.list_calendar_feeds();
                        root.reload_external_calendar_events();
                        root.mark_home_events_dirty();
                    }

                    // Start the next queued feed if a concurrency slot just freed up.
                    root.spawn_calendar_feeds_sync(Vec::new(), cx);
                    cx.notify();
                });
            })
            .detach();
        }

        if enqueued_any || started_any {
            cx.notify();
        }
    }

    pub fn open_or_create_note_for_external_event(
        &mut self,
        event_id: i64,
        feed_id: i64,
        linked_meeting_id: Option<i64>,
        title: String,
        schedule: Option<EventSchedule>,
        cx: &mut Context<Self>,
    ) {
        if let Some(mid) = linked_meeting_id {
            if self.meetings.iter().any(|m| m.id == mid) {
                self.open_or_focus(TabTarget::Meeting(mid), cx);
                return;
            }
        }
        // Place the note inside this calendar's Space (creating it lazily if needed)
        let space_id = if let Some(feed) = self.calendar_feeds.iter().find(|f| f.id == feed_id).cloned() {
            if let Some(sid) = feed.space_id.filter(|sid| self.spaces.iter().any(|s| s.id == *sid)) {
                sid
            } else {
                let sp_name = if feed.name.trim().is_empty() {
                    "Calendar".to_string()
                } else {
                    feed.name.trim().to_string()
                };
                let sid = self.store.create_space(&sp_name, "calendar", feed.color, "", "");
                self.store.set_calendar_feed_space(feed_id, sid);
                self.spaces = self.store.spaces();
                self.calendar_feeds = self.store.list_calendar_feeds();
                sid
            }
        } else if let Some(sid) = self.spaces.first().map(|s| s.id) {
            sid
        } else {
            return;
        };
        let clean_title = if title.trim().is_empty() {
            "Untitled".to_string()
        } else {
            title.trim().to_string()
        };
        let raw_notes = if let Some(sched) = schedule.as_ref() {
            format!("@event [{}] {}\n", sched.to_tag_string(), clean_title)
        } else {
            String::new()
        };
        let now_ts = chrono::Utc::now().timestamp();
        let mid = self.store.create_meeting(
            space_id,
            None,
            &clean_title,
            now_ts,
            "",
            0,
            &raw_notes,
            "",
        );
        self.meetings = self.store.meetings();
        self.store.link_external_event_to_meeting(event_id, mid);
        link_external_event_in_memory(&mut self.external_calendar_events, event_id, mid);
        self.mark_home_events_dirty();
        self.open_or_focus(TabTarget::Meeting(mid), cx);
    }

    pub fn toggle_transcript(&mut self, cx: &mut Context<Self>) {
        self.transcript_expanded = !self.transcript_expanded;
        let target = if self.transcript_expanded { 1.0 } else { 0.0 };
        self.animate_transcript(target, cx);
        if self.transcript_expanded {
            self.schedule_transcript_scroll_bottom(cx);
        } else {
            self.cancel_scroll_animation(SmoothScrollId::Transcript);
        }
    }

    fn schedule_transcript_scroll_bottom(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            // Scroll once quickly after initial mount, and again after morph settles
            for delay_ms in [28_u64, 140_u64] {
                cx.background_executor()
                    .timer(Duration::from_millis(delay_ms))
                    .await;
                let _ = this.update(cx, |r, cx| {
                    if !r.transcript_expanded {
                        return;
                    }
                    let new_max = r.transcript_scroll.max_offset().y.as_f32().max(0.0);
                    r.cancel_scroll_animation(SmoothScrollId::Transcript);
                    r.transcript_scroll
                        .set_offset(point(px(0.0), px(-new_max)));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn begin_transcript_resize_drag(&mut self, mouse_x: f32, cx: &mut Context<Self>) {
        self.transcript_resize_drag =
            Some((mouse_x, self.note_col_width, self.transcript_rail_width));
        cx.notify();
    }

    fn update_transcript_resize_drag(
        &mut self,
        mouse_x: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some((origin_x, _, origin_rail_w)) = self.transcript_resize_drag else {
            return;
        };
        let scale = (window.rem_size().as_f32() / 16.0).max(0.5);
        // Dragging the left edge of the right-anchored card left widens it; right narrows it.
        let delta_rem = (origin_x - mouse_x) / scale;
        let next_rail =
            (origin_rail_w + delta_rem).clamp(MIN_TRANSCRIPT_RAIL_WIDTH, MAX_TRANSCRIPT_RAIL_WIDTH);
        if (next_rail - self.transcript_rail_width).abs() > 0.5 {
            self.transcript_rail_width = next_rail;
            cx.notify();
        }
    }

    fn animate_transcript(&mut self, target: f32, cx: &mut Context<Self>) {
        self.transcript_target = target;
        if self.reduced_motion_enabled() || (self.transcript_progress - target).abs() < 0.001 {
            self.transcript_progress = target;
            self.transcript_animating = false;
            cx.notify();
            return;
        }
        if self.transcript_animating {
            cx.notify();
            return;
        }
        self.transcript_animating = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let mut done = false;
                let alive = this
                    .update(cx, |root, cx| {
                        let delta = root.transcript_target - root.transcript_progress;
                        if delta.abs() < 0.006 {
                            root.transcript_progress = root.transcript_target;
                            root.transcript_animating = false;
                            done = true;
                        } else {
                            root.transcript_progress += delta * 0.28;
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !alive || done {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn start_model_download(&mut self, model_id: &str, cx: &mut Context<Self>) {
        if self.model_download.is_some() {
            return;
        }
        let handle = models::spawn_model_download(model_id);
        let snap = handle.lock().ok().map(|p| p.clone());
        self.model_download = Some(handle);
        self.model_download_snapshot = snap;
        cx.notify();

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let keep_going = this
                    .update(cx, |root, cx| {
                        let Some(dl) = &root.model_download else {
                            return false;
                        };
                        let snap = dl.lock().ok().map(|p| p.clone());
                        let done = snap.as_ref().is_some_and(|p| p.done);
                        if let Some(ref p) = snap {
                            let is_asr = models::is_asr_model_id(&p.model_id);
                            if !p.done {
                                let label = if is_asr {
                                    models::asr_short_name(&p.model_id)
                                } else if p.model_id == WESPEAKER_RESNET34_ID {
                                    "Speaker Diarization"
                                } else {
                                    "Qwen3"
                                };
                                let msg = format!(
                                    "Downloading {label} ({:.0}%)...",
                                    p.fraction() * 100.0
                                );
                                if is_asr {
                                    root.recording_status = Some(msg);
                                } else {
                                    root.enhance_status = Some(msg);
                                }
                            } else if let Some(ref err) = p.error {
                                if is_asr {
                                    root.recording_status = Some(err.clone());
                                } else {
                                    root.enhance_status = Some(err.clone());
                                }
                            } else {
                                if is_asr {
                                    root.recording_status = None;
                                } else {
                                    root.enhance_status = Some(
                                        "Model ready — click Enhance notes to synthesize."
                                            .to_string(),
                                    );
                                }
                            }
                        }
                        root.model_download_snapshot = snap;
                        if done {
                            root.model_download = None;
                            root.refresh_model_readiness(cx);
                            cx.notify();
                            return false;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn open_delete_meeting_modal(&mut self, meeting_id: i64, cx: &mut Context<Self>) {
        let title = self
            .meetings
            .iter()
            .find(|m| m.id == meeting_id)
            .map(|m| m.title.clone())
            .unwrap_or_default();
        self.delete_modal = Some(DeleteConfirmModalState::new(meeting_id, title));
        self.push_overlay(OverlayKind::DeleteModal, 0);
        self.start_delete_modal_fade(cx);
        cx.notify();
    }

    pub fn open_delete_speaker_modal(&mut self, speaker_id: i64, cx: &mut Context<Self>) {
        let name = self
            .speakers
            .iter()
            .find(|s| s.id == speaker_id)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        self.delete_modal = Some(DeleteConfirmModalState::new_speaker(speaker_id, name));
        self.push_overlay(OverlayKind::DeleteModal, 0);
        self.start_delete_modal_fade(cx);
        cx.notify();
    }

    pub fn open_delete_space_modal(&mut self, space_id: i64, cx: &mut Context<Self>) {
        let name = self
            .spaces
            .iter()
            .find(|s| s.id == space_id)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let folder_count = self
            .folders
            .iter()
            .filter(|f| f.space_id == space_id)
            .count();
        let meeting_count = self
            .meetings
            .iter()
            .filter(|m| m.space_id == space_id)
            .count();
        self.delete_modal = Some(DeleteConfirmModalState::new_space(
            space_id,
            name,
            folder_count,
            meeting_count,
        ));
        self.push_overlay(OverlayKind::DeleteModal, 0);
        self.start_delete_modal_fade(cx);
        cx.notify();
    }

    pub fn open_delete_folder_modal(&mut self, folder_id: i64, cx: &mut Context<Self>) {
        let name = self
            .folders
            .iter()
            .find(|f| f.id == folder_id)
            .map(|f| f.name.clone())
            .unwrap_or_default();
        self.delete_modal = Some(DeleteConfirmModalState::new_folder(folder_id, name));
        self.push_overlay(OverlayKind::DeleteModal, 0);
        self.start_delete_modal_fade(cx);
        cx.notify();
    }

    pub fn open_delete_selected_segments_modal(&mut self, cx: &mut Context<Self>) {
        if self.selected_segments.is_empty() {
            return;
        }
        let mut ids: Vec<i64> = self.selected_segments.iter().copied().collect();
        ids.sort_unstable();
        self.delete_modal = Some(DeleteConfirmModalState::new_transcript_segments(ids));
        self.push_overlay(OverlayKind::DeleteModal, 0);
        self.start_delete_modal_fade(cx);
        cx.notify();
    }

    pub fn open_delete_speaker_sample_modal(
        &mut self,
        path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        let speaker_id = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .and_then(|s| s.parse::<i64>().ok())
            .or(self.open_speaker_clips_id)
            .or(self.last_speaker_clips_id);
        let speaker_name = speaker_id.and_then(|sid| {
            self.speakers
                .iter()
                .find(|s| s.id == sid)
                .map(|s| s.name.trim())
                .filter(|n| !n.is_empty())
                .map(str::to_string)
        });
        let duration_secs = speaker_id.and_then(|sid| {
            self.speaker_clips_cache
                .get(&sid)
                .and_then(|clips| clips.iter().find(|c| c.path == path))
                .map(|c| c.duration_secs)
        });
        let label = match (speaker_name, duration_secs) {
            (Some(name), Some(dur)) => format!("{name} ({dur:.1}s clip)"),
            (Some(name), None) => format!("{name} voice clip"),
            (None, _) => path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("voice clip")
                .to_string(),
        };
        self.delete_modal = Some(DeleteConfirmModalState::new_speaker_sample(path, label));
        self.push_overlay(OverlayKind::DeleteModal, 0);
        self.start_delete_modal_fade(cx);
        cx.notify();
    }

    pub fn open_delete_event_modal(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.event_modal.as_ref() else {
            return;
        };
        let Some(EventSource::Standalone(id)) = modal.source else {
            return;
        };
        let modal_title = modal.title.as_str().trim();
        let title = if !modal_title.is_empty() {
            modal_title.to_string()
        } else {
            self.standalone_events
                .iter()
                .find(|e| e.id == id)
                .map(|e| e.title.clone())
                .unwrap_or_default()
        };
        self.delete_modal = Some(DeleteConfirmModalState::new_standalone_event(id, title));
        self.push_overlay(OverlayKind::DeleteModal, 0);
        self.start_delete_modal_fade(cx);
        cx.notify();
    }

    pub fn open_delete_dictionary_entry_modal(&mut self, id: i64, cx: &mut Context<Self>) {
        let term = self
            .dictionary
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.term.clone())
            .unwrap_or_default();
        self.delete_modal = Some(DeleteConfirmModalState::new_dictionary_entry(id, term));
        self.push_overlay(OverlayKind::DeleteModal, 0);
        self.start_delete_modal_fade(cx);
        cx.notify();
    }

    pub fn open_delete_calendar_feed_modal(&mut self, id: i64, cx: &mut Context<Self>) {
        let name = self
            .calendar_feeds
            .iter()
            .find(|f| f.id == id)
            .map(|f| f.name.clone())
            .unwrap_or_default();
        self.delete_modal = Some(DeleteConfirmModalState::new_calendar_feed(id, name));
        self.push_overlay(OverlayKind::DeleteModal, 0);
        self.start_delete_modal_fade(cx);
        cx.notify();
    }

    fn start_delete_modal_fade(&mut self, cx: &mut Context<Self>) {
        if self.reduced_motion_enabled() {
            if let Some(modal) = self.delete_modal.as_mut() {
                if modal.closing {
                    self.delete_modal = None;
                } else {
                    modal.progress = 1.0;
                }
                cx.notify();
            }
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let keep_going = this
                    .update(cx, |root, cx| {
                        let Some(modal) = root.delete_modal.as_mut() else {
                            return false;
                        };
                        let target = if modal.closing { 0.0 } else { 1.0 };
                        modal.progress += (target - modal.progress) * 0.36;
                        if (target - modal.progress).abs() < 0.01 {
                            if modal.closing {
                                root.delete_modal = None;
                            } else {
                                modal.progress = 1.0;
                            }
                            cx.notify();
                            return false;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn close_delete_modal(&mut self, cx: &mut Context<Self>) {
        if let Some(modal) = self.delete_modal.as_mut() {
            if modal.closing {
                return;
            }
            modal.closing = true;
            self.remove_overlay(OverlayKind::DeleteModal);
            self.start_delete_modal_fade(cx);
            cx.notify();
        }
    }

    pub fn confirm_delete_modal(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self
            .delete_modal
            .as_ref()
            .filter(|m| !m.closing)
            .map(|m| m.target.clone())
        else {
            return;
        };
        match target {
            DeleteTarget::Meeting(mid) => self.delete_meeting(mid, cx),
            DeleteTarget::Speaker(sid) => self.delete_speaker_profile(sid, cx),
            DeleteTarget::Space(sid) => self.delete_space(sid, cx),
            DeleteTarget::Folder(fid) => self.delete_folder(fid, cx),
            DeleteTarget::TranscriptSegments(ids) => self.delete_transcript_segments(&ids, cx),
            DeleteTarget::SpeakerSample(path) => self.delete_speaker_sample(path, cx),
            DeleteTarget::StandaloneEvent(id) => {
                if self
                    .event_modal
                    .as_ref()
                    .is_some_and(|m| m.source == Some(EventSource::Standalone(id)))
                {
                    self.delete_event_modal(cx);
                } else {
                    self.store.delete_standalone_event(id);
                    self.standalone_events = self.store.list_standalone_events();
                    self.mark_home_events_dirty();
                    cx.notify();
                }
            }
            DeleteTarget::DictionaryEntry(id) => self.delete_dictionary_entry(id, cx),
            DeleteTarget::CalendarFeed(id) => self.delete_calendar_feed(id, cx),
        }
        self.close_delete_modal(cx);
    }

    pub fn open_speaker_merge_modal(&mut self, cx: &mut Context<Self>) {
        if let Some(modal) = SpeakerMergeModalState::analyze(
            &self.segments,
            &self.selected_segments,
            &self.speakers,
        ) {
            let initial_target = modal.target.clone();
            let init_new = if matches!(initial_target, SpeakerMergeTarget::NewSpeaker) {
                1.0
            } else {
                0.0
            };
            let init_scope = if modal.can_expand_to_note() || modal.can_merge_profiles_everywhere()
            {
                1.0
            } else {
                0.0
            };
            let init_merge = if modal.can_merge_profiles_everywhere() {
                1.0
            } else {
                0.0
            };
            self.fades.insert("sm-new-inp-open".to_string(), init_new);
            self.fade_targets
                .insert("sm-new-inp-open".to_string(), init_new);
            self.fades.insert("sm-scope-open".to_string(), init_scope);
            self.fade_targets
                .insert("sm-scope-open".to_string(), init_scope);
            self.fades
                .insert("sm-scope-merge-open".to_string(), init_merge);
            self.fade_targets
                .insert("sm-scope-merge-open".to_string(), init_merge);
            self.fades.remove("sm-apply-w");
            self.fade_targets.remove("sm-apply-w");
            self.speaker_merge_modal = Some(modal);
            let ring = self.speaker_merge_focus_ring();
            let initial_idx = if matches!(initial_target, SpeakerMergeTarget::NewSpeaker) {
                ring.iter()
                    .position(|c| matches!(c, SpeakerMergeControl::NewSpeakerNameInput))
                    .unwrap_or(0)
            } else {
                ring.iter()
                    .position(|c| matches!(c, SpeakerMergeControl::Target(t) if t == &initial_target))
                    .unwrap_or(0)
            };
            self.push_overlay(OverlayKind::SpeakerMergeModal, initial_idx);
            self.start_speaker_merge_modal_fade(cx);
            self.reset_caret_blink();
            cx.notify();
        }
    }

    fn start_speaker_merge_modal_fade(&mut self, cx: &mut Context<Self>) {
        if self.reduced_motion_enabled() {
            if let Some(modal) = self.speaker_merge_modal.as_mut() {
                if modal.closing {
                    self.speaker_merge_modal = None;
                    self.cancel_scroll_animation(SmoothScrollId::SpeakerMergeList);
                } else {
                    modal.progress = 1.0;
                }
                cx.notify();
            }
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let keep_going = this
                    .update(cx, |root, cx| {
                        let Some(modal) = root.speaker_merge_modal.as_mut() else {
                            return false;
                        };
                        let target = if modal.closing { 0.0 } else { 1.0 };
                        modal.progress += (target - modal.progress) * 0.36;
                        if (target - modal.progress).abs() < 0.01 {
                            if modal.closing {
                                root.speaker_merge_modal = None;
                                root.cancel_scroll_animation(SmoothScrollId::SpeakerMergeList);
                            } else {
                                modal.progress = 1.0;
                            }
                            cx.notify();
                            return false;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn close_speaker_merge_modal(&mut self, cx: &mut Context<Self>) {
        if let Some(modal) = self.speaker_merge_modal.as_mut() {
            if modal.closing {
                return;
            }
            modal.closing = true;
            self.cancel_scroll_animation(SmoothScrollId::SpeakerMergeList);
            self.remove_overlay(OverlayKind::SpeakerMergeModal);
            self.start_speaker_merge_modal_fade(cx);
            cx.notify();
        }
    }

    pub fn set_speaker_merge_target(
        &mut self,
        target: SpeakerMergeTarget,
        cx: &mut Context<Self>,
    ) {
        if let Some(modal) = self.speaker_merge_modal.as_mut() {
            modal.target = target;
            modal.sanitize_scope();
            let show_new = matches!(modal.target, SpeakerMergeTarget::NewSpeaker);
            let show_scope = modal.can_expand_to_note() || modal.can_merge_profiles_everywhere();
            let show_merge = modal.can_merge_profiles_everywhere();
            let prev_scope_open = self
                .fade_targets
                .get("sm-scope-open")
                .copied()
                .or_else(|| self.fades.get("sm-scope-open").copied())
                .unwrap_or(0.0)
                > 0.5;
            self.fades.entry("sm-new-inp-open".to_string()).or_insert(0.0);
            self.fades.entry("sm-scope-open".to_string()).or_insert(0.0);
            self.animate_fade("sm-new-inp-open", if show_new { 1.0 } else { 0.0 }, cx);
            self.animate_fade("sm-scope-open", if show_scope { 1.0 } else { 0.0 }, cx);
            if !prev_scope_open && show_scope {
                let v = if show_merge { 1.0 } else { 0.0 };
                self.fades.insert("sm-scope-merge-open".to_string(), v);
                self.fade_targets
                    .insert("sm-scope-merge-open".to_string(), v);
            } else if prev_scope_open && show_scope {
                self.fades
                    .entry("sm-scope-merge-open".to_string())
                    .or_insert(0.0);
                self.animate_fade(
                    "sm-scope-merge-open",
                    if show_merge { 1.0 } else { 0.0 },
                    cx,
                );
            }
            self.reset_caret_blink();
            cx.notify();
        }
    }

    pub fn sync_speaker_merge_apply_width(&mut self, natural_w: f32, cx: &mut Context<Self>) {
        if natural_w < 1.0 {
            return;
        }
        let prev = self
            .fade_targets
            .get("sm-apply-w")
            .copied()
            .or_else(|| self.fades.get("sm-apply-w").copied());
        match prev {
            None => {
                self.fades.insert("sm-apply-w".to_string(), natural_w);
                self.fade_targets
                    .insert("sm-apply-w".to_string(), natural_w);
            }
            Some(p) if (p - natural_w).abs() > 0.5 => {
                self.animate_fade("sm-apply-w", natural_w, cx);
            }
            _ => {}
        }
    }

    pub fn set_speaker_merge_scope(
        &mut self,
        scope: SpeakerMergeScope,
        cx: &mut Context<Self>,
    ) {
        if let Some(modal) = self.speaker_merge_modal.as_mut() {
            modal.scope = scope;
            modal.sanitize_scope();
            cx.notify();
        }
    }

    pub fn confirm_speaker_merge_modal(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.speaker_merge_modal.clone() else {
            return;
        };
        let (to_speaker_id, to_label, to_color) = match &modal.target {
            SpeakerMergeTarget::SavedSpeaker(tid) => {
                let Some(sp) = self.speakers.iter().find(|s| s.id == *tid) else {
                    return;
                };
                (Some(sp.id), sp.name.clone(), Some(sp.color_idx))
            }
            SpeakerMergeTarget::TranscriptSpeaker { label, color_idx } => {
                (None, label.clone(), Some(*color_idx))
            }
            SpeakerMergeTarget::NewSpeaker => {
                let name = modal.new_speaker_name.as_str().trim().to_string();
                if name.is_empty() {
                    return;
                }
                let new_id = self.store.create_speaker_with_icon(
                    &name,
                    "user",
                    modal.new_speaker_color_idx,
                    &[],
                    0,
                );
                self.speakers = self.store.speakers();
                (Some(new_id), name, Some(modal.new_speaker_color_idx))
            }
            SpeakerMergeTarget::Unknown => (None, "Unknown speaker".to_string(), None),
        };

        match modal.scope {
            SpeakerMergeScope::SelectedOnly => {
                self.store.reassign_segments_by_ids(
                    &modal.selected_desktop_ids,
                    to_speaker_id,
                    &to_label,
                    to_color,
                );
            }
            SpeakerMergeScope::AllMatchingInNote => {
                if let Some(mid) = self.active_meeting_id {
                    for g in &modal.groups {
                        if !modal.is_group_same_as_target(g) {
                            self.store.reassign_speaker_in_meeting(
                                mid,
                                g.speaker_id,
                                &g.label,
                                g.is_unknown,
                                to_speaker_id,
                                &to_label,
                                to_color,
                            );
                        }
                    }
                }
            }
            SpeakerMergeScope::MergeProfilesEverywhere => {
                if let Some(to_id) = to_speaker_id {
                    let from_ids = modal.source_saved_ids_to_merge();
                    if let Some(target_sp) = self.speakers.iter().find(|s| s.id == to_id).cloned() {
                        let mut merged_embs = target_sp.embeddings;
                        let mut total_samples = target_sp.sample_count;
                        let mut move_plan: Vec<(i64, i64)> = Vec::new();
                        for &fid in &from_ids {
                            if let Some(src_sp) = self.speakers.iter().find(|s| s.id == fid) {
                                for emb in &src_sp.embeddings {
                                    merge_speaker_embedding(&mut merged_embs, emb.clone());
                                }
                                let provisional = src_sp.sample_count.max(0);
                                total_samples += provisional;
                                move_plan.push((fid, provisional));
                            }
                            if self.open_speaker_clips_id == Some(fid) {
                                self.open_speaker_clips_id = None;
                                self.cancel_scroll_animation(SmoothScrollId::SpeakerClipsList);
                                self.speaker_clips_popover_gen =
                                    self.speaker_clips_popover_gen.wrapping_add(1);
                            }
                            if self.last_speaker_clips_id == Some(fid) {
                                self.last_speaker_clips_id = None;
                            }
                            self.speaker_clips_cache.remove(&fid);
                            let next_gen = self
                                .speaker_clips_gen
                                .get(&fid)
                                .copied()
                                .unwrap_or(0)
                                .wrapping_add(1);
                            self.speaker_clips_gen.insert(fid, next_gen);
                            self.store.reassign_speaker_everywhere(
                                fid,
                                Some(to_id),
                                &to_label,
                                to_color,
                            );
                            self.store.delete_speaker(fid);
                        }
                        self.store.update_speaker_embeddings(
                            to_id,
                            &merged_embs,
                            total_samples,
                        );
                        if !move_plan.is_empty() {
                            cx.spawn(async move |this, cx| {
                                let moved_results: Vec<(usize, i64)> = cx
                                    .background_executor()
                                    .spawn(async move {
                                        move_plan
                                            .into_iter()
                                            .map(|(fid, provisional)| {
                                                (move_speaker_samples(fid, to_id), provisional)
                                            })
                                            .collect()
                                    })
                                    .await;
                                let _ = this.update(cx, |root, cx| {
                                    if let Some(sp) =
                                        root.speakers.iter().find(|s| s.id == to_id).cloned()
                                    {
                                        let reconciled = reconcile_merged_sample_count(
                                            sp.sample_count,
                                            &moved_results,
                                        );
                                        if reconciled != sp.sample_count {
                                            root.store.update_speaker_embeddings(
                                                to_id,
                                                &sp.embeddings,
                                                reconciled,
                                            );
                                            root.speakers = root.store.speakers();
                                            cx.notify();
                                        }
                                        root.refresh_speaker_clips(to_id, false, cx);
                                    }
                                });
                            })
                            .detach();
                        } else if !from_ids.is_empty() {
                            self.refresh_speaker_clips(to_id, false, cx);
                        }
                    }
                }
                // Also reassign any non-saved (transcript-only or Unknown) groups in this note
                if let Some(mid) = self.active_meeting_id {
                    for g in &modal.groups {
                        if g.speaker_id.is_none() && !modal.is_group_same_as_target(g) {
                            self.store.reassign_speaker_in_meeting(
                                mid,
                                None,
                                &g.label,
                                g.is_unknown,
                                to_speaker_id,
                                &to_label,
                                to_color,
                            );
                        }
                    }
                }
            }
        }

        self.speakers = self.store.speakers();
        if modal.scope != SpeakerMergeScope::SelectedOnly {
            if let Some(session) = self.recording_session.as_ref() {
                let from_speaker_ids: Vec<i64> = modal
                    .groups
                    .iter()
                    .filter(|g| !modal.is_group_same_as_target(g))
                    .filter_map(|g| g.speaker_id)
                    .collect();
                let from_labels: Vec<String> = modal
                    .groups
                    .iter()
                    .filter(|g| !g.is_unknown && !modal.is_group_same_as_target(g))
                    .map(|g| g.label.clone())
                    .collect();
                if !from_speaker_ids.is_empty() || !from_labels.is_empty() {
                    session.push_diarizer_sync(DiarizerSync::MergeInto {
                        from_speaker_ids,
                        from_labels,
                        to_speaker_id,
                        to_label: to_label.clone(),
                        to_color_idx: to_color,
                        saved_profiles: self.speakers.clone(),
                    });
                }
            }
        }
        if let Some(mid) = self.active_meeting_id {
            self.segments = self.store.segments_for_meeting(mid);
            self.bump_transcript_segments_gen();
            self.transcript_row_heights.borrow_mut().clear();
        }
        self.clear_selected_segments(cx);
        self.close_speaker_merge_modal(cx);
    }

    pub fn delete_meeting(&mut self, meeting_id: i64, cx: &mut Context<Self>) {
        if self.recording_meeting_id == Some(meeting_id) {
            if let Some(session) = self.recording_session.take() {
                session.stop();
            }
            self.recording_poll_task = None;
            self.recording_meeting_id = None;
            self.sync_tray_recording_state();
            self.recording_active_channel = None;
            self.recording_partial = None;
            self.audio_level = 0.0;
        }
        if self
            .enhance_session
            .as_ref()
            .is_some_and(|s| s.meeting_id == meeting_id)
        {
            self.cancel_enhancement(cx);
        }
        if let Some(pos) = self.tabs.iter().position(|t| t.meeting_id == meeting_id) {
            self.tabs.remove(pos);
            if self.active_tab >= self.tabs.len() && !self.tabs.is_empty() {
                self.active_tab = self.tabs.len() - 1;
            }
            self.persist_tabs();
        }
        self.pending_saves.clear_for(meeting_id);
        self.store.delete_meeting(meeting_id);
        self.meetings = self.store.meetings();
        self.mark_home_events_dirty();
        self.fades.remove(&format!("row-hov-{meeting_id}"));
        self.fade_targets.remove(&format!("row-hov-{meeting_id}"));
        self.fades.remove(&format!("row-del-{meeting_id}"));
        self.fade_targets.remove(&format!("row-del-{meeting_id}"));
        if self.active_meeting_id == Some(meeting_id) {
            self.active_meeting_id = None;
            self.sync_active_meeting();
        }
        cx.notify();
    }

    pub fn toggle_audio_settings(&mut self, cx: &mut Context<Self>) {
        self.audio_settings_open = !self.audio_settings_open;
        if self.audio_settings_open {
            self.model_picker_open = false;
            self.remove_overlay(OverlayKind::ModelPicker);
            self.refresh_audio_devices(cx);
            self.refresh_model_readiness(cx);
            self.push_overlay(OverlayKind::AudioSettings, 0);
            self.start_transcript_popover_fade(cx);
        } else {
            self.cancel_audio_settings_scroll();
            self.remove_overlay(OverlayKind::AudioSettings);
        }
        cx.notify();
    }

    pub fn toggle_model_picker(&mut self, cx: &mut Context<Self>) {
        self.model_picker_open = !self.model_picker_open;
        if self.model_picker_open {
            self.audio_settings_open = false;
            self.cancel_audio_settings_scroll();
            self.remove_overlay(OverlayKind::AudioSettings);
            self.refresh_model_readiness(cx);
            self.push_overlay(OverlayKind::ModelPicker, 0);
            self.start_transcript_popover_fade(cx);
        } else {
            self.remove_overlay(OverlayKind::ModelPicker);
        }
        cx.notify();
    }

    fn start_transcript_popover_fade(&mut self, cx: &mut Context<Self>) {
        if self.reduced_motion_enabled() {
            self.transcript_popover_progress = 1.0;
            cx.notify();
            return;
        }
        self.transcript_popover_progress = 0.0;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let keep_going = this
                    .update(cx, |root, cx| {
                        if !root.audio_settings_open && !root.model_picker_open {
                            return false;
                        }
                        root.transcript_popover_progress +=
                            (1.0 - root.transcript_popover_progress) * 0.36;
                        if (1.0 - root.transcript_popover_progress).abs() < 0.01 {
                            root.transcript_popover_progress = 1.0;
                            cx.notify();
                            return false;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn close_transcript_popovers(&mut self, cx: &mut Context<Self>) {
        if self.audio_settings_open
            || self.model_picker_open
            || self.overlays.contains(OverlayKind::AudioSettings)
            || self.overlays.contains(OverlayKind::ModelPicker)
        {
            self.audio_settings_open = false;
            self.model_picker_open = false;
            self.cancel_audio_settings_scroll();
            self.remove_overlays_matching(|k| {
                matches!(k, OverlayKind::AudioSettings | OverlayKind::ModelPicker)
            });
            cx.notify();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn begin_transcript_scrollbar_drag(
        &mut self,
        click_y: f32,
        local_y: f32,
        on_thumb: bool,
        thumb_h: f32,
        track_h: f32,
        max_y: f32,
        cx: &mut Context<Self>,
    ) {
        self.cancel_scroll_animation(SmoothScrollId::Transcript);
        let travel = (track_h - thumb_h).max(1.0);
        let cur_scroll_y = (-self.transcript_scroll.offset().y.as_f32()).clamp(0.0, max_y);
        let start_scroll_y = if on_thumb {
            cur_scroll_y
        } else {
            let desired_thumb_top = (local_y - 4.0 - thumb_h * 0.5).clamp(0.0, travel);
            let target_y = (desired_thumb_top / travel) * max_y;
            self.transcript_scroll
                .set_offset(point(px(0.0), px(-target_y)));
            target_y
        };
        self.transcript_scrollbar_drag = Some((click_y, start_scroll_y, travel, max_y));
        cx.notify();
    }

    fn update_transcript_scrollbar_drag(&mut self, mouse_y: f32, cx: &mut Context<Self>) {
        let Some((origin_y, origin_scroll, travel, max_y)) = self.transcript_scrollbar_drag else {
            return;
        };
        let delta = mouse_y - origin_y;
        let next_y = (origin_scroll + (delta / travel) * max_y).clamp(0.0, max_y);
        self.cancel_scroll_animation(SmoothScrollId::Transcript);
        self.transcript_scroll
            .set_offset(point(px(0.0), px(-next_y)));
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn begin_speaker_merge_scrollbar_drag(
        &mut self,
        click_y: f32,
        local_y: f32,
        on_thumb: bool,
        thumb_h: f32,
        track_h: f32,
        max_y: f32,
        cx: &mut Context<Self>,
    ) {
        if self.speaker_merge_modal.is_none() {
            return;
        }
        self.cancel_scroll_animation(SmoothScrollId::SpeakerMergeList);
        let Some(modal) = self.speaker_merge_modal.as_ref() else {
            return;
        };
        let travel = (track_h - thumb_h).max(1.0);
        let cur_scroll_y = (-modal.list_scroll.offset().y.as_f32()).clamp(0.0, max_y);
        let start_scroll_y = if on_thumb {
            cur_scroll_y
        } else {
            let desired_thumb_top = (local_y - 4.0 - thumb_h * 0.5).clamp(0.0, travel);
            let target_y = (desired_thumb_top / travel) * max_y;
            modal.list_scroll.set_offset(point(px(0.0), px(-target_y)));
            target_y
        };
        self.speaker_merge_scrollbar_drag = Some((click_y, start_scroll_y, travel, max_y));
        cx.notify();
    }

    pub fn update_speaker_merge_scrollbar_drag(&mut self, mouse_y: f32, cx: &mut Context<Self>) {
        let Some((origin_y, origin_scroll, travel, max_y)) = self.speaker_merge_scrollbar_drag
        else {
            return;
        };
        if self.speaker_merge_modal.is_none() {
            self.speaker_merge_scrollbar_drag = None;
            return;
        }
        self.cancel_scroll_animation(SmoothScrollId::SpeakerMergeList);
        let Some(modal) = self.speaker_merge_modal.as_ref() else {
            return;
        };
        let delta = mouse_y - origin_y;
        let next_y = (origin_scroll + (delta / travel) * max_y).clamp(0.0, max_y);
        modal.list_scroll.set_offset(point(px(0.0), px(-next_y)));
        cx.notify();
    }

    pub fn end_speaker_merge_scrollbar_drag(&mut self, cx: &mut Context<Self>) {
        if self.speaker_merge_scrollbar_drag.take().is_some() {
            cx.notify();
        }
    }

    pub fn handle_transcript_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.transcript_resize_drag.is_some() {
            if ev.pressed_button == Some(MouseButton::Left) {
                self.update_transcript_resize_drag(ev.position.x.as_f32(), window, cx);
            } else {
                self.transcript_resize_drag = None;
                cx.notify();
            }
        }
        if self.transcript_scrollbar_drag.is_some() {
            if ev.pressed_button == Some(MouseButton::Left) {
                self.update_transcript_scrollbar_drag(ev.position.y.as_f32(), cx);
            } else {
                self.transcript_scrollbar_drag = None;
                cx.notify();
            }
        }
    }

    pub fn handle_transcript_mouse_up(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        if self.transcript_resize_drag.take().is_some() {
            changed = true;
        }
        if self.transcript_scrollbar_drag.take().is_some() {
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    pub fn set_input_device(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        self.store
            .set("audio.input_device", name.as_deref().unwrap_or(""));
        self.selected_input_device = name;
        self.audio_settings_open = false;
        self.cancel_audio_settings_scroll();
        self.remove_overlay(OverlayKind::AudioSettings);
        cx.notify();
    }

    pub fn set_output_device(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        self.store
            .set("audio.output_device", name.as_deref().unwrap_or(""));
        self.selected_output_device = name;
        self.audio_settings_open = false;
        self.cancel_audio_settings_scroll();
        self.remove_overlay(OverlayKind::AudioSettings);
        cx.notify();
    }

    pub fn set_hovered_enhanced_bullet(&mut self, idx: Option<usize>, cx: &mut Context<Self>) {
        if self.hovered_enhanced_bullet != idx {
            self.hovered_enhanced_bullet = idx;
            cx.notify();
        }
    }

    pub fn set_diarize_wrap_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.diarize_wrap_hovered = hovered;
        let target = if hovered || self.diarize_menu_open {
            1.0
        } else {
            0.0
        };
        self.animate_fade("tr-diarize-exp", target, cx);
        if !hovered {
            self.animate_fade("tr-diarize-chev-hov", 0.0, cx);
            self.animate_fade("tr-diarize-hov", 0.0, cx);
        }
    }

    pub fn toggle_diarize_menu(&mut self, cx: &mut Context<Self>) {
        self.diarize_menu_open = !self.diarize_menu_open;
        if self.diarize_menu_open {
            self.clear_fades_with_prefix("tr-dz-");
            self.close_copy_menu(cx);
            self.close_enhanced_menu(cx);
            self.close_folder_picker(cx);
            self.diarize_count_editor_open = false;
            self.animate_fade("tr-diarize-exp", 1.0, cx);
            self.animate_fade("tr-diarize-menu-fade", 1.0, cx);
        } else {
            self.cancel_scroll_animation(SmoothScrollId::DiarizeSpeakersList);
            self.diarize_count_editor_open = false;
            if self.focus_target == FocusTarget::DiarizeCount {
                self.focus_target = FocusTarget::Notes;
            }
            self.clear_fades_with_prefix("tr-dz-");
            self.animate_fade("tr-diarize-menu-fade", 0.0, cx);
            if !self.diarize_wrap_hovered {
                self.animate_fade("tr-diarize-exp", 0.0, cx);
            }
        }
        cx.notify();
    }

    pub fn close_diarize_menu(&mut self, cx: &mut Context<Self>) {
        if self.diarize_menu_open {
            self.diarize_menu_open = false;
            self.cancel_scroll_animation(SmoothScrollId::DiarizeSpeakersList);
            self.diarize_count_editor_open = false;
            if self.focus_target == FocusTarget::DiarizeCount {
                self.focus_target = FocusTarget::Notes;
            }
            self.clear_fades_with_prefix("tr-dz-");
            self.animate_fade("tr-diarize-menu-fade", 0.0, cx);
            if !self.diarize_wrap_hovered {
                self.animate_fade("tr-diarize-exp", 0.0, cx);
            }
            cx.notify();
        }
    }

    pub fn toggle_diarize_count_editor(&mut self, cx: &mut Context<Self>) {
        let opening = !self.diarize_count_editor_open;
        self.diarize_count_editor_open = opening;
        self.fades.entry("tr-dz-cnt-open".to_string()).or_insert(0.0);
        self.animate_fade("tr-dz-cnt-open", if opening { 1.0 } else { 0.0 }, cx);
        if opening {
            let cur = self
                .active_meeting_id
                .and_then(|mid| self.meetings.iter().find(|m| m.id == mid))
                .and_then(|m| m.expected_speakers);
            self.diarize_count_draft = cur.map(|c| c.to_string()).unwrap_or_default();
            self.focus_target = FocusTarget::DiarizeCount;
            self.reset_caret_blink();
        } else if self.focus_target == FocusTarget::DiarizeCount {
            self.focus_target = FocusTarget::Notes;
        }
        cx.notify();
    }

    pub fn focus_diarize_count_input(&mut self, cx: &mut Context<Self>) {
        self.diarize_count_editor_open = true;
        self.animate_fade("tr-dz-cnt-open", 1.0, cx);
        self.focus_target = FocusTarget::DiarizeCount;
        self.reset_caret_blink();
        cx.notify();
    }

    pub fn set_meeting_expected_speakers(&mut self, count: Option<u8>, cx: &mut Context<Self>) {
        let Some(mid) = self.active_meeting_id else {
            return;
        };
        let clamped = count.map(|c| c.clamp(1, 12));
        self.store.update_meeting_expected_speakers(mid, clamped);
        if let Some(m) = self.meetings.iter_mut().find(|m| m.id == mid) {
            m.expected_speakers = clamped;
        }
        self.diarize_count_draft = clamped.map(|c| c.to_string()).unwrap_or_default();
        if self.recording_meeting_id == Some(mid) {
            if let Some(session) = self.recording_session.as_ref() {
                session.push_diarizer_sync(DiarizerSync::SetExpectedSpeakers {
                    expected_speakers: clamped,
                });
            }
        }
        cx.notify();
    }

    pub fn step_meeting_expected_speakers(&mut self, delta: i8, cx: &mut Context<Self>) {
        let cur = self
            .active_meeting_id
            .and_then(|mid| self.meetings.iter().find(|m| m.id == mid))
            .and_then(|m| m.expected_speakers);
        let next = match (cur, delta) {
            (None, d) if d > 0 => Some(2),
            (None, _) => None,
            (Some(n), d) => {
                let v = (n as i16) + (d as i16);
                if v < 1 {
                    None
                } else {
                    Some(v.min(12) as u8)
                }
            }
        };
        self.set_meeting_expected_speakers(next, cx);
    }

    pub fn clear_meeting_restricted_speakers(&mut self, cx: &mut Context<Self>) {
        let Some(mid) = self.active_meeting_id else {
            return;
        };
        self.store.update_meeting_restricted_speakers(mid, &[]);
        if let Some(m) = self.meetings.iter_mut().find(|m| m.id == mid) {
            m.restricted_speaker_ids.clear();
        }
        self.mark_home_events_dirty();
        if self.recording_meeting_id == Some(mid) {
            if let Some(session) = self.recording_session.as_ref() {
                session.push_diarizer_sync(DiarizerSync::SetRestrictedSpeakers {
                    speaker_ids: Vec::new(),
                    saved_profiles: self.speakers.clone(),
                });
            }
        }
        cx.notify();
    }

    pub fn toggle_meeting_restricted_speaker(&mut self, speaker_id: i64, cx: &mut Context<Self>) {
        let Some(mid) = self.active_meeting_id else {
            return;
        };
        let mut next_ids: Vec<i64> = self
            .meetings
            .iter()
            .find(|m| m.id == mid)
            .map(|m| m.restricted_speaker_ids.clone())
            .unwrap_or_default();
        if let Some(pos) = next_ids.iter().position(|&id| id == speaker_id) {
            next_ids.remove(pos);
        } else {
            next_ids.push(speaker_id);
        }
        self.store
            .update_meeting_restricted_speakers(mid, &next_ids);
        if let Some(m) = self.meetings.iter_mut().find(|m| m.id == mid) {
            m.restricted_speaker_ids = next_ids.clone();
        }
        if !next_ids.is_empty() {
            self.diarize_count_editor_open = false;
            if self.focus_target == FocusTarget::DiarizeCount {
                self.focus_target = FocusTarget::Notes;
            }
        }
        self.mark_home_events_dirty();
        if self.recording_meeting_id == Some(mid) {
            if let Some(session) = self.recording_session.as_ref() {
                session.push_diarizer_sync(DiarizerSync::SetRestrictedSpeakers {
                    speaker_ids: next_ids,
                    saved_profiles: self.speakers.clone(),
                });
            }
        }
        cx.notify();
    }

    pub fn set_copy_wrap_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.copy_wrap_hovered = hovered;
        let target = if hovered || self.copy_menu_open {
            1.0
        } else {
            0.0
        };
        self.animate_fade("tr-copy-exp", target, cx);
        if !hovered {
            self.animate_fade("tr-copy-chev-hov", 0.0, cx);
            self.animate_fade("tr-copy-btn-hov", 0.0, cx);
        }
    }

    pub fn toggle_copy_menu(&mut self, cx: &mut Context<Self>) {
        self.copy_menu_open = !self.copy_menu_open;
        if self.copy_menu_open {
            self.clear_fades_with_prefix("tr-copy-opt-");
            self.clear_fades_with_prefix("tr-copy-star-");
            self.close_diarize_menu(cx);
            self.close_enhanced_menu(cx);
            self.close_folder_picker(cx);
            self.animate_fade("tr-copy-exp", 1.0, cx);
            self.animate_fade("tr-copy-menu-fade", 1.0, cx);
        } else {
            self.clear_fades_with_prefix("tr-copy-star-");
            self.animate_fade("tr-copy-menu-fade", 0.0, cx);
            if !self.copy_wrap_hovered {
                self.animate_fade("tr-copy-exp", 0.0, cx);
            }
        }
        cx.notify();
    }

    pub fn close_copy_menu(&mut self, cx: &mut Context<Self>) {
        if self.copy_menu_open {
            self.copy_menu_open = false;
            self.clear_fades_with_prefix("tr-copy-opt-");
            self.clear_fades_with_prefix("tr-copy-star-");
            self.animate_fade("tr-copy-menu-fade", 0.0, cx);
            if !self.copy_wrap_hovered {
                self.animate_fade("tr-copy-exp", 0.0, cx);
            }
            cx.notify();
        }
    }

    pub fn set_copy_default_raw(&mut self, raw_default: bool, cx: &mut Context<Self>) {
        if self.view_mode == NoteViewMode::Transcript {
            self.copy_transcript_raw_default = raw_default;
            self.store.set(
                "copy.transcript_default",
                if raw_default { "raw" } else { "transcript" },
            );
        } else {
            self.copy_notes_raw_default = raw_default;
            self.store.set(
                "copy.notes_default",
                if raw_default { "raw" } else { "markdown" },
            );
        }
        self.clear_fades_with_prefix("tr-copy-star-");
        cx.notify();
    }

    pub fn copy_active_view(&mut self, cx: &mut Context<Self>) {
        let use_raw = if self.view_mode == NoteViewMode::Transcript {
            self.copy_transcript_raw_default
        } else {
            self.copy_notes_raw_default
        };
        if use_raw {
            self.copy_active_view_raw(cx);
        } else {
            self.copy_active_view_formatted(cx);
        }
    }

    pub fn copy_active_view_formatted(&mut self, cx: &mut Context<Self>) {
        match self.view_mode {
            NoteViewMode::MyNotes => {
                let md = self.note_doc.to_markdown();
                if md.trim().is_empty() {
                    return;
                }
                let cleaned = clean_markdown_for_copy(&md);
                cx.write_to_clipboard(ClipboardItem::new_string(cleaned));
                self.trigger_copy_done_fade(cx);
            }
            NoteViewMode::Enhanced => {
                let Some(mid) = self.active_meeting_id else {
                    return;
                };
                let Some(md) = self
                    .meetings
                    .iter()
                    .find(|m| m.id == mid)
                    .map(|m| m.enhanced_notes.clone())
                    .filter(|s| !s.trim().is_empty())
                else {
                    return;
                };
                let cleaned = clean_markdown_for_copy(&md);
                cx.write_to_clipboard(ClipboardItem::new_string(cleaned));
                self.trigger_copy_done_fade(cx);
            }
            NoteViewMode::Transcript => {
                self.copy_transcript(cx);
            }
        }
    }

    pub fn copy_active_view_raw(&mut self, cx: &mut Context<Self>) {
        match self.view_mode {
            NoteViewMode::MyNotes => {
                let md = self.note_doc.to_markdown();
                if md.trim().is_empty() {
                    return;
                }
                let raw = markdown_to_raw_text(&md);
                cx.write_to_clipboard(ClipboardItem::new_string(raw));
                self.trigger_copy_done_fade(cx);
            }
            NoteViewMode::Enhanced => {
                let Some(mid) = self.active_meeting_id else {
                    return;
                };
                let Some(md) = self
                    .meetings
                    .iter()
                    .find(|m| m.id == mid)
                    .map(|m| m.enhanced_notes.clone())
                    .filter(|s| !s.trim().is_empty())
                else {
                    return;
                };
                let raw = markdown_to_raw_text(&md);
                cx.write_to_clipboard(ClipboardItem::new_string(raw));
                self.trigger_copy_done_fade(cx);
            }
            NoteViewMode::Transcript => {
                if self.segments.is_empty() {
                    return;
                }
                let mut out = String::new();
                for seg in &self.segments {
                    let txt = seg.text.trim();
                    if !txt.is_empty() {
                        if !out.is_empty() {
                            out.push('\n');
                        }
                        out.push_str(txt);
                    }
                }
                if !out.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(out));
                    self.trigger_copy_done_fade(cx);
                }
            }
        }
    }

    fn trigger_copy_done_fade(&mut self, cx: &mut Context<Self>) {
        self.animate_fade("tr-copy-done", 1.0, cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(2000))
                .await;
            let _ = this.update(cx, |r, cx| {
                r.animate_fade("tr-copy-done", 0.0, cx);
            });
        })
        .detach();
    }

    pub fn copy_transcript(&mut self, cx: &mut Context<Self>) {
        if self.segments.is_empty() {
            return;
        }
        let mut out = String::new();
        for seg in &self.segments {
            let who = match seg.channel {
                SpeakerChannel::Mic => "Me",
                SpeakerChannel::Desktop => {
                    if seg.speaker_color.is_none()
                        && (seg.speaker_label.trim().is_empty()
                            || seg.speaker_label.trim() == "Others")
                    {
                        "Unknown speaker"
                    } else if seg.speaker_label.trim().is_empty() {
                        "Unknown speaker"
                    } else {
                        seg.speaker_label.as_str()
                    }
                }
            };
            out.push_str(&format!(
                "[{}] {}: {}\n",
                crate::enhance::format_timestamp_ms(seg.start_ms),
                who,
                seg.text.trim()
            ));
        }
        cx.write_to_clipboard(ClipboardItem::new_string(out.trim_end().to_string()));
        self.trigger_copy_done_fade(cx);
    }

    pub fn copy_enhanced_notes(&mut self, cx: &mut Context<Self>) {
        if let Some(sel) = self.enhanced_doc.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(sel));
            return;
        }
        if let Some(mid) = self.active_meeting_id {
            if let Some(m) = self.meetings.iter().find(|m| m.id == mid) {
                if !m.enhanced_notes.trim().is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(m.enhanced_notes.clone()));
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn begin_enhanced_block_select(
        &mut self,
        idx: usize,
        click_x: f32,
        click_y: f32,
        click_count: usize,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.focus_target == FocusTarget::Title {
            self.commit_placeholder_title_if_empty();
        }
        // Clicking the event title before `@[date]` exits trailing-text mode
        self.event_edit_stage = 0;
        self.event_edit_block = None;
        self.folder_picker_open = false;
        self.remove_overlay(OverlayKind::FolderPicker);
        self.close_menu(cx);
        self.focus_target = FocusTarget::Notes;
        if click_count >= 3 {
            self.enhanced_doc.select_block(idx);
            self.enhanced_selecting = false;
        } else {
            let col = if let Some(b) = self.enhanced_doc.blocks.get(idx) {
                let (ox, oy, w, _) = self
                    .enhanced_text_bounds
                    .borrow()
                    .get(&idx)
                    .copied()
                    .unwrap_or((click_x, click_y, 0.0, click_y));
                col_for_pos_in_block(
                    window,
                    &b.text,
                    b.kind.heading_level(),
                    (click_x - ox).max(0.0),
                    (click_y - oy).max(0.0),
                    w,
                )
            } else {
                0
            };
            if click_count == 2 {
                self.enhanced_doc.select_word_at(idx, col);
                self.enhanced_selecting = false;
            } else {
                self.enhanced_doc.set_cursor(idx, col, shift);
                self.enhanced_selecting = true;
            }
        }
        cx.notify();
    }

    pub fn drag_extend_enhanced_select(
        &mut self,
        idx: usize,
        move_x: f32,
        move_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.enhanced_selecting || self.view_mode != NoteViewMode::Enhanced {
            return;
        }
        let col = if let Some(b) = self.enhanced_doc.blocks.get(idx) {
            let (ox, oy, w, _) = self
                .enhanced_text_bounds
                .borrow()
                .get(&idx)
                .copied()
                .unwrap_or((move_x, move_y, 0.0, move_y));
            col_for_pos_in_block(
                window,
                &b.text,
                b.kind.heading_level(),
                (move_x - ox).max(0.0),
                (move_y - oy).max(0.0),
                w,
            )
        } else {
            0
        };
        if self.enhanced_doc.cursor_block != idx || self.enhanced_doc.cursor_col != col {
            self.enhanced_doc.set_cursor(idx, col, true);
            cx.notify();
        }
    }

    fn drag_extend_enhanced_from_point(
        &mut self,
        pos: Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.enhanced_selecting || self.view_mode != NoteViewMode::Enhanced {
            return;
        }
        let y = pos.y.as_f32();
        let x = pos.x.as_f32();
        let best_idx = {
            let map = self.enhanced_text_bounds.borrow();
            let mut best: Option<(usize, f32)> = None;
            for (&idx, &(_, top, _, bottom)) in map.iter() {
                if idx >= self.enhanced_doc.blocks.len() {
                    continue;
                }
                let dist = if y < top {
                    top - y
                } else if y > bottom {
                    y - bottom
                } else {
                    0.0
                };
                if best.is_none_or(|(_, d)| dist < d) {
                    best = Some((idx, dist));
                }
            }
            best.map(|(i, _)| i)
        };
        if let Some(idx) = best_idx {
            self.drag_extend_enhanced_select(idx, x, y, window, cx);
        }
    }

    fn begin_enhance_banner_exit(
        &mut self,
        meeting_id: i64,
        mut steps: Vec<EnhanceStep>,
        frozen_elapsed_secs: f32,
        cx: &mut Context<Self>,
    ) {
        if self.reduced_motion_enabled() || steps.is_empty() {
            self.enhance_banner_exit = None;
            cx.notify();
            return;
        }
        for s in &mut steps {
            s.active = false;
        }
        let started_at = Instant::now();
        self.enhance_banner_exit = Some(EnhanceBannerExit {
            meeting_id,
            steps,
            frozen_elapsed_secs,
            started_at,
        });
        cx.notify();

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let keep_going = this
                    .update(cx, |root, cx| {
                        let Some(exit) = root.enhance_banner_exit.as_ref() else {
                            return false;
                        };
                        if exit.started_at != started_at {
                            return false;
                        }
                        if exit.started_at.elapsed().as_secs_f32() >= ENHANCE_BANNER_EXIT_TOTAL_SECS
                        {
                            root.enhance_banner_exit = None;
                            cx.notify();
                            return false;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn push_or_update_enhance_step(
        &mut self,
        kind: EnhanceStepKind,
        label: impl Into<String>,
        detail: Option<String>,
    ) {
        let label = label.into();
        if let Some(existing) = self.enhance_steps.iter_mut().find(|s| s.kind == kind) {
            existing.label = label;
            if detail.is_some() {
                existing.detail = detail;
            }
            existing.active = true;
            return;
        }
        // Settle previous active steps before dropping in the new one.
        for prev in &mut self.enhance_steps {
            if prev.active {
                prev.active = false;
                match prev.kind {
                    EnhanceStepKind::LoadModel => {
                        prev.label = "Loaded local model".to_string();
                        if prev.detail.is_none() {
                            prev.detail = self.enhance_backend_label.clone();
                        }
                    }
                    EnhanceStepKind::ReadContext => {
                        prev.label = "Read transcript & notes".to_string();
                        if !self.enhance_context_summary.is_empty() {
                            prev.detail = Some(self.enhance_context_summary.clone());
                        }
                    }
                    EnhanceStepKind::Draft => {
                        prev.label = "Drafted enhanced notes".to_string();
                    }
                    EnhanceStepKind::WriteNotes => {
                        prev.label = "Wrote enhanced notes".to_string();
                    }
                    EnhanceStepKind::GroundCitations => {}
                }
            }
        }
        self.enhance_steps.push(EnhanceStep {
            kind,
            label,
            detail,
            active: true,
            appeared_at: Instant::now(),
        });
    }

    fn apply_enhance_status_to_steps(&mut self, msg: &str) {
        let trimmed = msg.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(backend) = trimmed.strip_prefix("Loaded model · ") {
            let nice = if backend.eq_ignore_ascii_case("GPU") {
                if cfg!(target_os = "macos") {
                    "Metal GPU"
                } else {
                    "Vulkan GPU"
                }
            } else {
                backend
            };
            self.enhance_backend_label = Some(nice.to_string());
            if let Some(s) = self
                .enhance_steps
                .iter_mut()
                .find(|s| s.kind == EnhanceStepKind::LoadModel)
            {
                s.detail = Some(nice.to_string());
            }
        } else if trimmed.starts_with("Loading model on CPU") {
            self.enhance_backend_label = Some("CPU".to_string());
            self.push_or_update_enhance_step(
                EnhanceStepKind::LoadModel,
                "Loading local model",
                Some("CPU fallback".to_string()),
            );
        } else if trimmed.starts_with("Loading local model") {
            self.push_or_update_enhance_step(
                EnhanceStepKind::LoadModel,
                "Loading local model",
                None,
            );
        } else if trimmed.starts_with("Preparing notes") {
            let detail = (!self.enhance_context_summary.is_empty())
                .then(|| self.enhance_context_summary.clone());
            self.push_or_update_enhance_step(
                EnhanceStepKind::ReadContext,
                "Reading transcript & notes",
                detail,
            );
        } else if let Some(pct) = trimmed.strip_prefix("Reading transcript · ") {
            let detail = if !self.enhance_context_summary.is_empty() {
                Some(format!("{} · {pct}", self.enhance_context_summary))
            } else {
                Some(pct.to_string())
            };
            self.push_or_update_enhance_step(
                EnhanceStepKind::ReadContext,
                "Reading transcript & notes",
                detail,
            );
        } else if trimmed.starts_with("Drafting enhanced notes") {
            self.push_or_update_enhance_step(
                EnhanceStepKind::Draft,
                "Drafting enhanced notes",
                None,
            );
        } else if trimmed.starts_with("Writing enhanced notes") {
            self.push_or_update_enhance_step(
                EnhanceStepKind::WriteNotes,
                "Writing enhanced notes",
                None,
            );
        }
    }

    pub fn cancel_enhancement(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.enhance_session.take() {
            let target_mid = session.meeting_id;
            self.enhance_status = None;
            let frozen_steps = std::mem::take(&mut self.enhance_steps);
            let frozen_secs = self.enhance_started_at.elapsed().as_secs_f32();
            session.stop();

            // Persist any partial enhanced notes streamed before Stop was clicked
            if let Some(m) = self.meetings.iter().find(|m| m.id == target_mid).cloned() {
                if !m.enhanced_notes.trim().is_empty() {
                    let partial = crate::enhance::normalize_enhanced_markdown(
                        &m.enhanced_notes,
                        &m.title,
                    );
                    self.store.update_meeting_enhanced_notes(target_mid, &partial);
                    if let Some(m_mut) = self.meetings.iter_mut().find(|x| x.id == target_mid) {
                        m_mut.enhanced_notes = partial.clone();
                    }
                    self.mark_home_events_dirty();
                    if self.active_meeting_id == Some(target_mid) {
                        self.enhanced_doc = NoteDoc::from_enhanced_markdown(&partial);
                        self.refresh_enhanced_caches();
                        self.enhanced_text_bounds.borrow_mut().clear();
                        self.enhanced_row_heights.borrow_mut().clear();
                    }
                }
            }
            self.begin_enhance_banner_exit(target_mid, frozen_steps, frozen_secs, cx);
        }
    }

    /// Resolve the active enhancement template for a meeting:
    /// per-note override -> folder default (if non-Enhanced) -> space default (if non-Enhanced) -> Enhanced.
    fn effective_template_for_meeting(&self, meeting: &MeetingRecord) -> &'static NoteTemplate {
        if !meeting.template_id.is_empty() {
            return template_by_id(&meeting.template_id);
        }
        if let Some(fid) = meeting.folder_id {
            if let Some(folder) = self.folders.iter().find(|f| f.id == fid) {
                if !folder.default_template.is_empty() && folder.default_template != "enhanced" {
                    return template_by_id(&folder.default_template);
                }
            }
        }
        if let Some(space) = self.spaces.iter().find(|s| s.id == meeting.space_id) {
            if !space.default_template.is_empty() && space.default_template != "enhanced" {
                return template_by_id(&space.default_template);
            }
        }
        template_by_id("enhanced")
    }

    pub fn select_meeting_template(
        &mut self,
        meeting_id: i64,
        template_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.store.update_meeting_template(meeting_id, template_id);
        if let Some(m) = self.meetings.iter_mut().find(|m| m.id == meeting_id) {
            m.template_id = template_id.to_string();
        }
        self.mark_home_events_dirty();
        self.clear_fades_with_prefix("enh-menu-regen");
        // Keep the template menu open so the user can click Regenerate when ready.
        cx.notify();
    }

    pub fn start_enhancement(&mut self, cx: &mut Context<Self>) {
        let Some(mid) = self.active_meeting_id else {
            return;
        };
        if self.enhance_session.is_some() || self.enhance_start_pending {
            return;
        }

        // Sequential memory lifecycle: stop & unload Parakeet (and cancel any pending recording)
        // before verifying or loading Qwen3.
        if self.recording_start_pending.take().is_some() {
            self.recording_start_gen = self.recording_start_gen.wrapping_add(1);
            self.recording_status = None;
        }
        if let Some(rec) = self.recording_session.take() {
            rec.stop();
            self.recording_poll_task = None;
            self.recording_meeting_id = None;
            self.sync_tray_recording_state();
            self.audio_level = 0.0;
        }

        let Some(start_gen) = try_begin_pending_flag(
            &mut self.enhance_start_pending,
            &mut self.enhance_start_gen,
        ) else {
            return;
        };
        let llm_id = self.selected_llm.clone();
        let llm_id_bg = llm_id.clone();
        self.enhance_status = Some("Verifying local model…".to_string());
        cx.notify();

        cx.spawn(async move |this, cx| {
            let (downloaded, gguf_path) = cx
                .background_executor()
                .spawn(async move {
                    let downloaded = models::is_model_downloaded(&llm_id_bg);
                    let path = if downloaded {
                        models::llm_gguf_path(&llm_id_bg)
                    } else {
                        None
                    };
                    (downloaded, path)
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.model_readiness
                    .insert(llm_id.clone(), downloaded && gguf_path.is_some());
                if !complete_pending_flag(
                    &mut root.enhance_start_pending,
                    root.enhance_start_gen,
                    start_gen,
                ) {
                    return;
                }
                if root.enhance_session.is_some() {
                    return;
                }
                if root.active_meeting_id != Some(mid) {
                    root.enhance_status = None;
                    cx.notify();
                    return;
                }
                if !downloaded {
                    if root.model_download.is_none() {
                        root.start_model_download(&llm_id, cx);
                    }
                    root.enhance_status = Some(
                        "Downloading Qwen3 model… click Enhance notes once ready.".to_string(),
                    );
                    cx.notify();
                    return;
                }
                let Some(gguf_path) = gguf_path else {
                    root.enhance_status =
                        Some("Selected enhancement model is unavailable.".to_string());
                    cx.notify();
                    return;
                };
                root.begin_enhancement_session(mid, gguf_path, cx);
            });
        })
        .detach();
    }

    fn begin_enhancement_session(
        &mut self,
        mid: i64,
        gguf_path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.flush_pending_saves();
        let Some(meeting) = self.meetings.iter().find(|m| m.id == mid).cloned() else {
            return;
        };
        let template_id = self.effective_template_for_meeting(&meeting).id.to_string();
        let raw_notes = self.note_doc.to_markdown();
        let segments = self.segments.clone();

        // Clear existing enhanced_notes so streamed tokens appear live from token 1
        if let Some(m) = self.meetings.iter_mut().find(|m| m.id == mid) {
            m.enhanced_notes.clear();
        }
        self.mark_home_events_dirty();
        self.enhanced_doc = NoteDoc::from_markdown("");
        self.enhanced_from_user.clear();
        self.enhanced_grounded.clear();
        self.enhanced_text_bounds.borrow_mut().clear();
        self.enhanced_row_heights.borrow_mut().clear();
        self.enhanced_selecting = false;
        self.hovered_enhanced_bullet = None;
        self.enhance_banner_exit = None;
        self.enhance_status = Some("Loading local model…".to_string());
        self.enhance_backend_label = None;
        self.enhance_context_summary = {
            let seg_count = segments.len();
            if seg_count > 0 {
                let mut spk_keys: HashSet<(u8, Option<i64>, String)> = HashSet::new();
                for s in &segments {
                    let ch = match s.channel {
                        SpeakerChannel::Mic => 0,
                        SpeakerChannel::Desktop => 1,
                    };
                    spk_keys.insert((ch, s.speaker_id, s.speaker_label.clone()));
                }
                let spk_n = spk_keys.len().max(1);
                if spk_n > 1 {
                    format!("{seg_count} lines, {spk_n} speakers")
                } else {
                    format!("{seg_count} lines")
                }
            } else {
                "Notes only".to_string()
            }
        };
        self.enhance_steps = vec![EnhanceStep {
            kind: EnhanceStepKind::LoadModel,
            label: "Loading local model".to_string(),
            detail: None,
            active: true,
            appeared_at: Instant::now(),
        }];
        self.enhance_started_at = Instant::now();
        self.enhance_session = Some(EnhanceSession::start(
            mid,
            gguf_path,
            meeting.title,
            meeting.created_at,
            raw_notes,
            segments,
            template_id,
            self.dictionary.clone(),
        ));
        cx.notify();

        // Poll streamed tokens, live stage logs & shimmer animation frames without blocking GPUI
        let initial_viewing_enhanced = self.view_mode == NoteViewMode::Enhanced;
        cx.spawn(async move |this, cx| {
            const PREVIEW_THROTTLE: Duration = Duration::from_millis(120);
            let mut preview_dirty = false;
            let mut last_preview_at: Option<Instant> = None;
            let mut was_viewing_enhanced = initial_viewing_enhanced;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(32))
                    .await;
                let keep_going = this
                    .update(cx, |root, cx| {
                        let Some(session) = root.enhance_session.as_ref() else {
                            return false;
                        };
                        let target_mid = session.meeting_id;
                        let is_active = root.active_meeting_id == Some(target_mid);
                        let is_viewing_enhanced =
                            is_active && root.view_mode == NoteViewMode::Enhanced;
                        let events = session.drain_events();
                        let mut finished = false;
                        let mut state_changed = false;
                        for ev in events {
                            match ev {
                                EnhanceEvent::Status(msg) => {
                                    root.apply_enhance_status_to_steps(&msg);
                                    root.enhance_status =
                                        if msg.is_empty() { None } else { Some(msg) };
                                    state_changed = true;
                                }
                                EnhanceEvent::Token(tok) => {
                                    if let Some(m) =
                                        root.meetings.iter_mut().find(|m| m.id == target_mid)
                                    {
                                        m.enhanced_notes.push_str(&tok);
                                        preview_dirty = true;
                                    }
                                }
                                EnhanceEvent::Finished(final_md) => {
                                    root.enhance_status = None;
                                    let frozen_secs =
                                        root.enhance_started_at.elapsed().as_secs_f32();
                                    let mut grounded_count = 0usize;
                                    let mut final_sections = 0usize;
                                    let mut final_bullets = 0usize;
                                    if !final_md.is_empty() {
                                        root.store
                                            .update_meeting_enhanced_notes(target_mid, &final_md);
                                        if let Some(m) =
                                            root.meetings.iter_mut().find(|m| m.id == target_mid)
                                        {
                                            m.enhanced_notes = final_md.clone();
                                        }
                                        root.mark_home_events_dirty();
                                        if is_active {
                                            root.enhanced_doc =
                                                NoteDoc::from_enhanced_markdown(&final_md);
                                            root.refresh_enhanced_caches();
                                            root.enhanced_text_bounds.borrow_mut().clear();
                                            root.enhanced_row_heights.borrow_mut().clear();
                                            grounded_count = root
                                                .enhanced_grounded
                                                .iter()
                                                .filter(|g| g.is_some())
                                                .count();
                                            for b in &root.enhanced_doc.blocks {
                                                if matches!(
                                                    b.kind,
                                                    BlockKind::Heading | BlockKind::Heading2
                                                ) {
                                                    final_sections += 1;
                                                } else if matches!(
                                                    b.kind,
                                                    BlockKind::Bullet | BlockKind::Checklist { .. }
                                                ) {
                                                    final_bullets += 1;
                                                }
                                            }
                                        }
                                    }
                                    let mut frozen_steps = std::mem::take(&mut root.enhance_steps);
                                    for s in &mut frozen_steps {
                                        s.active = false;
                                        if s.kind == EnhanceStepKind::WriteNotes {
                                            s.label = "Wrote enhanced notes".to_string();
                                            if final_sections > 0 || final_bullets > 0 {
                                                s.detail = Some(format!(
                                                    "{final_sections} sections, {final_bullets} bullets"
                                                ));
                                            }
                                        }
                                    }
                                    if grounded_count > 0 {
                                        frozen_steps.push(EnhanceStep {
                                            kind: EnhanceStepKind::GroundCitations,
                                            label: "Grounded citations".to_string(),
                                            detail: Some(format!(
                                                "{grounded_count} {} linked",
                                                if grounded_count == 1 { "quote" } else { "quotes" }
                                            )),
                                            active: false,
                                            appeared_at: Instant::now()
                                                - Duration::from_secs(1),
                                        });
                                    }
                                    root.begin_enhance_banner_exit(
                                        target_mid,
                                        frozen_steps,
                                        frozen_secs,
                                        cx,
                                    );
                                    preview_dirty = false;
                                    finished = true;
                                }
                                EnhanceEvent::Error(err) => {
                                    root.enhance_steps.clear();
                                    root.enhance_status = Some(err);
                                    if root
                                        .meetings
                                        .iter()
                                        .find(|m| m.id == target_mid)
                                        .is_some_and(|m| !m.enhanced_notes.is_empty())
                                    {
                                        root.mark_home_events_dirty();
                                    }
                                    state_changed = true;
                                    finished = true;
                                }
                            }
                        }

                        // If the user switched to (or back to) the enhancing meeting's Enhanced
                        // view mid-stream, clear the throttle timer and flush the normalized
                        // preview immediately on this tick.
                        if !finished && is_viewing_enhanced && !was_viewing_enhanced {
                            last_preview_at = None;
                            if root
                                .meetings
                                .iter()
                                .find(|m| m.id == target_mid)
                                .is_some_and(|m| !m.enhanced_notes.is_empty())
                            {
                                preview_dirty = true;
                            }
                        }
                        was_viewing_enhanced = is_viewing_enhanced;

                        if !finished
                            && preview_dirty
                            && is_viewing_enhanced
                            && last_preview_at.is_none_or(|t| t.elapsed() >= PREVIEW_THROTTLE)
                        {
                            if let Some(m) = root.meetings.iter().find(|m| m.id == target_mid) {
                                let preview = crate::enhance::normalize_enhanced_markdown(
                                    &m.enhanced_notes,
                                    &m.title,
                                );
                                root.enhanced_doc = NoteDoc::from_enhanced_markdown(&preview);
                                if let Some(w_step) = root
                                    .enhance_steps
                                    .iter_mut()
                                    .find(|s| s.kind == EnhanceStepKind::WriteNotes)
                                {
                                    let words = preview.split_whitespace().count();
                                    if words > 0 {
                                        w_step.detail = Some(format!("{words} words"));
                                    }
                                }
                                preview_dirty = false;
                                last_preview_at = Some(Instant::now());
                                state_changed = true;
                            }
                        }

                        if finished {
                            root.enhance_session = None;
                        }
                        if Self::should_notify_enhancement_tick(
                            is_active,
                            root.view_mode,
                            finished,
                        ) && (!root.reduced_motion_enabled() || state_changed || finished)
                        {
                            cx.notify();
                        }
                        !finished
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn stop_active_recording(&mut self, cx: &mut Context<Self>) {
        if self.recording_start_pending.take().is_some() {
            self.recording_start_gen = self.recording_start_gen.wrapping_add(1);
            self.recording_status = None;
            cx.notify();
        }
        if let Some(session) = &self.recording_session {
            session.stop();
            self.recording_status = Some("Stopping & unloading model...".to_string());
            cx.notify();
        }
    }

    fn set_license_error(&mut self, err: Option<String>, cx: &mut Context<Self>) {
        let show = err.is_some();
        if let Some(ref msg) = err {
            self.license_last_error = Some(msg.clone());
        }
        self.license_error = err;
        self.animate_fade("lic-err-vis", if show { 1.0 } else { 0.0 }, cx);
    }

    pub fn open_billing_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_tab = SettingsTab::Billing;
        self.settings_modal_open = true;
        self.license_input_focused = true;
        self.set_license_error(None, cx);
        self.reset_caret_blink();
        self.menu_open = false;
        self.active_menu = None;
        self.overlays
            .push(OverlayKind::SettingsModal, 4, self.focus_target);
        cx.notify();
    }

    pub fn open_updates_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_tab = SettingsTab::Updates;
        self.settings_modal_open = true;
        self.menu_open = false;
        self.active_menu = None;
        self.updater_snapshot = crate::updater::snapshot();
        self.overlays
            .push(OverlayKind::SettingsModal, 5, self.focus_target);
        cx.notify();
    }

    pub fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        crate::updater::check_now();
        self.updater_snapshot = crate::updater::snapshot();
        cx.notify();
    }

    pub fn install_update_and_restart(&mut self, cx: &mut Context<Self>) {
        if self.recording_session.is_some() {
            self.open_updates_settings(cx);
            return;
        }
        self.flush_pending_saves();
        crate::license::flush_pending_persist(Duration::from_secs(2));
        match crate::updater::apply_update_and_relaunch() {
            Ok(()) => {
                crate::voice_typing_os::shutdown_global_hook();
                crate::tray::shutdown();
                cx.quit();
            }
            Err(_) => {
                self.updater_snapshot = crate::updater::snapshot();
                self.open_updates_settings(cx);
            }
        }
    }

    pub fn dismiss_initial_license_prompt(&mut self, cx: &mut Context<Self>) {
        crate::license::dismiss_initial_prompt();
        self.license_snapshot = crate::license::snapshot();
        self.set_license_error(None, cx);
        self.license_input_focused = false;
        self.animate_fade("lic-init-modal", 0.0, cx);
        cx.notify();
    }

    pub fn license_input_mouse_down(
        &mut self,
        x: f32,
        clicks: usize,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.license_input_focused = true;
        self.license_key_input
            .handle_mouse_down(window, x, 13.0, clicks, shift);
        self.reset_caret_blink();
        cx.notify();
    }

    pub fn license_input_mouse_move(
        &mut self,
        x: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.license_key_input.dragging {
            self.license_key_input.handle_mouse_move(window, x, 13.0);
            cx.notify();
        }
    }

    pub fn submit_license_activation(&mut self, cx: &mut Context<Self>) {
        if self.license_busy {
            return;
        }
        let key = self.license_key_input.as_str().trim().to_string();
        if key.is_empty() {
            self.set_license_error(Some("Enter your Komma license key first.".to_string()), cx);
            cx.notify();
            return;
        }
        self.license_busy = true;
        self.set_license_error(None, cx);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { crate::license::activate_license_key(&key) })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.license_busy = false;
                match result {
                    Ok(snap) => {
                        root.license_snapshot = snap;
                        root.license_key_input.clear();
                        root.set_license_error(None, cx);
                        root.license_input_focused = false;
                        root.animate_fade("lic-init-modal", 0.0, cx);
                    }
                    Err(err) => {
                        root.set_license_error(Some(err), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn submit_license_deactivation(&mut self, cx: &mut Context<Self>) {
        if self.license_busy {
            return;
        }
        self.license_busy = true;
        self.set_license_error(None, cx);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { crate::license::deactivate_license_key() })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.license_busy = false;
                match result {
                    Ok(snap) => {
                        root.license_snapshot = snap;
                        root.set_license_error(None, cx);
                        if !root.license_snapshot.is_unlocked() {
                            root.settings_modal_open = false;
                            root.overlays.clear();
                            root.license_input_focused = true;
                        }
                    }
                    Err(err) => {
                        root.set_license_error(Some(err), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn handle_license_key_input(
        &mut self,
        ev: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let mods = ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();
        let key_char = ev.keystroke.key_char.as_deref();
        if key == "enter" {
            self.submit_license_activation(cx);
            return true;
        }
        let mut to_copy: Option<String> = None;
        let clip_read = || {
            cx.read_from_clipboard()
                .and_then(|item| item.text().map(|s| s.replace(['\r', '\n'], "")))
        };
        let handled = self.license_key_input.handle_key(
            key,
            key_char,
            &mods,
            128,
            clip_read,
            |s| to_copy = Some(s),
        );
        if let Some(s) = to_copy {
            cx.write_to_clipboard(ClipboardItem::new_string(s));
        }
        if handled {
            if self.license_error.is_some() {
                self.set_license_error(None, cx);
            }
            self.reset_caret_blink();
            cx.notify();
        }
        handled
    }

    pub fn toggle_recording(&mut self, cx: &mut Context<Self>) {
        if !crate::license::is_unlocked() {
            return;
        }
        let Some(mid) = self.active_meeting_id else {
            return;
        };

        // Cancel a pending verification/start if the user clicks Record again on the same meeting.
        if self.recording_start_pending == Some(mid) {
            self.recording_start_pending = None;
            self.recording_start_gen = self.recording_start_gen.wrapping_add(1);
            self.recording_status = None;
            cx.notify();
            return;
        }

        // Stopping an active recording session
        if self.recording_meeting_id == Some(mid) {
            if let Some(session) = &self.recording_session {
                session.stop();
            }
            self.recording_status = Some("Stopping & unloading model...".to_string());
            cx.notify();
            return;
        }

        // Stop any other meeting's recording first
        if let Some(session) = self.recording_session.take() {
            session.stop();
        }
        self.recording_poll_task = None;
        self.recording_meeting_id = None;
        self.sync_tray_recording_state();
        self.recording_active_channel = None;
        self.recording_partial = None;
        self.audio_level = 0.0;

        // Resolve active ASR model (fall back to Parakeet v3 if an unimplemented placeholder is selected)
        let active_asr_id = if models::is_asr_model_id(&self.selected_asr) {
            self.selected_asr.clone()
        } else {
            PARAKEET_V3_ID.to_string()
        };
        let active_asr_name = models::asr_display_name(&active_asr_id);
        let diarize_requested = self.diarize_enabled;

        let start_gen = begin_pending_id(
            &mut self.recording_start_pending,
            &mut self.recording_start_gen,
            mid,
        );
        self.recording_status = Some(format!("Verifying {active_asr_name}…"));
        cx.notify();

        let asr_id_bg = active_asr_id.clone();
        cx.spawn(async move |this, cx| {
            let (asr_ready, asr_path, diarize_path, seg_path) = cx
                .background_executor()
                .spawn(async move {
                    let asr_ready = models::is_model_downloaded(&asr_id_bg);
                    let asr_path = if asr_ready {
                        models::asr_gguf_path(&asr_id_bg)
                    } else {
                        None
                    };
                    let (diarize_path, seg_path) = if diarize_requested {
                        (
                            models::diarize_onnx_path(WESPEAKER_RESNET34_ID),
                            models::diarize_segmentation_onnx_path(WESPEAKER_RESNET34_ID),
                        )
                    } else {
                        (None, None)
                    };
                    (asr_ready, asr_path, diarize_path, seg_path)
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.model_readiness
                    .insert(active_asr_id.clone(), asr_ready && asr_path.is_some());
                if diarize_requested {
                    root.model_readiness.insert(
                        WESPEAKER_RESNET34_ID.to_string(),
                        diarize_path.is_some() && seg_path.is_some(),
                    );
                }
                if !complete_pending_id(
                    &mut root.recording_start_pending,
                    root.recording_start_gen,
                    mid,
                    start_gen,
                ) {
                    return;
                }
                if root.recording_session.is_some() {
                    return;
                }
                if !asr_ready {
                    if root.model_download.is_none() {
                        root.start_model_download(&active_asr_id, cx);
                    }
                    root.recording_status = Some(format!(
                        "Downloading {active_asr_name}... press Play once ready."
                    ));
                    if !root.transcript_expanded {
                        root.transcript_expanded = true;
                        root.animate_transcript(1.0, cx);
                    }
                    cx.notify();
                    return;
                }
                let Some(model_path) = asr_path else {
                    root.recording_status = None;
                    cx.notify();
                    return;
                };
                // Continue timestamps seamlessly from the last recorded segment instead of resetting to 00:00
                let base_offset_ms = if root.active_meeting_id == Some(mid) {
                    root.segments
                        .iter()
                        .map(|s| s.start_ms)
                        .max()
                        .map(|m| m + 2_000)
                        .unwrap_or(0)
                } else {
                    root.store
                        .segments_for_meeting(mid)
                        .iter()
                        .map(|s| s.start_ms)
                        .max()
                        .map(|m| m + 2_000)
                        .unwrap_or(0)
                };
                let (diarize_model_path, seg_model_path) = if root.diarize_enabled {
                    (diarize_path, seg_path)
                } else {
                    (None, None)
                };
                let (restricted_speaker_ids, expected_speakers) = root
                    .meetings
                    .iter()
                    .find(|m| m.id == mid)
                    .map(|m| (m.restricted_speaker_ids.clone(), m.expected_speakers))
                    .unwrap_or_default();
                let session = RecordingSession::start(
                    mid,
                    model_path,
                    diarize_model_path,
                    seg_model_path,
                    root.speakers.clone(),
                    restricted_speaker_ids,
                    expected_speakers,
                    root.selected_input_device.clone(),
                    root.selected_output_device.clone(),
                    base_offset_ms,
                );
                root.recording_meeting_id = Some(mid);
                root.sync_tray_recording_state();
                root.recording_session = Some(session);
                root.recording_status = Some("Loading Parakeet TDT 0.6B v3...".to_string());
                root.recording_active_channel = None;
                root.recording_partial = None;
                root.recording_anim_epoch = Instant::now();
                root.audio_level = 0.0;
                root.fades.insert("rec-pill-exp".to_string(), 0.0);
                root.animate_fade("rec-pill-exp", 1.0, cx);
                cx.notify();

                root.start_recording_poll_loop(cx);
            });
        })
        .detach();
    }

    fn start_recording_poll_loop(&mut self, cx: &mut Context<Self>) {
        // Poll live audio levels & transcription events at ~15 FPS (low CPU, smooth animations)
        self.recording_poll_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(65))
                    .await;
                let keep_going = this
                    .update(cx, |root, cx| {
                        let Some(session) = root.recording_session.as_ref() else {
                            root.recording_poll_task = None;
                            root.recording_meeting_id = None;
                            root.sync_tray_recording_state();
                            root.recording_active_channel = None;
                            root.recording_partial = None;
                            root.audio_level = 0.0;
                            cx.notify();
                            return false;
                        };
                        let rec_mid = session.meeting_id;
                        let (mic_lvl, desk_lvl) = session.levels();
                        let new_lvl = mic_lvl.max(desk_lvl);
                        let new_active_ch = session.active_channel();
                        let active_changed = new_active_ch != root.recording_active_channel;
                        let level_changed =
                            (new_lvl - root.audio_level).abs() > 0.025 || new_lvl > 0.04;
                        root.audio_level = new_lvl;
                        root.recording_active_channel = new_active_ch;

                        let events = session.drain_events();
                        let mut stopped = false;
                        let mut any_event = !events.is_empty();

                        for ev in events {
                            match ev {
                                TranscriptEvent::Status(msg) => {
                                    root.recording_status = Some(msg);
                                }
                                TranscriptEvent::Ready => {
                                    root.recording_status = None;
                                }
                                TranscriptEvent::Partial { channel, text } => {
                                    if root.active_meeting_id == Some(rec_mid) {
                                        let cur_y =
                                            (-root.meeting_scroll.offset().y.as_f32()).max(0.0);
                                        let max_y =
                                            root.meeting_scroll.max_offset().y.as_f32().max(0.0);
                                        let was_at_bottom =
                                            max_y <= 1.0 || (max_y - cur_y) <= 36.0;
                                        let text = root.compiled_dictionary.apply(&text);
                                        root.recording_partial = Some((channel, text));
                                        root.animate_live_bubble(cx);
                                        if root.view_mode == NoteViewMode::Transcript
                                            && was_at_bottom
                                        {
                                            root.schedule_meeting_scroll_bottom(cx);
                                        }
                                    }
                                }
                                TranscriptEvent::AutoCreatedSpeaker {
                                    name,
                                    color_idx,
                                    embeddings,
                                    sample_count,
                                    clips,
                                } => {
                                    let existing_id = root
                                        .speakers
                                        .iter()
                                        .find(|s| s.name.eq_ignore_ascii_case(&name))
                                        .map(|s| s.id);
                                    let new_id = if let Some(eid) = existing_id {
                                        eid
                                    } else {
                                        root.store.create_speaker(
                                            &name,
                                            color_idx,
                                            &embeddings,
                                            sample_count,
                                        )
                                    };
                                    root.store.link_meeting_speaker_label(
                                        rec_mid, &name, new_id, color_idx,
                                    );
                                    root.speakers = root.store.speakers();
                                    if !clips.is_empty() {
                                        cx.spawn(async move |this, cx| {
                                            cx.background_executor()
                                                .spawn(async move {
                                                    for clip in &clips {
                                                        let _ =
                                                            save_speaker_sample_wav(new_id, clip);
                                                    }
                                                })
                                                .await;
                                            let _ = this.update(cx, |root, cx| {
                                                if root.speakers.iter().any(|s| s.id == new_id) {
                                                    root.refresh_speaker_clips(new_id, false, cx);
                                                }
                                            });
                                        })
                                        .detach();
                                    }
                                    if let Some(session) = root.recording_session.as_ref() {
                                        let live_name = root
                                            .speakers
                                            .iter()
                                            .find(|s| s.id == new_id)
                                            .map(|s| s.name.clone())
                                            .unwrap_or_else(|| name.clone());
                                        let live_color = root
                                            .speakers
                                            .iter()
                                            .find(|s| s.id == new_id)
                                            .map(|s| s.color_idx)
                                            .unwrap_or(color_idx);
                                        session.push_diarizer_sync(DiarizerSync::LinkAutoCreated {
                                            old_label: name.clone(),
                                            speaker_id: new_id,
                                            name: live_name,
                                            color_idx: live_color,
                                            saved_profiles: root.speakers.clone(),
                                        });
                                    }
                                    if root.active_meeting_id == Some(rec_mid) {
                                        let mut updated_any = false;
                                        for seg in &mut root.segments {
                                            if seg.speaker_id.is_none()
                                                && seg.speaker_label == name
                                            {
                                                seg.speaker_id = Some(new_id);
                                                seg.speaker_color = Some(color_idx);
                                                updated_any = true;
                                            }
                                        }
                                        if updated_any {
                                            root.bump_transcript_segments_gen();
                                        }
                                    }
                                }
                                TranscriptEvent::Segment {
                                    channel,
                                    speaker_id,
                                    speaker_label,
                                    speaker_color,
                                    start_ms,
                                    text,
                                } => {
                                    let text = root.compiled_dictionary.apply(&text);
                                    if root
                                        .recording_partial
                                        .as_ref()
                                        .is_some_and(|(ch, _)| *ch == channel)
                                    {
                                        root.recording_partial = None;
                                    }
                                    root.live_bubble_size = (48.0, 35.5);
                                    root.live_bubble_target.set((48.0, 35.5));
                                    let mut speaker = speaker_label.unwrap_or_else(|| match channel {
                                        SpeakerChannel::Mic => "Me".to_string(),
                                        SpeakerChannel::Desktop => "Unknown speaker".to_string(),
                                    });
                                    let mut resolved_color = speaker_color;
                                    // If this speaker was auto-created earlier in the same call, link its DB id.
                                    let resolved_speaker_id = speaker_id.or_else(|| {
                                        if channel == SpeakerChannel::Desktop {
                                            root.speakers
                                                .iter()
                                                .find(|s| s.name.eq_ignore_ascii_case(&speaker))
                                                .map(|s| s.id)
                                        } else {
                                            None
                                        }
                                    });
                                    // Always resolve the latest name & color from `root.speakers` so
                                    // in-flight segments emitted mid-rename/recolor never use stale names.
                                    if let Some(sid) = resolved_speaker_id {
                                        if let Some(sp) = root.speakers.iter().find(|s| s.id == sid)
                                        {
                                            speaker = sp.name.clone();
                                            resolved_color = Some(sp.color_idx);
                                        }
                                    }
                                    let seg_id = root.store.add_segment_with_speaker(
                                        rec_mid,
                                        channel,
                                        resolved_speaker_id,
                                        &speaker,
                                        resolved_color,
                                        start_ms,
                                        &text,
                                    );
                                    if root.active_meeting_id == Some(rec_mid) {
                                        let cur_y =
                                            (-root.meeting_scroll.offset().y.as_f32()).max(0.0);
                                        let max_y =
                                            root.meeting_scroll.max_offset().y.as_f32().max(0.0);
                                        let was_at_bottom =
                                            max_y <= 1.0 || (max_y - cur_y) <= 36.0;
                                        root.segments.push(TranscriptSegment {
                                            id: seg_id,
                                            meeting_id: rec_mid,
                                            channel,
                                            speaker_id: resolved_speaker_id,
                                            speaker_label: speaker,
                                            speaker_color: resolved_color,
                                            start_ms,
                                            text,
                                        });
                                        root.bump_transcript_segments_gen();
                                        if root.view_mode == NoteViewMode::Transcript
                                            && was_at_bottom
                                        {
                                            root.schedule_meeting_scroll_bottom(cx);
                                        }
                                    }
                                }
                                TranscriptEvent::Error(err) => {
                                    root.recording_status = Some(err);
                                }
                                TranscriptEvent::Stopped => {
                                    stopped = true;
                                }
                            }
                        }

                        if stopped {
                            root.recording_session = None;
                            root.recording_poll_task = None;
                            root.recording_meeting_id = None;
                            root.sync_tray_recording_state();
                            root.recording_active_channel = None;
                            root.recording_partial = None;
                            root.audio_level = 0.0;
                            root.audio_settings_open = false;
                            root.cancel_audio_settings_scroll();
                            root.remove_overlay(OverlayKind::AudioSettings);
                            root.animate_fade("rec-pill-exp", 0.0, cx);
                            // Keep error text visible if one occurred, otherwise clear status
                            if root
                                .recording_status
                                .as_deref()
                                .is_some_and(|s| s.starts_with("Stopping"))
                            {
                                root.recording_status = None;
                            }
                            any_event = true;
                        }

                        let has_live_indicator = root.recording_active_channel.is_some()
                            || root.recording_partial.is_some();
                        if Self::should_notify_recording_tick(
                            any_event,
                            level_changed,
                            active_changed,
                            has_live_indicator,
                            root.reduced_motion_enabled(),
                        ) {
                            cx.notify();
                        }
                        !stopped
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    pub fn toggle_diarization_enabled(&mut self, cx: &mut Context<Self>) {
        self.diarize_enabled = !self.diarize_enabled;
        self.store.set(
            "diarize.enabled",
            if self.diarize_enabled { "true" } else { "false" },
        );
        self.animate_fade(
            "tr-diarize-act",
            if self.diarize_enabled { 1.0 } else { 0.0 },
            cx,
        );
        self.diarize_check_gen = self.diarize_check_gen.wrapping_add(1);
        if self.diarize_enabled {
            let check_gen = self.diarize_check_gen;
            cx.spawn(async move |this, cx| {
                let ready = cx
                    .background_executor()
                    .spawn(async move { models::is_model_downloaded(WESPEAKER_RESNET34_ID) })
                    .await;
                let _ = this.update(cx, |root, cx| {
                    root.model_readiness
                        .insert(WESPEAKER_RESNET34_ID.to_string(), ready);
                    if root.diarize_check_gen == check_gen
                        && root.diarize_enabled
                        && !ready
                        && root.model_download.is_none()
                    {
                        root.start_model_download(WESPEAKER_RESNET34_ID, cx);
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub fn create_new_speaker(&mut self, cx: &mut Context<Self>) {
        self.commit_rename_speaker(cx);
        let used: Vec<u32> = self.speakers.iter().map(|s| s.color_idx).collect();
        let color_idx = (0..(theme::SPEAKER_ACCENT_COUNT as u32))
            .find(|c| !used.contains(c))
            .unwrap_or((self.speakers.len() % theme::SPEAKER_ACCENT_COUNT) as u32);
        let default_name = format!("Speaker {}", self.speakers.len() + 1);
        let id = self.store.create_speaker(&default_name, color_idx, &[], 0);
        self.speakers = self.store.speakers();
        self.editing_speaker_id = Some(id);
        self.editing_speaker_name = default_name;
        self.focus_target = FocusTarget::SpeakerName;
        self.reset_caret_blink();
        self.enroll_status = None;
        cx.notify();
    }

    pub fn begin_rename_speaker(&mut self, speaker_id: i64, cx: &mut Context<Self>) {
        if self.editing_speaker_id == Some(speaker_id) {
            return;
        }
        self.commit_rename_speaker(cx);
        if let Some(sp) = self.speakers.iter().find(|s| s.id == speaker_id) {
            self.editing_speaker_id = Some(speaker_id);
            self.editing_speaker_name = sp.name.clone();
            self.focus_target = FocusTarget::SpeakerName;
            self.reset_caret_blink();
            cx.notify();
        }
    }

    pub fn commit_rename_speaker(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.editing_speaker_id.take() else {
            return;
        };
        let trimmed = self.editing_speaker_name.trim().to_string();
        self.editing_speaker_name.clear();
        if self.focus_target == FocusTarget::SpeakerName {
            self.focus_target = FocusTarget::Notes;
        }
        if !trimmed.is_empty() {
            if let Some(sp) = self.speakers.iter().find(|s| s.id == id) {
                let color_idx = sp.color_idx;
                let icon = sp.icon.clone();
                self.store
                    .update_speaker_profile(id, &trimmed, &icon, color_idx);
                self.speakers = self.store.speakers();
                if let Some(session) = self.recording_session.as_ref() {
                    session.push_diarizer_sync(DiarizerSync::UpdateProfile {
                        speaker_id: id,
                        name: trimmed.clone(),
                        color_idx,
                        saved_profiles: self.speakers.clone(),
                    });
                }
                if let Some(mid) = self.active_meeting_id {
                    self.segments = self.store.segments_for_meeting(mid);
                    self.bump_transcript_segments_gen();
                }
            }
        }
        cx.notify();
    }

    pub fn set_speaker_color(&mut self, speaker_id: i64, color_idx: u32, cx: &mut Context<Self>) {
        if let Some(sp) = self.speakers.iter().find(|s| s.id == speaker_id) {
            let name = sp.name.clone();
            let icon = sp.icon.clone();
            self.store
                .update_speaker_profile(speaker_id, &name, &icon, color_idx);
            self.speakers = self.store.speakers();
            if let Some(session) = self.recording_session.as_ref() {
                session.push_diarizer_sync(DiarizerSync::UpdateProfile {
                    speaker_id,
                    name: name.clone(),
                    color_idx,
                    saved_profiles: self.speakers.clone(),
                });
            }
            if let Some(mid) = self.active_meeting_id {
                self.segments = self.store.segments_for_meeting(mid);
                self.bump_transcript_segments_gen();
            }
            cx.notify();
        }
    }

    pub fn delete_speaker_profile(&mut self, speaker_id: i64, cx: &mut Context<Self>) {
        if self
            .enroll_session
            .as_ref()
            .is_some_and(|s| s.speaker_id == speaker_id)
            || self.enroll_start_pending == Some(speaker_id)
        {
            self.cancel_speaker_enroll(cx);
        }
        if self.editing_speaker_id == Some(speaker_id) {
            self.editing_speaker_id = None;
            self.editing_speaker_name.clear();
        }
        if self.open_speaker_clips_id == Some(speaker_id) {
            self.open_speaker_clips_id = None;
            self.cancel_scroll_animation(SmoothScrollId::SpeakerClipsList);
            self.speaker_clips_popover_gen = self.speaker_clips_popover_gen.wrapping_add(1);
            self.animate_fade("sp-clips-pop", 0.0, cx);
        }
        if self.last_speaker_clips_id == Some(speaker_id) {
            self.last_speaker_clips_id = None;
        }
        if self
            .speaker_brief_session
            .as_ref()
            .is_some_and(|s| s.meeting_id == speaker_id)
            || self.speaker_brief_start_pending == Some(speaker_id)
        {
            self.cancel_speaker_brief(cx);
        }
        self.speaker_briefs_cache.remove(&speaker_id);
        self.speaker_meetings_cache.remove(&speaker_id);
        self.speaker_meetings_rev = self.speaker_meetings_rev.wrapping_add(1);
        if self.active_page == Some(TabTarget::Speaker(speaker_id)) {
            self.set_active_page(Some(TabTarget::Speakers));
        }
        self.speaker_clips_cache.remove(&speaker_id);
        let next_gen = self
            .speaker_clips_gen
            .get(&speaker_id)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        self.speaker_clips_gen.insert(speaker_id, next_gen);
        self.store.delete_speaker(speaker_id);
        self.speakers = self.store.speakers();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .spawn(async move {
                    delete_all_speaker_samples(speaker_id);
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.refresh_speaker_clips(speaker_id, false, cx);
            });
        })
        .detach();
        if let Some(session) = self.recording_session.as_ref() {
            session.push_diarizer_sync(DiarizerSync::DeleteProfile {
                speaker_id,
                saved_profiles: self.speakers.clone(),
            });
        }
        if let Some(mid) = self.active_meeting_id {
            self.segments = self.store.segments_for_meeting(mid);
            self.bump_transcript_segments_gen();
            self.transcript_row_heights.borrow_mut().clear();
        }
        cx.notify();
    }

    pub fn toggle_speaker_clips_popover(&mut self, speaker_id: i64, cx: &mut Context<Self>) {
        if self.open_speaker_clips_id == Some(speaker_id) {
            self.open_speaker_clips_id = None;
            self.cancel_scroll_animation(SmoothScrollId::SpeakerClipsList);
            self.clear_fades_with_prefix("sp-pop-");
            self.speaker_clips_popover_gen = self.speaker_clips_popover_gen.wrapping_add(1);
            self.animate_fade("sp-clips-pop", 0.0, cx);
        } else {
            self.cancel_scroll_animation(SmoothScrollId::SpeakerClipsList);
            self.clear_fades_with_prefix("sp-pop-");
            if self.last_speaker_clips_id != Some(speaker_id) {
                self.speaker_clips_scroll.set_offset(point(px(0.), px(0.)));
            }
            self.open_speaker_clips_id = Some(speaker_id);
            self.last_speaker_clips_id = Some(speaker_id);
            self.speaker_clips_popover_gen = self.speaker_clips_popover_gen.wrapping_add(1);
            self.fades.insert("sp-clips-pop".to_string(), 0.0);
            self.animate_fade("sp-clips-pop", 1.0, cx);
            self.refresh_speaker_clips(speaker_id, true, cx);
        }
        cx.notify();
    }

    pub fn close_speaker_clips_popover(&mut self, cx: &mut Context<Self>) {
        if self.open_speaker_clips_id.is_some() {
            self.open_speaker_clips_id = None;
            self.cancel_scroll_animation(SmoothScrollId::SpeakerClipsList);
            self.clear_fades_with_prefix("sp-pop-");
            self.speaker_clips_popover_gen = self.speaker_clips_popover_gen.wrapping_add(1);
            self.animate_fade("sp-clips-pop", 0.0, cx);
            cx.notify();
        }
    }

    pub fn toggle_play_speaker_sample(
        &mut self,
        path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        let same = self
            .sample_player
            .as_ref()
            .is_some_and(|p| p.playing_path == path && !p.is_finished());
        if let Some(prev) = self.sample_player.take() {
            prev.stop();
        }
        self.sample_poll_task = None;
        if same {
            cx.notify();
            return;
        }
        if let Some(player) = SamplePlayer::play(path) {
            self.sample_player = Some(player);
            cx.notify();
            self.start_sample_poll_loop(cx);
        }
    }

    fn start_sample_poll_loop(&mut self, cx: &mut Context<Self>) {
        self.sample_poll_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(30))
                    .await;
                let keep = this
                    .update(cx, |root, cx| {
                        if root
                            .sample_player
                            .as_ref()
                            .is_none_or(|p| p.is_finished())
                        {
                            root.sample_player = None;
                            root.sample_poll_task = None;
                            cx.notify();
                            false
                        } else {
                            cx.notify();
                            true
                        }
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    pub fn delete_speaker_sample(&mut self, path: std::path::PathBuf, cx: &mut Context<Self>) {
        if self
            .sample_player
            .as_ref()
            .is_some_and(|p| p.playing_path == path)
        {
            if let Some(prev) = self.sample_player.take() {
                prev.stop();
            }
            self.sample_poll_task = None;
        }
        let speaker_id = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .and_then(|s| s.parse::<i64>().ok())
            .or(self.open_speaker_clips_id)
            .or(self.last_speaker_clips_id);
        if let Some(sp_id) = speaker_id {
            if let Some(cached) = self.speaker_clips_cache.get_mut(&sp_id) {
                cached.retain(|clip| clip.path != path);
            }
            let next_gen = self
                .speaker_clips_gen
                .get(&sp_id)
                .copied()
                .unwrap_or(0)
                .wrapping_add(1);
            self.speaker_clips_gen.insert(sp_id, next_gen);
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .spawn(async move {
                    delete_speaker_sample_wav(&path);
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                if let Some(sp_id) = speaker_id {
                    root.refresh_speaker_clips(sp_id, false, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub fn start_speaker_enroll(
        &mut self,
        speaker_id: i64,
        source: SpeakerChannel,
        cx: &mut Context<Self>,
    ) {
        self.commit_rename_speaker(cx);
        if self.enroll_session.is_some() || self.enroll_start_pending.is_some() {
            return;
        }
        let start_gen = begin_pending_id(
            &mut self.enroll_start_pending,
            &mut self.enroll_start_gen,
            speaker_id,
        );
        self.enroll_status = Some("Verifying WeSpeaker model…".to_string());
        cx.notify();

        cx.spawn(async move |this, cx| {
            let model_path = cx
                .background_executor()
                .spawn(async move { models::diarize_onnx_path(WESPEAKER_RESNET34_ID) })
                .await;
            let _ = this.update(cx, |root, cx| {
                if !complete_pending_id(
                    &mut root.enroll_start_pending,
                    root.enroll_start_gen,
                    speaker_id,
                    start_gen,
                ) {
                    return;
                }
                if root.enroll_session.is_some()
                    || !root.speakers.iter().any(|s| s.id == speaker_id)
                {
                    root.enroll_status = None;
                    cx.notify();
                    return;
                }
                let Some(model_path) = model_path else {
                    if root.model_download.is_none() {
                        root.start_model_download(WESPEAKER_RESNET34_ID, cx);
                    }
                    root.enroll_status = Some(
                        "Downloading WeSpeaker ResNet34-LM (~26 MB) — try again once ready."
                            .into(),
                    );
                    cx.notify();
                    return;
                };
                root.begin_speaker_enroll_session(speaker_id, source, model_path, cx);
            });
        })
        .detach();
    }

    fn begin_speaker_enroll_session(
        &mut self,
        speaker_id: i64,
        source: SpeakerChannel,
        model_path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        let session = VoiceEnrollSession::start(
            speaker_id,
            source,
            model_path,
            self.selected_input_device.clone(),
            self.selected_output_device.clone(),
        );
        self.enroll_session = Some(session);
        self.enroll_ui = Some(SpeakerEnrollUi {
            speaker_id,
            source,
            elapsed_secs: 0.0,
            level: 0.0,
            processing: false,
        });
        self.enroll_status = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(65))
                    .await;
                let keep_going = this
                    .update(cx, |root, cx| {
                        let Some(session) = root.enroll_session.as_ref() else {
                            root.enroll_ui = None;
                            cx.notify();
                            return false;
                        };
                        let sp_id = session.speaker_id;
                        let src = session.source;
                        match session.poll() {
                            EnrollEvent::Recording {
                                elapsed_secs,
                                level,
                            } => {
                                root.enroll_ui = Some(SpeakerEnrollUi {
                                    speaker_id: sp_id,
                                    source: src,
                                    elapsed_secs,
                                    level,
                                    processing: false,
                                });
                                cx.notify();
                                true
                            }
                            EnrollEvent::Processing => {
                                root.enroll_ui = Some(SpeakerEnrollUi {
                                    speaker_id: sp_id,
                                    source: src,
                                    elapsed_secs: 0.0,
                                    level: 0.0,
                                    processing: true,
                                });
                                cx.notify();
                                true
                            }
                            EnrollEvent::Done {
                                embedding,
                                audio_clip,
                            } => {
                                root.enroll_session = None;
                                root.enroll_ui = None;
                                if let Some(sp) = root.speakers.iter().find(|s| s.id == sp_id) {
                                    let mut embs = sp.embeddings.clone();
                                    let name = sp.name.clone();
                                    let new_count = sp.sample_count + 1;
                                    merge_speaker_embedding(&mut embs, embedding);
                                    root.store.update_speaker_embeddings(sp_id, &embs, new_count);
                                    root.speakers = root.store.speakers();
                                    root.enroll_status =
                                        Some(format!("Voice clip saved for {name}."));
                                    cx.spawn(async move |this, cx| {
                                        cx.background_executor()
                                            .spawn(async move {
                                                let _ = save_speaker_sample_wav(sp_id, &audio_clip);
                                            })
                                            .await;
                                        let _ = this.update(cx, |root, cx| {
                                            if root.speakers.iter().any(|s| s.id == sp_id) {
                                                root.refresh_speaker_clips(sp_id, false, cx);
                                            }
                                        });
                                    })
                                    .detach();
                                }
                                cx.notify();
                                false
                            }
                            EnrollEvent::Error(err) => {
                                root.enroll_session = None;
                                root.enroll_ui = None;
                                root.enroll_status = Some(err);
                                cx.notify();
                                false
                            }
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn finish_speaker_enroll(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.enroll_session {
            session.finish();
        }
        cx.notify();
    }

    pub fn cancel_speaker_enroll(&mut self, cx: &mut Context<Self>) {
        if self.enroll_start_pending.take().is_some() {
            self.enroll_start_gen = self.enroll_start_gen.wrapping_add(1);
            self.enroll_status = None;
        }
        if let Some(session) = self.enroll_session.take() {
            session.cancel();
        }
        self.enroll_ui = None;
        cx.notify();
    }

    pub fn toggle_transcript_search(&mut self, cx: &mut Context<Self>) {
        self.transcript_search_open = !self.transcript_search_open;
        let target = if self.transcript_search_open {
            self.focus_target = FocusTarget::TranscriptSearch;
            1.0
        } else {
            self.transcript_search_query.clear();
            self.focus_target = FocusTarget::Notes;
            0.0
        };
        self.reset_caret_blink();
        self.animate_transcript_search(target, cx);
    }

    pub fn focus_transcript_search(&mut self, cx: &mut Context<Self>) {
        if self.transcript_search_open {
            self.focus_target = FocusTarget::TranscriptSearch;
            self.reset_caret_blink();
            cx.notify();
        }
    }

    fn animate_transcript_search(&mut self, target: f32, cx: &mut Context<Self>) {
        self.transcript_search_target = target;
        if self.reduced_motion_enabled()
            || (self.transcript_search_progress - target).abs() < 0.001
        {
            self.transcript_search_progress = target;
            self.transcript_search_animating = false;
            cx.notify();
            return;
        }
        if self.transcript_search_animating {
            cx.notify();
            return;
        }
        self.transcript_search_animating = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let mut done = false;
                let alive = this
                    .update(cx, |root, cx| {
                        let delta = root.transcript_search_target - root.transcript_search_progress;
                        if delta.abs() < 0.008 {
                            root.transcript_search_progress = root.transcript_search_target;
                            root.transcript_search_animating = false;
                            done = true;
                        } else {
                            root.transcript_search_progress += delta * 0.24;
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !alive || done {
                    break;
                }
            }
        })
        .detach();
    }

    fn push_undo(&mut self, snapshot: String) {
        push_undo_capped(&mut self.undo_stack, snapshot, MAX_UNDO_HISTORY);
    }

    fn save_active_notes(&mut self, cx: &mut Context<Self>) {
        if let Some(mid) = self.active_meeting_id {
            let epoch = self.pending_saves.mark_notes_dirty(mid);
            self.schedule_debounced_save(epoch, cx);
        }
    }

    fn schedule_title_save(&mut self, mid: i64, cx: &mut Context<Self>) {
        let epoch = self.pending_saves.mark_title_dirty(mid);
        self.schedule_debounced_save(epoch, cx);
    }

    fn schedule_debounced_save(&mut self, epoch: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(SAVE_DEBOUNCE_MS))
                .await;
            let _ = this.update(cx, |root, _| {
                if let Some((notes_mid, title_mid)) = root.pending_saves.take_if_epoch(epoch) {
                    root.commit_pending_saves(notes_mid, title_mid);
                }
            });
        })
        .detach();
    }

    pub fn flush_pending_saves(&mut self) {
        let (notes_mid, title_mid) = self.pending_saves.take_all();
        self.commit_pending_saves(notes_mid, title_mid);
    }

    fn commit_pending_saves(&mut self, notes_mid: Option<i64>, title_mid: Option<i64>) {
        if let Some(mid) = notes_mid {
            if self.active_meeting_id == Some(mid) && self.meetings.iter().any(|m| m.id == mid) {
                let md = self.note_doc.to_markdown();
                self.store.update_meeting_raw_notes(mid, &md);
                if let Some(m) = self.meetings.iter_mut().find(|m| m.id == mid) {
                    m.raw_notes = md;
                }
                self.mark_home_events_dirty();
            }
        }
        if let Some(mid) = title_mid {
            if let Some(title) = self
                .meetings
                .iter()
                .find(|m| m.id == mid)
                .map(|m| m.title.clone())
            {
                self.store.update_meeting_title(mid, &title);
                self.mark_home_events_dirty();
            }
        }
    }

    fn sync_tab_title_for(&mut self, mid: i64, title: &str) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.meeting_id == mid) {
            tab.title = if title.trim().is_empty() {
                "Untitled meeting".into()
            } else {
                title.to_string()
            };
        }
        if self.recording_meeting_id == Some(mid) {
            self.sync_tray_recording_state();
        }
    }

    fn title_byte_at(s: &str, char_idx: usize) -> usize {
        s.char_indices()
            .nth(char_idx)
            .map(|(i, _)| i)
            .unwrap_or(s.len())
    }

    fn title_selection_range(&self) -> Option<(usize, usize)> {
        let a = self.title_anchor?;
        if a == self.title_cursor {
            None
        } else if a < self.title_cursor {
            Some((a, self.title_cursor))
        } else {
            Some((self.title_cursor, a))
        }
    }

    fn title_col_for_pos(
        &self,
        title: &str,
        click_x: f32,
        click_y: f32,
        window: &mut Window,
    ) -> usize {
        if title.is_empty() {
            return 0;
        }
        let (origin_x, origin_y, wrap_w) = self.title_bounds.get();
        let local_x = (click_x - origin_x).max(0.0);
        let local_y = (click_y - origin_y).max(0.0);
        let scale = window.rem_size().as_f32() / 16.0;
        let size = 30.0 * scale;
        let line_h = 38.0 * scale;
        let font = Font {
            family: FONT_SERIF.into(),
            features: FontFeatures::default(),
            fallbacks: None,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
        };
        let run = TextRun {
            len: title.len(),
            font,
            color: rgba(0xffffffff).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let wrap_opt = if wrap_w > 10.0 {
            Some(px(wrap_w))
        } else {
            None
        };
        let byte_idx = if let Ok(lines) =
            window
                .text_system()
                .shape_text(title.to_string().into(), px(size), &[run], wrap_opt, None)
        {
            if let Some(wrapped) = lines.first() {
                match wrapped.closest_index_for_position(
                    point(px(local_x), px(local_y)),
                    px(line_h),
                ) {
                    Ok(i) | Err(i) => i.min(title.len()),
                }
            } else {
                0
            }
        } else {
            let shaped = shape_text_line(
                window,
                title,
                rgba(0xffffffff).into(),
                size,
                FontWeight::BOLD,
                FONT_SERIF,
            );
            shaped.closest_index_for_x(px(local_x)).min(title.len())
        };
        title[..byte_idx].chars().count()
    }

    pub fn handle_smooth_scroll_lines(
        &mut self,
        id: SmoothScrollId,
        handle: ScrollHandle,
        delta_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.reduced_motion_enabled() {
            let step = self.smooth_scroll.apply_lines_immediate(id, handle, delta_y);
            if step.meeting_changed {
                self.animate_sticky_ts(window, cx);
            }
            if step.any_changed {
                cx.notify();
            }
            return step.any_changed;
        }
        let enqueued = self
            .smooth_scroll
            .enqueue_lines(id, handle, delta_y, Instant::now());
        if enqueued.schedule_frame {
            self.schedule_smooth_scroll_frame(window, cx);
        }
        enqueued.consumed
    }

    fn schedule_smooth_scroll_frame(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.on_next_frame(window, |this, window, cx| {
            let step = this.smooth_scroll.step(Instant::now());
            if step.meeting_changed {
                this.animate_sticky_ts(window, cx);
            }
            if step.any_changed {
                cx.notify();
            }
            if step.keep_animating {
                this.schedule_smooth_scroll_frame(window, cx);
            }
        });
    }

    pub fn cancel_scroll_animation(&mut self, id: SmoothScrollId) {
        self.smooth_scroll.cancel(id);
    }

    pub fn cancel_all_scroll_animations(&mut self) {
        self.smooth_scroll.cancel_all();
    }

    pub fn cancel_smooth_scroll(&mut self, id: SmoothScrollId) {
        self.cancel_scroll_animation(id);
    }

    fn cancel_audio_settings_scroll(&mut self) {
        self.cancel_scroll_animation(SmoothScrollId::AudioSettingsPopover);
        self.cancel_scroll_animation(SmoothScrollId::RecordingSettingsModal);
    }

    fn cancel_event_overlay_scroll(&mut self) {
        self.cancel_scroll_animation(SmoothScrollId::EventPopover);
        self.cancel_scroll_animation(SmoothScrollId::EventModalBody);
    }

    fn close_speaker_picker(&mut self) {
        self.speaker_picker = None;
        self.cancel_scroll_animation(SmoothScrollId::SpeakerPickerMenu);
    }

    fn cancel_autoscroll_animation(&mut self) {
        self.autoscroll_animating = false;
        self.autoscroll_last_frame = None;
    }

    pub fn stop_autoscroll(&mut self, cx: &mut Context<Self>) {
        self.cancel_autoscroll_animation();
        if self.autoscroll.take().is_some() {
            cx.notify();
        }
    }

    pub fn start_autoscroll(
        &mut self,
        handle: ScrollHandle,
        origin: Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.cancel_all_scroll_animations();
        if self.autoscroll.take().is_some() {
            self.cancel_autoscroll_animation();
            cx.notify();
            return;
        }
        if handle.max_offset().y.as_f32() <= 0.5 {
            return;
        }
        let started_at = Instant::now();
        self.autoscroll = Some(AutoScrollState {
            handle,
            origin,
            cursor: origin,
            started_at,
            dragged: false,
        });
        // Starts paused inside the deadzone until the pointer moves into an active scroll zone.
        self.cancel_autoscroll_animation();
        cx.notify();
    }

    fn update_autoscroll_cursor(
        &mut self,
        position: Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(st) = self.autoscroll.as_mut() {
            st.cursor = position;
            let dx = position.x.as_f32() - st.origin.x.as_f32();
            let dy = position.y.as_f32() - st.origin.y.as_f32();
            if dx * dx + dy * dy > 36.0 {
                st.dragged = true;
            }
        }
        self.sync_autoscroll_task(window, cx);
    }

    fn step_autoscroll_frame(
        &mut self,
        dt: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.autoscroll_animating {
            return false;
        }
        let Some(st) = self.autoscroll.as_ref() else {
            self.cancel_autoscroll_animation();
            return false;
        };
        let max_y = st.handle.max_offset().y.as_f32();
        if max_y <= 0.5 {
            self.autoscroll = None;
            self.cancel_autoscroll_animation();
            cx.notify();
            return false;
        }
        let dy = st.cursor.y.as_f32() - st.origin.y.as_f32();
        let cur = st.handle.offset();
        let Some((next_y, can_continue)) = autoscroll_step(dy, cur.y.as_f32(), max_y, dt) else {
            self.cancel_autoscroll_animation();
            return false;
        };
        if (next_y - cur.y.as_f32()).abs() > 1e-4 {
            st.handle.set_offset(point(cur.x, px(next_y)));
            if self.view_mode == NoteViewMode::Transcript
                && (self.sticky_ts_target_y.get() - self.sticky_ts_display_y.get()).abs() >= 0.35
            {
                self.animate_sticky_ts(window, cx);
            }
            cx.notify();
        }
        if !can_continue {
            self.cancel_autoscroll_animation();
        }
        can_continue
    }

    fn schedule_autoscroll_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.autoscroll_animating || self.autoscroll_frame_scheduled {
            return;
        }
        self.autoscroll_frame_scheduled = true;
        if self.autoscroll_last_frame.is_none() {
            self.autoscroll_last_frame = Some(Instant::now());
        }
        cx.on_next_frame(window, |this, window, cx| {
            this.autoscroll_frame_scheduled = false;
            if !this.autoscroll_animating {
                return;
            }
            let now = Instant::now();
            let dt = this
                .autoscroll_last_frame
                .replace(now)
                .map(|last| now.saturating_duration_since(last).as_secs_f32())
                .unwrap_or(1.0 / 60.0)
                .clamp(0.0, SCROLL_ANIM_MAX_DT);
            if this.step_autoscroll_frame(dt, window, cx) {
                this.schedule_autoscroll_frame(window, cx);
            }
        });
    }

    fn sync_autoscroll_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(st) = self.autoscroll.as_ref() else {
            self.cancel_autoscroll_animation();
            return;
        };
        let max_y = st.handle.max_offset().y.as_f32();
        if max_y <= 0.5 {
            self.autoscroll = None;
            self.cancel_autoscroll_animation();
            cx.notify();
            return;
        }
        let dy = st.cursor.y.as_f32() - st.origin.y.as_f32();
        let cur_y = st.handle.offset().y.as_f32();
        if !autoscroll_can_scroll(dy, cur_y, max_y) {
            self.cancel_autoscroll_animation();
            return;
        }
        if !self.autoscroll_animating {
            self.autoscroll_animating = true;
            self.autoscroll_last_frame = Some(Instant::now());
        }
        self.schedule_autoscroll_frame(window, cx);
    }

    /// Dispatch a keydown event to the topmost overlay on `self.overlays`.
    /// All keystrokes are consumed here so nothing leaks to obscured editors/titles.
    fn handle_overlay_key_down(
        &mut self,
        top: OverlayEntry,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mods = ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();
        let key_char = ev.keystroke.key_char.as_deref();

        if top.kind == OverlayKind::SettingsModal {
            if let Some((action, _)) = self.voice_typing_recording {
                if key == "escape"
                    && !mods.control
                    && !mods.alt
                    && !mods.shift
                    && !mods.platform
                    && action != VoiceTypingAction::CancelVoiceTyping
                {
                    self.cancel_voice_typing_shortcut_recording(cx);
                    return;
                }
                if is_modifier_key(key) {
                    let current = build_chord_from_gpui(mods, Some(key));
                    if current.len() >= self.voice_typing_recording_keys.len() {
                        self.voice_typing_recording_keys = current;
                        cx.notify();
                    }
                    return;
                }
                if ev.is_held {
                    return;
                }
                let keys = build_chord_from_gpui(mods, Some(key));
                if !keys.is_empty() {
                    self.commit_voice_typing_shortcut(keys, cx);
                }
                return;
            }
            if key == "escape"
                && self.settings_tab == SettingsTab::VoiceTyping
                && (self.voice_typing_lang_picker_open || self.voice_typing_mic_picker_open)
            {
                self.voice_typing_lang_picker_open = false;
                self.voice_typing_mic_picker_open = false;
                cx.notify();
                return;
            }
            if key == "escape"
                && self.settings_tab == SettingsTab::VoiceTyping
                && self.voice_typing_subpage != VoiceTypingSubpage::Main
            {
                self.set_voice_typing_subpage(VoiceTypingSubpage::Main, cx);
                return;
            }
        }

        if key == "escape" {
            self.dismiss_top_overlay(cx);
            return;
        }

        // Only reveal the keyboard focus outline (`:focus-visible`) when the user actively
        // navigates via Tab, or uses arrow keys inside a non-text menu/grid overlay.
        if key == "tab" {
            self.overlays.set_keyboard_focus_visible(true);
        } else if matches!(key, "up" | "down" | "left" | "right")
            && !matches!(
                top.kind,
                OverlayKind::CreateModal
                    | OverlayKind::SettingsModal
                    | OverlayKind::SpeakerMergeModal
            )
        {
            self.overlays.set_keyboard_focus_visible(true);
        }

        match top.kind {
            OverlayKind::CreateModalIconPicker => {
                let Some(is_speaker) = self
                    .create_modal
                    .as_ref()
                    .map(|m| matches!(m.kind, CreateModalKind::Speaker))
                else {
                    self.remove_overlay(OverlayKind::CreateModalIconPicker);
                    return;
                };
                let speaker_color_order: [usize; 11] = [5, 2, 7, 4, 0, 10, 6, 8, 3, 1, 9];
                let color_count = if is_speaker {
                    speaker_color_order.len()
                } else {
                    crate::theme::TAG_COLOR_COUNT
                };
                let icons = if is_speaker {
                    SPEAKER_ICONS
                } else {
                    FILLED_ICONS
                };
                let total = color_count + icons.len();
                let cols = if is_speaker { 8isize } else { 10isize };
                let cur = top.focus_index % total.max(1);
                match key {
                    "left" => {
                        let next = OverlayManager::step_index(cur, total, -1);
                        self.overlays
                            .set_focus_index(OverlayKind::CreateModalIconPicker, next);
                        cx.notify();
                    }
                    "right" => {
                        let next = OverlayManager::step_index(cur, total, 1);
                        self.overlays
                            .set_focus_index(OverlayKind::CreateModalIconPicker, next);
                        cx.notify();
                    }
                    "up" => {
                        let step = if cur < color_count { 10isize } else { cols };
                        let next = OverlayManager::step_index(cur, total, -step);
                        self.overlays
                            .set_focus_index(OverlayKind::CreateModalIconPicker, next);
                        cx.notify();
                    }
                    "down" => {
                        let step = if cur < color_count { 10isize } else { cols };
                        let next = OverlayManager::step_index(cur, total, step);
                        self.overlays
                            .set_focus_index(OverlayKind::CreateModalIconPicker, next);
                        cx.notify();
                    }
                    "home" => {
                        self.overlays
                            .set_focus_index(OverlayKind::CreateModalIconPicker, 0);
                        cx.notify();
                    }
                    "end" => {
                        self.overlays.set_focus_index(
                            OverlayKind::CreateModalIconPicker,
                            total.saturating_sub(1),
                        );
                        cx.notify();
                    }
                    "enter" | "space" => {
                        if cur < color_count {
                            let color_idx = if is_speaker {
                                speaker_color_order[cur]
                            } else {
                                cur
                            };
                            self.set_modal_color(color_idx, cx);
                        } else if let Some((icon_name, _)) = icons.get(cur - color_count) {
                            self.set_modal_icon(icon_name, cx);
                        }
                    }
                    _ => {}
                }
            }
            OverlayKind::CreateModalSpaceDropdown => {
                let len = self.spaces.len();
                if len == 0 {
                    return;
                }
                let cur = top.focus_index % len;
                match key {
                    "up" => {
                        let next = OverlayManager::step_index(cur, len, -1);
                        self.overlays
                            .set_focus_index(OverlayKind::CreateModalSpaceDropdown, next);
                        cx.notify();
                    }
                    "down" => {
                        let next = OverlayManager::step_index(cur, len, 1);
                        self.overlays
                            .set_focus_index(OverlayKind::CreateModalSpaceDropdown, next);
                        cx.notify();
                    }
                    "home" => {
                        self.overlays
                            .set_focus_index(OverlayKind::CreateModalSpaceDropdown, 0);
                        cx.notify();
                    }
                    "end" => {
                        self.overlays
                            .set_focus_index(OverlayKind::CreateModalSpaceDropdown, len - 1);
                        cx.notify();
                    }
                    "enter" | "space" => {
                        if let Some(sp) = self.spaces.get(cur) {
                            let sid = sp.id;
                            self.set_modal_space(sid, cx);
                        }
                    }
                    _ => {}
                }
            }
            OverlayKind::CreateModalTemplateDropdown => {
                let len = NOTE_TEMPLATES.len();
                if len == 0 {
                    return;
                }
                let cur = top.focus_index % len;
                match key {
                    "up" => {
                        let next = OverlayManager::step_index(cur, len, -1);
                        self.overlays
                            .set_focus_index(OverlayKind::CreateModalTemplateDropdown, next);
                        cx.notify();
                    }
                    "down" => {
                        let next = OverlayManager::step_index(cur, len, 1);
                        self.overlays
                            .set_focus_index(OverlayKind::CreateModalTemplateDropdown, next);
                        cx.notify();
                    }
                    "home" => {
                        self.overlays
                            .set_focus_index(OverlayKind::CreateModalTemplateDropdown, 0);
                        cx.notify();
                    }
                    "end" => {
                        self.overlays
                            .set_focus_index(OverlayKind::CreateModalTemplateDropdown, len - 1);
                        cx.notify();
                    }
                    "enter" | "space" => {
                        if let Some(tpl) = NOTE_TEMPLATES.get(cur) {
                            let tid = tpl.id;
                            self.set_modal_template(tid, cx);
                        }
                    }
                    _ => {}
                }
            }
            OverlayKind::CreateModal => {
                let Some(kind) = self.create_modal.as_ref().map(|m| m.kind) else {
                    self.remove_overlay(OverlayKind::CreateModal);
                    return;
                };
                let ring = create_modal_focus_ring(kind);
                let cur_idx = top.focus_index % ring.len();
                let active_ctrl = ring[cur_idx];

                if key == "tab" {
                    let next_idx = OverlayManager::cycle_index(cur_idx, ring.len(), mods.shift);
                    self.overlays
                        .set_focus_index(OverlayKind::CreateModal, next_idx);
                    if let Some(modal) = self.create_modal.as_mut() {
                        match ring[next_idx] {
                            CreateModalControl::NameInput => {
                                modal.focused_field = CreateModalField::Name;
                            }
                            CreateModalControl::DescriptionInput => {
                                modal.focused_field = CreateModalField::Description;
                            }
                            _ => {}
                        }
                    }
                    self.reset_caret_blink();
                    cx.notify();
                    return;
                }

                match active_ctrl {
                    CreateModalControl::NameInput | CreateModalControl::DescriptionInput => {
                        if key == "enter" {
                            let can_submit = self
                                .create_modal
                                .as_ref()
                                .is_some_and(|m| !m.name.as_str().trim().is_empty());
                            if can_submit {
                                self.submit_create_modal(cx);
                            }
                            return;
                        }
                        let mut to_copy: Option<String> = None;
                        let clip_read = || {
                            cx.read_from_clipboard()
                                .and_then(|item| item.text().map(|s| s.replace(['\r', '\n'], " ")))
                        };
                        let handled = if let Some(modal) = self.create_modal.as_mut() {
                            let target = match active_ctrl {
                                CreateModalControl::NameInput => &mut modal.name,
                                _ => &mut modal.description,
                            };
                            target.handle_key(key, key_char, &mods, 160, clip_read, |s| {
                                to_copy = Some(s)
                            })
                        } else {
                            false
                        };
                        if let Some(s) = to_copy {
                            cx.write_to_clipboard(ClipboardItem::new_string(s));
                        }
                        if handled {
                            self.reset_caret_blink();
                            cx.notify();
                        }
                    }
                    CreateModalControl::IconTrigger => {
                        if matches!(key, "enter" | "space") {
                            self.toggle_modal_icon_picker(cx);
                        }
                    }
                    CreateModalControl::SpaceSelect => {
                        if matches!(key, "enter" | "space" | "down") {
                            self.toggle_modal_space_dropdown(cx);
                        }
                    }
                    CreateModalControl::TemplateSelect => {
                        if matches!(key, "enter" | "space" | "down") {
                            self.toggle_modal_template_dropdown(cx);
                        }
                    }
                    CreateModalControl::CancelButton | CreateModalControl::CloseButton => {
                        if matches!(key, "enter" | "space") {
                            self.close_create_modal(cx);
                        }
                    }
                    CreateModalControl::SubmitButton => {
                        if matches!(key, "enter" | "space") {
                            let can_submit = self
                                .create_modal
                                .as_ref()
                                .is_some_and(|m| !m.name.as_str().trim().is_empty());
                            if can_submit {
                                self.submit_create_modal(cx);
                            }
                        }
                    }
                }
            }
            OverlayKind::DeleteModal => {
                let len = DELETE_MODAL_RING.len();
                let cur_idx = top.focus_index % len;
                match key {
                    "tab" => {
                        let next = OverlayManager::cycle_index(cur_idx, len, mods.shift);
                        self.overlays.set_focus_index(OverlayKind::DeleteModal, next);
                        cx.notify();
                    }
                    "left" => {
                        let next = OverlayManager::step_index(cur_idx, len, -1);
                        self.overlays.set_focus_index(OverlayKind::DeleteModal, next);
                        cx.notify();
                    }
                    "right" => {
                        let next = OverlayManager::step_index(cur_idx, len, 1);
                        self.overlays.set_focus_index(OverlayKind::DeleteModal, next);
                        cx.notify();
                    }
                    "enter" | "space" => match DELETE_MODAL_RING[cur_idx] {
                        DeleteModalControl::CancelButton | DeleteModalControl::CloseButton => {
                            self.close_delete_modal(cx);
                        }
                        DeleteModalControl::ConfirmButton => {
                            self.confirm_delete_modal(cx);
                        }
                    },
                    _ => {}
                }
            }
            OverlayKind::SpeakerMergeModal => {
                let ring = self.speaker_merge_focus_ring();
                if ring.is_empty() {
                    self.remove_overlay(OverlayKind::SpeakerMergeModal);
                    return;
                }
                let cur_idx = top.focus_index % ring.len();
                let active_ctrl = ring[cur_idx].clone();

                if key == "tab" {
                    let next = OverlayManager::cycle_index(cur_idx, ring.len(), mods.shift);
                    self.overlays
                        .set_focus_index(OverlayKind::SpeakerMergeModal, next);
                    self.reset_caret_blink();
                    cx.notify();
                    return;
                }

                match active_ctrl {
                    SpeakerMergeControl::NewSpeakerNameInput => {
                        if key == "enter" {
                            self.confirm_speaker_merge_modal(cx);
                            return;
                        }
                        let mut to_copy: Option<String> = None;
                        let clip_read = || {
                            cx.read_from_clipboard()
                                .and_then(|item| item.text().map(|s| s.replace(['\r', '\n'], " ")))
                        };
                        let handled = if let Some(modal) = self.speaker_merge_modal.as_mut() {
                            modal.new_speaker_name.handle_key(
                                key,
                                key_char,
                                &mods,
                                48,
                                clip_read,
                                |s| to_copy = Some(s),
                            )
                        } else {
                            false
                        };
                        if let Some(s) = to_copy {
                            cx.write_to_clipboard(ClipboardItem::new_string(s));
                        }
                        if handled {
                            self.reset_caret_blink();
                            cx.notify();
                        }
                    }
                    SpeakerMergeControl::Target(target) => match key {
                        "up" => {
                            let next = OverlayManager::step_index(cur_idx, ring.len(), -1);
                            self.overlays
                                .set_focus_index(OverlayKind::SpeakerMergeModal, next);
                            cx.notify();
                        }
                        "down" => {
                            let next = OverlayManager::step_index(cur_idx, ring.len(), 1);
                            self.overlays
                                .set_focus_index(OverlayKind::SpeakerMergeModal, next);
                            cx.notify();
                        }
                        "enter" | "space" => {
                            self.set_speaker_merge_target(target, cx);
                        }
                        _ => {}
                    },
                    SpeakerMergeControl::Scope(scope) => match key {
                        "up" | "left" => {
                            let next = OverlayManager::step_index(cur_idx, ring.len(), -1);
                            self.overlays
                                .set_focus_index(OverlayKind::SpeakerMergeModal, next);
                            cx.notify();
                        }
                        "down" | "right" => {
                            let next = OverlayManager::step_index(cur_idx, ring.len(), 1);
                            self.overlays
                                .set_focus_index(OverlayKind::SpeakerMergeModal, next);
                            cx.notify();
                        }
                        "enter" | "space" => {
                            self.set_speaker_merge_scope(scope, cx);
                        }
                        _ => {}
                    },
                    SpeakerMergeControl::CancelButton | SpeakerMergeControl::CloseButton => {
                        if matches!(key, "enter" | "space") {
                            self.close_speaker_merge_modal(cx);
                        }
                    }
                    SpeakerMergeControl::ApplyButton => {
                        if matches!(key, "enter" | "space") {
                            self.confirm_speaker_merge_modal(cx);
                        }
                    }
                }
            }
            OverlayKind::SettingsModal => {
                let dict_ids: Vec<i64> = self.dictionary.iter().map(|e| e.id).collect();
                let is_default = (self.ui_scale - 1.0).abs() < 0.01;
                let ring = settings_modal_focus_ring(
                    self.settings_tab,
                    self.voice_typing_subpage,
                    is_default,
                    &dict_ids,
                );
                let cur_idx = top.focus_index % ring.len();
                let active_ctrl = ring[cur_idx];

                if self.settings_tab == SettingsTab::Billing
                    && self.license_input_focused
                    && !self.license_snapshot.is_licensed()
                {
                    if self.handle_license_key_input(ev, cx) {
                        return;
                    }
                }

                if self.settings_tab == SettingsTab::Calendar
                    && self.cal_feed_focus != CalFeedField::None
                {
                    if key == "tab" {
                        self.cal_feed_focus = match self.cal_feed_focus {
                            CalFeedField::Name => CalFeedField::Url,
                            CalFeedField::Url | CalFeedField::None => CalFeedField::Name,
                        };
                        self.reset_caret_blink();
                        cx.notify();
                        return;
                    }
                    if key == "enter" {
                        if self.cal_feed_focus == CalFeedField::Name
                            && self.cal_feed_url_input.as_str().trim().is_empty()
                        {
                            self.cal_feed_focus = CalFeedField::Url;
                            self.reset_caret_blink();
                            cx.notify();
                        } else {
                            self.add_calendar_feed_from_input(cx);
                        }
                        return;
                    }
                    let mut to_copy: Option<String> = None;
                    let clip_read = || {
                        cx.read_from_clipboard()
                            .and_then(|item| item.text().map(|s| s.replace(['\r', '\n'], "")))
                    };
                    let target = match self.cal_feed_focus {
                        CalFeedField::Name => &mut self.cal_feed_name_input,
                        CalFeedField::Url | CalFeedField::None => &mut self.cal_feed_url_input,
                    };
                    let handled = target.handle_key(
                        key,
                        key_char,
                        &mods,
                        1024,
                        clip_read,
                        |s| to_copy = Some(s),
                    );
                    if let Some(s) = to_copy {
                        cx.write_to_clipboard(ClipboardItem::new_string(s));
                    }
                    if handled {
                        self.reset_caret_blink();
                        cx.notify();
                        return;
                    }
                }

                if key == "tab" {
                    let next = OverlayManager::cycle_index(cur_idx, ring.len(), mods.shift);
                    self.overlays
                        .set_focus_index(OverlayKind::SettingsModal, next);
                    match ring[next] {
                        SettingsModalControl::DictTermInput => {
                            self.dict_focus_field = DictField::Term;
                        }
                        SettingsModalControl::DictHintInput => {
                            self.dict_focus_field = DictField::Hint;
                        }
                        SettingsModalControl::DictAliasesInput => {
                            self.dict_focus_field = DictField::Aliases;
                        }
                        SettingsModalControl::VoiceTypingRepTriggerInput => {
                            self.rep_focus_field = RepField::Trigger;
                        }
                        SettingsModalControl::VoiceTypingRepValueInput => {
                            self.rep_focus_field = RepField::Value;
                        }
                        _ => {}
                    }
                    self.reset_caret_blink();
                    cx.notify();
                    return;
                }

                match active_ctrl {
                    SettingsModalControl::NavAppearance => match key {
                        "down" => {
                            self.overlays.set_focus_index(OverlayKind::SettingsModal, 1);
                            cx.notify();
                        }
                        "enter" | "space" => {
                            self.set_settings_tab(SettingsTab::Appearance, cx);
                        }
                        _ => {}
                    },
                    SettingsModalControl::NavDictionary => match key {
                        "up" => {
                            self.overlays.set_focus_index(OverlayKind::SettingsModal, 0);
                            cx.notify();
                        }
                        "down" => {
                            self.overlays.set_focus_index(OverlayKind::SettingsModal, 2);
                            cx.notify();
                        }
                        "enter" | "space" => {
                            self.set_settings_tab(SettingsTab::Dictionary, cx);
                        }
                        _ => {}
                    },
                    SettingsModalControl::NavVoiceTyping => match key {
                        "up" => {
                            self.overlays.set_focus_index(OverlayKind::SettingsModal, 1);
                            cx.notify();
                        }
                        "down" => {
                            self.overlays.set_focus_index(OverlayKind::SettingsModal, 3);
                            cx.notify();
                        }
                        "enter" | "space" => {
                            self.set_settings_tab(SettingsTab::VoiceTyping, cx);
                        }
                        _ => {}
                    },
                    SettingsModalControl::NavCalendar => match key {
                        "up" => {
                            self.overlays.set_focus_index(OverlayKind::SettingsModal, 2);
                            cx.notify();
                        }
                        "down" => {
                            self.overlays.set_focus_index(OverlayKind::SettingsModal, 4);
                            cx.notify();
                        }
                        "enter" | "space" => {
                            self.set_settings_tab(SettingsTab::Calendar, cx);
                        }
                        _ => {}
                    },
                    SettingsModalControl::NavBilling => match key {
                        "up" => {
                            self.overlays.set_focus_index(OverlayKind::SettingsModal, 3);
                            cx.notify();
                        }
                        "down" => {
                            self.overlays.set_focus_index(OverlayKind::SettingsModal, 5);
                            cx.notify();
                        }
                        "enter" | "space" => {
                            self.set_settings_tab(SettingsTab::Billing, cx);
                        }
                        _ => {}
                    },
                    SettingsModalControl::NavUpdates => match key {
                        "up" => {
                            self.overlays.set_focus_index(OverlayKind::SettingsModal, 4);
                            cx.notify();
                        }
                        "enter" | "space" => {
                            self.set_settings_tab(SettingsTab::Updates, cx);
                        }
                        _ => {}
                    },
                    SettingsModalControl::VoiceTypingEnableToggle => {
                        if matches!(key, "enter" | "space") {
                            self.set_voice_typing_enabled(!self.voice_typing_enabled, cx);
                        }
                    }
                    SettingsModalControl::VoiceTypingShortcutsRow => {
                        if matches!(key, "enter" | "space") {
                            self.set_voice_typing_subpage(
                                VoiceTypingSubpage::KeyboardShortcuts,
                                cx,
                            );
                        }
                    }
                    SettingsModalControl::VoiceTypingReplaceRow => {
                        if matches!(key, "enter" | "space") {
                            self.set_voice_typing_subpage(VoiceTypingSubpage::Replacements, cx);
                        }
                    }
                    SettingsModalControl::VoiceTypingBackButton => {
                        if matches!(key, "enter" | "space") {
                            self.set_voice_typing_subpage(VoiceTypingSubpage::Main, cx);
                        }
                    }
                    SettingsModalControl::VoiceTypingRepAddButton => {
                        if matches!(key, "enter" | "space") {
                            self.submit_voice_typing_replacement(cx);
                        }
                    }
                    SettingsModalControl::VoiceTypingRepTriggerInput
                    | SettingsModalControl::VoiceTypingRepValueInput => {
                        if key == "enter" {
                            if active_ctrl == SettingsModalControl::VoiceTypingRepTriggerInput
                                && self.rep_value_input.as_str().trim().is_empty()
                            {
                                self.rep_focus_field = RepField::Value;
                                self.overlays.set_focus_index(OverlayKind::SettingsModal, 5);
                                self.reset_caret_blink();
                                cx.notify();
                            } else {
                                self.submit_voice_typing_replacement(cx);
                            }
                            return;
                        }
                        let mut to_copy: Option<String> = None;
                        let clip_read = || {
                            cx.read_from_clipboard()
                                .and_then(|item| item.text().map(|s| s.replace(['\r', '\n'], " ")))
                        };
                        let target = if active_ctrl
                            == SettingsModalControl::VoiceTypingRepTriggerInput
                        {
                            &mut self.rep_trigger_input
                        } else {
                            &mut self.rep_value_input
                        };
                        let handled = target.handle_key(
                            key,
                            key_char,
                            &mods,
                            240,
                            clip_read,
                            |s| to_copy = Some(s),
                        );
                        if let Some(s) = to_copy {
                            cx.write_to_clipboard(ClipboardItem::new_string(s));
                        }
                        if handled {
                            self.reset_caret_blink();
                            cx.notify();
                        }
                    }
                    SettingsModalControl::ThemeLight => {
                        if matches!(key, "enter" | "space") {
                            self.set_theme_mode(ThemeMode::Light, cx);
                        } else if key == "right" {
                            let next = OverlayManager::cycle_index(cur_idx, ring.len(), false);
                            self.overlays
                                .set_focus_index(OverlayKind::SettingsModal, next);
                            cx.notify();
                        }
                    }
                    SettingsModalControl::ThemeDark => {
                        if matches!(key, "enter" | "space") {
                            self.set_theme_mode(ThemeMode::Dark, cx);
                        } else if key == "left" {
                            let next = OverlayManager::cycle_index(cur_idx, ring.len(), true);
                            self.overlays
                                .set_focus_index(OverlayKind::SettingsModal, next);
                            cx.notify();
                        }
                    }
                    SettingsModalControl::ScaleReset => {
                        if matches!(key, "enter" | "space") {
                            self.set_ui_scale(1.0, cx);
                        }
                    }
                    SettingsModalControl::ScaleDec => {
                        if matches!(key, "enter" | "space" | "left") {
                            self.step_ui_scale(-1, cx);
                        } else if key == "right" {
                            let next = OverlayManager::cycle_index(cur_idx, ring.len(), false);
                            self.overlays
                                .set_focus_index(OverlayKind::SettingsModal, next);
                            cx.notify();
                        }
                    }
                    SettingsModalControl::ScaleInc => {
                        if matches!(key, "enter" | "space" | "right") {
                            self.step_ui_scale(1, cx);
                        } else if key == "left" {
                            let next = OverlayManager::cycle_index(cur_idx, ring.len(), true);
                            self.overlays
                                .set_focus_index(OverlayKind::SettingsModal, next);
                            cx.notify();
                        }
                    }
                    SettingsModalControl::HideTabBarToggle => {
                        if matches!(key, "enter" | "space") {
                            self.set_hide_tab_bar(!self.hide_tab_bar, cx);
                        }
                    }
                    SettingsModalControl::CloseToTrayToggle => {
                        if matches!(key, "enter" | "space") {
                            self.set_close_to_tray(!self.close_to_tray, cx);
                        }
                    }
                    SettingsModalControl::ReduceMotionSystem => {
                        if matches!(key, "enter" | "space") {
                            self.set_reduce_motion_mode(ReduceMotionMode::System, cx);
                        } else if key == "right" {
                            let next = OverlayManager::cycle_index(cur_idx, ring.len(), false);
                            self.overlays
                                .set_focus_index(OverlayKind::SettingsModal, next);
                            cx.notify();
                        }
                    }
                    SettingsModalControl::ReduceMotionOn => {
                        if matches!(key, "enter" | "space") {
                            self.set_reduce_motion_mode(ReduceMotionMode::On, cx);
                        } else if key == "left" {
                            let next = OverlayManager::cycle_index(cur_idx, ring.len(), true);
                            self.overlays
                                .set_focus_index(OverlayKind::SettingsModal, next);
                            cx.notify();
                        } else if key == "right" {
                            let next = OverlayManager::cycle_index(cur_idx, ring.len(), false);
                            self.overlays
                                .set_focus_index(OverlayKind::SettingsModal, next);
                            cx.notify();
                        }
                    }
                    SettingsModalControl::ReduceMotionOff => {
                        if matches!(key, "enter" | "space") {
                            self.set_reduce_motion_mode(ReduceMotionMode::Off, cx);
                        } else if key == "left" {
                            let next = OverlayManager::cycle_index(cur_idx, ring.len(), true);
                            self.overlays
                                .set_focus_index(OverlayKind::SettingsModal, next);
                            cx.notify();
                        }
                    }
                    SettingsModalControl::DictAddButton => {
                        if matches!(key, "enter" | "space") {
                            self.submit_dictionary_entry(cx);
                        }
                    }
                    SettingsModalControl::DictDeleteEntry(eid) => {
                        if matches!(key, "enter" | "space" | "backspace" | "delete") {
                            self.open_delete_dictionary_entry_modal(eid, cx);
                        }
                    }
                    SettingsModalControl::DictTermInput
                    | SettingsModalControl::DictHintInput
                    | SettingsModalControl::DictAliasesInput => {
                        if key == "enter" {
                            self.submit_dictionary_entry(cx);
                            return;
                        }
                        let mut to_copy: Option<String> = None;
                        let clip_read = || {
                            cx.read_from_clipboard()
                                .and_then(|item| item.text().map(|s| s.replace(['\r', '\n'], " ")))
                        };
                        let target = match active_ctrl {
                            SettingsModalControl::DictTermInput => &mut self.dict_term_input,
                            SettingsModalControl::DictHintInput => &mut self.dict_hint_input,
                            _ => &mut self.dict_aliases_input,
                        };
                        let handled = target.handle_key(
                            key,
                            key_char,
                            &mods,
                            120,
                            clip_read,
                            |s| to_copy = Some(s),
                        );
                        if let Some(s) = to_copy {
                            cx.write_to_clipboard(ClipboardItem::new_string(s));
                        }
                        if handled {
                            self.reset_caret_blink();
                            cx.notify();
                        }
                    }
                }
            }
            OverlayKind::EventPopover => {
                if self.event_modal.is_none() {
                    self.cancel_event_overlay_scroll();
                    self.remove_overlay(OverlayKind::EventPopover);
                    return;
                }
                if key == "enter" {
                    let today = Local::now().date_naive();
                    // If the user is actively typing and the semantic suggestions dropdown is visible,
                    // Enter completes the top suggestion into the input without closing the modal.
                    let mut completed_from_dropdown = false;
                    if let Some(m) = self.event_modal.as_mut() {
                        if m.query_dirty && !m.query.as_str().trim().is_empty() {
                            let suggs =
                                crate::events::parse_at_date_suggestions(m.query.as_str(), today);
                            if let Some(first) = suggs.first() {
                                m.error_msg = None;
                                m.apply_schedule(&first.schedule);
                                m.sync_query_from_schedule();
                                completed_from_dropdown = true;
                            }
                        }
                    }
                    if completed_from_dropdown {
                        self.sync_event_block_anim(cx);
                        self.reset_caret_blink();
                        cx.notify();
                        return;
                    }
                    if let Some(m) = self.event_modal.as_mut() {
                        match crate::events::validate_at_date_query(m.query.as_str(), today) {
                            Ok(sched) => {
                                m.error_msg = None;
                                m.apply_schedule(&sched);
                            }
                            Err(msg) => {
                                m.error_msg = Some(msg);
                                cx.notify();
                                return;
                            }
                        }
                    }
                    self.save_event_modal(cx);
                    return;
                }
                if key == "tab" {
                    let today = Local::now().date_naive();
                    if let Some(m) = self.event_modal.as_mut() {
                        let suggs = crate::events::parse_at_date_suggestions(m.query.as_str(), today);
                        if let Some(first) = suggs.first() {
                            m.apply_schedule(&first.schedule);
                            m.sync_query_from_schedule();
                        }
                    }
                    self.sync_event_block_anim(cx);
                    self.reset_caret_blink();
                    return;
                }

                let mut edited = false;
                let mut copied_out: Option<String> = None;
                let clip_in = if (mods.control || mods.platform) && key == "v" {
                    cx.read_from_clipboard().and_then(|c| c.text())
                } else {
                    None
                };
                if let Some(m) = self.event_modal.as_mut() {
                    let before_text = m.query.as_str().to_string();
                    let handled = m.query.handle_key(
                        key,
                        key_char,
                        &mods,
                        64,
                        || clip_in,
                        |s| {
                            copied_out = Some(s);
                        },
                    );
                    if m.query.as_str() != before_text {
                        edited = true;
                        m.error_msg = None;
                        // Auto-convert `->` to `→` inside semantic date input
                        if key_char == Some(">") && m.query.as_str().contains("->") {
                            let new_s = m.query.as_str().replace("->", "→");
                            let cur = m.query.cursor.saturating_sub(1);
                            m.query = super::text_field::TextFieldState::new(new_s);
                            m.query.cursor = cur.min(m.query.as_str().chars().count());
                        }
                        m.query_dirty = true;
                        let today = Local::now().date_naive();
                        let suggs =
                            crate::events::parse_at_date_suggestions(m.query.as_str(), today);
                        if let Some(first) = suggs.first() {
                            m.apply_schedule(&first.schedule);
                        }
                    } else if handled {
                        self.reset_caret_blink();
                        cx.notify();
                    }
                }
                if let Some(copied) = copied_out {
                    cx.write_to_clipboard(ClipboardItem::new_string(copied));
                }
                if edited {
                    self.sync_event_block_anim(cx);
                    self.reset_caret_blink();
                }
            }
            OverlayKind::AppMenu => {
                let menus = default_menus();
                let len = menus.len();
                if len == 0 {
                    return;
                }
                let cur = top.focus_index % len;
                match key {
                    "up" | "left" => {
                        let next = OverlayManager::step_index(cur, len, -1);
                        self.overlays.set_focus_index(OverlayKind::AppMenu, next);
                        cx.notify();
                    }
                    "down" => {
                        let next = OverlayManager::step_index(cur, len, 1);
                        self.overlays.set_focus_index(OverlayKind::AppMenu, next);
                        cx.notify();
                    }
                    "home" => {
                        self.overlays.set_focus_index(OverlayKind::AppMenu, 0);
                        cx.notify();
                    }
                    "end" => {
                        self.overlays.set_focus_index(OverlayKind::AppMenu, len - 1);
                        cx.notify();
                    }
                    "right" | "enter" | "space" => {
                        self.set_active_menu(Some(cur), cx);
                    }
                    _ => {}
                }
            }
            OverlayKind::AppMenuSubmenu { menu_index } => {
                let menus = default_menus();
                let Some(menu) = menus.get(menu_index) else {
                    self.dismiss_top_overlay(cx);
                    return;
                };
                let entries: Vec<_> = menu
                    .items
                    .iter()
                    .filter_map(|item| match item {
                        MenuItem::Entry(e) => Some(e),
                        MenuItem::Separator => None,
                    })
                    .collect();
                let len = entries.len();
                if len == 0 {
                    return;
                }
                let cur = top.focus_index % len;
                match key {
                    "up" => {
                        let next = OverlayManager::step_index(cur, len, -1);
                        self.overlays.set_focus_index(top.kind, next);
                        cx.notify();
                    }
                    "down" => {
                        let next = OverlayManager::step_index(cur, len, 1);
                        self.overlays.set_focus_index(top.kind, next);
                        cx.notify();
                    }
                    "home" => {
                        self.overlays.set_focus_index(top.kind, 0);
                        cx.notify();
                    }
                    "end" => {
                        self.overlays.set_focus_index(top.kind, len - 1);
                        cx.notify();
                    }
                    "left" => {
                        self.dismiss_top_overlay(cx);
                    }
                    "right" => {
                        let next_menu = OverlayManager::step_index(menu_index, menus.len(), 1);
                        self.set_active_menu(Some(next_menu), cx);
                    }
                    "enter" | "space" => {
                        let action = entries[cur].action.boxed_clone();
                        self.close_menu(cx);
                        window.dispatch_action(action, cx);
                    }
                    _ => {}
                }
            }
            OverlayKind::TabContextMenu => {
                let Some((tab_id, _, _)) = self.tab_context_menu else {
                    self.remove_overlay(OverlayKind::TabContextMenu);
                    return;
                };
                let other_closable = self
                    .tabs
                    .iter()
                    .any(|tab| tab.meeting_id != tab_id && !tab.pinned);
                let len = if other_closable { 4 } else { 3 };
                let cur = top.focus_index % len;
                match key {
                    "up" => {
                        let next = OverlayManager::step_index(cur, len, -1);
                        self.overlays
                            .set_focus_index(OverlayKind::TabContextMenu, next);
                        cx.notify();
                    }
                    "down" => {
                        let next = OverlayManager::step_index(cur, len, 1);
                        self.overlays
                            .set_focus_index(OverlayKind::TabContextMenu, next);
                        cx.notify();
                    }
                    "home" => {
                        self.overlays
                            .set_focus_index(OverlayKind::TabContextMenu, 0);
                        cx.notify();
                    }
                    "end" => {
                        self.overlays
                            .set_focus_index(OverlayKind::TabContextMenu, len - 1);
                        cx.notify();
                    }
                    "enter" | "space" => {
                        self.close_tab_context_menu(cx);
                        match cur {
                            0 => self.toggle_pin_tab(tab_id, cx),
                            1 => self.create_and_open_meeting(cx),
                            2 => self.close_tab_by_id(tab_id, cx),
                            3 if other_closable => self.close_other_tabs(tab_id, cx),
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            OverlayKind::SidebarItemMenu => {
                let Some(menu) = self.sidebar_item_menu else {
                    self.remove_overlay(OverlayKind::SidebarItemMenu);
                    return;
                };
                let len = match menu.target {
                    SidebarMenuTarget::Space(_) => 3,
                    SidebarMenuTarget::Folder(_) => 2,
                };
                let cur = top.focus_index % len;
                match key {
                    "up" => {
                        let next = OverlayManager::step_index(cur, len, -1);
                        self.overlays
                            .set_focus_index(OverlayKind::SidebarItemMenu, next);
                        cx.notify();
                    }
                    "down" => {
                        let next = OverlayManager::step_index(cur, len, 1);
                        self.overlays
                            .set_focus_index(OverlayKind::SidebarItemMenu, next);
                        cx.notify();
                    }
                    "home" => {
                        self.overlays
                            .set_focus_index(OverlayKind::SidebarItemMenu, 0);
                        cx.notify();
                    }
                    "end" => {
                        self.overlays
                            .set_focus_index(OverlayKind::SidebarItemMenu, len - 1);
                        cx.notify();
                    }
                    "enter" | "space" => {
                        self.close_sidebar_item_menu(cx);
                        match menu.target {
                            SidebarMenuTarget::Space(sid) => match cur {
                                0 => self.open_create_folder_modal(sid, cx),
                                1 => self.open_rename_space_modal(sid, cx),
                                2 => self.open_delete_space_modal(sid, cx),
                                _ => {}
                            },
                            SidebarMenuTarget::Folder(fid) => match cur {
                                0 => self.open_rename_folder_modal(fid, cx),
                                1 => self.open_delete_folder_modal(fid, cx),
                                _ => {}
                            },
                        }
                    }
                    _ => {}
                }
            }
            OverlayKind::EnhancedMenu => {
                let len = NOTE_TEMPLATES.len();
                if len == 0 {
                    return;
                }
                let cur = top.focus_index % len;
                match key {
                    "up" => {
                        let next = OverlayManager::step_index(cur, len, -1);
                        self.overlays
                            .set_focus_index(OverlayKind::EnhancedMenu, next);
                        cx.notify();
                    }
                    "down" => {
                        let next = OverlayManager::step_index(cur, len, 1);
                        self.overlays
                            .set_focus_index(OverlayKind::EnhancedMenu, next);
                        cx.notify();
                    }
                    "home" => {
                        self.overlays.set_focus_index(OverlayKind::EnhancedMenu, 0);
                        cx.notify();
                    }
                    "end" => {
                        self.overlays
                            .set_focus_index(OverlayKind::EnhancedMenu, len - 1);
                        cx.notify();
                    }
                    "enter" | "space" => {
                        if let (Some(mid), Some(tpl)) =
                            (self.active_meeting_id, NOTE_TEMPLATES.get(cur))
                        {
                            let is_active = self
                                .meetings
                                .iter()
                                .find(|m| m.id == mid)
                                .is_some_and(|m| m.template_id == tpl.id);
                            if is_active {
                                self.close_enhanced_menu(cx);
                            } else {
                                self.select_meeting_template(mid, tpl.id, cx);
                            }
                        }
                    }
                    _ => {}
                }
            }
            OverlayKind::FolderPicker => {
                let targets = self.folder_picker_targets();
                let len = targets.len();
                if len == 0 {
                    return;
                }
                let cur = top.focus_index % len;
                match key {
                    "up" => {
                        let next = OverlayManager::step_index(cur, len, -1);
                        self.overlays
                            .set_focus_index(OverlayKind::FolderPicker, next);
                        cx.notify();
                    }
                    "down" => {
                        let next = OverlayManager::step_index(cur, len, 1);
                        self.overlays
                            .set_focus_index(OverlayKind::FolderPicker, next);
                        cx.notify();
                    }
                    "home" => {
                        self.overlays.set_focus_index(OverlayKind::FolderPicker, 0);
                        cx.notify();
                    }
                    "end" => {
                        self.overlays
                            .set_focus_index(OverlayKind::FolderPicker, len - 1);
                        cx.notify();
                    }
                    "enter" | "space" => {
                        if let (Some(mid), Some(&(sid, fid))) =
                            (self.active_meeting_id, targets.get(cur))
                        {
                            self.store.update_meeting_folder(mid, sid, fid);
                            self.meetings = self.store.meetings();
                            self.mark_home_events_dirty();
                            self.close_folder_picker(cx);
                        }
                    }
                    _ => {}
                }
            }
            OverlayKind::AudioSettings => {
                let out_base = 1 + self.audio_inputs.len();
                let model_base = out_base + 1 + self.audio_outputs.len();
                let models = [
                    PARAKEET_V3_ID,
                    COHERE_NANO_Q8_ID,
                    COHERE_NANO_Q4_ID,
                    "moonshine-base",
                    "whisper-base-en",
                ];
                let len = model_base + models.len();
                let cur = top.focus_index % len;
                match key {
                    "up" => {
                        let next = OverlayManager::step_index(cur, len, -1);
                        self.overlays
                            .set_focus_index(OverlayKind::AudioSettings, next);
                        cx.notify();
                    }
                    "down" => {
                        let next = OverlayManager::step_index(cur, len, 1);
                        self.overlays
                            .set_focus_index(OverlayKind::AudioSettings, next);
                        cx.notify();
                    }
                    "home" => {
                        self.overlays.set_focus_index(OverlayKind::AudioSettings, 0);
                        cx.notify();
                    }
                    "end" => {
                        self.overlays
                            .set_focus_index(OverlayKind::AudioSettings, len - 1);
                        cx.notify();
                    }
                    "enter" | "space" => {
                        if cur == 0 {
                            self.set_input_device(None, cx);
                        } else if cur < out_base {
                            if let Some(name) = self.audio_inputs.get(cur - 1).cloned() {
                                self.set_input_device(Some(name), cx);
                            }
                        } else if cur == out_base {
                            self.set_output_device(None, cx);
                        } else if cur < model_base {
                            if let Some(name) = self.audio_outputs.get(cur - out_base - 1).cloned()
                            {
                                self.set_output_device(Some(name), cx);
                            }
                        } else if let Some(&model_id) = models.get(cur - model_base) {
                            self.set_selected_asr(model_id, cx);
                            self.close_transcript_popovers(cx);
                        }
                    }
                    _ => {}
                }
            }
            OverlayKind::ModelPicker => {
                let models = [
                    PARAKEET_V3_ID,
                    COHERE_NANO_Q8_ID,
                    COHERE_NANO_Q4_ID,
                    "moonshine-base",
                    "whisper-base-en",
                ];
                let len = models.len() + 1; // + "Manage models…"
                let cur = top.focus_index % len;
                match key {
                    "up" => {
                        let next = OverlayManager::step_index(cur, len, -1);
                        self.overlays
                            .set_focus_index(OverlayKind::ModelPicker, next);
                        cx.notify();
                    }
                    "down" => {
                        let next = OverlayManager::step_index(cur, len, 1);
                        self.overlays
                            .set_focus_index(OverlayKind::ModelPicker, next);
                        cx.notify();
                    }
                    "home" => {
                        self.overlays.set_focus_index(OverlayKind::ModelPicker, 0);
                        cx.notify();
                    }
                    "end" => {
                        self.overlays
                            .set_focus_index(OverlayKind::ModelPicker, len - 1);
                        cx.notify();
                    }
                    "enter" | "space" => {
                        if cur < models.len() {
                            self.set_selected_asr(models[cur], cx);
                            self.close_transcript_popovers(cx);
                        } else {
                            self.close_transcript_popovers(cx);
                            self.open_or_focus(TabTarget::Models, cx);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let mods = ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();
        let key_char = ev.keystroke.key_char.as_deref();

        // Allow global Quit shortcuts to bypass overlay capture.
        if ((mods.platform || mods.control) && !mods.alt && key == "q")
            || (mods.alt && key == "f4")
        {
            return;
        }

        // Hard lock screen & initial license prompt capture all keyboard input.
        if !self.license_snapshot.is_unlocked() || self.license_snapshot.show_initial_prompt {
            self.license_input_focused = true;
            let _ = self.handle_license_key_input(ev, cx);
            return;
        }

        if self.autoscroll.is_some() && key == "escape" {
            self.stop_autoscroll(cx);
            return;
        }

        // Unified overlay stack dispatch: route to topmost overlay and swallow all unhandled keys.
        if let Some(top) = self.overlays.top().copied() {
            self.handle_overlay_key_down(top, ev, window, cx);
            return;
        }

        if self.active_meeting_id.is_none() {
            return;
        }

        // Clipboard & Select-All shortcuts in Title or Notes
        if (mods.control || mods.platform) && !mods.alt {
            if self.focus_target == FocusTarget::Title {
                let Some(mid) = self.active_meeting_id else {
                    return;
                };
                match key {
                    "a" => {
                        if let Some(m) = self.meetings.iter().find(|m| m.id == mid) {
                            self.title_anchor = Some(0);
                            self.title_cursor = m.title.chars().count();
                            self.reset_caret_blink();
                            cx.notify();
                        }
                        return;
                    }
                    "c" => {
                        if let Some((s, e)) = self.title_selection_range() {
                            if let Some(m) = self.meetings.iter().find(|m| m.id == mid) {
                                let sb = Self::title_byte_at(&m.title, s);
                                let eb = Self::title_byte_at(&m.title, e);
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    m.title[sb..eb].to_string(),
                                ));
                            }
                        }
                        return;
                    }
                    "x" => {
                        if let Some((s, e)) = self.title_selection_range() {
                            let mut updated = None;
                            if let Some(m) = self.meetings.iter_mut().find(|m| m.id == mid) {
                                let sb = Self::title_byte_at(&m.title, s);
                                let eb = Self::title_byte_at(&m.title, e);
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    m.title[sb..eb].to_string(),
                                ));
                                m.title.drain(sb..eb);
                                self.title_cursor = s;
                                self.title_anchor = None;
                                updated = Some(m.title.clone());
                            }
                            if let Some(t) = updated {
                                self.schedule_title_save(mid, cx);
                                self.sync_tab_title_for(mid, &t);
                                self.mark_home_events_dirty();
                                self.reset_caret_blink();
                                cx.notify();
                            }
                        }
                        return;
                    }
                    "v" => {
                        if let Some(raw) = cx
                            .read_from_clipboard()
                            .and_then(|item| item.text().map(|s| s.to_string()))
                        {
                            let clean = raw.replace(['\r', '\n'], " ");
                            let sel = self.title_selection_range();
                            let mut updated = None;
                            if let Some(m) = self.meetings.iter_mut().find(|m| m.id == mid) {
                                if let Some((s, e)) = sel {
                                    let sb = Self::title_byte_at(&m.title, s);
                                    let eb = Self::title_byte_at(&m.title, e);
                                    m.title.drain(sb..eb);
                                    self.title_cursor = s;
                                    self.title_anchor = None;
                                }
                                let bi = Self::title_byte_at(&m.title, self.title_cursor);
                                m.title.insert_str(bi, &clean);
                                self.title_cursor += clean.chars().count();
                                updated = Some(m.title.clone());
                            }
                            if let Some(t) = updated {
                                self.schedule_title_save(mid, cx);
                                self.sync_tab_title_for(mid, &t);
                                self.mark_home_events_dirty();
                                self.reset_caret_blink();
                                cx.notify();
                            }
                        }
                        return;
                    }
                    _ => {}
                }
                return;
            }
            if self.view_mode == NoteViewMode::Enhanced && self.focus_target != FocusTarget::Title {
                match key {
                    "a" => {
                        self.enhanced_doc.select_all();
                        cx.notify();
                        return;
                    }
                    "c" => {
                        self.copy_enhanced_notes(cx);
                        return;
                    }
                    _ => return,
                }
            }
            if self.focus_target == FocusTarget::Notes && self.view_mode == NoteViewMode::MyNotes {
                match key {
                    "a" => {
                        self.note_doc.select_all();
                        self.reset_caret_blink();
                        cx.notify();
                        return;
                    }
                    "c" => {
                        if let Some(sel) = self.note_doc.selected_text() {
                            cx.write_to_clipboard(ClipboardItem::new_string(sel));
                        }
                        return;
                    }
                    "x" => {
                        if let Some(sel) = self.note_doc.selected_text() {
                            cx.write_to_clipboard(ClipboardItem::new_string(sel));
                            let prev = self.note_doc.to_markdown();
                            let len_before = self.note_doc.blocks.len();
                            if self.note_doc.delete_selection() {
                                if self.note_doc.blocks.len() != len_before {
                                    self.invalidate_note_block_layout();
                                } else {
                                    self.invalidate_note_block_height(self.note_doc.cursor_block);
                                }
                                self.push_undo(prev);
                                self.redo_stack.clear();
                                self.save_active_notes(cx);
                                self.reset_caret_blink();
                                cx.notify();
                            }
                        }
                        return;
                    }
                    "v" => {
                        if let Some(text) = cx
                            .read_from_clipboard()
                            .and_then(|item| item.text().map(|s| s.to_string()))
                        {
                            let prev = self.note_doc.to_markdown();
                            let len_before = self.note_doc.blocks.len();
                            if self.note_doc.insert_str(&text) {
                                if self.note_doc.blocks.len() != len_before {
                                    self.invalidate_note_block_layout();
                                } else {
                                    self.invalidate_note_block_height(self.note_doc.cursor_block);
                                }
                                self.push_undo(prev);
                                self.redo_stack.clear();
                                self.save_active_notes(cx);
                                self.reset_caret_blink();
                                cx.notify();
                            }
                        }
                        return;
                    }
                    _ => {}
                }
            }
            return;
        }
        if mods.alt {
            return;
        }

        self.reset_caret_blink();

        match self.focus_target {
            FocusTarget::Title => {
                let Some(mid) = self.active_meeting_id else {
                    return;
                };
                let extend = mods.shift;
                let sel = self.title_selection_range();
                let mut updated_title = None;
                if let Some(m) = self.meetings.iter_mut().find(|m| m.id == mid) {
                    let len = m.title.chars().count();
                    self.title_cursor = self.title_cursor.min(len);
                    match key {
                        "left" => {
                            if !extend {
                                if let Some((s, _)) = sel {
                                    self.title_cursor = s;
                                    self.title_anchor = None;
                                } else {
                                    self.title_cursor = self.title_cursor.saturating_sub(1);
                                }
                            } else {
                                if self.title_anchor.is_none() {
                                    self.title_anchor = Some(self.title_cursor);
                                }
                                self.title_cursor = self.title_cursor.saturating_sub(1);
                            }
                            cx.notify();
                            return;
                        }
                        "right" => {
                            if !extend {
                                if let Some((_, e)) = sel {
                                    self.title_cursor = e;
                                    self.title_anchor = None;
                                } else if self.title_cursor < len {
                                    self.title_cursor += 1;
                                }
                            } else {
                                if self.title_anchor.is_none() {
                                    self.title_anchor = Some(self.title_cursor);
                                }
                                if self.title_cursor < len {
                                    self.title_cursor += 1;
                                }
                            }
                            cx.notify();
                            return;
                        }
                        "home" => {
                            if extend {
                                if self.title_anchor.is_none() {
                                    self.title_anchor = Some(self.title_cursor);
                                }
                            } else {
                                self.title_anchor = None;
                            }
                            self.title_cursor = 0;
                            cx.notify();
                            return;
                        }
                        "end" => {
                            if extend {
                                if self.title_anchor.is_none() {
                                    self.title_anchor = Some(self.title_cursor);
                                }
                            } else {
                                self.title_anchor = None;
                            }
                            self.title_cursor = len;
                            cx.notify();
                            return;
                        }
                        "backspace" => {
                            if let Some((s, e)) = sel {
                                let sb = Self::title_byte_at(&m.title, s);
                                let eb = Self::title_byte_at(&m.title, e);
                                m.title.drain(sb..eb);
                                self.title_cursor = s;
                                self.title_anchor = None;
                                updated_title = Some(m.title.clone());
                            } else if self.title_cursor > 0 {
                                let eb = Self::title_byte_at(&m.title, self.title_cursor);
                                let sb = Self::title_byte_at(&m.title, self.title_cursor - 1);
                                m.title.drain(sb..eb);
                                self.title_cursor -= 1;
                                updated_title = Some(m.title.clone());
                            }
                        }
                        "enter" | "down" => {
                            self.commit_placeholder_title_if_empty();
                            self.title_anchor = None;
                            self.focus_target = FocusTarget::Notes;
                            cx.notify();
                            return;
                        }
                        "space" => {
                            if let Some((s, e)) = sel {
                                let sb = Self::title_byte_at(&m.title, s);
                                let eb = Self::title_byte_at(&m.title, e);
                                m.title.drain(sb..eb);
                                self.title_cursor = s;
                                self.title_anchor = None;
                            }
                            let bi = Self::title_byte_at(&m.title, self.title_cursor);
                            m.title.insert(bi, ' ');
                            self.title_cursor += 1;
                            updated_title = Some(m.title.clone());
                        }
                        _ => {
                            if let Some(ch) =
                                key_char.filter(|s| !s.chars().any(|c| c.is_control()))
                            {
                                if let Some((s, e)) = sel {
                                    let sb = Self::title_byte_at(&m.title, s);
                                    let eb = Self::title_byte_at(&m.title, e);
                                    m.title.drain(sb..eb);
                                    self.title_cursor = s;
                                    self.title_anchor = None;
                                }
                                let bi = Self::title_byte_at(&m.title, self.title_cursor);
                                m.title.insert_str(bi, ch);
                                self.title_cursor += ch.chars().count();
                                updated_title = Some(m.title.clone());
                            }
                        }
                    }
                }
                if let Some(t) = updated_title {
                    self.schedule_title_save(mid, cx);
                    self.sync_tab_title_for(mid, &t);
                    self.mark_home_events_dirty();
                    cx.notify();
                }
            }
            FocusTarget::SpeakerName => match key {
                "backspace" => {
                    self.editing_speaker_name.pop();
                    cx.notify();
                }
                "enter" => {
                    self.commit_rename_speaker(cx);
                }
                "escape" => {
                    self.editing_speaker_id = None;
                    self.editing_speaker_name.clear();
                    self.focus_target = FocusTarget::Notes;
                    cx.notify();
                }
                "space" => {
                    self.editing_speaker_name.push(' ');
                    cx.notify();
                }
                _ => {
                    if let Some(ch) = key_char.filter(|s| !s.chars().any(|c| c.is_control())) {
                        self.editing_speaker_name.push_str(ch);
                        cx.notify();
                    }
                }
            },
            FocusTarget::DiarizeCount => match key {
                "backspace" => {
                    self.diarize_count_draft.pop();
                    let parsed = self
                        .diarize_count_draft
                        .parse::<u8>()
                        .ok()
                        .filter(|&v| v >= 1)
                        .map(|v| v.min(12));
                    let draft_copy = self.diarize_count_draft.clone();
                    self.set_meeting_expected_speakers(parsed, cx);
                    self.diarize_count_draft = draft_copy;
                    self.reset_caret_blink();
                    cx.notify();
                }
                "up" => {
                    self.step_meeting_expected_speakers(1, cx);
                    self.reset_caret_blink();
                }
                "down" => {
                    self.step_meeting_expected_speakers(-1, cx);
                    self.reset_caret_blink();
                }
                "enter" | "escape" => {
                    self.diarize_count_editor_open = false;
                    self.focus_target = FocusTarget::Notes;
                    cx.notify();
                }
                _ => {
                    if let Some(ch) = key_char {
                        let digits: String = ch.chars().filter(|c| c.is_ascii_digit()).collect();
                        if !digits.is_empty() {
                            let mut next_draft = self.diarize_count_draft.clone();
                            for d in digits.chars() {
                                if next_draft.len() >= 2 {
                                    next_draft.clear();
                                }
                                next_draft.push(d);
                            }
                            if let Ok(val) = next_draft.parse::<u16>() {
                                if val == 0 {
                                    self.set_meeting_expected_speakers(None, cx);
                                } else {
                                    let clamped = (val.min(12)) as u8;
                                    self.set_meeting_expected_speakers(Some(clamped), cx);
                                }
                            }
                            self.reset_caret_blink();
                        }
                    }
                }
            },
            FocusTarget::TranscriptSearch => match key {
                "backspace" => {
                    self.transcript_search_query.pop();
                    if self.view_mode == NoteViewMode::MyNotes {
                        if let Some(m) =
                            find_first_note_search_match(&self.note_doc, &self.transcript_search_query)
                        {
                            self.scroll_note_block_into_view(m, window);
                        }
                    }
                    cx.notify();
                }
                "escape" => {
                    self.transcript_search_open = false;
                    self.transcript_search_query.clear();
                    self.focus_target = FocusTarget::Notes;
                    cx.notify();
                }
                "space" => {
                    self.transcript_search_query.push(' ');
                    if self.view_mode == NoteViewMode::MyNotes {
                        if let Some(m) =
                            find_first_note_search_match(&self.note_doc, &self.transcript_search_query)
                        {
                            self.scroll_note_block_into_view(m, window);
                        }
                    }
                    cx.notify();
                }
                _ => {
                    if let Some(ch) = key_char.filter(|s| !s.chars().any(|c| c.is_control())) {
                        self.transcript_search_query.push_str(ch);
                        if self.view_mode == NoteViewMode::MyNotes {
                            if let Some(m) = find_first_note_search_match(
                                &self.note_doc,
                                &self.transcript_search_query,
                            ) {
                                self.scroll_note_block_into_view(m, window);
                            }
                        }
                        cx.notify();
                    }
                }
            },
            FocusTarget::Notes => {
                if self.view_mode != NoteViewMode::MyNotes {
                    return;
                }
                // Intercept navigation & Enter/Escape while the `/speaker` picker is open.
                if let Some(sp) = self.speaker_picker.clone() {
                    let count = self.speakers.len();
                    if count == 0 {
                        self.close_speaker_picker();
                    } else {
                        match key {
                            "escape" => {
                                self.close_speaker_picker();
                                cx.notify();
                                return;
                            }
                            "up" => {
                                if let Some(s) = self.speaker_picker.as_mut() {
                                    s.selected = if s.selected == 0 {
                                        count - 1
                                    } else {
                                        s.selected - 1
                                    };
                                }
                                cx.notify();
                                return;
                            }
                            "down" => {
                                if let Some(s) = self.speaker_picker.as_mut() {
                                    s.selected = (s.selected + 1) % count;
                                }
                                cx.notify();
                                return;
                            }
                            "enter" | "tab" => {
                                let name = self.speakers[sp.selected.min(count - 1)].name.clone();
                                self.insert_speaker_chip(&name, cx);
                                return;
                            }
                            k if k.len() == 1
                                && k.as_bytes()[0].is_ascii_digit()
                                && k != "0" =>
                            {
                                let idx = (k.as_bytes()[0] - b'1') as usize;
                                if idx < count {
                                    let name = self.speakers[idx].name.clone();
                                    self.insert_speaker_chip(&name, cx);
                                    return;
                                }
                                self.close_speaker_picker();
                            }
                            _ => {
                                self.close_speaker_picker();
                            }
                        }
                    }
                }
                // Intercept navigation & Enter/Escape while the `/` slash menu is open.
                if let Some(sm) = self.slash_menu.clone() {
                    if let Some(query) = self.note_doc.slash_query(sm.block_idx, sm.slash_col) {
                        let items = SlashCommand::filtered(&query);
                        match key {
                            "escape" => {
                                self.slash_menu = None;
                                cx.notify();
                                return;
                            }
                            "up" if !items.is_empty() => {
                                if let Some(s) = self.slash_menu.as_mut() {
                                    s.selected = if s.selected == 0 {
                                        items.len() - 1
                                    } else {
                                        s.selected - 1
                                    };
                                }
                                cx.notify();
                                return;
                            }
                            "down" if !items.is_empty() => {
                                if let Some(s) = self.slash_menu.as_mut() {
                                    s.selected = (s.selected + 1) % items.len();
                                }
                                cx.notify();
                                return;
                            }
                            "enter" if !items.is_empty() => {
                                let cmd = items[sm.selected.min(items.len() - 1)];
                                self.execute_slash_command(cmd, cx);
                                return;
                            }
                            k if !items.is_empty()
                                && !query.eq_ignore_ascii_case("h")
                                && k.len() == 1
                                && k.as_bytes()[0].is_ascii_digit()
                                && k != "0" =>
                            {
                                let idx = (k.as_bytes()[0] - b'1') as usize;
                                if idx < items.len() {
                                    self.execute_slash_command(items[idx], cx);
                                    return;
                                }
                            }
                            _ => {}
                        }
                    } else {
                        self.slash_menu = None;
                    }
                }

                if let Some(am) = self.at_menu.clone() {
                    if let Some(q) = self.note_doc.at_query(am.block_idx, am.at_col) {
                        let today = chrono::Local::now().date_naive();
                        let suggs = crate::events::parse_at_date_suggestions(&q, today);
                        if !suggs.is_empty() {
                            match key {
                                "escape" => {
                                    self.at_menu = None;
                                    cx.notify();
                                    return;
                                }
                                "up" => {
                                    if let Some(m) = self.at_menu.as_mut() {
                                        m.selected = if m.selected == 0 {
                                            suggs.len() - 1
                                        } else {
                                            m.selected - 1
                                        };
                                    }
                                    cx.notify();
                                    return;
                                }
                                "down" => {
                                    if let Some(m) = self.at_menu.as_mut() {
                                        m.selected = (m.selected + 1) % suggs.len();
                                    }
                                    cx.notify();
                                    return;
                                }
                                "tab" => {
                                    let idx = am.selected.min(suggs.len() - 1);
                                    let chosen = &suggs[idx];
                                    let token = format!("@{}", chosen.schedule.format_chip(today));
                                    let token_chars = token.chars().count();
                                    if let Some(b) = self.note_doc.blocks.get_mut(am.block_idx) {
                                        let s_byte = NoteDoc::byte_index_at(&b.text, am.at_col);
                                        let e_byte =
                                            NoteDoc::byte_index_at(&b.text, self.note_doc.cursor_col);
                                        b.text.replace_range(s_byte..e_byte, &token);
                                        self.note_doc.cursor_block = am.block_idx;
                                        self.note_doc.cursor_col = am.at_col + token_chars;
                                        self.note_doc.anchor = None;
                                    }
                                    self.reset_caret_blink();
                                    cx.notify();
                                    return;
                                }
                                "enter" => {
                                    let idx = am.selected.min(suggs.len() - 1);
                                    let chosen = &suggs[idx];
                                    let chip_text = chosen.schedule.format_chip(today);
                                    if q.trim().eq_ignore_ascii_case(&chip_text) {
                                        // Already completed — second Enter commits the event chip
                                        self.commit_at_date_suggestion(idx, cx);
                                    } else {
                                        // First Enter completes the suggestion into the text and keeps typing inside `@...`
                                        let token = format!("@{chip_text}");
                                        let token_chars = token.chars().count();
                                        if let Some(b) = self.note_doc.blocks.get_mut(am.block_idx) {
                                            let s_byte = NoteDoc::byte_index_at(&b.text, am.at_col);
                                            let e_byte = NoteDoc::byte_index_at(
                                                &b.text,
                                                self.note_doc.cursor_col,
                                            );
                                            b.text.replace_range(s_byte..e_byte, &token);
                                            self.note_doc.cursor_block = am.block_idx;
                                            self.note_doc.cursor_col = am.at_col + token_chars;
                                            self.note_doc.anchor = None;
                                        }
                                        self.reset_caret_blink();
                                        cx.notify();
                                    }
                                    return;
                                }
                                _ => {}
                            }
                        } else if key == "escape" {
                            self.at_menu = None;
                            cx.notify();
                            return;
                        }
                    } else {
                        self.at_menu = None;
                    }
                }

                let extend = mods.shift;
                let typed_slash = key_char == Some("/");
                let typed_at = key_char == Some("@");
                let col_before = self.note_doc.cursor_col;
                let block_before = self.note_doc.cursor_block;
                let prev_char_before_at = self
                    .note_doc
                    .blocks
                    .get(block_before)
                    .and_then(|b| {
                        if col_before == 0 {
                            None
                        } else {
                            b.text.chars().nth(col_before - 1)
                        }
                    });

                if self.event_edit_block.is_some() {
                    self.event_edit_stage = 0;
                    self.event_edit_block = None;
                }

                let len_before = self.note_doc.blocks.len();
                let (prev, changed, clear_slash_menu) = apply_note_key(
                    &mut self.note_doc,
                    key,
                    key_char,
                    extend,
                    |doc| doc.to_markdown(),
                );
                if clear_slash_menu {
                    self.slash_menu = None;
                }

                if typed_slash && changed {
                    self.at_menu = None;
                    self.slash_menu = Some(SlashMenuState {
                        block_idx: block_before,
                        slash_col: col_before,
                        selected: 0,
                    });
                } else if typed_at
                    && changed
                    && prev_char_before_at.is_none_or(|c| c.is_whitespace())
                {
                    self.slash_menu = None;
                    self.at_menu = Some(AtMenuState {
                        block_idx: block_before,
                        at_col: col_before,
                        selected: 0,
                    });
                } else if let Some(sm) = self.slash_menu.as_mut() {
                    match self.note_doc.slash_query(sm.block_idx, sm.slash_col) {
                        Some(q) => {
                            let items = SlashCommand::filtered(&q);
                            if items.is_empty() {
                                self.slash_menu = None;
                            } else {
                                sm.selected = sm.selected.min(items.len() - 1);
                            }
                        }
                        None => self.slash_menu = None,
                    }
                } else if let Some(am) = self.at_menu.clone() {
                    // Auto-convert `->` typed inside `@...` into a crisp `→` range arrow!
                    if key_char == Some(">") {
                        if let Some(b) = self.note_doc.blocks.get_mut(am.block_idx) {
                            let cur_b = NoteDoc::byte_index_at(&b.text, self.note_doc.cursor_col);
                            if cur_b >= 2 && b.text.get(cur_b - 2..cur_b) == Some("->") {
                                b.text.replace_range(cur_b - 2..cur_b, "→");
                                self.note_doc.cursor_col =
                                    self.note_doc.cursor_col.saturating_sub(1);
                            }
                        }
                    }
                    match self.note_doc.at_query(am.block_idx, am.at_col) {
                        Some(q) => {
                            let today = chrono::Local::now().date_naive();
                            let suggs = crate::events::parse_at_date_suggestions(&q, today);
                            if let Some(m) = self.at_menu.as_mut() {
                                if !suggs.is_empty() {
                                    m.selected = m.selected.min(suggs.len() - 1);
                                } else {
                                    m.selected = 0;
                                }
                            }
                        }
                        None => self.at_menu = None,
                    }
                }

                if changed {
                    if self.note_doc.blocks.len() != len_before {
                        self.invalidate_note_block_layout();
                    } else {
                        self.invalidate_note_block_height(block_before);
                        self.invalidate_note_block_height(self.note_doc.cursor_block);
                    }
                    if let Some(prev) = prev {
                        self.push_undo(prev);
                        self.redo_stack.clear();
                    }
                    self.save_active_notes(cx);
                }
                if changed || self.note_doc.cursor_block != block_before {
                    self.scroll_note_block_into_view(self.note_doc.cursor_block, window);
                }
                cx.notify();
            }
        }
    }

    // ---------- Meeting View Renderer ----------

    fn render_meeting_view(
        &self,
        t: &Theme,
        meeting: &MeetingRecord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let root = cx.entity().downgrade();
        let active_folder = meeting
            .folder_id
            .and_then(|fid| self.folders.iter().find(|f| f.id == fid));
        let active_space = self.spaces.iter().find(|s| s.id == meeting.space_id);
        let folder_label = active_folder
            .map(|f| f.name.clone())
            .or_else(|| active_space.map(|s| s.name.clone()))
            .unwrap_or_else(|| "Add to folder".into());
        let folder_icon = active_folder
            .map(|f| icon_by_name(&f.icon))
            .or_else(|| active_space.map(|s| icon_by_name(&s.icon)))
            .unwrap_or(ICON_FOLDER);
        let folder_icon_color = active_folder
            .map(|f| t.tag_color(f.color).fg)
            .or_else(|| active_space.map(|s| t.tag_color(s.color).fg))
            .unwrap_or(t.text_muted);

        let is_recording = self.recording_meeting_id == Some(meeting.id);
        let t_copy = *t;
        let mid = meeting.id;

        let smooth = |p: f32| {
            let c = p.clamp(0.0, 1.0);
            c * c * (3.0 - 2.0 * c)
        };
        let e_notes = smooth(self.fade("vtab-exp-notes"));
        let e_enh = smooth(self.fade("vtab-exp-enhanced"));
        let e_tr = smooth(self.fade("vtab-exp-transcript"));

        // Measure exact text widths at 13px UI font (toggle) and 12px (folder) so nothing clips/truncates
        let scale = (window.rem_size().as_f32() / 16.0).max(0.5);
        let active_tpl = self.effective_template_for_meeting(meeting);
        let (notes_txt_w, enh_txt_w, tr_txt_w, folder_txt_w) =
            MeetingToolbarWidthCache::get_or_measure(
                &self.meeting_toolbar_widths,
                scale,
                window.scale_factor(),
                active_tpl.name,
                &folder_label,
                || {
                    let measure_rem =
                        |window: &mut Window, text: &str, size_px: f32, weight: FontWeight| -> f32 {
                            let shaped = shape_text_line(
                                window,
                                text,
                                rgba(0xffffffff).into(),
                                size_px * scale,
                                weight,
                                FONT_UI,
                            );
                            (shaped.width.as_f32() / scale).ceil()
                        };
                    (
                        measure_rem(window, "Notes", 13.0, FontWeight::MEDIUM) + 2.0,
                        measure_rem(window, active_tpl.name, 13.0, FontWeight::MEDIUM) + 2.0,
                        measure_rem(window, "Transcript", 13.0, FontWeight::MEDIUM) + 2.0,
                        measure_rem(window, &folder_label, 12.0, FontWeight::NORMAL) + 2.0,
                    )
                },
            );

        // Fixed 28px icon box so icons NEVER shift/bounce
        let w_notes = 28.0 + (notes_txt_w + 8.0) * e_notes;
        let w_enh = 28.0 + (enh_txt_w + 13.0 + 7.0) * e_enh;
        let w_tr = 28.0 + (tr_txt_w + 8.0) * e_tr;

        // Smoothly slide the active pill background between Notes (0), Enhanced (1), Transcript (2)
        let vm_p = self.view_mode_progress.clamp(0.0, 2.0);
        let (ind_left, ind_w) = if vm_p <= 1.0 {
            let s = smooth(vm_p);
            (w_notes * s, w_notes * (1.0 - s) + w_enh * s)
        } else {
            let s = smooth(vm_p - 1.0);
            (
                w_notes + w_enh * s,
                w_enh * (1.0 - s) + w_tr * s,
            )
        };

        let op_notes = ((e_notes - 0.20) / 0.80).clamp(0.0, 1.0);
        let op_enh = ((e_enh - 0.20) / 0.80).clamp(0.0, 1.0);
        let op_tr = ((e_tr - 0.20) / 0.80).clamp(0.0, 1.0);

        let show_tt = |id: &str| {
            self.toolbar_tooltip_display.as_deref() == Some(id)
                && self.toolbar_tooltip_progress > 0.005
        };
        let play_btn_fade = self.fade("tb-play-stop");
        let wf_btn_fade = self.fade("rec-wf-btn");
        let rec_exp_raw = if is_recording {
            self.fades.get("rec-pill-exp").copied().unwrap_or(1.0)
        } else {
            self.fade("rec-pill-exp")
        };
        let e_rec = smooth(rec_exp_raw);
        let op_rec = ((e_rec - 0.20) / 0.80).clamp(0.0, 1.0);

        let notes_icon_k = e_notes.max(self.fade("vtab-hov-notes"));
        let enh_icon_k = e_enh.max(self.fade("vtab-hov-enhanced"));
        let tr_icon_k = e_tr.max(self.fade("vtab-hov-transcript"));

        // Folder button: exact 28x28 square when minimized; hovering (or open picker) smoothly slides open full name
        let folder_exp_raw = if self.folder_picker_open {
            1.0
        } else {
            self.fade("tb-folder-btn")
        };
        let e_folder = smooth(folder_exp_raw);
        let folder_btn_w = if e_folder < 0.005 {
            28.0
        } else {
            28.0 + (folder_txt_w + 8.0) * e_folder
        };
        let folder_text_op = ((e_folder - 0.20) / 0.80).clamp(0.0, 1.0);
        let folder_btn_bg = crate::theme::lerp_rgb(t.bg_canvas, t.bg_hover, folder_exp_raw);

        let view_tab_bar = div()
            .mt(rem(12.))
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(rem(10.))
            // Left group: click-only 3-tab toggle + hover-expanding square Folder button (both 28px tall)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem(6.))
                    // 3-tab toggle: Notes | Enhanced | Transcript (click-only slide & expand)
                    .child(
                        div()
                            .relative()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .relative()
                                    .h(rem(28.))
                                    .rounded(rem(9.))
                                    .bg(rgba(t.bg_canvas))
                                    .border_1()
                                    .border_color(rgba(t.border_subtle))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    // Sliding active pill highlight
                                    .child(
                                        div()
                                            .absolute()
                                            .top_0()
                                            .bottom_0()
                                            .left(rem(ind_left))
                                            .w(rem(ind_w))
                                            .rounded(rem(8.))
                                            .bg(rgba(t.bg_elevated))
                                            .shadow(vec![t.shadow_sm()]),
                                    )
                                    // Tab 1: Notes
                                    .child(
                                        div()
                                            .id("pill-my-notes")
                                            .relative()
                                            .w(rem(w_notes))
                                            .h_full()
                                            .cursor_pointer()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_start()
                                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                this.animate_fade(
                                                    "vtab-hov-notes",
                                                    if *hovered { 1.0 } else { 0.0 },
                                                    cx,
                                                );
                                                if *hovered {
                                                    this.set_toolbar_tooltip_hover(
                                                        Some("vtab-notes"),
                                                        cx,
                                                    );
                                                } else {
                                                    this.clear_toolbar_tooltip_hover(
                                                        "vtab-notes",
                                                        cx,
                                                    );
                                                }
                                            }))
                                            .on_clickable(cx.listener(|this, _, _, cx| {
                                                this.dismiss_toolbar_tooltip("vtab-notes", cx);
                                                this.set_view_mode(NoteViewMode::MyNotes, cx);
                                            }))
                                            .child(
                                                div()
                                                    .w(rem(28.))
                                                    .h_full()
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(
                                                        svg()
                                                            .data(ICON_LINES)
                                                            .w(rem(12.))
                                                            .h(rem(12.))
                                                            .flex_shrink_0()
                                                            .text_color(rgba(
                                                                crate::theme::lerp_rgb(
                                                                    t.text_faint,
                                                                    t.text_secondary,
                                                                    notes_icon_k,
                                                                ),
                                                            )),
                                                    ),
                                            )
                                            .when(op_notes > 0.01, |el| {
                                                el.child(
                                                    div()
                                                        .w(rem((notes_txt_w + 8.0) * e_notes))
                                                        .pt(px(1.))
                                                        .pr(rem(8.))
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .opacity(op_notes)
                                                        .font_family(FONT_UI)
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_size(rem(13.))
                                                        .text_color(rgba(t.text_secondary))
                                                        .child("Notes"),
                                                )
                                            })
                                            .when(show_tt("vtab-notes"), |el| {
                                                el.child(render_anchored_tooltip(
                                                    "Notes",
                                                    None,
                                                    self.toolbar_tooltip_progress,
                                                    t,
                                                ))
                                            }),
                                    )
                                    // Tab 2: Enhanced (with dropdown chevron when active)
                                    .child(
                                        div()
                                            .id("pill-enhanced")
                                            .relative()
                                            .w(rem(w_enh))
                                            .h_full()
                                            .cursor_pointer()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_start()
                                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                this.animate_fade(
                                                    "vtab-hov-enhanced",
                                                    if *hovered { 1.0 } else { 0.0 },
                                                    cx,
                                                );
                                                if *hovered {
                                                    this.set_toolbar_tooltip_hover(
                                                        Some("vtab-enhanced"),
                                                        cx,
                                                    );
                                                } else {
                                                    this.clear_toolbar_tooltip_hover(
                                                        "vtab-enhanced",
                                                        cx,
                                                    );
                                                }
                                            }))
                                            .on_clickable(cx.listener(|this, _, _, cx| {
                                                this.dismiss_toolbar_tooltip(
                                                    "vtab-enhanced",
                                                    cx,
                                                );
                                                if this.view_mode == NoteViewMode::Enhanced {
                                                    this.toggle_enhanced_menu(cx);
                                                } else {
                                                    this.set_view_mode(
                                                        NoteViewMode::Enhanced,
                                                        cx,
                                                    );
                                                }
                                            }))
                                            .child(
                                                div()
                                                    .w(rem(28.))
                                                    .h_full()
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(
                                                        svg()
                                                            .data(active_tpl.icon())
                                                            .w(rem(14.))
                                                            .h(rem(14.))
                                                            .flex_shrink_0()
                                                            .text_color(rgba(
                                                                crate::theme::lerp_rgb(
                                                                    t.text_faint,
                                                                    t.text_secondary,
                                                                    enh_icon_k,
                                                                ),
                                                            )),
                                                    ),
                                            )
                                            .when(op_enh > 0.01, |el| {
                                                el.child(
                                                    div()
                                                        .w(rem((enh_txt_w + 13.0 + 7.0) * e_enh))
                                                        .pr(rem(7.))
                                                        .overflow_hidden()
                                                        .opacity(op_enh)
                                                        .flex()
                                                        .flex_row()
                                                        .items_center()
                                                        .gap(rem(4.))
                                                        .child(
                                                            div()
                                                                .pt(px(1.))
                                                                .whitespace_nowrap()
                                                                .font_family(FONT_UI)
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_size(rem(13.))
                                                                .text_color(rgba(t.text_secondary))
                                                                .child(active_tpl.name),
                                                        )
                                                        .child(
                                                            div()
                                                                .pt(px(1.))
                                                                .w(rem(9.))
                                                                .h(rem(10.))
                                                                .flex_shrink_0()
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .child(
                                                                    svg()
                                                                        .data(ICON_CHEVRON_DOWN)
                                                                        .w(rem(9.))
                                                                        .h(rem(9.))
                                                                        .text_color(rgba(
                                                                            t.text_muted,
                                                                        )),
                                                                ),
                                                        ),
                                                )
                                            })
                                            .when(show_tt("vtab-enhanced"), |el| {
                                                el.child(render_anchored_tooltip(
                                                    active_tpl.name,
                                                    None,
                                                    self.toolbar_tooltip_progress,
                                                    t,
                                                ))
                                            }),
                                    )
                                    // Tab 3: Transcript
                                    .child(
                                        div()
                                            .id("pill-transcript")
                                            .relative()
                                            .w(rem(w_tr))
                                            .h_full()
                                            .cursor_pointer()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_start()
                                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                                this.animate_fade(
                                                    "vtab-hov-transcript",
                                                    if *hovered { 1.0 } else { 0.0 },
                                                    cx,
                                                );
                                                if *hovered {
                                                    this.set_toolbar_tooltip_hover(
                                                        Some("vtab-transcript"),
                                                        cx,
                                                    );
                                                } else {
                                                    this.clear_toolbar_tooltip_hover(
                                                        "vtab-transcript",
                                                        cx,
                                                    );
                                                }
                                            }))
                                            .on_clickable(cx.listener(|this, _, _, cx| {
                                                this.dismiss_toolbar_tooltip(
                                                    "vtab-transcript",
                                                    cx,
                                                );
                                                this.set_view_mode(
                                                    NoteViewMode::Transcript,
                                                    cx,
                                                );
                                            }))
                                            .child(
                                                div()
                                                    .w(rem(28.))
                                                    .h_full()
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(
                                                        svg()
                                                            .data(ICON_TRANSCRIPT)
                                                            .w(rem(14.))
                                                            .h(rem(14.))
                                                            .flex_shrink_0()
                                                            .text_color(rgba(
                                                                crate::theme::lerp_rgb(
                                                                    t.text_faint,
                                                                    t.text_secondary,
                                                                    tr_icon_k,
                                                                ),
                                                            )),
                                                    ),
                                            )
                                            .when(op_tr > 0.01, |el| {
                                                el.child(
                                                    div()
                                                        .w(rem((tr_txt_w + 8.0) * e_tr))
                                                        .pt(px(1.))
                                                        .pr(rem(8.))
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .opacity(op_tr)
                                                        .font_family(FONT_UI)
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_size(rem(13.))
                                                        .text_color(rgba(t.text_secondary))
                                                        .child("Transcript"),
                                                )
                                            })
                                            .when(show_tt("vtab-transcript"), |el| {
                                                el.child(render_anchored_tooltip(
                                                    "Transcript",
                                                    None,
                                                    self.toolbar_tooltip_progress,
                                                    t,
                                                ))
                                            }),
                                    ),
                            )
                            .when(self.fade("enh-menu-fade") > 0.005, |el| {
                                el.child(self.render_enhanced_menu(
                                    &t_copy,
                                    mid,
                                    active_tpl.id,
                                    self.fade("enh-menu-fade"),
                                    cx,
                                ))
                            }),
                    )
                    // Hover-expanding square Folder button right beside the toggle (icon fixed in 26px box, never bounces)
                    .child(
                        div()
                            .relative()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .id("pill-add-folder")
                                    .flex_shrink_0()
                                    .w(rem(folder_btn_w))
                                    .h(rem(28.))
                                    .rounded(rem(9.))
                                    .bg(rgba(folder_btn_bg))
                                    .border_1()
                                    .border_color(rgba(t.border_subtle))
                                    .cursor_pointer()
                                    .overflow_hidden()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_start()
                                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                        this.animate_fade(
                                            "tb-folder-btn",
                                            if *hovered { 1.0 } else { 0.0 },
                                            cx,
                                        );
                                    }))
                                    .on_clickable(cx.listener(|this, _, _, cx| {
                                        this.toggle_folder_picker(cx);
                                    }))
                                    .child(
                                        div()
                                            .w(rem(26.))
                                            .h(rem(26.))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                svg()
                                                    .data(folder_icon)
                                                    .w(rem(14.))
                                                    .h(rem(14.))
                                                    .flex_shrink_0()
                                                    .text_color(rgba(folder_icon_color)),
                                            ),
                                    )
                                    .when(folder_text_op > 0.01, |el| {
                                        el.child(
                                            div()
                                                .w(rem((folder_txt_w + 8.0) * e_folder))
                                                .pr(rem(8.))
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .opacity(folder_text_op)
                                                .font_family(FONT_UI)
                                                .text_size(rem(12.))
                                                .text_color(rgba(t.text_secondary))
                                                .child(folder_label),
                                        )
                                    }),
                            )
                            .when(
                                self.folder_picker_open || self.fade("folder-picker-fade") > 0.01,
                                |el| {
                                    el.child(self.render_folder_picker(
                                        &t_copy,
                                        mid,
                                        meeting.space_id,
                                        meeting.folder_id,
                                        self.fade("folder-picker-fade"),
                                        cx,
                                    ))
                                },
                            ),
                    ),
            )
            // Right group: Enhance Now (when Enhanced is empty) + Find + Copy + Diarize + Start/Stop Transcription pill
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem(6.))
                    .when(
                        self.view_mode == NoteViewMode::Enhanced
                            && self
                                .enhance_session
                                .as_ref()
                                .is_some_and(|s| s.meeting_id == mid),
                        |row| {
                            let btn_fade = self.fade("enhance-stop-btn");
                            let btn_bg =
                                crate::theme::lerp_rgb(t.bg_canvas, t.bg_hover, btn_fade);
                            row.child(
                                div()
                                    .id("enhance-stop-btn")
                                    .h(rem(28.))
                                    .px(rem(9.))
                                    .rounded(rem(9.))
                                    .bg(rgba(btn_bg))
                                    .border_1()
                                    .border_color(rgba(t.border_subtle))
                                    .cursor_pointer()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_center()
                                    .gap(rem(5.5))
                                    .font_family(FONT_UI)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(rem(12.5))
                                    .text_color(rgba(t.text_secondary))
                                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                        this.animate_fade(
                                            "enhance-stop-btn",
                                            if *hovered { 1.0 } else { 0.0 },
                                            cx,
                                        );
                                    }))
                                    .on_clickable(cx.listener(|this, _, _, cx| {
                                        this.cancel_enhancement(cx);
                                    }))
                                    .child(
                                        svg()
                                            .data(ICON_ENHANCE_STOP)
                                            .w(rem(16.))
                                            .h(rem(16.))
                                            .text_color(rgba(t.text_secondary)),
                                    )
                                    .child("Stop"),
                            )
                        },
                    )
                    .when(
                        self.view_mode == NoteViewMode::Enhanced
                            && meeting.enhanced_notes.trim().is_empty()
                            && !self
                                .enhance_session
                                .as_ref()
                                .is_some_and(|s| s.meeting_id == mid),
                        |row| {
                            const ENHANCE_NOW_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5" d="M12 21h-1c-3.771 0-5.657 0-6.828-1.172S3 16.771 3 13v-3c0-3.771 0-5.657 1.172-6.828S7.229 2 11 2h1c3.771 0 5.657 0 6.828 1.172S20 6.229 20 10v3M7.5 7h8m-8 4.5h8m-8 4.5h4m6.5 1.125V19m0 0v1.875M18 19h-1.5m1.5 0h1.5m1.5 0l-2.25-.75L18 16l-.75 2.25L15 19l2.25.75L18 22l.75-2.25z" />
</svg>"#;
                            let btn_fade = self.fade("enhance-now-btn");
                            let btn_bg = crate::theme::lerp_rgb(t.bg_canvas, t.bg_elevated, btn_fade);
                            let btn_fg = crate::theme::lerp_rgb(t.text_secondary, t.accent, btn_fade);
                            row.child(
                                div()
                                    .id("enhance-now-btn")
                                    .h(rem(28.))
                                    .px(rem(9.))
                                    .rounded(rem(9.))
                                    .bg(rgba(btn_bg))
                                    .border_1()
                                    .border_color(rgba(t.border_subtle))
                                    .cursor_pointer()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_center()
                                    .gap(rem(5.5))
                                    .font_family(FONT_UI)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(rem(12.5))
                                    .text_color(rgba(btn_fg))
                                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                        this.animate_fade(
                                            "enhance-now-btn",
                                            if *hovered { 1.0 } else { 0.0 },
                                            cx,
                                        );
                                    }))
                                    .on_clickable(cx.listener(|this, _, _, cx| {
                                        this.start_enhancement(cx);
                                    }))
                                    .child(
                                        svg()
                                            .data(ENHANCE_NOW_SVG)
                                            .w(rem(16.))
                                            .h(rem(16.))
                                            .text_color(rgba(btn_fg)),
                                    )
                                    .child("Enhance Now"),
                            )
                        },
                    )
                    .child({
                        let (find_tt, copy_tt) = match self.view_mode {
                            NoteViewMode::MyNotes => ("Find in Notes", "Copy Notes"),
                            NoteViewMode::Enhanced => ("Find in Enhanced", "Copy Enhanced"),
                            NoteViewMode::Transcript => ("Find in Transcript", "Copy Transcript"),
                        };
                        render_transcript_header_actions(
                            t,
                            root.clone(),
                            &self.transcript_search_query,
                            self.transcript_search_open,
                            self.transcript_search_progress,
                            self.focus_target == FocusTarget::TranscriptSearch
                                && self.background_inputs_active()
                                && self.caret_visible(),
                            self.fade("tr-copy-done"),
                            self.view_mode == NoteViewMode::Transcript,
                            if self.view_mode == NoteViewMode::Transcript {
                                self.copy_transcript_raw_default
                            } else {
                                self.copy_notes_raw_default
                            },
                            self.copy_menu_open,
                            &self.fades,
                            find_tt,
                            copy_tt,
                            self.fade("tr-diarize-vis"),
                            self.diarize_enabled,
                            self.fade("tr-diarize-act"),
                            self.is_model_ready(WESPEAKER_RESNET34_ID),
                            self.fade("tr-diarize-hov"),
                            self.diarize_menu_open,
                            &meeting.restricted_speaker_ids,
                            meeting.expected_speakers,
                            self.diarize_count_editor_open,
                            &self.diarize_count_draft,
                            self.focus_target == FocusTarget::DiarizeCount
                                && self.no_modal_open()
                                && self.caret_visible(),
                            &self.speakers,
                            &self.diarize_speakers_scroll,
                            self.toolbar_tooltip_display.as_deref(),
                            self.toolbar_tooltip_progress,
                        )
                    })
                    // Far-right Start/Stop Transcription pill (matches other buttons; expands left on recording)
                    .child(
                        div()
                            .relative()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .h(rem(28.))
                                    .p(rem(2.0 * e_rec))
                                    .rounded(rem(9.))
                                    .bg(rgba(t.bg_canvas))
                                    .border_1()
                                    .border_color(rgba(t.border_subtle))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(rem(2.0 * e_rec))
                                    // Expanding left segment: [Waveform ⌄] audio/model modal trigger (no divider)
                                    .when(e_rec > 0.01, |pill| {
                                        pill.child(
                                            div()
                                                .id("rec-audio-dropdown-btn")
                                                .relative()
                                                .w(rem(42.0 * e_rec))
                                                .h_full()
                                                .rounded(rem(8.0 - 1.0 * e_rec))
                                                .bg(rgba(with_alpha(t.bg_hover, wf_btn_fade)))
                                                .overflow_hidden()
                                                .opacity(op_rec)
                                                .cursor_pointer()
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .justify_center()
                                                .gap(rem(3.))
                                                .on_hover(cx.listener(
                                                    |this, hovered: &bool, _, cx| {
                                                        this.animate_fade(
                                                            "rec-wf-btn",
                                                            if *hovered { 1.0 } else { 0.0 },
                                                            cx,
                                                        );
                                                        if *hovered {
                                                            this.set_toolbar_tooltip_hover(
                                                                Some("rec-audio-settings"),
                                                                cx,
                                                            );
                                                        } else {
                                                            this.clear_toolbar_tooltip_hover(
                                                                "rec-audio-settings",
                                                                cx,
                                                            );
                                                        }
                                                    },
                                                ))
                                                .on_clickable(cx.listener(|this, _, _, cx| {
                                                    this.dismiss_toolbar_tooltip(
                                                        "rec-audio-settings",
                                                        cx,
                                                    );
                                                    this.toggle_audio_settings(cx);
                                                }))
                                                .child(render_live_waveform(
                                                    self.audio_level,
                                                    t.success,
                                                    t.error,
                                                    self.recording_anim_epoch
                                                        .elapsed()
                                                        .as_secs_f32(),
                                                    self.reduced_motion_enabled(),
                                                ))
                                                .child(
                                                    svg()
                                                        .data(ICON_CHEVRON_DOWN)
                                                        .w(rem(10.))
                                                        .h(rem(10.))
                                                        .flex_shrink_0()
                                                        .text_color(rgba(
                                                            crate::theme::lerp_rgb(
                                                                t.text_muted,
                                                                t.text_secondary,
                                                                wf_btn_fade,
                                                            ),
                                                        )),
                                                )
                                                .when(
                                                    !self.audio_settings_open
                                                        && show_tt("rec-audio-settings"),
                                                    |el| {
                                                        el.child(render_anchored_tooltip(
                                                            "Audio & Model",
                                                            None,
                                                            self.toolbar_tooltip_progress,
                                                            t,
                                                        ))
                                                    },
                                                ),
                                        )
                                    })
                                    // Play button: full 26x26 (unpadded) when idle; smoothly insets to 22x22 (2px pad, rounded 7) when expanded
                                    .child(
                                        div()
                                            .id("header-play-stop-btn")
                                            .relative()
                                            .w(rem(26.0 - 4.0 * e_rec))
                                            .h_full()
                                            .rounded(rem(8.0 - 1.0 * e_rec))
                                            .bg(rgba(with_alpha(t.bg_hover, play_btn_fade)))
                                            .flex_shrink_0()
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .on_hover(cx.listener(
                                                |this, hovered: &bool, _, cx| {
                                                    this.animate_fade(
                                                        "tb-play-stop",
                                                        if *hovered { 1.0 } else { 0.0 },
                                                        cx,
                                                    );
                                                    if *hovered {
                                                        this.set_toolbar_tooltip_hover(
                                                            Some("tb-play-stop"),
                                                            cx,
                                                        );
                                                    } else {
                                                        this.clear_toolbar_tooltip_hover(
                                                            "tb-play-stop",
                                                            cx,
                                                        );
                                                    }
                                                },
                                            ))
                                            .on_clickable(cx.listener(|this, _, _, cx| {
                                                this.dismiss_toolbar_tooltip(
                                                    "tb-play-stop",
                                                    cx,
                                                );
                                                this.toggle_recording(cx);
                                            }))
                                            .child(
                                                svg()
                                                    .data(if is_recording {
                                                        ICON_STOP
                                                    } else {
                                                        ICON_PLAY
                                                    })
                                                    .w(rem(14.))
                                                    .h(rem(14.))
                                                    .text_color(rgba(crate::theme::lerp_rgb(
                                                        t.text_muted,
                                                        t.text_secondary,
                                                        play_btn_fade,
                                                    ))),
                                            )
                                            .when(show_tt("tb-play-stop"), |el| {
                                                el.child(render_anchored_tooltip(
                                                    if is_recording {
                                                        "Stop Transcription"
                                                    } else {
                                                        "Start Transcription"
                                                    },
                                                    None,
                                                    self.toolbar_tooltip_progress,
                                                    t,
                                                ))
                                            }),
                                    ),
                            )
                            .when(
                                self.audio_settings_open || self.fade("rec-modal-fade") > 0.01,
                                |el| {
                                    el.child(render_recording_settings_modal(
                                        &t_copy,
                                        root.clone(),
                                        &self.recording_settings_scroll,
                                        &self.audio_inputs,
                                        &self.audio_outputs,
                                        self.selected_input_device.as_deref(),
                                        self.selected_output_device.as_deref(),
                                        &self.selected_asr,
                                        &self.model_readiness,
                                        self.overlays
                                            .visual_focus_index_of(OverlayKind::AudioSettings),
                                        self.fade("rec-modal-fade"),
                                    ))
                                },
                            ),
                    ),
            );

        div()
            .id("meeting-canvas-shell")
            .relative()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .bg(rgba(t.bg_canvas))
            .flex()
            .flex_col()
            // Sticky top header: Editable Serif Title + 3-tab toggle + Folder button + Transcript actions
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .bg(rgba(t.bg_canvas))
                    .flex()
                    .flex_col()
                    .items_center()
                    .px(rem(56.))
                    .pt(rem(26.))
                    .pb(rem(8.))
                    .child(
                        div()
                            .w_full()
                            .max_w(rem(self.note_col_width))
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                                    // Editable Libre Baskerville Serif Title with ShapedLine click-to-cursor & highlight
                                    .child({
                                        let title_str = meeting.title.clone();
                                let title_focused = self.focus_target == FocusTarget::Title
                                    && self.background_inputs_active();
                                let title_sel = if title_focused {
                                    self.title_selection_range().map(|(s, e)| {
                                        (
                                            Self::title_byte_at(&title_str, s),
                                            Self::title_byte_at(&title_str, e),
                                        )
                                    })
                                } else {
                                    None
                                };
                                let title_caret_byte = if title_focused
                                    && title_sel.is_none()
                                    && self.caret_visible()
                                {
                                    Some(Self::title_byte_at(&title_str, self.title_cursor))
                                } else {
                                    None
                                };
                                let bounds_ref = self.title_bounds.clone();
                                let title_for_down = title_str.clone();
                                let title_for_move = title_str.clone();
                                let sel_color = t.selection;
                                let caret_color = t.text_primary;

                                div()
                                    .id("meeting-title")
                                    .relative()
                                    .w_full()
                                    .min_h(rem(38.))
                                    .cursor_text()
                                    // ALLOW_LEFT_MOUSE_DOWN(text-caret): place caret and start selection drag in meeting title
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                                            this.folder_picker_open = false;
                                            this.remove_overlay(OverlayKind::FolderPicker);
                                            this.close_menu(cx);
                                            this.focus_target = FocusTarget::Title;
                                            if ev.click_count >= 3 {
                                                this.title_anchor = Some(0);
                                                this.title_cursor = title_for_down.chars().count();
                                                this.title_selecting = false;
                                            } else if ev.click_count == 2 {
                                                let col = this.title_col_for_pos(
                                                    &title_for_down,
                                                    ev.position.x.as_f32(),
                                                    ev.position.y.as_f32(),
                                                    window,
                                                );
                                                let chars: Vec<char> =
                                                    title_for_down.chars().collect();
                                                let len = chars.len();
                                                if len == 0 {
                                                    this.title_anchor = None;
                                                    this.title_cursor = 0;
                                                } else {
                                                    let c = col.min(len - 1);
                                                    let is_word =
                                                        |ch: char| ch.is_alphanumeric() || ch == '_';
                                                    let (s, e) = if is_word(chars[c]) {
                                                        let mut s = c;
                                                        while s > 0 && is_word(chars[s - 1]) {
                                                            s -= 1;
                                                        }
                                                        let mut e = c + 1;
                                                        while e < len && is_word(chars[e]) {
                                                            e += 1;
                                                        }
                                                        (s, e)
                                                    } else if chars[c].is_whitespace() {
                                                        let mut s = c;
                                                        while s > 0 && chars[s - 1].is_whitespace()
                                                        {
                                                            s -= 1;
                                                        }
                                                        let mut e = c + 1;
                                                        while e < len && chars[e].is_whitespace() {
                                                            e += 1;
                                                        }
                                                        (s, e)
                                                    } else {
                                                        (c, c + 1)
                                                    };
                                                    this.title_anchor = Some(s);
                                                    this.title_cursor = e;
                                                }
                                                this.title_selecting = false;
                                            } else {
                                                let col = this.title_col_for_pos(
                                                    &title_for_down,
                                                    ev.position.x.as_f32(),
                                                    ev.position.y.as_f32(),
                                                    window,
                                                );
                                                if ev.modifiers.shift {
                                                    if this.title_anchor.is_none() {
                                                        this.title_anchor = Some(this.title_cursor);
                                                    }
                                                } else {
                                                    this.title_anchor = None;
                                                }
                                                this.title_cursor = col;
                                                this.title_selecting = true;
                                            }
                                            this.reset_caret_blink();
                                            cx.notify();
                                            cx.stop_propagation();
                                        }),
                                    )
                                    .on_mouse_move(cx.listener(
                                        move |this, ev: &MouseMoveEvent, window, cx| {
                                            if this.title_selecting
                                                && ev.pressed_button == Some(MouseButton::Left)
                                            {
                                                let col = this.title_col_for_pos(
                                                    &title_for_move,
                                                    ev.position.x.as_f32(),
                                                    ev.position.y.as_f32(),
                                                    window,
                                                );
                                                if this.title_anchor.is_none() {
                                                    this.title_anchor = Some(this.title_cursor);
                                                }
                                                if this.title_cursor != col {
                                                    this.title_cursor = col;
                                                    cx.notify();
                                                }
                                            }
                                        },
                                    ))
                                    // Record title bounds (origin.x, origin.y, width) for wrapped 2D hit-testing
                                    .child(
                                        canvas(
                                            |_, _, _| {},
                                            move |bounds, _, _, _| {
                                                bounds_ref.set((
                                                    bounds.origin.x.as_f32(),
                                                    bounds.origin.y.as_f32(),
                                                    bounds.size.width.as_f32(),
                                                ));
                                            },
                                        )
                                        .absolute()
                                        .inset_0(),
                                    )
                                    // Uninterrupted title text with native multi-line wrapped selection highlight
                                    .child(
                                        div()
                                            .w_full()
                                            .font_family(FONT_SERIF)
                                            .font_weight(FontWeight::BOLD)
                                            .text_size(rem(30.))
                                            .line_height(rem(38.))
                                            .text_color(rgba(if title_str.is_empty() {
                                                t.text_faint
                                            } else {
                                                t.text_primary
                                            }))
                                            .child(if title_str.is_empty() {
                                                div().child("Untitled meeting").into_any_element()
                                            } else if let Some((s_byte, e_byte)) = title_sel {
                                                let s = s_byte.min(title_str.len());
                                                let e = e_byte.min(title_str.len());
                                                if s < e {
                                                    StyledText::new(title_str.clone())
                                                        .with_highlights(vec![(
                                                            s..e,
                                                            HighlightStyle {
                                                                background_color: Some(
                                                                    rgba(sel_color).into(),
                                                                ),
                                                                ..Default::default()
                                                            },
                                                        )])
                                                        .into_any_element()
                                                } else {
                                                    div().child(title_str.clone()).into_any_element()
                                                }
                                            } else {
                                                div().child(title_str.clone()).into_any_element()
                                            }),
                                    )
                                    // DPI-snapped blinking caret positioned on the exact wrapped line
                                    .when_some(title_caret_byte, |el, c_byte| {
                                        let text_for_caret = title_str;
                                        el.child(
                                            canvas(
                                                |_, _, _| {},
                                                move |bounds, _, window, _| {
                                                    let scale = window.rem_size().as_f32() / 16.0;
                                                    let lh = 38.0 * scale;
                                                    let pos = if text_for_caret.is_empty()
                                                        || c_byte == 0
                                                    {
                                                        point(px(0.0), px(0.0))
                                                    } else {
                                                        let font = Font {
                                                            family: FONT_SERIF.into(),
                                                            features: FontFeatures::default(),
                                                            fallbacks: None,
                                                            weight: FontWeight::BOLD,
                                                            style: FontStyle::Normal,
                                                        };
                                                        let run = TextRun {
                                                            len: text_for_caret.len(),
                                                            font,
                                                            color: rgba(0xffffffff).into(),
                                                            background_color: None,
                                                            underline: None,
                                                            strikethrough: None,
                                                        };
                                                        window
                                                            .text_system()
                                                            .shape_text(
                                                                text_for_caret.clone().into(),
                                                                px(30.0 * scale),
                                                                &[run],
                                                                Some(bounds.size.width),
                                                                None,
                                                            )
                                                            .ok()
                                                            .and_then(|lines| {
                                                                lines.first().and_then(|w| {
                                                                    w.position_for_index(
                                                                        c_byte,
                                                                        px(lh),
                                                                    )
                                                                })
                                                            })
                                                            .unwrap_or_else(|| {
                                                                let shaped = shape_text_line(
                                                                    window,
                                                                    &text_for_caret,
                                                                    rgba(0xffffffff).into(),
                                                                    30.0 * scale,
                                                                    FontWeight::BOLD,
                                                                    FONT_SERIF,
                                                                );
                                                                point(
                                                                    shaped.x_for_index(c_byte),
                                                                    px(0.0),
                                                                )
                                                            })
                                                    };
                                                    let sf = window.scale_factor();
                                                    let cx_pos = ((bounds.origin.x + pos.x)
                                                        .as_f32()
                                                        * sf)
                                                        .round()
                                                        / sf;
                                                    let cw = (1.0 * sf).round().max(1.0) / sf;
                                                    let ch = px(30.0 * scale);
                                                    let cy = px(bounds.origin.y.as_f32()
                                                        + pos.y.as_f32()
                                                        + (lh - 30.0 * scale) * 0.5);
                                                    let rect = Bounds::new(
                                                        point(px(cx_pos), cy),
                                                        gpui_size(px(cw), ch),
                                                    );
                                                    window.paint_quad(fill(rect, rgba(caret_color)));
                                                },
                                            )
                                            .absolute()
                                            .inset_0(),
                                        )
                                    })
                            })
                            // 3-tab bar (Notes | Enhanced | Transcript) + Folder button + inline Transcript actions
                            .child(view_tab_bar),
                    ),
            )
            // Scrollable note/transcript body with scroll-reactive top fade, sticky transcript timestamp & bottom fade
            .child({
                let max_y = self.meeting_scroll.max_offset().y.as_f32().max(0.0);
                let scroll_y = (-self.meeting_scroll.offset().y.as_f32()).max(0.0);
                let top_fade_op = if max_y > 1.0 {
                    (scroll_y / 28.0).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let _scroll_vp_top = self.meeting_scroll.bounds().origin.y.as_f32();
                // Refresh transcript layout/search/timestamp cache once per frame before computing
                // sticky timestamp and rendering the virtualized transcript page.
                let effective_transcript_col_w = effective_transcript_col_w_rem(
                    self.meeting_scroll.bounds().size.width.as_f32(),
                    window.viewport_size().width.as_f32(),
                    scale,
                    self.note_col_width,
                );
                if self.view_mode == NoteViewMode::Transcript {
                    self.transcript_layout_cache.borrow_mut().ensure_fresh(
                        &self.segments,
                        self.transcript_segments_gen,
                        &self.transcript_search_query,
                        effective_transcript_col_w,
                        &mut self.transcript_row_heights.borrow_mut(),
                    );
                }
                // Compute scroll-sticky timestamp via O(log M) binary search over pre-sorted `ts_marks`
                // stored in scale-independent rem units (ZERO lag, ZERO per-frame sorting/allocation):
                // Each timestamp's true Y relative to scroll viewport is `(content_y_rem - scroll_y / scale) + 11.0`.
                // When a timestamp scrolls past `pin_rest_rem` (11px), it sticks at 11px.
                // When the next timestamp reaches 30px below it, it pushes the sticky timestamp smoothly upward.
                let sticky_ts: Option<(usize, String, bool, f32)> =
                    if self.view_mode == NoteViewMode::Transcript && !self.transcript_scroll_pending
                    {
                        let cache = self.transcript_layout_cache.borrow();
                        compute_sticky_timestamp_from_marks(&cache.ts_marks, scroll_y, scale)
                    } else {
                        None
                    };
                let pinned_ts_idx = sticky_ts.as_ref().map(|(idx, _, _, _)| *idx);

                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .overflow_hidden()
                    .child(
                        div()
                            .id("meeting-scroll")
                            .track_scroll(&self.meeting_scroll)
                            .on_mouse_down(MouseButton::Middle, {
                                let scroll_as = self.meeting_scroll.clone();
                                cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                    this.start_autoscroll(scroll_as.clone(), ev.position, cx);
                                    cx.stop_propagation();
                                })
                            })
                            // Passive notify (no stop_propagation) so native GPUI scroll stays 100% untouched
                            // while sticky timestamps smoothly slide & top fade updates live on every scroll tick.
                            .on_scroll_wheel(cx.listener(|this, _, window, cx| {
                                if this.view_mode == NoteViewMode::Transcript
                                    && (this.sticky_ts_target_y.get()
                                        - this.sticky_ts_display_y.get())
                                    .abs()
                                        >= 0.35
                                {
                                    this.animate_sticky_ts(window, cx);
                                }
                                cx.notify();
                            }))
                            .size_full()
                            .overflow_y_scroll()
                            .child(
                                smooth_scroll_wrapper(
                                    SmoothScrollId::Meeting,
                                    self.meeting_scroll.clone(),
                                    root.clone(),
                                )
                                .flex()
                                .flex_col()
                                .items_center()
                                .px(rem(56.))
                                .pt(rem(12.))
                                .pb(rem(96.))
                                .child(
                                    div()
                                        .w_full()
                                        .max_w(rem(self.note_col_width))
                                        .min_w(px(0.))
                                        .flex()
                                        .flex_col()
                                    .child(match self.view_mode {
                                        NoteViewMode::MyNotes => {
                                            if (self.last_note_col_width.get() - self.note_col_width)
                                                .abs()
                                                > 0.5
                                            {
                                                self.last_note_col_width.set(self.note_col_width);
                                                self.invalidate_note_block_layout();
                                            }
                                            let at_menu_fade = self.fade("at-menu-fade");
                                            let at_menu_open = self.at_menu.is_some();
                                            let at_menu_arg = self
                                                .last_at_menu
                                                .as_ref()
                                                .filter(|_| at_menu_open || at_menu_fade > 0.005)
                                                .map(|(am, suggs)| {
                                                    (am, suggs.as_slice(), at_menu_fade, at_menu_open)
                                                });
                                            render_block_editor(
                                                t,
                                                root.clone(),
                                                &self.note_doc,
                                                &self.speakers,
                                                self.focus_target == FocusTarget::Notes
                                                    && self.background_inputs_active(),
                                                self.caret_visible(),
                                                &self.fades,
                                                self.block_text_bounds.clone(),
                                                self.block_row_heights.clone(),
                                                &self.meeting_scroll,
                                                self.note_col_width,
                                                self.slash_menu.as_ref(),
                                                self.speaker_picker.as_ref(),
                                                at_menu_arg,
                                                &self.transcript_search_query,
                                                (self.event_edit_stage == 2)
                                                    .then_some(self.event_edit_block)
                                                    .flatten(),
                                                window,
                                            )
                                        }
                                        NoteViewMode::Enhanced => render_enhanced_view(
                                            t,
                                            root.clone(),
                                            &meeting.enhanced_notes,
                                            &self.enhanced_doc,
                                            &self.speakers,
                                            &self.enhanced_from_user,
                                            &self.enhanced_grounded,
                                            self.enhanced_text_bounds.clone(),
                                            self.enhanced_row_heights.clone(),
                                            &self.meeting_scroll,
                                            self.note_col_width,
                                            self.enhance_session
                                                .as_ref()
                                                .is_some_and(|s| s.meeting_id == mid),
                                            self.enhance_started_at.elapsed().as_secs_f32(),
                                            &self.enhance_steps,
                                            self.enhance_banner_exit
                                                .as_ref()
                                                .filter(|e| e.meeting_id == mid)
                                                .map(|e| {
                                                    (
                                                        e.steps.as_slice(),
                                                        e.frozen_elapsed_secs,
                                                        e.started_at.elapsed().as_secs_f32(),
                                                    )
                                                }),
                                            self.enhance_status.as_deref(),
                                            self.hovered_enhanced_bullet,
                                            &self.transcript_search_query,
                                            &self.fades,
                                            self.reduced_motion_enabled(),
                                            window,
                                        ),
                                        NoteViewMode::Transcript => {
                                            let cache = self.transcript_layout_cache.borrow();
                                            render_transcript_page(
                                                t,
                                                root.clone(),
                                                &self.segments,
                                                &self.speakers,
                                                &self.selected_segments,
                                                &self.fades,
                                                is_recording,
                                                if is_recording {
                                                    self.recording_active_channel
                                                } else {
                                                    None
                                                },
                                                if is_recording {
                                                    self.recording_partial
                                                        .as_ref()
                                                        .map(|(ch, s)| (*ch, s.as_str()))
                                                } else {
                                                    None
                                                },
                                                self.recording_anim_epoch.elapsed().as_secs_f32(),
                                                self.recording_status.as_deref(),
                                                &self.transcript_search_query,
                                                self.live_bubble_size,
                                                &self.live_bubble_target,
                                                &self.meeting_scroll,
                                                effective_transcript_col_w,
                                                &cache,
                                                self.transcript_row_heights.clone(),
                                                pinned_ts_idx,
                                                self.transcript_scroll_pending,
                                                self.diarize_enabled,
                                                self.reduced_motion_enabled(),
                                                window,
                                            )
                                        }
                                    }),
                                ),
                            ),
                    )
                    // Top downward gradient fade over the note/bubble column only (leaves left timestamp gutter 100% crisp)
                    .when(top_fade_op > 0.01, |el| {
                        el.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .top_0()
                                .h(rem(56.))
                                .px(rem(56.))
                                .flex()
                                .flex_row()
                                .justify_center()
                                .opacity(top_fade_op)
                                .child(
                                    div()
                                        .w_full()
                                        .max_w(rem(self.note_col_width))
                                        .h_full()
                                        .bg(gpui::linear_gradient(
                                            180.0,
                                            gpui::linear_color_stop(rgba(t.bg_canvas), 0.0),
                                            gpui::linear_color_stop(
                                                rgba(t.bg_canvas & 0xffffff00),
                                                1.0,
                                            ),
                                        )),
                                ),
                        )
                    })
                    // Sticky left-gutter mono timestamp with smooth vertical slide animation
                    .when_some(sticky_ts, |el, (idx, ts_str, is_mic, pin_y)| {
                        let prev_idx = self.sticky_ts_last_idx.get();
                        if prev_idx != Some(idx) {
                            if let Some(p) = prev_idx {
                                // Smoothly slide incoming timestamp into 11px from below (scrolling down) or above (scrolling up)
                                self.sticky_ts_display_y
                                    .set(if idx > p { 26.0 } else { -4.0 });
                            } else {
                                self.sticky_ts_display_y.set(pin_y);
                            }
                            self.sticky_ts_last_idx.set(Some(idx));
                        }
                        self.sticky_ts_target_y.set(pin_y);
                        let animated_y = self.sticky_ts_display_y.get();
                        el.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .top(rem(animated_y))
                                .px(rem(56.))
                                .flex()
                                .flex_row()
                                .justify_center()
                                .child(
                                    div()
                                        .relative()
                                        .w_full()
                                        .max_w(rem(self.note_col_width))
                                        .child(
                                            div()
                                                .absolute()
                                                .left(rem(-48.))
                                                .top_0()
                                                .w(rem(40.))
                                                .text_right()
                                                .font_family(FONT_MONO)
                                                .text_size(rem(11.5))
                                                .line_height(rem(14.))
                                                .text_color(rgba(if is_mic {
                                                    t.accent_text_muted
                                                } else {
                                                    t.text_faint
                                                }))
                                                .child(ts_str),
                                        ),
                                ),
                        )
                    })
                    // Subtle bottom upward gradient fade for scroll polish
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(rem(40.))
                            .bg(gpui::linear_gradient(
                                0.0,
                                gpui::linear_color_stop(rgba(t.bg_canvas), 0.0),
                                gpui::linear_color_stop(rgba(t.bg_canvas & 0xffffff00), 1.0),
                            )),
                    )
                    // Floating bottom selection pill when 1+ transcript bubbles are selected
                    .when(
                        self.view_mode == NoteViewMode::Transcript
                            && self.fade("tr-sel-pill") > 0.005,
                        |el| {
                            let has_desktop_selected = if self.selected_segments.is_empty() {
                                self.transcript_sel_last_had_desktop
                            } else {
                                self.segments.iter().any(|s| {
                                    s.channel == SpeakerChannel::Desktop
                                        && self.selected_segments.contains(&s.id)
                                })
                            };
                            el.child(render_transcript_selection_pill(
                                t,
                                root.clone(),
                                self.fade("tr-sel-pill"),
                                has_desktop_selected,
                                &self.fades,
                            ))
                        },
                    )
                    // Floating "Jump to top" / "Jump to bottom" pill when scrolling in transcript
                    .when(
                        self.view_mode == NoteViewMode::Transcript
                            && self.selected_segments.is_empty()
                            && self.fade("tr-jump-pill") > 0.005,
                        |el| {
                            el.child(render_transcript_jump_pill(
                                t,
                                root.clone(),
                                self.transcript_jump_last_dir < 0,
                                self.fade("tr-jump-pill"),
                                &self.fades,
                            ))
                        },
                    )
            })
            .into_any_element()
    }

    pub fn jump_transcript_to_top(&mut self, cx: &mut Context<Self>) {
        self.cancel_scroll_animation(SmoothScrollId::Meeting);
        self.meeting_scroll.set_offset(point(px(0.), px(0.)));
        self.transcript_last_scroll_y = 0.0;
        self.transcript_jump_dir = None;
        self.fades.remove("tr-jump-hov");
        self.fade_targets.remove("tr-jump-hov");
        cx.notify();
    }

    pub fn jump_transcript_to_bottom(&mut self, cx: &mut Context<Self>) {
        self.cancel_scroll_animation(SmoothScrollId::Meeting);
        let max_y = self.meeting_scroll.max_offset().y.as_f32().max(0.0);
        self.meeting_scroll.set_offset(point(px(0.), px(-max_y)));
        self.transcript_last_scroll_y = max_y;
        self.transcript_jump_dir = None;
        self.fades.remove("tr-jump-hov");
        self.fade_targets.remove("tr-jump-hov");
        cx.notify();
    }

    fn clear_tr_sel_pill_hovers(&mut self) {
        for k in ["tr-sel-merge", "tr-sel-copy", "tr-sel-del", "tr-sel-clear"] {
            self.fades.remove(k);
            self.fade_targets.remove(k);
        }
    }

    pub fn toggle_segment_selected(&mut self, seg_id: i64, cx: &mut Context<Self>) {
        let was_empty = self.selected_segments.is_empty();
        let now_selected = if self.selected_segments.contains(&seg_id) {
            self.selected_segments.remove(&seg_id);
            false
        } else {
            self.selected_segments.insert(seg_id);
            true
        };
        if was_empty && !self.selected_segments.is_empty() {
            self.clear_tr_sel_pill_hovers();
        }
        if self.selected_segments.is_empty() {
            self.clear_tr_sel_pill_hovers();
        }
        let key = format!("tr-chk-val-{seg_id}");
        self.fades
            .entry(key.clone())
            .or_insert(if now_selected { 0.0 } else { 1.0 });
        self.animate_fade(&key, if now_selected { 1.0 } else { 0.0 }, cx);
        cx.notify();
    }

    pub fn copy_selected_segments(&mut self, cx: &mut Context<Self>) {
        if self.selected_segments.is_empty() {
            return;
        }
        let text = self
            .segments
            .iter()
            .filter(|s| self.selected_segments.contains(&s.id))
            .map(|s| format!("{}: {}", s.channel.label(), s.text))
            .collect::<Vec<_>>()
            .join("\n");
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        self.clear_selected_segments(cx);
    }

    pub fn delete_selected_segments(&mut self, cx: &mut Context<Self>) {
        if self.selected_segments.is_empty() {
            return;
        }
        let ids: Vec<i64> = self.selected_segments.iter().copied().collect();
        self.delete_transcript_segments(&ids, cx);
    }

    fn delete_transcript_segments(&mut self, ids: &[i64], cx: &mut Context<Self>) {
        if ids.is_empty() {
            return;
        }
        let id_set: std::collections::HashSet<i64> = ids.iter().copied().collect();
        self.store.delete_segments(ids);
        self.segments.retain(|s| !id_set.contains(&s.id));
        self.bump_transcript_segments_gen();
        self.selected_segments.retain(|id| !id_set.contains(id));
        self.clear_tr_sel_pill_hovers();
        self.clear_fades_with_prefix("tr-bub-");
        self.clear_fades_with_prefix("tr-gut-");
        self.clear_fades_with_prefix("tr-chk-");
        self.transcript_row_heights.borrow_mut().clear();
        self.sticky_ts_last_idx.set(None);
        self.sticky_ts_display_y.set(11.0);
        self.sticky_ts_target_y.set(11.0);
        self.cancel_sticky_ts_animation();
        self.refresh_enhanced_caches();
        cx.notify();
    }

    pub fn clear_selected_segments(&mut self, cx: &mut Context<Self>) {
        self.clear_tr_sel_pill_hovers();
        if self.selected_segments.is_empty() {
            return;
        }
        let ids: Vec<i64> = self.selected_segments.drain().collect();
        for id in ids {
            let key = format!("tr-chk-val-{id}");
            self.animate_fade(&key, 0.0, cx);
        }
        cx.notify();
    }

    /// Enhanced template dropdown anchored right below the Enhanced segment of the toggle.
    fn render_enhanced_menu(
        &self,
        t: &Theme,
        meeting_id: i64,
        active_template_id: &str,
        fade: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t_copy = *t;
        let p = fade.clamp(0.0, 1.0);
        let eased = p * p * (3.0 - 2.0 * p);
        let regen_fade = self.fade("enh-menu-regen");
        let show_regen_tt = self.toolbar_tooltip_display.as_deref() == Some("enh-regen")
            && self.toolbar_tooltip_progress > 0.005;

        let focused_idx = self
            .overlays
            .visual_focus_index_of(OverlayKind::EnhancedMenu);

        deferred(
            div()
                .id("enhanced-template-menu")
                .occlude()
                .absolute()
                .top(rem(32.0 - 4.0 * (1.0 - eased)))
                .left(rem(8.))
                .w(rem(188.))
                .px(rem(PANEL_PADDING_X))
                .py(rem(PANEL_PADDING_Y))
                .gap(rem(2.))
                .rounded(rem(10.))
                .bg(rgba(t.bg_canvas))
                .border_1()
                .border_color(rgba(t.border_color))
                .shadow(vec![t.shadow_lg()])
                .opacity(eased)
                .flex()
                .flex_col()
                // ALLOW_LEFT_MOUSE_DOWN(propagation-guard): prevent enhanced template menu press from dismissing via root backdrop
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .children(NOTE_TEMPLATES.iter().enumerate().map(|(ti, tpl)| {
                    let tid = tpl.id;
                    let is_active = tid == active_template_id;
                    let is_focused = focused_idx == Some(ti);
                    let hov_key = format!("enh-tpl-hov-{tid}");
                    let hov_fade = self.fade(&hov_key);
                    div()
                        .id(format!("enh-tpl-{tid}"))
                        .h(rem(ENTRY_HEIGHT))
                        .pl(rem(7.))
                        .pr(rem(if is_active { 3. } else { 7. }))
                        .rounded(rem(8.))
                        .border_1()
                        .border_color(rgba(if is_focused {
                            t_copy.accent
                        } else {
                            0x00000000
                        }))
                        .bg(rgba(if is_active {
                            t_copy.popup_item_active()
                        } else if is_focused {
                            t_copy.popup_item_hover()
                        } else {
                            with_alpha(t_copy.popup_item_hover(), hov_fade)
                        }))
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(rem(6.))
                        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                            this.animate_fade(&hov_key, if *hovered { 1.0 } else { 0.0 }, cx);
                        }))
                        .on_clickable(cx.listener(move |this, _, _, cx| {
                            if is_active {
                                this.close_enhanced_menu(cx);
                            } else {
                                this.select_meeting_template(meeting_id, tid, cx);
                            }
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(rem(7.))
                                .child(
                                    svg()
                                        .data(tpl.icon())
                                        .w(rem(13.))
                                        .h(rem(13.))
                                        .flex_shrink_0()
                                        .text_color(rgba(if is_active {
                                            t_copy.text_primary
                                        } else {
                                            t_copy.text_muted
                                        })),
                                )
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_sm()
                                        .font_family(FONT_UI)
                                        .font_weight(WEIGHT_MEDIUM)
                                        .text_color(rgba(t_copy.text_primary))
                                        .child(tpl.name),
                                ),
                        )
                        .when(is_active, |row| {
                            row.child(
                                div()
                                    .id("enh-menu-regen-btn")
                                    .relative()
                                    .w(rem(18.))
                                    .h(rem(18.))
                                    .rounded(rem(5.))
                                    .bg(rgba(with_alpha(
                                        t_copy.popup_item_active_btn_hover(),
                                        regen_fade,
                                    )))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                        this.animate_fade(
                                            "enh-menu-regen",
                                            if *hovered { 1.0 } else { 0.0 },
                                            cx,
                                        );
                                        if *hovered {
                                            this.set_toolbar_tooltip_hover(Some("enh-regen"), cx);
                                        } else {
                                            this.clear_toolbar_tooltip_hover("enh-regen", cx);
                                        }
                                    }))
                                    .on_clickable(cx.listener(|this, _, _, cx| {
                                        this.dismiss_toolbar_tooltip("enh-regen", cx);
                                        this.clear_fades_with_prefix("enh-menu-regen");
                                        this.close_enhanced_menu(cx);
                                        this.start_enhancement(cx);
                                    }))
                                    .child(
                                        svg()
                                            .data(ICON_REGENERATE)
                                            .w(rem(11.5))
                                            .h(rem(11.5))
                                            .text_color(rgba(crate::theme::lerp_rgb(
                                                t_copy.text_muted,
                                                t_copy.text_primary,
                                                regen_fade,
                                            ))),
                                    )
                                    .when(show_regen_tt, |el| {
                                        el.child(render_anchored_tooltip(
                                            "Regenerate",
                                            None,
                                            self.toolbar_tooltip_progress,
                                            &t_copy,
                                        ))
                                    }),
                            )
                        })
                })),
        )
        .with_priority(950)
        .into_any_element()
    }

    /// Folder picker styled identically to Peeklet's `dropdown.rs`
    /// (`bg_canvas`, `border_subtle`, `rounded(10)`, `shadow_lg`, `ENTRY_HEIGHT`, `rounded(8)` items).
    /// Lists every Space (assigns note to Space root) and its Folders indented beneath it.
    fn render_folder_picker(
        &self,
        t: &Theme,
        meeting_id: i64,
        current_space_id: i64,
        current_folder_id: Option<i64>,
        fade: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t_copy = *t;
        let focused_idx = self
            .overlays
            .visual_focus_index_of(OverlayKind::FolderPicker);
        let mut rows: Vec<AnyElement> = Vec::new();
        for sp in &self.spaces {
            let sid = sp.id;
            let sp_col = t_copy.tag_color(sp.color).fg;
            let is_space_active = current_folder_id.is_none() && current_space_id == sid;
            let is_space_focused = focused_idx == Some(rows.len());
            rows.push(
                div()
                    .id(format!("fp-space-{sid}"))
                    .h(rem(ENTRY_HEIGHT))
                    .px(rem(6.))
                    .rounded(rem(8.))
                    .border_1()
                    .border_color(rgba(if is_space_focused {
                        t_copy.accent
                    } else {
                        0x00000000
                    }))
                    .cursor_pointer()
                    .when(is_space_active, |el| el.bg(rgba(t_copy.popup_item_active())))
                    .when(!is_space_active && is_space_focused, |el| {
                        el.bg(rgba(t_copy.popup_item_hover()))
                    })
                    .when(!is_space_active && !is_space_focused, |el| {
                        el.hover(|s| s.bg(rgba(t_copy.popup_item_hover())))
                    })
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem(7.))
                    .on_clickable(cx.listener(move |this, _, _, cx| {
                        this.store.update_meeting_folder(meeting_id, sid, None);
                        this.meetings = this.store.meetings();
                        this.mark_home_events_dirty();
                        this.close_folder_picker(cx);
                    }))
                    .child(
                        svg()
                            .data(icon_by_name(&sp.icon))
                            .w(rem(13.))
                            .h(rem(13.))
                            .flex_shrink_0()
                            .text_color(rgba(sp_col)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(WEIGHT_MEDIUM)
                            .text_color(rgba(t_copy.text_primary))
                            .truncate()
                            .child(sp.name.clone()),
                    )
                    .into_any_element(),
            );
            for f in self.folders.iter().filter(|f| f.space_id == sid) {
                let fid = f.id;
                let col = t_copy.tag_color(f.color).fg;
                let is_folder_active = current_folder_id == Some(fid);
                let is_folder_focused = focused_idx == Some(rows.len());
                rows.push(
                    div()
                        .id(format!("fp-folder-{fid}"))
                        .h(rem(ENTRY_HEIGHT))
                        .pl(rem(20.))
                        .pr(rem(6.))
                        .rounded(rem(8.))
                        .border_1()
                        .border_color(rgba(if is_folder_focused {
                            t_copy.accent
                        } else {
                            0x00000000
                        }))
                        .cursor_pointer()
                        .when(is_folder_active, |el| el.bg(rgba(t_copy.popup_item_active())))
                        .when(!is_folder_active && is_folder_focused, |el| {
                            el.bg(rgba(t_copy.popup_item_hover()))
                        })
                        .when(!is_folder_active && !is_folder_focused, |el| {
                            el.hover(|s| s.bg(rgba(t_copy.popup_item_hover())))
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(rem(7.))
                        .on_clickable(cx.listener(move |this, _, _, cx| {
                            this.store.update_meeting_folder(meeting_id, sid, Some(fid));
                            this.meetings = this.store.meetings();
                            this.mark_home_events_dirty();
                            this.close_folder_picker(cx);
                        }))
                        .child(
                            svg()
                                .data(icon_by_name(&f.icon))
                                .w(rem(13.))
                                .h(rem(13.))
                                .flex_shrink_0()
                                .text_color(rgba(col)),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_weight(WEIGHT_MEDIUM)
                                .text_color(rgba(t_copy.text_primary))
                                .truncate()
                                .child(f.name.clone()),
                        )
                        .into_any_element(),
                );
            }
        }

        deferred(
            div()
                .id("folder-picker-menu")
                .occlude()
                .absolute()
                .top(rem(34.))
                .left_0()
                .w(rem(208.))
                .px(rem(PANEL_PADDING_X))
                .py(rem(PANEL_PADDING_Y))
                .gap(rem(2.))
                .rounded(rem(10.))
                .bg(rgba(t.bg_canvas))
                .border_1()
                .border_color(rgba(t.border_color))
                .shadow(vec![t.shadow_lg()])
                .opacity(fade.clamp(0.0, 1.0))
                .flex()
                .flex_col()
                // ALLOW_LEFT_MOUSE_DOWN(propagation-guard): prevent folder picker menu press from dismissing via root backdrop
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .children(rows),
        )
        .with_priority(950)
        .into_any_element()
    }
}

impl Render for RootView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_blink_loop(window, cx);
        if self.tab_scroll_animating && !self.tab_scroll_frame_scheduled {
            self.schedule_tab_scroll_frame(window, cx);
        }
        let t = *theme::active(cx);
        let root = cx.entity().downgrade();

        // Hard license lock screen: when the 7-day trial ends, render ONLY the activation page
        // with zero sidebar, tabs, editor, menus, or settings mounted in the tree.
        if !self.license_snapshot.is_unlocked() {
            return div()
                .id("komma-locked-root")
                .size_full()
                .track_focus(&self.focus)
                .on_key_down(cx.listener(Self::handle_key_down))
                .child(super::license_ui::render_license_lock_screen(
                    &t,
                    root,
                    &self.license_snapshot,
                    &self.license_key_input,
                    self.license_input_focused,
                    self.caret_visible(),
                    self.license_busy,
                    self.license_error.as_deref(),
                    &self.fades,
                ))
                .into_any_element();
        }

        let active_target = self.current_target();

        // Smooth fade + slide transition for the bottom-middle recording pill
        let show_sticky_rec = self
            .recording_meeting_id
            .filter(|&rec_id| active_target != Some(TabTarget::Meeting(rec_id)));
        if let Some(rec_id) = show_sticky_rec {
            self.sticky_pill_meeting_id = Some(rec_id);
        }
        let sticky_target = if show_sticky_rec.is_some() { 1.0 } else { 0.0 };
        let cur_sticky_target = self
            .fade_targets
            .get("sticky-rec-visible")
            .copied()
            .unwrap_or_else(|| self.fade("sticky-rec-visible"));
        if (cur_sticky_target - sticky_target).abs() > 0.001 {
            self.animate_fade("sticky-rec-visible", sticky_target, cx);
        }
        let sticky_vis = self.fade("sticky-rec-visible");
        if sticky_target == 0.0 && sticky_vis <= 0.005 {
            self.sticky_pill_meeting_id = None;
        }

        // Smooth fade-in / fade-out for the Space/Folder floating icon picker popover
        let icon_picker_target = if self.icon_picker_open { 1.0 } else { 0.0 };
        let cur_icon_picker_target = self
            .fade_targets
            .get("col-icon-picker")
            .copied()
            .unwrap_or_else(|| self.fade("col-icon-picker"));
        if (cur_icon_picker_target - icon_picker_target).abs() > 0.001 {
            self.animate_fade("col-icon-picker", icon_picker_target, cx);
        }
        let icon_picker_progress = self.fade("col-icon-picker");

        // Smooth fade-in / fade-out for Folder picker modal, Create/Rename modal popovers,
        // Sidebar item menu, and Tab context menu
        let fp_target = if self.folder_picker_open { 1.0 } else { 0.0 };
        let cur_fp_target = self
            .fade_targets
            .get("folder-picker-fade")
            .copied()
            .unwrap_or_else(|| self.fade("folder-picker-fade"));
        if (cur_fp_target - fp_target).abs() > 0.001 {
            self.animate_fade("folder-picker-fade", fp_target, cx);
        }

        let (cm_icon_open, cm_space_open, cm_tpl_open) = self
            .create_modal
            .as_ref()
            .map(|m| (m.picker_open, m.space_dropdown_open, m.template_dropdown_open))
            .unwrap_or((false, false, false));
        for (key, open) in [
            ("cm-icon-pop", cm_icon_open),
            ("cm-space-dd", cm_space_open),
            ("cm-tpl-dd", cm_tpl_open),
        ] {
            let target = if open { 1.0 } else { 0.0 };
            let cur = self
                .fade_targets
                .get(key)
                .copied()
                .unwrap_or_else(|| self.fade(key));
            if (cur - target).abs() > 0.001 {
                self.animate_fade(key, target, cx);
            }
        }

        if let Some(m) = self.sidebar_item_menu {
            self.last_sidebar_item_menu = Some(m);
        }
        let sb_menu_target = if self.sidebar_item_menu.is_some() { 1.0 } else { 0.0 };
        let cur_sb_menu = self
            .fade_targets
            .get("sb-item-menu-fade")
            .copied()
            .unwrap_or_else(|| self.fade("sb-item-menu-fade"));
        if (cur_sb_menu - sb_menu_target).abs() > 0.001 {
            self.animate_fade("sb-item-menu-fade", sb_menu_target, cx);
        }
        let sb_menu_fade = self.fade("sb-item-menu-fade");
        if sb_menu_target == 0.0 && sb_menu_fade <= 0.005 {
            self.last_sidebar_item_menu = None;
        }

        if let Some(m) = self.tab_context_menu {
            self.last_tab_context_menu = Some(m);
        }
        let tab_ctx_target = if self.tab_context_menu.is_some() { 1.0 } else { 0.0 };
        let cur_tab_ctx = self
            .fade_targets
            .get("tab-ctx-menu-fade")
            .copied()
            .unwrap_or_else(|| self.fade("tab-ctx-menu-fade"));
        if (cur_tab_ctx - tab_ctx_target).abs() > 0.001 {
            self.animate_fade("tab-ctx-menu-fade", tab_ctx_target, cx);
        }
        let tab_ctx_fade = self.fade("tab-ctx-menu-fade");
        if tab_ctx_target == 0.0 && tab_ctx_fade <= 0.005 {
            self.last_tab_context_menu = None;
        }

        // Pure fade in/out for the Notion-style `@` date mention dropdown
        let active_at_suggs: Option<(AtMenuState, Vec<crate::events::DateSuggestion>)> =
            if self.focus_target == FocusTarget::Notes && self.view_mode == NoteViewMode::MyNotes {
                self.at_menu.clone().and_then(|am| {
                    let q = self.note_doc.at_query(am.block_idx, am.at_col)?;
                    let today = chrono::Local::now().date_naive();
                    let suggs = crate::events::parse_at_date_suggestions(&q, today);
                    if suggs.is_empty() {
                        None
                    } else {
                        Some((am, suggs))
                    }
                })
            } else {
                None
            };
        let at_menu_open_now = active_at_suggs.is_some();
        if let Some((am, suggs)) = active_at_suggs {
            self.last_at_menu = Some((am, suggs));
        }
        let at_fade_target = if at_menu_open_now { 1.0 } else { 0.0 };
        let cur_at_fade = self
            .fade_targets
            .get("at-menu-fade")
            .copied()
            .unwrap_or_else(|| self.fade("at-menu-fade"));
        if (cur_at_fade - at_fade_target).abs() > 0.001 {
            self.animate_fade("at-menu-fade", at_fade_target, cx);
        }
        if at_fade_target == 0.0 && self.fade("at-menu-fade") <= 0.005 {
            self.last_at_menu = None;
        }

        // Keep event popover fade, suggestions, multi-day toggle, and all-day banner heights smoothly synced
        let ep_modal_fade = self.fade("ep-modal-fade");
        let mut cached_ep_peer_indices: Option<Vec<usize>> = None;
        if let Some(mut m) = self.event_modal.clone() {
            // If we just switched to a peer event in a note, wait until that block's screen bounds
            // are painted, then smoothly slide the popover to the new event's screen position.
            if m.pending_reanchor > 0 {
                let mut resolved_anchor: Option<(f32, f32)> = None;
                if let Some(EventSource::NoteBlock {
                    meeting_id,
                    is_enhanced,
                    block_idx,
                }) = m.source
                {
                    if self.active_meeting_id == Some(meeting_id) {
                        let bounds_opt = if is_enhanced {
                            self.enhanced_text_bounds.borrow().get(&block_idx).copied()
                        } else {
                            self.block_text_bounds.borrow().get(&block_idx).copied()
                        };
                        if let Some((x, _, _, bottom)) = bounds_opt {
                            resolved_anchor = Some((x + 12.0, bottom + 4.0));
                        }
                    }
                }
                if let Some(new_anchor) = resolved_anchor {
                    let (old_x, old_y) = {
                        let (bx, by) =
                            super::event_popover::compute_event_popover_pos(m.anchor, window);
                        (
                            self.fades.get("ep-pos-x").copied().unwrap_or(bx),
                            self.fades.get("ep-pos-y").copied().unwrap_or(by),
                        )
                    };
                    m.anchor = Some(new_anchor);
                    m.pending_reanchor = 0;
                    if let Some(em) = self.event_modal.as_mut() {
                        em.anchor = Some(new_anchor);
                        em.pending_reanchor = 0;
                    }
                    let (nx, ny) =
                        super::event_popover::compute_event_popover_pos(Some(new_anchor), window);
                    self.fades.insert("ep-pos-x".to_string(), old_x);
                    self.fades.insert("ep-pos-y".to_string(), old_y);
                    self.animate_fade("ep-pos-x", nx, cx);
                    self.animate_fade("ep-pos-y", ny, cx);
                } else {
                    m.pending_reanchor = m.pending_reanchor.saturating_sub(1);
                    if let Some(em) = self.event_modal.as_mut() {
                        em.pending_reanchor = m.pending_reanchor;
                    }
                    if m.pending_reanchor > 0 {
                        cx.notify();
                    }
                }
            }
            let today = Local::now().date_naive();
            let sugg_count = if m.query_dirty {
                crate::events::parse_at_date_suggestions(m.query.as_str(), today)
                    .len()
                    .min(3)
            } else {
                0
            };
            let target_sugg_h = if sugg_count == 0 {
                0.0
            } else {
                (sugg_count as f32) * EP_SUGG_ROW_H_REM
                    + (sugg_count.saturating_sub(1) as f32) * 2.0
            };
            let target_mday_h = EP_MDAY_H_REM;

            let active_occurs = m.has_date
                && m.view_date >= m.start_date
                && m.view_date <= m.end_date.filter(|&ed| ed > m.start_date).unwrap_or(m.start_date);
            let show_active_ad = active_occurs && m.day_block_range().is_none();
            let peer_indices = self.home_scheduled_date_index.peer_indices_on_date(
                &self.home_scheduled_cache,
                m.view_date,
                m.source.as_ref(),
            );
            let peer_ad_count = peer_indices
                .iter()
                .filter_map(|&idx| self.home_scheduled_cache.get(idx))
                .filter(|item| {
                    item.schedule
                        .as_ref()
                        .is_some_and(|s| peer_day_block_range(s, m.view_date).is_none())
                })
                .take(2)
                .count();
            cached_ep_peer_indices = Some(peer_indices);
            let ad_rows = usize::from(show_active_ad) + peer_ad_count;
            let target_ad_h = if ad_rows == 0 {
                0.0
            } else {
                8.0 + (ad_rows as f32) * 21.0 + (ad_rows.saturating_sub(1) as f32) * 3.0
            };
            self.last_event_modal = Some(m);

            let cur_sugg_t = self
                .fade_targets
                .get("ep-sugg-h")
                .copied()
                .unwrap_or_else(|| self.fade("ep-sugg-h"));
            if (cur_sugg_t - target_sugg_h).abs() > 0.5 {
                self.animate_fade("ep-sugg-h", target_sugg_h, cx);
            }
            let cur_mday_t = self
                .fade_targets
                .get("ep-mday-h")
                .copied()
                .unwrap_or_else(|| self.fade("ep-mday-h"));
            if (cur_mday_t - target_mday_h).abs() > 0.5 {
                self.animate_fade("ep-mday-h", target_mday_h, cx);
            }
            let cur_ad_t = self
                .fade_targets
                .get("ep-ad-h")
                .copied()
                .unwrap_or_else(|| self.fade("ep-ad-h"));
            if (cur_ad_t - target_ad_h).abs() > 0.5 {
                self.animate_fade("ep-ad-h", target_ad_h, cx);
            }
        } else if ep_modal_fade <= 0.005 {
            self.last_event_modal = None;
        }
        let ep_sugg_h = self.fade("ep-sugg-h");
        let ep_mday_h = self.fade("ep-mday-h");
        let ep_ad_h = self.fade("ep-ad-h");

        let target_rem = px(18.4 * self.ui_scale);
        if (window.rem_size().as_f32() - target_rem.as_f32()).abs() > 0.01 {
            window.set_rem_size(target_rem);
        }

        let sm_target = if self.settings_modal_open { 1.0 } else { 0.0 };
        let cur_sm_target = self
            .fade_targets
            .get("settings-modal-fade")
            .copied()
            .unwrap_or_else(|| self.fade("settings-modal-fade"));
        if (cur_sm_target - sm_target).abs() > 0.001 {
            self.fades
                .entry("settings-modal-fade".to_string())
                .or_insert(if sm_target > 0.5 { 0.0 } else { 1.0 });
            self.animate_fade("settings-modal-fade", sm_target, cx);
        }
        let settings_modal_progress = self.fade("settings-modal-fade");

        let rm_target = if self.audio_settings_open { 1.0 } else { 0.0 };
        let cur_rm_target = self
            .fade_targets
            .get("rec-modal-fade")
            .copied()
            .unwrap_or_else(|| self.fade("rec-modal-fade"));
        if (cur_rm_target - rm_target).abs() > 0.001 {
            self.animate_fade("rec-modal-fade", rm_target, cx);
        }

        // Smooth fade + slide for bottom transcript multi-select action pill
        if !self.selected_segments.is_empty() {
            self.transcript_sel_last_had_desktop = self.segments.iter().any(|s| {
                s.channel == SpeakerChannel::Desktop && self.selected_segments.contains(&s.id)
            });
        }
        let tr_sel_target =
            if self.view_mode == NoteViewMode::Transcript && !self.selected_segments.is_empty() {
                1.0
            } else {
                0.0
            };
        let cur_tr_sel_target = self
            .fade_targets
            .get("tr-sel-pill")
            .copied()
            .unwrap_or_else(|| self.fade("tr-sel-pill"));
        if (cur_tr_sel_target - tr_sel_target).abs() > 0.001 {
            self.animate_fade("tr-sel-pill", tr_sel_target, cx);
        }
        // Track transcript scroll direction for "Jump to top" / "Jump to bottom" pill
        let on_transcript = active_target.is_some_and(|t| matches!(t, TabTarget::Meeting(_)))
            && self.view_mode == NoteViewMode::Transcript;
        if on_transcript {
            let max_y = self.meeting_scroll.max_offset().y.as_f32().max(0.0);
            let scroll_y = (-self.meeting_scroll.offset().y.as_f32()).clamp(0.0, max_y);
            let dy = scroll_y - self.transcript_last_scroll_y;
            self.transcript_last_scroll_y = scroll_y;
            let prev_dir = self.transcript_jump_dir;
            if max_y <= 140.0 || !self.selected_segments.is_empty() {
                self.transcript_jump_dir = None;
            } else {
                // Only show "Jump to top" when actively scrolling UP away from the bottom,
                // and only show "Jump to bottom" when actively scrolling DOWN away from the top.
                if dy < -2.0 && scroll_y > 80.0 && scroll_y < max_y - 8.0 {
                    self.transcript_jump_dir = Some(-1);
                    self.transcript_jump_last_dir = -1;
                } else if dy > 2.0 && scroll_y > 8.0 && scroll_y < max_y - 80.0 {
                    self.transcript_jump_dir = Some(1);
                    self.transcript_jump_last_dir = 1;
                }
                if self.transcript_jump_dir == Some(-1) && scroll_y <= 24.0 {
                    self.transcript_jump_dir = None;
                } else if self.transcript_jump_dir == Some(1) && scroll_y >= max_y - 24.0 {
                    self.transcript_jump_dir = None;
                }
            }
            // If flipping directly between top <-> bottom, restart pop-in from 0.0
            if self.transcript_jump_dir.is_some() && self.transcript_jump_dir != prev_dir {
                self.fades.insert("tr-jump-pill".to_string(), 0.0);
                self.animate_fade("tr-jump-pill", 1.0, cx);
            }
        } else {
            self.transcript_jump_dir = None;
            let max_y = self.meeting_scroll.max_offset().y.as_f32().max(0.0);
            self.transcript_last_scroll_y =
                (-self.meeting_scroll.offset().y.as_f32()).clamp(0.0, max_y);
        }
        let tr_jump_target = if on_transcript
            && self.selected_segments.is_empty()
            && self.transcript_jump_dir.is_some()
        {
            1.0
        } else {
            0.0
        };
        let cur_tr_jump_target = self
            .fade_targets
            .get("tr-jump-pill")
            .copied()
            .unwrap_or_else(|| self.fade("tr-jump-pill"));
        if (cur_tr_jump_target - tr_jump_target).abs() > 0.001 {
            self.fades
                .entry("tr-jump-pill".to_string())
                .or_insert(if tr_jump_target > 0.5 { 0.0 } else { 1.0 });
            self.animate_fade("tr-jump-pill", tr_jump_target, cx);
        }

        // Immediately clear stale `spk-chip-hov-*` fade state for any unmounted speaker chip
        // (when leaving a note, switching to Transcript, focusing a block, or highlighting text)
        // so hover overlays can never stick while still keeping smooth hover fades.
        let on_note_view = active_target.is_some_and(|t| matches!(t, TabTarget::Meeting(_)))
            && matches!(self.view_mode, NoteViewMode::MyNotes | NoteViewMode::Enhanced);
        if !on_note_view {
            self.clear_fades_with_prefix("spk-chip-hov-");
        } else if self.view_mode == NoteViewMode::MyNotes {
            let focused_blk = (self.focus_target == FocusTarget::Notes).then_some(self.note_doc.cursor_block);
            let stale_prefixes: Vec<String> = self
                .note_doc
                .blocks
                .iter()
                .enumerate()
                .filter(|(i, _)| {
                    focused_blk == Some(*i) || self.note_doc.block_selection_cols(*i).is_some()
                })
                .map(|(i, _)| format!("spk-chip-hov-{i}-"))
                .collect();
            for pfx in stale_prefixes {
                self.clear_fades_with_prefix(&pfx);
            }
        } else if self.view_mode == NoteViewMode::Enhanced {
            let stale_prefixes: Vec<String> = self
                .enhanced_doc
                .blocks
                .iter()
                .enumerate()
                .filter(|(i, _)| self.enhanced_doc.block_selection_cols(*i).is_some())
                .map(|(i, _)| format!("spk-chip-hov-{i}-"))
                .collect();
            for pfx in stale_prefixes {
                self.clear_fades_with_prefix(&pfx);
            }
        }

        let diarize_vis_target = if active_target.is_some_and(|t| matches!(t, TabTarget::Meeting(_)))
            && self.view_mode == NoteViewMode::Transcript
        {
            1.0
        } else {
            0.0
        };
        let cur_diarize_vis_target = self
            .fade_targets
            .get("tr-diarize-vis")
            .copied()
            .unwrap_or_else(|| self.fade("tr-diarize-vis"));
        if (cur_diarize_vis_target - diarize_vis_target).abs() > 0.001 {
            self.animate_fade("tr-diarize-vis", diarize_vis_target, cx);
        }

        let on_home = matches!(active_target, Some(TabTarget::Home) | None);
        if !on_home {
            // Reset all Home hover fades so nothing stays stuck hovered on return.
            let is_home_hover = |k: &String| {
                k.starts_with("home-evt-row-")
                    || k.starts_with("home-wk-day-")
                    || k == "home-wk-prev"
                    || k == "home-wk-next"
                    || k == "home-cal-today"
                    || k == "home-cal-new"
                    || k == "home-cal-empty-add"
            };
            self.fades.retain(|k, _| !is_home_hover(k));
            self.fade_targets.retain(|k, _| !is_home_hover(k));
        }

        if Self::should_refresh_home_events(on_home, self.home_events_dirty) {
            self.rebuild_home_scheduled_cache();
            cached_ep_peer_indices = None;
        }

        if on_home {
            let today_target = if self.home_calendar_date != chrono::Local::now().date_naive() {
                1.0
            } else {
                0.0
            };
            let cur_today_target = self
                .fade_targets
                .get("home-today-vis")
                .copied()
                .unwrap_or_else(|| self.fade("home-today-vis"));
            if (cur_today_target - today_target).abs() > 0.001 {
                self.fades
                    .entry("home-today-vis".to_string())
                    .or_insert(if today_target > 0.5 { 0.0 } else { 1.0 });
                self.animate_fade("home-today-vis", today_target, cx);
            }

            let target_ev_h = compute_home_events_height(
                self.home_calendar_date,
                &self.home_scheduled_cache,
            );
            if !self.fades.contains_key("home-ev-h") {
                self.fades.insert("home-ev-h".to_string(), target_ev_h);
            } else {
                let cur_target = self
                    .fade_targets
                    .get("home-ev-h")
                    .copied()
                    .unwrap_or_else(|| self.fades.get("home-ev-h").copied().unwrap_or(target_ev_h));
                if (cur_target - target_ev_h).abs() > 0.5 {
                    self.animate_fade("home-ev-h", target_ev_h, cx);
                }
            }
        }

        let ui_scale = (window.rem_size().as_f32() / 16.0).max(0.5);
        let main_content: AnyElement = match active_target {
            Some(TabTarget::Home) | None => {
                let coming_up = render_home_coming_up(
                    &t,
                    root.clone(),
                    self.home_calendar_date,
                    self.home_week_prev_start,
                    self.home_week_slide_dir,
                    &self.home_scheduled_cache,
                    &self.home_events_scroll,
                    &self.fades,
                );
                let items: Vec<&MeetingRecord> = self.meetings.iter().collect();
                render_collection_page(
                    &t,
                    root.clone(),
                    CollectionKind::Home {
                        header: Some(coming_up),
                        spaces: &self.spaces,
                        folders: &self.folders,
                    },
                    &items,
                    self.meetings_rev,
                    &mut self.collection_display_cache.borrow_mut(),
                    &self.page_scroll,
                    ui_scale,
                    0.0,
                    &self.fades,
                )
            }
            Some(TabTarget::Models) => render_models_page(
                &t,
                root.clone(),
                &self.page_scroll,
                &self.selected_asr,
                &self.selected_llm,
                self.model_download_snapshot.as_ref(),
                &self.model_readiness,
                &self.fades,
                self.toolbar_tooltip_display.as_deref(),
                self.toolbar_tooltip_progress,
            ),
            Some(TabTarget::Speakers) => render_speakers_page(
                &t,
                root.clone(),
                &self.page_scroll,
                &self.speaker_clips_scroll,
                &self.speakers,
                self.open_speaker_clips_id.or(self.last_speaker_clips_id),
                self.fade("sp-clips-pop"),
                self.sample_player
                    .as_ref()
                    .filter(|p| !p.is_finished())
                    .map(|p| (p.playing_path.as_path(), p.progress())),
                self.enroll_ui.as_ref(),
                self.enroll_status.as_deref(),
                self.model_download_snapshot.as_ref(),
                &self.model_readiness,
                &self.speaker_clips_cache,
                &self.fades,
            ),
            Some(TabTarget::Speaker(sp_id)) => {
                if let Some(sp) = self.speakers.iter().find(|s| s.id == sp_id) {
                    let spoken_ids = self.speaker_meetings_cache.get(&sp_id);
                    let is_gen = self
                        .speaker_brief_session
                        .as_ref()
                        .is_some_and(|s| s.meeting_id == sp_id)
                        || self.speaker_brief_start_pending == Some(sp_id);
                    let cached = self
                        .speaker_briefs_cache
                        .get(&sp_id)
                        .map(|(txt, ts)| (txt.as_str(), *ts));
                    let banner_exit = self
                        .speaker_brief_banner_exit
                        .as_ref()
                        .filter(|e| e.meeting_id == sp_id)
                        .map(|e| {
                            (
                                e.steps.as_slice(),
                                e.frozen_elapsed_secs,
                                e.started_at.elapsed().as_secs_f32(),
                            )
                        });
                    render_speaker_detail_page(
                        &t,
                        root.clone(),
                        &self.page_scroll,
                        sp,
                        &self.meetings,
                        spoken_ids,
                        self.meetings_rev,
                        self.speaker_meetings_rev,
                        &mut self.speaker_detail_display_cache.borrow_mut(),
                        ui_scale,
                        cached,
                        is_gen,
                        self.speaker_brief_started_at.elapsed().as_secs_f32(),
                        &self.speaker_brief_steps,
                        banner_exit,
                        &self.speaker_brief_bullet_times,
                        &self.speaker_brief_stream,
                        self.speaker_brief_status.as_deref(),
                        &self.fades,
                        self.reduced_motion_enabled(),
                    )
                } else {
                    render_speakers_page(
                        &t,
                        root.clone(),
                        &self.page_scroll,
                        &self.speaker_clips_scroll,
                        &self.speakers,
                        self.open_speaker_clips_id.or(self.last_speaker_clips_id),
                        self.fade("sp-clips-pop"),
                        self.sample_player
                            .as_ref()
                            .filter(|p| !p.is_finished())
                            .map(|p| (p.playing_path.as_path(), p.progress())),
                        self.enroll_ui.as_ref(),
                        self.enroll_status.as_deref(),
                        self.model_download_snapshot.as_ref(),
                        &self.model_readiness,
                        &self.speaker_clips_cache,
                        &self.fades,
                    )
                }
            }
            Some(TabTarget::Space(sid)) => {
                if let Some(sp) = self.spaces.iter().find(|s| s.id == sid) {
                    let folder_count = self.folders.iter().filter(|f| f.space_id == sid).count();
                    let items: Vec<&MeetingRecord> = self
                        .meetings
                        .iter()
                        .filter(|m| m.space_id == sid)
                        .collect();
                    render_collection_page(
                        &t,
                        root.clone(),
                        CollectionKind::Space(sp, folder_count),
                        &items,
                        self.meetings_rev,
                        &mut self.collection_display_cache.borrow_mut(),
                        &self.page_scroll,
                        ui_scale,
                        icon_picker_progress,
                        &self.fades,
                    )
                } else {
                    let items: Vec<&MeetingRecord> = self.meetings.iter().collect();
                    render_collection_page(
                        &t,
                        root.clone(),
                        CollectionKind::Home {
                            header: None,
                            spaces: &self.spaces,
                            folders: &self.folders,
                        },
                        &items,
                        self.meetings_rev,
                        &mut self.collection_display_cache.borrow_mut(),
                        &self.page_scroll,
                        ui_scale,
                        0.0,
                        &self.fades,
                    )
                }
            }
            Some(TabTarget::Folder(fid)) => {
                if let Some(fl) = self.folders.iter().find(|f| f.id == fid) {
                    let space_name = self
                        .spaces
                        .iter()
                        .find(|s| s.id == fl.space_id)
                        .map(|s| s.name.as_str())
                        .unwrap_or("Space");
                    let items: Vec<&MeetingRecord> = self
                        .meetings
                        .iter()
                        .filter(|m| m.folder_id == Some(fid))
                        .collect();
                    render_collection_page(
                        &t,
                        root.clone(),
                        CollectionKind::Folder(fl, space_name),
                        &items,
                        self.meetings_rev,
                        &mut self.collection_display_cache.borrow_mut(),
                        &self.page_scroll,
                        ui_scale,
                        icon_picker_progress,
                        &self.fades,
                    )
                } else {
                    let items: Vec<&MeetingRecord> = self.meetings.iter().collect();
                    render_collection_page(
                        &t,
                        root.clone(),
                        CollectionKind::Home {
                            header: None,
                            spaces: &self.spaces,
                            folders: &self.folders,
                        },
                        &items,
                        self.meetings_rev,
                        &mut self.collection_display_cache.borrow_mut(),
                        &self.page_scroll,
                        ui_scale,
                        0.0,
                        &self.fades,
                    )
                }
            }
            Some(TabTarget::Meeting(mid)) => {
                if let Some(m) = self.meetings.iter().find(|m| m.id == mid) {
                    self.render_meeting_view(&t, m, window, cx)
                } else {
                    let items: Vec<&MeetingRecord> = self.meetings.iter().collect();
                    render_collection_page(
                        &t,
                        root.clone(),
                        CollectionKind::Home {
                            header: None,
                            spaces: &self.spaces,
                            folders: &self.folders,
                        },
                        &items,
                        self.meetings_rev,
                        &mut self.collection_display_cache.borrow_mut(),
                        &self.page_scroll,
                        ui_scale,
                        0.0,
                        &self.fades,
                    )
                }
            }
        };

        // Tab right-click context menu (Peeklet's `context_menu.rs`, with smooth fade-out)
        let active_tab_ctx = self
            .tab_context_menu
            .or_else(|| (tab_ctx_fade > 0.005).then_some(self.last_tab_context_menu).flatten());
        let tab_ctx_overlay = active_tab_ctx.map(|(tab_id, x, y)| {
            let is_pinned = self
                .tabs
                .iter()
                .find(|tab| tab.meeting_id == tab_id)
                .map(|tab| tab.pinned)
                .unwrap_or(false);
            let other_closable = self
                .tabs
                .iter()
                .any(|tab| tab.meeting_id != tab_id && !tab.pinned);

            let r_pin = root.clone();
            let r_close = root.clone();
            let r_others = root.clone();
            let r_new = root.clone();
            let r_dismiss = root.clone();

            let entries = vec![
                ContextMenuEntry::Item(ContextMenuItem {
                    id: "tab-pin-toggle",
                    label: if is_pinned { "Unpin Tab" } else { "Pin Tab" },
                    disabled: false,
                    hover_fade: self.fade("ctx-item-tab-pin-toggle"),
                    on_click: Box::new(move |_, cx| {
                        let _ = r_pin.update(cx, |root, cx| {
                            root.close_tab_context_menu(cx);
                            root.toggle_pin_tab(tab_id, cx);
                        });
                    }),
                }),
                ContextMenuEntry::Item(ContextMenuItem {
                    id: "tab-new-meeting",
                    label: "New Meeting Tab",
                    disabled: false,
                    hover_fade: self.fade("ctx-item-tab-new-meeting"),
                    on_click: Box::new(move |_, cx| {
                        let _ = r_new.update(cx, |root, cx| {
                            root.close_tab_context_menu(cx);
                            root.create_and_open_meeting(cx);
                        });
                    }),
                }),
                ContextMenuEntry::Separator,
                ContextMenuEntry::Item(ContextMenuItem {
                    id: "tab-close",
                    label: "Close Tab",
                    disabled: false,
                    hover_fade: self.fade("ctx-item-tab-close"),
                    on_click: Box::new(move |_, cx| {
                        let _ = r_close.update(cx, |root, cx| {
                            root.close_tab_context_menu(cx);
                            root.close_tab_by_id(tab_id, cx);
                        });
                    }),
                }),
                ContextMenuEntry::Item(ContextMenuItem {
                    id: "tab-close-others",
                    label: "Close Other Tabs",
                    disabled: !other_closable,
                    hover_fade: self.fade("ctx-item-tab-close-others"),
                    on_click: Box::new(move |_, cx| {
                        let _ = r_others.update(cx, |root, cx| {
                            root.close_tab_context_menu(cx);
                            root.close_other_tabs(tab_id, cx);
                        });
                    }),
                }),
            ];

            deferred(render_context_menu(
                root.clone(),
                x,
                y,
                176.0,
                tab_ctx_fade,
                entries,
                self.overlays
                    .visual_focus_index_of(OverlayKind::TabContextMenu),
                move |_, cx| {
                    let _ = r_dismiss.update(cx, |root, cx| root.close_tab_context_menu(cx));
                },
                window,
                &t,
            ))
            .with_priority(1050)
        });

        let active_tab_opt = if self.active_page.is_none() && !self.tabs.is_empty() {
            Some(self.active_tab)
        } else {
            None
        };

        let scale = window.rem_size().as_f32() / 16.0;
        let animated_sidebar_w = SIDEBAR_WIDTH * self.sidebar_progress;

        div()
            .id("komma-root")
            .when(!self.is_recording_voice_typing_shortcut(), |el| {
                el.key_context("KommaNormal")
            })
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::handle_capture_key_down))
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_modifiers_changed(cx.listener(Self::handle_modifiers_changed))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                if this.transcript_resize_drag.is_some() {
                    if ev.pressed_button == Some(MouseButton::Left) {
                        this.update_transcript_resize_drag(ev.position.x.as_f32(), window, cx);
                    } else {
                        this.transcript_resize_drag = None;
                        cx.notify();
                    }
                }
                if this.transcript_scrollbar_drag.is_some() {
                    if ev.pressed_button == Some(MouseButton::Left) {
                        this.update_transcript_scrollbar_drag(ev.position.y.as_f32(), cx);
                    } else {
                        this.transcript_scrollbar_drag = None;
                        cx.notify();
                    }
                }
                if this.speaker_merge_scrollbar_drag.is_some() {
                    if ev.pressed_button == Some(MouseButton::Left) {
                        this.update_speaker_merge_scrollbar_drag(ev.position.y.as_f32(), cx);
                    } else {
                        this.speaker_merge_scrollbar_drag = None;
                        cx.notify();
                    }
                }
                if this.tab_reorder.is_some() {
                    if ev.pressed_button == Some(MouseButton::Left) {
                        this.update_tab_reorder(ev.position.x.as_f32(), cx);
                    } else {
                        this.end_tab_reorder(cx);
                    }
                }
                if this
                    .event_modal
                    .as_ref()
                    .is_some_and(|m| m.drag_mode.is_some())
                {
                    if ev.pressed_button == Some(MouseButton::Left) {
                        this.update_event_timeline_drag(ev.position.y.as_f32(), window, cx);
                    } else if let Some(m) = this.event_modal.as_mut() {
                        m.drag_mode = None;
                        cx.notify();
                    }
                }
                if this.note_selecting {
                    if ev.pressed_button == Some(MouseButton::Left) {
                        this.drag_extend_note_from_point(ev.position, window, cx);
                    } else {
                        this.note_selecting = false;
                    }
                }
                if this.enhanced_selecting {
                    if ev.pressed_button == Some(MouseButton::Left) {
                        this.drag_extend_enhanced_from_point(ev.position, window, cx);
                    } else {
                        this.enhanced_selecting = false;
                    }
                }
                if this.title_selecting {
                    if ev.pressed_button == Some(MouseButton::Left) {
                        if let Some(mid) = this.active_meeting_id {
                            if let Some(title) = this
                                .meetings
                                .iter()
                                .find(|m| m.id == mid)
                                .map(|m| m.title.clone())
                            {
                                let col = this.title_col_for_pos(
                                    &title,
                                    ev.position.x.as_f32(),
                                    ev.position.y.as_f32(),
                                    window,
                                );
                                if this.title_anchor.is_none() {
                                    this.title_anchor = Some(this.title_cursor);
                                }
                                if this.title_cursor != col {
                                    this.title_cursor = col;
                                    cx.notify();
                                }
                            }
                        }
                    } else {
                        this.title_selecting = false;
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.note_selecting = false;
                    this.enhanced_selecting = false;
                    this.title_selecting = false;
                    this.dict_term_input.end_drag();
                    this.dict_hint_input.end_drag();
                    this.dict_aliases_input.end_drag();
                    if let Some(m) = this.create_modal.as_mut() {
                        m.name.end_drag();
                        m.description.end_drag();
                    }
                    if let Some(m) = this.event_modal.as_mut() {
                        m.query.end_drag();
                        if m.drag_mode.take().is_some() {
                            cx.notify();
                        }
                    }
                    if let Some(m) = this.speaker_merge_modal.as_mut() {
                        m.new_speaker_name.end_drag();
                    }
                    if let Some(m) = this.event_modal.as_mut() {
                        m.title.end_drag();
                    }
                    if this.transcript_resize_drag.take().is_some() {
                        cx.notify();
                    }
                    if this.transcript_scrollbar_drag.take().is_some() {
                        cx.notify();
                    }
                    if this.speaker_merge_scrollbar_drag.take().is_some() {
                        cx.notify();
                    }
                    this.end_tab_reorder(cx);
                }),
            )
            // ALLOW_LEFT_MOUSE_DOWN(backdrop): dismiss open menus and popovers on outside canvas press
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.menu_open
                        || this.folder_picker_open
                        || this.enhanced_menu_open
                        || this.copy_menu_open
                        || this.diarize_menu_open
                        || this.icon_picker_open
                        || this.audio_settings_open
                        || this.model_picker_open
                        || this.slash_menu.is_some()
                    {
                        this.close_menu(cx);
                        this.close_folder_picker(cx);
                        this.close_enhanced_menu(cx);
                        this.close_copy_menu(cx);
                        this.close_diarize_menu(cx);
                        this.icon_picker_open = false;
                        this.close_transcript_popovers(cx);
                        this.slash_menu = None;
                        cx.notify();
                    }
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(rgba(t.bg_canvas))
            .text_color(rgba(t.text_primary))
            .font_family(FONT_UI)
            // Peeklet-identical TopBar + draggable note TabBar (smoothly synced with sidebar slide)
            .child(TopBar {
                root: root.clone(),
                menu_open: self.menu_open,
                icon_animation: self.menu_animation,
                tabs: self.tabs.clone(),
                active: active_tab_opt,
                hovered: self.hovered_tab,
                recording_id: self.recording_meeting_id,
                sidebar_progress: self.sidebar_progress,
                sidebar_width: animated_sidebar_w * scale,
                hide_tab_bar: self.hide_tab_bar,
            })
            // Body: smoothly sliding left sidebar + main page/meeting canvas
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .min_w(px(0.))
                    .w_full()
                    .overflow_hidden()
                    .flex()
                    .flex_row()
                    .when(self.sidebar_progress > 0.001, |el| {
                        let slide_x = -SIDEBAR_WIDTH * (1.0 - self.sidebar_progress);
                        el.child(
                            div()
                                .relative()
                                .w(rem(animated_sidebar_w))
                                .h_full()
                                .flex_shrink_0()
                                .overflow_hidden()
                                .child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .bottom_0()
                                        .left(rem(slide_x))
                                        .w(rem(SIDEBAR_WIDTH))
                                        .child(render_sidebar(
                                            &t,
                                            root.clone(),
                                            &self.sidebar_scroll,
                                            active_target,
                                            self.sidebar_item_menu.map(|m| m.target),
                                            &self.spaces,
                                            &self.folders,
                                            &self.license_snapshot,
                                            &self.updater_snapshot,
                                            &self.fades,
                                            self.toolbar_tooltip_display.as_deref(),
                                            self.toolbar_tooltip_progress,
                                        )),
                                ),
                        )
                    })
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w(px(0.))
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(main_content)
                            .when(self.hide_tab_bar, |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .right_0()
                                        .h(rem(22.))
                                        .bg(gpui::linear_gradient(
                                            180.,
                                            gpui::linear_color_stop(rgba(t.bg_canvas), 0.0),
                                            gpui::linear_color_stop(
                                                rgba(t.bg_canvas & 0xffffff00),
                                                1.0,
                                            ),
                                        )),
                                )
                            }),
                    ),
            )
            // Peeklet's `dropdown.rs` AppMenu overlay
            .when(self.menu_open || self.menu_animation > 0.01, |el| {
                let focused_submenu_item = self.active_menu.and_then(|mi| {
                    self.overlays
                        .visual_focus_index_of(OverlayKind::AppMenuSubmenu { menu_index: mi })
                });
                el.child(
                    deferred(AppMenu {
                        root: root.clone(),
                        active: self.active_menu,
                        animation: self.menu_animation,
                        focused_menu: self.overlays.visual_focus_index_of(OverlayKind::AppMenu),
                        focused_submenu_item,
                    })
                    .with_priority(1000),
                )
            })
            // Peeklet's `context_menu.rs` tab right-click menu
            .children(tab_ctx_overlay)
            // Sidebar Space / Folder `...` & right-click dropdown menu (with smooth fade-out)
            .when_some(
                self.sidebar_item_menu.or_else(|| {
                    (sb_menu_fade > 0.005)
                        .then_some(self.last_sidebar_item_menu)
                        .flatten()
                }),
                |el, menu| {
                    el.child(render_sidebar_item_menu(
                        &t,
                        root.clone(),
                        menu,
                        sb_menu_fade,
                        self.overlays
                            .visual_focus_index_of(OverlayKind::SidebarItemMenu),
                        &self.fades,
                        window,
                    ))
                },
            )
            // Centered fade-in Create / Rename Space & Folder modal
            .when_some(self.create_modal.as_ref(), |el, modal| {
                let sub_popover_focus = if modal.picker_open {
                    self.overlays
                        .visual_focus_index_of(OverlayKind::CreateModalIconPicker)
                } else if modal.space_dropdown_open {
                    self.overlays
                        .visual_focus_index_of(OverlayKind::CreateModalSpaceDropdown)
                } else if modal.template_dropdown_open {
                    self.overlays
                        .visual_focus_index_of(OverlayKind::CreateModalTemplateDropdown)
                } else {
                    None
                };
                let vis_ctrl = if self.overlays.is_keyboard_focus_visible() {
                    self.current_create_modal_control()
                } else {
                    None
                };
                el.child(render_create_modal(
                    &t,
                    root.clone(),
                    modal,
                    &self.spaces,
                    self.caret_visible(),
                    vis_ctrl,
                    sub_popover_focus,
                    &self.fades,
                ))
            })
            .when_some(self.delete_modal.as_ref(), |el, modal| {
                let vis_ctrl = if self.overlays.is_keyboard_focus_visible() {
                    self.current_delete_modal_control()
                } else {
                    None
                };
                el.child(render_delete_confirm_modal(
                    &t,
                    root.clone(),
                    modal,
                    vis_ctrl,
                    &self.fades,
                ))
            })
            .when_some(
                self.event_modal.as_ref().or_else(|| {
                    self.last_event_modal
                        .as_ref()
                        .filter(|_| ep_modal_fade > 0.005)
                }),
                |el, modal| {
                    let peer_events: Vec<&HomeEventItem> =
                        if let Some(indices) = cached_ep_peer_indices.as_ref() {
                            indices
                                .iter()
                                .filter_map(|&idx| self.home_scheduled_cache.get(idx))
                                .collect()
                        } else {
                            self.home_scheduled_date_index.peers_on_date(
                                &self.home_scheduled_cache,
                                modal.view_date,
                                modal.source.as_ref(),
                            )
                        };
                    el.child(render_event_popover(
                        &t,
                        root.clone(),
                        modal,
                        &peer_events,
                        &self.event_popover_scroll,
                        &self.fades,
                        ep_modal_fade,
                        ep_sugg_h,
                        ep_mday_h,
                        ep_ad_h,
                        self.fades.get("ep-date-anim").copied().unwrap_or(1.0),
                        self.fades.get("ep-date-dir").copied().unwrap_or(1.0),
                        self.toolbar_tooltip_display.as_deref(),
                        self.toolbar_tooltip_progress,
                        self.event_modal.is_some(),
                        self.create_modal.as_ref().is_none_or(|m| m.closing)
                            && self.speaker_merge_modal.as_ref().is_none_or(|m| m.closing)
                            && !self.settings_modal_open
                            && self.delete_modal.is_none()
                            && self.caret_visible(),
                        window,
                    ))
                },
            )
            .when(self.settings_modal_open || settings_modal_progress > 0.01, |el| {
                let vis_ctrl = if self.overlays.is_keyboard_focus_visible() {
                    self.current_settings_modal_control()
                } else {
                    None
                };
                el.child(render_settings_modal(
                    &t,
                    root.clone(),
                    self.settings_tab,
                    theme::mode(cx),
                    self.ui_scale,
                    self.hide_tab_bar,
                    self.close_to_tray,
                    self.reduce_motion_mode,
                    &self.dictionary,
                    self.voice_typing_enabled,
                    self.voice_typing_subpage,
                    &self.voice_typing_shortcuts,
                    self.voice_typing_recording.or_else(|| {
                        if self.fades.get("settings-vt-rec-prog").copied().unwrap_or(0.0) > 0.01 {
                            self.voice_typing_recording_last
                        } else {
                            None
                        }
                    }),
                    &self.voice_typing_recording_keys,
                    &self.voice_typing_removing,
                    self.voice_typing_shortcut_error.as_deref(),
                    &self.voice_typing_replacements,
                    &self.rep_trigger_input,
                    &self.rep_value_input,
                    self.rep_focus_field,
                    &self.voice_typing_languages,
                    self.voice_typing_mic.as_deref(),
                    &self.audio_inputs,
                    self.voice_typing_lang_picker_open,
                    self.voice_typing_mic_picker_open,
                    &self.settings_appearance_scroll,
                    &self.settings_dict_panel_scroll,
                    &self.settings_dict_scroll,
                    &self.settings_voice_typing_scroll,
                    &self.settings_calendar_scroll,
                    &self.settings_vt_lang_scroll,
                    &self.settings_vt_mic_scroll,
                    &self.calendar_feeds,
                    &self.cal_feed_name_input,
                    &self.cal_feed_url_input,
                    self.cal_feed_focus,
                    &self.cal_syncing_feeds,
                    self.cal_status_msg.as_deref(),
                    &self.dict_term_input,
                    &self.dict_hint_input,
                    &self.dict_aliases_input,
                    self.dict_focus_field,
                    &self.license_snapshot,
                    &self.license_key_input,
                    self.license_input_focused,
                    self.license_busy,
                    self.license_error.as_deref().or_else(|| {
                        (self.fade("lic-err-vis") > 0.005)
                            .then_some(self.license_last_error.as_deref())
                            .flatten()
                    }),
                    &self.updater_snapshot,
                    self.create_modal.as_ref().is_none_or(|m| m.closing)
                        && self.speaker_merge_modal.as_ref().is_none_or(|m| m.closing)
                        && self.caret_visible(),
                    vis_ctrl,
                    settings_modal_progress,
                    &self.fades,
                    window,
                ))
            })
            .when_some(self.speaker_merge_modal.as_ref(), |el, modal| {
                let sm_ctrl = if self.overlays.is_keyboard_focus_visible() {
                    self.current_speaker_merge_control()
                } else {
                    None
                };
                el.child(render_speaker_merge_modal(
                    &t,
                    root.clone(),
                    modal,
                    &self.speakers,
                    self.create_modal.as_ref().is_none_or(|m| m.closing) && self.caret_visible(),
                    self.speaker_merge_scrollbar_drag.is_some(),
                    sm_ctrl.as_ref(),
                    &self.fades,
                ))
            })
            // Middle-mouse autoscroll overlay
            .when(self.autoscroll.is_some(), |el| {
                el.child(
                    deferred(
                        div()
                            .id("autoscroll-overlay")
                            .occlude()
                            .absolute()
                            .inset_0()
                            .cursor_ns_resize()
                            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                                this.update_autoscroll_cursor(ev.position, window, cx);
                            }))
                            // ALLOW_LEFT_MOUSE_DOWN(backdrop): cancel middle-mouse autoscroll on left press
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.stop_autoscroll(cx);
                                    cx.stop_propagation();
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(|this, _, _, cx| {
                                    this.stop_autoscroll(cx);
                                    cx.stop_propagation();
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Middle,
                                cx.listener(|this, _, _, cx| {
                                    this.stop_autoscroll(cx);
                                    cx.stop_propagation();
                                }),
                            )
                            .on_mouse_up(
                                MouseButton::Middle,
                                cx.listener(|this, _, _, cx| {
                                    let should_stop = this.autoscroll.as_ref().is_some_and(|st| {
                                        st.dragged || st.started_at.elapsed().as_millis() > 220
                                    });
                                    if should_stop {
                                        this.stop_autoscroll(cx);
                                    }
                                    cx.stop_propagation();
                                }),
                            ),
                    )
                    .with_priority(1150),
                )
            })
            // Sticky bottom-middle recording pill with smooth fade + slide-up/down transition
            .when_some(
                self.sticky_pill_meeting_id.filter(|_| sticky_vis > 0.005),
                |el, rec_id| {
                    let eased = sticky_vis * sticky_vis * (3.0 - 2.0 * sticky_vis);
                    let rec_title = self
                        .meetings
                        .iter()
                        .find(|m| m.id == rec_id)
                        .map(|m| {
                            if m.title.trim().is_empty() {
                                "Untitled meeting".to_string()
                            } else {
                                m.title.clone()
                            }
                        })
                        .unwrap_or_else(|| "Recording".to_string());
                    let pill_fade = self.fade("sticky-rec-pill");
                    let pill_bg = crate::theme::lerp_rgb(t.bg_elevated, t.bg_hover, pill_fade);
                    let pill_border =
                        crate::theme::lerp_rgb(t.border_color, t.border_strong, pill_fade);
                    let stop_fade = self.fade("sticky-rec-stop");
                    let stop_bg = crate::theme::lerp_rgb(pill_bg, t.bg_active, stop_fade);
                    let show_stop_tt = self.toolbar_tooltip_display.as_deref()
                        == Some("sticky-rec-stop")
                        && self.toolbar_tooltip_progress > 0.005;
                    let anim_secs = self.recording_anim_epoch.elapsed().as_secs_f32();

                    const STICKY_CLOSE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" d="m18 6l-6 6m0 0l-6 6m6-6l6 6m-6-6L6 6" />
</svg>"#;

                    el.child(
                        deferred(
                            div()
                                .absolute()
                                .bottom(rem(8.0 + 10.0 * eased))
                                .left_0()
                                .right_0()
                                .opacity(eased)
                                .flex()
                                .justify_center()
                                .child(
                                    div()
                                        .id("sticky-recording-pill")
                                        .occlude()
                                        .h(rem(40.))
                                        .pl(rem(12.))
                                        .pr(rem(3.))
                                        .rounded(rem(12.))
                                        .bg(rgba(pill_bg))
                                        .border_1()
                                        .border_color(rgba(pill_border))
                                        .shadow(vec![gpui::BoxShadow {
                                            color: rgba(with_alpha(
                                                0x000000ff,
                                                if t.is_dark() { 0.16 } else { 0.05 },
                                            ))
                                            .into(),
                                            offset: gpui::Point {
                                                x: px(0.),
                                                y: px(1.),
                                            },
                                            blur_radius: px(3.),
                                            spread_radius: px(0.),
                                            inset: false,
                                        }])
                                        .cursor_pointer()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(rem(9.))
                                        .on_hover(cx.listener(
                                            |this, hovered: &bool, _, cx| {
                                                this.animate_fade(
                                                    "sticky-rec-pill",
                                                    if *hovered { 1.0 } else { 0.0 },
                                                    cx,
                                                );
                                            },
                                        ))
                                        .on_clickable(cx.listener(move |this, _, _, cx| {
                                            this.open_or_focus(TabTarget::Meeting(rec_id), cx);
                                        }))
                                        .child(render_live_waveform(
                                            self.audio_level,
                                            t.success,
                                            t.error,
                                            anim_secs,
                                            self.reduced_motion_enabled(),
                                        ))
                                        .child(
                                            div()
                                                .max_w(rem(180.))
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .font_family(FONT_UI)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_size(rem(12.5))
                                                .text_color(rgba(t.text_primary))
                                                .child(rec_title),
                                        )
                                        .child(
                                            div()
                                                .id("sticky-recording-stop-btn")
                                                .relative()
                                                .w(rem(32.))
                                                .h(rem(32.))
                                                .rounded(rem(9.))
                                                .bg(rgba(stop_bg))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .on_hover(cx.listener(
                                                    |this, hovered: &bool, _, cx| {
                                                        this.animate_fade(
                                                            "sticky-rec-stop",
                                                            if *hovered { 1.0 } else { 0.0 },
                                                            cx,
                                                        );
                                                        if *hovered {
                                                            this.set_toolbar_tooltip_hover(
                                                                Some("sticky-rec-stop"),
                                                                cx,
                                                            );
                                                        } else {
                                                            this.clear_toolbar_tooltip_hover(
                                                                "sticky-rec-stop",
                                                                cx,
                                                            );
                                                        }
                                                    },
                                                ))
                                                .on_clickable(cx.listener(|this, _, _, cx| {
                                                    this.dismiss_toolbar_tooltip(
                                                        "sticky-rec-stop",
                                                        cx,
                                                    );
                                                    this.stop_active_recording(cx);
                                                }))
                                                .child(
                                                    svg()
                                                        .data(STICKY_CLOSE_SVG)
                                                        .w(rem(17.))
                                                        .h(rem(17.))
                                                        .text_color(rgba(crate::theme::lerp_rgb(
                                                            t.text_muted,
                                                            t.text_primary,
                                                            stop_fade,
                                                        ))),
                                                )
                                                .when(show_stop_tt, |tt| {
                                                    tt.child(render_anchored_tooltip(
                                                        "Stop Transcription",
                                                        None,
                                                        self.toolbar_tooltip_progress,
                                                        &t,
                                                    ))
                                                }),
                                        ),
                                ),
                        )
                        .with_priority(980),
                    )
                },
            )
            .when(
                self.license_snapshot.show_initial_prompt || self.fade("lic-init-modal") > 0.005,
                |el| {
                    let init_op = self.fade("lic-init-modal");
                    el.child(super::license_ui::render_initial_license_prompt(
                        &t,
                        root.clone(),
                        &self.license_snapshot,
                        &self.license_key_input,
                        self.license_input_focused,
                        self.caret_visible(),
                        self.license_busy,
                        self.license_error.as_deref().or_else(|| {
                            (self.fade("lic-err-vis") > 0.005)
                                .then_some(self.license_last_error.as_deref())
                                .flatten()
                        }),
                        init_op,
                        &self.fades,
                    ))
                },
            )
            .into_any_element()
    }
}

/// Replace `@speaker[Exact Name]` tokens with plain `Exact Name`.
fn strip_speaker_chips_to_plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(idx) = rest.find("@speaker[") {
        out.push_str(&rest[..idx]);
        let after = &rest[idx + 9..];
        if let Some(end) = after.find(']') {
            out.push_str(&after[..end]);
            rest = &after[end + 1..];
        } else {
            out.push_str("@speaker[");
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Replace trailing ` @{YYYY-MM-DD...}` tags with ` (YYYY-MM-DD...)`.
fn replace_inline_schedule_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(idx) = rest.find("@{") {
        out.push_str(&rest[..idx]);
        let after = &rest[idx + 2..];
        if let Some(end) = after.find('}') {
            let tag = after[..end].trim();
            if !tag.is_empty() {
                out.push('(');
                out.push_str(tag);
                out.push(')');
            }
            rest = &after[end + 1..];
        } else {
            out.push_str("@{");
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Format note/enhanced content as clean standard Markdown (turning Komma-specific
/// `@speaker[...]` and `@event [...]` syntax into clean portable Markdown).
fn clean_markdown_for_copy(md: &str) -> String {
    md.lines()
        .map(|line| {
            let lead_spaces = line.bytes().take_while(|&b| b == b' ').count();
            let indent = &line[..lead_spaces];
            let trimmed = &line[lead_spaces..];
            if let Some(ev_rest) = trimmed.strip_prefix("@event ") {
                let (checked, title, sched, trailing) = crate::events::parse_event_line(ev_rest);
                let title_clean = strip_speaker_chips_to_plain(&title);
                let trailing_clean = strip_speaker_chips_to_plain(&trailing);
                let prefix = match checked {
                    Some(true) => "- [x] ",
                    Some(false) => "- [ ] ",
                    None => "- ",
                };
                let mut row = format!("{indent}{prefix}{title_clean}");
                if let Some(sc) = sched {
                    row.push_str(&format!(" ({})", sc.to_tag_string()));
                }
                if !trailing_clean.trim().is_empty() {
                    row.push(' ');
                    row.push_str(trailing_clean.trim());
                }
                row
            } else {
                let no_spk = strip_speaker_chips_to_plain(line);
                replace_inline_schedule_tags(&no_spk)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Strip Markdown formatting (`#`, `- `, `- [ ] `, `**bold**`, `@speaker[...]`, `@event [...]`)
/// into clean plain raw text.
fn markdown_to_raw_text(md: &str) -> String {
    md.lines()
        .map(|line| {
            let trimmed = line.trim_start();
            let body: String = if let Some(ev_rest) = trimmed.strip_prefix("@event ") {
                let (_checked, title, sched, trailing) = crate::events::parse_event_line(ev_rest);
                let mut s = title;
                if let Some(sc) = sched {
                    s.push_str(&format!(" ({})", sc.to_tag_string()));
                }
                if !trailing.trim().is_empty() {
                    s.push(' ');
                    s.push_str(trailing.trim());
                }
                s
            } else {
                let mut s = trimmed;
                // Strip heading hashes (`# `, `## `, `### `, ...)
                let hashes = s.bytes().take_while(|&b| b == b'#').count();
                if hashes > 0 && hashes <= 6 && s.as_bytes().get(hashes) == Some(&b' ') {
                    s = s[hashes + 1..].trim_start();
                } else if let Some(r) = s
                    .strip_prefix("- [x] ")
                    .or_else(|| s.strip_prefix("- [X] "))
                    .or_else(|| s.strip_prefix("- [ ] "))
                    .or_else(|| s.strip_prefix("[x] "))
                    .or_else(|| s.strip_prefix("[X] "))
                    .or_else(|| s.strip_prefix("[ ] "))
                    .or_else(|| s.strip_prefix("- "))
                    .or_else(|| s.strip_prefix("* "))
                {
                    s = r;
                }
                s.to_string()
            };
            let no_spk = strip_speaker_chips_to_plain(&body);
            let no_sched = replace_inline_schedule_tags(&no_spk);
            no_sched.replace("**", "")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl Drop for RootView {
    fn drop(&mut self) {
        self.flush_pending_saves();
    }
}

/// Coalesce overlapping `refresh_model_readiness` requests so at most one background
/// scan runs at a time, with at most one follow-up rerun queued if another refresh arrives mid-scan.
fn begin_model_readiness_refresh(
    in_flight: &mut bool,
    rerun_queued: &mut bool,
    current_gen: &mut u64,
) -> Option<u64> {
    if *in_flight {
        *rerun_queued = true;
        return None;
    }
    *in_flight = true;
    *rerun_queued = false;
    *current_gen = current_gen.wrapping_add(1);
    Some(*current_gen)
}

/// Complete an active `refresh_model_readiness` scan. Returns `true` iff a follow-up rerun was
/// queued while the scan was in flight and should now be started.
fn finish_model_readiness_refresh(in_flight: &mut bool, rerun_queued: &mut bool) -> bool {
    *in_flight = false;
    let should_rerun = *rerun_queued;
    *rerun_queued = false;
    should_rerun
}

/// Coalesce overlapping `refresh_audio_devices` requests so at most one background
/// enumeration runs at a time, with at most one follow-up rerun queued if another refresh arrives mid-scan.
fn begin_audio_devices_refresh(
    in_flight: &mut bool,
    rerun_queued: &mut bool,
    current_gen: &mut u64,
) -> Option<u64> {
    if *in_flight {
        *rerun_queued = true;
        return None;
    }
    *in_flight = true;
    *rerun_queued = false;
    *current_gen = current_gen.wrapping_add(1);
    Some(*current_gen)
}

/// Complete an active `refresh_audio_devices` enumeration. Returns `true` iff a follow-up rerun was
/// queued while the enumeration was in flight and should now be started.
fn finish_audio_devices_refresh(in_flight: &mut bool, rerun_queued: &mut bool) -> bool {
    *in_flight = false;
    let should_rerun = *rerun_queued;
    *rerun_queued = false;
    should_rerun
}

/// Coalesce overlapping `refresh_os_reduced_motion` probes so at most one background
/// probe runs at a time, with at most one follow-up rerun queued if another refresh arrives mid-probe.
fn begin_os_reduced_motion_refresh(in_flight: &mut bool, rerun_queued: &mut bool) -> bool {
    if *in_flight {
        *rerun_queued = true;
        return false;
    }
    *in_flight = true;
    *rerun_queued = false;
    true
}

/// Complete an active `refresh_os_reduced_motion` probe. Returns `true` iff a follow-up rerun was
/// queued while the probe was in flight and should now be started.
fn finish_os_reduced_motion_refresh(in_flight: &mut bool, rerun_queued: &mut bool) -> bool {
    *in_flight = false;
    let should_rerun = *rerun_queued;
    *rerun_queued = false;
    should_rerun
}

/// Apply an asynchronously enumerated audio devices snapshot into the cache.
/// Returns `true` iff `cx.notify()` should be called (initial load completed or device lists changed).
fn apply_audio_devices_snapshot(
    inputs: &mut Vec<String>,
    outputs: &mut Vec<String>,
    loaded: &mut bool,
    current_gen: u64,
    task_gen: u64,
    refreshed_inputs: Vec<String>,
    refreshed_outputs: Vec<String>,
) -> bool {
    if current_gen != task_gen {
        return false;
    }
    let initial_load = !*loaded;
    let changed = *inputs != refreshed_inputs || *outputs != refreshed_outputs;
    *loaded = true;
    if changed {
        *inputs = refreshed_inputs;
        *outputs = refreshed_outputs;
    }
    initial_load || changed
}

/// Reconcile a target speaker's `sample_count` after moving source speaker WAV files on disk.
/// During merge we provisionally added each source speaker's `sample_count.max(0)`; if moving
/// files on disk actually moved `moved > 0` files, adjust by `(moved as i64) - provisional`.
fn reconcile_merged_sample_count(
    current_sample_count: i64,
    moved_vs_provisional: &[(usize, i64)],
) -> i64 {
    let delta: i64 = moved_vs_provisional
        .iter()
        .map(|&(moved, provisional)| {
            let provisional = provisional.max(0);
            if moved > 0 {
                moved as i64 - provisional
            } else {
                0
            }
        })
        .sum();
    (current_sample_count + delta).max(0)
}

/// Begin an async pending-start action guarded by a boolean flag and generation counter.
/// Returns `None` if an identical action is already pending.
fn try_begin_pending_flag(pending: &mut bool, current_gen: &mut u64) -> Option<u64> {
    if *pending {
        return None;
    }
    *pending = true;
    *current_gen = current_gen.wrapping_add(1);
    Some(*current_gen)
}

/// Validate and clear a boolean pending-start action when its background verification completes.
fn complete_pending_flag(pending: &mut bool, current_gen: u64, task_gen: u64) -> bool {
    if !*pending || current_gen != task_gen {
        return false;
    }
    *pending = false;
    true
}

/// Begin (or supersede) an ID-keyed async pending-start action guarded by a generation counter.
fn begin_pending_id(pending: &mut Option<i64>, current_gen: &mut u64, id: i64) -> u64 {
    *pending = Some(id);
    *current_gen = current_gen.wrapping_add(1);
    *current_gen
}

/// Validate and clear an ID-keyed pending-start action when its background verification completes.
fn complete_pending_id(
    pending: &mut Option<i64>,
    current_gen: u64,
    expected_id: i64,
    task_gen: u64,
) -> bool {
    if *pending != Some(expected_id) || current_gen != task_gen {
        return false;
    }
    *pending = None;
    true
}

/// Apply an asynchronously probed model readiness snapshot into the cache.
/// Returns `true` iff `cx.notify()` should be called (initial load completed or snapshot changed).
fn apply_model_readiness_snapshot(
    cache: &mut HashMap<String, bool>,
    loaded: &mut bool,
    current_gen: u64,
    task_gen: u64,
    refreshed: HashMap<String, bool>,
) -> bool {
    if current_gen != task_gen {
        return false;
    }
    let initial_load = !*loaded;
    let changed = *cache != refreshed;
    *loaded = true;
    if changed {
        *cache = refreshed;
    }
    initial_load || changed
}

/// Apply an asynchronously loaded speaker clips snapshot into the cache.
/// Discards stale results if a popover-triggered load was superseded or the user closed/switched
/// the popover before completion. Returns `true` iff `cx.notify()` should be called.
#[allow(clippy::too_many_arguments)]
fn apply_speaker_clips_snapshot(
    cache: &mut HashMap<i64, Vec<SpeakerSampleFile>>,
    speaker_gens: &HashMap<i64, u64>,
    open_popover_id: Option<i64>,
    current_popover_gen: u64,
    speaker_id: i64,
    task_speaker_gen: u64,
    require_open_popover: bool,
    task_popover_gen: u64,
    speaker_exists: bool,
    refreshed: Vec<SpeakerSampleFile>,
) -> bool {
    if require_open_popover
        && (open_popover_id != Some(speaker_id) || current_popover_gen != task_popover_gen)
    {
        return false;
    }
    if speaker_gens.get(&speaker_id).copied() != Some(task_speaker_gen) {
        return false;
    }
    if !speaker_exists {
        return cache.remove(&speaker_id).is_some();
    }
    match cache.get(&speaker_id) {
        None => {
            cache.insert(speaker_id, refreshed);
            true
        }
        Some(existing) if existing != &refreshed => {
            cache.insert(speaker_id, refreshed);
            true
        }
        Some(_) => false,
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use std::path::PathBuf;

    fn sample_clip(name: &str, duration_secs: f32) -> SpeakerSampleFile {
        SpeakerSampleFile {
            path: PathBuf::from(format!("/tmp/speakers/1/{name}")),
            filename: name.to_string(),
            duration_secs,
            peaks: vec![0.25; 34],
        }
    }

    #[test]
    fn model_readiness_notify_dedup_and_stale_discard() {
        let mut cache = HashMap::new();
        let mut loaded = false;

        // Initial load notifies even when all values are false.
        let mut snap1 = HashMap::new();
        snap1.insert(PARAKEET_V3_ID.to_string(), false);
        assert!(apply_model_readiness_snapshot(
            &mut cache,
            &mut loaded,
            1,
            1,
            snap1.clone()
        ));
        assert!(loaded);
        assert_eq!(cache.get(PARAKEET_V3_ID), Some(&false));

        // Identical subsequent refresh skips notification.
        assert!(!apply_model_readiness_snapshot(
            &mut cache,
            &mut loaded,
            2,
            2,
            snap1.clone()
        ));

        // Stale generation is discarded without mutating cache or notifying.
        let mut stale = HashMap::new();
        stale.insert(PARAKEET_V3_ID.to_string(), true);
        assert!(!apply_model_readiness_snapshot(
            &mut cache, &mut loaded, 3, 2, stale
        ));
        assert_eq!(cache.get(PARAKEET_V3_ID), Some(&false));

        // Fresh generation with changed readiness updates cache and notifies.
        let mut snap2 = HashMap::new();
        snap2.insert(PARAKEET_V3_ID.to_string(), true);
        assert!(apply_model_readiness_snapshot(
            &mut cache, &mut loaded, 3, 3, snap2
        ));
        assert_eq!(cache.get(PARAKEET_V3_ID), Some(&true));
    }

    #[test]
    fn speaker_clips_stale_popover_and_notify_dedup() {
        let mut cache = HashMap::new();
        let mut gens = HashMap::new();
        gens.insert(10, 1);

        let clip_a = vec![sample_clip("sample_1.wav", 2.0)];

        // Popover closed before async load finished -> discarded.
        assert!(!apply_speaker_clips_snapshot(
            &mut cache,
            &gens,
            None,
            2,
            10,
            1,
            true,
            1,
            true,
            clip_a.clone(),
        ));
        assert!(cache.is_empty());

        // User switched to another speaker before async load finished -> discarded.
        assert!(!apply_speaker_clips_snapshot(
            &mut cache,
            &gens,
            Some(20),
            2,
            10,
            1,
            true,
            1,
            true,
            clip_a.clone(),
        ));
        assert!(cache.is_empty());

        // Matching open popover + generation -> initial load inserts and notifies.
        assert!(apply_speaker_clips_snapshot(
            &mut cache,
            &gens,
            Some(10),
            1,
            10,
            1,
            true,
            1,
            true,
            clip_a.clone(),
        ));
        assert_eq!(cache.get(&10), Some(&clip_a));

        // Identical refresh skips notify.
        gens.insert(10, 2);
        assert!(!apply_speaker_clips_snapshot(
            &mut cache,
            &gens,
            Some(10),
            1,
            10,
            2,
            true,
            1,
            true,
            clip_a.clone(),
        ));

        // Changed clip list updates cache and notifies (even when popover is closed for mutation refresh).
        let clip_b = vec![
            sample_clip("sample_1.wav", 2.0),
            sample_clip("sample_2.wav", 3.5),
        ];
        gens.insert(10, 3);
        assert!(apply_speaker_clips_snapshot(
            &mut cache,
            &gens,
            None,
            5,
            10,
            3,
            false,
            5,
            true,
            clip_b.clone(),
        ));
        assert_eq!(cache.get(&10), Some(&clip_b));

        // Deleted speaker cleans up cache entry and notifies.
        gens.insert(10, 4);
        assert!(apply_speaker_clips_snapshot(
            &mut cache,
            &gens,
            None,
            5,
            10,
            4,
            false,
            5,
            false,
            Vec::new(),
        ));
        assert!(!cache.contains_key(&10));
    }

    #[test]
    fn refresh_model_readiness_coalesces_overlapping_calls_into_single_followup() {
        let mut in_flight = false;
        let mut rerun_queued = false;
        let mut current_gen = 0u64;

        // First call (e.g. RootView::new startup) starts immediately.
        assert_eq!(
            begin_model_readiness_refresh(&mut in_flight, &mut rerun_queued, &mut current_gen),
            Some(1)
        );
        assert!(in_flight);
        assert!(!rerun_queued);

        // Overlapping calls (e.g. window activation, opening Models, opening Model Picker)
        // must NOT spawn concurrent scans; they coalesce into one queued follow-up rerun.
        for _ in 0..4 {
            assert_eq!(
                begin_model_readiness_refresh(&mut in_flight, &mut rerun_queued, &mut current_gen),
                None
            );
            assert!(in_flight);
            assert!(rerun_queued);
            assert_eq!(current_gen, 1);
        }

        // Finishing the active scan signals that exactly one follow-up rerun should start.
        assert!(finish_model_readiness_refresh(
            &mut in_flight,
            &mut rerun_queued
        ));
        assert!(!in_flight);
        assert!(!rerun_queued);

        // Start the queued follow-up scan.
        assert_eq!(
            begin_model_readiness_refresh(&mut in_flight, &mut rerun_queued, &mut current_gen),
            Some(2)
        );
        assert!(in_flight);
        assert!(!rerun_queued);

        // Completing the follow-up with no further arrivals schedules no additional scan.
        assert!(!finish_model_readiness_refresh(
            &mut in_flight,
            &mut rerun_queued
        ));
        assert!(!in_flight);
        assert!(!rerun_queued);
    }

    #[test]
    fn refresh_audio_devices_coalesces_overlapping_calls_and_guards_stale_snapshots() {
        let mut in_flight = false;
        let mut rerun_queued = false;
        let mut current_gen = 0u64;
        let mut loaded = false;
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();

        // First call starts immediately with gen 1.
        assert_eq!(
            begin_audio_devices_refresh(&mut in_flight, &mut rerun_queued, &mut current_gen),
            Some(1)
        );
        assert!(in_flight);
        assert!(!rerun_queued);

        // Overlapping calls coalesce into a single queued follow-up without bumping gen.
        for _ in 0..3 {
            assert_eq!(
                begin_audio_devices_refresh(&mut in_flight, &mut rerun_queued, &mut current_gen),
                None
            );
            assert!(in_flight);
            assert!(rerun_queued);
            assert_eq!(current_gen, 1);
        }

        // Stale generation snapshot is rejected without mutating cache or loaded flag.
        assert!(!apply_audio_devices_snapshot(
            &mut inputs,
            &mut outputs,
            &mut loaded,
            current_gen,
            0,
            vec!["Stale Mic".into()],
            vec!["Stale Speaker".into()],
        ));
        assert!(!loaded);
        assert!(inputs.is_empty());
        assert!(outputs.is_empty());

        // Matching initial load notifies even when device lists are empty.
        assert!(apply_audio_devices_snapshot(
            &mut inputs,
            &mut outputs,
            &mut loaded,
            current_gen,
            1,
            Vec::new(),
            Vec::new(),
        ));
        assert!(loaded);

        // Finishing signals exactly one queued follow-up rerun.
        assert!(finish_audio_devices_refresh(
            &mut in_flight,
            &mut rerun_queued
        ));
        assert!(!in_flight);
        assert!(!rerun_queued);

        // Start follow-up scan (gen 2).
        assert_eq!(
            begin_audio_devices_refresh(&mut in_flight, &mut rerun_queued, &mut current_gen),
            Some(2)
        );

        // Identical snapshot after initial load does not trigger redundant notify.
        assert!(!apply_audio_devices_snapshot(
            &mut inputs,
            &mut outputs,
            &mut loaded,
            current_gen,
            2,
            Vec::new(),
            Vec::new(),
        ));
        assert!(!finish_audio_devices_refresh(
            &mut in_flight,
            &mut rerun_queued
        ));

        // Subsequent scan with changed devices updates both lists and returns true.
        let g3 = begin_audio_devices_refresh(&mut in_flight, &mut rerun_queued, &mut current_gen)
            .unwrap();
        assert_eq!(g3, 3);
        assert!(apply_audio_devices_snapshot(
            &mut inputs,
            &mut outputs,
            &mut loaded,
            current_gen,
            g3,
            vec!["USB Mic".into()],
            vec!["Headphones".into()],
        ));
        assert_eq!(inputs, vec!["USB Mic".to_string()]);
        assert_eq!(outputs, vec!["Headphones".to_string()]);
        assert!(!finish_audio_devices_refresh(
            &mut in_flight,
            &mut rerun_queued
        ));
    }

    #[test]
    fn reconcile_merged_sample_count_adjusts_provisional_estimates_accurately() {
        // Target had 2, source provisionally added 3 (total = 5); disk actually moved 5 files -> +2 -> 7.
        assert_eq!(reconcile_merged_sample_count(5, &[(5, 3)]), 7);

        // Disk moved 0 files (e.g. legacy profile without WAVs on disk) -> keep provisional count.
        assert_eq!(reconcile_merged_sample_count(5, &[(0, 3)]), 5);

        // Disk moved fewer files than provisional (moved 1 vs provisional 4) -> -3 -> 2.
        assert_eq!(reconcile_merged_sample_count(5, &[(1, 4)]), 2);

        // Multiple merged sources + concurrent enrollment (+1 happened before reconciliation):
        // current=10, src1 moved 4 (provisional 2 => +2), src2 moved 0 (provisional 3 => 0),
        // src3 moved 1 (provisional 2 => -1) => 10 + 1 = 11.
        assert_eq!(
            reconcile_merged_sample_count(10, &[(4, 2), (0, 3), (1, 2)]),
            11
        );

        // Result never drops below 0 even if counts diverged.
        assert_eq!(reconcile_merged_sample_count(1, &[(1, 5)]), 0);
    }

    #[test]
    fn async_action_guards_prevent_duplicate_and_cancelled_starts() {
        // 1. Boolean pending-start guard (used by start_enhancement):
        let mut enhance_pending = false;
        let mut enhance_gen = 0u64;
        let g1 = try_begin_pending_flag(&mut enhance_pending, &mut enhance_gen)
            .expect("first click begins pending verification");
        assert_eq!(g1, 1);
        // Rapid duplicate click while verification is in flight is ignored.
        assert_eq!(
            try_begin_pending_flag(&mut enhance_pending, &mut enhance_gen),
            None
        );
        // Stale generation cannot complete the pending start.
        assert!(!complete_pending_flag(&mut enhance_pending, enhance_gen, g1 - 1));
        assert!(enhance_pending);
        // Matching generation completes and clears pending flag.
        assert!(complete_pending_flag(&mut enhance_pending, enhance_gen, g1));
        assert!(!enhance_pending);
        // Duplicate completion callback for the same generation is ignored.
        assert!(!complete_pending_flag(&mut enhance_pending, enhance_gen, g1));

        // 2. ID-keyed pending-start guard (used by toggle_recording & start_speaker_enroll):
        let mut rec_pending: Option<i64> = None;
        let mut rec_gen = 0u64;
        let r1 = begin_pending_id(&mut rec_pending, &mut rec_gen, 101);
        assert_eq!(rec_pending, Some(101));

        // Switching to start recording on meeting 202 supersedes meeting 101's pending start.
        let r2 = begin_pending_id(&mut rec_pending, &mut rec_gen, 202);
        assert_ne!(r1, r2);
        assert!(!complete_pending_id(&mut rec_pending, rec_gen, 101, r1));
        assert_eq!(rec_pending, Some(202));

        // Cancelling before verification completes prevents session start when bg task returns.
        rec_pending = None;
        rec_gen = rec_gen.wrapping_add(1);
        assert!(!complete_pending_id(&mut rec_pending, rec_gen, 202, r2));

        // Fresh start after cancel succeeds cleanly.
        let r3 = begin_pending_id(&mut rec_pending, &mut rec_gen, 202);
        assert!(complete_pending_id(&mut rec_pending, rec_gen, 202, r3));
        assert_eq!(rec_pending, None);
    }

    #[test]
    fn cached_reads_match_fs_and_perform_zero_probes_on_repeat() {
        let _guard = crate::models::TEST_ENV_LOCK.lock().unwrap();
        let prev_xdg = std::env::var_os("XDG_DATA_HOME");
        let tmp_root = std::env::temp_dir().join(format!(
            "komma_cache_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&tmp_root).unwrap();
        // SAFETY: serialized by TEST_ENV_LOCK across tests in this crate.
        unsafe {
            std::env::set_var("XDG_DATA_HOME", &tmp_root);
        }

        // 1. Model readiness parity (unverified manifest bytes rejected; user-dropped .gguf for KOMMA_BRIEF_1_7B_ID accepted).
        let parakeet_dir = models::model_dir(PARAKEET_V3_ID);
        std::fs::create_dir_all(&parakeet_dir).unwrap();
        let parakeet_file = parakeet_dir.join(models::files_for_model(PARAKEET_V3_ID)[0].filename);
        std::fs::write(&parakeet_file, b"gguf-bytes").unwrap();

        let brief_dir = models::model_dir(KOMMA_BRIEF_1_7B_ID);
        std::fs::create_dir_all(&brief_dir).unwrap();
        let custom_gguf = brief_dir.join("my-custom-finetune.gguf");
        std::fs::write(&custom_gguf, b"custom-gguf").unwrap();

        let probed = models::probe_all_models_readiness();
        for &id in models::ALL_MODEL_IDS {
            assert_eq!(
                probed.get(id).copied().unwrap_or(false),
                models::is_model_downloaded(id),
                "readiness mismatch for {id}"
            );
        }
        assert_eq!(probed.get(PARAKEET_V3_ID), Some(&false));
        assert_eq!(probed.get(KOMMA_BRIEF_1_7B_ID), Some(&true));
        assert_eq!(probed.get(WESPEAKER_RESNET34_ID), Some(&false));

        let mut readiness_cache = HashMap::new();
        let mut readiness_loaded = false;
        assert!(apply_model_readiness_snapshot(
            &mut readiness_cache,
            &mut readiness_loaded,
            1,
            1,
            probed
        ));

        // 2. Speaker clips parity (exact WAV duration and 34-bar RMS peaks).
        let speaker_id = 42;
        let samples: Vec<f32> = (0..16_000)
            .map(|i| ((i as f32) * 0.05).sin() * 0.5)
            .collect();
        let saved_wav = save_speaker_sample_wav(speaker_id, &samples).expect("save wav");
        let direct_clips = list_speaker_samples(speaker_id);
        assert_eq!(direct_clips.len(), 1);
        assert_eq!(direct_clips[0].peaks.len(), 34);
        assert!((direct_clips[0].duration_secs - 1.0).abs() < 0.01);

        let mut clips_cache = HashMap::new();
        let mut clips_gens = HashMap::new();
        clips_gens.insert(speaker_id, 1);
        assert!(apply_speaker_clips_snapshot(
            &mut clips_cache,
            &clips_gens,
            Some(speaker_id),
            1,
            speaker_id,
            1,
            true,
            1,
            true,
            direct_clips.clone(),
        ));

        // Remove underlying files on disk to prove repeated render-path cache reads perform zero
        // filesystem probes and return the exact cached values until an explicit refresh runs.
        let _ = std::fs::remove_file(&parakeet_file);
        let _ = std::fs::remove_file(&custom_gguf);
        let _ = std::fs::remove_file(&saved_wav);
        assert!(!models::is_model_downloaded(PARAKEET_V3_ID));
        assert!(list_speaker_samples(speaker_id).is_empty());

        for _ in 0..100 {
            assert!(!readiness_cache.get(PARAKEET_V3_ID).copied().unwrap_or(false));
            assert!(readiness_cache.get(KOMMA_BRIEF_1_7B_ID).copied().unwrap_or(false));
            assert_eq!(clips_cache.get(&speaker_id), Some(&direct_clips));
        }

        // After explicit background refresh, caches reflect the updated disk state.
        let refreshed_readiness = models::probe_all_models_readiness();
        assert!(apply_model_readiness_snapshot(
            &mut readiness_cache,
            &mut readiness_loaded,
            2,
            2,
            refreshed_readiness
        ));
        assert!(!readiness_cache.get(PARAKEET_V3_ID).copied().unwrap_or(false));
        assert!(!readiness_cache.get(KOMMA_BRIEF_1_7B_ID).copied().unwrap_or(false));

        clips_gens.insert(speaker_id, 2);
        let refreshed_clips = list_speaker_samples(speaker_id);
        assert!(apply_speaker_clips_snapshot(
            &mut clips_cache,
            &clips_gens,
            Some(speaker_id),
            1,
            speaker_id,
            2,
            false,
            1,
            true,
            refreshed_clips,
        ));
        assert!(clips_cache.get(&speaker_id).unwrap().is_empty());

        // Cleanup env and temp dir.
        unsafe {
            match prev_xdg {
                Some(v) => std::env::set_var("XDG_DATA_HOME", v),
                None => std::env::remove_var("XDG_DATA_HOME"),
            }
        }
        let _ = std::fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn meeting_toolbar_width_cache_hits_and_invalidates_on_key_changes() {
        let cache = RefCell::new(None);
        let calls = Cell::new(0usize);

        let measure = |scale: f32, sf: f32, tpl: &'static str, folder: &str| {
            MeetingToolbarWidthCache::get_or_measure(&cache, scale, sf, tpl, folder, || {
                calls.set(calls.get() + 1);
                (
                    38.0 * scale + sf,
                    (tpl.len() as f32) * 7.0 * scale,
                    64.0 * scale + sf,
                    (folder.len() as f32) * 6.0 * scale,
                )
            })
        };

        // Initial miss computes widths once.
        let w1 = measure(1.0, 2.0, "Enhanced", "Product");
        assert_eq!(calls.get(), 1);

        // Repeated lookups with the same key (e.g. smooth-scroll frames) perform zero measurements.
        for _ in 0..60 {
            let w_hit = measure(1.0, 2.0, "Enhanced", "Product");
            assert_eq!(w_hit, w1);
        }
        assert_eq!(calls.get(), 1);

        // Changing UI scale invalidates and recomputes once.
        let w2 = measure(1.25, 2.0, "Enhanced", "Product");
        assert_eq!(calls.get(), 2);
        assert_ne!(w2, w1);
        assert_eq!(measure(1.25, 2.0, "Enhanced", "Product"), w2);
        assert_eq!(calls.get(), 2);

        // Changing display scale factor (moving monitor / DPI change) invalidates and recomputes once.
        let w3 = measure(1.25, 1.0, "Enhanced", "Product");
        assert_eq!(calls.get(), 3);
        assert_ne!(w3, w2);
        assert_eq!(measure(1.25, 1.0, "Enhanced", "Product"), w3);
        assert_eq!(calls.get(), 3);

        // Changing template name invalidates and recomputes once.
        let w4 = measure(1.25, 1.0, "1:1 Notes", "Product");
        assert_eq!(calls.get(), 4);
        assert_ne!(w4, w3);
        assert_eq!(measure(1.25, 1.0, "1:1 Notes", "Product"), w4);
        assert_eq!(calls.get(), 4);

        // Changing folder label invalidates and recomputes once.
        let w5 = measure(1.25, 1.0, "1:1 Notes", "Engineering");
        assert_eq!(calls.get(), 5);
        assert_ne!(w5, w4);
        assert_eq!(measure(1.25, 1.0, "1:1 Notes", "Engineering"), w5);
        assert_eq!(calls.get(), 5);
    }
}

#[cfg(test)]
mod tests {
    use std::hint::black_box;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    use chrono::NaiveDate;

    use super::*;
    use crate::events::{collect_home_items, collect_scheduled_home_items};
    use crate::shell::calendar_ui::{compute_day_events_height, compute_week_event_presence};
    use crate::shell::pages::{build_home_badge_maps, resolve_home_note_badge};

    fn open_temp_sqlite() -> (rusqlite::Connection, std::path::PathBuf) {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "komma_root_test_{}_{}.db",
            std::process::id(),
            id
        ));
        let _ = std::fs::remove_file(&path);
        let conn = rusqlite::Connection::open(&path).expect("open temp sqlite db");
        conn.execute_batch(
            "CREATE TABLE meetings (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                title TEXT NOT NULL,
                raw_notes TEXT NOT NULL DEFAULT ''
            );
            INSERT INTO meetings (id, title, raw_notes) VALUES (1, 'Initial', '');",
        )
        .expect("init test schema");
        (conn, path)
    }

    #[test]
    fn cursor_movement_skips_to_markdown_while_mutating_keys_snapshot() {
        let mut doc = NoteDoc::from_markdown("First line of notes\nSecond line of notes");
        let mut serialize_calls = 0usize;

        for key in ["left", "right", "up", "down", "home", "end"] {
            let (prev, changed, clear_slash) =
                apply_note_key(&mut doc, key, None, false, |d| {
                    serialize_calls += 1;
                    d.to_markdown()
                });
            assert!(prev.is_none(), "cursor key `{key}` should not snapshot");
            assert!(!changed, "cursor key `{key}` should not report changed");
            assert!(!clear_slash);
        }
        assert_eq!(
            serialize_calls, 0,
            "cursor movement keys must not invoke to_markdown()"
        );

        // Non-printable control key also skips serialization
        let (prev, changed, _) = apply_note_key(&mut doc, "escape", Some("\u{1b}"), false, |d| {
            serialize_calls += 1;
            d.to_markdown()
        });
        assert!(prev.is_none());
        assert!(!changed);
        assert_eq!(serialize_calls, 0);

        // Mutating keys invoke to_markdown() once before editing
        let (prev, changed, _) = apply_note_key(&mut doc, "a", Some("a"), false, |d| {
            serialize_calls += 1;
            d.to_markdown()
        });
        assert!(prev.is_some());
        assert!(changed);
        assert_eq!(serialize_calls, 1);

        let (prev, changed, clear_slash) =
            apply_note_key(&mut doc, "space", Some(" "), false, |d| {
                serialize_calls += 1;
                d.to_markdown()
            });
        assert!(prev.is_some());
        assert!(changed);
        assert!(clear_slash);
        assert_eq!(serialize_calls, 2);
    }

    #[test]
    fn push_undo_evicts_oldest_entries_past_cap() {
        let mut stack = VecDeque::new();
        for i in 0..(MAX_UNDO_HISTORY + 25) {
            push_undo_capped(&mut stack, format!("snap-{i}"), MAX_UNDO_HISTORY);
        }

        assert_eq!(stack.len(), MAX_UNDO_HISTORY);
        assert_eq!(stack.front().map(String::as_str), Some("snap-25"));
        assert_eq!(
            stack.back().map(String::as_str),
            Some(format!("snap-{}", MAX_UNDO_HISTORY + 24).as_str())
        );

        // LIFO undo order is preserved
        assert_eq!(
            stack.pop_back().as_deref(),
            Some(format!("snap-{}", MAX_UNDO_HISTORY + 24).as_str())
        );
        assert_eq!(
            stack.pop_back().as_deref(),
            Some(format!("snap-{}", MAX_UNDO_HISTORY + 23).as_str())
        );
    }

    #[test]
    fn rapid_note_and_title_edits_coalesce_into_single_sqlite_write() {
        let (conn, path) = open_temp_sqlite();
        let mut pending = PendingSaveState::default();
        let mut doc = NoteDoc::from_markdown("");
        let mut title = String::new();
        let mut note_updates = 0usize;
        let mut title_updates = 0usize;

        let mut epochs = Vec::new();
        for ch in "Meeting notes body".chars() {
            let s = ch.to_string();
            let (_, changed, _) = apply_note_key(&mut doc, &s, Some(&s), false, |d| d.to_markdown());
            assert!(changed);
            epochs.push(pending.mark_notes_dirty(1));
        }
        for ch in "Quarterly Sync".chars() {
            title.push(ch);
            epochs.push(pending.mark_title_dirty(1));
        }

        // All earlier debounce timer epochs are ignored
        let last_epoch = *epochs.last().unwrap();
        for &ep in &epochs[..epochs.len() - 1] {
            assert!(
                pending.take_if_epoch(ep).is_none(),
                "stale epoch {ep} must not flush"
            );
        }
        assert_eq!(note_updates, 0);
        assert_eq!(title_updates, 0);

        // Only the latest epoch flushes both dirty notes and dirty title once
        let (notes_mid, title_mid) = pending
            .take_if_epoch(last_epoch)
            .expect("latest epoch should flush");
        if let Some(mid) = notes_mid {
            let md = doc.to_markdown();
            conn.execute(
                "UPDATE meetings SET raw_notes = ?1 WHERE id = ?2",
                rusqlite::params![md, mid],
            )
            .unwrap();
            note_updates += 1;
        }
        if let Some(mid) = title_mid {
            conn.execute(
                "UPDATE meetings SET title = ?1 WHERE id = ?2",
                rusqlite::params![title, mid],
            )
            .unwrap();
            title_updates += 1;
        }

        assert_eq!(note_updates, 1);
        assert_eq!(title_updates, 1);

        let (db_title, db_notes): (String, String) = conn
            .query_row(
                "SELECT title, raw_notes FROM meetings WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(db_title, "Quarterly Sync");
        assert_eq!(db_notes, "Meeting notes body");

        drop(conn);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn meeting_switch_flushes_immediately_and_delete_clears_pending() {
        let (conn, path) = open_temp_sqlite();
        let mut pending = PendingSaveState::default();
        let mut doc = NoteDoc::from_markdown("Draft");
        let epoch = pending.mark_notes_dirty(1);
        let _ = pending.mark_title_dirty(1);
        doc.insert_str(" updated");

        // Immediate lifecycle flush (e.g. meeting switch / tab close / quit)
        let (notes_mid, title_mid) = pending.take_all();
        assert_eq!(notes_mid, Some(1));
        assert_eq!(title_mid, Some(1));
        conn.execute(
            "UPDATE meetings SET raw_notes = ?1 WHERE id = ?2",
            rusqlite::params![doc.to_markdown(), 1],
        )
        .unwrap();

        // Any previously scheduled timer epoch is now invalidated
        assert!(pending.take_if_epoch(epoch).is_none());

        // Deleting a meeting clears pending dirty flags so a stale timer cannot write
        let delete_epoch = pending.mark_notes_dirty(1);
        let _ = pending.mark_title_dirty(1);
        assert!(pending.has_pending_for(1));
        pending.clear_for(1);
        assert!(!pending.has_pending_for(1));
        assert!(pending.take_if_epoch(delete_epoch).is_none());
        assert_eq!(pending.take_all(), (None, None));

        drop(conn);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn bench_100_keystroke_burst_before_and_after() {
        // Build a realistic multi-kilobyte (~12 KB) meeting note
        let mut seed = String::new();
        for i in 0..120 {
            seed.push_str(&format!(
                "- Discussion item {i}: reviewed architecture, milestones, and follow-up action items for Q4 rollout.\n"
            ));
        }
        assert!(seed.len() > 10_000, "seed note should be multi-kilobyte");

        // BEFORE: 2x to_markdown() + synchronous SQLite UPDATE per keystroke + unbounded Vec
        let (conn_before, path_before) = open_temp_sqlite();
        let mut doc_before = NoteDoc::from_markdown(&seed);
        let mut undo_before: Vec<String> = Vec::new();
        let mut updates_before = 0usize;
        let t0 = Instant::now();
        for i in 0..100 {
            let prev = doc_before.to_markdown();
            let ch = if i % 10 == 0 { " " } else { "x" };
            let changed = doc_before.insert_str(ch);
            if changed {
                undo_before.push(prev);
                let md = doc_before.to_markdown();
                conn_before
                    .execute(
                        "UPDATE meetings SET raw_notes = ?1 WHERE id = ?2",
                        rusqlite::params![md, 1],
                    )
                    .unwrap();
                updates_before += 1;
            }
        }
        let before_elapsed = t0.elapsed();

        // AFTER: 1x to_markdown() on mutating key + bounded VecDeque + debounced single flush
        let (conn_after, path_after) = open_temp_sqlite();
        let mut doc_after = NoteDoc::from_markdown(&seed);
        let mut undo_after: VecDeque<String> = VecDeque::new();
        let mut pending = PendingSaveState::default();
        let mut updates_after = 0usize;
        let mut last_epoch = 0u64;
        let t1 = Instant::now();
        for i in 0..100 {
            let key = if i % 10 == 0 { "space" } else { "x" };
            let key_char = if i % 10 == 0 { Some(" ") } else { Some("x") };
            let (prev, changed, _) =
                apply_note_key(&mut doc_after, key, key_char, false, |d| d.to_markdown());
            if changed {
                if let Some(prev) = prev {
                    push_undo_capped(&mut undo_after, prev, MAX_UNDO_HISTORY);
                }
                last_epoch = pending.mark_notes_dirty(1);
            }
        }
        let after_keydown_elapsed = t1.elapsed();
        if let Some((Some(mid), _)) = pending.take_if_epoch(last_epoch) {
            let md = doc_after.to_markdown();
            conn_after
                .execute(
                    "UPDATE meetings SET raw_notes = ?1 WHERE id = ?2",
                    rusqlite::params![md, mid],
                )
                .unwrap();
            updates_after += 1;
        }
        let after_total_elapsed = t1.elapsed();

        eprintln!(
            "[bench_100_keystroke_burst] note_bytes={} | BEFORE: {:?} ({} SQLite UPDATEs) | AFTER keydown-only: {:?}, with debounced flush: {:?} ({} SQLite UPDATE)",
            seed.len(),
            before_elapsed,
            updates_before,
            after_keydown_elapsed,
            after_total_elapsed,
            updates_after
        );

        assert_eq!(updates_before, 100);
        assert_eq!(updates_after, 1);
        assert_eq!(doc_before.to_markdown(), doc_after.to_markdown());
        assert!(
            after_total_elapsed < before_elapsed,
            "debounced path ({after_total_elapsed:?}) should be faster than synchronous per-keystroke SQLite writes ({before_elapsed:?})"
        );

        drop(conn_before);
        drop(conn_after);
        let _ = std::fs::remove_file(&path_before);
        let _ = std::fs::remove_file(&path_after);
    }

    #[test]
    fn non_home_frames_and_event_modal_do_not_trigger_home_event_refresh() {
        // Non-Home frames never refresh home_scheduled_cache, even if dirty.
        assert!(!RootView::should_refresh_home_events(false, false));
        assert!(!RootView::should_refresh_home_events(false, true));
        // Clean Home frames do not refresh.
        assert!(!RootView::should_refresh_home_events(true, false));
        // Dirty Home frames refresh once.
        assert!(RootView::should_refresh_home_events(true, true));
    }

    #[test]
    fn regression_render_does_not_dirty_on_non_home_or_collect_undated_todos() {
        let src = include_str!("root.rs");
        let render_start = src
            .find("impl Render for RootView")
            .expect("impl Render for RootView must exist");
        let tests_start = src[render_start..]
            .find("#[cfg(test)]")
            .map(|offset| render_start + offset)
            .unwrap_or(src.len());
        let render_body = &src[render_start..tests_start];
        let on_home_block_start = render_body
            .find("if !on_home {")
            .expect("if !on_home block must exist in RootView::render");
        let on_home_block_end = render_body[on_home_block_start..]
            .find("if Self::should_refresh_home_events")
            .expect("should_refresh_home_events check must exist in RootView::render");
        let non_home_block =
            &render_body[on_home_block_start..on_home_block_start + on_home_block_end];

        assert!(
            !non_home_block.contains("home_events_dirty = true")
                && !non_home_block.contains("mark_home_events_dirty"),
            "Regression: !on_home must not unconditionally dirty home_events_dirty"
        );
        assert!(
            !render_body.contains("on_home || self.event_modal.is_some()"),
            "Regression: event_modal.is_some() must not trigger Home event collection on non-Home tabs"
        );
        assert!(
            !render_body.contains("collect_home_items("),
            "Regression: RootView::render must use collect_scheduled_home_items instead of collect_home_items"
        );
        assert!(
            !render_body.contains("let items: Vec<MeetingRecord>"),
            "Regression: Space and Folder views must borrow Vec<&MeetingRecord> without cloning"
        );
    }

    #[test]
    fn enhancement_tick_notify_predicate_gates_off_view_redraws() {
        // Active meeting on Enhanced view always notifies (for streaming tokens and shimmer).
        assert!(RootView::should_notify_enhancement_tick(
            true,
            NoteViewMode::Enhanced,
            false
        ));
        // Active meeting on MyNotes or Transcript does not notify mid-stream.
        assert!(!RootView::should_notify_enhancement_tick(
            true,
            NoteViewMode::MyNotes,
            false
        ));
        assert!(!RootView::should_notify_enhancement_tick(
            true,
            NoteViewMode::Transcript,
            false
        ));
        // Non-active meeting (Home, Space, Folder, or another meeting) does not notify mid-stream.
        assert!(!RootView::should_notify_enhancement_tick(
            false,
            NoteViewMode::Enhanced,
            false
        ));
        assert!(!RootView::should_notify_enhancement_tick(
            false,
            NoteViewMode::MyNotes,
            false
        ));
        assert!(!RootView::should_notify_enhancement_tick(
            false,
            NoteViewMode::Transcript,
            false
        ));
        // Settled states (Finished / Error) always notify regardless of active view.
        for is_active in [false, true] {
            for mode in [
                NoteViewMode::MyNotes,
                NoteViewMode::Enhanced,
                NoteViewMode::Transcript,
            ] {
                assert!(RootView::should_notify_enhancement_tick(
                    is_active, mode, true
                ));
            }
        }
    }

    #[test]
    fn speaker_brief_tick_notify_predicate_gates_off_view_redraws() {
        let target = TabTarget::Speaker(42);
        let other_speaker = TabTarget::Speaker(99);
        let speakers_list = TabTarget::Speakers;
        let home = TabTarget::Home;

        // Active target speaker page notifies mid-stream.
        assert!(RootView::should_notify_speaker_brief_tick(
            Some(&target),
            42,
            false
        ));
        // Unrelated pages (another speaker, Speakers list, Home, or None) do not notify mid-stream.
        assert!(!RootView::should_notify_speaker_brief_tick(
            Some(&other_speaker),
            42,
            false
        ));
        assert!(!RootView::should_notify_speaker_brief_tick(
            Some(&speakers_list),
            42,
            false
        ));
        assert!(!RootView::should_notify_speaker_brief_tick(
            Some(&home),
            42,
            false
        ));
        assert!(!RootView::should_notify_speaker_brief_tick(None, 42, false));

        // Settled states (Finished / Error) always notify regardless of active page.
        for page in [
            None,
            Some(&home),
            Some(&speakers_list),
            Some(&other_speaker),
            Some(&target),
        ] {
            assert!(RootView::should_notify_speaker_brief_tick(page, 42, true));
        }
    }

    #[test]
    fn speaker_brief_pending_id_guards_reject_stale_and_cancelled_starts() {
        let mut pending: Option<i64> = None;
        let mut start_gen = 0u64;

        // Rapid repeat click on the same speaker supersedes the earlier verification.
        let g1 = begin_pending_id(&mut pending, &mut start_gen, 10);
        let g2 = begin_pending_id(&mut pending, &mut start_gen, 10);
        assert_ne!(g1, g2);
        assert!(!complete_pending_id(&mut pending, start_gen, 10, g1));
        assert_eq!(pending, Some(10));

        // Switching to another speaker supersedes the pending speaker.
        let g3 = begin_pending_id(&mut pending, &mut start_gen, 20);
        assert!(!complete_pending_id(&mut pending, start_gen, 10, g2));
        assert_eq!(pending, Some(20));

        // Cancellation or speaker deletion clears pending and bumps generation,
        // dropping any in-flight verification completion.
        pending = None;
        start_gen = start_gen.wrapping_add(1);
        assert!(!complete_pending_id(&mut pending, start_gen, 20, g3));

        // Fresh refresh after cancellation succeeds cleanly and clears pending.
        let g4 = begin_pending_id(&mut pending, &mut start_gen, 20);
        assert!(complete_pending_id(&mut pending, start_gen, 20, g4));
        assert_eq!(pending, None);
        // Duplicate completion for the same generation is rejected.
        assert!(!complete_pending_id(&mut pending, start_gen, 20, g4));
    }

    #[test]
    fn regression_speaker_brief_offloads_model_check_and_gates_polling_redraws() {
        let src = include_str!("root.rs");
        let refresh_start = src
            .find("pub fn refresh_speaker_brief(")
            .expect("refresh_speaker_brief must exist");
        let begin_start = src[refresh_start..]
            .find("fn begin_speaker_brief_session(")
            .map(|offset| refresh_start + offset)
            .expect("begin_speaker_brief_session must follow refresh_speaker_brief");
        let next_fn_start = src[begin_start..]
            .find("pub fn open_speaker_from_chip(")
            .map(|offset| begin_start + offset)
            .expect("open_speaker_from_chip must follow begin_speaker_brief_session");

        let refresh_body = &src[refresh_start..begin_start];
        assert!(
            refresh_body.contains("background_executor()"),
            "Regression: refresh_speaker_brief must offload model checks to background_executor()"
        );
        assert!(
            refresh_body.contains("begin_pending_id(")
                && refresh_body.contains("complete_pending_id("),
            "Regression: refresh_speaker_brief must guard background verification with begin_pending_id/complete_pending_id"
        );
        assert!(
            refresh_body.contains("root.model_readiness"),
            "Regression: refresh_speaker_brief must update model_readiness cache from background check"
        );

        let bg_spawn_idx = refresh_body
            .find("background_executor()")
            .expect("background_executor() call must exist");
        let before_bg = &refresh_body[..bg_spawn_idx];
        assert!(
            !before_bg.contains("models::is_model_downloaded")
                && !before_bg.contains("models::llm_gguf_path"),
            "Regression: refresh_speaker_brief must not run synchronous model checks before spawning on background_executor()"
        );

        let begin_body = &src[begin_start..next_fn_start];
        assert!(
            begin_body.contains("Self::should_notify_speaker_brief_tick("),
            "Regression: begin_speaker_brief_session must gate cx.notify() via should_notify_speaker_brief_tick"
        );
        assert!(
            begin_body.contains("(!root.reduced_motion_enabled() || state_changed || finished)"),
            "Regression: begin_speaker_brief_session must gate 32 ms polling redraws under reduced motion"
        );
    }

    #[test]
    fn regression_streaming_tokens_do_not_dirty_home_events_or_notify_off_view() {
        let src = include_str!("root.rs");
        let fn_start = src
            .find("fn begin_enhancement_session(")
            .expect("begin_enhancement_session must exist");
        let fn_end = src[fn_start..]
            .find("pub fn stop_active_recording(")
            .map(|offset| fn_start + offset)
            .expect("stop_active_recording must follow begin_enhancement_session");
        let fn_body = &src[fn_start..fn_end];

        let token_start = fn_body
            .find("EnhanceEvent::Token(")
            .expect("EnhanceEvent::Token arm must exist");
        let finished_start = fn_body[token_start..]
            .find("EnhanceEvent::Finished(")
            .map(|offset| token_start + offset)
            .expect("EnhanceEvent::Finished arm must follow Token arm");
        let token_arm = &fn_body[token_start..finished_start];
        assert!(
            !token_arm.contains("mark_home_events_dirty"),
            "Regression: EnhanceEvent::Token must not call mark_home_events_dirty()"
        );

        let error_start = fn_body[finished_start..]
            .find("EnhanceEvent::Error(")
            .map(|offset| finished_start + offset)
            .expect("EnhanceEvent::Error arm must exist");
        let error_arm = &fn_body[error_start..];
        assert!(
            error_arm.contains("mark_home_events_dirty"),
            "Regression: EnhanceEvent::Error must call mark_home_events_dirty() when partial notes exist"
        );

        assert!(
            !fn_body.contains("had_events"),
            "Regression: begin_enhancement_session must not trigger cx.notify() via had_events"
        );
        assert!(
            fn_body.contains("Self::should_notify_enhancement_tick("),
            "Regression: begin_enhancement_session must gate cx.notify() via should_notify_enhancement_tick"
        );
        assert!(
            fn_body.contains("&& preview_dirty\n                            && is_viewing_enhanced"),
            "Regression: streaming preview rebuild must be gated on is_viewing_enhanced"
        );
    }

    #[test]
    fn streaming_background_tokens_avoid_collection_cache_recomputes_and_home_dirtying() {
        use crate::shell::pages::{CollectionCacheKey, CollectionDisplayCache};

        let mut meetings: Vec<MeetingRecord> = (1..=64)
            .map(|i| MeetingRecord {
                id: i,
                space_id: 1,
                folder_id: None,
                title: format!("Meeting {i}"),
                created_at: 1_766_500_000 - i * 3600,
                participants: "Alice".to_string(),
                participant_count: 1,
                raw_notes: if i == 1 {
                    String::new()
                } else {
                    format!("Raw notes for meeting {i}")
                },
                enhanced_notes: if i == 1 {
                    String::new()
                } else {
                    format!("## Summary\nNotes for meeting {i}")
                },
                template_id: String::new(),
                restricted_speaker_ids: Vec::new(),
                expected_speakers: None,
                speaker_names: if i == 1 {
                    Vec::new()
                } else {
                    vec!["Alice".to_string()]
                },
                first_transcript_text: "Hello team.".to_string(),
            })
            .collect();

        let today = NaiveDate::from_ymd_opt(2026, 12, 23).unwrap();
        let mut cache = CollectionDisplayCache::new();
        let mut meetings_rev: u64 = 1;
        let mut home_events_dirty = false;

        // Prime cache on Home before streaming tokens arrive (after session start cleared enhanced_notes).
        {
            let refs: Vec<&MeetingRecord> = meetings.iter().collect();
            cache.ensure_fresh(CollectionCacheKey::Home, &refs, meetings_rev, today);
        }
        let initial_recomputes = cache.entry_recomputes;
        let initial_rebuilds = cache.layout_rebuilds;

        // Simulate 50 background streaming token ticks while viewing Home / Space / Folder.
        for tick in 0..50 {
            meetings[0]
                .enhanced_notes
                .push_str(&format!("token-{tick} "));
            // Per-token streaming must NOT dirty home events or bump meetings_rev.
            assert!(!RootView::should_notify_enhancement_tick(
                false,
                NoteViewMode::Enhanced,
                false
            ));
            let refs: Vec<&MeetingRecord> = meetings.iter().collect();
            cache.ensure_fresh(CollectionCacheKey::Home, &refs, meetings_rev, today);
        }

        assert!(!home_events_dirty);
        assert_eq!(
            cache.entry_recomputes, initial_recomputes,
            "streaming tokens must not trigger CollectionDisplayCache entry recomputes"
        );
        assert_eq!(
            cache.layout_rebuilds, initial_rebuilds,
            "streaming tokens must not trigger CollectionDisplayCache layout rebuilds"
        );

        // On settlement (Finished / Cancel / Error with partial text), mark_home_events_dirty bumps rev once.
        meetings[0].enhanced_notes = "Final enhanced notes\n- Action item".to_string();
        home_events_dirty = true;
        meetings_rev = meetings_rev.wrapping_add(1);
        assert!(RootView::should_notify_enhancement_tick(
            false,
            NoteViewMode::Enhanced,
            true
        ));
        assert!(RootView::should_refresh_home_events(true, home_events_dirty));

        {
            let refs: Vec<&MeetingRecord> = meetings.iter().collect();
            cache.ensure_fresh(CollectionCacheKey::Home, &refs, meetings_rev, today);
        }
        assert_eq!(cache.entry_recomputes, initial_recomputes + 1);
        assert_eq!(cache.layout_rebuilds, initial_rebuilds + 1);
        assert!(
            cache
                .entry(1)
                .is_some_and(|e| e.subtitle.contains("Final enhanced notes"))
        );
    }

    #[test]
    fn benchmark_500_note_render_prep() {
        let spaces: Vec<SpaceRecord> = (1..=10)
            .map(|i| SpaceRecord {
                id: i,
                name: format!("Space {i}"),
                icon: "briefcase".to_string(),
                color: (i % 6) as u32,
                description: String::new(),
                default_template: String::new(),
            })
            .collect();
        let folders: Vec<FolderRecord> = (1..=40)
            .map(|i| FolderRecord {
                id: i,
                space_id: ((i - 1) % 10) + 1,
                name: format!("Folder {i}"),
                icon: "folder".to_string(),
                color: (i % 6) as u32,
                description: String::new(),
                default_template: String::new(),
            })
            .collect();
        let long_body = "Discussion notes about roadmap milestones, customer interviews, and architecture trade-offs. ".repeat(24);
        let meetings: Vec<MeetingRecord> = (1..=500)
            .map(|i| {
                let day = 1 + (i % 28);
                let raw = format!(
                    "{long_body}\n@event [2026-12-{day:02} 10:00-11:00] Sync {i}\n- [ ] Action item A for {i}\n- [ ] Action item B for {i} @{{2026-12-{day:02}}}\n"
                );
                let enh = format!(
                    "## Summary\n{long_body}\n- @event [2026-12-{day:02} 10:00-11:00] Sync {i}\n- [ ] Follow-up {i}\n"
                );
                MeetingRecord {
                    id: i,
                    space_id: ((i - 1) % 10) + 1,
                    folder_id: if i % 4 == 0 {
                        None
                    } else {
                        Some(((i - 1) % 40) + 1)
                    },
                    title: format!("Meeting Note {i}"),
                    created_at: 1_766_500_000 - i * 3600,
                    participants: "Alice, Bob".to_string(),
                    participant_count: 2,
                    raw_notes: raw,
                    enhanced_notes: enh,
                    template_id: String::new(),
                    restricted_speaker_ids: Vec::new(),
                    expected_speakers: None,
                    speaker_names: vec!["Alice".to_string(), "Bob".to_string()],
                    first_transcript_text: "Opening remarks from the team.".to_string(),
                }
            })
            .collect();
        let standalone: Vec<StandaloneEventRecord> = (1..=50)
            .map(|i| StandaloneEventRecord {
                id: i,
                title: format!("Standalone {i}"),
                schedule_tag: format!("2026-12-{:02} 09:00", 1 + (i % 28)),
                checkable: i % 3 == 0,
                checked: false,
                created_at: 1_766_500_000,
            })
            .collect();

        let selected_date = NaiveDate::from_ymd_opt(2026, 12, 23).unwrap();
        let week_start = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
        let t = Theme::light();
        let iters: usize = if cfg!(debug_assertions) { 5 } else { 50 };

        // 1. Event collection: old collect_home_items vs new collect_scheduled_home_items
        let t0 = Instant::now();
        for _ in 0..iters {
            let (sched, _todos) = collect_home_items(&meetings, &standalone, &spaces, &folders);
            black_box(sched.len());
        }
        let old_collect = t0.elapsed() / iters as u32;

        let t0 = Instant::now();
        let mut cached_scheduled = Vec::new();
        for _ in 0..iters {
            cached_scheduled =
                collect_scheduled_home_items(&meetings, &standalone, &spaces, &folders);
            black_box(cached_scheduled.len());
        }
        let new_collect = t0.elapsed() / iters as u32;

        // 2. Home frame render-prep (badges + day_events + height + week strip)
        let t0 = Instant::now();
        for _ in 0..iters {
            let mut badges = 0usize;
            for m in &meetings {
                let b = if let Some(fl) = m
                    .folder_id
                    .and_then(|fid| folders.iter().find(|f| f.id == fid))
                {
                    Some((icon_by_name(&fl.icon), t.tag_color(fl.color).fg))
                } else if let Some(sp) = spaces.iter().find(|s| s.id == m.space_id) {
                    Some((icon_by_name(&sp.icon), t.tag_color(sp.color).fg))
                } else {
                    None
                };
                if b.is_some() {
                    badges += 1;
                }
            }
            let day_events: Vec<&HomeEventItem> = cached_scheduled
                .iter()
                .filter(|e| e.schedule.as_ref().is_some_and(|s| s.occurs_on(selected_date)))
                .collect();
            let h = compute_home_events_height(selected_date, &cached_scheduled);
            let mut week_hits = 0usize;
            for offset in 0..7 {
                let d = week_start + chrono::Duration::days(offset);
                if cached_scheduled
                    .iter()
                    .any(|e| e.schedule.as_ref().is_some_and(|s| s.occurs_on(d)))
                {
                    week_hits += 1;
                }
            }
            black_box((badges, day_events.len(), h, week_hits));
        }
        let old_home_prep = t0.elapsed() / iters as u32;

        let t0 = Instant::now();
        for _ in 0..iters {
            let (folder_badges, space_badges) = build_home_badge_maps(&t, &folders, &spaces);
            let mut badges = 0usize;
            for m in &meetings {
                if resolve_home_note_badge(m, &folder_badges, &space_badges).is_some() {
                    badges += 1;
                }
            }
            let day_events: Vec<&HomeEventItem> = cached_scheduled
                .iter()
                .filter(|e| e.schedule.as_ref().is_some_and(|s| s.occurs_on(selected_date)))
                .collect();
            let h = compute_day_events_height(&day_events);
            let presence = compute_week_event_presence(week_start, &cached_scheduled);
            let week_hits = presence.into_iter().filter(|&b| b).count();
            black_box((badges, day_events.len(), h, week_hits));
        }
        let new_home_prep = t0.elapsed() / iters as u32;

        // 3. Space / Folder / Meeting view prep: owned clone vs borrowed references
        let t0 = Instant::now();
        for _ in 0..iters {
            let sp_items: Vec<MeetingRecord> = meetings
                .iter()
                .filter(|m| m.space_id == 1)
                .cloned()
                .collect();
            let fl_items: Vec<MeetingRecord> = meetings
                .iter()
                .filter(|m| m.folder_id == Some(1))
                .cloned()
                .collect();
            let active = meetings.iter().find(|m| m.id == 250).cloned();
            black_box((sp_items.len(), fl_items.len(), active.is_some()));
        }
        let old_views_prep = t0.elapsed() / iters as u32;

        let t0 = Instant::now();
        for _ in 0..iters {
            let sp_items: Vec<&MeetingRecord> =
                meetings.iter().filter(|m| m.space_id == 1).collect();
            let fl_items: Vec<&MeetingRecord> =
                meetings.iter().filter(|m| m.folder_id == Some(1)).collect();
            let active = meetings.iter().find(|m| m.id == 250);
            black_box((sp_items.len(), fl_items.len(), active.is_some()));
        }
        let new_views_prep = t0.elapsed() / iters as u32;

        eprintln!(
            "[500-note benchmark ({iters} iters)]\n  collect_events:  before={old_collect:?} -> after={new_collect:?}\n  home_frame_prep: before={old_home_prep:?} -> after={new_home_prep:?}\n  views_prep:      before={old_views_prep:?} -> after={new_views_prep:?}"
        );
        assert!(!cached_scheduled.is_empty());
    }

    fn test_speaker_merge_modal(target: SpeakerMergeTarget) -> SpeakerMergeModalState {
        SpeakerMergeModalState {
            selected_desktop_ids: vec![1],
            skipped_mic_count: 0,
            groups: Vec::new(),
            target,
            scope: SpeakerMergeScope::SelectedOnly,
            new_speaker_name: TextFieldState::default(),
            new_speaker_color_idx: 0,
            list_scroll: ScrollHandle::new(),
            scope_measured_h: Rc::new(Cell::new(0.0)),
            merge_opt_measured_h: Rc::new(Cell::new(0.0)),
            progress: 1.0,
            closing: false,
        }
    }

    #[test]
    fn has_active_caret_gates_sidebar_modals_and_focus_targets() {
        gpui_platform::headless().run(|cx| {
            let store = Store::open_in_memory();
            let view = cx.new(|cx| RootView::new(cx, store));

            view.update(cx, |root, _cx| {
                let mid = root.meetings[0].id;
                root.tabs = vec![NoteTab {
                    meeting_id: mid,
                    title: "Test meeting".into(),
                    pinned: false,
                }];
                root.active_tab = 0;
                root.active_page = None;
                root.active_meeting_id = Some(mid);
                root.view_mode = NoteViewMode::MyNotes;
                root.focus_target = FocusTarget::Notes;

                // Window inactive or root unfocused -> never active
                assert!(!root.has_active_caret_for_focus(false, true));
                assert!(!root.has_active_caret_for_focus(true, false));
                assert!(!root.has_active_caret_for_focus(false, false));

                // Meeting tab + FocusTarget states
                assert!(root.has_active_caret_for_focus(true, true));

                root.view_mode = NoteViewMode::Enhanced;
                assert!(!root.has_active_caret_for_focus(true, true));
                root.view_mode = NoteViewMode::Transcript;
                assert!(!root.has_active_caret_for_focus(true, true));
                root.view_mode = NoteViewMode::MyNotes;

                root.focus_target = FocusTarget::Title;
                root.title_anchor = None;
                root.title_cursor = 0;
                assert!(root.has_active_caret_for_focus(true, true));
                root.title_anchor = Some(0);
                root.title_cursor = 4;
                assert!(!root.has_active_caret_for_focus(true, true));
                root.title_anchor = None;

                root.focus_target = FocusTarget::TranscriptSearch;
                root.transcript_search_open = false;
                assert!(!root.has_active_caret_for_focus(true, true));
                root.transcript_search_open = true;
                assert!(root.has_active_caret_for_focus(true, true));
                root.transcript_search_open = false;

                root.focus_target = FocusTarget::SpeakerName;
                assert!(!root.has_active_caret_for_focus(true, true));

                // Sidebar pages disable caret even if focus_target is Notes
                root.focus_target = FocusTarget::Notes;
                for page in [
                    TabTarget::Home,
                    TabTarget::Models,
                    TabTarget::Speakers,
                    TabTarget::Space(1),
                    TabTarget::Folder(1),
                ] {
                    root.active_page = Some(page);
                    assert!(
                        !root.has_active_caret_for_focus(true, true),
                        "expected no caret on sidebar page {page:?}"
                    );
                }

                // Back to meeting tab for modal precedence checks
                root.active_page = None;
                assert!(root.has_active_caret_for_focus(true, true));

                // create_modal
                let mut space_modal = CreateModalState::new_space();
                space_modal.focused_field = CreateModalField::Name;
                root.create_modal = Some(space_modal.clone());
                assert!(root.has_active_caret_for_focus(true, true));

                space_modal.focused_field = CreateModalField::Description;
                root.create_modal = Some(space_modal.clone());
                assert!(root.has_active_caret_for_focus(true, true));

                space_modal.closing = true;
                root.create_modal = Some(space_modal);
                assert!(!root.has_active_caret_for_focus(true, true));

                let mut speaker_modal = CreateModalState::new_speaker(0);
                speaker_modal.focused_field = CreateModalField::Name;
                root.create_modal = Some(speaker_modal.clone());
                assert!(root.has_active_caret_for_focus(true, true));

                speaker_modal.focused_field = CreateModalField::Description;
                root.create_modal = Some(speaker_modal);
                assert!(!root.has_active_caret_for_focus(true, true));
                root.create_modal = None;

                // speaker_merge_modal
                root.speaker_merge_modal =
                    Some(test_speaker_merge_modal(SpeakerMergeTarget::NewSpeaker));
                assert!(root.has_active_caret_for_focus(true, true));

                root.speaker_merge_modal =
                    Some(test_speaker_merge_modal(SpeakerMergeTarget::Unknown));
                assert!(!root.has_active_caret_for_focus(true, true));

                let mut closing_merge = test_speaker_merge_modal(SpeakerMergeTarget::NewSpeaker);
                closing_merge.closing = true;
                root.speaker_merge_modal = Some(closing_merge);
                assert!(!root.has_active_caret_for_focus(true, true));
                root.speaker_merge_modal = None;

                // settings_modal_open
                root.settings_modal_open = true;
                root.settings_tab = SettingsTab::Appearance;
                assert!(!root.has_active_caret_for_focus(true, true));
                root.settings_tab = SettingsTab::Dictionary;
                assert!(root.has_active_caret_for_focus(true, true));
                root.settings_modal_open = false;

                // delete_modal occludes background editor
                root.delete_modal = Some(DeleteConfirmModalState::new(mid, "Test".into()));
                assert!(!root.has_active_caret_for_focus(true, true));
                root.delete_modal = None;
            });

            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn next_caret_blink_delay_respects_reset_caret_blink() {
        gpui_platform::headless().run(|cx| {
            let store = Store::open_in_memory();
            let view = cx.new(|cx| RootView::new(cx, store));

            view.update(cx, |root, _cx| {
                root.caret_blink_epoch = Instant::now() - Duration::from_millis(400);
                let delay = root.next_caret_blink_delay();
                assert!(
                    delay <= Duration::from_millis(140) && delay >= Duration::from_millis(1),
                    "expected remaining delay near 130ms, got {delay:?}"
                );

                // Rapid typing resets the epoch so the caret stays visible and does not toggle early.
                root.reset_caret_blink();
                assert!(root.caret_visible());
                assert!(root.last_caret_visible);
                let after_reset = root.next_caret_blink_delay();
                assert!(
                    after_reset >= Duration::from_millis(500)
                        && after_reset <= Duration::from_millis(530),
                    "expected delay reset near 530ms, got {after_reset:?}"
                );
            });

            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn recording_poll_task_replaces_prior_loop_on_switch_and_cleans_up_on_stop() {
        gpui_platform::headless().run(|cx| {
            let store = Store::open_in_memory();
            let view = cx.new(|cx| RootView::new(cx, store));
            let notify_count = Arc::new(AtomicUsize::new(0));
            let notify_obs = notify_count.clone();
            cx.observe(&view, move |_, _| {
                notify_obs.fetch_add(1, Ordering::SeqCst);
            })
            .detach();

            let meeting_id = view.read(cx).meetings[0].id;
            let other_meeting_id = view.update(cx, |root, _| {
                let sid = root.spaces[0].id;
                let id2 = root
                    .store
                    .create_meeting(sid, None, "Second meeting", 0, "Me", 1, "", "");
                root.meetings = root.store.meetings();
                root.active_meeting_id = Some(meeting_id);
                id2
            });

            // Simulate 5 consecutive recording switches; each replaces recording_poll_task.
            for _ in 0..5 {
                view.update(cx, |root, cx| {
                    let session = RecordingSession::new_for_test(meeting_id);
                    session.set_level_for_test(SpeakerChannel::Mic, 0.5);
                    root.recording_meeting_id = Some(meeting_id);
                    root.recording_session = Some(session);
                    root.start_recording_poll_loop(cx);
                    assert!(root.recording_poll_task.is_some());
                });
            }

            let view_async = view.clone();
            let notify_check = notify_count.clone();
            cx.spawn(async move |cx| {
                // Reset count after setup and measure 450ms (~6-7 ticks for 1 loop vs ~34 for 5 loops)
                notify_check.store(0, Ordering::SeqCst);
                cx.background_executor()
                    .timer(Duration::from_millis(450))
                    .await;
                let ticks = notify_check.load(Ordering::SeqCst);
                assert!(
                    (3..=11).contains(&ticks),
                    "expected single 65ms recording poll loop (3..=11 ticks in 450ms), got {ticks}"
                );

                // Stopping the active meeting keeps recording_poll_task alive until TranscriptEvent::Stopped.
                cx.update(|cx| {
                    view_async.update(cx, |root, cx| {
                        root.toggle_recording(cx);
                        assert!(
                            root.recording_poll_task.is_some(),
                            "stopping active recording must keep poll task alive to flush final segments"
                        );
                        let session = root.recording_session.as_ref().expect("session still present");
                        assert!(session.is_stopped_for_test());
                        session.push_event_for_test(TranscriptEvent::Segment {
                            channel: SpeakerChannel::Mic,
                            speaker_id: None,
                            speaker_label: Some("Me".into()),
                            speaker_color: None,
                            start_ms: 1000,
                            text: "Final flushed segment".into(),
                        });
                        session.push_event_for_test(TranscriptEvent::Stopped);
                    });
                });

                cx.background_executor()
                    .timer(Duration::from_millis(180))
                    .await;

                cx.update(|cx| {
                    let root = view_async.read(cx);
                    assert!(root.recording_session.is_none());
                    assert!(root.recording_poll_task.is_none());
                    assert!(root.recording_meeting_id.is_none());
                    assert!(
                        root.segments
                            .iter()
                            .any(|s| s.text == "Final flushed segment"),
                        "final segment should flush before poll loop exits"
                    );
                });

                // Switching to another meeting whose ASR model is not downloaded must clear prior task & meeting_id.
                cx.update(|cx| {
                    view_async.update(cx, |root, cx| {
                        let session = RecordingSession::new_for_test(meeting_id);
                        root.recording_meeting_id = Some(meeting_id);
                        root.recording_session = Some(session);
                        root.start_recording_poll_loop(cx);
                        root.active_meeting_id = Some(other_meeting_id);
                        root.selected_asr = "nonexistent-test-asr-model".to_string();
                        // Prevent triggering a real download in test by setting a dummy download handle
                        root.model_download = Some(Arc::new(Mutex::new(DownloadProgress {
                            model_id: "nonexistent-test-asr-model".to_string(),
                            current_file: String::new(),
                            bytes_downloaded: 0,
                            total_bytes: 100,
                            done: false,
                            error: None,
                        })));
                        root.toggle_recording(cx);
                        assert!(root.recording_session.is_none());
                        assert!(root.recording_poll_task.is_none());
                        assert!(root.recording_meeting_id.is_none());
                    });
                });

                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn sample_poll_task_replaces_prior_loop_on_switch_and_cleans_up() {
        gpui_platform::headless().run(|cx| {
            let store = Store::open_in_memory();
            let view = cx.new(|cx| RootView::new(cx, store));
            let notify_count = Arc::new(AtomicUsize::new(0));
            let notify_obs = notify_count.clone();
            cx.observe(&view, move |_, _| {
                notify_obs.fetch_add(1, Ordering::SeqCst);
            })
            .detach();

            // Simulate 5 consecutive speaker sample switches; each replaces sample_poll_task.
            for i in 0..5 {
                view.update(cx, |root, cx| {
                    if let Some(prev) = root.sample_player.take() {
                        prev.stop();
                    }
                    root.sample_poll_task = None;
                    root.sample_player = Some(SamplePlayer::new_for_test(PathBuf::from(format!(
                        "/tmp/nonexistent-sample-{i}.wav"
                    ))));
                    root.start_sample_poll_loop(cx);
                    assert!(root.sample_poll_task.is_some());
                });
            }

            let view_async = view.clone();
            let notify_check = notify_count.clone();
            cx.spawn(async move |cx| {
                // Measure 330ms (~11 ticks for 1 loop at 30ms vs ~55 for 5 loops)
                notify_check.store(0, Ordering::SeqCst);
                cx.background_executor()
                    .timer(Duration::from_millis(330))
                    .await;
                let ticks = notify_check.load(Ordering::SeqCst);
                assert!(
                    (6..=17).contains(&ticks),
                    "expected single 30ms sample poll loop (6..=17 ticks in 330ms), got {ticks}"
                );

                // Finishing playback clears both sample_player and sample_poll_task.
                cx.update(|cx| {
                    view_async.update(cx, |root, _| {
                        root.sample_player
                            .as_ref()
                            .expect("sample player active")
                            .mark_finished_for_test();
                    });
                });

                cx.background_executor()
                    .timer(Duration::from_millis(90))
                    .await;

                cx.update(|cx| {
                    let root = view_async.read(cx);
                    assert!(root.sample_player.is_none());
                    assert!(root.sample_poll_task.is_none());
                });

                // Deleting the currently playing sample clears both sample_player and sample_poll_task.
                cx.update(|cx| {
                    view_async.update(cx, |root, cx| {
                        let path = PathBuf::from("/tmp/nonexistent-delete-sample.wav");
                        root.sample_player = Some(SamplePlayer::new_for_test(path.clone()));
                        root.start_sample_poll_loop(cx);
                        assert!(root.sample_poll_task.is_some());
                        root.delete_speaker_sample(path, cx);
                        assert!(root.sample_player.is_none());
                        assert!(root.sample_poll_task.is_none());
                    });
                });

                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn idle_root_view_emits_zero_notify_wakeups() {
        gpui_platform::headless().run(|cx| {
            let store = Store::open_in_memory();
            let view = cx.new(|cx| RootView::new(cx, store));
            let notify_count = Arc::new(AtomicUsize::new(0));
            let notify_obs = notify_count.clone();
            cx.observe(&view, move |_, _| {
                notify_obs.fetch_add(1, Ordering::SeqCst);
            })
            .detach();

            view.update(cx, |root, _| {
                root.active_page = Some(TabTarget::Home);
                assert!(root.blink_task.is_none());
            });

            let notify_check = notify_count.clone();
            let view_async = view.clone();
            cx.spawn(async move |cx| {
                // Wait for the one-time startup model readiness probe to finish before measuring idle wakeups.
                for _ in 0..100 {
                    let loaded = cx.update(|cx| view_async.read(cx).model_readiness_loaded);
                    if loaded {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(5))
                        .await;
                }
                assert!(
                    cx.update(|cx| view_async.read(cx).model_readiness_loaded),
                    "startup model readiness probe should complete"
                );
                notify_check.store(0, Ordering::SeqCst);
                cx.background_executor()
                    .timer(Duration::from_millis(1200))
                    .await;
                assert_eq!(
                    notify_check.load(Ordering::SeqCst),
                    0,
                    "idle RootView must emit zero cx.notify() wakeups"
                );
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    #[ignore = "10-second measurement benchmark; run with --ignored --nocapture"]
    fn measure_ten_second_notify_counts() {
        // 1) Idle over 10 seconds
        let idle_notifies = Arc::new(AtomicUsize::new(0));
        let idle_out = idle_notifies.clone();
        gpui_platform::headless().run(move |cx| {
            let store = Store::open_in_memory();
            let view = cx.new(|cx| RootView::new(cx, store));
            let obs_count = idle_out.clone();
            cx.observe(&view, move |_, _| {
                obs_count.fetch_add(1, Ordering::SeqCst);
            })
            .detach();
            view.update(cx, |root, _| {
                root.active_page = Some(TabTarget::Home);
            });
            let reset_count = idle_out.clone();
            let view_async = view.clone();
            cx.spawn(async move |cx| {
                for _ in 0..100 {
                    let loaded = cx.update(|cx| view_async.read(cx).model_readiness_loaded);
                    if loaded {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(5))
                        .await;
                }
                reset_count.store(0, Ordering::SeqCst);
                cx.background_executor()
                    .timer(Duration::from_secs(10))
                    .await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
        let idle_total = idle_notifies.load(Ordering::SeqCst);

        // 2) After 5 consecutive recording switches over 10 seconds
        let rec_notifies = Arc::new(AtomicUsize::new(0));
        let rec_out = rec_notifies.clone();
        gpui_platform::headless().run(move |cx| {
            let store = Store::open_in_memory();
            let view = cx.new(|cx| RootView::new(cx, store));
            let obs_count = rec_out.clone();
            cx.observe(&view, move |_, _| {
                obs_count.fetch_add(1, Ordering::SeqCst);
            })
            .detach();
            let mid = view.read(cx).meetings[0].id;
            for _ in 0..5 {
                view.update(cx, |root, cx| {
                    let session = RecordingSession::new_for_test(mid);
                    session.set_level_for_test(SpeakerChannel::Mic, 0.5);
                    root.recording_meeting_id = Some(mid);
                    root.recording_session = Some(session);
                    root.start_recording_poll_loop(cx);
                });
            }
            let reset_count = rec_out.clone();
            let _keep_alive = view.clone();
            cx.spawn(async move |cx| {
                let _keep = _keep_alive;
                reset_count.store(0, Ordering::SeqCst);
                cx.background_executor()
                    .timer(Duration::from_secs(10))
                    .await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
        let rec_total = rec_notifies.load(Ordering::SeqCst);

        // 3) After 5 consecutive speaker sample switches over 10 seconds
        let sample_notifies = Arc::new(AtomicUsize::new(0));
        let sample_out = sample_notifies.clone();
        gpui_platform::headless().run(move |cx| {
            let store = Store::open_in_memory();
            let view = cx.new(|cx| RootView::new(cx, store));
            let obs_count = sample_out.clone();
            cx.observe(&view, move |_, _| {
                obs_count.fetch_add(1, Ordering::SeqCst);
            })
            .detach();
            for i in 0..5 {
                view.update(cx, |root, cx| {
                    if let Some(prev) = root.sample_player.take() {
                        prev.stop();
                    }
                    root.sample_poll_task = None;
                    root.sample_player = Some(SamplePlayer::new_for_test(PathBuf::from(format!(
                        "/tmp/nonexistent-bench-sample-{i}.wav"
                    ))));
                    root.start_sample_poll_loop(cx);
                });
            }
            let reset_count = sample_out.clone();
            let _keep_alive = view.clone();
            cx.spawn(async move |cx| {
                let _keep = _keep_alive;
                reset_count.store(0, Ordering::SeqCst);
                cx.background_executor()
                    .timer(Duration::from_secs(10))
                    .await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
        let sample_total = sample_notifies.load(Ordering::SeqCst);

        println!("10s idle cx.notify() count: {idle_total}");
        println!(
            "10s recording (after 5 switches) cx.notify() count: {rec_total} ({:.2} Hz)",
            rec_total as f64 / 10.0
        );
        println!(
            "10s sample playback (after 5 switches) cx.notify() count: {sample_total} ({:.2} Hz)",
            sample_total as f64 / 10.0
        );

        assert_eq!(idle_total, 0);
        assert!((120..=170).contains(&rec_total));
        assert!((260..=360).contains(&sample_total));
    }

    fn key_down_event(key: &str, key_char: Option<&str>, shift: bool) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: gpui::Modifiers {
                    shift,
                    ..Default::default()
                },
                key: key.to_string(),
                key_char: key_char.map(|s| s.to_string()),
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    fn setup_meeting_in_window(
        cx: &mut gpui::App,
    ) -> (gpui::WindowHandle<RootView>, i64, i64, i64) {
        theme::init(cx, Some(ThemeMode::Light));
        let store = Store::open_in_memory();
        let space_id = store.spaces()[0].id;
        let folder_id = store.create_folder(space_id, "Engineering", "folder", 1, "", "enhanced");
        let meeting_id = store.create_meeting(
            space_id,
            Some(folder_id),
            "Standup",
            0,
            "",
            0,
            "Initial note",
            "",
        );
        let win = cx
            .open_window(gpui::WindowOptions::default(), |_window, cx| {
                cx.new(|cx| {
                    let mut root = RootView::new(cx, store);
                    root.open_or_focus(TabTarget::Meeting(meeting_id), cx);
                    root.focus_target = FocusTarget::Notes;
                    root
                })
            })
            .expect("open headless window");
        (win, space_id, folder_id, meeting_id)
    }

    #[test]
    fn overlay_stack_traps_keys_without_leaking_to_editor_or_title() {
        gpui_platform::headless().run(|cx| {
            let (win, space_id, _folder_id, meeting_id) = setup_meeting_in_window(cx);

            win.update(cx, |root, window, cx| {
                assert_eq!(root.note_doc.to_markdown(), "Initial note");
                assert_eq!(
                    root.meetings
                        .iter()
                        .find(|m| m.id == meeting_id)
                        .unwrap()
                        .title,
                    "Standup"
                );

                // Exercise every top-level overlay: printable keys, backspace, tab must not leak.
                let overlay_openers: Vec<(&str, Box<dyn Fn(&mut RootView, &mut Context<RootView>)>)> =
                    vec![
                        ("AppMenu", Box::new(|r, cx| r.toggle_menu(cx))),
                        (
                            "TabContextMenu",
                            Box::new(move |r, cx| r.open_tab_context_menu(meeting_id, 10.0, 10.0, cx)),
                        ),
                        (
                            "SidebarItemMenu",
                            Box::new(move |r, cx| {
                                r.toggle_sidebar_item_menu(
                                    SidebarMenuTarget::Space(space_id),
                                    10.0,
                                    10.0,
                                    cx,
                                )
                            }),
                        ),
                        ("EnhancedMenu", Box::new(|r, cx| r.toggle_enhanced_menu(cx))),
                        ("FolderPicker", Box::new(|r, cx| r.toggle_folder_picker(cx))),
                        ("AudioSettings", Box::new(|r, cx| r.toggle_audio_settings(cx))),
                        ("ModelPicker", Box::new(|r, cx| r.toggle_model_picker(cx))),
                        (
                            "EventPopover",
                            Box::new(move |r, cx| {
                                r.open_event_modal(
                                    EventSource::NoteBlock {
                                        meeting_id,
                                        is_enhanced: false,
                                        block_idx: 0,
                                    },
                                    "Sync".into(),
                                    None,
                                    false,
                                    false,
                                    cx,
                                )
                            }),
                        ),
                        (
                            "DeleteModal",
                            Box::new(move |r, cx| r.open_delete_meeting_modal(meeting_id, cx)),
                        ),
                        (
                            "CreateModal",
                            Box::new(|r, cx| r.open_create_space_modal(cx)),
                        ),
                        ("SettingsModal", Box::new(|r, cx| r.toggle_settings(cx))),
                    ];

                for (name, opener) in overlay_openers {
                    root.focus_target = FocusTarget::Title;
                    opener(root, cx);
                    assert!(
                        !root.overlays.is_empty(),
                        "{name} must push onto OverlayManager"
                    );
                    root.handle_key_down(&key_down_event("a", Some("a"), false), window, cx);
                    root.handle_key_down(&key_down_event("backspace", None, false), window, cx);
                    root.handle_key_down(&key_down_event("tab", None, false), window, cx);

                    // Dismiss via Escape and verify FocusTarget::Title is restored immediately
                    // (even if fade-out animation sets `closing = true`).
                    root.handle_key_down(&key_down_event("escape", None, false), window, cx);
                    assert!(
                        root.overlays.is_empty(),
                        "{name} must release overlay stack immediately on Escape"
                    );
                    assert_eq!(
                        root.focus_target,
                        FocusTarget::Title,
                        "{name} must restore saved FocusTarget on close"
                    );
                    assert_eq!(
                        root.note_doc.to_markdown(),
                        "Initial note",
                        "{name} leaked keystrokes to note_doc"
                    );
                    assert_eq!(
                        root.meetings
                            .iter()
                            .find(|m| m.id == meeting_id)
                            .unwrap()
                            .title,
                        "Standup",
                        "{name} leaked keystrokes to meeting title"
                    );
                }
            })
            .unwrap();
            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn nested_escape_pops_only_topmost_overlay_and_restores_focus_on_last() {
        gpui_platform::headless().run(|cx| {
            let (win, space_id, _folder_id, _meeting_id) = setup_meeting_in_window(cx);

            win.update(cx, |root, window, cx| {
                // 1) CreateModal + nested IconPicker / SpaceDropdown / TemplateDropdown
                root.focus_target = FocusTarget::Title;
                root.open_create_folder_modal(space_id, cx);
                assert_eq!(root.overlays.len(), 1);
                assert_eq!(root.overlays.top().unwrap().kind, OverlayKind::CreateModal);

                root.toggle_modal_icon_picker(cx);
                assert_eq!(root.overlays.len(), 2);
                assert_eq!(
                    root.overlays.top().unwrap().kind,
                    OverlayKind::CreateModalIconPicker
                );

                // First Escape pops ONLY the icon picker; create_modal remains open.
                root.handle_key_down(&key_down_event("escape", None, false), window, cx);
                assert_eq!(root.overlays.len(), 1);
                assert_eq!(root.overlays.top().unwrap().kind, OverlayKind::CreateModal);
                assert!(!root.create_modal.as_ref().unwrap().picker_open);
                assert!(!root.create_modal.as_ref().unwrap().closing);

                // Nested space dropdown
                root.toggle_modal_space_dropdown(cx);
                assert_eq!(
                    root.overlays.top().unwrap().kind,
                    OverlayKind::CreateModalSpaceDropdown
                );
                root.handle_key_down(&key_down_event("escape", None, false), window, cx);
                assert_eq!(root.overlays.top().unwrap().kind, OverlayKind::CreateModal);
                assert!(!root.create_modal.as_ref().unwrap().space_dropdown_open);

                // Nested template dropdown
                root.toggle_modal_template_dropdown(cx);
                assert_eq!(
                    root.overlays.top().unwrap().kind,
                    OverlayKind::CreateModalTemplateDropdown
                );
                root.handle_key_down(&key_down_event("escape", None, false), window, cx);
                assert_eq!(root.overlays.top().unwrap().kind, OverlayKind::CreateModal);
                assert!(!root.create_modal.as_ref().unwrap().template_dropdown_open);

                // Final Escape closes CreateModal and restores FocusTarget::Title immediately
                root.handle_key_down(&key_down_event("escape", None, false), window, cx);
                assert!(root.overlays.is_empty());
                assert!(root.create_modal.as_ref().unwrap().closing);
                assert_eq!(root.focus_target, FocusTarget::Title);

                // 2) AppMenu + AppMenuSubmenu nested Escape
                root.focus_target = FocusTarget::Notes;
                root.toggle_menu(cx);
                assert_eq!(root.overlays.top().unwrap().kind, OverlayKind::AppMenu);
                root.handle_key_down(&key_down_event("right", None, false), window, cx);
                assert_eq!(root.overlays.len(), 2);
                assert_eq!(
                    root.overlays.top().unwrap().kind,
                    OverlayKind::AppMenuSubmenu { menu_index: 0 }
                );
                // First Escape pops submenu only
                root.handle_key_down(&key_down_event("escape", None, false), window, cx);
                assert!(root.menu_open);
                assert!(root.active_menu.is_none());
                assert_eq!(root.overlays.len(), 1);
                assert_eq!(root.overlays.top().unwrap().kind, OverlayKind::AppMenu);
                // Second Escape closes AppMenu and restores FocusTarget::Notes
                root.handle_key_down(&key_down_event("escape", None, false), window, cx);
                assert!(!root.menu_open);
                assert!(root.overlays.is_empty());
                assert_eq!(root.focus_target, FocusTarget::Notes);
            })
            .unwrap();
            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn modal_focus_rings_cycle_with_tab_and_shift_tab() {
        gpui_platform::headless().run(|cx| {
            let (win, space_id, _folder_id, meeting_id) = setup_meeting_in_window(cx);

            win.update(cx, |root, window, cx| {
                // CreateModal (Folder) ring wrap-around
                root.open_create_folder_modal(space_id, cx);
                let expected = create_modal_focus_ring(CreateModalKind::Folder { space_id });
                for ctrl in &expected {
                    assert_eq!(root.current_create_modal_control(), Some(*ctrl));
                    root.handle_key_down(&key_down_event("tab", None, false), window, cx);
                }
                // Wrapped back to NameInput
                assert_eq!(
                    root.current_create_modal_control(),
                    Some(CreateModalControl::NameInput)
                );
                // Shift+Tab wraps to CloseButton
                root.handle_key_down(&key_down_event("tab", None, true), window, cx);
                assert_eq!(
                    root.current_create_modal_control(),
                    Some(CreateModalControl::CloseButton)
                );
                // Enter on CloseButton closes the modal
                root.handle_key_down(&key_down_event("enter", None, false), window, cx);
                assert!(root.overlays.is_empty());

                // DeleteModal ring wrap-around
                root.open_delete_meeting_modal(meeting_id, cx);
                assert_eq!(
                    root.current_delete_modal_control(),
                    Some(DeleteModalControl::CancelButton)
                );
                root.handle_key_down(&key_down_event("tab", None, false), window, cx);
                assert_eq!(
                    root.current_delete_modal_control(),
                    Some(DeleteModalControl::ConfirmButton)
                );
                root.handle_key_down(&key_down_event("tab", None, false), window, cx);
                assert_eq!(
                    root.current_delete_modal_control(),
                    Some(DeleteModalControl::CloseButton)
                );
                root.handle_key_down(&key_down_event("tab", None, false), window, cx);
                assert_eq!(
                    root.current_delete_modal_control(),
                    Some(DeleteModalControl::CancelButton)
                );
                root.handle_key_down(&key_down_event("enter", None, false), window, cx);
                assert!(root.overlays.is_empty());

                // SettingsModal ring + switching to Dictionary via keyboard
                root.toggle_settings(cx);
                assert_eq!(
                    root.current_settings_modal_control(),
                    Some(SettingsModalControl::NavAppearance)
                );
                root.handle_key_down(&key_down_event("tab", None, false), window, cx);
                assert_eq!(
                    root.current_settings_modal_control(),
                    Some(SettingsModalControl::NavDictionary)
                );
                root.handle_key_down(&key_down_event("enter", None, false), window, cx);
                assert_eq!(root.settings_tab, SettingsTab::Dictionary);
                assert_eq!(
                    root.current_settings_modal_control(),
                    Some(SettingsModalControl::DictTermInput)
                );
                root.handle_key_down(&key_down_event("escape", None, false), window, cx);
                assert!(root.overlays.is_empty());
            })
            .unwrap();
            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn event_popover_tab_focus_ring_no_save_on_tab_and_calendar_arrows() {
        gpui_platform::headless().run(|cx| {
            let (win, _space_id, _folder_id, meeting_id) = setup_meeting_in_window(cx);

            win.update(cx, |root, window, cx| {
                root.open_event_modal(
                    EventSource::NoteBlock {
                        meeting_id,
                        is_enhanced: false,
                        block_idx: 0,
                    },
                    "Sprint Review".into(),
                    None,
                    false,
                    false,
                    cx,
                );
                let initial_date = root.event_modal.as_ref().unwrap().start_date;

                // Printable keys must NOT mutate unrendered m.title or background notes.
                root.handle_key_down(&key_down_event("z", Some("z"), false), window, cx);
                root.handle_key_down(&key_down_event("q", Some("q"), false), window, cx);
                assert_eq!(
                    root.event_modal.as_ref().unwrap().title.as_str(),
                    "Sprint Review"
                );
                assert_eq!(root.note_doc.to_markdown(), "Initial note");

                // Tab must cycle focus ring and NOT save/close the popover.
                assert_eq!(
                    root.current_event_popover_control(),
                    Some(EventPopoverControl::StartDatePill)
                );
                while root.current_event_popover_control() != Some(EventPopoverControl::CalendarGrid)
                {
                    root.handle_key_down(&key_down_event("tab", None, false), window, cx);
                    assert!(
                        root.event_modal.is_some(),
                        "Tab must not save/dismiss event_popover"
                    );
                }

                // Arrow keys + Enter on CalendarGrid move focused_date and pick the date.
                root.handle_key_down(&key_down_event("right", None, false), window, cx);
                root.handle_key_down(&key_down_event("down", None, false), window, cx);
                root.handle_key_down(&key_down_event("enter", None, false), window, cx);
                assert_eq!(
                    root.event_modal.as_ref().unwrap().start_date,
                    initial_date + chrono::Duration::days(8)
                );

                // Tab to ToggleEndDate and press Space to enable range_mode
                root.handle_key_down(&key_down_event("tab", None, false), window, cx);
                assert_eq!(
                    root.current_event_popover_control(),
                    Some(EventPopoverControl::ToggleEndDate)
                );
                root.handle_key_down(&key_down_event("space", Some(" "), false), window, cx);
                assert!(root.event_modal.as_ref().unwrap().range_mode);

                root.handle_key_down(&key_down_event("escape", None, false), window, cx);
                assert!(root.event_modal.is_none());
                assert!(root.overlays.is_empty());
            })
            .unwrap();
            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn menu_and_picker_arrow_home_end_enter_space_navigation() {
        gpui_platform::headless().run(|cx| {
            let (win, space_id, _folder_id, meeting_id) = setup_meeting_in_window(cx);

            win.update(cx, |root, window, cx| {
                // 1) FolderPicker: Home -> index 0 (space root), Enter assigns meeting to space root
                root.toggle_folder_picker(cx);
                root.handle_key_down(&key_down_event("home", None, false), window, cx);
                assert_eq!(
                    root.overlays.focus_index_of(OverlayKind::FolderPicker),
                    Some(0)
                );
                root.handle_key_down(&key_down_event("enter", None, false), window, cx);
                assert!(!root.folder_picker_open);
                assert!(root.overlays.is_empty());
                assert_eq!(
                    root.meetings
                        .iter()
                        .find(|m| m.id == meeting_id)
                        .unwrap()
                        .folder_id,
                    None
                );

                // 2) EnhancedMenu: End/Home/Down + Enter selects template
                root.toggle_enhanced_menu(cx);
                root.handle_key_down(&key_down_event("end", None, false), window, cx);
                let last_tpl_idx = NOTE_TEMPLATES.len() - 1;
                assert_eq!(
                    root.overlays.focus_index_of(OverlayKind::EnhancedMenu),
                    Some(last_tpl_idx)
                );
                root.handle_key_down(&key_down_event("enter", None, false), window, cx);
                assert_eq!(
                    root.meetings
                        .iter()
                        .find(|m| m.id == meeting_id)
                        .unwrap()
                        .template_id,
                    NOTE_TEMPLATES[last_tpl_idx].id
                );
                root.handle_key_down(&key_down_event("escape", None, false), window, cx);
                assert!(!root.enhanced_menu_open);

                // 3) TabContextMenu: Home + Enter toggles pin
                root.open_tab_context_menu(meeting_id, 12.0, 12.0, cx);
                assert!(!root.tabs.iter().find(|t| t.meeting_id == meeting_id).unwrap().pinned);
                root.handle_key_down(&key_down_event("down", None, false), window, cx);
                assert_eq!(
                    root.overlays.focus_index_of(OverlayKind::TabContextMenu),
                    Some(1)
                );
                root.handle_key_down(&key_down_event("home", None, false), window, cx);
                root.handle_key_down(&key_down_event("enter", None, false), window, cx);
                assert!(root.tabs.iter().find(|t| t.meeting_id == meeting_id).unwrap().pinned);
                assert!(root.tab_context_menu.is_none());

                // 4) SidebarItemMenu: Down to Rename (idx 1) + Space opens CreateModal
                root.toggle_sidebar_item_menu(SidebarMenuTarget::Space(space_id), 10.0, 10.0, cx);
                root.handle_key_down(&key_down_event("down", None, false), window, cx);
                assert_eq!(
                    root.overlays.focus_index_of(OverlayKind::SidebarItemMenu),
                    Some(1)
                );
                root.handle_key_down(&key_down_event("space", Some(" "), false), window, cx);
                assert!(root.sidebar_item_menu.is_none());
                assert!(root.create_modal.is_some());
                assert_eq!(root.overlays.top().unwrap().kind, OverlayKind::CreateModal);
                root.handle_key_down(&key_down_event("escape", None, false), window, cx);

                // 5) ModelPicker: Down/End focuses "Manage models…" (idx 5) + Enter opens Models page & closes
                root.toggle_model_picker(cx);
                root.handle_key_down(&key_down_event("down", None, false), window, cx);
                assert_eq!(
                    root.overlays.focus_index_of(OverlayKind::ModelPicker),
                    Some(1)
                );
                root.handle_key_down(&key_down_event("end", None, false), window, cx);
                assert_eq!(
                    root.overlays.focus_index_of(OverlayKind::ModelPicker),
                    Some(5)
                );
                root.handle_key_down(&key_down_event("enter", None, false), window, cx);
                assert_eq!(root.active_page, Some(TabTarget::Models));
                assert!(!root.model_picker_open);
                assert!(root.overlays.is_empty());

                // 6) AudioSettings: Down/Home + Enter selects System Default input without leaking
                root.toggle_audio_settings(cx);
                root.audio_inputs = vec!["USB Mic".to_string()];
                root.handle_key_down(&key_down_event("down", None, false), window, cx);
                assert_eq!(
                    root.overlays.focus_index_of(OverlayKind::AudioSettings),
                    Some(1)
                );
                root.handle_key_down(&key_down_event("enter", None, false), window, cx);
                assert_eq!(root.selected_input_device.as_deref(), Some("USB Mic"));
                root.handle_key_down(&key_down_event("escape", None, false), window, cx);
                assert!(!root.audio_settings_open);
                assert!(root.overlays.is_empty());
            })
            .unwrap();
            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn smooth_scroll_cancels_on_autoscroll_jumps_and_scrollbar_drag() {
        gpui_platform::headless().run(|cx| {
            let (win, _space_id, _folder_id, _meeting_id) = setup_meeting_in_window(cx);

            win.update(cx, |root, _window, cx| {
                // 1) Programmatic jump to top / bottom cancels Meeting smooth scroll
                assert!(root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::Meeting,
                    2000.0,
                    -120.0
                ));
                assert!(root.smooth_scroll.is_animating(SmoothScrollId::Meeting));
                root.jump_transcript_to_top(cx);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::Meeting));
                // Next frame with no active tracks clears frame_scheduled with zero idle redraws
                let idle_step = root.smooth_scroll.step(Instant::now());
                assert!(!idle_step.any_changed);
                assert!(!idle_step.keep_animating);
                assert!(!root.smooth_scroll.is_frame_scheduled());

                assert!(root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::Meeting,
                    2000.0,
                    -120.0
                ));
                assert!(root.smooth_scroll.is_animating(SmoothScrollId::Meeting));
                root.jump_transcript_to_bottom(cx);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::Meeting));

                // 2) start_autoscroll cancels all active smooth scroll tracks
                root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::Page,
                    2000.0,
                    -120.0,
                );
                root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::Sidebar,
                    2000.0,
                    -80.0,
                );
                assert!(root.smooth_scroll.is_animating(SmoothScrollId::Page));
                assert!(root.smooth_scroll.is_animating(SmoothScrollId::Sidebar));
                root.start_autoscroll(root.page_scroll.clone(), point(px(100.), px(100.)), cx);
                assert!(!root.smooth_scroll.has_active_tracks());

                // 3) Transcript scrollbar drag cancels Transcript smooth scroll
                root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::Transcript,
                    2000.0,
                    -120.0,
                );
                assert!(root.smooth_scroll.is_animating(SmoothScrollId::Transcript));
                root.begin_transcript_scrollbar_drag(50.0, 20.0, true, 40.0, 200.0, 1000.0, cx);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::Transcript));
                root.handle_transcript_mouse_up(cx);

                // 4) Pixel scroll cancellation (cancel_smooth_scroll) clears only the targeted track
                root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::Meeting,
                    2000.0,
                    -100.0,
                );
                root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::SpeakerMergeList,
                    1000.0,
                    -60.0,
                );
                root.cancel_smooth_scroll(SmoothScrollId::SpeakerMergeList);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::SpeakerMergeList));
                assert!(root.smooth_scroll.is_animating(SmoothScrollId::Meeting));
                root.cancel_smooth_scroll(SmoothScrollId::Meeting);
                assert!(!root.smooth_scroll.has_active_tracks());
            })
            .unwrap();
            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn cancel_scroll_animation_hooks_and_tab_or_meeting_switches() {
        gpui_platform::headless().run(|cx| {
            let (win, space_id, folder_id, meeting_id) = setup_meeting_in_window(cx);

            win.update(cx, |root, _window, cx| {
                // Safe no-op when no animation is active
                root.cancel_scroll_animation(SmoothScrollId::Meeting);
                root.cancel_all_scroll_animations();
                assert!(!root.smooth_scroll.has_active_tracks());

                // Targeted cancellation only clears the specified track
                root.smooth_scroll
                    .enqueue_mock_for_test(SmoothScrollId::Page, 1500.0, -90.0);
                root.smooth_scroll
                    .enqueue_mock_for_test(SmoothScrollId::Meeting, 1500.0, -90.0);
                root.cancel_scroll_animation(SmoothScrollId::Page);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::Page));
                assert!(root.smooth_scroll.is_animating(SmoothScrollId::Meeting));

                // Switching pages via open_or_focus cancels all active animations (shared page_scroll)
                root.smooth_scroll
                    .enqueue_mock_for_test(SmoothScrollId::Page, 1500.0, -120.0);
                assert!(root.smooth_scroll.is_animating(SmoothScrollId::Page));
                root.open_or_focus(TabTarget::Models, cx);
                assert!(!root.smooth_scroll.has_active_tracks());

                // Switching between pages that share page_scroll (#models-page -> #speakers-page)
                root.smooth_scroll
                    .enqueue_mock_for_test(SmoothScrollId::Page, 1500.0, -120.0);
                root.open_or_focus(TabTarget::Speakers, cx);
                assert!(!root.smooth_scroll.has_active_tracks());

                // Switching back to a meeting tab cancels all active animations
                root.smooth_scroll
                    .enqueue_mock_for_test(SmoothScrollId::Page, 1500.0, -120.0);
                root.open_or_focus(TabTarget::Meeting(meeting_id), cx);
                assert!(!root.smooth_scroll.has_active_tracks());

                // Switching view mode to Transcript and back to MyNotes cancels Meeting animation
                root.smooth_scroll
                    .enqueue_mock_for_test(SmoothScrollId::Meeting, 2000.0, -100.0);
                root.set_view_mode(NoteViewMode::Transcript, cx);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::Meeting));

                root.smooth_scroll
                    .enqueue_mock_for_test(SmoothScrollId::Meeting, 2000.0, -100.0);
                root.set_view_mode(NoteViewMode::MyNotes, cx);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::Meeting));

                // Direct sync_active_meeting on meeting change cancels all animations
                let second_meeting_id = root.store.create_meeting(
                    space_id,
                    Some(folder_id),
                    "Second Meeting",
                    0,
                    "",
                    0,
                    "",
                    "",
                );
                root.meetings = root.store.meetings();
                root.tabs.push(NoteTab {
                    meeting_id: second_meeting_id,
                    title: "Second Meeting".into(),
                    pinned: false,
                });
                root.active_tab = root.tabs.len() - 1;
                root.active_page = None;
                root.smooth_scroll
                    .enqueue_mock_for_test(SmoothScrollId::Meeting, 2000.0, -80.0);
                root.smooth_scroll
                    .enqueue_mock_for_test(SmoothScrollId::Page, 2000.0, -80.0);
                root.sync_active_meeting();
                assert!(!root.smooth_scroll.has_active_tracks());
            })
            .unwrap();
            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn page_scroll_resets_on_active_page_transitions_and_preserves_same_page() {
        gpui_platform::headless().run(|cx| {
            let (win, space_id, folder_id, meeting_id) = setup_meeting_in_window(cx);

            win.update(cx, |root, _window, cx| {
                let zero = point(px(0.), px(0.));
                let scrolled = point(px(0.), px(-240.));

                // 1) open_or_focus page switches reset page_scroll to (0, 0)
                root.open_or_focus(TabTarget::Models, cx);
                assert_eq!(root.active_page, Some(TabTarget::Models));
                root.page_scroll.set_offset(scrolled);
                assert_eq!(root.page_scroll.offset(), scrolled);

                // Re-focusing the already-active page preserves page_scroll offset
                root.open_or_focus(TabTarget::Models, cx);
                assert_eq!(root.active_page, Some(TabTarget::Models));
                assert_eq!(root.page_scroll.offset(), scrolled);

                // Switching to Speakers resets page_scroll
                root.open_or_focus(TabTarget::Speakers, cx);
                assert_eq!(root.active_page, Some(TabTarget::Speakers));
                assert_eq!(root.page_scroll.offset(), zero);

                // Switching from a scrolled page to a meeting tab resets page_scroll immediately
                root.page_scroll.set_offset(scrolled);
                root.open_or_focus(TabTarget::Meeting(meeting_id), cx);
                assert_eq!(root.active_page, None);
                assert_eq!(root.page_scroll.offset(), zero);

                // 2) activate_tab and close_other_tabs reset page_scroll when leaving a page
                root.open_or_focus(TabTarget::Home, cx);
                root.page_scroll.set_offset(scrolled);
                root.activate_tab(meeting_id, cx);
                assert_eq!(root.active_page, None);
                assert_eq!(root.page_scroll.offset(), zero);

                root.open_or_focus(TabTarget::Models, cx);
                root.page_scroll.set_offset(scrolled);
                root.close_other_tabs(meeting_id, cx);
                assert_eq!(root.active_page, None);
                assert_eq!(root.page_scroll.offset(), zero);

                // 3) close_tab_by_id fallback to Home resets page_scroll when active_page changes
                root.page_scroll.set_offset(scrolled);
                root.smooth_scroll
                    .enqueue_mock_for_test(SmoothScrollId::Page, 1500.0, -90.0);
                root.close_tab_by_id(meeting_id, cx);
                assert_eq!(root.active_page, Some(TabTarget::Home));
                assert_eq!(root.page_scroll.offset(), zero);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::Page));

                // Closing the last meeting tab while already on Home preserves Home's scroll offset
                let temp_mid = root.store.create_meeting(
                    space_id,
                    Some(folder_id),
                    "Temp Meeting",
                    0,
                    "",
                    0,
                    "",
                    "",
                );
                root.meetings = root.store.meetings();
                root.tabs.push(NoteTab {
                    meeting_id: temp_mid,
                    title: "Temp Meeting".into(),
                    pinned: false,
                });
                root.page_scroll.set_offset(scrolled);
                root.close_tab_by_id(temp_mid, cx);
                assert_eq!(root.active_page, Some(TabTarget::Home));
                assert_eq!(root.page_scroll.offset(), scrolled);

                // 4) delete_folder falls back to Home, cancels SmoothScrollId::Page, and resets page_scroll
                let extra_folder = root
                    .store
                    .create_folder(space_id, "Extra Folder", "folder", 0, "", "");
                root.folders = root.store.folders();
                root.open_or_focus(TabTarget::Folder(extra_folder), cx);
                assert_eq!(root.active_page, Some(TabTarget::Folder(extra_folder)));
                root.page_scroll.set_offset(scrolled);
                root.smooth_scroll
                    .enqueue_mock_for_test(SmoothScrollId::Page, 1500.0, -90.0);
                root.delete_folder(extra_folder, cx);
                assert_eq!(root.active_page, Some(TabTarget::Home));
                assert_eq!(root.page_scroll.offset(), zero);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::Page));

                // 5) delete_space falls back to Home, cancels SmoothScrollId::Page, and resets page_scroll
                let extra_space = root
                    .store
                    .create_space("Extra Space", "folder", 0, "", "");
                root.spaces = root.store.spaces();
                root.open_or_focus(TabTarget::Space(extra_space), cx);
                assert_eq!(root.active_page, Some(TabTarget::Space(extra_space)));
                root.page_scroll.set_offset(scrolled);
                root.smooth_scroll
                    .enqueue_mock_for_test(SmoothScrollId::Page, 1500.0, -90.0);
                root.delete_space(extra_space, cx);
                assert_eq!(root.active_page, Some(TabTarget::Home));
                assert_eq!(root.page_scroll.offset(), zero);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::Page));

                // 6) Speaker detail exit (open_or_focus -> Speakers) and delete_speaker_profile reset page_scroll
                let sp_id = root
                    .store
                    .create_speaker_with_icon("Test Speaker", "user", 0, &[], 0);
                root.speakers = root.store.speakers();
                root.open_speaker_page(sp_id, cx);
                assert_eq!(root.active_page, Some(TabTarget::Speaker(sp_id)));
                root.page_scroll.set_offset(scrolled);
                root.open_or_focus(TabTarget::Speakers, cx);
                assert_eq!(root.active_page, Some(TabTarget::Speakers));
                assert_eq!(root.page_scroll.offset(), zero);

                root.open_speaker_page(sp_id, cx);
                assert_eq!(root.active_page, Some(TabTarget::Speaker(sp_id)));
                root.page_scroll.set_offset(scrolled);
                root.smooth_scroll
                    .enqueue_mock_for_test(SmoothScrollId::Page, 1500.0, -90.0);
                root.delete_speaker_profile(sp_id, cx);
                assert_eq!(root.active_page, Some(TabTarget::Speakers));
                assert_eq!(root.page_scroll.offset(), zero);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::Page));
            })
            .unwrap();
            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn overlay_scroll_handles_cancel_on_close_coexist_and_reset_on_speaker_switch() {
        gpui_platform::headless().run(|cx| {
            let (win, _space_id, _folder_id, meeting_id) = setup_meeting_in_window(cx);

            win.update(cx, |root, window, cx| {
                // Seed two speaker profiles for speaker clips & picker tests
                let sp_a = root
                    .store
                    .create_speaker_with_icon("Alice", "user", 0, &[], 0);
                let sp_b = root
                    .store
                    .create_speaker_with_icon("Bob", "user", 1, &[], 0);
                root.speakers = root.store.speakers();

                // 1) Coexisting overlays: #sp-clips-scroll-{sp_id} + #settings-dict-list
                //    keep independent offsets and independent smooth-scroll tracks.
                root.toggle_speaker_clips_popover(sp_a, cx);
                assert_eq!(root.open_speaker_clips_id, Some(sp_a));
                root.speaker_clips_scroll.set_offset(point(px(0.), px(-96.)));

                root.toggle_settings(cx);
                assert!(root.settings_modal_open);
                root.settings_dict_scroll.set_offset(point(px(0.), px(-140.)));

                assert!(root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::SpeakerClipsList,
                    800.0,
                    -60.0
                ));
                // Second concurrent track reuses the already-scheduled frame loop (returns false).
                assert!(!root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::SettingsDictList,
                    800.0,
                    -60.0
                ));
                assert!(!root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::SettingsAppearance,
                    800.0,
                    -60.0
                ));
                assert!(!root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::SettingsDictPanel,
                    800.0,
                    -60.0
                ));
                assert!(root.smooth_scroll.is_animating(SmoothScrollId::SpeakerClipsList));
                assert!(root.smooth_scroll.is_animating(SmoothScrollId::SettingsDictList));
                assert!(root.smooth_scroll.is_animating(SmoothScrollId::SettingsAppearance));
                assert!(root.smooth_scroll.is_animating(SmoothScrollId::SettingsDictPanel));

                // Closing settings modal cancels all settings tracks without disturbing SpeakerClipsList
                root.close_settings(cx);
                assert!(!root.settings_modal_open);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::SettingsDictList));
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::SettingsAppearance));
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::SettingsDictPanel));
                assert!(root.smooth_scroll.is_animating(SmoothScrollId::SpeakerClipsList));
                assert!((root.speaker_clips_scroll.offset().y.as_f32() - (-96.0)).abs() < 0.01);
                assert!((root.settings_dict_scroll.offset().y.as_f32() - (-140.0)).abs() < 0.01);

                // Switching settings tabs cancels only the outgoing tab's scroll tracks
                root.toggle_settings(cx);
                root.set_settings_tab(SettingsTab::Appearance, cx);
                root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::SettingsAppearance,
                    800.0,
                    -60.0,
                );
                root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::SettingsDictPanel,
                    800.0,
                    -60.0,
                );
                root.set_settings_tab(SettingsTab::Dictionary, cx);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::SettingsAppearance));
                assert!(root.smooth_scroll.is_animating(SmoothScrollId::SettingsDictPanel));
                root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::SettingsDictList,
                    800.0,
                    -60.0,
                );
                root.set_settings_tab(SettingsTab::Appearance, cx);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::SettingsDictList));
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::SettingsDictPanel));
                root.close_settings(cx);

                // 2) Switching active speaker ID in #sp-clips-scroll-{sp_id} cancels animation
                //    and resets scroll offset to 0.
                root.toggle_speaker_clips_popover(sp_b, cx);
                assert_eq!(root.open_speaker_clips_id, Some(sp_b));
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::SpeakerClipsList));
                assert!(root.speaker_clips_scroll.offset().y.as_f32().abs() < 0.01);

                // Closing speaker clips popover cancels active animation
                root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::SpeakerClipsList,
                    800.0,
                    -60.0,
                );
                assert!(root.smooth_scroll.is_animating(SmoothScrollId::SpeakerClipsList));
                root.close_speaker_clips_popover(cx);
                assert_eq!(root.open_speaker_clips_id, None);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::SpeakerClipsList));

                // 3) Audio settings / recording settings modal close paths cancel both handles
                root.toggle_audio_settings(cx);
                assert!(root.audio_settings_open);
                root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::AudioSettingsPopover,
                    600.0,
                    -60.0,
                );
                root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::RecordingSettingsModal,
                    600.0,
                    -60.0,
                );
                root.toggle_audio_settings(cx);
                assert!(!root.audio_settings_open);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::AudioSettingsPopover));
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::RecordingSettingsModal));

                root.toggle_audio_settings(cx);
                root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::RecordingSettingsModal,
                    600.0,
                    -60.0,
                );
                root.close_transcript_popovers(cx);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::RecordingSettingsModal));

                // 4) Diarize speakers menu close cancels DiarizeSpeakersList
                root.toggle_diarize_menu(cx);
                assert!(root.diarize_menu_open);
                root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::DiarizeSpeakersList,
                    600.0,
                    -60.0,
                );
                root.close_diarize_menu(cx);
                assert!(!root.diarize_menu_open);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::DiarizeSpeakersList));

                // 5) Speaker picker menu dismissal cancels SpeakerPickerMenu
                root.speaker_picker = Some(SpeakerPickerState {
                    block_idx: 0,
                    col: 0,
                    selected: 0,
                    scroll_handle: ScrollHandle::new(),
                });
                root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::SpeakerPickerMenu,
                    600.0,
                    -60.0,
                );
                root.insert_speaker_chip("Alice", cx);
                assert!(root.speaker_picker.is_none());
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::SpeakerPickerMenu));

                root.speaker_picker = Some(SpeakerPickerState {
                    block_idx: 0,
                    col: 0,
                    selected: 0,
                    scroll_handle: ScrollHandle::new(),
                });
                root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::SpeakerPickerMenu,
                    600.0,
                    -60.0,
                );
                root.close_speaker_picker();
                assert!(root.speaker_picker.is_none());
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::SpeakerPickerMenu));

                // 6) Closing speaker merge modal cancels SpeakerMergeList without disturbing other tracks
                root.speaker_merge_modal =
                    Some(test_speaker_merge_modal(SpeakerMergeTarget::NewSpeaker));
                root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::SpeakerMergeList,
                    600.0,
                    -60.0,
                );
                root.smooth_scroll
                    .enqueue_mock_for_test(SmoothScrollId::Meeting, 600.0, -60.0);
                root.close_speaker_merge_modal(cx);
                assert!(root.speaker_merge_modal.as_ref().is_some_and(|m| m.closing));
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::SpeakerMergeList));
                assert!(root.smooth_scroll.is_animating(SmoothScrollId::Meeting));
                root.cancel_scroll_animation(SmoothScrollId::Meeting);

                // 7) Collapsing transcript card cancels Transcript without disturbing other tracks
                if !root.transcript_expanded {
                    root.toggle_transcript(cx);
                }
                assert!(root.transcript_expanded);
                root.smooth_scroll
                    .enqueue_mock_for_test(SmoothScrollId::Transcript, 600.0, -60.0);
                root.smooth_scroll
                    .enqueue_mock_for_test(SmoothScrollId::Meeting, 600.0, -60.0);
                root.toggle_transcript(cx);
                assert!(!root.transcript_expanded);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::Transcript));
                assert!(root.smooth_scroll.is_animating(SmoothScrollId::Meeting));
                root.cancel_scroll_animation(SmoothScrollId::Meeting);

                // 8) Event popover / modal dismissal paths cancel EventPopover & EventModalBody
                let enqueue_event_tracks = |root: &mut RootView| {
                    root.smooth_scroll.enqueue_mock_for_test(
                        SmoothScrollId::EventPopover,
                        600.0,
                        -60.0,
                    );
                    root.smooth_scroll.enqueue_mock_for_test(
                        SmoothScrollId::EventModalBody,
                        600.0,
                        -60.0,
                    );
                    assert!(root.smooth_scroll.is_animating(SmoothScrollId::EventPopover));
                    assert!(root.smooth_scroll.is_animating(SmoothScrollId::EventModalBody));
                };

                // 8a) close_event_modal
                root.open_event_modal(
                    EventSource::NoteBlock {
                        meeting_id,
                        is_enhanced: false,
                        block_idx: 0,
                    },
                    "Close Test".into(),
                    None,
                    false,
                    false,
                    cx,
                );
                enqueue_event_tracks(root);
                root.close_event_modal(cx);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::EventPopover));
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::EventModalBody));

                // 8b) save_event_modal
                root.open_event_modal(
                    EventSource::NoteBlock {
                        meeting_id,
                        is_enhanced: false,
                        block_idx: 0,
                    },
                    "Save Test".into(),
                    None,
                    false,
                    false,
                    cx,
                );
                enqueue_event_tracks(root);
                root.save_event_modal(cx);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::EventPopover));
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::EventModalBody));

                // 8c) delete_event_modal
                root.open_event_modal(
                    EventSource::NoteBlock {
                        meeting_id,
                        is_enhanced: false,
                        block_idx: 0,
                    },
                    "Delete Test".into(),
                    None,
                    false,
                    false,
                    cx,
                );
                enqueue_event_tracks(root);
                root.delete_event_modal(cx);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::EventPopover));
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::EventModalBody));

                // 8d) open_event_modal_source_note
                root.open_event_modal(
                    EventSource::NoteBlock {
                        meeting_id,
                        is_enhanced: false,
                        block_idx: 0,
                    },
                    "Open Source Test".into(),
                    None,
                    false,
                    false,
                    cx,
                );
                enqueue_event_tracks(root);
                root.open_event_modal_source_note(cx);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::EventPopover));
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::EventModalBody));

                // 8e) stale OverlayKind::EventPopover cleanup during key_down
                root.event_modal = None;
                root.push_overlay(OverlayKind::EventPopover, 0);
                enqueue_event_tracks(root);
                root.handle_key_down(&key_down_event("tab", None, false), window, cx);
                assert!(!root.overlays.contains(OverlayKind::EventPopover));
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::EventPopover));
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::EventModalBody));

                // 9) set_home_calendar_date / shift_home_calendar_day cancels HomeEventsList and resets offset
                root.home_events_scroll.set_offset(point(px(0.), px(-120.)));
                root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::HomeEventsList,
                    600.0,
                    -60.0,
                );
                assert!(root.smooth_scroll.is_animating(SmoothScrollId::HomeEventsList));
                let next_day = root.home_calendar_date + chrono::Duration::days(1);
                root.set_home_calendar_date(next_day, cx);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::HomeEventsList));
                assert!(root.home_events_scroll.offset().y.as_f32().abs() < 0.01);

                root.home_events_scroll.set_offset(point(px(0.), px(-84.)));
                root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::HomeEventsList,
                    600.0,
                    -60.0,
                );
                root.shift_home_calendar_day(-1, cx);
                assert!(!root.smooth_scroll.is_animating(SmoothScrollId::HomeEventsList));
                assert!(root.home_events_scroll.offset().y.as_f32().abs() < 0.01);
                assert!(!root.smooth_scroll.has_active_tracks());
            })
            .unwrap();
            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn compute_sticky_timestamp_matches_sorted_reference() {
        fn sorted_reference(
            marks: &HashMap<usize, (f32, String, bool)>,
            scroll_y: f32,
            scale: f32,
        ) -> Option<(usize, String, bool, f32)> {
            let mut ordered: Vec<(usize, f32, String, bool)> = marks
                .iter()
                .map(|(&idx, (content_y, ts, mic))| {
                    (
                        idx,
                        (*content_y - scroll_y) / scale + 11.0,
                        ts.clone(),
                        *mic,
                    )
                })
                .collect();
            ordered.sort_by_key(|(idx, _, _, _)| *idx);
            let pin_rest_rem = 11.0_f32;
            let ts_push_dist = 30.0_f32;
            let mut active: Option<(usize, usize, String, bool)> = None;
            for (pos, (idx, ts_rel_y, ts, mic)) in ordered.iter().enumerate() {
                if *ts_rel_y <= pin_rest_rem {
                    active = Some((pos, *idx, ts.clone(), *mic));
                } else {
                    break;
                }
            }
            active.map(|(pos, idx, ts, mic)| {
                let pin_y = if let Some((_, next_ts_y, _, _)) = ordered.get(pos + 1) {
                    (*next_ts_y - ts_push_dist).min(pin_rest_rem)
                } else {
                    pin_rest_rem
                };
                (idx, ts, mic, pin_y)
            })
        }

        let to_sorted_marks = |marks: &HashMap<usize, (f32, String, bool)>, scale: f32| {
            let mut v: Vec<crate::shell::transcript_card::TranscriptTsMark> = marks
                .iter()
                .map(|(&idx, (content_y_px, ts, mic))| {
                    crate::shell::transcript_card::TranscriptTsMark {
                        seg_idx: idx,
                        content_y_rem: *content_y_px / scale,
                        label: ts.clone(),
                        is_mic: *mic,
                    }
                })
                .collect();
            v.sort_by_key(|m| m.seg_idx);
            v
        };

        // 1) Empty map
        let empty: HashMap<usize, (f32, String, bool)> = HashMap::new();
        let empty_marks = to_sorted_marks(&empty, 1.0);
        assert_eq!(compute_sticky_timestamp_from_marks(&empty_marks, 0.0, 1.0), None);
        assert_eq!(
            compute_sticky_timestamp_from_marks(&empty_marks, 0.0, 1.0),
            sorted_reference(&empty, 0.0, 1.0)
        );

        // Unordered insertions representing monotonic transcript timestamps
        let mut marks: HashMap<usize, (f32, String, bool)> = HashMap::new();
        marks.insert(12, (360.0, "02:15".to_string(), false));
        marks.insert(0, (40.0, "00:00".to_string(), true));
        marks.insert(8, (220.0, "01:30".to_string(), true));
        marks.insert(4, (120.0, "00:45".to_string(), false));
        let sorted_marks_1x = to_sorted_marks(&marks, 1.0);

        // 2) All marks below pin_rest_rem (scroll_y = 0 -> first mark at 51.0 > 11.0)
        assert_eq!(compute_sticky_timestamp_from_marks(&sorted_marks_1x, 0.0, 1.0), None);
        assert_eq!(
            compute_sticky_timestamp_from_marks(&sorted_marks_1x, 0.0, 1.0),
            sorted_reference(&marks, 0.0, 1.0)
        );

        // 3) Active mark with next mark far below (no push-out: pin_y == 11.0)
        let res_rest = compute_sticky_timestamp_from_marks(&sorted_marks_1x, 140.0, 1.0);
        assert_eq!(res_rest, Some((4, "00:45".to_string(), false, 11.0)));
        assert_eq!(res_rest, sorted_reference(&marks, 140.0, 1.0));

        // 4) Active mark being pushed upward by next mark (next_ts_y = (220 - 200)/1 + 11 = 31.0 -> pin_y = 1.0)
        let res_push = compute_sticky_timestamp_from_marks(&sorted_marks_1x, 200.0, 1.0);
        assert_eq!(res_push, Some((4, "00:45".to_string(), false, 1.0)));
        assert_eq!(res_push, sorted_reference(&marks, 200.0, 1.0));

        // 5) Active mark is the final mark (no next timestamp -> pin_y == 11.0)
        let res_last = compute_sticky_timestamp_from_marks(&sorted_marks_1x, 500.0, 1.0);
        assert_eq!(res_last, Some((12, "02:15".to_string(), false, 11.0)));
        assert_eq!(res_last, sorted_reference(&marks, 500.0, 1.0));

        // 6) Non-1.0 UI scale across a sweep of scroll offsets
        for scale in [0.75_f32, 1.0, 1.25, 1.5] {
            let scaled_marks = to_sorted_marks(&marks, scale);
            for scroll_y in [0.0_f32, 39.5, 40.0, 110.0, 195.0, 219.0, 220.0, 345.0, 400.0] {
                let actual = compute_sticky_timestamp_from_marks(&scaled_marks, scroll_y, scale);
                let expected = sorted_reference(&marks, scroll_y, scale);
                match (actual, expected) {
                    (None, None) => {}
                    (Some((ai, al, am, ay)), Some((ei, el, em, ey))) => {
                        assert_eq!((ai, al, am), (ei, el, em), "meta mismatch at scroll_y={scroll_y}, scale={scale}");
                        assert!(
                            (ay - ey).abs() < 1e-4,
                            "pin_y mismatch at scroll_y={scroll_y}, scale={scale}: actual={ay}, expected={ey}"
                        );
                    }
                    (a, e) => panic!("mismatch at scroll_y={scroll_y}, scale={scale}: actual={a:?}, expected={e:?}"),
                }
            }
        }
    }

    #[test]
    fn scroll_animation_exp_settle_is_frame_rate_independent_and_clamped() {
        // At 60Hz, TAB_SCROLL_TAU matches SmoothScrollController's DECAY_RATE = 32.0
        // and STICKY_TS_TAU matches the original per-frame factor of 0.32.
        let dt_60 = 1.0_f32 / 60.0;
        let expected_tab_alpha = 1.0 - (-32.0_f32 * dt_60).exp();
        assert!((exp_settle_alpha(dt_60, TAB_SCROLL_TAU) - expected_tab_alpha).abs() < 1e-4);
        assert!((exp_settle_alpha(dt_60, STICKY_TS_TAU) - 0.32).abs() < 1e-4);

        // dt > 0.05 is clamped to 0.05.
        assert_eq!(
            exp_settle_alpha(0.5, TAB_SCROLL_TAU),
            exp_settle_alpha(SCROLL_ANIM_MAX_DT, TAB_SCROLL_TAU)
        );
        assert_eq!(
            exp_settle_alpha(0.5, STICKY_TS_TAU),
            exp_settle_alpha(SCROLL_ANIM_MAX_DT, STICKY_TS_TAU)
        );

        // Over the same wall-clock duration (0.20s = 6@30Hz = 12@60Hz = 24@120Hz),
        // 30Hz, 60Hz, and 120Hz reach the exact same value.
        for tau in [TAB_SCROLL_TAU, STICKY_TS_TAU] {
            let simulate = |hz: usize| {
                let dt = 1.0_f32 / hz as f32;
                let steps = (0.20 * hz as f32).round() as usize;
                let mut val = 0.0_f32;
                let target = 200.0_f32;
                for _ in 0..steps {
                    let alpha = exp_settle_alpha(dt, tau);
                    val += (target - val) * alpha;
                }
                val
            };
            let v30 = simulate(30);
            let v60 = simulate(60);
            let v120 = simulate(120);
            assert!((v30 - v60).abs() < 1e-2, "30Hz ({v30}) vs 60Hz ({v60})");
            assert!((v120 - v60).abs() < 1e-2, "120Hz ({v120}) vs 60Hz ({v60})");
        }
    }

    #[test]
    fn autoscroll_math_is_frame_rate_independent_clamped_and_stops_at_bounds() {
        // Deadzone (|dy| <= 10.0) produces zero speed and pauses scrolling.
        for dy in [-10.0_f32, -5.0, 0.0, 5.0, 10.0] {
            assert_eq!(autoscroll_speed_px_per_sec(dy.abs()), 0.0);
            assert!(!autoscroll_can_scroll(dy, -100.0, 500.0));
            assert_eq!(autoscroll_step(dy, -100.0, 500.0, 1.0 / 60.0), None);
        }

        // At 60Hz, step distance matches the original per-frame formula.
        let dy = 50.0_f32;
        let eff = dy - 10.0;
        let expected_60hz = (eff * 0.12 + eff * eff * 0.0014).min(64.0);
        let (next_y, keep_going) = autoscroll_step(dy, -100.0, 500.0, 1.0 / 60.0).unwrap();
        assert!(keep_going);
        assert!(((-100.0 - next_y) - expected_60hz).abs() < 1e-4);

        // Same wall-clock duration (0.2s) produces the same displacement at 30Hz, 60Hz, and 120Hz.
        let simulate_dist = |hz: usize| {
            let dt = 1.0_f32 / hz as f32;
            let steps = (0.2 * hz as f32).round() as usize;
            let mut y = 0.0_f32;
            for _ in 0..steps {
                if let Some((ny, _)) = autoscroll_step(60.0, y, 5000.0, dt) {
                    y = ny;
                }
            }
            -y
        };
        let d30 = simulate_dist(30);
        let d60 = simulate_dist(60);
        let d120 = simulate_dist(120);
        assert!((d30 - d60).abs() < 1e-2, "30Hz ({d30}) vs 60Hz ({d60})");
        assert!((d120 - d60).abs() < 1e-2, "120Hz ({d120}) vs 60Hz ({d60})");

        // dt > 0.05 is clamped to 0.05.
        assert_eq!(
            autoscroll_step(60.0, -100.0, 5000.0, 0.5),
            autoscroll_step(60.0, -100.0, 5000.0, SCROLL_ANIM_MAX_DT)
        );

        // Pinned at top (0.0) or bottom (-max_y) stops scrolling in that direction,
        // while reversing direction can scroll immediately.
        assert_eq!(autoscroll_step(-40.0, 0.0, 500.0, 1.0 / 60.0), None);
        assert!(autoscroll_step(40.0, 0.0, 500.0, 1.0 / 60.0).is_some());
        assert_eq!(autoscroll_step(40.0, -500.0, 500.0, 1.0 / 60.0), None);
        assert!(autoscroll_step(-40.0, -500.0, 500.0, 1.0 / 60.0).is_some());

        // Reaching the bottom bound snaps to -max_y and signals keep_going = false.
        let (bottom_y, bottom_keep) = autoscroll_step(200.0, -499.0, 500.0, 0.05).unwrap();
        assert_eq!(bottom_y, -500.0);
        assert!(!bottom_keep);
    }

    #[test]
    fn stored_scroll_animation_tasks_guard_settle_and_cancel_cleanly() {
        gpui_platform::headless().run(|cx| {
            let (win, space_id, folder_id, meeting_id) = setup_meeting_in_window(cx);

            win.update(cx, |root, window, cx| {
                // 1) animate_sticky_ts does NOT start outside NoteViewMode::Transcript
                root.view_mode = NoteViewMode::MyNotes;
                root.sticky_ts_display_y.set(26.0);
                root.sticky_ts_target_y.set(11.0);
                root.animate_sticky_ts(window, cx);
                assert!(!root.sticky_ts_animating);
                assert!(!root.sticky_ts_frame_scheduled);

                root.view_mode = NoteViewMode::Enhanced;
                root.animate_sticky_ts(window, cx);
                assert!(!root.sticky_ts_animating);
                assert!(!root.sticky_ts_frame_scheduled);

                // 2) animate_sticky_ts does NOT start in Transcript mode when diff.abs() < 0.35
                root.view_mode = NoteViewMode::Transcript;
                root.sticky_ts_display_y.set(11.2);
                root.sticky_ts_target_y.set(11.0);
                root.animate_sticky_ts(window, cx);
                assert!(!root.sticky_ts_animating);
                assert!(!root.sticky_ts_frame_scheduled);
                assert_eq!(root.sticky_ts_display_y.get(), 11.0);

                // 3) animate_sticky_ts arms frame-loop state in Transcript mode when diff.abs() >= 0.35
                //    and set_view_mode cancels it immediately so a pending step is a no-op.
                root.sticky_ts_display_y.set(26.0);
                root.sticky_ts_target_y.set(11.0);
                root.animate_sticky_ts(window, cx);
                assert!(root.sticky_ts_animating);
                assert!(root.sticky_ts_frame_scheduled);
                root.set_view_mode(NoteViewMode::MyNotes, cx);
                assert!(!root.sticky_ts_animating);
                assert!(root.sticky_ts_last_frame.is_none());
                assert!(!root.step_sticky_ts_frame(1.0 / 60.0, cx));

                // 4) animate_center_tab arms tab_scroll_animating and scroll_tabs/begin_tab_scroll cancel it
                for i in 0..5 {
                    let mid = root.store.create_meeting(
                        space_id,
                        Some(folder_id),
                        &format!("Tab {i}"),
                        0,
                        "",
                        0,
                        "",
                        "",
                    );
                    root.tabs.push(NoteTab {
                        meeting_id: mid,
                        title: format!("Tab {i}"),
                        pinned: false,
                    });
                    root.tab_widths.borrow_mut().insert(mid, 140.0);
                }
                root.tab_widths.borrow_mut().insert(meeting_id, 140.0);
                root.tab_viewport_width.set(240.0);
                let last_tab_id = root.tabs.last().unwrap().meeting_id;
                root.tab_scroll_offset = 0.0;
                root.animate_center_tab(last_tab_id, cx);
                assert!(root.tab_scroll_animating);
                root.scroll_tabs(10.0, 240.0, cx);
                assert!(!root.tab_scroll_animating);
                assert!(root.tab_scroll_last_frame.is_none());
                assert!(!root.step_tab_scroll_frame(1.0 / 60.0, cx));

                root.tab_scroll_offset = 0.0;
                root.animate_center_tab(last_tab_id, cx);
                assert!(root.tab_scroll_animating);
                root.begin_tab_scroll(50.0);
                assert!(!root.tab_scroll_animating);
                assert!(root.tab_scroll_last_frame.is_none());
                assert!(!root.step_tab_scroll_frame(1.0 / 60.0, cx));
                root.end_tab_scroll(cx);

                // 5) autoscroll starts paused in deadzone and stop_autoscroll clears both state & loop flags
                root.autoscroll = Some(AutoScrollState {
                    handle: root.meeting_scroll.clone(),
                    origin: point(px(100.0), px(100.0)),
                    cursor: point(px(100.0), px(100.0)),
                    started_at: Instant::now(),
                    dragged: false,
                });
                root.update_autoscroll_cursor(point(px(100.0), px(105.0)), window, cx);
                assert!(!root.autoscroll_animating);
                assert!(!root.autoscroll_frame_scheduled);
                root.stop_autoscroll(cx);
                assert!(root.autoscroll.is_none());
                assert!(!root.autoscroll_animating);
                assert!(root.autoscroll_last_frame.is_none());
                assert!(!root.step_autoscroll_frame(1.0 / 60.0, window, cx));

                // 6) Deterministically step both tab scroll and sticky timestamp frames until settled
                root.tab_scroll_offset = 0.0;
                root.animate_center_tab(last_tab_id, cx);
                assert!(root.tab_scroll_animating);
                let mut tab_frames = 0_u32;
                while root.step_tab_scroll_frame(1.0 / 60.0, cx) {
                    tab_frames += 1;
                    assert!(tab_frames < 120, "tab scroll animation failed to settle");
                }
                assert!(
                    !root.tab_scroll_animating,
                    "tab_scroll_animating should clear once settled"
                );
                assert!(root.tab_scroll_last_frame.is_none());
                assert!(
                    (root.tab_scroll_offset - root.tab_scroll_target).abs() < 0.5,
                    "tab_scroll_offset should settle at target"
                );

                root.view_mode = NoteViewMode::Transcript;
                root.sticky_ts_display_y.set(26.0);
                root.sticky_ts_target_y.set(11.0);
                root.animate_sticky_ts(window, cx);
                assert!(root.sticky_ts_animating);
                let mut ts_frames = 0_u32;
                while root.step_sticky_ts_frame(1.0 / 60.0, cx) {
                    ts_frames += 1;
                    assert!(ts_frames < 120, "sticky timestamp animation failed to settle");
                }
                assert!(
                    !root.sticky_ts_animating,
                    "sticky_ts_animating should clear once settled"
                );
                assert!(root.sticky_ts_last_frame.is_none());
                assert!(
                    (root.sticky_ts_display_y.get() - 11.0).abs() < 0.35,
                    "sticky_ts_display_y should settle at target"
                );
            })
            .unwrap();

            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn tab_wheel_scroll_math_accumulates_reverses_clamps_and_converges() {
        // 1) Rapid same-direction line deltas accumulate onto tab_scroll_target while animating.
        let t1 = next_tab_scroll_target(0.0, 0.0, false, 48.0, 300.0);
        assert_eq!(t1, 48.0);
        let t2 = next_tab_scroll_target(12.0, t1, true, 48.0, 300.0);
        assert_eq!(t2, 96.0);
        let t3 = next_tab_scroll_target(25.0, t2, true, 48.0, 300.0);
        assert_eq!(t3, 144.0);

        // 2) Mid-flight direction reversal resets base to current offset before adding delta.
        let reversed = next_tab_scroll_target(100.0, 240.0, true, -48.0, 300.0);
        assert_eq!(reversed, 52.0);
        let reversed_back = next_tab_scroll_target(80.0, 20.0, true, 48.0, 300.0);
        assert_eq!(reversed_back, 128.0);

        // 3) Clamping at [0.0, max].
        assert_eq!(next_tab_scroll_target(0.0, 0.0, false, -48.0, 300.0), 0.0);
        assert_eq!(next_tab_scroll_target(280.0, 280.0, false, 48.0, 300.0), 300.0);
        assert_eq!(next_tab_scroll_target(250.0, 300.0, true, 48.0, 300.0), 300.0);

        // 4) Live max_scroll shrink clamps both target and offset cleanly without overshoot.
        let (next_off, clamped_target, done) = step_tab_scroll_animation(120.0, 260.0, 100.0, 1.0 / 60.0);
        assert_eq!(clamped_target, 100.0);
        assert_eq!(next_off, 100.0);
        assert!(done);

        // 5) Large dt stalls are capped at SCROLL_ANIM_MAX_DT and NaN dt never produces NaN.
        let (stall_off, _, _) = step_tab_scroll_animation(0.0, 200.0, 500.0, 5.0);
        let (capped_off, _, _) = step_tab_scroll_animation(0.0, 200.0, 500.0, SCROLL_ANIM_MAX_DT);
        assert_eq!(stall_off, capped_off);
        let (nan_off, nan_target, nan_done) = step_tab_scroll_animation(10.0, 100.0, 500.0, f32::NAN);
        assert!(nan_off.is_finite() && nan_target.is_finite() && !nan_done);

        // 6) Frame-rate-independent convergence: 30Hz, 60Hz, and 120Hz reach identical positions
        //    over the same wall-clock duration and snap cleanly within 0.5px.
        let simulate_after = |hz: usize, duration_secs: f32| {
            let dt = 1.0_f32 / hz as f32;
            let steps = (duration_secs * hz as f32).round() as usize;
            let mut offset = 0.0_f32;
            let mut target = 144.0_f32;
            let mut done = false;
            for _ in 0..steps {
                if done {
                    break;
                }
                let (next_off, clamped_t, finished) =
                    step_tab_scroll_animation(offset, target, 500.0, dt);
                offset = next_off;
                target = clamped_t;
                done = finished;
            }
            (offset, done)
        };
        let wall_secs = 2.0_f32 / 30.0;
        let (o30, _) = simulate_after(30, wall_secs);
        let (o60, _) = simulate_after(60, wall_secs);
        let (o120, _) = simulate_after(120, wall_secs);
        assert!((o30 - o60).abs() < 1e-2, "30Hz ({o30}) vs 60Hz ({o60})");
        assert!((o120 - o60).abs() < 1e-2, "120Hz ({o120}) vs 60Hz ({o60})");
        assert!(o60 > 144.0 * 0.85, "expected ~88% settled by 67ms, got {o60}");

        // 7) Discrete wheel impulses (48px and 96px) settle within the 120-180ms window
        //    across 60Hz, 120Hz, and 240Hz display refresh rates.
        for impulse in [48.0_f32, 96.0_f32] {
            for hz in [60_usize, 120, 240] {
                let dt = 1.0_f32 / hz as f32;
                let mut offset = 0.0_f32;
                let mut target = impulse;
                let mut frames = 0_usize;
                loop {
                    let (next_off, clamped_t, finished) =
                        step_tab_scroll_animation(offset, target, 500.0, dt);
                    offset = next_off;
                    target = clamped_t;
                    frames += 1;
                    if finished {
                        break;
                    }
                    assert!(frames < 200, "failed to settle {impulse}px at {hz}Hz");
                }
                let elapsed_ms = (frames as f32) * dt * 1000.0;
                assert!(
                    (120.0..=180.0).contains(&elapsed_ms),
                    "expected 120..=180ms settle for {impulse}px at {hz}Hz, got {elapsed_ms:.1}ms ({frames} frames)"
                );
                assert_eq!(offset, impulse);
            }
        }
    }

    #[test]
    fn tab_wheel_animated_scroll_accumulates_reverses_and_cancels_on_pixel_delta() {
        gpui_platform::headless().run(|cx| {
            let (win, space_id, folder_id, meeting_id) = setup_meeting_in_window(cx);

            win.update(cx, |root, window, cx| {
                for i in 0..6 {
                    let mid = root.store.create_meeting(
                        space_id,
                        Some(folder_id),
                        &format!("Wheel Tab {i}"),
                        0,
                        "",
                        0,
                        "",
                        "",
                    );
                    root.tabs.push(NoteTab {
                        meeting_id: mid,
                        title: format!("Wheel Tab {i}"),
                        pinned: false,
                    });
                    root.tab_widths.borrow_mut().insert(mid, 140.0);
                }
                root.tab_widths.borrow_mut().insert(meeting_id, 140.0);
                root.tab_viewport_width.set(240.0);
                let max_scroll = root.max_tab_scroll(240.0);
                assert!(max_scroll > 200.0);

                // 1) Rapid discrete wheel ticks accumulate onto tab_scroll_target and schedule a frame.
                root.tab_scroll_offset = 0.0;
                root.tab_scroll_target = 0.0;
                root.scroll_tabs_animated(48.0, 240.0, window, cx);
                assert!(root.tab_scroll_animating);
                assert!(root.tab_scroll_frame_scheduled);
                assert_eq!(root.tab_scroll_target, 48.0);
                root.scroll_tabs_animated(48.0, 240.0, window, cx);
                assert_eq!(root.tab_scroll_target, 96.0);
                assert!(root.tab_scroll_animating);
                assert!(root.tab_scroll_frame_scheduled);

                // 2) Mid-flight direction reversal resets target from current tab_scroll_offset.
                root.tab_scroll_offset = 60.0;
                root.tab_scroll_target = 180.0;
                root.scroll_tabs_animated(-48.0, 240.0, window, cx);
                assert_eq!(root.tab_scroll_target, 12.0);
                assert!(root.tab_scroll_animating);

                // 3) Clamping at [0.0, max_scroll].
                root.scroll_tabs_animated(10_000.0, 240.0, window, cx);
                assert_eq!(root.tab_scroll_target, max_scroll);
                assert!(root.tab_scroll_animating);

                // 4) Active pointer drag is cleared by both scroll_tabs_animated and scroll_tabs.
                root.begin_tab_scroll(50.0);
                assert!(root.tab_scroll_drag.is_some());
                root.scroll_tabs_animated(48.0, 240.0, window, cx);
                assert!(root.tab_scroll_drag.is_none());
                assert!(root.tab_scroll_animating);

                root.begin_tab_scroll(50.0);
                assert!(root.tab_scroll_drag.is_some());
                root.tab_scroll_offset = 50.0;
                root.scroll_tabs(15.0, 240.0, cx);
                assert!(root.tab_scroll_drag.is_none());
                assert!(!root.tab_scroll_animating);
                assert_eq!(root.tab_scroll_offset, 65.0);
                assert_eq!(root.tab_scroll_target, 65.0);

                // 5) Discrete wheel tick at lower bound does not start an idle animation.
                root.tab_scroll_offset = 0.0;
                root.tab_scroll_target = 0.0;
                root.scroll_tabs_animated(-48.0, 240.0, window, cx);
                assert!(!root.tab_scroll_animating);
                assert_eq!(root.tab_scroll_offset, 0.0);

                // 6) Start an animated wheel scroll and step deterministically until settled.
                root.scroll_tabs_animated(96.0, 240.0, window, cx);
                assert!(root.tab_scroll_animating);
                assert_eq!(root.tab_scroll_target, 96.0);
                let mut frames = 0_u32;
                while root.step_tab_scroll_frame(1.0 / 60.0, cx) {
                    frames += 1;
                    assert!(frames < 60, "tab wheel scroll failed to settle");
                }
                assert!(
                    !root.tab_scroll_animating,
                    "tab_scroll_animating should clear once wheel scroll settles"
                );
                assert!(root.tab_scroll_last_frame.is_none());
                assert!(
                    (root.tab_scroll_offset - 96.0).abs() < 0.5,
                    "tab_scroll_offset should settle at 96.0, got {}",
                    root.tab_scroll_offset
                );
            })
            .unwrap();

            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn delete_confirm_modal_priority_and_copy_for_all_eight_targets() {
        use super::super::modals::DELETE_CONFIRM_MODAL_PRIORITY;

        // Above event_modal (1050), settings_modal (1060), transcript_card (1070), note_editor (1080)
        // and below tooltip (1100) and CreateModal (1150).
        assert!(DELETE_CONFIRM_MODAL_PRIORITY > 1080);
        assert!(DELETE_CONFIRM_MODAL_PRIORITY < 1100);

        let space_modal = DeleteConfirmModalState::new_space(1, "Work".into(), 2, 3);
        assert_eq!(space_modal.heading(), "Delete space");
        assert!(space_modal.message().contains("Work"));
        assert!(space_modal.message().contains("2 folders"));
        assert!(space_modal.message().contains("3 notes"));

        let space_singular = DeleteConfirmModalState::new_space(2, "Solo".into(), 1, 1);
        assert!(space_singular.message().contains("1 folder"));
        assert!(space_singular.message().contains("1 note"));

        let folder_modal = DeleteConfirmModalState::new_folder(10, "Q4 Planning".into());
        assert_eq!(folder_modal.heading(), "Delete folder");
        assert!(folder_modal.message().contains("Q4 Planning"));
        assert!(folder_modal.message().contains("remain in the parent space"));

        let seg_one = DeleteConfirmModalState::new_transcript_segments(vec![42]);
        assert_eq!(seg_one.heading(), "Delete transcript segment");
        assert!(seg_one.message().contains("1 transcript segment"));

        let seg_many = DeleteConfirmModalState::new_transcript_segments(vec![1, 2, 3]);
        assert_eq!(seg_many.heading(), "Delete transcript segments");
        assert!(seg_many.message().contains("3 transcript segments"));

        let clip_modal = DeleteConfirmModalState::new_speaker_sample(
            PathBuf::from("/tmp/7/sample_1.wav"),
            "Alice (2.4s clip)".into(),
        );
        assert_eq!(clip_modal.heading(), "Delete voice clip");
        assert!(clip_modal.message().contains("Alice (2.4s clip)"));

        let evt_modal = DeleteConfirmModalState::new_standalone_event(5, "Design Sync".into());
        assert_eq!(evt_modal.heading(), "Delete event");
        assert!(evt_modal.message().contains("Design Sync"));

        let dict_modal = DeleteConfirmModalState::new_dictionary_entry(9, "Komma".into());
        assert_eq!(dict_modal.heading(), "Delete dictionary entry");
        assert!(dict_modal.message().contains("Komma"));
    }

    #[test]
    fn all_six_deletion_flows_require_confirmation_before_mutating() {
        gpui_platform::headless().run(|cx| {
            let (win, space_id, folder_id, meeting_id) = setup_meeting_in_window(cx);

            // Create a temporary WAV file on disk to test SpeakerSample confirmation.
            let sample_path = std::env::temp_dir().join(format!(
                "komma-delete-confirm-test-{}.wav",
                std::process::id()
            ));
            std::fs::write(&sample_path, b"RIFFfakewav").expect("write temp wav");
            assert!(sample_path.exists());

            let sample_path_for_check = sample_path.clone();

            win.update(cx, |root, window, cx| {
                // Create a second space with 1 folder and 1 meeting for Space & Folder tests.
                let del_space_id = root.store.create_space("Archive", "folder", 0, "", "");
                let del_folder_id =
                    root.store
                        .create_folder(del_space_id, "Old Projects", "folder", 0, "", "");
                let del_meeting_id = root.store.create_meeting(
                    del_space_id,
                    Some(del_folder_id),
                    "Retro Note",
                    0,
                    "",
                    0,
                    "",
                    "",
                );
                root.spaces = root.store.spaces();
                root.folders = root.store.folders();
                root.meetings = root.store.meetings();

                // 1) Folder deletion via SidebarItemMenu keyboard Enter requires confirmation.
                root.toggle_sidebar_item_menu(
                    SidebarMenuTarget::Folder(del_folder_id),
                    10.0,
                    10.0,
                    cx,
                );
                // Move to index 1 (Delete) and press Enter.
                root.handle_key_down(&key_down_event("down", None, false), window, cx);
                root.handle_key_down(&key_down_event("enter", None, false), window, cx);
                assert_eq!(
                    root.overlays.top().map(|e| e.kind),
                    Some(OverlayKind::DeleteModal)
                );
                assert_eq!(
                    root.current_delete_modal_control(),
                    Some(DeleteModalControl::CancelButton)
                );
                assert!(
                    root.store.folders().iter().any(|f| f.id == del_folder_id),
                    "folder must not be deleted before confirmation"
                );
                let folder_msg = root.delete_modal.as_ref().unwrap().message();
                assert!(folder_msg.contains("Old Projects"));
                assert!(folder_msg.contains("remain in the parent space"));
                // Escape cancels without deleting.
                root.handle_key_down(&key_down_event("escape", None, false), window, cx);
                assert!(root.overlays.is_empty());
                assert!(root.store.folders().iter().any(|f| f.id == del_folder_id));

                // Re-open and confirm Folder deletion: folder removed, note stays in parent space.
                root.open_delete_folder_modal(del_folder_id, cx);
                root.handle_key_down(&key_down_event("tab", None, false), window, cx);
                assert_eq!(
                    root.current_delete_modal_control(),
                    Some(DeleteModalControl::ConfirmButton)
                );
                root.handle_key_down(&key_down_event("enter", None, false), window, cx);
                assert!(root.overlays.is_empty());
                assert!(!root.store.folders().iter().any(|f| f.id == del_folder_id));
                let kept_note = root
                    .store
                    .meetings()
                    .into_iter()
                    .find(|m| m.id == del_meeting_id)
                    .expect("meeting note must remain in parent space after folder deletion");
                assert_eq!(kept_note.space_id, del_space_id);
                assert_eq!(kept_note.folder_id, None);

                // 2) Space deletion via SidebarItemMenu keyboard Enter shows cascade counts and requires confirmation.
                let extra_folder_id =
                    root.store
                        .create_folder(del_space_id, "Subfolder", "folder", 0, "", "");
                root.folders = root.store.folders();
                root.toggle_sidebar_item_menu(
                    SidebarMenuTarget::Space(del_space_id),
                    10.0,
                    10.0,
                    cx,
                );
                // Index 0 = New folder, 1 = Rename, 2 = Delete.
                root.handle_key_down(&key_down_event("down", None, false), window, cx);
                root.handle_key_down(&key_down_event("down", None, false), window, cx);
                root.handle_key_down(&key_down_event("enter", None, false), window, cx);
                assert_eq!(
                    root.overlays.top().map(|e| e.kind),
                    Some(OverlayKind::DeleteModal)
                );
                assert_eq!(
                    root.current_delete_modal_control(),
                    Some(DeleteModalControl::CancelButton)
                );
                let space_msg = root.delete_modal.as_ref().unwrap().message();
                assert!(space_msg.contains("Archive"));
                assert!(space_msg.contains("1 folder"));
                assert!(space_msg.contains("1 note"));
                assert!(
                    root.store.spaces().iter().any(|s| s.id == del_space_id),
                    "space must not be deleted before confirmation"
                );
                // Cancel via Enter on CancelButton keeps space intact.
                root.handle_key_down(&key_down_event("enter", None, false), window, cx);
                assert!(root.store.spaces().iter().any(|s| s.id == del_space_id));
                assert!(root.store.folders().iter().any(|f| f.id == extra_folder_id));

                // Re-open and confirm Space deletion -> cascades folder & meeting.
                root.open_delete_space_modal(del_space_id, cx);
                root.handle_key_down(&key_down_event("right", None, false), window, cx);
                assert_eq!(
                    root.current_delete_modal_control(),
                    Some(DeleteModalControl::ConfirmButton)
                );
                root.handle_key_down(&key_down_event("space", None, false), window, cx);
                assert!(root.overlays.is_empty());
                assert!(!root.store.spaces().iter().any(|s| s.id == del_space_id));
                assert!(!root.store.folders().iter().any(|f| f.id == extra_folder_id));
                assert!(!root.store.meetings().iter().any(|m| m.id == del_meeting_id));

                // 3) TranscriptSegments deletion requires confirmation.
                let seg1_id = root.store.add_segment(
                    meeting_id,
                    crate::persist::SpeakerChannel::Mic,
                    "Me",
                    0,
                    "Hello",
                );
                let seg2_id = root.store.add_segment(
                    meeting_id,
                    crate::persist::SpeakerChannel::Mic,
                    "Me",
                    1000,
                    "World",
                );
                root.segments = root.store.segments_for_meeting(meeting_id);
                root.selected_segments.insert(seg1_id);
                root.selected_segments.insert(seg2_id);

                root.open_delete_selected_segments_modal(cx);
                assert_eq!(
                    root.overlays.top().map(|e| e.kind),
                    Some(OverlayKind::DeleteModal)
                );
                assert_eq!(root.store.segments_for_meeting(meeting_id).len(), 2);
                assert!(
                    root.delete_modal
                        .as_ref()
                        .unwrap()
                        .message()
                        .contains("2 transcript segments")
                );
                // Escape cancels without deleting segments.
                root.handle_key_down(&key_down_event("escape", None, false), window, cx);
                assert_eq!(root.store.segments_for_meeting(meeting_id).len(), 2);
                // Re-open and confirm -> segments removed.
                root.open_delete_selected_segments_modal(cx);
                root.confirm_delete_modal(cx);
                assert!(root.store.segments_for_meeting(meeting_id).is_empty());
                assert!(root.segments.is_empty());
                assert!(root.selected_segments.is_empty());

                // 4) StandaloneEvent deletion keeps event_modal open on cancel and closes it on confirm.
                let today = chrono::Local::now().date_naive();
                let ev_id = root.store.create_standalone_event(
                    "Launch Review",
                    &today.format("%Y-%m-%d").to_string(),
                    false,
                    false,
                );
                root.standalone_events = root.store.list_standalone_events();
                root.open_event_modal(
                    EventSource::Standalone(ev_id),
                    "Launch Review".into(),
                    Some(EventSchedule {
                        start_date: today,
                        end_date: None,
                        start_time: None,
                        end_time: None,
                    }),
                    false,
                    false,
                    cx,
                );
                // Simulate unsaved edit in event_modal title.
                root.event_modal.as_mut().unwrap().title =
                    TextFieldState::new("Launch Review Edited");
                root.open_delete_event_modal(cx);
                assert_eq!(
                    root.overlays.top().map(|e| e.kind),
                    Some(OverlayKind::DeleteModal)
                );
                assert!(root.overlays.contains(OverlayKind::EventPopover));
                assert!(root.event_modal.is_some());
                assert!(
                    root.store
                        .list_standalone_events()
                        .iter()
                        .any(|e| e.id == ev_id)
                );
                // Cancel via Escape returns focus to EventPopover with unsaved edits intact.
                root.handle_key_down(&key_down_event("escape", None, false), window, cx);
                assert_eq!(
                    root.overlays.top().map(|e| e.kind),
                    Some(OverlayKind::EventPopover)
                );
                assert_eq!(
                    root.event_modal.as_ref().unwrap().title.as_str(),
                    "Launch Review Edited"
                );
                assert!(
                    root.store
                        .list_standalone_events()
                        .iter()
                        .any(|e| e.id == ev_id)
                );
                // Re-open and confirm -> event deleted and both overlays closed.
                root.open_delete_event_modal(cx);
                root.confirm_delete_modal(cx);
                assert!(root.event_modal.is_none());
                assert!(root.overlays.is_empty());
                assert!(
                    !root
                        .store
                        .list_standalone_events()
                        .iter()
                        .any(|e| e.id == ev_id)
                );

                // 5) DictionaryEntry deletion inside SettingsModal keeps SettingsModal open on Dictionary tab.
                let dict_id = root
                    .store
                    .add_dictionary_entry("GPUI", "jee-pee-you-eye", "gpui");
                root.dictionary = root.store.dictionary_entries();
                root.toggle_settings(cx);
                root.set_settings_tab(SettingsTab::Dictionary, cx);
                // Tab until focused on DictDeleteEntry(dict_id), then press Enter.
                let mut guard = 0;
                while root.current_settings_modal_control()
                    != Some(SettingsModalControl::DictDeleteEntry(dict_id))
                {
                    root.handle_key_down(&key_down_event("tab", None, false), window, cx);
                    guard += 1;
                    assert!(guard < 20, "failed to reach DictDeleteEntry in focus ring");
                }
                root.handle_key_down(&key_down_event("enter", None, false), window, cx);
                assert_eq!(
                    root.overlays.top().map(|e| e.kind),
                    Some(OverlayKind::DeleteModal)
                );
                assert!(root.overlays.contains(OverlayKind::SettingsModal));
                assert!(root.settings_modal_open);
                assert_eq!(root.settings_tab, SettingsTab::Dictionary);
                assert!(
                    root.store
                        .dictionary_entries()
                        .iter()
                        .any(|d| d.id == dict_id),
                    "dictionary entry must not be deleted before confirmation"
                );
                // Cancel via Escape returns keyboard focus to SettingsModal on Dictionary tab.
                root.handle_key_down(&key_down_event("escape", None, false), window, cx);
                assert_eq!(
                    root.overlays.top().map(|e| e.kind),
                    Some(OverlayKind::SettingsModal)
                );
                assert!(root.settings_modal_open);
                assert_eq!(root.settings_tab, SettingsTab::Dictionary);
                assert!(
                    root.store
                        .dictionary_entries()
                        .iter()
                        .any(|d| d.id == dict_id)
                );
                // Re-open and confirm -> entry deleted while SettingsModal stays open on Dictionary tab.
                root.open_delete_dictionary_entry_modal(dict_id, cx);
                root.confirm_delete_modal(cx);
                assert!(root.settings_modal_open);
                assert_eq!(root.settings_tab, SettingsTab::Dictionary);
                assert_eq!(
                    root.overlays.top().map(|e| e.kind),
                    Some(OverlayKind::SettingsModal)
                );
                assert!(
                    !root
                        .store
                        .dictionary_entries()
                        .iter()
                        .any(|d| d.id == dict_id)
                );
                root.close_settings(cx);
                assert!(root.overlays.is_empty());

                // 6) SpeakerSample deletion does not remove WAV file until confirmed.
                root.open_delete_speaker_sample_modal(sample_path.clone(), cx);
                assert_eq!(
                    root.overlays.top().map(|e| e.kind),
                    Some(OverlayKind::DeleteModal)
                );
                assert!(
                    sample_path.exists(),
                    "WAV file must not be removed before confirmation"
                );
                // Cancel via Escape keeps WAV file on disk.
                root.handle_key_down(&key_down_event("escape", None, false), window, cx);
                assert!(sample_path.exists());
                // Re-open and confirm -> spawns background WAV deletion.
                root.open_delete_speaker_sample_modal(sample_path.clone(), cx);
                root.confirm_delete_modal(cx);
                assert!(root.overlays.is_empty());

                // Keep baseline space/folder/meeting intact.
                assert!(root.store.spaces().iter().any(|s| s.id == space_id));
                assert!(root.store.folders().iter().any(|f| f.id == folder_id));
                assert!(root.store.meetings().iter().any(|m| m.id == meeting_id));
            })
            .unwrap();

            // Wait briefly for the background WAV removal task to finish, then assert file is gone.
            cx.spawn(async move |cx| {
                for _ in 0..30 {
                    if !sample_path_for_check.exists() {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(20))
                        .await;
                }
                assert!(
                    !sample_path_for_check.exists(),
                    "WAV file should be deleted after confirmation"
                );
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn reduce_motion_persistence_and_default_system_mode() {
        let store = Store::open_in_memory();
        assert_eq!(store.get("ui.reduce_motion"), None);
        assert_eq!(
            store
                .get("ui.reduce_motion")
                .as_deref()
                .map(ReduceMotionMode::from_str)
                .unwrap_or(ReduceMotionMode::System),
            ReduceMotionMode::System
        );

        store.set("ui.reduce_motion", ReduceMotionMode::On.as_str());
        assert_eq!(store.get("ui.reduce_motion").as_deref(), Some("on"));
        assert_eq!(
            ReduceMotionMode::from_str(store.get("ui.reduce_motion").as_deref().unwrap()),
            ReduceMotionMode::On
        );

        store.set("ui.reduce_motion", ReduceMotionMode::Off.as_str());
        assert_eq!(store.get("ui.reduce_motion").as_deref(), Some("off"));
        assert_eq!(
            ReduceMotionMode::from_str(store.get("ui.reduce_motion").as_deref().unwrap()),
            ReduceMotionMode::Off
        );

        store.set("ui.reduce_motion", ReduceMotionMode::System.as_str());
        assert_eq!(store.get("ui.reduce_motion").as_deref(), Some("system"));
    }

    #[test]
    fn recording_poll_tick_suppresses_animation_only_redraws_under_reduced_motion() {
        // Normal motion: audio level changes or live indicator dots trigger redraws.
        assert!(RootView::should_notify_recording_tick(false, true, false, false, false));
        assert!(RootView::should_notify_recording_tick(false, false, false, true, false));

        // Reduced motion: level changes and live indicator presence alone do NOT trigger redraws.
        assert!(!RootView::should_notify_recording_tick(false, true, false, false, true));
        assert!(!RootView::should_notify_recording_tick(false, false, false, true, true));
        assert!(!RootView::should_notify_recording_tick(false, true, false, true, true));

        // Reduced motion: real transcript events and active-channel transitions DO trigger redraws.
        assert!(RootView::should_notify_recording_tick(true, false, false, false, true));
        assert!(RootView::should_notify_recording_tick(false, false, true, false, true));
    }

    #[test]
    fn reduced_motion_gates_caret_fades_menus_modals_and_settings_keyboard_ring() {
        gpui_platform::headless().run(|cx| {
            let (win, _space_id, _folder_id, _meeting_id) = setup_meeting_in_window(cx);

            win.update(cx, |root, window, cx| {
                // Enable reduced motion via Settings API and verify persistence.
                root.set_reduce_motion_mode(ReduceMotionMode::On, cx);
                assert!(root.reduced_motion_enabled());
                assert_eq!(root.store.get("ui.reduce_motion").as_deref(), Some("on"));

                // 1) Static caret visibility & no 530ms blink loop.
                root.caret_blink_epoch = Instant::now() - Duration::from_millis(700);
                assert!(
                    root.caret_visible(),
                    "caret must stay steadily visible under reduced motion"
                );
                root.sync_blink_loop(window, cx);
                assert!(
                    root.blink_task.is_none(),
                    "sync_blink_loop must not spawn 530ms timer under reduced motion"
                );

                // 2) animate_fade snaps directly to target without starting 16ms loop.
                root.animate_fade("test-fade-key", 1.0, cx);
                assert!(!root.fade_animating);
                assert_eq!(root.fade("test-fade-key"), 1.0);
                root.animate_fade("test-fade-key", 0.0, cx);
                assert!(!root.fade_animating);
                assert_eq!(root.fade("test-fade-key"), 0.0);

                // 3) Menu open/close snaps immediately and clears active_menu on close.
                root.toggle_menu(cx);
                assert!(root.menu_open);
                assert_eq!(root.menu_animation, 1.0);
                root.set_active_menu(Some(0), cx);
                assert_eq!(root.active_menu, Some(0));
                root.close_menu(cx);
                assert!(!root.menu_open);
                assert_eq!(root.menu_animation, 0.0);
                assert_eq!(
                    root.active_menu, None,
                    "close_menu must clear active_menu when snapping to 0.0"
                );

                // 4) Create modal open/close snaps immediately and cleans up create_modal.
                root.open_create_space_modal(cx);
                assert!(root.create_modal.is_some());
                assert_eq!(root.create_modal.as_ref().unwrap().progress, 1.0);
                root.close_create_modal(cx);
                assert!(
                    root.create_modal.is_none(),
                    "close_create_modal must clear create_modal when snapping to 0.0"
                );

                // 5) View mode and transcript panel transitions snap immediately.
                root.set_view_mode(NoteViewMode::Enhanced, cx);
                assert_eq!(root.view_mode_progress, 1.0);
                assert!(!root.view_mode_animating);
                root.toggle_transcript(cx);
                assert_eq!(root.transcript_progress, 1.0);
                assert!(!root.transcript_animating);

                // 6) Settings modal keyboard navigation reaches ReduceMotion controls and switches modes.
                root.toggle_settings(cx);
                let mut visited = Vec::new();
                for _ in 0..15 {
                    if let Some(ctrl) = root.current_settings_modal_control() {
                        visited.push(ctrl);
                        if ctrl == SettingsModalControl::ReduceMotionOff {
                            break;
                        }
                    }
                    root.handle_key_down(&key_down_event("tab", None, false), window, cx);
                }
                assert!(visited.contains(&SettingsModalControl::ReduceMotionSystem));
                assert!(visited.contains(&SettingsModalControl::ReduceMotionOn));
                assert!(visited.contains(&SettingsModalControl::ReduceMotionOff));

                // Activate Off via Enter key.
                assert_eq!(
                    root.current_settings_modal_control(),
                    Some(SettingsModalControl::ReduceMotionOff)
                );
                root.handle_key_down(&key_down_event("enter", None, false), window, cx);
                assert_eq!(root.reduce_motion_mode, ReduceMotionMode::Off);
                assert!(!root.reduced_motion_enabled());
                assert_eq!(root.store.get("ui.reduce_motion").as_deref(), Some("off"));

                // Left arrow moves to ReduceMotionOn, Space activates On and snaps active tracks.
                root.handle_key_down(&key_down_event("left", None, false), window, cx);
                assert_eq!(
                    root.current_settings_modal_control(),
                    Some(SettingsModalControl::ReduceMotionOn)
                );
                assert!(root.smooth_scroll.enqueue_mock_for_test(
                    SmoothScrollId::Meeting,
                    500.0,
                    -60.0
                ));
                assert!(root.smooth_scroll.has_active_tracks());
                root.handle_key_down(&key_down_event("space", None, false), window, cx);
                assert_eq!(root.reduce_motion_mode, ReduceMotionMode::On);
                assert!(root.reduced_motion_enabled());
                assert!(
                    !root.smooth_scroll.has_active_tracks(),
                    "enabling reduced motion must cancel active smooth scroll tracks"
                );

                // Left arrow moves to ReduceMotionSystem, Enter activates System.
                root.handle_key_down(&key_down_event("left", None, false), window, cx);
                assert_eq!(
                    root.current_settings_modal_control(),
                    Some(SettingsModalControl::ReduceMotionSystem)
                );
                root.handle_key_down(&key_down_event("enter", None, false), window, cx);
                assert_eq!(root.reduce_motion_mode, ReduceMotionMode::System);
                assert_eq!(root.store.get("ui.reduce_motion").as_deref(), Some("system"));

                // Verify System mode respects os_reduced_motion.
                root.os_reduced_motion = true;
                assert!(root.reduced_motion_enabled());
                root.os_reduced_motion = false;
                assert!(!root.reduced_motion_enabled());

                root.close_settings(cx);
            })
            .unwrap();

            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn refresh_os_reduced_motion_coalesces_overlapping_calls_into_single_followup() {
        let mut in_flight = false;
        let mut rerun_queued = false;

        // First call starts immediately.
        assert!(begin_os_reduced_motion_refresh(
            &mut in_flight,
            &mut rerun_queued
        ));
        assert!(in_flight);
        assert!(!rerun_queued);

        // Overlapping calls coalesce into a single queued follow-up rerun.
        for _ in 0..4 {
            assert!(!begin_os_reduced_motion_refresh(
                &mut in_flight,
                &mut rerun_queued
            ));
            assert!(in_flight);
            assert!(rerun_queued);
        }

        // Finishing the active probe signals exactly one follow-up rerun.
        assert!(finish_os_reduced_motion_refresh(
            &mut in_flight,
            &mut rerun_queued
        ));
        assert!(!in_flight);
        assert!(!rerun_queued);

        // Start the queued follow-up probe.
        assert!(begin_os_reduced_motion_refresh(
            &mut in_flight,
            &mut rerun_queued
        ));
        assert!(in_flight);
        assert!(!rerun_queued);

        // Completing the follow-up with no further arrivals schedules no additional probe.
        assert!(!finish_os_reduced_motion_refresh(
            &mut in_flight,
            &mut rerun_queued
        ));
        assert!(!in_flight);
        assert!(!rerun_queued);
    }

    #[test]
    fn refresh_os_reduced_motion_skips_non_system_modes_and_refreshes_on_system_switch() {
        gpui_platform::headless().run(|cx| {
            let (win, _space_id, _folder_id, _meeting_id) = setup_meeting_in_window(cx);

            win.update(cx, |root, _window, cx| {
                // Reset in-flight flags so we can observe mode-gating cleanly.
                root.os_reduced_motion_in_flight = false;
                root.os_reduced_motion_rerun_queued = false;

                // In On mode, refresh_os_reduced_motion must skip probing completely.
                root.set_reduce_motion_mode(ReduceMotionMode::On, cx);
                assert!(!root.os_reduced_motion_in_flight);
                assert!(!root.os_reduced_motion_rerun_queued);
                root.refresh_os_reduced_motion(cx);
                assert!(!root.os_reduced_motion_in_flight);
                assert!(!root.os_reduced_motion_rerun_queued);

                // In Off mode, refresh_os_reduced_motion must also skip probing completely.
                root.set_reduce_motion_mode(ReduceMotionMode::Off, cx);
                assert!(!root.os_reduced_motion_in_flight);
                assert!(!root.os_reduced_motion_rerun_queued);
                root.refresh_os_reduced_motion(cx);
                assert!(!root.os_reduced_motion_in_flight);
                assert!(!root.os_reduced_motion_rerun_queued);

                // Switching back to System must trigger a refresh so skipped probes do not leave stale state.
                let started = Instant::now();
                root.set_reduce_motion_mode(ReduceMotionMode::System, cx);
                let dispatch_elapsed = started.elapsed();

                if os_probe_should_run_in_background() {
                    assert!(
                        root.os_reduced_motion_in_flight,
                        "switching to System on Linux must launch a background probe"
                    );
                    assert!(!root.os_reduced_motion_rerun_queued);
                    assert!(
                        dispatch_elapsed < Duration::from_millis(5),
                        "UI-thread background dispatch should be sub-millisecond, got {dispatch_elapsed:?}"
                    );

                    // Overlapping focus refresh while in flight must coalesce rather than spawn concurrently.
                    let coalesce_started = Instant::now();
                    root.refresh_os_reduced_motion(cx);
                    let coalesce_elapsed = coalesce_started.elapsed();
                    assert!(root.os_reduced_motion_in_flight);
                    assert!(root.os_reduced_motion_rerun_queued);
                    assert!(
                        coalesce_elapsed < Duration::from_millis(5),
                        "coalesced refresh dispatch should be sub-millisecond, got {coalesce_elapsed:?}"
                    );

                    // Switching away from System while a probe is in flight must not keep rerunning
                    // once the in-flight probe settles.
                    root.set_reduce_motion_mode(ReduceMotionMode::Off, cx);
                    assert!(!root.reduced_motion_enabled());
                }
            })
            .unwrap();

            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn event_span_geometry_cache_key_normalization_and_scroll_invariance() {
        // Wrap width <= 10.0 normalizes to 0 so unmeasured/zero-width states share one key.
        let k_zero = EventSpanGeometryKey::new(2, "Meet @today", 0, (5, 11), 0.0, 1.0);
        let k_tiny = EventSpanGeometryKey::new(2, "Meet @today", 0, (5, 11), 10.0, 1.0);
        let k_wide = EventSpanGeometryKey::new(2, "Meet @today", 0, (5, 11), 420.0, 1.0);
        assert_eq!(k_zero.wrap_width_bits, 0);
        assert_eq!(k_zero, k_tiny);
        assert_ne!(k_zero, k_wide);

        // Changing any dimension invalidates the key.
        assert_ne!(
            k_wide,
            EventSpanGeometryKey::new(3, "Meet @today", 0, (5, 11), 420.0, 1.0)
        );
        assert_ne!(
            k_wide,
            EventSpanGeometryKey::new(2, "Meet @tomorrow", 0, (5, 11), 420.0, 1.0)
        );
        assert_ne!(
            k_wide,
            EventSpanGeometryKey::new(2, "Meet @today", 1, (5, 11), 420.0, 1.0)
        );
        assert_ne!(
            k_wide,
            EventSpanGeometryKey::new(2, "Meet @today", 0, (5, 12), 420.0, 1.0)
        );
        assert_ne!(
            k_wide,
            EventSpanGeometryKey::new(2, "Meet @today", 0, (5, 11), 420.0, 1.25)
        );

        // Block-local geometry hit-tests identically across scrolled (ox, oy) origins.
        let geom = CachedEventSpanGeometry {
            key: k_wide,
            x0: 40.0,
            y0: 0.0,
            x1: 120.0,
            y1: 0.0,
            line_h: 22.0,
        };
        assert_eq!(geom.hit_test(100.0, 200.0, 160.0, 210.0), Some((140.0, 228.0)));
        assert_eq!(geom.hit_test(100.0, 50.0, 160.0, 60.0), Some((140.0, 78.0)));
        assert_eq!(geom.hit_test(100.0, 50.0, 130.0, 60.0), None);
    }

    #[test]
    fn event_popover_dirty_tracking_incremental_cache_and_geometry_invalidation() {
        gpui_platform::headless().run(|cx| {
            crate::theme::init(cx, Some(crate::theme::ThemeMode::Light));
            let db_path = std::env::temp_dir().join(format!(
                "komma_event_popover_dirty_test_{}.db",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let store = Store::open_at(&db_path);
            let space_id = store.spaces().first().map(|s| s.id).unwrap_or(1);
            let m1_id = store.create_meeting(
                space_id,
                None,
                "Sprint Planning",
                1_700_000_000,
                "",
                0,
                "@event [2026-08-10 10:00-11:00] Kickoff\n",
                "",
            );
            let m2_id = store.create_meeting(
                space_id,
                None,
                "Design Sync",
                1_700_000_001,
                "",
                0,
                "@event [2026-08-10 14:00-15:00] Critique\n",
                "",
            );
            let s1_id = store.create_standalone_event(
                "Dentist",
                "2026-08-10 16:00-17:00",
                false,
                false,
            );

            let view = cx.new(|cx| RootView::new(cx, store));
            view.update(cx, |root, cx| {
                // Initial build populates both cache and date index.
                root.rebuild_home_scheduled_cache();
                assert!(!root.home_events_dirty);
                assert_eq!(root.home_scheduled_cache.len(), 3);
                let day = chrono::NaiveDate::from_ymd_opt(2026, 8, 10).unwrap();
                assert_eq!(
                    root.home_scheduled_date_index
                        .peers_on_date(&root.home_scheduled_cache, day, None)
                        .len(),
                    3
                );

                // 1) No-op dismiss on existing NoteBlock returns false, leaves cache clean,
                //    and does not rewrite SQLite.
                let mut clean_modal = EventModalState::from_item(
                    EventSource::NoteBlock {
                        meeting_id: m1_id,
                        is_enhanced: false,
                        block_idx: 0,
                    },
                    "Kickoff".to_string(),
                    crate::events::EventSchedule::parse("2026-08-10 10:00-11:00"),
                    false,
                    false,
                );
                assert!(!root.persist_event_modal(&mut clean_modal));
                assert!(!root.home_events_dirty);

                // 2) Edit-then-revert also returns false and leaves cache clean.
                clean_modal.start_hour = 12;
                assert!(clean_modal.is_dirty());
                clean_modal.start_hour = 10;
                assert!(!clean_modal.is_dirty());
                assert!(!root.persist_event_modal(&mut clean_modal));
                assert!(!root.home_events_dirty);

                // 3) Real NoteBlock edit returns true, updates cache + date index incrementally,
                //    keeps home_events_dirty == false, and matches full collect_scheduled_home_items.
                clean_modal.start_hour = 11;
                clean_modal.end_hour = 12;
                assert!(root.persist_event_modal(&mut clean_modal));
                assert!(!root.home_events_dirty);
                let full_after_note = collect_scheduled_home_items(
                    &root.meetings,
                    &root.standalone_events,
                    &root.spaces,
                    &root.folders,
                );
                assert_eq!(root.home_scheduled_cache, full_after_note);
                assert_eq!(
                    root.home_scheduled_date_index,
                    ScheduledDateIndex::from_items(&full_after_note)
                );

                // 4) Real Standalone edit updates incrementally with full parity.
                let mut standalone_modal = EventModalState::from_item(
                    EventSource::Standalone(s1_id),
                    "Dentist".to_string(),
                    crate::events::EventSchedule::parse("2026-08-10 16:00-17:00"),
                    false,
                    false,
                );
                standalone_modal.start_date =
                    chrono::NaiveDate::from_ymd_opt(2026, 8, 12).unwrap();
                assert!(root.persist_event_modal(&mut standalone_modal));
                assert!(!root.home_events_dirty);
                let full_after_standalone = collect_scheduled_home_items(
                    &root.meetings,
                    &root.standalone_events,
                    &root.spaces,
                    &root.folders,
                );
                assert_eq!(root.home_scheduled_cache, full_after_standalone);
                assert_eq!(
                    root.home_scheduled_date_index,
                    ScheduledDateIndex::from_items(&full_after_standalone)
                );

                // 5) New standalone event (source: None) with empty title does nothing;
                //    non-empty title creates and incrementally inserts.
                let mut empty_new = EventModalState::new_standalone(day);
                assert!(!root.persist_event_modal(&mut empty_new));
                let mut valid_new = EventModalState::new_standalone(day);
                valid_new.title = TextFieldState::new("Lunch".to_string());
                assert!(root.persist_event_modal(&mut valid_new));
                assert!(!root.home_events_dirty);
                let full_after_create = collect_scheduled_home_items(
                    &root.meetings,
                    &root.standalone_events,
                    &root.spaces,
                    &root.folders,
                );
                assert_eq!(root.home_scheduled_cache, full_after_create);
                assert_eq!(
                    root.home_scheduled_date_index,
                    ScheduledDateIndex::from_items(&full_after_create)
                );

                // 6) invalidate_note_block_layout clears event_span_geometry_cache.
                let dummy_key = EventSpanGeometryKey::new(0, "a @today", 0, (2, 8), 300.0, 1.0);
                root.event_span_geometry_cache.borrow_mut().insert(
                    0,
                    CachedEventSpanGeometry {
                        key: dummy_key,
                        x0: 10.0,
                        y0: 0.0,
                        x1: 50.0,
                        y1: 0.0,
                        line_h: 22.0,
                    },
                );
                assert_eq!(root.event_span_geometry_cache.borrow().len(), 1);
                root.invalidate_note_block_layout();
                assert!(root.event_span_geometry_cache.borrow().is_empty());

                let _ = cx;
            });

            let _ = std::fs::remove_file(&db_path);
            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn resolve_text_input_focused_combines_foreground_and_self_state() {
        assert!(resolve_text_input_focused(
            ForegroundFocusState::ExternalTextInput,
            false
        ));
        assert!(resolve_text_input_focused(
            ForegroundFocusState::ExternalTextInput,
            true
        ));
        assert!(!resolve_text_input_focused(
            ForegroundFocusState::ExternalNonInput,
            true
        ));
        assert!(!resolve_text_input_focused(
            ForegroundFocusState::ExternalNonInput,
            false
        ));
        assert!(resolve_text_input_focused(
            ForegroundFocusState::SelfApp,
            true
        ));
        assert!(!resolve_text_input_focused(
            ForegroundFocusState::SelfApp,
            false
        ));
    }

    #[test]
    fn resolve_voice_typing_model_path_uses_cached_readiness_without_disk_io() {
        gpui_platform::headless().run(|cx| {
            let store = Store::open_in_memory();
            let view = cx.new(|cx| RootView::new(cx, store));

            view.update(cx, |root, _cx| {
                root.model_readiness.clear();
                root.model_readiness_loaded = true;
                assert_eq!(root.resolve_voice_typing_model_path(), None);

                root.model_readiness
                    .insert(COHERE_NANO_Q4_ID.to_string(), true);
                let q4 = root
                    .resolve_voice_typing_model_path()
                    .expect("cohere q4 should resolve from cache");
                assert!(q4.ends_with(models::files_for_model(COHERE_NANO_Q4_ID)[0].filename));

                // Parakeet takes priority over Cohere when both are ready in cache.
                root.model_readiness
                    .insert(PARAKEET_V3_ID.to_string(), true);
                let parakeet = root
                    .resolve_voice_typing_model_path()
                    .expect("parakeet should take priority");
                assert!(
                    parakeet.ends_with(models::files_for_model(PARAKEET_V3_ID)[0].filename)
                );
            });

            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn rapid_hotkey_transitions_update_session_and_cancel_cleanly() {
        gpui_platform::headless().run(|cx| {
            theme::init(cx, Some(theme::ThemeMode::Dark));
            let store = Store::open_in_memory();
            let view = cx.new(|cx| RootView::new(cx, store));

            view.update(cx, |root, cx| {
                root.voice_typing_enabled = true;
                root.model_readiness_loaded = true;
                root.model_readiness
                    .insert(PARAKEET_V3_ID.to_string(), true);

                // 1) HoldStart -> HandsFreeToggle promotes hold session to hands-free
                root.handle_voice_typing_hotkey(VoiceTypingHotkeyEvent::HoldStart, cx);
                assert!(root.voice_typing_session.as_ref().is_some_and(|s| !s.hands_free));
                root.handle_voice_typing_hotkey(VoiceTypingHotkeyEvent::HandsFreeToggle, cx);
                assert!(root.voice_typing_session.as_ref().is_some_and(|s| s.hands_free));

                // HoldRelease while hands-free is ignored
                root.handle_voice_typing_hotkey(VoiceTypingHotkeyEvent::HoldRelease, cx);
                assert!(root.voice_typing_session.is_some());

                // 2) Cancel clears session and increments cancel_gen
                let prev_gen = root.voice_typing_cancel_gen;
                root.handle_voice_typing_hotkey(VoiceTypingHotkeyEvent::Cancel, cx);
                assert!(root.voice_typing_session.is_none());
                assert!(!root.voice_typing_transcribing);
                assert_eq!(root.voice_typing_cancel_gen, prev_gen.wrapping_add(1));

                // 3) HoldStart -> HoldRelease transitions to transcribing without stuck session
                root.handle_voice_typing_hotkey(VoiceTypingHotkeyEvent::HoldStart, cx);
                assert!(root.voice_typing_session.is_some());
                root.handle_voice_typing_hotkey(VoiceTypingHotkeyEvent::HoldRelease, cx);
                assert!(root.voice_typing_session.is_none());
                assert!(root.voice_typing_transcribing);

                // Cleanup
                root.handle_voice_typing_hotkey(VoiceTypingHotkeyEvent::Cancel, cx);
                assert!(!root.voice_typing_transcribing);
            });

            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn regression_external_calendar_incremental_updates_avoid_full_reload() {
        let src = include_str!("root.rs");
        let tests_start = src
            .find("#[cfg(test)]")
            .expect("test module must exist in root.rs");
        let prod = &src[..tests_start];

        let extract_fn = |sig: &str| -> &str {
            let start = prod
                .find(sig)
                .unwrap_or_else(|| panic!("missing function signature: {sig}"));
            let rest = &prod[start..];
            let end = rest[1..]
                .find("\n    pub fn ")
                .or_else(|| rest[1..].find("\n    fn "))
                .map(|i| i + 1)
                .unwrap_or(rest.len());
            &rest[..end]
        };

        let link_fn = extract_fn("pub fn open_or_create_note_for_external_event(");
        assert!(
            !link_fn.contains("list_external_calendar_events"),
            "Regression: open_or_create_note_for_external_event must update linked_meeting_id in memory instead of calling list_external_calendar_events"
        );
        assert!(
            link_fn.contains("link_external_event_in_memory("),
            "open_or_create_note_for_external_event should update self.external_calendar_events in memory"
        );

        let delete_fn = extract_fn("pub fn delete_calendar_feed(");
        assert!(
            !delete_fn.contains("list_external_calendar_events"),
            "Regression: delete_calendar_feed must use retain instead of calling list_external_calendar_events"
        );
        assert!(
            delete_fn.contains("self.external_calendar_events.retain("),
            "delete_calendar_feed must retain non-matching feed_id entries in memory"
        );

        let toggle_fn = extract_fn("pub fn toggle_calendar_feed_enabled(");
        assert!(
            toggle_fn.contains("if enabled")
                && toggle_fn.contains("self.external_calendar_events.retain("),
            "toggle_calendar_feed_enabled must reload only when enabling and use retain when disabling"
        );

        let sync_fn = extract_fn("fn spawn_calendar_feeds_sync(");
        let list_calls = sync_fn.matches("list_calendar_feeds()").count();
        assert_eq!(
            list_calls, 1,
            "spawn_calendar_feeds_sync must call list_calendar_feeds() exactly once (after the per-feed loop), found {list_calls}"
        );
    }

    #[test]
    fn external_calendar_incremental_link_toggle_and_delete_behavior() {
        gpui_platform::headless().run(|cx| {
            theme::init(cx, Some(theme::ThemeMode::Dark));
            let store = Store::open_in_memory();
            let feed_a = store.create_calendar_feed("Work", "https://example.com/a.ics", 1);
            let feed_b = store.create_calendar_feed("Personal", "https://example.com/b.ics", 2);
            store.replace_external_events_for_feed(
                feed_a.id,
                &[
                    (
                        "uid-a1".into(),
                        "Design Review".into(),
                        "2026-06-15 10:00-11:00".into(),
                        "Room A".into(),
                        "Long description A".into(),
                    ),
                    (
                        "uid-a2".into(),
                        "Sprint Demo".into(),
                        "2026-06-15 15:00-16:00".into(),
                        "Room B".into(),
                        "Long description B".into(),
                    ),
                ],
            );
            store.replace_external_events_for_feed(
                feed_b.id,
                &[(
                    "uid-b1".into(),
                    "Dentist".into(),
                    "2026-06-16 09:00-09:30".into(),
                    "Clinic".into(),
                    "Bring card".into(),
                )],
            );

            let view = cx.new(|cx| RootView::new(cx, store));
            view.update(cx, |root, cx| {
                assert_eq!(root.external_calendar_events.len(), 3);

                // 1) Link single external event to a new note -> updates in memory without full reload
                let ev = root
                    .external_calendar_events
                    .iter()
                    .find(|e| e.title == "Design Review")
                    .cloned()
                    .expect("Design Review event");
                root.open_or_create_note_for_external_event(
                    ev.id,
                    ev.feed_id,
                    None,
                    ev.title.clone(),
                    Some(ev.schedule.clone()),
                    cx,
                );
                let updated = root
                    .external_calendar_events
                    .iter()
                    .find(|e| e.id == ev.id)
                    .expect("linked event still present");
                let linked_mid = updated
                    .linked_meeting_id
                    .expect("linked_meeting_id updated in memory");
                // Rebuilding Home schedule must hide the duplicate external row
                root.rebuild_home_scheduled_cache();
                assert!(
                    !root.home_scheduled_cache.iter().any(|item| matches!(
                        item.source,
                        EventSource::External { event_id, .. } if event_id == ev.id
                    )),
                    "linked external event should be hidden from Home schedule"
                );
                assert!(
                    root.meetings.iter().any(|m| m.id == linked_mid),
                    "linked meeting must exist in root.meetings"
                );

                // 2) Disabling feed_a removes its events in memory while keeping feed_b
                root.toggle_calendar_feed_enabled(feed_a.id, false, cx);
                assert_eq!(root.external_calendar_events.len(), 1);
                assert_eq!(root.external_calendar_events[0].feed_id, feed_b.id);

                // 3) Re-enabling feed_a reloads its events including the persisted link
                root.toggle_calendar_feed_enabled(feed_a.id, true, cx);
                assert_eq!(root.external_calendar_events.len(), 3);
                let reloaded = root
                    .external_calendar_events
                    .iter()
                    .find(|e| e.id == ev.id)
                    .expect("reloaded event");
                assert_eq!(reloaded.linked_meeting_id, Some(linked_mid));

                // 4) Deleting feed_b removes its events in memory while keeping feed_a
                root.delete_calendar_feed(feed_b.id, cx);
                assert_eq!(root.external_calendar_events.len(), 2);
                assert!(root
                    .external_calendar_events
                    .iter()
                    .all(|e| e.feed_id == feed_a.id));
            });

            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn link_external_event_in_memory_under_1ms_at_10k_events() {
        let schedule = EventSchedule::parse("2026-06-15 10:00-11:00").expect("valid schedule");
        let mut events: Vec<PreparedExternalCalendarEvent> = (1..=10_000i64)
            .map(|id| PreparedExternalCalendarEvent {
                id,
                feed_id: (id % 5) + 1,
                title: format!("Event {id}"),
                schedule: schedule.clone(),
                linked_meeting_id: None,
            })
            .collect();

        let started = Instant::now();
        let found = link_external_event_in_memory(&mut events, 9_999, 777);
        let elapsed = started.elapsed();

        assert!(found);
        assert_eq!(events[9_998].linked_meeting_id, Some(777));
        assert!(
            elapsed < Duration::from_millis(1),
            "in-memory link update at 10k events took {elapsed:?}, expected < 1ms"
        );
    }

    fn make_test_fetched_feed(cal_name: &str, uid: &str, title: &str) -> calendar_sync::FetchedIcsFeed {
        let schedule = EventSchedule::parse("2026-06-15 10:00-11:00").expect("valid schedule");
        calendar_sync::FetchedIcsFeed {
            cal_name: Some(cal_name.to_string()),
            events: vec![calendar_sync::ParsedIcsEvent {
                uid: uid.to_string(),
                title: title.to_string(),
                schedule,
                location: "Room 1".to_string(),
                description: "Test".to_string(),
            }],
        }
    }

    #[test]
    fn calendar_sync_streams_fast_feeds_before_slow_feed_finishes() {
        use std::sync::atomic::{AtomicBool, Ordering};

        gpui_platform::headless().run(|cx| {
            theme::init(cx, Some(theme::ThemeMode::Dark));
            let store = Store::open_in_memory();
            let f1 = store.create_calendar_feed("Fast 1", "https://example.com/fast1.ics", 0);
            let f2 = store.create_calendar_feed("Fast 2", "https://example.com/fast2.ics", 1);
            let f3 = store.create_calendar_feed("Fast 3", "https://example.com/fast3.ics", 2);
            let f4 = store.create_calendar_feed("Slow 4", "https://example.com/slow4.ics", 3);

            let slow_finished = Arc::new(AtomicBool::new(false));
            let slow_finished_cb = Arc::clone(&slow_finished);

            let view = cx.new(|cx| {
                let mut root = RootView::new(cx, store);
                root.cal_feed_fetcher_override = Some(Arc::new(move |url: &str| match url {
                    "https://example.com/fast1.ics" => {
                        std::thread::sleep(Duration::from_millis(150));
                        Ok(make_test_fetched_feed("Fast 1", "u1", "Fast Event 1"))
                    }
                    "https://example.com/fast2.ics" => {
                        std::thread::sleep(Duration::from_millis(200));
                        Ok(make_test_fetched_feed("Fast 2", "u2", "Fast Event 2"))
                    }
                    "https://example.com/fast3.ics" => {
                        std::thread::sleep(Duration::from_millis(250));
                        Ok(make_test_fetched_feed("Fast 3", "u3", "Fast Event 3"))
                    }
                    "https://example.com/slow4.ics" => {
                        std::thread::sleep(Duration::from_millis(1200));
                        slow_finished_cb.store(true, Ordering::SeqCst);
                        Ok(make_test_fetched_feed("Slow 4", "u4", "Slow Event 4"))
                    }
                    other => Err(format!("unexpected url: {other}")),
                }));
                root
            });

            let started = Instant::now();
            view.update(cx, |root, cx| {
                root.sync_all_calendar_feeds(cx);
                assert!(root.is_calendar_syncing());
                assert!(root.is_calendar_feed_syncing(f1.id));
                assert!(root.is_calendar_feed_syncing(f4.id));
            });

            let view_poll = view.clone();
            let slow_finished_poll = Arc::clone(&slow_finished);
            cx.spawn(async move |cx| {
                // Wait until all 3 fast feeds have streamed to the UI thread
                let mut fast_done_elapsed = None;
                let deadline = Instant::now() + Duration::from_secs(5);
                while Instant::now() < deadline {
                    let all_three_ready = cx.update(|cx| {
                        view_poll.read_with(cx, |root, _| {
                            let has_f1 = root.external_calendar_events.iter().any(|e| e.feed_id == f1.id);
                            let has_f2 = root.external_calendar_events.iter().any(|e| e.feed_id == f2.id);
                            let has_f3 = root.external_calendar_events.iter().any(|e| e.feed_id == f3.id);
                            has_f1 && has_f2 && has_f3
                        })
                    });
                    if all_three_ready {
                        fast_done_elapsed = Some(started.elapsed());
                        break;
                    }
                    cx.background_executor().timer(Duration::from_millis(15)).await;
                }

                let elapsed = fast_done_elapsed.expect("all 3 fast feeds should complete");
                assert!(
                    elapsed < Duration::from_millis(600),
                    "expected all 3 fast feeds to stream well before slow feed finishes, took {elapsed:?}"
                );
                assert!(
                    !slow_finished_poll.load(Ordering::SeqCst),
                    "slow feed should still be in flight when fast feeds are persisted and visible"
                );
                cx.update(|cx| {
                    view_poll.read_with(cx, |root, _| {
                        assert!(root.is_calendar_syncing(), "global syncing indicator must remain active while slow feed is in flight");
                        assert!(!root.is_calendar_feed_syncing(f1.id));
                        assert!(!root.is_calendar_feed_syncing(f2.id));
                        assert!(!root.is_calendar_feed_syncing(f3.id));
                        assert!(root.is_calendar_feed_syncing(f4.id));
                        assert_eq!(root.external_calendar_events.len(), 3);
                    });
                });

                // Now wait for the slow feed to finish as well
                let deadline = Instant::now() + Duration::from_secs(5);
                while Instant::now() < deadline {
                    let done = cx.update(|cx| {
                        view_poll.read_with(cx, |root, _| !root.is_calendar_syncing())
                    });
                    if done {
                        break;
                    }
                    cx.background_executor().timer(Duration::from_millis(20)).await;
                }

                cx.update(|cx| {
                    view_poll.read_with(cx, |root, _| {
                        assert!(!root.is_calendar_syncing());
                        assert_eq!(root.external_calendar_events.len(), 4);
                        assert!(root.external_calendar_events.iter().any(|e| e.feed_id == f4.id));
                    });
                    cx.quit();
                });
            })
            .detach();
        });
    }

    #[test]
    fn calendar_sync_enforces_bounded_concurrency_and_per_feed_deduplication() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        gpui_platform::headless().run(|cx| {
            theme::init(cx, Some(theme::ThemeMode::Dark));
            let store = Store::open_in_memory();
            let mut feed_ids = Vec::new();
            for i in 0..6 {
                let f = store.create_calendar_feed(
                    &format!("Feed {i}"),
                    &format!("https://example.com/feed-{i}.ics"),
                    i as u32,
                );
                feed_ids.push(f.id);
            }

            let active = Arc::new(AtomicUsize::new(0));
            let max_active = Arc::new(AtomicUsize::new(0));
            let fetch_counts: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));

            let active_cb = Arc::clone(&active);
            let max_active_cb = Arc::clone(&max_active);
            let counts_cb = Arc::clone(&fetch_counts);

            let view = cx.new(|cx| {
                let mut root = RootView::new(cx, store);
                root.cal_feed_fetcher_override = Some(Arc::new(move |url: &str| {
                    let cur = active_cb.fetch_add(1, Ordering::SeqCst) + 1;
                    max_active_cb.fetch_max(cur, Ordering::SeqCst);
                    {
                        let mut map = counts_cb.lock().unwrap();
                        *map.entry(url.to_string()).or_insert(0) += 1;
                    }
                    std::thread::sleep(Duration::from_millis(120));
                    active_cb.fetch_sub(1, Ordering::SeqCst);
                    Ok(make_test_fetched_feed("Cal", url, "Event"))
                }));
                root
            });

            view.update(cx, |root, cx| {
                // Trigger Sync all 3 times and per-feed sync while active — must deduplicate!
                root.sync_all_calendar_feeds(cx);
                root.sync_all_calendar_feeds(cx);
                root.sync_all_calendar_feeds(cx);
                root.sync_calendar_feed_by_id(feed_ids[0], cx);
                root.sync_calendar_feed_by_id(feed_ids[5], cx);
                assert!(root.is_calendar_syncing());
                assert_eq!(root.cal_sync_in_flight.len(), calendar_sync::MAX_CONCURRENT_FEED_SYNCS);
                assert_eq!(root.cal_sync_queue.len(), 2);
            });

            let view_poll = view.clone();
            let max_active_poll = Arc::clone(&max_active);
            let counts_poll = Arc::clone(&fetch_counts);
            cx.spawn(async move |cx| {
                let deadline = Instant::now() + Duration::from_secs(5);
                while Instant::now() < deadline {
                    let done = cx.update(|cx| {
                        view_poll.read_with(cx, |root, _| !root.is_calendar_syncing())
                    });
                    if done {
                        break;
                    }
                    cx.background_executor().timer(Duration::from_millis(15)).await;
                }

                let observed_max = max_active_poll.load(Ordering::SeqCst);
                assert!(
                    observed_max >= 2 && observed_max <= calendar_sync::MAX_CONCURRENT_FEED_SYNCS,
                    "expected bounded concurrency in [2, {}], observed {observed_max}",
                    calendar_sync::MAX_CONCURRENT_FEED_SYNCS
                );

                let counts = counts_poll.lock().unwrap();
                assert_eq!(counts.len(), 6);
                for i in 0..6 {
                    let url = format!("https://example.com/feed-{i}.ics");
                    assert_eq!(
                        counts.get(&url).copied().unwrap_or(0),
                        1,
                        "expected exactly 1 fetch for {url}"
                    );
                }

                cx.update(|cx| {
                    view_poll.read_with(cx, |root, _| {
                        assert!(!root.is_calendar_syncing());
                        assert_eq!(root.external_calendar_events.len(), 6);
                    });
                    cx.quit();
                });
            })
            .detach();
        });
    }

    #[test]
    fn adding_new_feed_during_sync_starts_immediately_without_clearing_syncing_early() {
        use std::sync::mpsc;

        gpui_platform::headless().run(|cx| {
            theme::init(cx, Some(theme::ThemeMode::Dark));
            let store = Store::open_in_memory();
            let slow_feed = store.create_calendar_feed("Slow", "https://example.com/slow.ics", 0);

            let (release_tx, release_rx) = mpsc::channel::<()>();
            let release_rx = Arc::new(Mutex::new(release_rx));
            let release_rx_cb = Arc::clone(&release_rx);

            let view = cx.new(|cx| {
                let mut root = RootView::new(cx, store);
                root.cal_feed_fetcher_override = Some(Arc::new(move |url: &str| match url {
                    "https://example.com/slow.ics" => {
                        let _ = release_rx_cb
                            .lock()
                            .unwrap()
                            .recv_timeout(Duration::from_secs(5));
                        Ok(make_test_fetched_feed("Slow", "u-slow", "Slow Event"))
                    }
                    "https://example.com/new.ics" => {
                        std::thread::sleep(Duration::from_millis(40));
                        Ok(make_test_fetched_feed("New", "u-new", "New Event"))
                    }
                    other => Err(format!("unexpected url: {other}")),
                }));
                root
            });

            let new_feed_id = view.update(cx, |root, cx| {
                root.sync_calendar_feed_by_id(slow_feed.id, cx);
                assert!(root.is_calendar_syncing());

                // Add a new feed while slow_feed is still in flight
                root.cal_feed_name_input = TextFieldState::new("New");
                root.cal_feed_url_input = TextFieldState::new("https://example.com/new.ics");
                root.add_calendar_feed_from_input(cx);
                let new_id = root
                    .calendar_feeds
                    .iter()
                    .find(|f| f.url == "https://example.com/new.ics")
                    .expect("new feed created")
                    .id;
                assert!(root.is_calendar_feed_syncing(new_id));
                assert!(root.is_calendar_feed_syncing(slow_feed.id));
                new_id
            });

            let view_poll = view.clone();
            cx.spawn(async move |cx| {
                // Wait for the newly added feed to finish while slow_feed is still blocked
                let deadline = Instant::now() + Duration::from_secs(3);
                while Instant::now() < deadline {
                    let new_done = cx.update(|cx| {
                        view_poll.read_with(cx, |root, _| {
                            !root.is_calendar_feed_syncing(new_feed_id)
                                && root
                                    .external_calendar_events
                                    .iter()
                                    .any(|e| e.feed_id == new_feed_id)
                        })
                    });
                    if new_done {
                        break;
                    }
                    cx.background_executor().timer(Duration::from_millis(15)).await;
                }

                // New feed is done, but slow_feed is still in flight so global syncing must stay true!
                cx.update(|cx| {
                    view_poll.read_with(cx, |root, _| {
                        assert!(
                            root.external_calendar_events
                                .iter()
                                .any(|e| e.feed_id == new_feed_id),
                            "new feed should complete immediately without waiting for slow feed"
                        );
                        assert!(
                            root.is_calendar_syncing(),
                            "global syncing must not clear early while slow feed is still in flight"
                        );
                        assert!(root.is_calendar_feed_syncing(slow_feed.id));
                    });
                });

                // Unblock slow_feed and verify syncing finishes cleanly
                let _ = release_tx.send(());
                let deadline = Instant::now() + Duration::from_secs(3);
                while Instant::now() < deadline {
                    let done = cx.update(|cx| {
                        view_poll.read_with(cx, |root, _| !root.is_calendar_syncing())
                    });
                    if done {
                        break;
                    }
                    cx.background_executor().timer(Duration::from_millis(15)).await;
                }

                cx.update(|cx| {
                    view_poll.read_with(cx, |root, _| {
                        assert!(!root.is_calendar_syncing());
                        assert_eq!(root.external_calendar_events.len(), 2);
                    });
                    cx.quit();
                });
            })
            .detach();
        });
    }

    #[test]
    fn deleting_feed_in_flight_does_not_recreate_space_or_write_orphaned_events() {
        use std::sync::mpsc;

        gpui_platform::headless().run(|cx| {
            theme::init(cx, Some(theme::ThemeMode::Dark));
            let store = Store::open_in_memory();
            let doomed = store.create_calendar_feed("Doomed", "https://example.com/doomed.ics", 0);

            let (entered_tx, entered_rx) = mpsc::channel::<()>();
            let (release_tx, release_rx) = mpsc::channel::<()>();
            let release_rx = Arc::new(Mutex::new(release_rx));
            let release_rx_cb = Arc::clone(&release_rx);
            let entered_tx = Arc::new(Mutex::new(entered_tx));
            let entered_tx_cb = Arc::clone(&entered_tx);

            let view = cx.new(|cx| {
                let mut root = RootView::new(cx, store);
                root.cal_feed_fetcher_override = Some(Arc::new(move |_url: &str| {
                    let _ = entered_tx_cb.lock().unwrap().send(());
                    let _ = release_rx_cb
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(5));
                    Ok(make_test_fetched_feed(
                        "Doomed Space",
                        "u-doomed",
                        "Orphan Event",
                    ))
                }));
                root
            });

            let initial_space_count = view.update(cx, |root, cx| {
                let count = root.spaces.len();
                root.sync_calendar_feed_by_id(doomed.id, cx);
                assert!(root.is_calendar_syncing());
                count
            });

            let view_poll = view.clone();
            cx.spawn(async move |cx| {
                // Wait until background fetch has actually started
                cx.background_executor()
                    .spawn(async move {
                        let _ = entered_rx.recv_timeout(Duration::from_secs(3));
                    })
                    .await;

                // Delete the feed while its fetch is in flight, then unblock the fetch
                cx.update(|cx| {
                    view_poll.update(cx, |root, cx| {
                        root.delete_calendar_feed(doomed.id, cx);
                        assert!(!root.is_calendar_syncing());
                    });
                });
                let _ = release_tx.send(());

                // Wait until the background task finishes and clears cal_sync_in_flight
                let deadline = Instant::now() + Duration::from_secs(3);
                while Instant::now() < deadline {
                    let finished = cx.update(|cx| {
                        view_poll.read_with(cx, |root, _| root.cal_sync_in_flight.is_empty())
                    });
                    if finished {
                        break;
                    }
                    cx.background_executor().timer(Duration::from_millis(15)).await;
                }

                cx.update(|cx| {
                    view_poll.read_with(cx, |root, _| {
                        assert!(root.cal_sync_in_flight.is_empty());
                        assert!(!root.is_calendar_syncing());
                        assert!(root.calendar_feeds.is_empty());
                        assert!(root.external_calendar_events.is_empty());
                        assert!(root.store.list_external_calendar_events().is_empty());
                        assert_eq!(
                            root.spaces.len(),
                            initial_space_count,
                            "deleting a feed in flight must not create a Space when its fetch finishes"
                        );
                    });
                    cx.quit();
                });
            })
            .detach();
        });
    }
}

