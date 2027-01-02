//! Compact Settings modal with full-height left sidebar and Models-style
//! elevated cards + dashed dividers for Theme and UI Scale controls.

use std::collections::{HashMap, HashSet};

use gpui::{
    AnyElement, FontWeight, MouseButton, PathBuilder, ScrollHandle, WeakEntity, Window, canvas,
    deferred, div, point, prelude::*, px, rgba, svg,
};

use super::ClickableControl;
use super::overlay_manager::SettingsModalControl;
use super::paint_in_layer;
use super::render_dashed_divider;
use super::root::RootView;
use super::smooth_scroll::{
    SmoothScrollId, smooth_scroll_wrapper, stop_propagation_while_scrollable,
};
use super::text_field::{TextFieldState, render_text_field_content};
use crate::icons::ICON_TRASH;
use crate::persist::{DictionaryEntry, VoiceTypingReplacement};
use crate::reduced_motion::ReduceMotionMode;
use crate::theme::{FONT_MONO, FONT_SERIF, FONT_UI, Theme, ThemeMode, lerp_rgb, rem, with_alpha};
use crate::voice_typing::{ShortcutBinding, ShortcutChord, VoiceTypingAction, VoiceTypingShortcuts};

#[derive(Clone, Debug)]
pub struct RemovingVoiceTypingShortcut {
    pub action: VoiceTypingAction,
    pub idx: usize,
    pub binding: ShortcutBinding,
    pub fade_key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    Appearance,
    Dictionary,
    VoiceTyping,
    Calendar,
    Billing,
    Updates,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalFeedField {
    None,
    Name,
    Url,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceTypingSubpage {
    Main,
    KeyboardShortcuts,
    Replacements,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepField {
    Trigger,
    Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DictField {
    Term,
    Hint,
    Aliases,
}

pub const UI_SCALE_STEPS: &[f32] = &[
    0.85, 0.90, 0.95, 1.00, 1.05, 1.10, 1.15, 1.25, 1.35, 1.50, 1.75, 2.00,
];
pub const UI_SCALE_MIN: f32 = UI_SCALE_STEPS[0];
pub const UI_SCALE_MAX: f32 = UI_SCALE_STEPS[UI_SCALE_STEPS.len() - 1];

/// Clamp a persisted or requested UI scale factor to the supported `UI_SCALE_STEPS` range.
#[inline]
pub fn clamp_ui_scale(scale: f32) -> f32 {
    scale.clamp(UI_SCALE_MIN, UI_SCALE_MAX)
}

const APPEARANCE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-width="1.5">
		<path stroke-linejoin="round" d="m2 11l.1.05a9 9 0 0 0 4.025.95h11.75a9 9 0 0 0 4.025-.95L22 11" />
		<path stroke-linejoin="round" d="m4.5 11.75l1.456-5.724c.28-1.102.42-1.653.68-1.993a1.97 1.97 0 0 1 1.96-.743c.411.085.862.412 1.765 1.065c.472.342.708.514.956.607c.441.166.925.166 1.366 0c.248-.093.484-.265.957-.607c.902-.653 1.353-.98 1.764-1.065a1.97 1.97 0 0 1 1.96.743c.26.34.4.891.68 1.993L19.5 11.75m-2.5 9a3 3 0 1 0 0-6a3 3 0 0 0 0 6m-10 0a3 3 0 1 0 0-6a3 3 0 0 0 0 6" />
		<path d="M10 17.75h4m-12 0h2m16 0h2M5.5 9h12.996" />
	</g>
</svg>"#;

const THEME_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-width="1.5" d="M17.58 9.71a6 6 0 0 0-7.16 3.58m7.16-3.58A6 6 0 1 1 12 19.972M17.58 9.71a6 6 0 1 0-11.16 0m4 3.58A6 6 0 0 0 10 15.5c0 1.777.773 3.374 2 4.472m-1.58-6.682a6.01 6.01 0 0 1-4-3.58m0 0A6 6 0 1 0 12 19.972" />
</svg>"#;

const UI_SCALE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5" d="M7.367 12.171L9.501 14V4.25a1.75 1.75 0 1 1 3.5 0V9.5l2.988.478c1.929.289 2.893.434 3.572.84c1.122.673 1.935 1.682 1.935 3.156c0 1.026-.254 1.715-.87 3.565c-.392 1.174-.587 1.76-.906 2.225a4 4 0 0 1-2.192 1.58c-.542.156-1.16.156-2.398.156h-1.05c-1.644 0-2.467 0-3.2-.302a4 4 0 0 1-.384-.183C9.8 20.637 9.281 20 8.244 18.722l-3.358-4.134a1.74 1.74 0 0 1 2.481-2.417M16 4.5h4m-4 0c0 .56 1.494 1.607 2 2m-2-2c0-.56 1.494-1.607 2-2m-11.5 2h-4m4 0c0 .56-1.494 1.607-2 2m2-2c0-.56-1.494-1.607-2-2" />
</svg>"#;

const LIGHT_MODE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 20 20">
	<path d="M0 0h20v20H0z" fill="none" />
	<path fill="currentColor" d="M10 2a.75.75 0 0 1 .75.75v1.5a.75.75 0 0 1-1.5 0v-1.5A.75.75 0 0 1 10 2m0 13a.75.75 0 0 1 .75.75v1.5a.75.75 0 0 1-1.5 0v-1.5A.75.75 0 0 1 10 15m0-8a3 3 0 1 0 0 6a3 3 0 0 0 0-6m5.657-1.596a.75.75 0 1 0-1.06-1.06l-1.061 1.06a.75.75 0 0 0 1.06 1.06zm-9.193 9.192a.75.75 0 1 0-1.06-1.06l-1.06 1.06a.75.75 0 0 0 1.06 1.06zM18 10a.75.75 0 0 1-.75.75h-1.5a.75.75 0 0 1 0-1.5h1.5A.75.75 0 0 1 18 10M5 10a.75.75 0 0 1-.75.75h-1.5a.75.75 0 0 1 0-1.5h1.5A.75.75 0 0 1 5 10m9.596 5.657a.75.75 0 0 0 1.06-1.06l-1.06-1.061a.75.75 0 1 0-1.06 1.06zM5.404 6.464a.75.75 0 0 0 1.06-1.06l-1.06-1.06a.75.75 0 1 0-1.061 1.06z" />
</svg>"#;

const DARK_MODE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 20 20">
	<path d="M0 0h20v20H0z" fill="none" />
	<path fill="currentColor" fill-rule="evenodd" d="M7.455 2.004a.75.75 0 0 1 .26.77a7 7 0 0 0 9.958 7.967a.75.75 0 0 1 1.067.853A8.5 8.5 0 1 1 6.647 1.921a.75.75 0 0 1 .808.083" clip-rule="evenodd" />
</svg>"#;

const TAB_BAR_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5">
		<rect width="18" height="16" x="3" y="4" rx="3" />
		<path d="M3 9h18M9 4v5m6-5v5" />
	</g>
</svg>"#;

const TRAY_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5">
		<rect width="18" height="16" x="3" y="4" rx="3" />
		<path d="M3 15h18M15 17.5h2" />
	</g>
</svg>"#;

const REDUCE_MOTION_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5">
		<circle cx="15.5" cy="12" r="5" />
		<path d="M8.5 7.5a5 5 0 0 0 0 9M4 9.5a3 3 0 0 0 0 5" />
	</g>
</svg>"#;

const DICTIONARY_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5">
		<path d="M6 9H4.571C3.57 9 3.068 9 2.702 8.77a1.5 1.5 0 0 1-.472-.472C2 7.932 2 7.431 2 6.428V5a2 2 0 1 1 4 0zm0 0v10a2 2 0 0 0 2 2m0 0h11.143c.798 0 1.197 0 1.518-.112a2 2 0 0 0 1.227-1.227c.112-.321.112-.72.112-1.518c0-.599 0-.898-.084-1.138a1.5 1.5 0 0 0-.92-.92C20.754 16 20.455 16 19.856 16H13c-1.414 0-2.121 0-2.56.44C10 16.878 10 17.585 10 19a2 2 0 0 1-2 2" />
		<path d="M4 3h10c2.357 0 3.535 0 4.268.732S19 5.643 19 8v8m-9-9h5m-5 4h3" />
	</g>
</svg>"#;

const ARROW_UP_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="2.2" d="M12 5.5V19m6-8s-4.419-6-6-6s-6 6-6 6" />
</svg>"#;

const VOICE_TYPING_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5">
		<path d="M16 11a4 4 0 0 1-8 0V6a4 4 0 0 1 4-4m0 16v4m0 0h3m-3 0H9" />
		<path d="M19 12a6.543 6.543 0 0 1-6.52 6h-.96A6.543 6.543 0 0 1 5 12m13.5-9.5v5m0 0H17m1.5 0H20M21.5 3a1 1 0 0 0-1-1h-4a1 1 0 0 0-1 1" />
	</g>
</svg>"#;

const KEYBOARD_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-width="1.5">
		<path d="M14.5 7h-5c-3.287 0-4.931 0-6.038.908a4 4 0 0 0-.554.554C2 9.57 2 11.212 2 14.5s0 4.931.908 6.038a4 4 0 0 0 .554.554C4.57 22 6.212 22 9.5 22h5c3.288 0 4.931 0 6.038-.908q.304-.25.554-.554C22 19.43 22 17.788 22 14.5c0-3.287 0-4.931-.908-6.038a4 4 0 0 0-.554-.554C19.43 7 17.788 7 14.5 7Z" />
		<path stroke-linejoin="round" d="M12 7V5a1 1 0 0 1 1-1a1 1 0 0 0 1-1V2M7 12h1m3.5 0h1m3.5 0h1M7 17h10" />
	</g>
</svg>"#;

const VT_HOLD_TO_TALK_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5">
		<path d="M16.25 22.001c.03-1.865-.037-1.48.115-1.954c.153-.475.743-1.299 1.109-2.349c1.022-2.938.478-4.144-1.036-5.08c-1.596-.987-3.206-1.37-4.617-1.248V6.734c0-.962-.546-1.705-1.51-1.705c-.963 0-1.449.838-1.449 1.8l.05 4.835m-.017 10.337v-.668c0-.785-.258-1.12-1.348-2.697c-1.202-1.738-1.197-1.82-1.472-2.578c-.049-.353-.347-1.178.757-2.328l2.08-2.066m0 3.527v-3.527" />
		<path d="M6.497 6.023c-.066-.92.5-2.74 2.054-3.5c.64-.39 2.398-.993 4.08.081c1.656 1.06 1.768 2.62 1.873 3.409" />
	</g>
</svg>"#;

const VT_HANDS_FREE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5">
		<path d="M18.5 11.5V8.75a1.75 1.75 0 1 1 3.5 0v6.05a7.2 7.2 0 0 1-7.2 7.2h-2.741M8 14l-2.385-2.782a2.06 2.06 0 0 0-1.56-.718h-.136a1.919 1.919 0 0 0-1.597 2.983l3.46 5.189A7.47 7.47 0 0 0 12 22" />
		<path d="M18.5 8.5V5.75a1.75 1.75 0 1 0-3.5 0v4.75m0 0V3.75a1.75 1.75 0 1 0-3.5 0V10m0 0V5.75a1.75 1.75 0 1 0-3.5 0V14" />
	</g>
</svg>"#;

const VT_PASTE_LAST_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5">
		<path d="M19.502 13h-9m7-3s3 2.21 3 3c0 .791-3 3-3 3M13.998 2h-5a1.5 1.5 0 1 0 0 3h5a1.5 1.5 0 1 0 0-3" />
		<path d="M15.498 3.5c1.554.047 2.48.22 3.121.862c.572.572.772 1.37.842 2.638M7.498 3.5c-1.553.047-2.48.22-3.121.862c-.879.879-.879 2.293-.879 5.121V16c0 2.828 0 4.243.879 5.121C5.255 22 6.67 22 9.498 22h4c2.829 0 4.243 0 5.121-.879c.49-.49.707-1.146.803-2.12" />
	</g>
</svg>"#;

const VT_OPEN_HISTORY_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5" d="M11 6.008h6M11 10h6m-6 4h3m5 8a2 2 0 0 0 2-2V8c0-2.828 0-4.243-.879-5.121C19.243 2 17.828 2 15 2h-2c-2.828 0-4.243 0-5.121.879C7 3.757 7 5.172 7 8v10m12 4a2 2 0 0 1-2-2c0-.943 0-1.414-.293-1.707S15.943 18 15 18H7m12 4H5a2 2 0 0 1-2-2c0-.943 0-1.414-.293-1.707S4.057 18 5 18h2" />
</svg>"#;

const VT_CANCEL_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5" d="M12 18v4m0-4h-.48A6.543 6.543 0 0 1 5 12m7 6h.48c1.54 0 2.963-.534 4.087-1.433M12 22h3m-3 0H9m10-10a6.5 6.5 0 0 1-.65 2.35M8.354 4.354A4 4 0 0 1 16 6v5q-.001.464-.101.899M8 8v3a4 4 0 0 0 6.284 3.284M2 2l20 20" />
</svg>"#;

fn voice_typing_action_icon(action: VoiceTypingAction) -> &'static [u8] {
    match action {
        VoiceTypingAction::HoldToTalk => VT_HOLD_TO_TALK_SVG,
        VoiceTypingAction::HandsFree => VT_HANDS_FREE_SVG,
        VoiceTypingAction::PasteLastDictation => VT_PASTE_LAST_SVG,
        VoiceTypingAction::OpenHistory => VT_OPEN_HISTORY_SVG,
        VoiceTypingAction::CancelVoiceTyping => VT_CANCEL_SVG,
    }
}

const CHEVRON_RIGHT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.7" d="M9 6s6 4.419 6 6s-6 6-6 6" />
</svg>"#;

const CHEVRON_LEFT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.7" d="M15 6s-6 4.419-6 6s6 6 6 6" />
</svg>"#;

const CLOSE_X_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" d="M17 7L7 17M7 7l10 10" />
</svg>"#;

const VT_REPLACE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5" d="M9.663 20.111C10 19.607 10 18.904 10 17.5s0-2.107-.337-2.611a2 2 0 0 0-.552-.552C8.607 14 7.904 14 6.5 14s-2.107 0-2.611.337a2 2 0 0 0-.552.552C3 15.393 3 16.096 3 17.5s0 2.107.337 2.611a2 2 0 0 0 .552.552C4.393 21 5.096 21 6.5 21s2.107 0 2.611-.337a2 2 0 0 0 .552-.552M19.556 3c.247.051.45.13.628.249c.225.15.417.342.567.567c.12.178.198.38.249.628M19.556 10c.247-.051.45-.13.628-.249a2 2 0 0 0 .567-.567c.12-.178.198-.38.249-.628m-7-4.112c.051-.247.13-.45.249-.628a2 2 0 0 1 .567-.567c.178-.12.38-.198.628-.249m0 7a1.7 1.7 0 0 1-.628-.249a2.1 2.1 0 0 1-.567-.567A1.7 1.7 0 0 1 14 8.556M4 7.5S5.841 10 6.5 10S9 7.5 9 7.5m-2.5 1v-2c0-.464 0-.697.026-.892a3 3 0 0 1 2.582-2.582C9.303 3 9.536 3 10 3" />
</svg>"#;

const VT_LANGUAGES_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5">
		<path d="M3.497 5h4.5m0 0h5.5m-5.5 0V3.5m-3 10c2.5-2 5.5-6 6-8.5m-4.5 2.5c.5 1.5 2.5 4 3.5 4.5" />
		<path d="M4.997 13.5c2.5-2 5.5-6 6-8.5m.5 15.5l2.662-6.21c.786-1.834 1.179-2.75 1.838-2.75c.66 0 1.053.916 1.839 2.75l2.661 6.21m-7-4h5" />
	</g>
</svg>"#;

const VT_MIC_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5">
		<path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z" />
		<path d="M19 10v2a7 7 0 0 1-14 0v-2m7 9v3m-3 0h6" />
	</g>
</svg>"#;

const CHEVRON_DOWN_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" d="m6 9l6 6l6-6" />
</svg>"#;

const CHECK_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" d="M5 13l4 4L19 7" />
</svg>"#;

#[allow(clippy::too_many_arguments)]
pub fn render_settings_modal(
    t: &Theme,
    root: WeakEntity<RootView>,
    active_tab: SettingsTab,
    mode: ThemeMode,
    ui_scale: f32,
    hide_tab_bar: bool,
    close_to_tray: bool,
    reduce_motion_mode: ReduceMotionMode,
    dictionary: &[DictionaryEntry],
    voice_typing_enabled: bool,
    voice_typing_macos_permissions: Option<crate::voice_typing_os::MacOsVoiceTypingPermissions>,
    voice_typing_subpage: VoiceTypingSubpage,
    voice_typing_shortcuts: &VoiceTypingShortcuts,
    voice_typing_recording: Option<(VoiceTypingAction, Option<usize>)>,
    voice_typing_recording_keys: &[String],
    voice_typing_removing: &[RemovingVoiceTypingShortcut],
    voice_typing_shortcut_error: Option<&str>,
    voice_typing_replacements: &[VoiceTypingReplacement],
    rep_trigger: &TextFieldState,
    rep_value: &TextFieldState,
    rep_focus: RepField,
    voice_typing_languages: &[String],
    voice_typing_mic: Option<&str>,
    audio_inputs: &[String],
    lang_picker_open: bool,
    mic_picker_open: bool,
    appearance_scroll: &ScrollHandle,
    dict_panel_scroll: &ScrollHandle,
    dict_scroll: &ScrollHandle,
    voice_typing_scroll: &ScrollHandle,
    calendar_scroll: &ScrollHandle,
    vt_lang_scroll: &ScrollHandle,
    vt_mic_scroll: &ScrollHandle,
    calendar_feeds: &[crate::persist::CalendarFeedRecord],
    cal_feed_name: &TextFieldState,
    cal_feed_url: &TextFieldState,
    cal_feed_focus: CalFeedField,
    cal_syncing_feeds: &HashSet<i64>,
    cal_status_msg: Option<&str>,
    dict_term: &TextFieldState,
    dict_hint: &TextFieldState,
    dict_aliases: &TextFieldState,
    dict_focus: DictField,
    license_snap: &crate::license::LicenseSnapshot,
    license_field: &TextFieldState,
    license_focused: bool,
    license_busy: bool,
    license_error: Option<&str>,
    updater_snap: &crate::updater::UpdaterSnapshot,
    caret_visible: bool,
    focused_control: Option<SettingsModalControl>,
    progress: f32,
    fades: &HashMap<String, f32>,
    window: &Window,
) -> AnyElement {
    let p = progress.clamp(0.0, 1.0);
    let scale = (window.rem_size().as_f32() / 16.0).max(0.5);
    let vp = window.viewport_size();
    let avail_w_rem = ((vp.width.as_f32() - 32.0).max(200.0)) / scale;
    let stacked_nav = avail_w_rem < 520.0;
    let is_dark = mode == ThemeMode::Dark;
    let scale_pct = (ui_scale * 100.0).round() as i32;
    let can_dec = ui_scale > UI_SCALE_STEPS[0] + 0.005;
    let can_inc = ui_scale < UI_SCALE_STEPS[UI_SCALE_STEPS.len() - 1] - 0.005;
    let is_default_scale = (ui_scale - 1.0).abs() < 0.005;

    let dec_hov = fades.get("settings-scale-dec").copied().unwrap_or(0.0);
    let inc_hov = fades.get("settings-scale-inc").copied().unwrap_or(0.0);
    let reset_hov = fades.get("settings-scale-reset").copied().unwrap_or(0.0);

    // Expanding-label sliding-pill toggle math (constant total width 98px & pill width 70px -> zero shake)
    let smooth = |x: f32| {
        let c = x.clamp(0.0, 1.0);
        c * c * (3.0 - 2.0 * c)
    };
    let theme_pos_raw = fades
        .get("settings-theme-pos")
        .copied()
        .unwrap_or(if is_dark { 1.0 } else { 0.0 });
    let e_dark = smooth(theme_pos_raw);
    let e_light = 1.0 - e_dark;
    const EXTRA_W: f32 = 42.0;
    let dark_extra = EXTRA_W * e_dark;
    let light_extra = EXTRA_W - dark_extra;
    let w_light = 28.0 + light_extra;
    let w_dark = 28.0 + dark_extra;
    let ind_left = 28.0 * e_dark;
    let ind_w = 28.0 + EXTRA_W;
    let op_light = ((e_light - 0.25) / 0.75).clamp(0.0, 1.0);
    let op_dark = ((e_dark - 0.25) / 0.75).clamp(0.0, 1.0);
    let light_icon_k = e_light.max(fades.get("settings-theme-hov-light").copied().unwrap_or(0.0));
    let dark_icon_k = e_dark.max(fades.get("settings-theme-hov-dark").copied().unwrap_or(0.0));

    let hide_tabs_pos = smooth(
        fades
            .get("settings-hide-tabs-pos")
            .copied()
            .unwrap_or(if hide_tab_bar { 1.0 } else { 0.0 }),
    );
    let root_hide_tabs = root.clone();

    let close_tray_pos = smooth(
        fades
            .get("settings-close-tray-pos")
            .copied()
            .unwrap_or(if close_to_tray { 1.0 } else { 0.0 }),
    );
    let root_close_tray = root.clone();
    let root_motion_sys = root.clone();
    let root_motion_sys_h = root.clone();
    let root_motion_on = root.clone();
    let root_motion_on_h = root.clone();
    let root_motion_off = root.clone();
    let root_motion_off_h = root.clone();
    let motion_sys_hov = fades.get("settings-motion-hov-system").copied().unwrap_or(0.0);
    let motion_on_hov = fades.get("settings-motion-hov-on").copied().unwrap_or(0.0);
    let motion_off_hov = fades.get("settings-motion-hov-off").copied().unwrap_or(0.0);
    let motion_target_pos = match reduce_motion_mode {
        ReduceMotionMode::System => 0.0_f32,
        ReduceMotionMode::On => 1.0_f32,
        ReduceMotionMode::Off => 2.0_f32,
    };
    let motion_pos = fades
        .get("settings-motion-pos")
        .copied()
        .unwrap_or(motion_target_pos)
        .clamp(0.0, 2.0);
    let w_motion_sys = 62.0_f32;
    let w_motion_on = 42.0_f32;
    let w_motion_off = 44.0_f32;
    let (motion_ind_left, motion_ind_w) = if motion_pos <= 1.0 {
        let k = smooth(motion_pos);
        (
            w_motion_sys * k,
            w_motion_sys + (w_motion_on - w_motion_sys) * k,
        )
    } else {
        let k = smooth(motion_pos - 1.0);
        (
            w_motion_sys + w_motion_on * k,
            w_motion_on + (w_motion_off - w_motion_on) * k,
        )
    };

    let root_bg = root.clone();
    let root_light = root.clone();
    let root_light_h = root.clone();
    let root_dark = root.clone();
    let root_dark_h = root.clone();
    let root_dec = root.clone();
    let root_dec_h = root.clone();
    let root_inc = root.clone();
    let root_inc_h = root.clone();
    let root_reset = root.clone();
    let root_reset_h = root.clone();

    let dict_panel: Option<AnyElement> = if active_tab == SettingsTab::Dictionary {
        Some(render_dictionary_tab(
            t,
            root.clone(),
            dictionary,
            dict_panel_scroll,
            dict_scroll,
            dict_term,
            dict_hint,
            dict_aliases,
            dict_focus,
            caret_visible,
            focused_control,
            fades,
        ))
    } else {
        None
    };

    let voice_typing_panel: Option<AnyElement> = if active_tab == SettingsTab::VoiceTyping {
        Some(render_voice_typing_tab(
            t,
            root.clone(),
            voice_typing_enabled,
            voice_typing_macos_permissions,
            voice_typing_subpage,
            voice_typing_shortcuts,
            voice_typing_recording,
            voice_typing_recording_keys,
            voice_typing_removing,
            voice_typing_shortcut_error,
            voice_typing_replacements,
            rep_trigger,
            rep_value,
            rep_focus,
            voice_typing_languages,
            voice_typing_mic,
            audio_inputs,
            lang_picker_open,
            mic_picker_open,
            caret_visible,
            voice_typing_scroll,
            vt_lang_scroll,
            vt_mic_scroll,
            focused_control,
            fades,
        ))
    } else {
        None
    };
    let calendar_panel: Option<AnyElement> = if active_tab == SettingsTab::Calendar {
        Some(render_calendar_tab(
            t,
            root.clone(),
            calendar_feeds,
            cal_feed_name,
            cal_feed_url,
            cal_feed_focus,
            cal_syncing_feeds,
            cal_status_msg,
            caret_visible,
            calendar_scroll,
            fades,
        ))
    } else {
        None
    };
    let billing_panel: Option<AnyElement> = if active_tab == SettingsTab::Billing {
        Some(super::license_ui::render_billing_settings_panel(
            t,
            root.clone(),
            license_snap,
            license_field,
            license_focused,
            caret_visible,
            license_busy,
            license_error,
            fades,
            window,
        ))
    } else {
        None
    };
    let updates_panel: Option<AnyElement> = if active_tab == SettingsTab::Updates {
        Some(super::updater_ui::render_updates_settings_panel(
            t,
            root.clone(),
            updater_snap,
            fades,
        ))
    } else {
        None
    };
    let active_content_scrollable = match active_tab {
        SettingsTab::Appearance => appearance_scroll.max_offset().y.as_f32() > 1.0,
        SettingsTab::Dictionary => dict_panel_scroll.max_offset().y.as_f32() > 1.0,
        SettingsTab::VoiceTyping => voice_typing_scroll.max_offset().y.as_f32() > 1.0,
        SettingsTab::Calendar => calendar_scroll.max_offset().y.as_f32() > 1.0,
        SettingsTab::Billing | SettingsTab::Updates => false,
    };
    let root_card_cancel = root.clone();

    deferred(
        div()
            .id("settings-modal-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .p(px(16.))
            .bg(rgba(with_alpha(
                0x000000ff,
                (if t.is_dark() { 0.22 } else { 0.12 }) * p,
            )))
            .flex()
            .items_center()
            .justify_center()
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            // ALLOW_LEFT_MOUSE_DOWN(backdrop): clicking outside settings modal closes it
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                let _ = root_bg.update(cx, |r, cx| r.close_settings(cx));
                cx.stop_propagation();
            })
            .child(
                div()
                    .id("settings-modal-card")
                    .w_full()
                    .max_w(rem(700.))
                    .h_full()
                    .max_h(rem(440.))
                    .min_w(px(0.))
                    .min_h(px(0.))
                    .overflow_hidden()
                    .rounded(rem(18.))
                    .bg(rgba(t.bg_canvas))
                    .border_1()
                    .border_color(rgba(t.border_color))
                    .opacity(p)
                    .p(rem(4.))
                    .flex()
                    .when(stacked_nav, |el| el.flex_col())
                    .when(!stacked_nav, |el| el.flex_row())
                    .gap(rem(4.))
                    // ALLOW_LEFT_MOUSE_DOWN(propagation-guard): keep clicks inside settings modal card from closing it
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let _ = root_card_cancel.update(cx, |r, cx| {
                            r.cancel_voice_typing_shortcut_recording(cx);
                            r.close_voice_typing_pickers(cx);
                        });
                        cx.stop_propagation();
                    })
                    // Navigation sidebar (vertical on wide viewports, horizontal wrapping bar on narrow/zoomed viewports)
                    .child({
                        let is_app = active_tab == SettingsTab::Appearance;
                        let is_dict = active_tab == SettingsTab::Dictionary;
                        let is_vt = active_tab == SettingsTab::VoiceTyping;
                        let is_cal = active_tab == SettingsTab::Calendar;
                        let is_bill = active_tab == SettingsTab::Billing;
                        let is_upd = active_tab == SettingsTab::Updates;
                        let app_hov = fades.get("settings-nav-app").copied().unwrap_or(0.0);
                        let dict_hov = fades.get("settings-nav-dict").copied().unwrap_or(0.0);
                        let vt_hov = fades.get("settings-nav-vt").copied().unwrap_or(0.0);
                        let cal_hov = fades.get("settings-nav-cal").copied().unwrap_or(0.0);
                        let bill_hov = fades.get("settings-nav-bill").copied().unwrap_or(0.0);
                        let upd_hov = fades.get("settings-nav-upd").copied().unwrap_or(0.0);
                        let root_app_h = root.clone();
                        let root_app_c = root.clone();
                        let root_dict_h = root.clone();
                        let root_dict_c = root.clone();
                        let root_vt_h = root.clone();
                        let root_vt_c = root.clone();
                        let root_cal_h = root.clone();
                        let root_cal_c = root.clone();
                        let root_bill_h = root.clone();
                        let root_bill_c = root.clone();
                        let root_upd_h = root.clone();
                        let root_upd_c = root.clone();
                        div()
                            .when(stacked_nav, |el| {
                                el.w_full()
                                    .flex_shrink_0()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(rem(4.))
                            })
                            .when(!stacked_nav, |el| {
                                el.w(rem(176.))
                                    .h_full()
                                    .flex_shrink_0()
                                    .flex()
                                    .flex_col()
                                    .gap(rem(2.))
                            })
                            .rounded(rem(14.))
                            .bg(rgba(t.bg_sunken))
                            .border_1()
                            .border_color(rgba(t.border_subtle))
                            .p(rem(4.))
                            .child(
                                div()
                                    .id("settings-nav-appearance")
                                    .h(rem(26.))
                                    .px(rem(6.))
                                    .rounded(rem(9.))
                                    .bg(rgba(with_alpha(
                                        t.bg_active,
                                        if is_app { 1.0 } else { app_hov },
                                    )))
                                    .when(
                                        focused_control
                                            == Some(SettingsModalControl::NavAppearance),
                                        |el| el.border_1().border_color(rgba(t.accent)),
                                    )
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(rem(7.))
                                    .cursor_pointer()
                                    .on_hover(move |hovered, _, cx| {
                                        let _ = root_app_h.update(cx, |r, cx| {
                                            r.animate_fade(
                                                "settings-nav-app",
                                                if *hovered { 1.0 } else { 0.0 },
                                                cx,
                                            );
                                        });
                                    })
                                    .on_clickable(move |_, _, cx| {
                                        let _ = root_app_c.update(cx, |r, cx| {
                                            r.set_settings_tab(SettingsTab::Appearance, cx);
                                        });
                                    })
                                    .child(
                                        svg()
                                            .data(APPEARANCE_SVG)
                                            .w(rem(15.))
                                            .h(rem(15.))
                                            .flex_shrink_0()
                                            .text_color(rgba(t.text_secondary)),
                                    )
                                    .child(
                                        div()
                                            .font_family(FONT_UI)
                                            .font_weight(FontWeight::NORMAL)
                                            .text_size(rem(13.))
                                            .text_color(rgba(t.text_secondary))
                                            .child("Appearance"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("settings-nav-dictionary")
                                    .h(rem(26.))
                                    .px(rem(6.))
                                    .rounded(rem(9.))
                                    .bg(rgba(with_alpha(
                                        t.bg_active,
                                        if is_dict { 1.0 } else { dict_hov },
                                    )))
                                    .when(
                                        focused_control
                                            == Some(SettingsModalControl::NavDictionary),
                                        |el| el.border_1().border_color(rgba(t.accent)),
                                    )
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(rem(7.))
                                    .cursor_pointer()
                                    .on_hover(move |hovered, _, cx| {
                                        let _ = root_dict_h.update(cx, |r, cx| {
                                            r.animate_fade(
                                                "settings-nav-dict",
                                                if *hovered { 1.0 } else { 0.0 },
                                                cx,
                                            );
                                        });
                                    })
                                    .on_clickable(move |_, _, cx| {
                                        let _ = root_dict_c.update(cx, |r, cx| {
                                            r.set_settings_tab(SettingsTab::Dictionary, cx);
                                        });
                                    })
                                    .child(
                                        svg()
                                            .data(DICTIONARY_SVG)
                                            .w(rem(15.))
                                            .h(rem(15.))
                                            .flex_shrink_0()
                                            .text_color(rgba(t.text_secondary)),
                                    )
                                    .child(
                                        div()
                                            .font_family(FONT_UI)
                                            .font_weight(FontWeight::NORMAL)
                                            .text_size(rem(13.))
                                            .text_color(rgba(t.text_secondary))
                                            .child("Dictionary"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("settings-nav-voice-typing")
                                    .h(rem(26.))
                                    .px(rem(6.))
                                    .rounded(rem(9.))
                                    .bg(rgba(with_alpha(
                                        t.bg_active,
                                        if is_vt { 1.0 } else { vt_hov },
                                    )))
                                    .when(
                                        focused_control
                                            == Some(SettingsModalControl::NavVoiceTyping),
                                        |el| el.border_1().border_color(rgba(t.accent)),
                                    )
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(rem(7.))
                                    .cursor_pointer()
                                    .on_hover(move |hovered, _, cx| {
                                        let _ = root_vt_h.update(cx, |r, cx| {
                                            r.animate_fade(
                                                "settings-nav-vt",
                                                if *hovered { 1.0 } else { 0.0 },
                                                cx,
                                            );
                                        });
                                    })
                                    .on_clickable(move |_, _, cx| {
                                        let _ = root_vt_c.update(cx, |r, cx| {
                                            r.set_settings_tab(SettingsTab::VoiceTyping, cx);
                                        });
                                    })
                                    .child(
                                        svg()
                                            .data(VOICE_TYPING_SVG)
                                            .w(rem(15.))
                                            .h(rem(15.))
                                            .flex_shrink_0()
                                            .text_color(rgba(t.text_secondary)),
                                    )
                                    .child(
                                        div()
                                            .font_family(FONT_UI)
                                            .font_weight(FontWeight::NORMAL)
                                            .text_size(rem(13.))
                                            .text_color(rgba(t.text_secondary))
                                            .child("Voice typing"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("settings-nav-calendar")
                                    .h(rem(26.))
                                    .px(rem(6.))
                                    .rounded(rem(9.))
                                    .bg(rgba(with_alpha(
                                        t.bg_active,
                                        if is_cal { 1.0 } else { cal_hov },
                                    )))
                                    .when(
                                        focused_control
                                            == Some(SettingsModalControl::NavCalendar),
                                        |el| el.border_1().border_color(rgba(t.accent)),
                                    )
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(rem(7.))
                                    .cursor_pointer()
                                    .on_hover(move |hovered, _, cx| {
                                        let _ = root_cal_h.update(cx, |r, cx| {
                                            r.animate_fade(
                                                "settings-nav-cal",
                                                if *hovered { 1.0 } else { 0.0 },
                                                cx,
                                            );
                                        });
                                    })
                                    .on_clickable(move |_, _, cx| {
                                        let _ = root_cal_c.update(cx, |r, cx| {
                                            r.set_settings_tab(SettingsTab::Calendar, cx);
                                        });
                                    })
                                    .child(
                                        svg()
                                            .data(CALENDAR_TAB_SVG)
                                            .w(rem(15.))
                                            .h(rem(15.))
                                            .flex_shrink_0()
                                            .text_color(rgba(t.text_secondary)),
                                    )
                                    .child(
                                        div()
                                            .font_family(FONT_UI)
                                            .font_weight(FontWeight::NORMAL)
                                            .text_size(rem(13.))
                                            .text_color(rgba(t.text_secondary))
                                            .child("Calendar"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("settings-nav-billing")
                                    .h(rem(26.))
                                    .px(rem(6.))
                                    .rounded(rem(9.))
                                    .bg(rgba(with_alpha(
                                        t.bg_active,
                                        if is_bill { 1.0 } else { bill_hov },
                                    )))
                                    .when(
                                        focused_control
                                            == Some(SettingsModalControl::NavBilling),
                                        |el| el.border_1().border_color(rgba(t.accent)),
                                    )
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(rem(7.))
                                    .cursor_pointer()
                                    .on_hover(move |hovered, _, cx| {
                                        let _ = root_bill_h.update(cx, |r, cx| {
                                            r.animate_fade(
                                                "settings-nav-bill",
                                                if *hovered { 1.0 } else { 0.0 },
                                                cx,
                                            );
                                        });
                                    })
                                    .on_clickable(move |_, _, cx| {
                                        let _ = root_bill_c.update(cx, |r, cx| {
                                            r.set_settings_tab(SettingsTab::Billing, cx);
                                        });
                                    })
                                    .child(
                                        svg()
                                            .data(super::license_ui::BILLING_TAB_SVG)
                                            .w(rem(15.))
                                            .h(rem(15.))
                                            .flex_shrink_0()
                                            .text_color(rgba(t.text_secondary)),
                                    )
                                    .child(
                                        div()
                                            .font_family(FONT_UI)
                                            .font_weight(FontWeight::NORMAL)
                                            .text_size(rem(13.))
                                            .text_color(rgba(t.text_secondary))
                                            .child("Billing"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("settings-nav-updates")
                                    .h(rem(26.))
                                    .px(rem(6.))
                                    .rounded(rem(9.))
                                    .bg(rgba(with_alpha(
                                        t.bg_active,
                                        if is_upd { 1.0 } else { upd_hov },
                                    )))
                                    .when(
                                        focused_control
                                            == Some(SettingsModalControl::NavUpdates),
                                        |el| el.border_1().border_color(rgba(t.accent)),
                                    )
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(rem(7.))
                                    .cursor_pointer()
                                    .on_hover(move |hovered, _, cx| {
                                        let _ = root_upd_h.update(cx, |r, cx| {
                                            r.animate_fade(
                                                "settings-nav-upd",
                                                if *hovered { 1.0 } else { 0.0 },
                                                cx,
                                            );
                                        });
                                    })
                                    .on_clickable(move |_, _, cx| {
                                        let _ = root_upd_c.update(cx, |r, cx| {
                                            r.set_settings_tab(SettingsTab::Updates, cx);
                                        });
                                    })
                                    .child(
                                        svg()
                                            .data(super::updater_ui::UPDATES_TAB_SVG)
                                            .w(rem(15.))
                                            .h(rem(15.))
                                            .flex_shrink_0()
                                            .text_color(rgba(if updater_snap.ready_version().is_some() {
                                                t.accent
                                            } else {
                                                t.text_secondary
                                            })),
                                    )
                                    .child(
                                        div()
                                            .font_family(FONT_UI)
                                            .font_weight(FontWeight::NORMAL)
                                            .text_size(rem(13.))
                                            .text_color(rgba(t.text_secondary))
                                            .child("Updates"),
                                    ),
                            )
                    })
                    // Right content area (vertically scrollable when content exceeds modal bounds,
                    // with top & bottom gradient fade overlays whenever a scrollbar is present)
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w(px(0.))
                            .min_h(px(0.))
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .child(if let Some(panel) = dict_panel {
                                panel
                            } else if let Some(panel) = voice_typing_panel {
                                panel
                            } else if let Some(panel) = calendar_panel {
                                panel
                            } else if let Some(panel) = billing_panel {
                                panel
                            } else if let Some(panel) = updates_panel {
                                panel
                            } else {
                        div()
                            .id("settings-appearance-scroll")
                            .track_scroll(appearance_scroll)
                            .flex_1()
                            .min_w(px(0.))
                            .min_h(px(0.))
                            .overflow_y_scroll()
                            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                            .child(
                                smooth_scroll_wrapper(
                                    SmoothScrollId::SettingsAppearance,
                                    appearance_scroll.clone(),
                                    root.clone(),
                                )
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
                                            .child("Appearance"),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .rounded(rem(16.))
                                            .bg(rgba(t.bg_elevated))
                                            .border_1()
                                            .border_color(rgba(t.border_color))
                                            .overflow_hidden()
                                            .flex()
                                            .flex_col()
                                            // Row 1: Theme
                                            .child(
                                                div()
                                                    .id("settings-row-theme")
                                                    .px(rem(14.))
                                                    .py(rem(12.))
                                                    .rounded_t(rem(15.))
                                                    .bg(rgba(t.bg_elevated))
                                                    .flex()
                                                    .flex_row()
                                                    .flex_wrap()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(rem(10.))
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w(rem(140.))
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
                                                                    .flex_shrink_0()
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_center()
                                                                    .child(
                                                                        svg()
                                                                            .data(THEME_SVG)
                                                                            .w(rem(16.))
                                                                            .h(rem(16.))
                                                                            .text_color(rgba(
                                                                                t.text_secondary,
                                                                            )),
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
                                                                    .text_color(rgba(
                                                                        t.text_primary,
                                                                    ))
                                                                    .child("Theme"),
                                                            )
                                                            .child(
                                                                div()
                                                                    .font_family(FONT_UI)
                                                                    .text_size(rem(11.5))
                                                                    .line_height(rem(14.))
                                                                    .text_color(rgba(t.text_muted))
                                                                    .child("Light or dark theme."),
                                                            ),
                                                    ),
                                            )
                                            // Light / Dark sliding-pill expanding-label toggle (identical to Notes | Enhanced | Transcript)
                                            .child(
                                                div()
                                                    .relative()
                                                    .h(rem(28.))
                                                    .rounded(rem(9.))
                                                    .bg(rgba(t.bg_canvas))
                                                    .border_1()
                                                    .border_color(rgba(t.border_subtle))
                                                    .flex_shrink_0()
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
                                                    // Light tab
                                                    .child(
                                                        div()
                                                            .id("settings-theme-light")
                                                            .relative()
                                                            .w(rem(w_light))
                                                            .h_full()
                                                            .rounded(rem(8.))
                                                            .when(
                                                                focused_control
                                                                    == Some(SettingsModalControl::ThemeLight),
                                                                |el| {
                                                                    el.border(px(1.5))
                                                                        .border_color(rgba(t.accent))
                                                                },
                                                            )
                                                            .cursor_pointer()
                                                            .flex()
                                                            .flex_row()
                                                            .items_center()
                                                            .justify_start()
                                                            .on_hover(move |hovered, _, cx| {
                                                                let _ = root_light_h.update(
                                                                    cx,
                                                                    |r, cx| {
                                                                        r.animate_fade(
                                                                            "settings-theme-hov-light",
                                                                            if *hovered {
                                                                                1.0
                                                                            } else {
                                                                                0.0
                                                                            },
                                                                            cx,
                                                                        );
                                                                    },
                                                                );
                                                            })
                                                            .on_clickable(move |_, _, cx| {
                                                                let _ = root_light.update(
                                                                    cx,
                                                                    |r, cx| {
                                                                        r.set_theme_mode(
                                                                            ThemeMode::Light,
                                                                            cx,
                                                                        );
                                                                    },
                                                                );
                                                            })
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
                                                                            .data(LIGHT_MODE_SVG)
                                                                            .w(rem(13.))
                                                                            .h(rem(13.))
                                                                            .flex_shrink_0()
                                                                            .text_color(rgba(
                                                                                lerp_rgb(
                                                                                    t.text_faint,
                                                                                    t.text_secondary,
                                                                                    light_icon_k,
                                                                                ),
                                                                            )),
                                                                    ),
                                                            )
                                                            .when(op_light > 0.01, |el| {
                                                                el.child(
                                                                    div()
                                                                        .w(rem(light_extra))
                                                                        .pr(rem(8.))
                                                                        .overflow_hidden()
                                                                        .whitespace_nowrap()
                                                                        .opacity(op_light)
                                                                        .font_family(FONT_UI)
                                                                        .font_weight(
                                                                            FontWeight::MEDIUM,
                                                                        )
                                                                        .text_size(rem(13.))
                                                                        .text_color(rgba(
                                                                            t.text_secondary,
                                                                        ))
                                                                        .child("Light"),
                                                                )
                                                            }),
                                                    )
                                                    // Dark tab
                                                    .child(
                                                        div()
                                                            .id("settings-theme-dark")
                                                            .relative()
                                                            .w(rem(w_dark))
                                                            .h_full()
                                                            .rounded(rem(8.))
                                                            .when(
                                                                focused_control
                                                                    == Some(SettingsModalControl::ThemeDark),
                                                                |el| {
                                                                    el.border(px(1.5))
                                                                        .border_color(rgba(t.accent))
                                                                },
                                                            )
                                                            .cursor_pointer()
                                                            .flex()
                                                            .flex_row()
                                                            .items_center()
                                                            .justify_start()
                                                            .on_hover(move |hovered, _, cx| {
                                                                let _ = root_dark_h.update(
                                                                    cx,
                                                                    |r, cx| {
                                                                        r.animate_fade(
                                                                            "settings-theme-hov-dark",
                                                                            if *hovered {
                                                                                1.0
                                                                            } else {
                                                                                0.0
                                                                            },
                                                                            cx,
                                                                        );
                                                                    },
                                                                );
                                                            })
                                                            .on_clickable(move |_, _, cx| {
                                                                let _ = root_dark.update(
                                                                    cx,
                                                                    |r, cx| {
                                                                        r.set_theme_mode(
                                                                            ThemeMode::Dark,
                                                                            cx,
                                                                        );
                                                                    },
                                                                );
                                                            })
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
                                                                            .data(DARK_MODE_SVG)
                                                                            .w(rem(13.))
                                                                            .h(rem(13.))
                                                                            .flex_shrink_0()
                                                                            .text_color(rgba(
                                                                                lerp_rgb(
                                                                                    t.text_faint,
                                                                                    t.text_secondary,
                                                                                    dark_icon_k,
                                                                                ),
                                                                            )),
                                                                    ),
                                                            )
                                                            .when(op_dark > 0.01, |el| {
                                                                el.child(
                                                                    div()
                                                                        .w(rem(dark_extra))
                                                                        .pr(rem(8.))
                                                                        .overflow_hidden()
                                                                        .whitespace_nowrap()
                                                                        .opacity(op_dark)
                                                                        .font_family(FONT_UI)
                                                                        .font_weight(
                                                                            FontWeight::MEDIUM,
                                                                        )
                                                                        .text_size(rem(13.))
                                                                        .text_color(rgba(
                                                                            t.text_secondary,
                                                                        ))
                                                                        .child("Dark"),
                                                                )
                                                            }),
                                                    ),
                                            ),
                                    )
                                    // Dashed divider identical to Models page
                                    .child(render_dashed_divider(t.border_color, 14.0, 0.0))
                                    // Row 2: UI Scale
                                    .child(
                                        div()
                                            .id("settings-row-scale")
                                            .px(rem(14.))
                                            .py(rem(12.))
                                            .bg(rgba(t.bg_elevated))
                                            .flex()
                                            .flex_row()
                                            .flex_wrap()
                                            .items_center()
                                            .justify_between()
                                            .gap(rem(10.))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w(rem(140.))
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
                                                            .flex_shrink_0()
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .child(
                                                                svg()
                                                                    .data(UI_SCALE_SVG)
                                                                    .w(rem(16.))
                                                                    .h(rem(16.))
                                                                    .text_color(rgba(
                                                                        t.text_secondary,
                                                                    )),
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
                                                                    .text_color(rgba(
                                                                        t.text_primary,
                                                                    ))
                                                                    .child("UI Scale"),
                                                            )
                                                            .child(
                                                                div()
                                                                    .font_family(FONT_UI)
                                                                    .text_size(rem(11.5))
                                                                    .line_height(rem(14.))
                                                                    .text_color(rgba(t.text_muted))
                                                                    .child("Interface zoom level."),
                                                            ),
                                                    ),
                                            )
                                            // Scale stepper + optional Reset
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(rem(6.))
                                                    .flex_shrink_0()
                                                    .when(!is_default_scale, |el| {
                                                        el.child(
                                                            div()
                                                                .id("settings-scale-reset")
                                                                .h(rem(26.))
                                                                .px(rem(7.))
                                                                .rounded(rem(7.))
                                                                .bg(rgba(with_alpha(
                                                                    t.bg_hover, reset_hov,
                                                                )))
                                                                .when(
                                                                    focused_control
                                                                        == Some(SettingsModalControl::ScaleReset),
                                                                    |el| {
                                                                        el.bg(rgba(t.accent_bg))
                                                                            .border_1()
                                                                            .border_color(rgba(t.accent))
                                                                    },
                                                                )
                                                                .flex()
                                                                .items_center()
                                                                .cursor_pointer()
                                                                .font_family(FONT_UI)
                                                                .text_size(rem(11.5))
                                                                .text_color(rgba(lerp_rgb(
                                                                    t.text_muted,
                                                                    t.text_primary,
                                                                    reset_hov,
                                                                )))
                                                                .on_hover(move |hovered, _, cx| {
                                                                    let _ = root_reset_h.update(
                                                                        cx,
                                                                        |r, cx| {
                                                                            r.animate_fade(
                                                                                "settings-scale-reset",
                                                                                if *hovered {
                                                                                    1.0
                                                                                } else {
                                                                                    0.0
                                                                                },
                                                                                cx,
                                                                            );
                                                                        },
                                                                    );
                                                                })
                                                                .on_clickable(move |_, _, cx| {
                                                                    let _ = root_reset.update(
                                                                        cx,
                                                                        |r, cx| {
                                                                            r.set_ui_scale(
                                                                                1.0, cx,
                                                                            );
                                                                        },
                                                                    );
                                                                })
                                                                .child("Reset"),
                                                        )
                                                    })
                                                    .child(
                                                        div()
                                                            .h(rem(26.))
                                                            .rounded(rem(7.))
                                                            .bg(rgba(t.bg_canvas))
                                                            .border_1()
                                                            .border_color(rgba(t.border_subtle))
                                                            .flex()
                                                            .flex_row()
                                                            .items_center()
                                                            .child(
                                                                div()
                                                                    .id("settings-scale-dec")
                                                                    .w(rem(24.))
                                                                    .h_full()
                                                                    .rounded_l(rem(6.))
                                                                    .bg(rgba(with_alpha(
                                                                        t.bg_active,
                                                                        if can_dec {
                                                                            dec_hov
                                                                        } else {
                                                                            0.0
                                                                        },
                                                                    )))
                                                                    .when(
                                                                        focused_control
                                                                            == Some(SettingsModalControl::ScaleDec),
                                                                        |el| {
                                                                            el.bg(rgba(t.accent_bg))
                                                                                .border_1()
                                                                                .border_color(rgba(t.accent))
                                                                        },
                                                                    )
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_center()
                                                                    .when(can_dec, |el| {
                                                                        el.cursor_pointer()
                                                                    })
                                                                    .font_family(FONT_MONO)
                                                                    .text_size(rem(13.))
                                                                    .text_color(rgba(if can_dec {
                                                                        lerp_rgb(
                                                                            t.text_muted,
                                                                            t.text_primary,
                                                                            dec_hov,
                                                                        )
                                                                    } else {
                                                                        t.text_faint
                                                                    }))
                                                                    .on_hover(
                                                                        move |hovered, _, cx| {
                                                                            let _ =
                                                                                root_dec_h.update(
                                                                                    cx,
                                                                                    |r, cx| {
                                                                                        r.animate_fade(
                                                                                            "settings-scale-dec",
                                                                                            if *hovered {
                                                                                                1.0
                                                                                            } else {
                                                                                                0.0
                                                                                            },
                                                                                            cx,
                                                                                        );
                                                                                    },
                                                                                );
                                                                        },
                                                                    )
                                                                    .on_clickable(move |_, _, cx| {
                                                                        if can_dec {
                                                                            let _ =
                                                                                root_dec.update(
                                                                                    cx,
                                                                                    |r, cx| {
                                                                                        r.step_ui_scale(-1, cx);
                                                                                    },
                                                                                );
                                                                        }
                                                                    })
                                                                    .child("−"),
                                                            )
                                                            .child(
                                                                div()
                                                                    .px(rem(8.))
                                                                    .font_family(FONT_MONO)
                                                                    .text_size(rem(11.5))
                                                                    .text_color(rgba(
                                                                        t.text_primary,
                                                                    ))
                                                                    .child(format!("{scale_pct}%")),
                                                            )
                                                            .child(
                                                                div()
                                                                    .id("settings-scale-inc")
                                                                    .w(rem(24.))
                                                                    .h_full()
                                                                    .rounded_r(rem(6.))
                                                                    .bg(rgba(with_alpha(
                                                                        t.bg_active,
                                                                        if can_inc {
                                                                            inc_hov
                                                                        } else {
                                                                            0.0
                                                                        },
                                                                    )))
                                                                    .when(
                                                                        focused_control
                                                                            == Some(SettingsModalControl::ScaleInc),
                                                                        |el| {
                                                                            el.bg(rgba(t.accent_bg))
                                                                                .border_1()
                                                                                .border_color(rgba(t.accent))
                                                                        },
                                                                    )
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_center()
                                                                    .when(can_inc, |el| {
                                                                        el.cursor_pointer()
                                                                    })
                                                                    .font_family(FONT_MONO)
                                                                    .text_size(rem(13.))
                                                                    .text_color(rgba(if can_inc {
                                                                        lerp_rgb(
                                                                            t.text_muted,
                                                                            t.text_primary,
                                                                            inc_hov,
                                                                        )
                                                                    } else {
                                                                        t.text_faint
                                                                    }))
                                                                    .on_hover(
                                                                        move |hovered, _, cx| {
                                                                            let _ =
                                                                                root_inc_h.update(
                                                                                    cx,
                                                                                    |r, cx| {
                                                                                        r.animate_fade(
                                                                                            "settings-scale-inc",
                                                                                            if *hovered {
                                                                                                1.0
                                                                                            } else {
                                                                                                0.0
                                                                                            },
                                                                                            cx,
                                                                                        );
                                                                                    },
                                                                                );
                                                                        },
                                                                    )
                                                                    .on_clickable(move |_, _, cx| {
                                                                        if can_inc {
                                                                            let _ =
                                                                                root_inc.update(
                                                                                    cx,
                                                                                    |r, cx| {
                                                                                        r.step_ui_scale(1, cx);
                                                                                    },
                                                                                );
                                                                        }
                                                                    })
                                                                    .child("+"),
                                                            ),
                                                    ),
                                            ),
                                    )
                                    // Dashed divider
                                    .child(render_dashed_divider(t.border_color, 14.0, 0.0))
                                    // Row 3: Hide tab bar
                                    .child(
                                        div()
                                            .id("settings-row-hide-tabs")
                                            .px(rem(14.))
                                            .py(rem(12.))
                                            .bg(rgba(t.bg_elevated))
                                            .flex()
                                            .flex_row()
                                            .flex_wrap()
                                            .items_center()
                                            .justify_between()
                                            .gap(rem(10.))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w(rem(140.))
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
                                                            .flex_shrink_0()
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .child(
                                                                svg()
                                                                    .data(TAB_BAR_SVG)
                                                                    .w(rem(16.))
                                                                    .h(rem(16.))
                                                                    .text_color(rgba(
                                                                        t.text_secondary,
                                                                    )),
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
                                                                    .text_color(rgba(
                                                                        t.text_primary,
                                                                    ))
                                                                    .child("Hide tab bar"),
                                                            )
                                                            .child(
                                                                div()
                                                                    .font_family(FONT_UI)
                                                                    .text_size(rem(11.5))
                                                                    .line_height(rem(14.))
                                                                    .text_color(rgba(t.text_muted))
                                                                    .child("Hide tabs and blend the title bar."),
                                                            ),
                                                    ),
                                            )
                                            // Switch toggle
                                            .child(
                                                div()
                                                    .id("settings-hide-tabs-toggle")
                                                    .relative()
                                                    .w(rem(36.))
                                                    .h(rem(20.))
                                                    .rounded(rem(10.))
                                                    .bg(rgba(lerp_rgb(
                                                        t.bg_canvas,
                                                        t.accent,
                                                        hide_tabs_pos,
                                                    )))
                                                    .border(px(if focused_control
                                                        == Some(SettingsModalControl::HideTabBarToggle)
                                                    {
                                                        2.0
                                                    } else {
                                                        1.0
                                                    }))
                                                    .border_color(rgba(if focused_control
                                                        == Some(SettingsModalControl::HideTabBarToggle)
                                                    {
                                                        if hide_tab_bar {
                                                            t.text_primary
                                                        } else {
                                                            t.accent
                                                        }
                                                    } else {
                                                        lerp_rgb(
                                                            t.border_color,
                                                            t.accent,
                                                            hide_tabs_pos,
                                                        )
                                                    }))
                                                    .flex_shrink_0()
                                                    .cursor_pointer()
                                                    .on_clickable(move |_, _, cx| {
                                                        let _ = root_hide_tabs.update(
                                                            cx,
                                                            |r, cx| {
                                                                r.set_hide_tab_bar(
                                                                    !hide_tab_bar,
                                                                    cx,
                                                                );
                                                            },
                                                        );
                                                    })
                                                    .child(
                                                        div()
                                                            .absolute()
                                                            .top(rem(1.5))
                                                            .left(rem(1.5 + 16.0 * hide_tabs_pos))
                                                            .w(rem(15.))
                                                            .h(rem(15.))
                                                            .rounded(rem(7.5))
                                                            .bg(rgba(lerp_rgb(
                                                                t.text_muted,
                                                                0xffffffff,
                                                                hide_tabs_pos,
                                                            ))),
                                                    ),
                                            ),
                                    )
                                    .when(crate::tray::is_supported(), |el| {
                                        el.child(
                                            div()
                                                .w_full()
                                                .px(rem(14.))
                                                .child(render_dashed_divider(
                                                    t.border_color,
                                                    4.0,
                                                    4.0,
                                                )),
                                        )
                                        // Row 4: Keep in system tray on close
                                        .child(
                                            div()
                                                .id("settings-row-close-tray")
                                                .px(rem(14.))
                                                .py(rem(12.))
                                                .flex()
                                                .flex_row()
                                                .flex_wrap()
                                                .items_center()
                                                .justify_between()
                                                .gap(rem(10.))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w(rem(140.))
                                                        .flex()
                                                        .flex_row()
                                                        .items_center()
                                                        .gap(rem(10.))
                                                        .child(
                                                            div()
                                                                .w(rem(30.))
                                                                .h(rem(30.))
                                                                .rounded(rem(9.))
                                                                .bg(rgba(t.bg_sunken))
                                                                .border_1()
                                                                .border_color(rgba(t.border_subtle))
                                                                .flex_shrink_0()
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .child(
                                                                    svg()
                                                                        .data(TRAY_ICON_SVG)
                                                                        .w(rem(16.))
                                                                        .h(rem(16.))
                                                                        .text_color(rgba(
                                                                            t.text_secondary,
                                                                        )),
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
                                                                        .font_weight(
                                                                            FontWeight::MEDIUM,
                                                                        )
                                                                        .text_size(rem(13.))
                                                                        .line_height(rem(15.))
                                                                        .text_color(rgba(
                                                                            t.text_primary,
                                                                        ))
                                                                        .child(
                                                                            "Keep in system tray",
                                                                        ),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .font_family(FONT_UI)
                                                                        .text_size(rem(11.5))
                                                                        .line_height(rem(13.))
                                                                        .text_color(rgba(
                                                                            t.text_muted,
                                                                        ))
                                                                        .child(
                                                                            "Hide to tray when closing window",
                                                                        ),
                                                                ),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .id("settings-close-tray-toggle")
                                                        .relative()
                                                        .w(rem(36.))
                                                        .h(rem(20.))
                                                        .rounded(rem(10.))
                                                        .bg(rgba(lerp_rgb(
                                                            t.bg_sunken,
                                                            t.accent,
                                                            close_tray_pos,
                                                        )))
                                                        .border(px(if focused_control
                                                            == Some(
                                                                SettingsModalControl::CloseToTrayToggle,
                                                            )
                                                        {
                                                            2.0
                                                        } else {
                                                            1.0
                                                        }))
                                                        .border_color(rgba(if focused_control
                                                            == Some(
                                                                SettingsModalControl::CloseToTrayToggle,
                                                            )
                                                        {
                                                            if close_to_tray {
                                                                t.text_primary
                                                            } else {
                                                                t.accent
                                                            }
                                                        } else {
                                                            lerp_rgb(
                                                                t.border_color,
                                                                t.accent,
                                                                close_tray_pos,
                                                            )
                                                        }))
                                                        .flex_shrink_0()
                                                        .cursor_pointer()
                                                        .on_clickable(move |_, _, cx| {
                                                            let _ = root_close_tray.update(
                                                                cx,
                                                                |r, cx| {
                                                                    r.set_close_to_tray(
                                                                        !close_to_tray,
                                                                        cx,
                                                                    );
                                                                },
                                                            );
                                                        })
                                                        .child(
                                                            div()
                                                                .absolute()
                                                                .top(rem(1.5))
                                                                .left(rem(
                                                                    1.5 + 16.0 * close_tray_pos,
                                                                ))
                                                                .w(rem(15.))
                                                                .h(rem(15.))
                                                                .rounded(rem(7.5))
                                                                .bg(rgba(lerp_rgb(
                                                                    t.text_muted,
                                                                    0xffffffff,
                                                                    close_tray_pos,
                                                                ))),
                                                        ),
                                                ),
                                        )
                                    })
                                    .child(
                                        div()
                                            .w_full()
                                            .px(rem(14.))
                                            .child(render_dashed_divider(t.border_color, 4.0, 4.0)),
                                    )
                                    // Row 5: Reduce motion (System / On / Off)
                                    .child(
                                        div()
                                            .id("settings-row-reduce-motion")
                                            .px(rem(14.))
                                            .py(rem(12.))
                                            .rounded_b(rem(15.))
                                            .flex()
                                            .flex_row()
                                            .flex_wrap()
                                            .items_center()
                                            .justify_between()
                                            .gap(rem(10.))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w(rem(140.))
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(rem(10.))
                                                    .child(
                                                        div()
                                                            .w(rem(30.))
                                                            .h(rem(30.))
                                                            .rounded(rem(9.))
                                                            .bg(rgba(t.bg_sunken))
                                                            .border_1()
                                                            .border_color(rgba(t.border_subtle))
                                                            .flex_shrink_0()
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .child(
                                                                svg()
                                                                    .data(REDUCE_MOTION_SVG)
                                                                    .w(rem(16.))
                                                                    .h(rem(16.))
                                                                    .text_color(rgba(
                                                                        t.text_secondary,
                                                                    )),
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
                                                                    .text_color(rgba(
                                                                        t.text_primary,
                                                                    ))
                                                                    .child("Reduce motion"),
                                                            )
                                                            .child(
                                                                div()
                                                                    .font_family(FONT_UI)
                                                                    .text_size(rem(11.5))
                                                                    .line_height(rem(13.))
                                                                    .text_color(rgba(t.text_muted))
                                                                    .child(
                                                                        "Disable animations and smooth scrolling.",
                                                                    ),
                                                            ),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .relative()
                                                    .h(rem(28.))
                                                    .rounded(rem(9.))
                                                    .bg(rgba(t.bg_canvas))
                                                    .border_1()
                                                    .border_color(rgba(t.border_subtle))
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    // Sliding active pill highlight (matches Theme toggle)
                                                    .child(
                                                        div()
                                                            .absolute()
                                                            .top_0()
                                                            .bottom_0()
                                                            .left(rem(motion_ind_left))
                                                            .w(rem(motion_ind_w))
                                                            .rounded(rem(8.))
                                                            .bg(rgba(t.bg_elevated))
                                                            .shadow(vec![t.shadow_sm()]),
                                                    )
                                                    .children(
                                                        [
                                                            (
                                                                "settings-motion-system",
                                                                "settings-motion-hov-system",
                                                                "System",
                                                                w_motion_sys,
                                                                ReduceMotionMode::System,
                                                                SettingsModalControl::ReduceMotionSystem,
                                                                motion_sys_hov,
                                                                root_motion_sys,
                                                                root_motion_sys_h,
                                                            ),
                                                            (
                                                                "settings-motion-on",
                                                                "settings-motion-hov-on",
                                                                "On",
                                                                w_motion_on,
                                                                ReduceMotionMode::On,
                                                                SettingsModalControl::ReduceMotionOn,
                                                                motion_on_hov,
                                                                root_motion_on,
                                                                root_motion_on_h,
                                                            ),
                                                            (
                                                                "settings-motion-off",
                                                                "settings-motion-hov-off",
                                                                "Off",
                                                                w_motion_off,
                                                                ReduceMotionMode::Off,
                                                                SettingsModalControl::ReduceMotionOff,
                                                                motion_off_hov,
                                                                root_motion_off,
                                                                root_motion_off_h,
                                                            ),
                                                        ]
                                                        .into_iter()
                                                        .map(
                                                            |(
                                                                id,
                                                                hov_key,
                                                                label,
                                                                seg_w,
                                                                opt_mode,
                                                                ctrl,
                                                                hov,
                                                                root_click,
                                                                root_hov,
                                                            )| {
                                                                let selected =
                                                                    reduce_motion_mode == opt_mode;
                                                                let is_focused =
                                                                    focused_control == Some(ctrl);
                                                                div()
                                                                    .id(id)
                                                                    .relative()
                                                                    .w(rem(seg_w))
                                                                    .h_full()
                                                                    .rounded(rem(8.))
                                                                    .when(is_focused, |el| {
                                                                        el.border(px(1.5))
                                                                            .border_color(rgba(
                                                                                t.accent,
                                                                            ))
                                                                    })
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_center()
                                                                    .cursor_pointer()
                                                                    .font_family(FONT_UI)
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_size(rem(12.5))
                                                                    .text_color(rgba(if selected {
                                                                        t.text_secondary
                                                                    } else {
                                                                        lerp_rgb(
                                                                            t.text_faint,
                                                                            t.text_secondary,
                                                                            hov,
                                                                        )
                                                                    }))
                                                                    .on_hover(
                                                                        move |hovered, _, cx| {
                                                                            let _ = root_hov.update(
                                                                                cx,
                                                                                |r, cx| {
                                                                                    r.animate_fade(
                                                                                        hov_key,
                                                                                        if *hovered {
                                                                                            1.0
                                                                                        } else {
                                                                                            0.0
                                                                                        },
                                                                                        cx,
                                                                                    );
                                                                                },
                                                                            );
                                                                        },
                                                                    )
                                                                    .on_clickable(move |_, _, cx| {
                                                                        let _ =
                                                                            root_click.update(
                                                                                cx,
                                                                                |r, cx| {
                                                                                    r.set_reduce_motion_mode(
                                                                                        opt_mode,
                                                                                        cx,
                                                                                    );
                                                                                },
                                                                            );
                                                                    })
                                                                    .child(label)
                                                            },
                                                        ),
                                                    ),
                                            ),
                                    ),
                            ),
                        )
                        .into_any_element()
                    })
                    .when(active_content_scrollable, |el| {
                        el.child(paint_in_layer(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .h(rem(24.))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .w_full()
                                        .h(rem(6.))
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
                                        .h(rem(8.))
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
                        .child(paint_in_layer(
                            div()
                                .absolute()
                                .bottom_0()
                                .left_0()
                                .right_0()
                                .h(rem(28.))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .w_full()
                                        .h(rem(8.))
                                        .bg(gpui::linear_gradient(
                                            180.0,
                                            gpui::linear_color_stop(
                                                rgba(with_alpha(t.bg_canvas, 0.0)),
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
                                        .h(rem(8.))
                                        .bg(gpui::linear_gradient(
                                            180.0,
                                            gpui::linear_color_stop(
                                                rgba(with_alpha(t.bg_canvas, 0.16)),
                                                0.0,
                                            ),
                                            gpui::linear_color_stop(
                                                rgba(with_alpha(t.bg_canvas, 0.56)),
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
                                                rgba(with_alpha(t.bg_canvas, 0.56)),
                                                0.0,
                                            ),
                                            gpui::linear_color_stop(rgba(t.bg_canvas), 1.0),
                                        )),
                                ),
                        ))
                    }),
                ),
            ),
    )
    .with_priority(1060)
    .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_dictionary_tab(
    t: &Theme,
    root: WeakEntity<RootView>,
    dictionary: &[DictionaryEntry],
    dict_panel_scroll: &ScrollHandle,
    dict_scroll: &ScrollHandle,
    dict_term: &TextFieldState,
    dict_hint: &TextFieldState,
    dict_aliases: &TextFieldState,
    dict_focus: DictField,
    caret_visible: bool,
    focused_control: Option<SettingsModalControl>,
    fades: &HashMap<String, f32>,
) -> AnyElement {
    let t_copy = *t;
    let can_add = !dict_term.as_str().trim().is_empty();
    let add_hov = fades.get("settings-dict-add").copied().unwrap_or(0.0);

    let render_input = |id: &'static str,
                        field: DictField,
                        state: &TextFieldState,
                        placeholder: &'static str|
     -> AnyElement {
        let ctrl_focused = match field {
            DictField::Term => focused_control == Some(SettingsModalControl::DictTermInput),
            DictField::Hint => focused_control == Some(SettingsModalControl::DictHintInput),
            DictField::Aliases => focused_control == Some(SettingsModalControl::DictAliasesInput),
        };
        let focused = if focused_control.is_some() {
            ctrl_focused
        } else {
            dict_focus == field
        };
        let root_d = root.clone();
        let root_m = root.clone();
        div()
            .id(id)
            .flex_1()
            .min_w(px(0.))
            .h(rem(30.))
            .px(rem(9.))
            .rounded(rem(9.))
            .bg(rgba(t_copy.bg_sunken))
            .border(px(if ctrl_focused { 1.5 } else { 1.0 }))
            .border_color(rgba(if ctrl_focused {
                t_copy.accent
            } else {
                t_copy.border_color
            }))
            .flex()
            .flex_row()
            .items_center()
            .child(render_text_field_content(
                format!("{id}-inner"),
                &t_copy,
                state,
                placeholder,
                12.5,
                focused,
                caret_visible,
                move |x, clicks, shift, window, cx| {
                    let _ = root_d.update(cx, |r, cx| {
                        r.dict_field_mouse_down(field, x, clicks, shift, window, cx);
                    });
                },
                move |x, window, cx| {
                    let _ = root_m.update(cx, |r, cx| {
                        r.dict_field_mouse_move(field, x, window, cx);
                    });
                },
            ))
            .into_any_element()
    };

    let root_add_h = root.clone();
    let root_add_c = root.clone();
    let root_term_d = root.clone();
    let root_term_m = root.clone();

    div()
        .id("settings-dict-panel-scroll")
        .track_scroll(dict_panel_scroll)
        .flex_1()
        .min_w(px(0.))
        .min_h(px(0.))
        .overflow_y_scroll()
        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
        .child(
            smooth_scroll_wrapper(
                SmoothScrollId::SettingsDictPanel,
                dict_panel_scroll.clone(),
                root.clone(),
            )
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
                    .child("Dictionary"),
            )
            // Add-term elevated card
        .child(
            div()
                .w_full()
                .p(rem(10.))
                .rounded(rem(16.))
                .bg(rgba(t.bg_elevated))
                .border_1()
                .border_color(rgba(t.border_color))
                .flex()
                .flex_col()
                .gap(rem(6.))
                // Row 1: Term input with nested up-arrow submit button inside on the right
                .child(
                    div()
                        .id("dict-input-term")
                        .w_full()
                        .h(rem(32.))
                        .pl(rem(9.))
                        .pr(rem(3.5))
                        .rounded(rem(9.))
                        .bg(rgba(t.bg_sunken))
                        .border(px(if focused_control
                            == Some(SettingsModalControl::DictTermInput)
                        {
                            1.5
                        } else {
                            1.0
                        }))
                        .border_color(rgba(if focused_control
                            == Some(SettingsModalControl::DictTermInput)
                        {
                            t.accent
                        } else {
                            t.border_color
                        }))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(rem(6.))
                        .child(render_text_field_content(
                            "dict-input-term-inner",
                            t,
                            dict_term,
                            "Term",
                            12.5,
                            if focused_control.is_some() {
                                focused_control == Some(SettingsModalControl::DictTermInput)
                            } else {
                                dict_focus == DictField::Term
                            },
                            caret_visible,
                            move |x, clicks, shift, window, cx| {
                                let _ = root_term_d.update(cx, |r, cx| {
                                    r.dict_field_mouse_down(
                                        DictField::Term,
                                        x,
                                        clicks,
                                        shift,
                                        window,
                                        cx,
                                    );
                                });
                            },
                            move |x, window, cx| {
                                let _ = root_term_m.update(cx, |r, cx| {
                                    r.dict_field_mouse_move(DictField::Term, x, window, cx);
                                });
                            },
                        ))
                        .child(
                            div()
                                .id("settings-dict-add-btn")
                                .w(rem(23.))
                                .h(rem(23.))
                                .rounded(rem(5.5))
                                .bg(rgba(if can_add {
                                    lerp_rgb(t.accent, t.bg_elevated, add_hov * 0.14)
                                } else {
                                    t.bg_active
                                }))
                                .when(
                                    focused_control == Some(SettingsModalControl::DictAddButton),
                                    |el| {
                                        el.border(px(1.5)).border_color(rgba(if can_add {
                                            t.text_primary
                                        } else {
                                            t.accent
                                        }))
                                    },
                                )
                                .flex_shrink_0()
                                .when(can_add, |el| el.cursor_pointer())
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_hover(move |hovered, _, cx| {
                                    let _ = root_add_h.update(cx, |r, cx| {
                                        r.animate_fade(
                                            "settings-dict-add",
                                            if *hovered { 1.0 } else { 0.0 },
                                            cx,
                                        );
                                    });
                                })
                                .on_clickable(move |_, _, cx| {
                                    if can_add {
                                        let _ = root_add_c
                                            .update(cx, |r, cx| r.submit_dictionary_entry(cx));
                                    }
                                })
                                .child(
                                    svg()
                                        .data(ARROW_UP_SVG)
                                        .w(rem(13.5))
                                        .h(rem(13.5))
                                        .text_color(rgba(if can_add {
                                            0xffffffff
                                        } else {
                                            t.text_muted
                                        })),
                                ),
                        ),
                )
                // Row 2: Optional context hint + optional comma-separated "sounds like" aliases
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(rem(6.))
                        .child(div().flex_1().min_w(rem(130.)).child(render_input(
                            "dict-input-hint",
                            DictField::Hint,
                            dict_hint,
                            "Context hint (optional)",
                        )))
                        .child(div().flex_1().min_w(rem(130.)).child(render_input(
                            "dict-input-aliases",
                            DictField::Aliases,
                            dict_aliases,
                            "Sounds like (comma-separated)",
                        ))),
                ),
        )
        // Saved terms list card
        .child(
            div()
                .id("settings-dict-list")
                .track_scroll(dict_scroll)
                .flex_1()
                .min_h(rem(120.))
                .w_full()
                .rounded(rem(16.))
                .bg(rgba(t.bg_elevated))
                .border_1()
                .border_color(rgba(t.border_color))
                .overflow_y_scroll()
                .on_scroll_wheel(stop_propagation_while_scrollable(dict_scroll.clone()))
                .child(
                    smooth_scroll_wrapper(
                        SmoothScrollId::SettingsDictList,
                        dict_scroll.clone(),
                        root.clone(),
                    )
                    .flex()
                    .flex_col()
                    .child(if dictionary.is_empty() {
                    div()
                        .p(rem(16.))
                        .flex()
                        .flex_col()
                        .gap(rem(4.))
                        .child(
                            div()
                                .font_family(FONT_UI)
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(rem(13.))
                                .text_color(rgba(t.text_secondary))
                                .child("No custom terms yet"),
                        )
                        .child(
                            div()
                                .font_family(FONT_UI)
                                .text_size(rem(12.))
                                .line_height(rem(17.))
                                .text_color(rgba(t.text_muted))
                                .child(
                                    "Add names, acronyms, or jargon above. Komma phonetically fixes mishearings in live transcripts and passes your vocabulary into Enhanced Notes.",
                                ),
                        )
                        .into_any_element()
                } else {
                    let mut col = div().w_full().flex().flex_col();
                    for (i, entry) in dictionary.iter().enumerate() {
                        if i > 0 {
                            col = col.child(
                                div()
                                    .w_full()
                                    .px(rem(14.))
                                    .child(render_dashed_divider(t.border_color, 4.0, 4.0)),
                            );
                        }
                        let eid = entry.id;
                        let del_key = format!("dict-del-{eid}");
                        let del_hov = fades.get(&del_key).copied().unwrap_or(0.0);
                        let root_dh = root.clone();
                        let root_dc = root.clone();
                        let has_hint = !entry.hint.trim().is_empty();
                        let has_aliases = !entry.aliases.trim().is_empty();
                        col = col.child(
                            div()
                                .id(format!("dict-row-{eid}"))
                                .w_full()
                                .px(rem(14.))
                                .py(rem(9.))
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(rem(8.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap(rem(6.))
                                                .child(
                                                    div()
                                                        .font_family(FONT_UI)
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_size(rem(13.))
                                                        .text_color(rgba(t_copy.text_primary))
                                                        .child(entry.term.clone()),
                                                )
                                                .when(has_hint, |el| {
                                                    el.child(
                                                        div()
                                                            .px(rem(6.))
                                                            .py(px(1.))
                                                            .rounded(rem(5.))
                                                            .bg(rgba(t_copy.bg_sunken))
                                                            .font_family(FONT_UI)
                                                            .text_size(rem(11.))
                                                            .text_color(rgba(t_copy.text_muted))
                                                            .child(entry.hint.clone()),
                                                    )
                                                }),
                                        )
                                        .when(has_aliases, |el| {
                                            el.child(
                                                div()
                                                    .font_family(FONT_UI)
                                                    .text_size(rem(11.5))
                                                    .text_color(rgba(t_copy.text_muted))
                                                    .child(format!(
                                                        "Sounds like: {}",
                                                        entry.aliases
                                                    )),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .id(format!("dict-del-btn-{eid}"))
                                        .w(rem(24.))
                                        .h(rem(24.))
                                        .rounded(rem(6.))
                                        .bg(rgba(if focused_control
                                            == Some(SettingsModalControl::DictDeleteEntry(eid))
                                        {
                                            t_copy.accent_bg
                                        } else {
                                            with_alpha(t_copy.bg_hover, del_hov)
                                        }))
                                        .when(
                                            focused_control
                                                == Some(SettingsModalControl::DictDeleteEntry(eid)),
                                            |el| el.border_1().border_color(rgba(t_copy.accent)),
                                        )
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .on_hover(move |hovered, _, cx| {
                                            let _ = root_dh.update(cx, |r, cx| {
                                                r.animate_fade(
                                                    &del_key,
                                                    if *hovered { 1.0 } else { 0.0 },
                                                    cx,
                                                );
                                            });
                                        })
                                        .on_clickable(move |_, _, cx| {
                                            let _ = root_dc.update(cx, |r, cx| {
                                                r.open_delete_dictionary_entry_modal(eid, cx);
                                            });
                                        })
                                        .child(
                                            svg()
                                                .data(ICON_TRASH)
                                                .w(rem(14.))
                                                .h(rem(14.))
                                                .text_color(rgba(lerp_rgb(
                                                    t_copy.text_muted,
                                                    t_copy.error,
                                                    del_hov,
                                                ))),
                                        ),
                                ),
                        );
                    }
                    col.into_any_element()
                }),
                ),
        ),
        )
        .into_any_element()
}

fn render_keycap_pill(t: &Theme, key_label: &str) -> AnyElement {
    let (side_prefix, main_label) = if let Some(rest) = key_label.strip_prefix("left ") {
        (Some("left"), rest)
    } else if let Some(rest) = key_label.strip_prefix("right ") {
        (Some("right"), rest)
    } else {
        (None, key_label)
    };

    div()
        .h(rem(21.))
        .px(rem(6.))
        .rounded(rem(5.5))
        .border_1()
        .border_color(rgba(t.border_color))
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem(3.))
        .when_some(side_prefix, |el, side| {
            el.child(
                div()
                    .font_family(FONT_UI)
                    .font_weight(FontWeight::NORMAL)
                    .text_size(rem(10.5))
                    .text_color(rgba(t.text_muted))
                    .child(side),
            )
        })
        .child(
            div()
                .font_family(FONT_UI)
                .font_weight(FontWeight::NORMAL)
                .text_size(rem(11.5))
                .text_color(rgba(t.text_secondary))
                .child(main_label.to_string()),
        )
        .into_any_element()
}

fn render_shortcut_chord(t: &Theme, chord: &ShortcutChord) -> AnyElement {
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rem(4.));
    for (i, key) in chord.keys.iter().enumerate() {
        if i > 0 {
            row = row.child(
                div()
                    .font_family(FONT_UI)
                    .text_size(rem(11.))
                    .text_color(rgba(t.text_faint))
                    .child("+"),
            );
        }
        row = row.child(render_keycap_pill(t, key));
    }
    row.into_any_element()
}

fn render_dashed_box_border(color: u32, radius_rem: f32) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let scale = (window.rem_size().as_f32() / 16.0).max(0.5);
                    let w = bounds.size.width.as_f32();
                    let h = bounds.size.height.as_f32();
                    if w < 4.0 || h < 4.0 {
                        return;
                    }
                    let inset = 0.5_f32;
                    let x0 = bounds.origin.x.as_f32() + inset;
                    let y0 = bounds.origin.y.as_f32() + inset;
                    let rw = (w - inset * 2.0).max(1.0);
                    let rh = (h - inset * 2.0).max(1.0);
                    let r = (radius_rem * scale).min(rw * 0.5).min(rh * 0.5);

                    // Sample the rounded-rectangle perimeter into dense polyline points
                    // so dashes follow the rounded corners cleanly.
                    let mut pts: Vec<(f32, f32)> = Vec::with_capacity(64);
                    let arc_steps = 8_usize;
                    let push_arc = |pts: &mut Vec<(f32, f32)>,
                                    cx: f32,
                                    cy: f32,
                                    a0: f32,
                                    a1: f32| {
                        for i in 0..=arc_steps {
                            let t = i as f32 / arc_steps as f32;
                            let a = a0 + (a1 - a0) * t;
                            pts.push((cx + r * a.cos(), cy + r * a.sin()));
                        }
                    };
                    use std::f32::consts::{FRAC_PI_2, PI};
                    // Top-left -> Top-right -> Bottom-right -> Bottom-left -> close
                    push_arc(&mut pts, x0 + r, y0 + r, PI, PI + FRAC_PI_2);
                    push_arc(&mut pts, x0 + rw - r, y0 + r, -FRAC_PI_2, 0.0);
                    push_arc(&mut pts, x0 + rw - r, y0 + rh - r, 0.0, FRAC_PI_2);
                    push_arc(&mut pts, x0 + r, y0 + rh - r, FRAC_PI_2, PI);
                    if let Some(&first) = pts.first() {
                        pts.push(first);
                    }

                    let dash_len = 4.0 * scale;
                    let gap_len = 3.0 * scale;
                    let mut drawing = true;
                    let mut rem_seg = dash_len;
                    let mut pb = PathBuilder::stroke(px(1.0));
                    let mut seg_started = false;

                    for win in pts.windows(2) {
                        let (mut ax, mut ay) = win[0];
                        let (bx, by) = win[1];
                        let dx = bx - ax;
                        let dy = by - ay;
                        let mut dist = (dx * dx + dy * dy).sqrt();
                        if dist < 1e-4 {
                            continue;
                        }
                        let ux = dx / dist;
                        let uy = dy / dist;

                        while dist > 1e-4 {
                            let step = dist.min(rem_seg);
                            let nx = ax + ux * step;
                            let ny = ay + uy * step;
                            if drawing {
                                if !seg_started {
                                    pb.move_to(point(px(ax), px(ay)));
                                    seg_started = true;
                                }
                                pb.line_to(point(px(nx), px(ny)));
                            }
                            ax = nx;
                            ay = ny;
                            dist -= step;
                            rem_seg -= step;
                            if rem_seg <= 1e-4 {
                                drawing = !drawing;
                                rem_seg = if drawing { dash_len } else { gap_len };
                                seg_started = false;
                            }
                        }
                    }

                    if let Ok(path) = pb.build() {
                        window.paint_path(path, rgba(color));
                    }
                },
            )
            .w_full()
            .h_full(),
        )
        .into_any_element()
}

fn render_recording_pill(
    t: &Theme,
    root: WeakEntity<RootView>,
    id_prefix: String,
    recording_keys: &[String],
    animate_height: bool,
    fades: &HashMap<String, f32>,
) -> AnyElement {
    let smooth = |x: f32| {
        let c = x.clamp(0.0, 1.0);
        c * c * (3.0 - 2.0 * c)
    };
    let rec_prog = smooth(fades.get("settings-vt-rec-prog").copied().unwrap_or(1.0));
    let cancel_key = format!("vt-hov-rec-cancel-{id_prefix}");
    let cancel_hov = fades.get(&cancel_key).copied().unwrap_or(0.0);
    let root_cancel_h = root.clone();
    let root_cancel = root.clone();

    let display_text = if recording_keys.is_empty() {
        "Press keys...".to_string()
    } else {
        recording_keys.join(" + ")
    };

    let inner = div()
        .opacity(rec_prog)
        .flex()
        .flex_row()
        .items_center()
        .gap(rem(6.))
        .child(
            div()
                .id(format!("{id_prefix}-rec-pill"))
                .relative()
                .h(rem(22.))
                .px(rem(8.))
                .rounded(rem(5.5))
                .flex()
                .flex_row()
                .items_center()
                .child(render_dashed_box_border(t.border_subtle, 5.5))
                .child(
                    div()
                        .font_family(FONT_UI)
                        .font_weight(FontWeight::NORMAL)
                        .text_size(rem(11.5))
                        .text_color(rgba(t.text_faint))
                        .child(display_text),
                ),
        )
        .child(
            div()
                .id(format!("{id_prefix}-rec-cancel"))
                .w(rem(20.))
                .h(rem(20.))
                .rounded(rem(5.))
                .bg(rgba(with_alpha(t.bg_hover, cancel_hov)))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_hover(move |hovered, _, cx| {
                    let _ = root_cancel_h.update(cx, |r, cx| {
                        r.animate_fade(&cancel_key, if *hovered { 1.0 } else { 0.0 }, cx);
                    });
                })
                .on_clickable(move |_, _, cx| {
                    let _ = root_cancel.update(cx, |r, cx| {
                        r.cancel_voice_typing_shortcut_recording(cx);
                    });
                })
                .child(
                    svg()
                        .data(CLOSE_X_SVG)
                        .w(rem(12.))
                        .h(rem(12.))
                        .text_color(rgba(lerp_rgb(t.text_faint, t.text_secondary, cancel_hov))),
                ),
        );

    if animate_height {
        div()
            .h(rem(28.0 * rec_prog))
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_start()
            .child(div().pb(rem(6.)).child(inner))
            .into_any_element()
    } else {
        div().pb(rem(6.)).child(inner).into_any_element()
    }
}

#[allow(clippy::too_many_arguments)]
fn render_voice_typing_tab(
    t: &Theme,
    root: WeakEntity<RootView>,
    voice_typing_enabled: bool,
    macos_permissions: Option<crate::voice_typing_os::MacOsVoiceTypingPermissions>,
    subpage: VoiceTypingSubpage,
    shortcuts: &VoiceTypingShortcuts,
    recording: Option<(VoiceTypingAction, Option<usize>)>,
    recording_keys: &[String],
    removing: &[RemovingVoiceTypingShortcut],
    shortcut_error: Option<&str>,
    replacements: &[VoiceTypingReplacement],
    rep_trigger: &TextFieldState,
    rep_value: &TextFieldState,
    rep_focus: RepField,
    languages: &[String],
    selected_mic: Option<&str>,
    audio_inputs: &[String],
    lang_picker_open: bool,
    mic_picker_open: bool,
    caret_visible: bool,
    scroll: &ScrollHandle,
    lang_scroll: &ScrollHandle,
    mic_scroll: &ScrollHandle,
    focused_control: Option<SettingsModalControl>,
    fades: &HashMap<String, f32>,
) -> AnyElement {
    let body = match subpage {
        VoiceTypingSubpage::Main => render_voice_typing_main(
            t,
            root.clone(),
            voice_typing_enabled,
            macos_permissions,
            shortcuts,
            replacements.len(),
            languages,
            selected_mic,
            audio_inputs,
            lang_picker_open,
            mic_picker_open,
            lang_scroll,
            mic_scroll,
            focused_control,
            fades,
        ),
        VoiceTypingSubpage::KeyboardShortcuts => render_voice_typing_shortcuts(
            t,
            root.clone(),
            shortcuts,
            recording,
            recording_keys,
            removing,
            shortcut_error,
            focused_control,
            fades,
        ),
        VoiceTypingSubpage::Replacements => render_voice_typing_replacements(
            t,
            root.clone(),
            replacements,
            rep_trigger,
            rep_value,
            rep_focus,
            caret_visible,
            focused_control,
            fades,
        ),
    };

    div()
        .id("settings-voice-typing-scroll")
        .track_scroll(scroll)
        .flex_1()
        .min_w(px(0.))
        .min_h(px(0.))
        .overflow_y_scroll()
        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
        .child(
            smooth_scroll_wrapper(
                SmoothScrollId::SettingsVoiceTyping,
                scroll.clone(),
                root,
            )
            .when(subpage == VoiceTypingSubpage::Replacements, |el| {
                el.min_h_full()
            })
            .p(rem(14.))
            .flex()
            .flex_col()
            .gap(rem(8.))
            .child(body),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_voice_typing_main(
    t: &Theme,
    root: WeakEntity<RootView>,
    voice_typing_enabled: bool,
    macos_permissions: Option<crate::voice_typing_os::MacOsVoiceTypingPermissions>,
    shortcuts: &VoiceTypingShortcuts,
    replacement_count: usize,
    languages: &[String],
    selected_mic: Option<&str>,
    audio_inputs: &[String],
    lang_picker_open: bool,
    mic_picker_open: bool,
    lang_scroll: &ScrollHandle,
    mic_scroll: &ScrollHandle,
    focused_control: Option<SettingsModalControl>,
    fades: &HashMap<String, f32>,
) -> AnyElement {
    let t_copy = *t;
    let smooth = |x: f32| {
        let c = x.clamp(0.0, 1.0);
        c * c * (3.0 - 2.0 * c)
    };
    let enable_pos = smooth(
        fades
            .get("settings-vt-enable-pos")
            .copied()
            .unwrap_or(if voice_typing_enabled { 1.0 } else { 0.0 }),
    );
    let shortcuts_row_hov = fades.get("vt-hov-shortcuts-row").copied().unwrap_or(0.0);
    let replace_row_hov = fades.get("vt-hov-replace-row").copied().unwrap_or(0.0);
    let mic_btn_hov = fades.get("vt-hov-mic-btn").copied().unwrap_or(0.0);
    let lang_add_hov = fades.get("vt-hov-lang-add").copied().unwrap_or(0.0);

    let root_toggle = root.clone();
    let root_sc_h = root.clone();
    let root_sc_c = root.clone();
    let root_rep_h = root.clone();
    let root_rep_c = root.clone();
    let root_lang_h = root.clone();
    let root_lang_toggle = root.clone();
    let root_mic_h = root.clone();
    let root_mic_toggle = root.clone();

    let available_langs: Vec<&'static str> = crate::voice_typing::VOICE_TYPING_LANGUAGES
        .iter()
        .copied()
        .filter(|cand| !languages.iter().any(|l| l == cand))
        .collect();

    let lang_dd_op = fades.get("vt-lang-dd-op").copied().unwrap_or(0.0).clamp(0.0, 1.0);
    let mic_dd_op = fades.get("vt-mic-dd-op").copied().unwrap_or(0.0).clamp(0.0, 1.0);

    let lang_dropdown: Option<AnyElement> =
        if (lang_picker_open || lang_dd_op > 0.01) && !available_langs.is_empty() {
            let mut inner = smooth_scroll_wrapper(
                SmoothScrollId::SettingsVtLangDropdown,
                lang_scroll.clone(),
                root.clone(),
            )
            .w_full()
            .px(rem(4.))
            .py(rem(4.))
            .flex()
            .flex_col()
            .gap(rem(2.));

            for (i, &lang) in available_langs.iter().enumerate() {
                let opt_key = format!("vt-hov-lang-opt-{i}");
                let opt_hov = fades.get(&opt_key).copied().unwrap_or(0.0);
                let root_oh = root.clone();
                let root_oc = root.clone();
                let lang_str = lang.to_string();
                inner = inner.child(
                    div()
                        .id(format!("vt-lang-opt-{i}"))
                        .w_full()
                        .h(rem(24.))
                        .pl(rem(6.))
                        .pr(rem(6.))
                        .rounded(rem(8.))
                        .bg(rgba(with_alpha(t_copy.bg_hover, opt_hov)))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgba(t_copy.text_primary))
                        .on_hover(move |hovered, _, cx| {
                            let _ = root_oh.update(cx, |r, cx| {
                                r.animate_fade(&opt_key, if *hovered { 1.0 } else { 0.0 }, cx);
                            });
                        })
                        .on_clickable(move |_, _, cx| {
                            let _ = root_oc.update(cx, |r, cx| {
                                r.add_voice_typing_language(lang_str.clone(), cx);
                            });
                        })
                        .child(lang),
                );
            }

            let panel = div()
                .id("settings-vt-lang-dropdown")
                .track_scroll(lang_scroll)
                .occlude()
                .absolute()
                .top(rem(26.))
                .left_0()
                .w(rem(184.))
                .max_h(rem(200.))
                .overflow_y_scroll()
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                // ALLOW_LEFT_MOUSE_DOWN(propagation-guard): keep clicks inside dropdown from closing it
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .rounded(rem(10.))
                .bg(rgba(t.bg_canvas))
                .border_1()
                .border_color(rgba(t.border_color))
                .shadow(vec![t.shadow_lg()])
                .opacity(lang_dd_op)
                .child(inner);
            Some(deferred(panel).with_priority(1090).into_any_element())
        } else {
            None
        };

    // Borderless wrapping row of language chips (styled like keycap pills) + floating dropdown trigger
    let can_remove_lang = languages.len() > 1;
    let mut lang_row = div()
        .w_full()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(rem(6.));

    for (idx, lang) in languages.iter().enumerate() {
        let lang_name = lang.clone();
        let rem_key = format!("vt-hov-lang-rem-{idx}");
        let rem_hov = fades.get(&rem_key).copied().unwrap_or(0.0);
        let root_rh = root.clone();
        let root_rc = root.clone();
        lang_row = lang_row.child(
            div()
                .id(format!("vt-lang-chip-{idx}"))
                .h(rem(22.))
                .pl(rem(7.))
                .pr(rem(4.))
                .rounded(rem(5.5))
                .bg(rgba(t_copy.bg_elevated))
                .border_1()
                .border_color(rgba(t_copy.border_color))
                .flex_shrink_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(rem(4.))
                .child(
                    div()
                        .font_family(FONT_UI)
                        .font_weight(FontWeight::NORMAL)
                        .text_size(rem(11.5))
                        .text_color(rgba(t_copy.text_secondary))
                        .child(lang.clone()),
                )
                .child(
                    div()
                        .id(format!("vt-lang-chip-x-{idx}"))
                        .w(rem(14.))
                        .h(rem(14.))
                        .rounded(rem(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(can_remove_lang, |el| el.cursor_pointer())
                        .when(!can_remove_lang, |el| el.opacity(0.35))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_hover(move |hovered, _, cx| {
                            if can_remove_lang {
                                let _ = root_rh.update(cx, |r, cx| {
                                    r.animate_fade(
                                        &rem_key,
                                        if *hovered { 1.0 } else { 0.0 },
                                        cx,
                                    );
                                });
                            }
                        })
                        .on_clickable(move |_, _, cx| {
                            cx.stop_propagation();
                            if can_remove_lang {
                                let _ = root_rc.update(cx, |r, cx| {
                                    r.remove_voice_typing_language(&lang_name, cx);
                                });
                            }
                        })
                        .child(
                            svg()
                                .data(CLOSE_X_SVG)
                                .w(rem(11.))
                                .h(rem(11.))
                                .text_color(rgba(lerp_rgb(
                                    t_copy.text_faint,
                                    t_copy.text_secondary,
                                    rem_hov,
                                ))),
                        ),
                ),
        );
    }

    if !available_langs.is_empty() {
        lang_row = lang_row.child(
            div()
                .relative()
                .flex_shrink_0()
                .child(
                    div()
                        .id("settings-vt-lang-add-btn")
                        .h(rem(22.))
                        .px(rem(7.))
                        .rounded(rem(5.5))
                        .bg(rgba(lerp_rgb(t.bg_canvas, t.bg_hover, lang_add_hov)))
                        .border_1()
                        .border_color(rgba(t.border_color))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(rem(4.))
                        .cursor_pointer()
                        // ALLOW_LEFT_MOUSE_DOWN(propagation-guard): keep trigger click from card-level dismissal
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_hover(move |hovered, _, cx| {
                            let _ = root_lang_h.update(cx, |r, cx| {
                                r.animate_fade(
                                    "vt-hov-lang-add",
                                    if *hovered { 1.0 } else { 0.0 },
                                    cx,
                                );
                            });
                        })
                        .on_clickable(move |_, _, cx| {
                            let _ = root_lang_toggle.update(cx, |r, cx| {
                                r.toggle_voice_typing_lang_picker(cx);
                            });
                        })
                        .child(
                            div()
                                .font_family(FONT_UI)
                                .font_weight(FontWeight::NORMAL)
                                .text_size(rem(11.5))
                                .text_color(rgba(t.text_secondary))
                                .child("Add language"),
                        )
                        .child(
                            svg()
                                .data(CHEVRON_DOWN_SVG)
                                .w(rem(11.5))
                                .h(rem(11.5))
                                .text_color(rgba(t.text_muted)),
                        ),
                )
                .when_some(lang_dropdown, |el, dd| el.child(dd)),
        );
    }

    let active_mic_label = selected_mic
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("System default")
        .to_string();

    let mic_dropdown: Option<AnyElement> = if mic_picker_open || mic_dd_op > 0.01 {
        let mut inner = smooth_scroll_wrapper(
            SmoothScrollId::SettingsVtMicDropdown,
            mic_scroll.clone(),
            root.clone(),
        )
        .w_full()
        .px(rem(4.))
        .py(rem(4.))
        .flex()
        .flex_col()
        .gap(rem(2.));

        let mut options: Vec<(Option<String>, String)> =
            vec![(None, "System default".to_string())];
        for dev in audio_inputs {
            options.push((Some(dev.clone()), dev.clone()));
        }

        for (i, (dev_opt, label)) in options.into_iter().enumerate() {
            let is_selected = selected_mic == dev_opt.as_deref();
            let opt_key = format!("vt-hov-mic-opt-{i}");
            let opt_hov = fades.get(&opt_key).copied().unwrap_or(0.0);
            let k = opt_hov.max(if is_selected { 1.0 } else { 0.0 });
            let root_oh = root.clone();
            let root_oc = root.clone();
            inner = inner.child(
                div()
                    .id(format!("vt-mic-opt-{i}"))
                    .w_full()
                    .h(rem(24.))
                    .pl(rem(6.))
                    .pr(rem(6.))
                    .rounded(rem(8.))
                    .bg(rgba(with_alpha(t_copy.bg_hover, k)))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(rem(6.))
                    .on_hover(move |hovered, _, cx| {
                        let _ = root_oh.update(cx, |r, cx| {
                            r.animate_fade(&opt_key, if *hovered { 1.0 } else { 0.0 }, cx);
                        });
                    })
                    .on_clickable(move |_, _, cx| {
                        let _ = root_oc.update(cx, |r, cx| {
                            r.set_voice_typing_mic(dev_opt.clone(), cx);
                        });
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgba(t_copy.text_primary))
                            .child(label),
                    )
                    .when(is_selected, |el| {
                        el.child(
                            svg()
                                .data(CHECK_SVG)
                                .w(rem(12.))
                                .h(rem(12.))
                                .flex_shrink_0()
                                .text_color(rgba(t_copy.text_secondary)),
                        )
                    }),
            );
        }

        let panel = div()
            .id("settings-vt-mic-dropdown")
            .track_scroll(mic_scroll)
            .occlude()
            .absolute()
            .top(rem(36.))
            .right_0()
            .w(rem(232.))
            .max_h(rem(200.))
            .overflow_y_scroll()
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            // ALLOW_LEFT_MOUSE_DOWN(propagation-guard): keep clicks inside dropdown from closing it
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .rounded(rem(10.))
            .bg(rgba(t.bg_canvas))
            .border_1()
            .border_color(rgba(t.border_color))
            .shadow(vec![t.shadow_lg()])
            .opacity(mic_dd_op)
            .child(inner);
        Some(deferred(panel).with_priority(1090).into_any_element())
    } else {
        None
    };

    let primary_preview: AnyElement = if let Some(binding) = shortcuts.primary_start_binding() {
        if let Some(first_chord) = binding.chords.first() {
            render_shortcut_chord(t, first_chord)
        } else {
            div()
                .font_family(FONT_UI)
                .text_size(rem(11.5))
                .text_color(rgba(t.text_faint))
                .child("Not set")
                .into_any_element()
        }
    } else {
        div()
            .font_family(FONT_UI)
            .text_size(rem(11.5))
            .text_color(rgba(t.text_faint))
            .child("Not set")
            .into_any_element()
    };

    let macos_perm_banner: Option<AnyElement> = macos_permissions
        .filter(|p| p.any_missing())
        .map(|perms| {
            let root_refresh = root.clone();
            let root_ax = root.clone();
            let root_im = root.clone();
            let render_perm_row = |id: &'static str,
                                   label: &'static str,
                                   detail: &'static str,
                                   granted: bool,
                                   pane: crate::voice_typing_os::MacOsPrivacyPane,
                                   root_btn: WeakEntity<RootView>| {
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(rem(8.))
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
                                    .text_size(rem(12.))
                                    .line_height(rem(15.))
                                    .text_color(rgba(t_copy.text_primary))
                                    .child(label),
                            )
                            .child(
                                div()
                                    .font_family(FONT_UI)
                                    .text_size(rem(11.))
                                    .line_height(rem(14.))
                                    .text_color(rgba(t_copy.text_muted))
                                    .child(detail),
                            ),
                    )
                    .child(if granted {
                        div()
                            .h(rem(22.))
                            .px(rem(8.))
                            .rounded(rem(6.))
                            .bg(rgba(t_copy.bg_canvas))
                            .border_1()
                            .border_color(rgba(t_copy.border_subtle))
                            .flex()
                            .items_center()
                            .font_family(FONT_UI)
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(rem(11.))
                            .text_color(rgba(t_copy.text_muted))
                            .child("Granted")
                            .into_any_element()
                    } else {
                        div()
                            .id(id)
                            .h(rem(22.))
                            .px(rem(8.))
                            .rounded(rem(6.))
                            .bg(rgba(t_copy.bg_canvas))
                            .border_1()
                            .border_color(rgba(t_copy.border_color))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .font_family(FONT_UI)
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(rem(11.))
                            .text_color(rgba(t_copy.text_primary))
                            .on_clickable(move |_, _, cx| {
                                let _ = root_btn.update(cx, |r, cx| {
                                    r.open_voice_typing_macos_privacy_pane(pane, cx);
                                });
                            })
                            .child("Open Settings")
                            .into_any_element()
                    })
            };

            div()
                .id("settings-vt-macos-permissions")
                .w_full()
                .rounded(rem(14.))
                .bg(rgba(t.bg_elevated))
                .border_1()
                .border_color(rgba(with_alpha(t.accent, 0.45)))
                .px(rem(14.))
                .py(rem(12.))
                .flex()
                .flex_col()
                .gap(rem(8.))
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
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .font_family(FONT_UI)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_size(rem(12.5))
                                        .line_height(rem(15.))
                                        .text_color(rgba(t.text_primary))
                                        .child("macOS permissions required"),
                                )
                                .child(
                                    div()
                                        .font_family(FONT_UI)
                                        .text_size(rem(11.))
                                        .line_height(rem(14.))
                                        .text_color(rgba(t.text_muted))
                                        .child(
                                            "Grant access in System Settings so global shortcuts and auto-paste work across apps.",
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .id("settings-vt-macos-perm-recheck")
                                .h(rem(22.))
                                .px(rem(8.))
                                .rounded(rem(6.))
                                .bg(rgba(t.bg_canvas))
                                .border_1()
                                .border_color(rgba(t.border_color))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .font_family(FONT_UI)
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(rem(11.))
                                .text_color(rgba(t.text_secondary))
                                .on_clickable(move |_, _, cx| {
                                    let _ = root_refresh.update(cx, |r, cx| {
                                        r.refresh_voice_typing_macos_permissions(cx);
                                    });
                                })
                                .child("Re-check"),
                        ),
                )
                .child(render_dashed_divider(t.border_color, 0.0, 0.0))
                .child(render_perm_row(
                    "settings-vt-macos-perm-accessibility",
                    "Accessibility",
                    "Required to paste text into focused fields and detect text inputs.",
                    perms.accessibility_granted,
                    crate::voice_typing_os::MacOsPrivacyPane::Accessibility,
                    root_ax,
                ))
                .child(render_perm_row(
                    "settings-vt-macos-perm-input-monitoring",
                    "Input Monitoring",
                    "Required to listen for global Voice Typing shortcuts in other apps.",
                    perms.input_monitoring_granted,
                    crate::voice_typing_os::MacOsPrivacyPane::InputMonitoring,
                    root_im,
                ))
                .into_any_element()
        });

    div()
        .w_full()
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
                .child("Voice typing"),
        )
        .when_some(macos_perm_banner, |el, banner| el.child(banner))
        .child(
            div()
                .w_full()
                .rounded(rem(16.))
                .bg(rgba(t.bg_elevated))
                .border_1()
                .border_color(rgba(t.border_color))
                .overflow_hidden()
                .flex()
                .flex_col()
                // Row 1: Enable Voice typing
                .child(
                    div()
                        .id("settings-row-vt-enable")
                        .px(rem(14.))
                        .py(rem(12.))
                        .rounded_t(rem(15.))
                        .bg(rgba(t.bg_elevated))
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(rem(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w(rem(140.))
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
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            svg()
                                                .data(VOICE_TYPING_SVG)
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
                                                .child("Enable voice typing"),
                                        )
                                        .child(
                                            div()
                                                .font_family(FONT_UI)
                                                .text_size(rem(11.5))
                                                .line_height(rem(14.))
                                                .text_color(rgba(t.text_muted))
                                                .child("Dictate into any app with your microphone."),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .id("settings-vt-enable-toggle")
                                .relative()
                                .w(rem(36.))
                                .h(rem(20.))
                                .rounded(rem(10.))
                                .bg(rgba(lerp_rgb(t.bg_canvas, t.accent, enable_pos)))
                                .border(px(if focused_control
                                    == Some(SettingsModalControl::VoiceTypingEnableToggle)
                                {
                                    2.0
                                } else {
                                    1.0
                                }))
                                .border_color(rgba(if focused_control
                                    == Some(SettingsModalControl::VoiceTypingEnableToggle)
                                {
                                    if voice_typing_enabled {
                                        t.text_primary
                                    } else {
                                        t.accent
                                    }
                                } else {
                                    lerp_rgb(t.border_color, t.accent, enable_pos)
                                }))
                                .flex_shrink_0()
                                .cursor_pointer()
                                .on_clickable(move |_, _, cx| {
                                    let _ = root_toggle.update(cx, |r, cx| {
                                        r.set_voice_typing_enabled(!voice_typing_enabled, cx);
                                    });
                                })
                                .child(
                                    div()
                                        .absolute()
                                        .top(rem(1.5))
                                        .left(rem(1.5 + 16.0 * enable_pos))
                                        .w(rem(15.))
                                        .h(rem(15.))
                                        .rounded(rem(7.5))
                                        .bg(rgba(lerp_rgb(
                                            t.text_muted,
                                            0xffffffff,
                                            enable_pos,
                                        ))),
                                ),
                        ),
                )
                .child(render_dashed_divider(t.border_color, 14.0, 0.0))
                // Row 2: Keyboard shortcuts (navigates to Keyboard shortcuts subpage)
                .child(
                    div()
                        .id("settings-row-vt-shortcuts")
                        .px(rem(14.))
                        .py(rem(12.))
                        .rounded_b(rem(15.))
                        .bg(rgba(lerp_rgb(
                            t.bg_elevated,
                            t.bg_hover,
                            shortcuts_row_hov,
                        )))
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(rem(10.))
                        .cursor_pointer()
                        .on_hover(move |hovered, _, cx| {
                            let _ = root_sc_h.update(cx, |r, cx| {
                                r.animate_fade(
                                    "vt-hov-shortcuts-row",
                                    if *hovered { 1.0 } else { 0.0 },
                                    cx,
                                );
                            });
                        })
                        .on_clickable(move |_, _, cx| {
                            let _ = root_sc_c.update(cx, |r, cx| {
                                r.set_voice_typing_subpage(
                                    VoiceTypingSubpage::KeyboardShortcuts,
                                    cx,
                                );
                            });
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w(rem(140.))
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
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            svg()
                                                .data(KEYBOARD_SVG)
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
                                                .child("Keyboard shortcuts"),
                                        )
                                        .child(
                                            div()
                                                .font_family(FONT_UI)
                                                .text_size(rem(11.5))
                                                .line_height(rem(14.))
                                                .text_color(rgba(t.text_muted))
                                                .child("Choose the keys you press to voice type."),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(rem(8.))
                                .child(primary_preview)
                                .child(
                                    svg()
                                        .data(CHEVRON_RIGHT_SVG)
                                        .w(rem(15.))
                                        .h(rem(15.))
                                        .flex_shrink_0()
                                        .text_color(rgba(lerp_rgb(
                                            t.text_muted,
                                            t.text_primary,
                                            shortcuts_row_hov,
                                        ))),
                                ),
                        ),
                ),
        )
        // General section title
        .child(
            div()
                .pl(rem(10.))
                .pt(rem(6.))
                .font_family(FONT_UI)
                .font_weight(FontWeight::NORMAL)
                .text_size(rem(13.))
                .text_color(rgba(t.text_muted))
                .child("General"),
        )
        // General card: Languages + Microphone
        .child(
            div()
                .w_full()
                .rounded(rem(16.))
                .bg(rgba(t.bg_elevated))
                .border_1()
                .border_color(rgba(t.border_color))
                .overflow_hidden()
                .flex()
                .flex_col()
                // Row 1: Languages
                .child(
                    div()
                        .id("settings-row-vt-languages")
                        .px(rem(14.))
                        .py(rem(12.))
                        .rounded_t(rem(15.))
                        .bg(rgba(t.bg_elevated))
                        .flex()
                        .flex_col()
                        .gap(rem(9.))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .flex_row()
                                .items_start()
                                .gap(rem(10.))
                                .child(
                                    div()
                                        .w(rem(30.))
                                        .h(rem(30.))
                                        .rounded(rem(8.))
                                        .bg(rgba(t.bg_canvas))
                                        .border_1()
                                        .border_color(rgba(t.border_subtle))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            svg()
                                                .data(VT_LANGUAGES_SVG)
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
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .font_family(FONT_UI)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_size(rem(13.))
                                                .line_height(rem(15.))
                                                .text_color(rgba(t.text_primary))
                                                .child("Languages"),
                                        )
                                        .child(
                                            div()
                                                .font_family(FONT_UI)
                                                .text_size(rem(11.5))
                                                .line_height(rem(15.))
                                                .text_color(rgba(t.text_muted))
                                                .child("Voice typing is more accurate when it knows the languages you speak. It still understands other languages."),
                                        ),
                                ),
                        )
                        .child(div().pl(rem(40.)).w_full().child(lang_row)),
                )
                .child(render_dashed_divider(t.border_color, 14.0, 0.0))
                // Row 2: Microphone
                .child(
                    div()
                        .id("settings-row-vt-mic")
                        .px(rem(14.))
                        .py(rem(12.))
                        .rounded_b(rem(15.))
                        .bg(rgba(t.bg_elevated))
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(rem(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w(rem(140.))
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
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            svg()
                                                .data(VT_MIC_SVG)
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
                                                .child("Microphone"),
                                        )
                                        .child(
                                            div()
                                                .font_family(FONT_UI)
                                                .text_size(rem(11.5))
                                                .line_height(rem(14.))
                                                .text_color(rgba(t.text_muted))
                                                .child("Choose a microphone for voice typing. We recommend a built-in or wired microphone."),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .relative()
                                .flex_shrink_0()
                                .child(
                                    div()
                                        .id("settings-vt-mic-btn")
                                        .w(rem(188.))
                                        .h(rem(32.))
                                        .px(rem(10.))
                                        .rounded(rem(9.))
                                        .bg(rgba(lerp_rgb(
                                            t.bg_canvas,
                                            t.bg_hover,
                                            mic_btn_hov,
                                        )))
                                        .border_1()
                                        .border_color(rgba(t.border_color))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap(rem(6.))
                                        .cursor_pointer()
                                        // ALLOW_LEFT_MOUSE_DOWN(propagation-guard): keep trigger click from card-level dismissal
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_hover(move |hovered, _, cx| {
                                            let _ = root_mic_h.update(cx, |r, cx| {
                                                r.animate_fade(
                                                    "vt-hov-mic-btn",
                                                    if *hovered { 1.0 } else { 0.0 },
                                                    cx,
                                                );
                                            });
                                        })
                                        .on_clickable(move |_, _, cx| {
                                            let _ = root_mic_toggle.update(cx, |r, cx| {
                                                r.toggle_voice_typing_mic_picker(cx);
                                            });
                                        })
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .font_family(FONT_UI)
                                                .font_weight(FontWeight::NORMAL)
                                                .text_size(rem(12.5))
                                                .text_color(rgba(t.text_primary))
                                                .child(active_mic_label),
                                        )
                                        .child(
                                            svg()
                                                .data(CHEVRON_DOWN_SVG)
                                                .w(rem(14.))
                                                .h(rem(14.))
                                                .flex_shrink_0()
                                                .text_color(rgba(t.text_muted)),
                                        ),
                                )
                                .when_some(mic_dropdown, |el, dd| el.child(dd)),
                        ),
                ),
        )
        // Customization section title (styled in our sans muted section label style)
        .child(
            div()
                .pl(rem(10.))
                .pt(rem(6.))
                .font_family(FONT_UI)
                .font_weight(FontWeight::NORMAL)
                .text_size(rem(13.))
                .text_color(rgba(t.text_muted))
                .child("Customization"),
        )
        // Customization card: Replace
        .child(
            div()
                .w_full()
                .rounded(rem(16.))
                .bg(rgba(t.bg_elevated))
                .border_1()
                .border_color(rgba(t.border_color))
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("settings-row-vt-replace")
                        .px(rem(14.))
                        .py(rem(12.))
                        .rounded(rem(15.))
                        .bg(rgba(lerp_rgb(
                            t.bg_elevated,
                            t.bg_hover,
                            replace_row_hov,
                        )))
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(rem(10.))
                        .cursor_pointer()
                        .on_hover(move |hovered, _, cx| {
                            let _ = root_rep_h.update(cx, |r, cx| {
                                r.animate_fade(
                                    "vt-hov-replace-row",
                                    if *hovered { 1.0 } else { 0.0 },
                                    cx,
                                );
                            });
                        })
                        .on_clickable(move |_, _, cx| {
                            let _ = root_rep_c.update(cx, |r, cx| {
                                r.set_voice_typing_subpage(VoiceTypingSubpage::Replacements, cx);
                            });
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w(rem(140.))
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
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            svg()
                                                .data(VT_REPLACE_SVG)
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
                                                .child("Replace"),
                                        )
                                        .child(
                                            div()
                                                .font_family(FONT_UI)
                                                .text_size(rem(11.5))
                                                .line_height(rem(14.))
                                                .text_color(rgba(t.text_muted))
                                                .child("Say a phrase to type saved text."),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(rem(8.))
                                .when(replacement_count > 0, |el| {
                                    el.child(
                                        div()
                                            .font_family(FONT_UI)
                                            .text_size(rem(12.))
                                            .text_color(rgba(t.text_muted))
                                            .child(replacement_count.to_string()),
                                    )
                                })
                                .child(
                                    svg()
                                        .data(CHEVRON_RIGHT_SVG)
                                        .w(rem(15.))
                                        .h(rem(15.))
                                        .flex_shrink_0()
                                        .text_color(rgba(lerp_rgb(
                                            t.text_muted,
                                            t.text_primary,
                                            replace_row_hov,
                                        ))),
                                ),
                        ),
                ),
        )
        .into_any_element()
}

fn render_shortcut_chords(t: &Theme, binding: &ShortcutBinding) -> AnyElement {
    if binding.chords.len() <= 1 {
        if let Some(chord) = binding.chords.first() {
            render_shortcut_chord(t, chord)
        } else {
            div().into_any_element()
        }
    } else {
        let mut col = div().flex().flex_col().items_end().gap(rem(4.));
        for (ci, chord) in binding.chords.iter().enumerate() {
            if ci == 0 {
                col = col.child(render_shortcut_chord(t, chord));
            } else {
                col = col.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(rem(6.))
                        .child(
                            div()
                                .font_family(FONT_UI)
                                .text_size(rem(11.))
                                .text_color(rgba(t.text_faint))
                                .child("then"),
                        )
                        .child(render_shortcut_chord(t, chord)),
                );
            }
        }
        col.into_any_element()
    }
}

fn render_removing_shortcut_row(
    t: &Theme,
    item: &RemovingVoiceTypingShortcut,
    fades: &HashMap<String, f32>,
) -> AnyElement {
    let smooth = |x: f32| {
        let c = x.clamp(0.0, 1.0);
        c * c * (3.0 - 2.0 * c)
    };
    let p = smooth(fades.get(&item.fade_key).copied().unwrap_or(0.0));
    let full_h = if item.binding.chords.len() > 1 {
        56.0_f32
    } else {
        31.0_f32
    };
    div()
        .h(rem(full_h * p))
        .overflow_hidden()
        .opacity(p)
        .flex()
        .flex_col()
        .justify_start()
        .child(
            div()
                .pb(rem(6.))
                .flex()
                .flex_row()
                .items_center()
                .gap(rem(6.))
                .child(div().p(px(2.)).child(render_shortcut_chords(t, &item.binding)))
                .child(
                    div()
                        .w(rem(20.))
                        .h(rem(20.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .data(CLOSE_X_SVG)
                                .w(rem(12.))
                                .h(rem(12.))
                                .text_color(rgba(t.text_faint)),
                        ),
                ),
        )
        .into_any_element()
}

fn render_shortcut_binding_row(
    t: &Theme,
    root: WeakEntity<RootView>,
    action: VoiceTypingAction,
    idx: usize,
    binding: &ShortcutBinding,
    can_remove: bool,
    fades: &HashMap<String, f32>,
) -> AnyElement {
    let smooth = |x: f32| {
        let c = x.clamp(0.0, 1.0);
        c * c * (3.0 - 2.0 * c)
    };
    let bind_key = format!("vt-hov-bind-{}-{idx}", action.id());
    let del_key = format!("vt-hov-del-{}-{idx}", action.id());
    let in_key = format!("vt-bind-in-{}-{idx}", action.id());
    let bind_hov = fades.get(&bind_key).copied().unwrap_or(0.0);
    let del_hov = fades.get(&del_key).copied().unwrap_or(0.0);
    let enter_p = smooth(fades.get(&in_key).copied().unwrap_or(1.0));

    let root_bh = root.clone();
    let root_bc = root.clone();
    let root_dh = root.clone();
    let root_dc = root.clone();

    let chords_el = render_shortcut_chords(t, binding);

    div()
        .pb(rem(6.))
        .opacity(enter_p)
        .flex()
        .flex_row()
        .items_center()
        .gap(rem(6.))
        .child(
            div()
                .id(format!("vt-bind-btn-{}-{idx}", action.id()))
                .p(px(2.))
                .rounded(rem(8.))
                .bg(rgba(with_alpha(t.bg_hover, bind_hov * 0.7)))
                .cursor_pointer()
                .on_hover(move |hovered, _, cx| {
                    let _ = root_bh.update(cx, |r, cx| {
                        r.animate_fade(&bind_key, if *hovered { 1.0 } else { 0.0 }, cx);
                    });
                })
                .on_clickable(move |_, _, cx| {
                    let _ = root_bc.update(cx, |r, cx| {
                        r.start_voice_typing_shortcut_recording(action, Some(idx), cx);
                    });
                })
                .child(chords_el),
        )
        .child(
            div()
                .id(format!("vt-del-btn-{}-{idx}", action.id()))
                .w(rem(20.))
                .h(rem(20.))
                .rounded(rem(5.))
                .bg(rgba(with_alpha(
                    t.bg_hover,
                    if can_remove { del_hov } else { 0.0 },
                )))
                .when(!can_remove, |el| el.opacity(0.32))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .when(can_remove, |el| {
                    el.cursor_pointer()
                        .on_hover(move |hovered, _, cx| {
                            let _ = root_dh.update(cx, |r, cx| {
                                r.animate_fade(&del_key, if *hovered { 1.0 } else { 0.0 }, cx);
                            });
                        })
                        .on_clickable(move |_, _, cx| {
                            let _ = root_dc.update(cx, |r, cx| {
                                r.remove_voice_typing_shortcut(action, idx, cx);
                            });
                        })
                })
                .child(
                    svg()
                        .data(CLOSE_X_SVG)
                        .w(rem(12.))
                        .h(rem(12.))
                        .text_color(rgba(if can_remove {
                            lerp_rgb(t.text_faint, t.text_secondary, del_hov)
                        } else {
                            t.text_faint
                        })),
                ),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_voice_typing_shortcuts(
    t: &Theme,
    root: WeakEntity<RootView>,
    shortcuts: &VoiceTypingShortcuts,
    recording: Option<(VoiceTypingAction, Option<usize>)>,
    recording_keys: &[String],
    removing: &[RemovingVoiceTypingShortcut],
    shortcut_error: Option<&str>,
    _focused_control: Option<SettingsModalControl>,
    fades: &HashMap<String, f32>,
) -> AnyElement {
    let smooth = |x: f32| {
        let c = x.clamp(0.0, 1.0);
        c * c * (3.0 - 2.0 * c)
    };
    let back_hov = fades.get("vt-hov-back").copied().unwrap_or(0.0);
    let err_p = smooth(fades.get("vt-err-prog").copied().unwrap_or(0.0));
    let err_close_hov = fades.get("vt-hov-err-close").copied().unwrap_or(0.0);
    let root_back_h = root.clone();
    let root_back_c = root.clone();
    let root_err_h = root.clone();
    let root_err_c = root.clone();

    let mut card = div()
        .w_full()
        .rounded(rem(16.))
        .bg(rgba(t.bg_elevated))
        .border_1()
        .border_color(rgba(t.border_color))
        .overflow_hidden()
        .flex()
        .flex_col();

    let total_actions = VoiceTypingAction::ALL.len();
    for (row_idx, action) in VoiceTypingAction::ALL.iter().copied().enumerate() {
        if row_idx > 0 {
            card = card.child(render_dashed_divider(t.border_color, 14.0, 0.0));
        }

        let bindings = shortcuts.bindings(action);
        let add_key = format!("vt-hov-add-{}", action.id());
        let add_hov = fades.get(&add_key).copied().unwrap_or(0.0);
        let root_add_h = root.clone();
        let root_add_c = root.clone();

        let mut right_col = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_end();

        let can_remove = bindings.len() > 1;
        for (idx, binding) in bindings.iter().enumerate() {
            for rem_item in removing
                .iter()
                .filter(|r| r.action == action && r.idx == idx)
            {
                right_col = right_col.child(render_removing_shortcut_row(t, rem_item, fades));
            }
            if recording == Some((action, Some(idx))) {
                right_col = right_col.child(render_recording_pill(
                    t,
                    root.clone(),
                    format!("vt-{}-{idx}", action.id()),
                    recording_keys,
                    false,
                    fades,
                ));
            } else {
                right_col = right_col.child(render_shortcut_binding_row(
                    t,
                    root.clone(),
                    action,
                    idx,
                    binding,
                    can_remove,
                    fades,
                ));
            }
        }

        for rem_item in removing
            .iter()
            .filter(|r| r.action == action && r.idx >= bindings.len())
        {
            right_col = right_col.child(render_removing_shortcut_row(t, rem_item, fades));
        }

        if recording == Some((action, None)) {
            right_col = right_col.child(render_recording_pill(
                t,
                root.clone(),
                format!("vt-{}-new", action.id()),
                recording_keys,
                true,
                fades,
            ));
        }

        right_col = right_col.child(
            div()
                .id(format!("vt-add-btn-{}", action.id()))
                .px(rem(6.))
                .py(rem(2.))
                .rounded(rem(6.))
                .bg(rgba(with_alpha(t.bg_hover, add_hov)))
                .cursor_pointer()
                .font_family(FONT_UI)
                .font_weight(FontWeight::NORMAL)
                .text_size(rem(11.5))
                .text_color(rgba(lerp_rgb(t.text_muted, t.text_secondary, add_hov)))
                .on_hover(move |hovered, _, cx| {
                    let _ = root_add_h.update(cx, |r, cx| {
                        r.animate_fade(&add_key, if *hovered { 1.0 } else { 0.0 }, cx);
                    });
                })
                .on_clickable(move |_, _, cx| {
                    let _ = root_add_c.update(cx, |r, cx| {
                        r.start_voice_typing_shortcut_recording(action, None, cx);
                    });
                })
                .child("Add shortcut"),
        );

        card = card.child(
            div()
                .id(format!("settings-vt-action-{}", action.id()))
                .px(rem(14.))
                .py(rem(12.))
                .when(row_idx == 0, |el| el.rounded_t(rem(15.)))
                .when(row_idx + 1 == total_actions, |el| el.rounded_b(rem(15.)))
                .flex()
                .flex_row()
                .flex_wrap()
                .items_start()
                .justify_between()
                .gap(rem(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w(rem(150.))
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(rem(10.))
                        .child(
                            div()
                                .w(rem(30.))
                                .h(rem(30.))
                                .rounded(rem(8.))
                                .bg(rgba(t.bg_canvas))
                                .border_1()
                                .border_color(rgba(t.border_subtle))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .data(voice_typing_action_icon(action))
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
                                .gap(px(2.))
                                .child(
                                    div()
                                        .font_family(FONT_UI)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_size(rem(13.))
                                        .line_height(rem(15.))
                                        .text_color(rgba(t.text_primary))
                                        .child(action.title()),
                                )
                                .child(
                                    div()
                                        .font_family(FONT_UI)
                                        .text_size(rem(11.5))
                                        .line_height(rem(14.))
                                        .text_color(rgba(t.text_muted))
                                        .child(action.description()),
                                ),
                        ),
                )
                .child(right_col),
        );
    }

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(rem(10.))
        // Top-left back button
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .child(
                    div()
                        .id("settings-vt-back")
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
                                    "vt-hov-back",
                                    if *hovered { 1.0 } else { 0.0 },
                                    cx,
                                );
                            });
                        })
                        .on_clickable(move |_, _, cx| {
                            let _ = root_back_c.update(cx, |r, cx| {
                                r.set_voice_typing_subpage(VoiceTypingSubpage::Main, cx);
                            });
                        })
                        .child(
                            svg()
                                .data(CHEVRON_LEFT_SVG)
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
                                .child("Voice typing"),
                        ),
                ),
        )
        // Page title + subtitle
        .child(
            div()
                .pl(rem(6.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .font_family(FONT_SERIF)
                        .font_weight(FontWeight::NORMAL)
                        .text_size(rem(19.))
                        .line_height(rem(23.))
                        .text_color(rgba(t.text_primary))
                        .child("Keyboard shortcuts"),
                )
                .child(
                    div()
                        .font_family(FONT_UI)
                        .font_weight(FontWeight::NORMAL)
                        .text_size(rem(11.))
                        .line_height(rem(14.))
                        .text_color(rgba(t.text_muted))
                        .child("Choose the keys you press to voice type in any app."),
                ),
        )
        // Animated duplicate-keybind conflict error banner
        .when_some(shortcut_error.filter(|_| err_p > 0.01), |el, msg| {
            el.child(
                div()
                    .w_full()
                    .max_h(rem(64.0 * err_p))
                    .overflow_hidden()
                    .opacity(err_p)
                    .child(
                        div()
                            .w_full()
                            .min_h(rem(30.))
                            .py(rem(5.))
                            .pl(rem(11.))
                            .pr(rem(4.))
                            .rounded(rem(10.))
                            .bg(rgba(with_alpha(t.error, 0.10)))
                            .border_1()
                            .border_color(rgba(with_alpha(t.error, 0.35)))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(rem(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .font_family(FONT_UI)
                                    .font_weight(FontWeight::NORMAL)
                                    .text_size(rem(11.5))
                                    .line_height(rem(15.))
                                    .text_color(rgba(t.error))
                                    .child(msg.to_string()),
                            )
                            .child(
                                div()
                                    .id("vt-err-close")
                                    .w(rem(20.))
                                    .h(rem(20.))
                                    .rounded(rem(5.))
                                    .bg(rgba(with_alpha(t.error, 0.14 * err_close_hov)))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .on_hover(move |hovered, _, cx| {
                                        let _ = root_err_h.update(cx, |r, cx| {
                                            r.animate_fade(
                                                "vt-hov-err-close",
                                                if *hovered { 1.0 } else { 0.0 },
                                                cx,
                                            );
                                        });
                                    })
                                    .on_clickable(move |_, _, cx| {
                                        let _ = root_err_c.update(cx, |r, cx| {
                                            r.dismiss_voice_typing_shortcut_error(cx);
                                        });
                                    })
                                    .child(
                                        svg()
                                            .data(CLOSE_X_SVG)
                                            .w(rem(12.))
                                            .h(rem(12.))
                                            .text_color(rgba(t.error)),
                                    ),
                            ),
                    ),
            )
        })
        .child(card)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_voice_typing_replacements(
    t: &Theme,
    root: WeakEntity<RootView>,
    replacements: &[VoiceTypingReplacement],
    rep_trigger: &TextFieldState,
    rep_value: &TextFieldState,
    rep_focus: RepField,
    caret_visible: bool,
    focused_control: Option<SettingsModalControl>,
    fades: &HashMap<String, f32>,
) -> AnyElement {
    let t_copy = *t;
    let back_hov = fades.get("vt-hov-back").copied().unwrap_or(0.0);
    let add_hov = fades.get("vt-hov-rep-add").copied().unwrap_or(0.0);
    let can_add =
        !rep_trigger.as_str().trim().is_empty() && !rep_value.as_str().trim().is_empty();

    let trig_focused = if focused_control.is_some() {
        focused_control == Some(SettingsModalControl::VoiceTypingRepTriggerInput)
    } else {
        rep_focus == RepField::Trigger
    };
    let val_focused = if focused_control.is_some() {
        focused_control == Some(SettingsModalControl::VoiceTypingRepValueInput)
    } else {
        rep_focus == RepField::Value
    };

    let root_back_h = root.clone();
    let root_back_c = root.clone();
    let root_trig_d = root.clone();
    let root_trig_m = root.clone();
    let root_val_d = root.clone();
    let root_val_m = root.clone();
    let root_add_h = root.clone();
    let root_add_c = root.clone();

    let mut list_card = div()
        .flex_1()
        .min_h(rem(140.))
        .w_full()
        .rounded(rem(16.))
        .bg(rgba(t.bg_elevated))
        .border_1()
        .border_color(rgba(t.border_color))
        .overflow_hidden()
        .flex()
        .flex_col();

    if replacements.is_empty() {
        list_card = list_card.child(
            div()
                .p(rem(16.))
                .rounded(rem(15.))
                .bg(rgba(t.bg_elevated))
                .flex()
                .flex_col()
                .gap(rem(4.))
                .child(
                    div()
                        .font_family(FONT_UI)
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(rem(13.))
                        .text_color(rgba(t.text_secondary))
                        .child("No replacements yet"),
                )
                .child(
                    div()
                        .font_family(FONT_UI)
                        .text_size(rem(12.))
                        .line_height(rem(17.))
                        .text_color(rgba(t.text_muted))
                        .child(
                            "Add a trigger phrase and saved text above. Whenever you say that phrase while voice typing, Komma replaces it automatically.",
                        ),
                ),
        );
    } else {
        let total = replacements.len();
        for (i, item) in replacements.iter().enumerate() {
            if i > 0 {
                list_card = list_card.child(
                    div()
                        .w_full()
                        .px(rem(14.))
                        .child(render_dashed_divider(t.border_color, 4.0, 4.0)),
                );
            }
            let rid = item.id;
            let del_key = format!("vt-hov-rep-del-{rid}");
            let del_hov = fades.get(&del_key).copied().unwrap_or(0.0);
            let root_dh = root.clone();
            let root_dc = root.clone();

            list_card = list_card.child(
                div()
                    .id(format!("vt-rep-row-{rid}"))
                    .w_full()
                    .px(rem(14.))
                    .py(rem(9.))
                    .when(i == 0, |el| el.rounded_t(rem(15.)))
                    .when(i + 1 == total, |el| el.rounded_b(rem(15.)))
                    .bg(rgba(t_copy.bg_elevated))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(rem(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap(rem(7.))
                            .child(
                                div()
                                    .px(rem(6.))
                                    .py(px(1.))
                                    .rounded(rem(5.))
                                    .bg(rgba(t_copy.bg_sunken))
                                    .font_family(FONT_UI)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(rem(12.5))
                                    .text_color(rgba(t_copy.text_primary))
                                    .child(item.trigger.clone()),
                            )
                            .child(
                                div()
                                    .font_family(FONT_UI)
                                    .text_size(rem(12.))
                                    .text_color(rgba(t_copy.text_faint))
                                    .child("→"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .font_family(FONT_UI)
                                    .font_weight(FontWeight::NORMAL)
                                    .text_size(rem(13.))
                                    .text_color(rgba(t_copy.text_secondary))
                                    .child(item.replacement.clone()),
                            ),
                    )
                    .child(
                        div()
                            .id(format!("vt-rep-del-btn-{rid}"))
                            .w(rem(24.))
                            .h(rem(24.))
                            .rounded(rem(6.))
                            .bg(rgba(with_alpha(t_copy.bg_hover, del_hov)))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_hover(move |hovered, _, cx| {
                                let _ = root_dh.update(cx, |r, cx| {
                                    r.animate_fade(
                                        &del_key,
                                        if *hovered { 1.0 } else { 0.0 },
                                        cx,
                                    );
                                });
                            })
                            .on_clickable(move |_, _, cx| {
                                let _ = root_dc.update(cx, |r, cx| {
                                    r.delete_voice_typing_replacement(rid, cx);
                                });
                            })
                            .child(
                                svg()
                                    .data(ICON_TRASH)
                                    .w(rem(14.))
                                    .h(rem(14.))
                                    .text_color(rgba(lerp_rgb(
                                        t_copy.text_muted,
                                        t_copy.error,
                                        del_hov,
                                    ))),
                            ),
                    ),
            );
        }
    }

    div()
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .flex()
        .flex_col()
        .gap(rem(8.))
        // Top-left back button
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .child(
                    div()
                        .id("settings-vt-back")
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
                                    "vt-hov-back",
                                    if *hovered { 1.0 } else { 0.0 },
                                    cx,
                                );
                            });
                        })
                        .on_clickable(move |_, _, cx| {
                            let _ = root_back_c.update(cx, |r, cx| {
                                r.set_voice_typing_subpage(VoiceTypingSubpage::Main, cx);
                            });
                        })
                        .child(
                            svg()
                                .data(CHEVRON_LEFT_SVG)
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
                                .child("Voice typing"),
                        ),
                ),
        )
        // Page title + subtitle
        .child(
            div()
                .pl(rem(6.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .font_family(FONT_SERIF)
                        .font_weight(FontWeight::NORMAL)
                        .text_size(rem(19.))
                        .line_height(rem(23.))
                        .text_color(rgba(t.text_primary))
                        .child("Replacements"),
                )
                .child(
                    div()
                        .font_family(FONT_UI)
                        .font_weight(FontWeight::NORMAL)
                        .text_size(rem(11.))
                        .line_height(rem(15.))
                        .text_color(rgba(t.text_muted))
                        .child("Say a phrase while you voice type, and Komma types your saved text. For example, say \"my email\" to type your email address."),
                ),
        )
        // Paired replacement input with nested up-arrow submit button
        .child(
            div()
                .w_full()
                .h(rem(32.))
                .pl(rem(9.))
                .pr(rem(3.5))
                .rounded(rem(9.))
                .bg(rgba(t.bg_sunken))
                .border_1()
                .border_color(rgba(t.border_color))
                .flex()
                .flex_row()
                .items_center()
                .gap(rem(6.))
                .child(
                    div()
                        .id("vt-rep-input-trigger")
                        .flex_1()
                        .min_w(px(0.))
                        .h_full()
                        .flex()
                        .items_center()
                        .child(render_text_field_content(
                            "vt-rep-input-trigger-inner",
                            t,
                            rep_trigger,
                            "When you say",
                            12.5,
                            trig_focused,
                            caret_visible,
                            move |x, clicks, shift, window, cx| {
                                let _ = root_trig_d.update(cx, |r, cx| {
                                    r.rep_field_mouse_down(
                                        RepField::Trigger,
                                        x,
                                        clicks,
                                        shift,
                                        window,
                                        cx,
                                    );
                                });
                            },
                            move |x, window, cx| {
                                let _ = root_trig_m.update(cx, |r, cx| {
                                    r.rep_field_mouse_move(RepField::Trigger, x, window, cx);
                                });
                            },
                        )),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(FONT_UI)
                        .text_size(rem(12.))
                        .text_color(rgba(t.text_faint))
                        .child("→"),
                )
                .child(
                    div()
                        .id("vt-rep-input-value")
                        .flex_1()
                        .min_w(px(0.))
                        .h_full()
                        .flex()
                        .items_center()
                        .child(render_text_field_content(
                            "vt-rep-input-value-inner",
                            t,
                            rep_value,
                            "Komma types",
                            12.5,
                            val_focused,
                            caret_visible,
                            move |x, clicks, shift, window, cx| {
                                let _ = root_val_d.update(cx, |r, cx| {
                                    r.rep_field_mouse_down(
                                        RepField::Value,
                                        x,
                                        clicks,
                                        shift,
                                        window,
                                        cx,
                                    );
                                });
                            },
                            move |x, window, cx| {
                                let _ = root_val_m.update(cx, |r, cx| {
                                    r.rep_field_mouse_move(RepField::Value, x, window, cx);
                                });
                            },
                        )),
                )
                // Nested up-arrow submit button (same as Dictionary)
                .child(
                    div()
                        .id("vt-rep-add-btn")
                        .w(rem(23.))
                        .h(rem(23.))
                        .rounded(rem(5.5))
                        .bg(rgba(if can_add {
                            lerp_rgb(t.accent, t.bg_elevated, add_hov * 0.14)
                        } else {
                            t.bg_active
                        }))
                        .flex_shrink_0()
                        .when(can_add, |el| el.cursor_pointer())
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_hover(move |hovered, _, cx| {
                            let _ = root_add_h.update(cx, |r, cx| {
                                r.animate_fade(
                                    "vt-hov-rep-add",
                                    if *hovered { 1.0 } else { 0.0 },
                                    cx,
                                );
                            });
                        })
                        .on_clickable(move |_, _, cx| {
                            if can_add {
                                let _ = root_add_c.update(cx, |r, cx| {
                                    r.submit_voice_typing_replacement(cx);
                                });
                            }
                        })
                        .child(
                            svg()
                                .data(ARROW_UP_SVG)
                                .w(rem(13.5))
                                .h(rem(13.5))
                                .text_color(rgba(if can_add {
                                    0xffffffff
                                } else {
                                    t.text_muted
                                })),
                        ),
                ),
        )
        .child(list_card)
        .into_any_element()
}

const CALENDAR_TAB_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5">
		<path d="M18 2v2M6 2v2m-3.5 8.243c0-4.357 0-6.536 1.252-7.89C5.004 3 7.02 3 11.05 3h1.9c4.03 0 6.046 0 7.298 1.354C21.5 5.707 21.5 7.886 21.5 12.244v.513c0 4.357 0 6.536-1.252 7.89C18.996 22 16.98 22 12.95 22h-1.9c-4.03 0-6.046 0-7.298-1.354C2.5 19.293 2.5 17.114 2.5 12.756zM3 8h18" />
	</g>
</svg>"#;

const CAL_EXPORT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5" d="M12 14.5v-10m0 0l-3.5 3.5M12 4.5l3.5 3.5M4 15.5v1a3 3 0 0 0 3 3h10a3 3 0 0 0 3-3v-1" />
</svg>"#;

const CAL_SYNC_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24">
	<path d="M0 0h24v24H0z" fill="none" />
	<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.6">
		<path d="M20.5 5.5h-11C5.787 5.5 3 8.185 3 12m.5 6.5h11c3.713 0 6.5-2.685 6.5-6.5" />
		<path d="M18.5 3S21 4.841 21 5.5S18.5 8 18.5 8m-13 8S3 17.841 3 18.5S5.5 21 5.5 21" />
	</g>
</svg>"#;

#[allow(clippy::too_many_arguments)]
fn render_calendar_tab(
    t: &Theme,
    root: WeakEntity<RootView>,
    feeds: &[crate::persist::CalendarFeedRecord],
    feed_name: &TextFieldState,
    feed_url: &TextFieldState,
    feed_focus: CalFeedField,
    cal_syncing_feeds: &HashSet<i64>,
    cal_status_msg: Option<&str>,
    caret_visible: bool,
    calendar_scroll: &ScrollHandle,
    fades: &HashMap<String, f32>,
) -> AnyElement {
    let t_copy = *t;
    let cal_syncing = !cal_syncing_feeds.is_empty();
    let export_hov = fades.get("settings-cal-export").copied().unwrap_or(0.0);
    let sync_all_hov = if cal_syncing {
        0.0
    } else {
        fades.get("settings-cal-sync-all").copied().unwrap_or(0.0)
    };
    let add_hov = fades.get("settings-cal-add").copied().unwrap_or(0.0);
    let can_add = !feed_url.as_str().trim().is_empty();

    let root_exp_h = root.clone();
    let root_exp_c = root.clone();
    let root_sync_h = root.clone();
    let root_sync_c = root.clone();
    let root_add_h = root.clone();
    let root_add_c = root.clone();

    let now_ts = chrono::Utc::now().timestamp();

    let mut feed_rows: Vec<AnyElement> = Vec::new();
    for (idx, feed) in feeds.iter().enumerate() {
        let fid = feed.id;
        let enabled = feed.enabled;
        let feed_syncing = cal_syncing_feeds.contains(&fid);
        let col = t_copy.tag_color(feed.color).fg;
        let del_key = format!("settings-cal-del-{fid}");
        let sync_key = format!("settings-cal-sync-{fid}");
        let del_hov = fades.get(&del_key).copied().unwrap_or(0.0);
        let sync_hov = if feed_syncing {
            0.0
        } else {
            fades.get(&sync_key).copied().unwrap_or(0.0)
        };
        let r_tog = root.clone();
        let r_sh = root.clone();
        let r_sc = root.clone();
        let r_dh = root.clone();
        let r_dc = root.clone();
        let del_key_h = del_key.clone();
        let sync_key_h = sync_key.clone();

        let status_line = if feed_syncing {
            "Syncing...".to_string()
        } else if !feed.last_error.is_empty() {
            feed.last_error.clone()
        } else if feed.last_synced_at > 0 {
            let secs = (now_ts - feed.last_synced_at).max(0);
            if secs < 60 {
                "Synced just now".to_string()
            } else if secs < 3600 {
                format!("Synced {}m ago", secs / 60)
            } else {
                format!("Synced {}h ago", secs / 3600)
            }
        } else {
            "Not synced yet".to_string()
        };
        let is_err = !feed_syncing && !feed.last_error.is_empty();

        feed_rows.push(
            div()
                .id(format!("settings-cal-feed-{fid}"))
                .w_full()
                .when(idx > 0, |d| {
                    d.border_t_1().border_color(rgba(t_copy.border_subtle))
                })
                .px(rem(14.))
                .py(rem(10.))
                .flex()
                .flex_row()
                .items_center()
                .gap(rem(10.))
                .child(
                    div()
                        .w(rem(9.))
                        .h(rem(9.))
                        .rounded(rem(3.))
                        .flex_shrink_0()
                        .bg(rgba(if enabled { col } else { t_copy.text_faint })),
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
                                .text_color(rgba(if enabled {
                                    t_copy.text_primary
                                } else {
                                    t_copy.text_muted
                                }))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(feed.name.clone()),
                        )
                        .child(
                            div()
                                .font_family(FONT_UI)
                                .text_size(rem(11.5))
                                .line_height(rem(14.))
                                .text_color(rgba(if is_err {
                                    t_copy.error
                                } else {
                                    t_copy.text_muted
                                }))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(status_line),
                        ),
                )
                .child(
                    // Enable/disable mini switch
                    div()
                        .id(format!("settings-cal-tog-{fid}"))
                        .w(rem(28.))
                        .h(rem(16.))
                        .rounded_full()
                        .bg(rgba(if enabled {
                            t_copy.accent
                        } else {
                            t_copy.bg_active
                        }))
                        .p(px(2.))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .when(enabled, |d| d.justify_end())
                        .when(!enabled, |d| d.justify_start())
                        .on_clickable(move |_, _, cx| {
                            let _ = r_tog.update(cx, |r, cx| {
                                r.toggle_calendar_feed_enabled(fid, !enabled, cx);
                            });
                        })
                        .child(
                            div()
                                .w(rem(12.))
                                .h(rem(12.))
                                .rounded_full()
                                .bg(rgba(0xffffffff)),
                        ),
                )
                .child(
                    div()
                        .id(format!("settings-cal-sync-btn-{fid}"))
                        .w(rem(24.))
                        .h(rem(24.))
                        .rounded(rem(6.))
                        .bg(rgba(with_alpha(t_copy.bg_hover, sync_hov)))
                        .when(!feed_syncing, |d| d.cursor_pointer())
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_hover(move |hovered, _, cx| {
                            if !feed_syncing {
                                let _ = r_sh.update(cx, |r, cx| {
                                    r.animate_fade(
                                        &sync_key_h,
                                        if *hovered { 1.0 } else { 0.0 },
                                        cx,
                                    );
                                });
                            }
                        })
                        .on_clickable(move |_, _, cx| {
                            if !feed_syncing {
                                let _ = r_sc.update(cx, |r, cx| {
                                    r.sync_calendar_feed_by_id(fid, cx);
                                });
                            }
                        })
                        .child(
                            svg()
                                .data(CAL_SYNC_SVG)
                                .w(rem(13.))
                                .h(rem(13.))
                                .text_color(rgba(if feed_syncing {
                                    t_copy.text_faint
                                } else {
                                    lerp_rgb(t_copy.text_muted, t_copy.text_primary, sync_hov)
                                })),
                        ),
                )
                .child(
                    div()
                        .id(format!("settings-cal-del-btn-{fid}"))
                        .w(rem(24.))
                        .h(rem(24.))
                        .rounded(rem(6.))
                        .bg(rgba(with_alpha(t_copy.bg_hover, del_hov)))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_hover(move |hovered, _, cx| {
                            let _ = r_dh.update(cx, |r, cx| {
                                r.animate_fade(&del_key_h, if *hovered { 1.0 } else { 0.0 }, cx);
                            });
                        })
                        .on_clickable(move |_, _, cx| {
                            let _ = r_dc.update(cx, |r, cx| {
                                r.open_delete_calendar_feed_modal(fid, cx);
                            });
                        })
                        .child(
                            svg()
                                .data(ICON_TRASH)
                                .w(rem(14.))
                                .h(rem(14.))
                                .text_color(rgba(lerp_rgb(
                                    t_copy.text_muted,
                                    t_copy.error,
                                    del_hov,
                                ))),
                        ),
                )
                .into_any_element(),
        );
    }

    div()
        .id("settings-calendar-scroll")
        .track_scroll(calendar_scroll)
        .flex_1()
        .min_w(px(0.))
        .min_h(px(0.))
        .overflow_y_scroll()
        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
        .child(
            smooth_scroll_wrapper(
                SmoothScrollId::SettingsCalendar,
                calendar_scroll.clone(),
                root.clone(),
            )
            .w_full()
            .p(rem(14.))
            .flex()
            .flex_col()
            .gap(rem(12.))
            // Serif header
            .child(
                div()
                    .font_family(FONT_SERIF)
                    .font_weight(FontWeight::NORMAL)
                    .text_size(rem(20.))
                    .line_height(rem(24.))
                    .text_color(rgba(t_copy.text_primary))
                    .child("Calendar"),
            )
            // Export card (matching standard Settings modal item styling)
            .child(
                div()
                    .w_full()
                    .rounded(rem(16.))
                    .bg(rgba(t_copy.bg_elevated))
                    .border_1()
                    .border_color(rgba(t_copy.border_color))
                    .overflow_hidden()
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
                                    .bg(rgba(t_copy.bg_canvas))
                                    .border_1()
                                    .border_color(rgba(t_copy.border_subtle))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_shrink_0()
                                    .child(
                                        svg()
                                            .data(CAL_EXPORT_SVG)
                                            .w(rem(16.))
                                            .h(rem(16.))
                                            .text_color(rgba(t_copy.text_secondary)),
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
                                            .text_color(rgba(t_copy.text_primary))
                                            .child("Export events"),
                                    )
                                    .child(
                                        div()
                                            .font_family(FONT_UI)
                                            .text_size(rem(11.5))
                                            .line_height(rem(14.))
                                            .text_color(rgba(t_copy.text_muted))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(
                                                cal_status_msg
                                                    .unwrap_or("Save scheduled events as an .ics file")
                                                    .to_string(),
                                            ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("settings-cal-export-btn")
                            .h(rem(26.))
                            .px(rem(9.))
                            .rounded(rem(7.))
                            .bg(rgba(lerp_rgb(
                                t_copy.bg_canvas,
                                t_copy.bg_hover,
                                export_hov,
                            )))
                            .border_1()
                            .border_color(rgba(t_copy.border_color))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .on_hover(move |hovered, _, cx| {
                                let _ = root_exp_h.update(cx, |r, cx| {
                                    r.animate_fade(
                                        "settings-cal-export",
                                        if *hovered { 1.0 } else { 0.0 },
                                        cx,
                                    );
                                });
                            })
                            .on_clickable(move |_, _, cx| {
                                let _ = root_exp_c.update(cx, |r, cx| {
                                    r.export_all_events_ics(cx);
                                });
                            })
                            .child(
                                div()
                                    .font_family(FONT_UI)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(rem(12.))
                                    .text_color(rgba(t_copy.text_primary))
                                    .child("Export .ics"),
                            ),
                    ),
            )
            // Subscriptions section label (matching Voice typing General / Customization style)
            .child(
                div()
                    .w_full()
                    .pl(rem(10.))
                    .pt(rem(6.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_family(FONT_UI)
                            .font_weight(FontWeight::NORMAL)
                            .text_size(rem(13.))
                            .text_color(rgba(t_copy.text_muted))
                            .child("Subscriptions"),
                    )
                    .when(!feeds.is_empty(), |d| {
                        d.child(
                            div()
                                .id("settings-cal-sync-all-btn")
                                .h(rem(22.))
                                .px(rem(7.))
                                .rounded(rem(6.))
                                .bg(rgba(with_alpha(t_copy.bg_hover, sync_all_hov)))
                                .when(!cal_syncing, |d| d.cursor_pointer())
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(rem(4.))
                                .on_hover(move |hovered, _, cx| {
                                    if !cal_syncing {
                                        let _ = root_sync_h.update(cx, |r, cx| {
                                            r.animate_fade(
                                                "settings-cal-sync-all",
                                                if *hovered { 1.0 } else { 0.0 },
                                                cx,
                                            );
                                        });
                                    }
                                })
                                .on_clickable(move |_, _, cx| {
                                    if !cal_syncing {
                                        let _ = root_sync_c.update(cx, |r, cx| {
                                            r.sync_all_calendar_feeds(cx);
                                        });
                                    }
                                })
                                .child(
                                    svg()
                                        .data(CAL_SYNC_SVG)
                                        .w(rem(11.5))
                                        .h(rem(11.5))
                                        .text_color(rgba(if cal_syncing {
                                            t_copy.text_faint
                                        } else {
                                            lerp_rgb(
                                                t_copy.text_muted,
                                                t_copy.text_primary,
                                                sync_all_hov,
                                            )
                                        })),
                                )
                                .child(
                                    div()
                                        .font_family(FONT_UI)
                                        .text_size(rem(11.5))
                                        .text_color(rgba(if cal_syncing {
                                            t_copy.text_faint
                                        } else {
                                            lerp_rgb(
                                                t_copy.text_muted,
                                                t_copy.text_primary,
                                                sync_all_hov,
                                            )
                                        }))
                                        .child(if cal_syncing { "Syncing..." } else { "Sync all" }),
                                ),
                        )
                    }),
            )
            // Paired Name + iCal URL input bar (matching Dictionary / Replacements)
            .child(
                div()
                    .w_full()
                    .h(rem(33.))
                    .px(rem(6.))
                    .rounded(rem(9.))
                    .bg(rgba(t_copy.bg_elevated))
                    .border_1()
                    .border_color(rgba(t_copy.border_color))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(rem(6.))
                    .child(
                        div()
                            .w(rem(112.))
                            .flex_shrink_0()
                            .h_full()
                            .flex()
                            .items_center()
                            .child(render_text_field_content(
                                "settings-cal-name-field",
                                &t_copy,
                                feed_name,
                                "Name",
                                12.5,
                                feed_focus == CalFeedField::Name,
                                caret_visible,
                                {
                                    let root = root.clone();
                                    move |x, clicks, shift, window, cx| {
                                        let _ = root.update(cx, |r, cx| {
                                            r.cal_feed_field_mouse_down(
                                                CalFeedField::Name,
                                                x,
                                                clicks,
                                                shift,
                                                window,
                                                cx,
                                            );
                                        });
                                    }
                                },
                                {
                                    let root = root.clone();
                                    move |x, window, cx| {
                                        let _ = root.update(cx, |r, cx| {
                                            r.cal_feed_field_mouse_move(
                                                CalFeedField::Name,
                                                x,
                                                window,
                                                cx,
                                            );
                                        });
                                    }
                                },
                            )),
                    )
                    .child(
                        div()
                            .w(px(1.))
                            .h(rem(16.))
                            .bg(rgba(t_copy.border_subtle))
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .h_full()
                            .flex()
                            .items_center()
                            .child(render_text_field_content(
                                "settings-cal-url-field",
                                &t_copy,
                                feed_url,
                                "Secret iCal (.ics) URL",
                                12.5,
                                feed_focus == CalFeedField::Url,
                                caret_visible,
                                {
                                    let root = root.clone();
                                    move |x, clicks, shift, window, cx| {
                                        let _ = root.update(cx, |r, cx| {
                                            r.cal_feed_field_mouse_down(
                                                CalFeedField::Url,
                                                x,
                                                clicks,
                                                shift,
                                                window,
                                                cx,
                                            );
                                        });
                                    }
                                },
                                {
                                    let root = root.clone();
                                    move |x, window, cx| {
                                        let _ = root.update(cx, |r, cx| {
                                            r.cal_feed_field_mouse_move(
                                                CalFeedField::Url,
                                                x,
                                                window,
                                                cx,
                                            );
                                        });
                                    }
                                },
                            )),
                    )
                    .child(
                        div()
                            .id("settings-cal-add-btn")
                            .w(rem(23.))
                            .h(rem(23.))
                            .rounded(rem(6.))
                            .flex_shrink_0()
                            .bg(rgba(if can_add {
                                lerp_rgb(t_copy.accent, t_copy.bg_elevated, add_hov * 0.14)
                            } else {
                                t_copy.bg_active
                            }))
                            .when(can_add, |d| d.cursor_pointer())
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_hover(move |hovered, _, cx| {
                                let _ = root_add_h.update(cx, |r, cx| {
                                    r.animate_fade(
                                        "settings-cal-add",
                                        if *hovered { 1.0 } else { 0.0 },
                                        cx,
                                    );
                                });
                            })
                            .on_clickable(move |_, _, cx| {
                                if can_add {
                                    let _ = root_add_c.update(cx, |r, cx| {
                                        r.add_calendar_feed_from_input(cx);
                                    });
                                }
                            })
                            .child(
                                svg()
                                    .data(ARROW_UP_SVG)
                                    .w(rem(13.5))
                                    .h(rem(13.5))
                                    .text_color(rgba(if can_add {
                                        0xffffffff
                                    } else {
                                        t_copy.text_muted
                                    })),
                            ),
                    ),
            )
            // Feed list card
            .child(
                div()
                    .w_full()
                    .rounded(rem(16.))
                    .bg(rgba(t_copy.bg_elevated))
                    .border_1()
                    .border_color(rgba(t_copy.border_color))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .when(feed_rows.is_empty(), |d| {
                        d.px(rem(14.)).py(rem(14.)).child(
                            div()
                                .font_family(FONT_UI)
                                .text_size(rem(12.))
                                .text_color(rgba(t_copy.text_muted))
                                .child("No calendars subscribed"),
                        )
                    })
                    .children(feed_rows),
            ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_scale_steps_span_85_to_200_percent_monotonically() {
        assert_eq!(UI_SCALE_MIN, 0.85);
        assert_eq!(UI_SCALE_MAX, 2.00);
        assert!(UI_SCALE_STEPS.contains(&1.00));
        assert!(UI_SCALE_STEPS.contains(&1.50));
        assert!(UI_SCALE_STEPS.contains(&2.00));
        for pair in UI_SCALE_STEPS.windows(2) {
            assert!(
                pair[0] < pair[1],
                "UI_SCALE_STEPS must be strictly increasing: {:?}",
                pair
            );
        }
    }

    #[test]
    fn clamp_ui_scale_preserves_values_up_to_200_percent() {
        assert_eq!(clamp_ui_scale(0.50), 0.85);
        assert_eq!(clamp_ui_scale(0.85), 0.85);
        assert_eq!(clamp_ui_scale(1.00), 1.00);
        assert_eq!(clamp_ui_scale(1.50), 1.50);
        assert_eq!(clamp_ui_scale(2.00), 2.00);
        assert_eq!(clamp_ui_scale(2.50), 2.00);
    }
}

