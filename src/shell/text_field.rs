//! Reusable interactive single-line text field state & GPUI renderer for modal inputs.
//!
//! Supports pixel-exact click-to-place cursor between letters, mouse-drag selection,
//! double-click word selection, triple-click select-all, Shift+click, Arrow/Home/End
//! (+ Shift / Ctrl word navigation), and Ctrl+A / C / X / V.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, FontWeight, Modifiers, MouseButton, MouseMoveEvent, Window, canvas, div,
    fill, point, prelude::*, px, rgba, size as gpui_size,
};

use super::note_editor::shape_text_line;
use crate::theme::{FONT_UI, Theme};

#[derive(Clone, Debug)]
pub struct TextFieldState {
    pub text: String,
    /// Caret position in character indices (`0..=self.char_len()`).
    pub cursor: usize,
    /// Selection anchor in character indices when a selection is active.
    pub anchor: Option<usize>,
    /// True while left mouse button is dragging across this input.
    pub dragging: bool,
    /// Cached `(left_x, width)` of the text area in logical window px from the latest paint.
    pub bounds: Rc<RefCell<Option<(f32, f32)>>>,
}

impl Default for TextFieldState {
    fn default() -> Self {
        Self::new("")
    }
}

impl TextFieldState {
    pub fn new(initial: impl Into<String>) -> Self {
        let text = initial.into();
        let cursor = text.chars().count();
        Self {
            text,
            cursor,
            anchor: None,
            dragging: false,
            bounds: Rc::new(RefCell::new(None)),
        }
    }

    pub fn char_len(&self) -> usize {
        self.text.chars().count()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.anchor = None;
        self.dragging = false;
    }

    fn clamp_indices(&mut self) {
        let n = self.char_len();
        if self.cursor > n {
            self.cursor = n;
        }
        if let Some(a) = self.anchor {
            if a > n {
                self.anchor = Some(n);
            }
            if self.anchor == Some(self.cursor) {
                self.anchor = None;
            }
        }
    }

    fn byte_index_at(s: &str, char_idx: usize) -> usize {
        s.char_indices()
            .nth(char_idx)
            .map(|(i, _)| i)
            .unwrap_or(s.len())
    }

    pub fn selected_range(&self) -> Option<(usize, usize)> {
        let a = self.anchor?;
        if a == self.cursor {
            return None;
        }
        let n = self.char_len();
        let lo = a.min(self.cursor).min(n);
        let hi = a.max(self.cursor).min(n);
        if lo < hi { Some((lo, hi)) } else { None }
    }

    pub fn selected_text(&self) -> Option<String> {
        let (lo, hi) = self.selected_range()?;
        let b0 = Self::byte_index_at(&self.text, lo);
        let b1 = Self::byte_index_at(&self.text, hi);
        Some(self.text[b0..b1].to_string())
    }

    pub fn delete_selection(&mut self) -> bool {
        let Some((lo, hi)) = self.selected_range() else {
            return false;
        };
        let b0 = Self::byte_index_at(&self.text, lo);
        let b1 = Self::byte_index_at(&self.text, hi);
        self.text.replace_range(b0..b1, "");
        self.cursor = lo;
        self.anchor = None;
        true
    }

    pub fn select_all(&mut self) {
        let n = self.char_len();
        if n > 0 {
            self.anchor = Some(0);
            self.cursor = n;
        } else {
            self.anchor = None;
            self.cursor = 0;
        }
    }

    pub fn insert_str(&mut self, s: &str, max_len: usize) {
        let clean: String = s.chars().filter(|c| !c.is_control()).collect();
        if clean.is_empty() {
            return;
        }
        self.delete_selection();
        let cur_chars = self.char_len();
        let avail = max_len.saturating_sub(cur_chars);
        if avail == 0 {
            return;
        }
        let to_insert: String = clean.chars().take(avail).collect();
        let added = to_insert.chars().count();
        let b = Self::byte_index_at(&self.text, self.cursor);
        self.text.insert_str(b, &to_insert);
        self.cursor += added;
        self.anchor = None;
    }

    pub fn backspace(&mut self) {
        if self.delete_selection() {
            return;
        }
        if self.cursor == 0 {
            return;
        }
        let b1 = Self::byte_index_at(&self.text, self.cursor);
        let b0 = Self::byte_index_at(&self.text, self.cursor - 1);
        self.text.replace_range(b0..b1, "");
        self.cursor -= 1;
        self.anchor = None;
    }

    pub fn delete_forward(&mut self) {
        if self.delete_selection() {
            return;
        }
        let n = self.char_len();
        if self.cursor >= n {
            return;
        }
        let b0 = Self::byte_index_at(&self.text, self.cursor);
        let b1 = Self::byte_index_at(&self.text, self.cursor + 1);
        self.text.replace_range(b0..b1, "");
        self.anchor = None;
    }

    fn word_left(&self, from: usize) -> usize {
        word_left_in_str(&self.text, from)
    }

    fn word_right(&self, from: usize) -> usize {
        word_right_in_str(&self.text, from)
    }

    pub fn move_cursor(&mut self, next_pos: usize, extend: bool) {
        let n = self.char_len();
        let pos = next_pos.min(n);
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
            self.cursor = pos;
            if self.anchor == Some(self.cursor) {
                self.anchor = None;
            }
        } else {
            self.cursor = pos;
            self.anchor = None;
        }
    }

    pub fn select_word_at(&mut self, char_idx: usize) {
        let chars: Vec<char> = self.text.chars().collect();
        let n = chars.len();
        if n == 0 {
            self.cursor = 0;
            self.anchor = None;
            return;
        }
        let mut i = char_idx.min(n - 1);
        if !is_word_char(chars[i]) && i > 0 && is_word_char(chars[i - 1]) {
            i -= 1;
        }
        let is_w = is_word_char(chars[i]);
        let mut lo = i;
        while lo > 0 && is_word_char(chars[lo - 1]) == is_w {
            lo -= 1;
        }
        let mut hi = i + 1;
        while hi < n && is_word_char(chars[hi]) == is_w {
            hi += 1;
        }
        self.anchor = Some(lo);
        self.cursor = hi;
    }

    /// Map a window-space X coordinate to a character index using GPUI's exact text shaping.
    pub fn char_index_for_x(&self, window: &mut Window, abs_x: f32, font_size_rem: f32) -> usize {
        if self.text.is_empty() {
            return 0;
        }
        let left_x = self.bounds.borrow().map(|(x, _)| x).unwrap_or(0.0);
        let rel_x = (abs_x - left_x).max(0.0);
        let scale = (window.rem_size().as_f32() / 16.0).max(0.5);
        let shaped = shape_text_line(
            window,
            &self.text,
            rgba(0xffffffff).into(),
            font_size_rem * scale,
            FontWeight::NORMAL,
            FONT_UI,
        );
        let byte_idx = shaped.closest_index_for_x(px(rel_x)).min(self.text.len());
        self.text[..byte_idx].chars().count()
    }

    pub fn handle_mouse_down(
        &mut self,
        window: &mut Window,
        abs_x: f32,
        font_size_rem: f32,
        click_count: usize,
        shift: bool,
    ) {
        self.clamp_indices();
        let col = self.char_index_for_x(window, abs_x, font_size_rem);
        if click_count >= 3 {
            self.select_all();
            self.dragging = false;
        } else if click_count == 2 {
            self.select_word_at(col);
            self.dragging = false;
        } else if shift {
            self.move_cursor(col, true);
            self.dragging = true;
        } else {
            self.cursor = col;
            self.anchor = Some(col);
            self.dragging = true;
        }
    }

    pub fn handle_mouse_move(&mut self, window: &mut Window, abs_x: f32, font_size_rem: f32) -> bool {
        if !self.dragging {
            return false;
        }
        let col = self.char_index_for_x(window, abs_x, font_size_rem);
        if col != self.cursor {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
            self.cursor = col;
            return true;
        }
        false
    }

    pub fn end_drag(&mut self) {
        if self.dragging {
            self.dragging = false;
            if self.anchor == Some(self.cursor) {
                self.anchor = None;
            }
        }
    }

    /// Process a key event. Returns `true` if handled (and caller should repaint).
    pub fn handle_key(
        &mut self,
        key: &str,
        key_char: Option<&str>,
        mods: &Modifiers,
        max_len: usize,
        read_clipboard: impl FnOnce() -> Option<String>,
        write_clipboard: impl FnOnce(String),
    ) -> bool {
        self.handle_key_for_platform(
            key,
            key_char,
            mods,
            max_len,
            cfg!(target_os = "macos"),
            read_clipboard,
            write_clipboard,
        )
    }

    /// Platform-parameterized key handler for `TextFieldState`.
    ///
    /// On macOS (`is_macos == true`):
    /// - Command (`mods.platform`) drives clipboard/select-all and line-boundary navigation/deletion.
    /// - Option (`mods.alt`) drives word navigation/deletion and permits printable character insertion.
    /// On Windows/Linux (`is_macos == false`):
    /// - Control (`mods.control`) drives clipboard/select-all and word navigation/deletion.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handle_key_for_platform(
        &mut self,
        key: &str,
        key_char: Option<&str>,
        mods: &Modifiers,
        max_len: usize,
        is_macos: bool,
        read_clipboard: impl FnOnce() -> Option<String>,
        write_clipboard: impl FnOnce(String),
    ) -> bool {
        self.clamp_indices();
        let primary = if is_macos {
            mods.platform
        } else {
            mods.control
        };

        if primary && !mods.alt {
            match key {
                "a" => {
                    self.select_all();
                    return true;
                }
                "c" => {
                    if let Some(sel) = self.selected_text() {
                        write_clipboard(sel);
                    }
                    return true;
                }
                "x" => {
                    if let Some(sel) = self.selected_text() {
                        write_clipboard(sel);
                        self.delete_selection();
                    }
                    return true;
                }
                "v" => {
                    if let Some(clip) = read_clipboard() {
                        self.insert_str(&clip, max_len);
                    }
                    return true;
                }
                "backspace" => {
                    if !self.delete_selection() && self.cursor > 0 {
                        let target = if is_macos {
                            0
                        } else {
                            self.word_left(self.cursor)
                        };
                        let b0 = Self::byte_index_at(&self.text, target);
                        let b1 = Self::byte_index_at(&self.text, self.cursor);
                        self.text.replace_range(b0..b1, "");
                        self.cursor = target;
                    }
                    return true;
                }
                "delete" => {
                    if !self.delete_selection() {
                        let n = self.char_len();
                        if self.cursor < n {
                            let target = if is_macos {
                                n
                            } else {
                                self.word_right(self.cursor)
                            };
                            let b0 = Self::byte_index_at(&self.text, self.cursor);
                            let b1 = Self::byte_index_at(&self.text, target);
                            self.text.replace_range(b0..b1, "");
                        }
                    }
                    return true;
                }
                "left" => {
                    let next = if is_macos {
                        0
                    } else {
                        self.word_left(self.cursor)
                    };
                    self.move_cursor(next, mods.shift);
                    return true;
                }
                "right" => {
                    let next = if is_macos {
                        self.char_len()
                    } else {
                        self.word_right(self.cursor)
                    };
                    self.move_cursor(next, mods.shift);
                    return true;
                }
                _ => return false,
            }
        }

        // Non-primary control/platform chords (without AltGr) should not insert raw characters.
        if (mods.control || mods.platform) && !mods.alt {
            return false;
        }

        // On macOS, Option (mods.alt) performs word-level navigation and deletion.
        if is_macos && mods.alt && !mods.platform && !mods.control {
            match key {
                "left" => {
                    let next = self.word_left(self.cursor);
                    self.move_cursor(next, mods.shift);
                    return true;
                }
                "right" => {
                    let next = self.word_right(self.cursor);
                    self.move_cursor(next, mods.shift);
                    return true;
                }
                "backspace" => {
                    if !self.delete_selection() && self.cursor > 0 {
                        let target = self.word_left(self.cursor);
                        let b0 = Self::byte_index_at(&self.text, target);
                        let b1 = Self::byte_index_at(&self.text, self.cursor);
                        self.text.replace_range(b0..b1, "");
                        self.cursor = target;
                    }
                    return true;
                }
                "delete" => {
                    if !self.delete_selection() {
                        let n = self.char_len();
                        if self.cursor < n {
                            let target = self.word_right(self.cursor);
                            let b0 = Self::byte_index_at(&self.text, self.cursor);
                            let b1 = Self::byte_index_at(&self.text, target);
                            self.text.replace_range(b0..b1, "");
                        }
                    }
                    return true;
                }
                _ => {}
            }
        }

        if mods.alt {
            if let Some(ch) = key_char {
                if !ch.is_empty() && !ch.chars().any(|c| c.is_control()) {
                    self.insert_str(ch, max_len);
                    return true;
                }
            }
            return false;
        }

        match key {
            "left" => {
                if !mods.shift {
                    if let Some((lo, _)) = self.selected_range() {
                        self.move_cursor(lo, false);
                        return true;
                    }
                }
                let next = self.cursor.saturating_sub(1);
                self.move_cursor(next, mods.shift);
                true
            }
            "right" => {
                if !mods.shift {
                    if let Some((_, hi)) = self.selected_range() {
                        self.move_cursor(hi, false);
                        return true;
                    }
                }
                let next = (self.cursor + 1).min(self.char_len());
                self.move_cursor(next, mods.shift);
                true
            }
            "home" => {
                self.move_cursor(0, mods.shift);
                true
            }
            "end" => {
                let n = self.char_len();
                self.move_cursor(n, mods.shift);
                true
            }
            "backspace" => {
                self.backspace();
                true
            }
            "delete" => {
                self.delete_forward();
                true
            }
            "space" => {
                self.insert_str(" ", max_len);
                true
            }
            _ => {
                if let Some(ch) = key_char {
                    if !ch.is_empty() && !ch.chars().any(|c| c.is_control()) {
                        self.insert_str(ch, max_len);
                        return true;
                    }
                }
                false
            }
        }
    }
}

pub(crate) fn word_left_in_str(text: &str, from: usize) -> usize {
    let chars: Vec<char> = text.chars().collect();
    let mut i = from.min(chars.len());
    while i > 0 && !is_word_char(chars[i - 1]) {
        i -= 1;
    }
    while i > 0 && is_word_char(chars[i - 1]) {
        i -= 1;
    }
    i
}

pub(crate) fn word_right_in_str(text: &str, from: usize) -> usize {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut i = from.min(n);
    while i < n && is_word_char(chars[i]) {
        i += 1;
    }
    while i < n && !is_word_char(chars[i]) {
        i += 1;
    }
    i
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Renders the interactive text + selection highlight + exact-positioned caret inside any modal input box.
#[allow(clippy::too_many_arguments)]
pub fn render_text_field_content(
    id: impl Into<gpui::ElementId>,
    t: &Theme,
    field: &TextFieldState,
    placeholder: &str,
    font_size_rem: f32,
    focused: bool,
    caret_visible: bool,
    on_mouse_down: impl Fn(f32, usize, bool, &mut Window, &mut gpui::App) + 'static,
    on_mouse_move: impl Fn(f32, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    render_text_field_content_with_ghost(
        id,
        t,
        field,
        placeholder,
        None,
        font_size_rem,
        focused,
        caret_visible,
        on_mouse_down,
        on_mouse_move,
    )
}

/// Same as `render_text_field_content`, with an optional faint inline ghost autocomplete suffix
/// painted immediately after the typed text (0px gap, never pushed to the right or cropping input).
#[allow(clippy::too_many_arguments)]
pub fn render_text_field_content_with_ghost(
    id: impl Into<gpui::ElementId>,
    t: &Theme,
    field: &TextFieldState,
    placeholder: &str,
    ghost_suffix: Option<&str>,
    font_size_rem: f32,
    focused: bool,
    caret_visible: bool,
    on_mouse_down: impl Fn(f32, usize, bool, &mut Window, &mut gpui::App) + 'static,
    on_mouse_move: impl Fn(f32, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let text = field.text.clone();
    let placeholder_owned = placeholder.to_string();
    let ghost_owned = ghost_suffix.map(|s| s.to_string());
    let is_empty = text.is_empty();
    let sel_range = if focused { field.selected_range() } else { None };
    let cursor_col = field.cursor.min(text.chars().count());
    let bounds_slot = field.bounds.clone();
    let sel_color = t.selection;
    let caret_color = t.text_primary;
    let ghost_color = t.text_faint;
    let text_color = if is_empty { t.text_faint } else { t.text_primary };
    let show_caret = focused && caret_visible;

    div()
        .id(id)
        .relative()
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .overflow_hidden()
        .cursor_text()
        .flex()
        .flex_row()
        .items_center()
        // ALLOW_LEFT_MOUSE_DOWN(text-caret): place text caret and start drag selection on press
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            on_mouse_down(
                ev.position.x.as_f32(),
                ev.click_count,
                ev.modifiers.shift,
                window,
                cx,
            );
            cx.stop_propagation();
        })
        .on_mouse_move(move |ev: &MouseMoveEvent, window, cx| {
            if ev.pressed_button == Some(MouseButton::Left) {
                on_mouse_move(ev.position.x.as_f32(), window, cx);
            }
        })
        .child(
            canvas(
                move |bounds, _, _| {
                    *bounds_slot.borrow_mut() = Some((
                        bounds.origin.x.as_f32(),
                        bounds.size.width.as_f32(),
                    ));
                },
                move |bounds, _, window, cx| {
                    let scale = (window.rem_size().as_f32() / 16.0).max(0.5);
                    let fpx = font_size_rem * scale;
                    let display = if is_empty { &placeholder_owned } else { &text };
                    let shaped = shape_text_line(
                        window,
                        display,
                        rgba(text_color).into(),
                        fpx,
                        FontWeight::NORMAL,
                        FONT_UI,
                    );
                    let line_h = shaped.font_size.as_f32() * 1.25;
                    let text_y = bounds.origin.y.as_f32()
                        + ((bounds.size.height.as_f32() - line_h) * 0.5).max(0.0);

                    // 1. Selection highlight behind text
                    if let Some((lo, hi)) = sel_range {
                        if !is_empty {
                            let b0 = TextFieldState::byte_index_at(&text, lo);
                            let b1 = TextFieldState::byte_index_at(&text, hi);
                            let x0 = shaped.x_for_index(b0).as_f32();
                            let x1 = shaped.x_for_index(b1).as_f32();
                            if x1 > x0 {
                                window.paint_quad(fill(
                                    Bounds {
                                        origin: point(
                                            px(bounds.origin.x.as_f32() + x0),
                                            px(text_y - 1.0),
                                        ),
                                        size: gpui_size(px(x1 - x0), px(line_h + 2.0)),
                                    },
                                    rgba(sel_color),
                                ));
                            }
                        }
                    }

                    // 2. Shaped text
                    let _ = shaped.paint(
                        point(bounds.origin.x, px(text_y)),
                        px(line_h),
                        gpui::TextAlign::Left,
                        None,
                        window,
                        cx,
                    );

                    // 2b. Optional inline ghost autocomplete painted immediately after typed text
                    if !is_empty {
                        if let Some(ref gs) = ghost_owned {
                            if !gs.is_empty() {
                                let ghost_shaped = shape_text_line(
                                    window,
                                    gs,
                                    rgba(ghost_color).into(),
                                    fpx,
                                    FontWeight::NORMAL,
                                    FONT_UI,
                                );
                                let _ = ghost_shaped.paint(
                                    point(bounds.origin.x + shaped.width, px(text_y)),
                                    px(line_h),
                                    gpui::TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                );
                            }
                        }
                    }

                    // 3. Exact-positioned blinking caret (hidden whenever text is selected)
                    if show_caret && sel_range.is_none() {
                        let cx_off = if is_empty {
                            0.0
                        } else {
                            let b = TextFieldState::byte_index_at(&text, cursor_col);
                            shaped.x_for_index(b).as_f32()
                        };
                        window.paint_quad(fill(
                            Bounds {
                                origin: point(
                                    px(bounds.origin.x.as_f32() + cx_off),
                                    px(text_y),
                                ),
                                size: gpui_size(px(1.0), px(line_h)),
                            },
                            rgba(caret_color),
                        ));
                    }
                },
            )
            .w_full()
            .h_full(),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd_mods(shift: bool) -> Modifiers {
        Modifiers {
            platform: true,
            shift,
            ..Modifiers::default()
        }
    }

    fn alt_mods(shift: bool) -> Modifiers {
        Modifiers {
            alt: true,
            shift,
            ..Modifiers::default()
        }
    }

    fn ctrl_mods(shift: bool) -> Modifiers {
        Modifiers {
            control: true,
            shift,
            ..Modifiers::default()
        }
    }

    #[test]
    fn macos_cmd_navigates_line_and_option_navigates_word() {
        let mut field = TextFieldState::new("hello world again");
        assert_eq!(field.cursor, 17);

        // Option+Left jumps by word on macOS
        assert!(field.handle_key_for_platform(
            "left",
            None,
            &alt_mods(false),
            128,
            true,
            || None,
            |_| {},
        ));
        assert_eq!(field.cursor, 12);

        // Cmd+Left jumps to line start on macOS
        assert!(field.handle_key_for_platform(
            "left",
            None,
            &cmd_mods(false),
            128,
            true,
            || None,
            |_| {},
        ));
        assert_eq!(field.cursor, 0);

        // Option+Right jumps by word on macOS
        assert!(field.handle_key_for_platform(
            "right",
            None,
            &alt_mods(false),
            128,
            true,
            || None,
            |_| {},
        ));
        assert_eq!(field.cursor, 6);

        // Cmd+Shift+Right selects to line end on macOS
        assert!(field.handle_key_for_platform(
            "right",
            None,
            &cmd_mods(true),
            128,
            true,
            || None,
            |_| {},
        ));
        assert_eq!(field.cursor, 17);
        assert_eq!(field.selected_text().as_deref(), Some("world again"));
    }

    #[test]
    fn macos_option_backspace_deletes_word_and_cmd_backspace_deletes_to_line_start() {
        let mut field = TextFieldState::new("alpha beta gamma");
        assert!(field.handle_key_for_platform(
            "backspace",
            None,
            &alt_mods(false),
            128,
            true,
            || None,
            |_| {},
        ));
        assert_eq!(field.as_str(), "alpha beta ");

        assert!(field.handle_key_for_platform(
            "backspace",
            None,
            &cmd_mods(false),
            128,
            true,
            || None,
            |_| {},
        ));
        assert_eq!(field.as_str(), "");
    }

    #[test]
    fn non_macos_ctrl_preserves_word_navigation_and_deletion() {
        let mut field = TextFieldState::new("hello world");
        assert!(field.handle_key_for_platform(
            "left",
            None,
            &ctrl_mods(false),
            128,
            false,
            || None,
            |_| {},
        ));
        assert_eq!(field.cursor, 6);

        assert!(field.handle_key_for_platform(
            "right",
            None,
            &ctrl_mods(false),
            128,
            false,
            || None,
            |_| {},
        ));
        assert_eq!(field.cursor, 11);

        assert!(field.handle_key_for_platform(
            "backspace",
            None,
            &ctrl_mods(false),
            128,
            false,
            || None,
            |_| {},
        ));
        assert_eq!(field.as_str(), "hello ");
    }

    #[test]
    fn option_modified_printable_characters_are_inserted() {
        let mut field = TextFieldState::new("caf");
        assert!(field.handle_key_for_platform(
            "e",
            Some("é"),
            &alt_mods(false),
            128,
            true,
            || None,
            |_| {},
        ));
        assert_eq!(field.as_str(), "café");

        assert!(field.handle_key_for_platform(
            "2",
            Some("™"),
            &alt_mods(false),
            128,
            true,
            || None,
            |_| {},
        ));
        assert_eq!(field.as_str(), "café™");

        // Control characters with Alt must still be rejected
        assert!(!field.handle_key_for_platform(
            "f4",
            None,
            &alt_mods(false),
            128,
            true,
            || None,
            |_| {},
        ));
        assert_eq!(field.as_str(), "café™");
    }
}
