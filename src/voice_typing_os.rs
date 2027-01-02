//! Native OS integration for Voice Typing:
//! - Windows `WH_KEYBOARD_LL` & macOS `CGEventTap` global keyboard hooks supporting Hold-to-talk,
//!   Hands-free (including double-tap sequences), Paste last dictation, Open history, and Cancel.
//! - System-wide clipboard copy + paste (`Ctrl+V` on Windows, `Cmd+V` on macOS) into any focused app.
//! - Non-activating topmost floating HUD window controls on Windows (Win32) and macOS (AppKit).

use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering, fence};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use crate::voice_typing::{ShortcutBinding, ShortcutChord, VoiceTypingAction, VoiceTypingShortcuts};

const VK_LCONTROL: u32 = 0xA2;
const VK_RCONTROL: u32 = 0xA3;
const VK_LSHIFT: u32 = 0xA0;
const VK_RSHIFT: u32 = 0xA1;
const VK_LMENU: u32 = 0xA4;
const VK_RMENU: u32 = 0xA5;
const VK_LWIN: u32 = 0x5B;
const VK_RWIN: u32 = 0x5C;

const UIA_EDIT_CONTROL_TYPE_ID: i32 = 50004;
const UIA_COMBO_BOX_CONTROL_TYPE_ID: i32 = 50003;

fn is_modifier_vk(vk: u32) -> bool {
    matches!(
        vk,
        VK_LCONTROL
            | VK_RCONTROL
            | VK_LSHIFT
            | VK_RSHIFT
            | VK_LMENU
            | VK_RMENU
            | VK_LWIN
            | VK_RWIN
    )
}

fn key_label_to_vk(label: &str) -> Option<u32> {
    match label.trim().to_ascii_lowercase().as_str() {
        "left ctrl" | "ctrl" => Some(VK_LCONTROL),
        "right ctrl" => Some(VK_RCONTROL),
        "left shift" | "shift" => Some(VK_LSHIFT),
        "right shift" => Some(VK_RSHIFT),
        "left alt" | "alt" | "left opt" => Some(VK_LMENU),
        "right alt" | "right opt" => Some(VK_RMENU),
        "left win" | "win" | "left cmd" => Some(VK_LWIN),
        "right win" | "right cmd" => Some(VK_RWIN),
        "space" => Some(0x20),
        "esc" | "escape" => Some(0x1B),
        "enter" => Some(0x0D),
        "tab" => Some(0x09),
        "backspace" => Some(0x08),
        "delete" => Some(0x2E),
        "insert" => Some(0x2D),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" => Some(0x21),
        "pagedown" => Some(0x22),
        "left" => Some(0x25),
        "up" => Some(0x26),
        "right" => Some(0x27),
        "down" => Some(0x28),
        s if s.len() == 1 => {
            let b = s.as_bytes()[0];
            if b.is_ascii_lowercase() {
                Some((b - b'a' + 0x41) as u32)
            } else if b.is_ascii_digit() {
                Some(b as u32)
            } else {
                match b {
                    b'-' => Some(0xBD),
                    b'=' => Some(0xBB),
                    b'[' => Some(0xDB),
                    b']' => Some(0xDD),
                    b'\\' => Some(0xDC),
                    b';' => Some(0xBA),
                    b'\'' => Some(0xDE),
                    b',' => Some(0xBC),
                    b'.' => Some(0xBE),
                    b'/' => Some(0xBF),
                    b'`' => Some(0xC0),
                    _ => None,
                }
            }
        }
        s if s.starts_with('f') && s.len() <= 3 => {
            let n: u32 = s[1..].parse().ok()?;
            if (1..=24).contains(&n) {
                Some(0x70 + n - 1)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn chord_to_vks(chord: &ShortcutChord) -> Option<Arc<[u32]>> {
    let mut out = Vec::with_capacity(chord.keys.len());
    for k in &chord.keys {
        out.push(key_label_to_vk(k)?);
    }
    if out.is_empty() {
        None
    } else {
        Some(Arc::from(out))
    }
}

fn chord_matches_exact(pressed: &HashSet<u32>, chord_vks: &[u32]) -> bool {
    pressed.len() == chord_vks.len() && chord_vks.iter().all(|vk| pressed.contains(vk))
}

fn binding_single_chord_vks(binding: &ShortcutBinding) -> Option<Arc<[u32]>> {
    if binding.chords.len() == 1 {
        chord_to_vks(&binding.chords[0])
    } else {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CompiledShortcuts {
    cancel_voice_typing: Vec<Arc<[u32]>>,
    hands_free_sequences: Vec<(Arc<[u32]>, Arc<[u32]>)>,
    hands_free_single: Vec<Arc<[u32]>>,
    hold_to_talk: Vec<Arc<[u32]>>,
    paste_last_dictation: Vec<Arc<[u32]>>,
    open_history: Vec<Arc<[u32]>>,
}

impl CompiledShortcuts {
    fn compile(shortcuts: &VoiceTypingShortcuts) -> Self {
        let cancel_voice_typing = shortcuts
            .cancel_voice_typing
            .iter()
            .filter_map(binding_single_chord_vks)
            .collect();

        let mut hands_free_sequences = Vec::new();
        let mut hands_free_single = Vec::new();
        for b in &shortcuts.hands_free {
            if b.chords.len() == 2 {
                if let (Some(c0), Some(c1)) = (chord_to_vks(&b.chords[0]), chord_to_vks(&b.chords[1]))
                {
                    hands_free_sequences.push((c0, c1));
                }
            } else if let Some(vks) = binding_single_chord_vks(b) {
                hands_free_single.push(vks);
            }
        }

        let hold_to_talk = shortcuts
            .hold_to_talk
            .iter()
            .filter_map(binding_single_chord_vks)
            .collect();

        let paste_last_dictation = shortcuts
            .paste_last_dictation
            .iter()
            .filter_map(binding_single_chord_vks)
            .collect();

        let open_history = shortcuts
            .open_history
            .iter()
            .filter_map(binding_single_chord_vks)
            .collect();

        Self {
            cancel_voice_typing,
            hands_free_sequences,
            hands_free_single,
            hold_to_talk,
            paste_last_dictation,
            open_history,
        }
    }
}

impl Default for CompiledShortcuts {
    fn default() -> Self {
        Self::compile(&VoiceTypingShortcuts::default())
    }
}

struct HookState {
    pressed: HashSet<u32>,
    /// Active hold-to-talk chord (precompiled VKs) if currently holding.
    holding_chord: Option<Arc<[u32]>>,
    hold_started_at: Option<Instant>,
    /// Last quick tap of a chord (for 2-chord sequence / double-tap Hands-free).
    last_tap: Option<(Arc<[u32]>, Instant)>,
    /// Prevent key-repeat from re-triggering single-shot actions while held.
    latched_action: Option<VoiceTypingAction>,
}

impl Default for HookState {
    fn default() -> Self {
        Self {
            pressed: HashSet::with_capacity(16),
            holding_chord: None,
            hold_started_at: None,
            last_tap: None,
            latched_action: None,
        }
    }
}

impl HookState {
    #[allow(dead_code)]
    fn handle_key_down(
        &mut self,
        vk: u32,
        now: Instant,
        dictation_active: bool,
        shortcuts: &CompiledShortcuts,
    ) -> (bool, Option<VoiceTypingHotkeyEvent>) {
        let was_already_down = !self.pressed.insert(vk);
        let mut swallow = false;
        let mut emitted = None;

        // 1. Cancel (only active when currently dictating)
        if !was_already_down && dictation_active {
            for vks in &shortcuts.cancel_voice_typing {
                if chord_matches_exact(&self.pressed, vks) {
                    self.holding_chord = None;
                    self.latched_action = Some(VoiceTypingAction::CancelVoiceTyping);
                    emitted = Some(VoiceTypingHotkeyEvent::Cancel);
                    swallow = true;
                    break;
                }
            }
        }

        // 2. Two-chord sequence Hands-free (e.g. double-tap left Ctrl + Space)
        if !swallow && !was_already_down {
            for (c0, c1) in &shortcuts.hands_free_sequences {
                if chord_matches_exact(&self.pressed, c1) {
                    if let Some((ref prev_vks, prev_t)) = self.last_tap {
                        if prev_vks.as_ref() == c0.as_ref()
                            && now.saturating_duration_since(prev_t) <= Duration::from_millis(420)
                        {
                            self.last_tap = None;
                            self.holding_chord = None;
                            self.latched_action = Some(VoiceTypingAction::HandsFree);
                            emitted = Some(VoiceTypingHotkeyEvent::HandsFreeToggle);
                            swallow = true;
                            break;
                        }
                    }
                }
            }
        }

        // 3. Single-chord Hands-free
        if !swallow && !was_already_down && self.latched_action.is_none() {
            for vks in &shortcuts.hands_free_single {
                if chord_matches_exact(&self.pressed, vks) {
                    self.latched_action = Some(VoiceTypingAction::HandsFree);
                    emitted = Some(VoiceTypingHotkeyEvent::HandsFreeToggle);
                    swallow = true;
                    break;
                }
            }
        }

        // 4. Hold to talk
        if !swallow && self.holding_chord.is_none() && self.latched_action.is_none() {
            for vks in &shortcuts.hold_to_talk {
                if chord_matches_exact(&self.pressed, vks) {
                    self.holding_chord = Some(Arc::clone(vks));
                    self.hold_started_at = Some(now);
                    emitted = Some(VoiceTypingHotkeyEvent::HoldStart);
                    swallow = true;
                    break;
                }
            }
        } else if !swallow && self.holding_chord.is_some() && was_already_down {
            // Swallow key repeats of the held trigger key (e.g. Space) while talking.
            if let Some(ref chord) = self.holding_chord {
                if chord.contains(&vk) && !is_modifier_vk(vk) {
                    swallow = true;
                }
            }
        }

        // 5. Paste last dictation
        if !swallow && !was_already_down && self.latched_action.is_none() {
            for vks in &shortcuts.paste_last_dictation {
                if chord_matches_exact(&self.pressed, vks) {
                    self.latched_action = Some(VoiceTypingAction::PasteLastDictation);
                    emitted = Some(VoiceTypingHotkeyEvent::PasteLast);
                    swallow = true;
                    break;
                }
            }
        }

        // 6. Open history
        if !swallow && !was_already_down && self.latched_action.is_none() {
            for vks in &shortcuts.open_history {
                if chord_matches_exact(&self.pressed, vks) {
                    self.latched_action = Some(VoiceTypingAction::OpenHistory);
                    emitted = Some(VoiceTypingHotkeyEvent::OpenHistory);
                    swallow = true;
                    break;
                }
            }
        }

        (swallow, emitted)
    }

    #[allow(dead_code)]
    fn handle_key_up(&mut self, vk: u32, now: Instant) -> Option<VoiceTypingHotkeyEvent> {
        self.pressed.remove(&vk);
        let mut emitted = None;

        if self
            .holding_chord
            .as_ref()
            .is_some_and(|chord| chord.contains(&vk))
        {
            if let Some(chord) = self.holding_chord.take() {
                let elapsed = self
                    .hold_started_at
                    .take()
                    .map(|t| now.saturating_duration_since(t))
                    .unwrap_or_default();
                // Record quick tap for potential double-tap Hands-free sequence.
                if elapsed <= Duration::from_millis(360) {
                    self.last_tap = Some((chord, now));
                } else {
                    self.last_tap = None;
                }
                emitted = Some(VoiceTypingHotkeyEvent::HoldRelease);
            }
        }

        if self.pressed.is_empty() {
            self.latched_action = None;
        }

        emitted
    }
}

#[allow(dead_code)]
fn uia_props_indicate_editable(
    ctrl_type: Option<i32>,
    has_text_edit: bool,
    has_value: bool,
    is_read_only: bool,
) -> bool {
    has_text_edit
        || (matches!(
            ctrl_type,
            Some(UIA_EDIT_CONTROL_TYPE_ID | UIA_COMBO_BOX_CONTROL_TYPE_ID)
        ) && !is_read_only)
        || (has_value && !is_read_only)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceTypingHotkeyEvent {
    HoldStart,
    HoldRelease,
    HandsFreeToggle,
    PasteLast,
    OpenHistory,
    Cancel,
}

#[derive(Default)]
struct EventQueueState {
    pending: VecDeque<VoiceTypingHotkeyEvent>,
    waker: Option<Waker>,
    closed: bool,
}

struct EventQueue {
    state: Mutex<EventQueueState>,
}

impl EventQueue {
    fn new() -> Self {
        Self {
            state: Mutex::new(EventQueueState::default()),
        }
    }

    fn push(&self, ev: VoiceTypingHotkeyEvent) {
        let waker = if let Ok(mut st) = self.state.lock() {
            if st.closed {
                return;
            }
            st.pending.push_back(ev);
            st.waker.take()
        } else {
            None
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    fn drain(&self) -> Vec<VoiceTypingHotkeyEvent> {
        let Ok(mut st) = self.state.lock() else {
            return Vec::new();
        };
        st.pending.drain(..).collect()
    }

    fn close(&self) {
        let waker = if let Ok(mut st) = self.state.lock() {
            st.closed = true;
            st.waker.take()
        } else {
            None
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    fn next_batch(self: &Arc<Self>) -> NextHotkeyEventsFuture {
        NextHotkeyEventsFuture {
            queue: Arc::clone(self),
        }
    }
}

pub struct NextHotkeyEventsFuture {
    queue: Arc<EventQueue>,
}

impl Future for NextHotkeyEventsFuture {
    type Output = Option<Vec<VoiceTypingHotkeyEvent>>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let Ok(mut st) = self.queue.state.lock() else {
            return Poll::Ready(None);
        };
        if !st.pending.is_empty() {
            return Poll::Ready(Some(st.pending.drain(..).collect()));
        }
        if st.closed {
            return Poll::Ready(None);
        }
        st.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

static EVENT_QUEUE: OnceLock<Arc<EventQueue>> = OnceLock::new();
static HOOK_ENABLED: AtomicBool = AtomicBool::new(false);
static HOOK_PAUSED: AtomicBool = AtomicBool::new(false);
static DICTATION_ACTIVE: AtomicBool = AtomicBool::new(false);
static SHORTCUTS_SHARED: OnceLock<Mutex<Arc<CompiledShortcuts>>> = OnceLock::new();

fn queue() -> &'static Arc<EventQueue> {
    EVENT_QUEUE.get_or_init(|| Arc::new(EventQueue::new()))
}

fn shared_shortcuts() -> &'static Mutex<Arc<CompiledShortcuts>> {
    SHORTCUTS_SHARED.get_or_init(|| Mutex::new(Arc::new(CompiledShortcuts::default())))
}

/// macOS TCC permission states required for cross-app Voice Typing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MacOsVoiceTypingPermissions {
    pub accessibility_granted: bool,
    pub input_monitoring_granted: bool,
}

impl MacOsVoiceTypingPermissions {
    pub const fn all_granted(self) -> bool {
        self.accessibility_granted && self.input_monitoring_granted
    }

    pub const fn any_missing(self) -> bool {
        !self.all_granted()
    }
}

/// System Settings Privacy & Security pane target on macOS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MacOsPrivacyPane {
    Accessibility,
    InputMonitoring,
}

impl MacOsPrivacyPane {
    #[allow(dead_code)]
    pub(crate) const fn settings_url(self) -> &'static str {
        match self {
            Self::Accessibility => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
            Self::InputMonitoring => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"
            }
        }
    }
}

/// Query current macOS Accessibility and Input Monitoring permission states.
/// Returns `None` on non-macOS platforms (unless overridden in unit tests).
pub fn macos_voice_typing_permissions() -> Option<MacOsVoiceTypingPermissions> {
    #[cfg(test)]
    if let Some(override_perms) = TEST_MACOS_PERMISSIONS.with(|cell| *cell.borrow()) {
        return Some(override_perms);
    }
    #[cfg(target_os = "macos")]
    {
        Some(macos::query_permissions_macos())
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Request macOS permission registration if needed and open the corresponding
/// System Settings Privacy & Security pane. No-op on non-macOS platforms.
pub fn open_macos_privacy_pane(pane: MacOsPrivacyPane) {
    #[cfg(target_os = "macos")]
    macos::open_privacy_pane_macos(pane);
    #[cfg(not(target_os = "macos"))]
    let _ = pane;
}

/// Ensure the macOS global keyboard hook is started if permissions are now granted.
/// No-op on non-macOS platforms.
pub fn ensure_global_hook_started() {
    #[cfg(target_os = "macos")]
    macos::start_hook_thread();
}

/// Map a macOS Carbon virtual keycode (`CGKeyCode` / `kVK_*`) into the canonical VK space
/// used by `HookState` and `CompiledShortcuts`.
#[allow(dead_code)]
pub(crate) fn macos_keycode_to_vk(keycode: u16) -> Option<u32> {
    match keycode {
        // Modifiers
        0x3B => Some(VK_LCONTROL), // kVK_Control
        0x3E => Some(VK_RCONTROL), // kVK_RightControl
        0x38 => Some(VK_LSHIFT),   // kVK_Shift
        0x3C => Some(VK_RSHIFT),   // kVK_RightShift
        0x3A => Some(VK_LMENU),    // kVK_Option
        0x3D => Some(VK_RMENU),    // kVK_RightOption
        0x37 => Some(VK_LWIN),     // kVK_Command ("left cmd")
        0x36 => Some(VK_RWIN),     // kVK_RightCommand ("right cmd")
        // Special keys
        0x31 => Some(0x20), // Space
        0x35 => Some(0x1B), // Escape
        0x24 => Some(0x0D), // Return
        0x4C => Some(0x0D), // Keypad Enter
        0x30 => Some(0x09), // Tab
        0x33 => Some(0x08), // Delete (Backspace)
        0x75 => Some(0x2E), // Forward Delete
        0x73 => Some(0x24), // Home
        0x77 => Some(0x23), // End
        0x74 => Some(0x21), // PageUp
        0x79 => Some(0x22), // PageDown
        0x7B => Some(0x25), // LeftArrow
        0x7E => Some(0x26), // UpArrow
        0x7C => Some(0x27), // RightArrow
        0x7D => Some(0x28), // DownArrow
        // ANSI Letters
        0x00 => Some(b'A' as u32),
        0x0B => Some(b'B' as u32),
        0x08 => Some(b'C' as u32),
        0x02 => Some(b'D' as u32),
        0x0E => Some(b'E' as u32),
        0x03 => Some(b'F' as u32),
        0x05 => Some(b'G' as u32),
        0x04 => Some(b'H' as u32),
        0x22 => Some(b'I' as u32),
        0x26 => Some(b'J' as u32),
        0x28 => Some(b'K' as u32),
        0x25 => Some(b'L' as u32),
        0x2E => Some(b'M' as u32),
        0x2D => Some(b'N' as u32),
        0x1F => Some(b'O' as u32),
        0x23 => Some(b'P' as u32),
        0x0C => Some(b'Q' as u32),
        0x0F => Some(b'R' as u32),
        0x01 => Some(b'S' as u32),
        0x11 => Some(b'T' as u32),
        0x20 => Some(b'U' as u32),
        0x09 => Some(b'V' as u32),
        0x0D => Some(b'W' as u32),
        0x07 => Some(b'X' as u32),
        0x10 => Some(b'Y' as u32),
        0x06 => Some(b'Z' as u32),
        // ANSI Digits
        0x1D => Some(b'0' as u32),
        0x12 => Some(b'1' as u32),
        0x13 => Some(b'2' as u32),
        0x14 => Some(b'3' as u32),
        0x15 => Some(b'4' as u32),
        0x17 => Some(b'5' as u32),
        0x16 => Some(b'6' as u32),
        0x1A => Some(b'7' as u32),
        0x1C => Some(b'8' as u32),
        0x19 => Some(b'9' as u32),
        // Punctuation
        0x1B => Some(0xBD), // Minus '-'
        0x18 => Some(0xBB), // Equal '='
        0x21 => Some(0xDB), // LeftBracket '['
        0x1E => Some(0xDD), // RightBracket ']'
        0x2A => Some(0xDC), // Backslash '\'
        0x29 => Some(0xBA), // Semicolon ';'
        0x27 => Some(0xDE), // Quote '\''
        0x2B => Some(0xBC), // Comma ','
        0x2F => Some(0xBE), // Period '.'
        0x2C => Some(0xBF), // Slash '/'
        0x32 => Some(0xC0), // Grave '`'
        // Function keys F1-F20
        0x7A => Some(0x70), // F1
        0x78 => Some(0x71), // F2
        0x63 => Some(0x72), // F3
        0x76 => Some(0x73), // F4
        0x60 => Some(0x74), // F5
        0x61 => Some(0x75), // F6
        0x62 => Some(0x76), // F7
        0x64 => Some(0x77), // F8
        0x65 => Some(0x78), // F9
        0x6D => Some(0x79), // F10
        0x67 => Some(0x7A), // F11
        0x6F => Some(0x7B), // F12
        0x69 => Some(0x7C), // F13
        0x6B => Some(0x7D), // F14
        0x71 => Some(0x7E), // F15
        0x6A => Some(0x7F), // F16
        0x40 => Some(0x80), // F17
        0x4F => Some(0x81), // F18
        0x50 => Some(0x82), // F19
        0x5A => Some(0x83), // F20
        _ => None,
    }
}

/// Decode whether a macOS modifier key (`kCGEventFlagsChanged`) is currently pressed
/// from `CGEventGetFlags(event)`. Uses device-dependent left/right masks when present,
/// falling back to the generic modifier mask.
#[allow(dead_code)]
pub(crate) fn macos_modifier_flag_is_down(keycode: u16, flags: u64) -> Option<bool> {
    const CG_FLAG_SHIFT: u64 = 1 << 17;
    const CG_FLAG_CONTROL: u64 = 1 << 18;
    const CG_FLAG_ALTERNATE: u64 = 1 << 19;
    const CG_FLAG_COMMAND: u64 = 1 << 20;

    const NX_DEVICELCTL: u64 = 0x0000_0001;
    const NX_DEVICELSHIFT: u64 = 0x0000_0002;
    const NX_DEVICERSHIFT: u64 = 0x0000_0004;
    const NX_DEVICELCMD: u64 = 0x0000_0008;
    const NX_DEVICERCMD: u64 = 0x0000_0010;
    const NX_DEVICELALT: u64 = 0x0000_0020;
    const NX_DEVICERALT: u64 = 0x0000_0040;
    const NX_DEVICERCTL: u64 = 0x0000_2000;

    let (generic_mask, side_mask, other_side_mask) = match keycode {
        0x3B => (CG_FLAG_CONTROL, NX_DEVICELCTL, NX_DEVICERCTL),
        0x3E => (CG_FLAG_CONTROL, NX_DEVICERCTL, NX_DEVICELCTL),
        0x38 => (CG_FLAG_SHIFT, NX_DEVICELSHIFT, NX_DEVICERSHIFT),
        0x3C => (CG_FLAG_SHIFT, NX_DEVICERSHIFT, NX_DEVICELSHIFT),
        0x3A => (CG_FLAG_ALTERNATE, NX_DEVICELALT, NX_DEVICERALT),
        0x3D => (CG_FLAG_ALTERNATE, NX_DEVICERALT, NX_DEVICELALT),
        0x37 => (CG_FLAG_COMMAND, NX_DEVICELCMD, NX_DEVICERCMD),
        0x36 => (CG_FLAG_COMMAND, NX_DEVICERCMD, NX_DEVICELCMD),
        _ => return None,
    };

    if (flags & generic_mask) == 0 {
        return Some(false);
    }
    let has_side = (flags & side_mask) != 0;
    let has_other = (flags & other_side_mask) != 0;
    if has_side || has_other {
        Some(has_side)
    } else {
        Some(true)
    }
}

/// Classify whether a macOS Accessibility (`AXUIElement`) focused element represents an
/// editable text input.
#[allow(dead_code)]
pub(crate) fn ax_element_indicates_editable(
    role: Option<&str>,
    subrole: Option<&str>,
    editable: Option<bool>,
    value_settable: bool,
) -> bool {
    if let Some(is_editable) = editable {
        return is_editable;
    }
    if value_settable {
        return true;
    }
    if matches!(
        role,
        Some("AXTextField" | "AXTextArea" | "AXComboBox" | "AXSearchField")
    ) {
        return true;
    }
    matches!(subrole, Some("AXSearchField" | "AXSecureTextField"))
}

/// Convert an AppKit bottom-left screen-space rectangle into GPUI top-left logical coordinates
/// using the primary screen's height (`NSScreen.screens[0].frame.size.height`).
#[allow(dead_code)]
pub(crate) fn appkit_rect_to_gpui(
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    primary_screen_h: f64,
) -> (f32, f32, f32, f32) {
    let gpui_y = primary_screen_h - (y + h);
    (x as f32, gpui_y as f32, w as f32, h as f32)
}

/// Convert a GPUI top-left logical rectangle into AppKit bottom-left screen-space coordinates
/// using the primary screen's height (`NSScreen.screens[0].frame.size.height`).
#[allow(dead_code)]
pub(crate) fn gpui_rect_to_appkit(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    primary_screen_h: f64,
) -> (f64, f64, f64, f64) {
    let appkit_y = primary_screen_h - (y as f64 + h as f64);
    (x as f64, appkit_y, w as f64, h as f64)
}

/// Convert an AppKit screen-space mouse point (bottom-left origin) into HUD-local logical
/// coordinates (top-left origin) given the HUD window's AppKit frame `(win_x, win_y, win_h)`.
#[allow(dead_code)]
pub(crate) fn appkit_mouse_to_hud_local(
    mouse_x: f64,
    mouse_y: f64,
    win_x: f64,
    win_y: f64,
    win_h: f64,
) -> (f32, f32) {
    let local_x = (mouse_x - win_x) as f32;
    let local_y = ((win_y + win_h) - mouse_y) as f32;
    (local_x, local_y)
}

pub fn init_global_hook() {
    let _ = queue();
    let _ = shared_shortcuts();
    #[cfg(target_os = "windows")]
    win::start_hook_thread();
    #[cfg(target_os = "macos")]
    macos::start_hook_thread();
}

pub fn shutdown_global_hook() {
    HOOK_ENABLED.store(false, Ordering::Release);
    if let Some(q) = EVENT_QUEUE.get() {
        q.close();
    }
    #[cfg(target_os = "windows")]
    win::stop_hook_thread();
    #[cfg(target_os = "macos")]
    macos::stop_hook_thread();
}

pub fn set_hook_enabled(enabled: bool) {
    HOOK_ENABLED.store(enabled, Ordering::Release);
    #[cfg(target_os = "macos")]
    if enabled {
        macos::start_hook_thread();
    }
}

pub fn set_hook_paused_for_recording(paused: bool) {
    HOOK_PAUSED.store(paused, Ordering::Release);
}

pub fn set_dictation_active(active: bool) {
    DICTATION_ACTIVE.store(active, Ordering::Release);
}

pub fn update_hook_shortcuts(shortcuts: &VoiceTypingShortcuts) {
    let compiled = Arc::new(CompiledShortcuts::compile(shortcuts));
    if let Ok(mut guard) = shared_shortcuts().lock() {
        *guard = compiled;
    }
}

pub fn next_hotkey_events() -> NextHotkeyEventsFuture {
    queue().next_batch()
}

pub fn drain_hotkey_events() -> Vec<VoiceTypingHotkeyEvent> {
    queue().drain()
}

/// Copy `text` to the system clipboard and send paste (`Ctrl+V` on Windows, `Cmd+V` on macOS)
/// to the currently focused app on a background thread so the UI never blocks.
pub fn copy_and_paste_text(text: String) {
    if text.is_empty() {
        return;
    }
    std::thread::Builder::new()
        .name("komma-vt-paste".into())
        .spawn(move || {
            #[cfg(target_os = "windows")]
            win::copy_and_paste_win32(&text);
            #[cfg(target_os = "macos")]
            macos::copy_and_paste_macos(&text);
            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            let _ = text;
        })
        .ok();
}

/// Copy `text` to the system clipboard without sending a paste shortcut.
pub fn copy_text_only(text: String) {
    if text.is_empty() {
        return;
    }
    std::thread::Builder::new()
        .name("komma-vt-copy".into())
        .spawn(move || {
            #[cfg(target_os = "windows")]
            let _ = win::set_clipboard_text_win32(&text);
            #[cfg(target_os = "macos")]
            let _ = macos::set_clipboard_text_macos(&text);
            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            let _ = text;
        })
        .ok();
}

/// Whether the foreground window currently has an active editable text input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForegroundFocusState {
    /// Foreground window belongs to Komma itself (caller checks RootView focus).
    SelfApp,
    /// Another app has an active text input / terminal focused.
    ExternalTextInput,
    /// Another app (or desktop/taskbar) is focused with no active text input.
    ExternalNonInput,
}

pub fn foreground_focus_state() -> ForegroundFocusState {
    #[cfg(target_os = "windows")]
    {
        win::foreground_focus_state_win32()
    }
    #[cfg(target_os = "macos")]
    {
        macos::foreground_focus_state_macos()
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        ForegroundFocusState::ExternalNonInput
    }
}

/// Returns the work area `(x, y, width, height)` in logical pixels of the monitor
/// containing the current cursor (or primary monitor), above the taskbar / Dock and below the menu bar.
pub fn active_monitor_work_area() -> Option<(f32, f32, f32, f32)> {
    #[cfg(test)]
    if let Some(override_area) = TEST_ACTIVE_MONITOR_WORK_AREA.with(|cell| *cell.borrow()) {
        return Some(override_area);
    }
    #[cfg(target_os = "windows")]
    {
        win::active_monitor_work_area_win32()
    }
    #[cfg(target_os = "macos")]
    {
        macos::active_monitor_work_area_macos()
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        None
    }
}

/// Logical-pixel rounded rectangle describing a visible HUD container.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HudRegionRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub corner_radius: f32,
}

/// Physical-pixel rounded rectangle (retained for DPI scaling unit tests).
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PhysicalRoundRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub ellipse: i32,
}

/// Convert logical container bounds to physical rounded-region coordinates for the given DPI scale.
/// Expands each rect by 1 physical pixel and slightly insets the corner ellipse so anti-aliased
/// rounded corners rendered by GPUI are never clipped at 100%, 125%, 150%, or 200% scaling.
#[allow(dead_code)]
pub(crate) fn logical_rects_to_physical(
    rects: &[HudRegionRect],
    scale: f32,
) -> Vec<PhysicalRoundRect> {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let mut out = Vec::with_capacity(rects.len());
    for r in rects {
        if !r.x.is_finite()
            || !r.y.is_finite()
            || !r.width.is_finite()
            || !r.height.is_finite()
            || r.width <= 0.0
            || r.height <= 0.0
        {
            continue;
        }
        let left = ((r.x * scale).floor() as i32 - 1).max(0);
        let top = ((r.y * scale).floor() as i32 - 1).max(0);
        let right = ((r.x + r.width) * scale).ceil() as i32 + 1;
        let bottom = ((r.y + r.height) * scale).ceil() as i32 + 1;
        if right <= left || bottom <= top {
            continue;
        }
        let inner_radius = (r.corner_radius - 1.0).max(0.0);
        let max_ellipse = (right - left).min(bottom - top);
        let ellipse = ((inner_radius * 2.0 * scale).round() as i32).clamp(0, max_ellipse);
        out.push(PhysicalRoundRect {
            left,
            top,
            right,
            bottom,
            ellipse,
        });
    }
    out
}

/// Convert a monitor's physical `rc_work` rectangle into logical coordinates using the
/// monitor's effective DPI (clamped to at least 96 DPI).
pub(crate) fn work_area_rect_to_logical(
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    dpi: f32,
) -> (f32, f32, f32, f32) {
    let dpi = if dpi.is_finite() && dpi >= 96.0 {
        dpi
    } else {
        96.0
    };
    let scale = dpi / 96.0;
    let x = left as f32 / scale;
    let y = top as f32 / scale;
    let w = (right - left) as f32 / scale;
    let h = (bottom - top) as f32 / scale;
    (x, y, w, h)
}

/// Convert logical HUD window bounds into physical pixel coordinates for `SetWindowPos`
/// using the target monitor's effective DPI (clamped to at least 96 DPI).
pub(crate) fn logical_window_rect_to_physical(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    dpi: f32,
) -> (i32, i32, i32, i32) {
    let dpi = if dpi.is_finite() && dpi >= 96.0 {
        dpi
    } else {
        96.0
    };
    let scale = dpi / 96.0;
    let phys_x = (x * scale).round() as i32;
    let phys_y = (y * scale).round() as i32;
    let phys_w = (w * scale).round().max(1.0) as i32;
    let phys_h = (h * scale).round().max(1.0) as i32;
    (phys_x, phys_y, phys_w, phys_h)
}

/// Configure a newly created, still-hidden Voice Typing HUD `HWND` synchronously inside
/// `cx.open_window` (non-sizing setup only, so `SetWindowPos` never fires while GPUI holds
/// `AppCell`):
/// - Stores `HUD_HWND` and registers the `HWND` for same-thread `WM_NCHITTEST` + post-present reveal
/// - Strips Windows 11 DWM drop shadow, corner rounding, and 1px border ring
/// - Applies `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST`
///   (keeping `WS_EX_LAYERED` for the full lifetime of the HUD without calling `SetWindowRgn`,
///   `SetLayeredWindowAttributes`, or `UpdateLayeredWindow`)
/// - Applies transparent window composition attributes (`SetWindowCompositionAttribute`)
pub fn configure_hud_window_hidden(hwnd: usize) {
    #[cfg(target_os = "windows")]
    win::configure_hud_window_hidden_win32(hwnd);
    #[cfg(target_os = "macos")]
    macos::configure_hud_window_hidden_macos(hwnd);
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let _ = hwnd;
}

/// Complete deferred initial positioning and queue a forced hidden-window update
/// (`WM_GPUI_FORCE_UPDATE_WINDOW`) on `cx.foreground_executor()` after `cx.open_window` has
/// released `AppCell`. Guarded against stale or destroyed handles; flushes any reveal request
/// that arrived before initial positioning completed.
pub fn position_hud_window_initial(
    hwnd: usize,
    logical_x: f32,
    logical_y: f32,
    logical_w: f32,
    logical_h: f32,
) {
    #[cfg(target_os = "windows")]
    win::position_hud_window_initial_win32(hwnd, logical_x, logical_y, logical_w, logical_h);
    #[cfg(target_os = "macos")]
    macos::position_hud_window_initial_macos(hwnd, logical_x, logical_y, logical_w, logical_h);
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let _ = (hwnd, logical_x, logical_y, logical_w, logical_h);
}

/// Reveal the configured Voice Typing HUD window without activating it or stealing keyboard focus.
/// Gated until deferred initial positioning completes.
pub fn reveal_hud_window_no_activate() {
    #[cfg(target_os = "windows")]
    win::reveal_hud_window_no_activate_win32();
    #[cfg(target_os = "macos")]
    macos::reveal_hud_window_no_activate_macos();
}

/// Reposition the currently open Voice Typing HUD window to the given logical bounds
/// without activating it or stealing keyboard focus. Handles mixed-DPI monitor transitions
/// and guards against stale or destroyed handles.
pub fn reposition_hud_window_no_activate(
    expected_hwnd: Option<usize>,
    logical_x: f32,
    logical_y: f32,
    logical_w: f32,
    logical_h: f32,
) {
    #[cfg(test)]
    TEST_LAST_REPOSITION.with(|cell| {
        *cell.borrow_mut() = Some((logical_x, logical_y, logical_w, logical_h));
    });
    #[cfg(target_os = "windows")]
    win::reposition_hud_window_no_activate_win32(
        expected_hwnd,
        logical_x,
        logical_y,
        logical_w,
        logical_h,
    );
    #[cfg(target_os = "macos")]
    macos::reposition_hud_window_no_activate_macos(
        expected_hwnd,
        logical_x,
        logical_y,
        logical_w,
        logical_h,
    );
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let _ = (expected_hwnd, logical_x, logical_y, logical_w, logical_h);
}

/// Evaluate and synchronize the HUD's cross-process click-through state on each tick without
/// redundant OS window calls.
pub fn sync_hud_click_through(
    rects: &[HudRegionRect],
    cursor_logical: Option<(f32, f32)>,
    closing: bool,
) {
    #[cfg(target_os = "windows")]
    win::sync_hud_click_through_win32(rects, cursor_logical, closing);
    #[cfg(target_os = "macos")]
    macos::sync_hud_click_through_macos(rects, cursor_logical, closing);
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let _ = (rects, cursor_logical, closing);
}

/// Update whether the HUD is currently closing. Entering the closing state immediately
/// enables cross-process click-through.
pub fn set_hud_closing(closing: bool) {
    #[cfg(target_os = "windows")]
    win::set_hud_closing_win32(closing);
    #[cfg(target_os = "macos")]
    macos::set_hud_closing_macos(closing);
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let _ = closing;
}

/// Return the current OS cursor position in logical pixels relative to the HUD client area,
/// or `None` on unsupported platforms or if the HUD window handle is unavailable.
pub fn hud_cursor_position_logical() -> Option<(f32, f32)> {
    #[cfg(target_os = "windows")]
    {
        win::hud_cursor_position_logical_win32()
    }
    #[cfg(target_os = "macos")]
    {
        macos::hud_cursor_position_logical_macos()
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        None
    }
}

/// Test whether a logical point `(px, py)` falls inside a visible rounded HUD container rect.
pub(crate) fn hud_region_contains_point(rect: &HudRegionRect, px: f32, py: f32) -> bool {
    if !px.is_finite()
        || !py.is_finite()
        || !rect.x.is_finite()
        || !rect.y.is_finite()
        || !rect.width.is_finite()
        || !rect.height.is_finite()
        || rect.width <= 0.0
        || rect.height <= 0.0
    {
        return false;
    }
    let right = rect.x + rect.width;
    let bottom = rect.y + rect.height;
    if px < rect.x || px > right || py < rect.y || py > bottom {
        return false;
    }
    let rad = if rect.corner_radius.is_finite() && rect.corner_radius > 0.0 {
        rect.corner_radius
            .min(rect.width * 0.5)
            .min(rect.height * 0.5)
    } else {
        return true;
    };
    let dx = if px < rect.x + rad {
        (rect.x + rad) - px
    } else if px > right - rad {
        px - (right - rad)
    } else {
        0.0
    };
    let dy = if py < rect.y + rad {
        (rect.y + rad) - py
    } else if py > bottom - rad {
        py - (bottom - rad)
    } else {
        0.0
    };
    dx * dx + dy * dy <= rad * rad
}

/// Perform DPI-scaled client-space hit-testing against visible logical HUD regions.
/// Matches `WM_NCHITTEST` (`ScreenToClient` + `GetDpiForWindow`) and `hud_cursor_position_logical_win32`.
#[allow(dead_code)]
pub(crate) fn hud_regions_hit_test_physical(
    rects: &[HudRegionRect],
    client_phys_x: i32,
    client_phys_y: i32,
    dpi: f32,
) -> bool {
    let dpi = if dpi.is_finite() && dpi >= 96.0 {
        dpi
    } else {
        96.0
    };
    let scale = dpi / 96.0;
    let logical_x = client_phys_x as f32 / scale;
    let logical_y = client_phys_y as f32 / scale;
    rects
        .iter()
        .any(|r| hud_region_contains_point(r, logical_x, logical_y))
}

/// Cached physical screen-space AABB and window DPI for the visible HUD hit-test regions.
/// When `left >= right || top >= bottom`, the bounds are empty (no visible regions).
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HudScreenBounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub dpi: f32,
}

#[allow(dead_code)]
impl HudScreenBounds {
    pub(crate) const fn empty(dpi: f32) -> Self {
        Self {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
            dpi,
        }
    }

    pub(crate) const fn is_empty(&self) -> bool {
        self.left >= self.right || self.top >= self.bottom
    }
}

/// Compute the union physical screen-space AABB from client origin `(client_origin_x, client_origin_y)`,
/// window `dpi`, and active logical `HudRegionRect` entries with a 1-pixel rounding margin on every
/// edge so fractional DPI rounding never clips valid edge hover events.
#[allow(dead_code)]
pub(crate) fn compute_hud_screen_bounds(
    client_origin_x: i32,
    client_origin_y: i32,
    dpi: f32,
    rects: &[HudRegionRect],
) -> HudScreenBounds {
    let dpi = if dpi.is_finite() && dpi >= 96.0 {
        dpi
    } else {
        96.0
    };
    let scale = dpi / 96.0;
    let mut left = i32::MAX;
    let mut top = i32::MAX;
    let mut right = i32::MIN;
    let mut bottom = i32::MIN;
    let mut any_valid = false;

    for r in rects {
        if !r.x.is_finite()
            || !r.y.is_finite()
            || !r.width.is_finite()
            || !r.height.is_finite()
            || r.width <= 0.0
            || r.height <= 0.0
        {
            continue;
        }
        let rect_left = client_origin_x
            .saturating_add((r.x * scale).floor() as i32)
            .saturating_sub(1);
        let rect_top = client_origin_y
            .saturating_add((r.y * scale).floor() as i32)
            .saturating_sub(1);
        let rect_right = client_origin_x
            .saturating_add(((r.x + r.width) * scale).ceil() as i32)
            .saturating_add(1);
        let rect_bottom = client_origin_y
            .saturating_add(((r.y + r.height) * scale).ceil() as i32)
            .saturating_add(1);

        if !any_valid {
            left = rect_left;
            top = rect_top;
            right = rect_right;
            bottom = rect_bottom;
            any_valid = true;
        } else {
            left = left.min(rect_left);
            top = top.min(rect_top);
            right = right.max(rect_right);
            bottom = bottom.max(rect_bottom);
        }
    }

    if !any_valid {
        return HudScreenBounds::empty(dpi);
    }

    HudScreenBounds {
        left,
        top,
        right,
        bottom,
        dpi,
    }
}

/// Pure screen-space AABB containment predicate. Returns `false` when `bounds` are empty or when
/// `(screen_x, screen_y)` falls outside the inclusive physical bounding box.
#[allow(dead_code)]
pub(crate) fn hud_screen_bounds_contains_point(
    bounds: HudScreenBounds,
    screen_x: i32,
    screen_y: i32,
) -> bool {
    if bounds.is_empty() {
        return false;
    }
    screen_x >= bounds.left
        && screen_x <= bounds.right
        && screen_y >= bounds.top
        && screen_y <= bounds.bottom
}

/// Lock-free even-odd seqlock storing the HUD's cached physical screen-space AABB, client origin,
/// and window DPI. Single-writer (UI thread), non-blocking reader (`WH_MOUSE_LL` hook thread):
/// readers never spin and return `None` if uninitialized or if a write is in progress.
#[allow(dead_code)]
pub(crate) struct AtomicHudScreenBounds {
    seq: AtomicU32,
    valid: AtomicBool,
    left: AtomicI32,
    top: AtomicI32,
    right: AtomicI32,
    bottom: AtomicI32,
    origin_x: AtomicI32,
    origin_y: AtomicI32,
    dpi_bits: AtomicU32,
}

#[allow(dead_code)]
impl AtomicHudScreenBounds {
    pub(crate) const fn new() -> Self {
        Self {
            seq: AtomicU32::new(0),
            valid: AtomicBool::new(false),
            left: AtomicI32::new(0),
            top: AtomicI32::new(0),
            right: AtomicI32::new(0),
            bottom: AtomicI32::new(0),
            origin_x: AtomicI32::new(0),
            origin_y: AtomicI32::new(0),
            dpi_bits: AtomicU32::new(0),
        }
    }

    /// Non-blocking tear-free snapshot of the cached AABB and DPI for the hook thread.
    #[inline]
    pub(crate) fn load(&self) -> Option<HudScreenBounds> {
        let seq1 = self.seq.load(Ordering::Acquire);
        if (seq1 & 1) != 0 {
            return None;
        }
        let valid = self.valid.load(Ordering::Relaxed);
        let left = self.left.load(Ordering::Relaxed);
        let top = self.top.load(Ordering::Relaxed);
        let right = self.right.load(Ordering::Relaxed);
        let bottom = self.bottom.load(Ordering::Relaxed);
        let dpi_bits = self.dpi_bits.load(Ordering::Relaxed);
        fence(Ordering::Acquire);
        let seq2 = self.seq.load(Ordering::Relaxed);
        if seq1 != seq2 || !valid {
            return None;
        }
        Some(HudScreenBounds {
            left,
            top,
            right,
            bottom,
            dpi: f32::from_bits(dpi_bits),
        })
    }

    /// Read the cached physical client origin and DPI (used on the UI thread when hit-test
    /// regions change without the window moving).
    pub(crate) fn origin_and_dpi(&self) -> Option<(i32, i32, f32)> {
        let seq1 = self.seq.load(Ordering::Acquire);
        if (seq1 & 1) != 0 {
            return None;
        }
        let valid = self.valid.load(Ordering::Relaxed);
        let origin_x = self.origin_x.load(Ordering::Relaxed);
        let origin_y = self.origin_y.load(Ordering::Relaxed);
        let dpi_bits = self.dpi_bits.load(Ordering::Relaxed);
        fence(Ordering::Acquire);
        let seq2 = self.seq.load(Ordering::Relaxed);
        if seq1 != seq2 || !valid {
            return None;
        }
        Some((origin_x, origin_y, f32::from_bits(dpi_bits)))
    }

    /// Publish updated client origin, DPI, and screen-space AABB under an odd->even sequence
    /// transition.
    pub(crate) fn store(&self, origin_x: i32, origin_y: i32, bounds: HudScreenBounds) {
        let seq = self.seq.load(Ordering::Relaxed);
        let odd = seq.wrapping_add(1) | 1;
        let even = odd.wrapping_add(1);
        self.seq.store(odd, Ordering::Relaxed);
        fence(Ordering::Release);
        self.left.store(bounds.left, Ordering::Relaxed);
        self.top.store(bounds.top, Ordering::Relaxed);
        self.right.store(bounds.right, Ordering::Relaxed);
        self.bottom.store(bounds.bottom, Ordering::Relaxed);
        self.origin_x.store(origin_x, Ordering::Relaxed);
        self.origin_y.store(origin_y, Ordering::Relaxed);
        self.dpi_bits.store(bounds.dpi.to_bits(), Ordering::Relaxed);
        self.valid.store(true, Ordering::Relaxed);
        self.seq.store(even, Ordering::Release);
    }

    /// Mark the cached bounds uninitialized without resetting the monotonic sequence counter.
    pub(crate) fn reset(&self) {
        let seq = self.seq.load(Ordering::Relaxed);
        let odd = seq.wrapping_add(1) | 1;
        let even = odd.wrapping_add(1);
        self.seq.store(odd, Ordering::Relaxed);
        fence(Ordering::Release);
        self.valid.store(false, Ordering::Relaxed);
        self.left.store(0, Ordering::Relaxed);
        self.top.store(0, Ordering::Relaxed);
        self.right.store(0, Ordering::Relaxed);
        self.bottom.store(0, Ordering::Relaxed);
        self.origin_x.store(0, Ordering::Relaxed);
        self.origin_y.store(0, Ordering::Relaxed);
        self.dpi_bits.store(0, Ordering::Relaxed);
        self.seq.store(even, Ordering::Release);
    }
}

/// Pure click-through decision helper: returns `true` when `WS_EX_TRANSPARENT` should be set
/// (cross-process click-through) and `false` when the cursor is inside a visible rounded HUD
/// container and the HUD is not closing.
pub(crate) fn should_hud_be_click_through(
    rects: &[HudRegionRect],
    cursor_logical: Option<(f32, f32)>,
    closing: bool,
) -> bool {
    if closing || rects.is_empty() {
        return true;
    }
    let Some((px, py)) = cursor_logical else {
        return true;
    };
    !rects.iter().any(|r| hud_region_contains_point(r, px, py))
}

/// DPI-aware pure click-through decision helper converting physical client-space cursor
/// coordinates at `dpi` (clamped to >= 96 DPI) into logical coordinates before testing
/// against visible rounded HUD containers.
#[allow(dead_code)]
pub(crate) fn should_hud_be_click_through_physical(
    rects: &[HudRegionRect],
    client_phys: Option<(i32, i32)>,
    dpi: f32,
    closing: bool,
) -> bool {
    let cursor_logical = client_phys.map(|(x, y)| {
        let dpi = if dpi.is_finite() && dpi >= 96.0 {
            dpi
        } else {
            96.0
        };
        let scale = dpi / 96.0;
        (x as f32 / scale, y as f32 / scale)
    });
    should_hud_be_click_through(rects, cursor_logical, closing)
}

/// Click-through state of the Voice Typing HUD window (`WS_EX_TRANSPARENT`).
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HudClickThroughState {
    Unknown,
    Interactive,
    Transparent,
}

/// Action required on the `komma-vt-hook` thread to reconcile `WH_MOUSE_LL` with HUD state.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HudPointerHookAction {
    None,
    Install,
    Unhook,
}

/// Pure predicate: the HUD-scoped `WH_MOUSE_LL` hook should be installed if and only if
/// the HUD window is open (`hwnd != 0`), not closing, and in click-through mode
/// (`WS_EX_TRANSPARENT`).
#[allow(dead_code)]
pub(crate) fn should_hud_pointer_hook_be_installed(
    hwnd: usize,
    closing: bool,
    click_through_state: HudClickThroughState,
) -> bool {
    hwnd != 0 && !closing && click_through_state == HudClickThroughState::Transparent
}

/// Pure transition helper deciding whether the `komma-vt-hook` thread needs to install or
/// unhook `WH_MOUSE_LL`.
#[allow(dead_code)]
pub(crate) fn hud_pointer_hook_sync_action(
    currently_installed: bool,
    wanted: bool,
) -> HudPointerHookAction {
    match (currently_installed, wanted) {
        (false, true) => HudPointerHookAction::Install,
        (true, false) => HudPointerHookAction::Unhook,
        _ => HudPointerHookAction::None,
    }
}

/// Pure decision helper: returns `true` when transitioning click-through state into
/// interactive mode (`WS_EX_TRANSPARENT` cleared) should post synthetic `WM_MOUSEMOVE`
/// and `WM_SETCURSOR` messages to synchronize GPUI hover highlights and cursor style.
#[allow(dead_code)]
pub(crate) fn should_post_synthetic_mouse_sync(
    prev_state: HudClickThroughState,
    next_click_through: bool,
    closing: bool,
) -> bool {
    !closing && !next_click_through && prev_state != HudClickThroughState::Interactive
}

/// Pure decision helper for the `WH_MOUSE_LL` callback: returns `true` when a low-level
/// pointer move at client-space physical coordinates enters a visible rounded HUD container
/// while click-through is active and no entry notification is already in flight.
#[allow(dead_code)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn should_trigger_hud_pointer_entry(
    hwnd: usize,
    closing: bool,
    click_through_state: HudClickThroughState,
    entry_pending: bool,
    rects: &[HudRegionRect],
    client_phys_x: i32,
    client_phys_y: i32,
    dpi: f32,
) -> bool {
    if !should_hud_pointer_hook_be_installed(hwnd, closing, click_through_state)
        || entry_pending
        || rects.is_empty()
    {
        return false;
    }
    hud_regions_hit_test_physical(rects, client_phys_x, client_phys_y, dpi)
}

/// Pack signed physical client-space coordinates into a Win32 `WM_MOUSEMOVE` `LPARAM`
/// (low 16 bits = `x`, high 16 bits = `y`).
#[allow(dead_code)]
pub(crate) fn pack_mouse_lparam(client_phys_x: i32, client_phys_y: i32) -> isize {
    let x16 = client_phys_x.clamp(i16::MIN as i32, i16::MAX as i32) as u16 as usize;
    let y16 = client_phys_y.clamp(i16::MIN as i32, i16::MAX as i32) as u16 as usize;
    ((y16 << 16) | x16) as isize
}

/// Pack hit-test code (low word) and mouse message ID (high word) into a Win32 `WM_SETCURSOR`
/// `LPARAM`.
#[allow(dead_code)]
pub(crate) fn pack_set_cursor_lparam(hit_test: u16, mouse_msg: u16) -> isize {
    (((mouse_msg as usize) << 16) | (hit_test as usize)) as isize
}

/// Pure stale-HWND guard used by every deferred HUD positioning task: requires a non-zero
/// `expected_hwnd` matching the active `HUD_HWND` and a valid Win32 window (`IsWindow != 0`).
#[allow(dead_code)]
pub(crate) fn is_matching_active_hud_hwnd(
    expected_hwnd: usize,
    current_hwnd: usize,
    window_is_valid: bool,
) -> bool {
    expected_hwnd != 0 && expected_hwnd == current_hwnd && window_is_valid
}

/// Pure state machine modeling deferred initial positioning vs reveal requests.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HudInitialPositionGate {
    pub initial_positioned: bool,
    pub reveal_waiting: bool,
}

#[allow(dead_code)]
impl HudInitialPositionGate {
    /// Request reveal. Returns `true` iff initial positioning has already completed so reveal
    /// can be forwarded immediately.
    pub fn on_reveal_requested(&mut self) -> bool {
        if self.initial_positioned {
            true
        } else {
            self.reveal_waiting = true;
            false
        }
    }

    /// Record completion of deferred initial positioning. Returns `true` iff a reveal request
    /// arrived earlier and should now be flushed.
    pub fn on_initial_position_completed(&mut self) -> bool {
        self.initial_positioned = true;
        if self.reveal_waiting {
            self.reveal_waiting = false;
            true
        } else {
            false
        }
    }
}

/// Pure model of `DrawCoordinator`'s deduplicated deferred hidden-window queue.
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DeferredHiddenDrawQueue {
    pending: Vec<usize>,
}

#[allow(dead_code)]
impl DeferredHiddenDrawQueue {
    pub fn defer_if_hidden_registered(
        &mut self,
        hwnd: usize,
        is_registered: bool,
        is_visible: bool,
    ) {
        if hwnd != 0 && is_registered && !is_visible && !self.pending.contains(&hwnd) {
            self.pending.push(hwnd);
        }
    }

    pub fn drain_for_retry(&mut self) -> Vec<usize> {
        self.pending.drain(..).collect()
    }
}

/// Outcome of requesting or advancing a bounded-fallback transparent window reveal.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoundedRevealAction {
    None,
    ForceUpdate { arm_fallback_timer: bool },
    PostReveal { cancel_fallback_timer: bool },
}

/// Pure state machine modeling post-present HUD reveal synchronization:
/// ensures `ShowWindow(SW_SHOWNOACTIVATE)` is only scheduled after at least one transparent
/// `DirectXRenderer::present()` has completed (or after the bounded 250 ms fallback timer),
/// and never more than once per open.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HudPostPresentRevealState {
    pub has_presented: bool,
    pub reveal_requested: bool,
    pub revealed: bool,
    pub fallback_timer_armed: bool,
}

#[allow(dead_code)]
impl HudPostPresentRevealState {
    /// Record a completed transparent `Present()`. Returns `true` iff a deferred reveal should
    /// now be posted to the Win32 message loop.
    pub fn on_transparent_present(&mut self) -> bool {
        matches!(
            self.on_transparent_present_action(),
            BoundedRevealAction::PostReveal { .. }
        )
    }

    /// Record a completed transparent `Present()` and return whether to post reveal and/or
    /// cancel the armed fallback timer.
    pub fn on_transparent_present_action(&mut self) -> BoundedRevealAction {
        self.has_presented = true;
        if self.reveal_requested && !self.revealed {
            self.revealed = true;
            let cancel_fallback_timer = self.fallback_timer_armed;
            self.fallback_timer_armed = false;
            BoundedRevealAction::PostReveal {
                cancel_fallback_timer,
            }
        } else {
            BoundedRevealAction::None
        }
    }

    /// Record a reveal request. Returns `true` iff the first transparent `Present()` has already
    /// completed so a reveal message can be posted immediately.
    pub fn request_reveal(&mut self) -> bool {
        matches!(
            self.request_reveal_action(),
            BoundedRevealAction::PostReveal { .. }
        )
    }

    /// Idempotent reveal request while `!revealed`: posts `WM_GPUI_FORCE_UPDATE_WINDOW` when
    /// `has_presented` is false and arms the bounded 250 ms fallback timer at most once.
    pub fn request_reveal_action(&mut self) -> BoundedRevealAction {
        if self.revealed {
            return BoundedRevealAction::None;
        }
        self.reveal_requested = true;
        if self.has_presented {
            self.revealed = true;
            let cancel_fallback_timer = self.fallback_timer_armed;
            self.fallback_timer_armed = false;
            BoundedRevealAction::PostReveal {
                cancel_fallback_timer,
            }
        } else {
            let arm_fallback_timer = !self.fallback_timer_armed;
            if arm_fallback_timer {
                self.fallback_timer_armed = true;
            }
            BoundedRevealAction::ForceUpdate { arm_fallback_timer }
        }
    }

    /// Record a swap-chain resize (`IDXGISwapChain::ResizeBuffers`). While the HUD is still
    /// hidden (`!revealed`), clears `has_presented` so reveal gating waits for a post-resize
    /// transparent `Present()`. If reveal was already requested, posts a forced update and arms
    /// the 250 ms fallback timer if not already armed. Already-revealed windows ignore resize
    /// invalidation.
    pub fn on_resize_action(&mut self) -> BoundedRevealAction {
        if self.revealed {
            return BoundedRevealAction::None;
        }
        self.has_presented = false;
        if self.reveal_requested {
            let arm_fallback_timer = !self.fallback_timer_armed;
            if arm_fallback_timer {
                self.fallback_timer_armed = true;
            }
            BoundedRevealAction::ForceUpdate { arm_fallback_timer }
        } else {
            BoundedRevealAction::None
        }
    }

    /// Handle firing of the bounded 250 ms fallback timer. Posts `WM_GPUI_REVEAL_NO_ACTIVATE`
    /// once if the HUD is still unrevealed after repeated paint attempts.
    pub fn on_fallback_timer(&mut self) -> BoundedRevealAction {
        self.fallback_timer_armed = false;
        if self.reveal_requested && !self.revealed {
            self.revealed = true;
            BoundedRevealAction::PostReveal {
                cancel_fallback_timer: false,
            }
        } else {
            BoundedRevealAction::None
        }
    }
}

#[cfg(test)]
thread_local! {
    static TEST_LAST_HIT_TEST_REGIONS: std::cell::RefCell<Option<Vec<HudRegionRect>>> =
        const { std::cell::RefCell::new(None) };
    static TEST_ACTIVE_MONITOR_WORK_AREA: std::cell::RefCell<Option<(f32, f32, f32, f32)>> =
        const { std::cell::RefCell::new(None) };
    static TEST_LAST_REPOSITION: std::cell::RefCell<Option<(f32, f32, f32, f32)>> =
        const { std::cell::RefCell::new(None) };
    static TEST_MACOS_PERMISSIONS: std::cell::RefCell<Option<MacOsVoiceTypingPermissions>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn set_test_macos_permissions(perms: Option<MacOsVoiceTypingPermissions>) {
    TEST_MACOS_PERMISSIONS.with(|cell| {
        *cell.borrow_mut() = perms;
    });
}

#[cfg(test)]
pub(crate) fn take_test_hit_test_regions() -> Option<Vec<HudRegionRect>> {
    TEST_LAST_HIT_TEST_REGIONS.with(|cell| cell.borrow_mut().take())
}

#[cfg(test)]
pub(crate) fn set_test_active_monitor_work_area(area: Option<(f32, f32, f32, f32)>) {
    TEST_ACTIVE_MONITOR_WORK_AREA.with(|cell| {
        *cell.borrow_mut() = area;
    });
}

#[cfg(test)]
pub(crate) fn take_test_reposition() -> Option<(f32, f32, f32, f32)> {
    TEST_LAST_REPOSITION.with(|cell| cell.borrow_mut().take())
}

/// Update the stored logical pointer hit-test rectangles for the HUD window.
pub fn update_hud_hit_test_regions(rects: &[HudRegionRect]) {
    #[cfg(test)]
    TEST_LAST_HIT_TEST_REGIONS.with(|cell| {
        *cell.borrow_mut() = Some(rects.to_vec());
    });
    #[cfg(target_os = "windows")]
    win::update_hud_hit_test_regions_win32(rects);
    #[cfg(target_os = "macos")]
    macos::update_hud_hit_test_regions_macos(rects);
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let _ = rects;
}

/// Register a wakeup callback (backed by `HudAnimWakeup::wake`) so pointer entry detected by
/// the OS hook can immediately interrupt idle `_anim_task` sleeps.
pub fn register_hud_anim_wakeup(wakeup: Arc<dyn Fn() + Send + Sync>) {
    #[cfg(target_os = "windows")]
    win::register_hud_anim_wakeup_win32(wakeup);
    #[cfg(target_os = "macos")]
    macos::register_hud_anim_wakeup_macos(wakeup);
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let _ = wakeup;
}

/// Clear the stored HUD window handle and cached hit-test region state when closing the HUD window.
pub fn clear_hud_window() {
    #[cfg(target_os = "windows")]
    win::clear_hud_window_win32();
    #[cfg(target_os = "macos")]
    macos::clear_hud_window_macos();
}

/// Clear the stored HUD window handle only if it still matches `expected_hwnd` (used on view drop so
/// tearing down an older HUD cannot clobber a newly opened HUD).
pub fn clear_hud_window_if_matching(expected_hwnd: usize) {
    #[cfg(target_os = "windows")]
    win::clear_hud_window_if_matching_win32(expected_hwnd);
    #[cfg(target_os = "macos")]
    macos::clear_hud_window_if_matching_macos(expected_hwnd);
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let _ = expected_hwnd;
}

#[cfg(target_os = "windows")]
mod win {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, OnceLock, RwLock};
    use std::time::{Duration, Instant};

    use super::{
        AtomicHudScreenBounds, DICTATION_ACTIVE, HOOK_ENABLED, HOOK_PAUSED, HookState,
        HudClickThroughState, HudPointerHookAction, HudRegionRect, UIA_COMBO_BOX_CONTROL_TYPE_ID,
        UIA_EDIT_CONTROL_TYPE_ID, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_RMENU, VK_RSHIFT, VK_RWIN,
        compute_hud_screen_bounds, hud_pointer_hook_sync_action, hud_screen_bounds_contains_point,
        is_matching_active_hud_hwnd, logical_window_rect_to_physical, pack_mouse_lparam,
        pack_set_cursor_lparam, queue, shared_shortcuts, should_hud_be_click_through,
        should_hud_be_click_through_physical, should_hud_pointer_hook_be_installed,
        should_post_synthetic_mouse_sync, should_trigger_hud_pointer_entry,
        uia_props_indicate_editable, work_area_rect_to_logical,
    };

    type HHOOK = *mut c_void;
    type HINSTANCE = *mut c_void;
    type HMODULE = *mut c_void;
    type HWND = *mut c_void;
    type HMONITOR = *mut c_void;
    type HGLOBAL = *mut c_void;
    type LRESULT = isize;
    type WPARAM = usize;
    type LPARAM = isize;
    type BOOL = i32;
    type DWORD = u32;
    type WORD = u16;
    type UINT = u32;

    const WH_KEYBOARD_LL: i32 = 13;
    const WH_MOUSE_LL: i32 = 14;
    const WM_KEYDOWN: usize = 0x0100;
    const WM_KEYUP: usize = 0x0101;
    const WM_SYSKEYDOWN: usize = 0x0104;
    const WM_SYSKEYUP: usize = 0x0105;
    const WM_QUIT: u32 = 0x0012;
    const WM_SETCURSOR: UINT = 0x0020;
    const WM_MOUSEMOVE: UINT = 0x0200;
    const WM_USER: UINT = 0x0400;
    const WM_APP: UINT = 0x8000;
    const WM_HUD_POINTER_HOOK_SYNC: UINT = WM_APP + 1;
    const PM_NOREMOVE: UINT = 0x0000;
    const HTCLIENT: u16 = 1;
    const LLKHF_INJECTED: u32 = 0x0000_0010;

    const CF_UNICODETEXT: UINT = 13;
    const GMEM_MOVEABLE: UINT = 0x0002;
    const INPUT_KEYBOARD: DWORD = 1;
    const KEYEVENTF_KEYUP: DWORD = 0x0002;
    const MONITOR_DEFAULTTONEAREST: DWORD = 2;
    const MDT_EFFECTIVE_DPI: UINT = 0;

    const GWL_EXSTYLE: i32 = -20;
    const WS_EX_TOPMOST: isize = 0x0000_0008;
    const WS_EX_TRANSPARENT: isize = 0x0000_0020;
    const WS_EX_TOOLWINDOW: isize = 0x0000_0080;
    const WS_EX_LAYERED: isize = 0x0008_0000;
    const WS_EX_NOACTIVATE: isize = 0x0800_0000;
    const HWND_TOPMOST: HWND = (-1isize) as HWND;
    const SWP_NOACTIVATE: UINT = 0x0010;
    const SWP_FRAMECHANGED: UINT = 0x0020;

    const DWMWA_NCRENDERING_POLICY: DWORD = 2;
    const DWMNCRP_DISABLED: u32 = 1;
    const DWMWA_WINDOW_CORNER_PREFERENCE: DWORD = 33;
    const DWMWCP_DONOTROUND: u32 = 1;
    const DWMWA_BORDER_COLOR: DWORD = 34;
    const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;
    const WCA_ACCENT_POLICY: u32 = 0x13;
    const ACCENT_ENABLE_TRANSPARENTGRADIENT: u32 = 2;

    const VK_CONTROL: u16 = 0x11;
    const VK_V: u16 = 0x56;

    #[repr(C)]
    struct GUITHREADINFO {
        cb_size: DWORD,
        flags: DWORD,
        hwnd_active: HWND,
        hwnd_focus: HWND,
        hwnd_capture: HWND,
        hwnd_menu_owner: HWND,
        hwnd_move_size: HWND,
        hwnd_caret: HWND,
        rc_caret: RECT,
    }

    const GUI_CARETBLINKING: DWORD = 0x0000_0001;

    #[repr(C)]
    struct KBDLLHOOKSTRUCT {
        vk_code: DWORD,
        scan_code: DWORD,
        flags: DWORD,
        time: DWORD,
        extra_info: usize,
    }

    #[repr(C)]
    struct MSLLHOOKSTRUCT {
        pt: POINT,
        mouse_data: DWORD,
        flags: DWORD,
        time: DWORD,
        extra_info: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct POINT {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RECT {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct MONITORINFO {
        cb_size: DWORD,
        rc_monitor: RECT,
        rc_work: RECT,
        dw_flags: DWORD,
    }

    #[repr(C)]
    struct MSG {
        hwnd: HWND,
        message: UINT,
        w_param: WPARAM,
        l_param: LPARAM,
        time: DWORD,
        pt: POINT,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct KEYBDINPUT {
        w_vk: WORD,
        w_scan: WORD,
        dw_flags: DWORD,
        time: DWORD,
        dw_extra_info: usize,
    }

    #[repr(C)]
    #[derive(Copy)]
    union INPUT_UNION {
        ki: KEYBDINPUT,
        _pad: [u8; 32],
    }

    impl Clone for INPUT_UNION {
        fn clone(&self) -> Self {
            *self
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct INPUT {
        r#type: DWORD,
        u: INPUT_UNION,
    }

    #[repr(C)]
    struct AccentPolicy {
        accent_state: u32,
        accent_flags: u32,
        gradient_color: u32,
        animation_id: u32,
    }

    #[repr(C)]
    struct WINDOWCOMPOSITIONATTRIBDATA {
        attrib: u32,
        pv_data: *mut c_void,
        cb_data: usize,
    }

    type HookProc = unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetWindowsHookExW(
            id_hook: i32,
            lpfn: HookProc,
            hmod: HINSTANCE,
            dw_thread_id: DWORD,
        ) -> HHOOK;
        fn UnhookWindowsHookEx(hhk: HHOOK) -> BOOL;
        fn CallNextHookEx(hhk: HHOOK, n_code: i32, w_param: WPARAM, l_param: LPARAM) -> LRESULT;
        fn GetMessageW(
            lp_msg: *mut MSG,
            hwnd: HWND,
            w_msg_filter_min: UINT,
            w_msg_filter_max: UINT,
        ) -> BOOL;
        fn PeekMessageW(
            lp_msg: *mut MSG,
            hwnd: HWND,
            w_msg_filter_min: UINT,
            w_msg_filter_max: UINT,
            w_remove_msg: UINT,
        ) -> BOOL;
        fn PostMessageW(hwnd: HWND, msg: UINT, w_param: WPARAM, l_param: LPARAM) -> BOOL;
        fn PostThreadMessageW(
            id_thread: DWORD,
            msg: UINT,
            w_param: WPARAM,
            l_param: LPARAM,
        ) -> BOOL;
        fn SendInput(c_inputs: UINT, p_inputs: *const INPUT, cb_size: i32) -> UINT;
        fn GetAsyncKeyState(v_key: i32) -> i16;
        fn OpenClipboard(hwnd_new_owner: HWND) -> BOOL;
        fn CloseClipboard() -> BOOL;
        fn EmptyClipboard() -> BOOL;
        fn SetClipboardData(u_format: UINT, h_mem: HGLOBAL) -> HGLOBAL;
        fn GetCursorPos(lp_point: *mut POINT) -> BOOL;
        fn ClientToScreen(hwnd: HWND, lp_point: *mut POINT) -> BOOL;
        fn ScreenToClient(hwnd: HWND, lp_point: *mut POINT) -> BOOL;
        fn MonitorFromPoint(pt: POINT, dw_flags: DWORD) -> HMONITOR;
        fn GetMonitorInfoW(h_monitor: HMONITOR, lpmi: *mut MONITORINFO) -> BOOL;
        fn GetDpiForSystem() -> UINT;
        fn GetDpiForWindow(hwnd: HWND) -> UINT;
        fn IsWindow(hwnd: HWND) -> BOOL;
        fn GetForegroundWindow() -> HWND;
        fn GetWindowThreadProcessId(hwnd: HWND, lpdw_process_id: *mut DWORD) -> DWORD;
        fn GetGUIThreadInfo(id_thread: DWORD, pgui: *mut GUITHREADINFO) -> BOOL;
        fn GetClassNameW(hwnd: HWND, lp_class_name: *mut u16, n_max_count: i32) -> i32;
        fn GetWindowLongPtrW(hwnd: HWND, n_index: i32) -> isize;
        fn SetWindowLongPtrW(hwnd: HWND, n_index: i32, dw_new_long: isize) -> isize;
        fn SetWindowPos(
            hwnd: HWND,
            hwnd_insert_after: HWND,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            u_flags: UINT,
        ) -> BOOL;
    }

    #[link(name = "shcore")]
    unsafe extern "system" {
        fn GetDpiForMonitor(
            hmonitor: HMONITOR,
            dpi_type: UINT,
            dpi_x: *mut UINT,
            dpi_y: *mut UINT,
        ) -> i32;
    }

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: HWND,
            dw_attribute: DWORD,
            pv_attribute: *const c_void,
            cb_attribute: DWORD,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> DWORD;
        fn GetCurrentProcessId() -> DWORD;
        fn GetModuleHandleA(lp_module_name: *const i8) -> HMODULE;
        fn GetProcAddress(h_module: HMODULE, lp_proc_name: *const i8) -> *const c_void;
        fn GlobalAlloc(u_flags: UINT, dw_bytes: usize) -> HGLOBAL;
        fn GlobalLock(h_mem: HGLOBAL) -> *mut c_void;
        fn GlobalUnlock(h_mem: HGLOBAL) -> BOOL;
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: DWORD) -> i32;
        fn CoUninitialize();
        fn CoCreateInstance(
            rclsid: *const GUID,
            p_unk_outer: *mut c_void,
            dw_cls_context: DWORD,
            riid: *const GUID,
            ppv: *mut *mut c_void,
        ) -> i32;
    }

    #[link(name = "oleaut32")]
    unsafe extern "system" {
        fn VariantClear(pvarg: *mut VARIANT) -> i32;
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct GUID {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct VARIANT {
        vt: u16,
        reserved1: u16,
        reserved2: u16,
        reserved3: u16,
        data: [u8; 16],
    }

    const COINIT_APARTMENTTHREADED: DWORD = 0x2;
    const CLSCTX_INPROC_SERVER: DWORD = 0x1;
    const VT_I4: u16 = 3;
    const VT_BOOL: u16 = 11;

    const UIA_CONTROL_TYPE_PROPERTY_ID: i32 = 30003;
    const UIA_IS_VALUE_PATTERN_AVAILABLE_PROPERTY_ID: i32 = 30043;
    const UIA_VALUE_IS_READ_ONLY_PROPERTY_ID: i32 = 30046;
    const UIA_IS_TEXT_EDIT_PATTERN_AVAILABLE_PROPERTY_ID: i32 = 30119;

    // CLSID_CUIAutomation {FF48DBA4-60EF-4201-AA87-54103EEF594E}
    const CLSID_CUI_AUTOMATION: GUID = GUID {
        data1: 0xFF48_DBA4,
        data2: 0x60EF,
        data3: 0x4201,
        data4: [0xAA, 0x87, 0x54, 0x10, 0x3E, 0xEF, 0x59, 0x4E],
    };
    // IID_IUIAutomation {30CBE57D-D9D0-452A-AB13-7AC5AC4825EE}
    const IID_IUI_AUTOMATION: GUID = GUID {
        data1: 0x30CB_E57D,
        data2: 0xD9D0,
        data3: 0x452A,
        data4: [0xAB, 0x13, 0x7A, 0xC5, 0xAC, 0x48, 0x25, 0xEE],
    };

    static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);
    static HOOK_STARTED: OnceLock<()> = OnceLock::new();
    static HOOK_STATE: OnceLock<Mutex<HookState>> = OnceLock::new();

    fn hook_state() -> &'static Mutex<HookState> {
        HOOK_STATE.get_or_init(|| Mutex::new(HookState::default()))
    }

    pub fn start_hook_thread() {
        HOOK_STARTED.get_or_init(|| {
            let _ = std::thread::Builder::new()
                .name("komma-vt-hook".into())
                .spawn(|| unsafe {
                    let mut msg: MSG = std::mem::zeroed();
                    // Force-create the thread message queue before publishing HOOK_THREAD_ID so
                    // PostThreadMessageW never races with initial queue creation.
                    PeekMessageW(&mut msg, null_mut(), WM_USER, WM_USER, PM_NOREMOVE);
                    HOOK_THREAD_ID.store(GetCurrentThreadId(), Ordering::Release);

                    let kb_hook = SetWindowsHookExW(WH_KEYBOARD_LL, ll_keyboard_proc, null_mut(), 0);
                    if kb_hook.is_null() {
                        eprintln!("[komma::vt] failed to install WH_KEYBOARD_LL hook");
                    }

                    let mut mouse_hook: HHOOK = null_mut();
                    // Sync once in case the HUD opened before this thread published its TID.
                    sync_hud_mouse_hook_on_hook_thread(&mut mouse_hook);

                    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                        if msg.message == WM_HUD_POINTER_HOOK_SYNC {
                            sync_hud_mouse_hook_on_hook_thread(&mut mouse_hook);
                        }
                    }

                    if !mouse_hook.is_null() {
                        UnhookWindowsHookEx(mouse_hook);
                    }
                    if !kb_hook.is_null() {
                        UnhookWindowsHookEx(kb_hook);
                    }
                    HOOK_THREAD_ID.store(0, Ordering::Release);
                });
        });
    }

    pub fn stop_hook_thread() {
        let tid = HOOK_THREAD_ID.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                PostThreadMessageW(tid, WM_QUIT, 0, 0);
            }
        }
    }

    unsafe fn sync_hud_mouse_hook_on_hook_thread(mouse_hook: &mut HHOOK) {
        let wanted = should_hud_pointer_hook_be_installed(
            HUD_HWND.load(Ordering::Acquire),
            HUD_CLOSING.load(Ordering::Acquire),
            hud_click_through_state_from_u8(HUD_CLICK_THROUGH_STATE.load(Ordering::Acquire)),
        );
        match hud_pointer_hook_sync_action(!mouse_hook.is_null(), wanted) {
            HudPointerHookAction::Install => {
                let hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, ll_mouse_proc, null_mut(), 0) };
                if hook.is_null() {
                    // Fall back cleanly to the existing _anim_task sync path without blocking HUD rendering.
                    eprintln!(
                        "[komma::vt] failed to install WH_MOUSE_LL hook; falling back to HUD tick sync"
                    );
                } else {
                    *mouse_hook = hook;
                }
            }
            HudPointerHookAction::Unhook => {
                unsafe {
                    UnhookWindowsHookEx(*mouse_hook);
                }
                *mouse_hook = null_mut();
            }
            HudPointerHookAction::None => {}
        }
    }

    /// Strictly non-blocking HUD-scoped `WH_MOUSE_LL` callback: tests `MSLLHOOKSTRUCT.pt`
    /// against active rounded hit-test rects using `try_read()`, wakes `_anim_task`, and posts
    /// `WM_GPUI_TRANSPARENT_POINTER_ENTER` to the HUD `HWND` via `PostMessageW`.
    unsafe extern "system" fn ll_mouse_proc(
        n_code: i32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        if n_code < 0 || w_param != WM_MOUSEMOVE as WPARAM {
            return unsafe { CallNextHookEx(null_mut(), n_code, w_param, l_param) };
        }

        let hwnd_raw = HUD_HWND.load(Ordering::Acquire);
        let closing = HUD_CLOSING.load(Ordering::Acquire);
        let state = hud_click_through_state_from_u8(HUD_CLICK_THROUGH_STATE.load(Ordering::Acquire));
        let entry_pending = HUD_POINTER_ENTRY_PENDING.load(Ordering::Acquire);
        if !should_hud_pointer_hook_be_installed(hwnd_raw, closing, state) || entry_pending {
            return unsafe { CallNextHookEx(null_mut(), n_code, w_param, l_param) };
        }

        let ms = unsafe { &*(l_param as *const MSLLHOOKSTRUCT) };
        let cached_bounds = HUD_SCREEN_BOUNDS.load();
        if let Some(bounds) = cached_bounds {
            if !hud_screen_bounds_contains_point(bounds, ms.pt.x, ms.pt.y) {
                return unsafe { CallNextHookEx(null_mut(), n_code, w_param, l_param) };
            }
        }

        let hwnd = hwnd_raw as HWND;
        let mut pt = ms.pt;
        if unsafe { ScreenToClient(hwnd, &mut pt) } == 0 {
            return unsafe { CallNextHookEx(null_mut(), n_code, w_param, l_param) };
        }
        let dpi = cached_bounds
            .map(|b| b.dpi)
            .unwrap_or_else(|| unsafe { hud_window_dpi(hwnd) });

        let hit = match hud_hit_test_rects().try_read() {
            Ok(rects) => should_trigger_hud_pointer_entry(
                hwnd_raw,
                closing,
                state,
                entry_pending,
                &rects,
                pt.x,
                pt.y,
                dpi,
            ),
            Err(_) => false,
        };

        if hit && !HUD_POINTER_ENTRY_PENDING.swap(true, Ordering::AcqRel) {
            wake_hud_anim_loop_win32();
            unsafe {
                PostMessageW(
                    hwnd,
                    gpui_windows::WM_GPUI_TRANSPARENT_POINTER_ENTER,
                    0,
                    0,
                );
            }
        }

        unsafe { CallNextHookEx(null_mut(), n_code, w_param, l_param) }
    }

    unsafe extern "system" fn ll_keyboard_proc(
        n_code: i32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        if n_code < 0 || !HOOK_ENABLED.load(Ordering::Acquire) || HOOK_PAUSED.load(Ordering::Acquire)
        {
            return unsafe { CallNextHookEx(null_mut(), n_code, w_param, l_param) };
        }

        let kb = unsafe { &*(l_param as *const KBDLLHOOKSTRUCT) };
        if (kb.flags & LLKHF_INJECTED) != 0 {
            return unsafe { CallNextHookEx(null_mut(), n_code, w_param, l_param) };
        }

        let is_down = w_param == WM_KEYDOWN || w_param == WM_SYSKEYDOWN;
        let is_up = w_param == WM_KEYUP || w_param == WM_SYSKEYUP;
        if !is_down && !is_up {
            return unsafe { CallNextHookEx(null_mut(), n_code, w_param, l_param) };
        }

        let vk = kb.vk_code;
        let mut swallow = false;

        if is_down {
            let shortcuts = match shared_shortcuts().try_lock() {
                Ok(g) => Arc::clone(&*g),
                Err(_) => return unsafe { CallNextHookEx(null_mut(), n_code, w_param, l_param) },
            };
            if let Ok(mut st) = hook_state().try_lock() {
                let (should_swallow, ev) = st.handle_key_down(
                    vk,
                    Instant::now(),
                    DICTATION_ACTIVE.load(Ordering::Acquire),
                    &shortcuts,
                );
                swallow = should_swallow;
                if let Some(ev) = ev {
                    queue().push(ev);
                }
            }
        } else if is_up {
            // Skip `shared_shortcuts()` completely on keyup.
            if let Ok(mut st) = hook_state().try_lock() {
                if let Some(ev) = st.handle_key_up(vk, Instant::now()) {
                    queue().push(ev);
                }
            }
        }

        if swallow {
            1
        } else {
            unsafe { CallNextHookEx(null_mut(), n_code, w_param, l_param) }
        }
    }

    pub fn set_clipboard_text_win32(text: &str) -> bool {
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = wide.len() * std::mem::size_of::<u16>();
        unsafe {
            // Retry briefly in case another app has the clipboard open for a few ms.
            let mut opened = false;
            for _ in 0..8 {
                if OpenClipboard(null_mut()) != 0 {
                    opened = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(8));
            }
            if !opened {
                return false;
            }
            EmptyClipboard();
            let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if hmem.is_null() {
                CloseClipboard();
                return false;
            }
            let ptr = GlobalLock(hmem) as *mut u16;
            if ptr.is_null() {
                CloseClipboard();
                return false;
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            GlobalUnlock(hmem);
            let ok = !SetClipboardData(CF_UNICODETEXT, hmem).is_null();
            CloseClipboard();
            ok
        }
    }

    fn key_input(vk: u16, up: bool) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            u: INPUT_UNION {
                ki: KEYBDINPUT {
                    w_vk: vk,
                    w_scan: 0,
                    dw_flags: if up { KEYEVENTF_KEYUP } else { 0 },
                    time: 0,
                    dw_extra_info: 0,
                },
            },
        }
    }

    pub fn copy_and_paste_win32(text: &str) {
        if !set_clipboard_text_win32(text) {
            return;
        }
        // Small settle delay so clipboard and any just-released shortcut modifiers finish.
        std::thread::sleep(Duration::from_millis(25));

        unsafe {
            // Release any modifier keys that Windows might still consider held from the hotkey
            // so Ctrl+V isn't misread as Ctrl+Shift+Alt+V.
            let mut inputs: Vec<INPUT> = Vec::with_capacity(10);
            for &mod_vk in &[
                VK_LSHIFT as u16,
                VK_RSHIFT as u16,
                VK_LMENU as u16,
                VK_RMENU as u16,
                VK_LWIN as u16,
                VK_RWIN as u16,
            ] {
                if (GetAsyncKeyState(mod_vk as i32) as u16 & 0x8000) != 0 {
                    inputs.push(key_input(mod_vk, true));
                }
            }
            inputs.push(key_input(VK_CONTROL, false));
            inputs.push(key_input(VK_V, false));
            inputs.push(key_input(VK_V, true));
            inputs.push(key_input(VK_CONTROL, true));
            SendInput(
                inputs.len() as UINT,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            );
        }
    }

    fn is_text_input_class(class_name: &str) -> bool {
        matches!(
            class_name,
            "Edit"
                | "RichEdit"
                | "RichEdit20W"
                | "RichEdit20A"
                | "RICHEDIT50W"
                | "RichEditD2DPT"
                | "Scintilla"
                | "ConsoleWindowClass"
                | "CASCADIA_HOSTING_WINDOW_CLASS"
                | "Windows.UI.Input.InputSite.WindowClass"
        ) || class_name.contains("TextBox")
            || class_name.contains("RichEdit")
    }

    unsafe fn com_release(obj: *mut c_void) {
        if obj.is_null() {
            return;
        }
        let vtbl = unsafe { *(obj as *const *const *const c_void) };
        let release: unsafe extern "system" fn(*mut c_void) -> u32 =
            unsafe { std::mem::transmute(*vtbl.add(2)) };
        unsafe {
            release(obj);
        }
    }

    unsafe fn uia_read_prop_i32(
        elem: *mut c_void,
        vtable_index: usize,
        prop_id: i32,
    ) -> Option<i32> {
        let vtbl = unsafe { *(elem as *const *const *const c_void) };
        let get_prop: unsafe extern "system" fn(*mut c_void, i32, *mut VARIANT) -> i32 =
            unsafe { std::mem::transmute(*vtbl.add(vtable_index)) };
        let mut var: VARIANT = unsafe { std::mem::zeroed() };
        let hr = unsafe { get_prop(elem, prop_id, &mut var) };
        if hr < 0 {
            return None;
        }
        let out = if var.vt == VT_I4 {
            Some(i32::from_ne_bytes([
                var.data[0],
                var.data[1],
                var.data[2],
                var.data[3],
            ]))
        } else {
            None
        };
        unsafe {
            VariantClear(&mut var);
        }
        out
    }

    unsafe fn uia_read_prop_bool(
        elem: *mut c_void,
        vtable_index: usize,
        prop_id: i32,
    ) -> Option<bool> {
        let vtbl = unsafe { *(elem as *const *const *const c_void) };
        let get_prop: unsafe extern "system" fn(*mut c_void, i32, *mut VARIANT) -> i32 =
            unsafe { std::mem::transmute(*vtbl.add(vtable_index)) };
        let mut var: VARIANT = unsafe { std::mem::zeroed() };
        let hr = unsafe { get_prop(elem, prop_id, &mut var) };
        if hr < 0 {
            return None;
        }
        let out = if var.vt == VT_BOOL {
            let v = i16::from_ne_bytes([var.data[0], var.data[1]]);
            Some(v != 0)
        } else {
            None
        };
        unsafe {
            VariantClear(&mut var);
        }
        out
    }

    // IUIAutomationElement::GetCurrentPropertyValue is vtable index 10.
    const UIA_ELEM_GET_CURRENT_PROP_VTBL: usize = 10;
    // IUIAutomationElement::GetCachedPropertyValue is vtable index 12.
    const UIA_ELEM_GET_CACHED_PROP_VTBL: usize = 12;

    struct ThreadLocalUia {
        com_initialized: bool,
        uia: *mut c_void,
        cache_request: *mut c_void,
    }

    impl ThreadLocalUia {
        fn new() -> Self {
            unsafe {
                let hr_com = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED);
                let com_initialized = hr_com >= 0;
                let mut uia: *mut c_void = null_mut();
                let hr = CoCreateInstance(
                    &CLSID_CUI_AUTOMATION,
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_IUI_AUTOMATION,
                    &mut uia,
                );
                if hr < 0 || uia.is_null() {
                    return Self {
                        com_initialized,
                        uia: null_mut(),
                        cache_request: null_mut(),
                    };
                }

                let cache_request = Self::build_cache_request(uia);
                Self {
                    com_initialized,
                    uia,
                    cache_request,
                }
            }
        }

        unsafe fn build_cache_request(uia: *mut c_void) -> *mut c_void {
            let vtbl = unsafe { *(uia as *const *const *const c_void) };
            // IUIAutomation::CreateCacheRequest is vtable index 20.
            let create_req: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                unsafe { std::mem::transmute(*vtbl.add(20)) };
            let mut req: *mut c_void = null_mut();
            let hr = unsafe { create_req(uia, &mut req) };
            if hr < 0 || req.is_null() {
                return null_mut();
            }

            let req_vtbl = unsafe { *(req as *const *const *const c_void) };
            // IUIAutomationCacheRequest::AddProperty is vtable index 3.
            let add_prop: unsafe extern "system" fn(*mut c_void, i32) -> i32 =
                unsafe { std::mem::transmute(*req_vtbl.add(3)) };
            for prop_id in [
                UIA_IS_TEXT_EDIT_PATTERN_AVAILABLE_PROPERTY_ID,
                UIA_CONTROL_TYPE_PROPERTY_ID,
                UIA_IS_VALUE_PATTERN_AVAILABLE_PROPERTY_ID,
                UIA_VALUE_IS_READ_ONLY_PROPERTY_ID,
            ] {
                if unsafe { add_prop(req, prop_id) } < 0 {
                    unsafe { com_release(req) };
                    return null_mut();
                }
            }
            req
        }

        fn query_focused_editable(&mut self) -> Option<bool> {
            if self.uia.is_null() {
                return None;
            }
            unsafe {
                let vtbl = *(self.uia as *const *const *const c_void);

                // Fast path: single cross-process UIA IPC via GetFocusedElementBuildCache.
                if !self.cache_request.is_null() {
                    // IUIAutomation::GetFocusedElementBuildCache is vtable index 12.
                    let get_focused_cached: unsafe extern "system" fn(
                        *mut c_void,
                        *mut c_void,
                        *mut *mut c_void,
                    ) -> i32 = std::mem::transmute(*vtbl.add(12));
                    let mut elem: *mut c_void = null_mut();
                    let hr = get_focused_cached(self.uia, self.cache_request, &mut elem);
                    if hr >= 0 && !elem.is_null() {
                        let has_text_edit = uia_read_prop_bool(
                            elem,
                            UIA_ELEM_GET_CACHED_PROP_VTBL,
                            UIA_IS_TEXT_EDIT_PATTERN_AVAILABLE_PROPERTY_ID,
                        )
                        .unwrap_or(false);
                        let ctrl_type = uia_read_prop_i32(
                            elem,
                            UIA_ELEM_GET_CACHED_PROP_VTBL,
                            UIA_CONTROL_TYPE_PROPERTY_ID,
                        );
                        let has_value = uia_read_prop_bool(
                            elem,
                            UIA_ELEM_GET_CACHED_PROP_VTBL,
                            UIA_IS_VALUE_PATTERN_AVAILABLE_PROPERTY_ID,
                        )
                        .unwrap_or(false);
                        let is_read_only = uia_read_prop_bool(
                            elem,
                            UIA_ELEM_GET_CACHED_PROP_VTBL,
                            UIA_VALUE_IS_READ_ONLY_PROPERTY_ID,
                        )
                        .unwrap_or(false);
                        com_release(elem);
                        return Some(uia_props_indicate_editable(
                            ctrl_type,
                            has_text_edit,
                            has_value,
                            is_read_only,
                        ));
                    }
                }

                // Fallback: GetFocusedElement + short-circuiting GetCurrentPropertyValue
                // starting with UIA_IS_TEXT_EDIT_PATTERN_AVAILABLE_PROPERTY_ID.
                // IUIAutomation::GetFocusedElement is vtable index 8.
                let get_focused: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                    std::mem::transmute(*vtbl.add(8));
                let mut elem: *mut c_void = null_mut();
                let hr = get_focused(self.uia, &mut elem);
                if hr < 0 || elem.is_null() {
                    return None;
                }

                let has_text_edit = uia_read_prop_bool(
                    elem,
                    UIA_ELEM_GET_CURRENT_PROP_VTBL,
                    UIA_IS_TEXT_EDIT_PATTERN_AVAILABLE_PROPERTY_ID,
                )
                .unwrap_or(false);
                if has_text_edit {
                    com_release(elem);
                    return Some(true);
                }

                let ctrl_type = uia_read_prop_i32(
                    elem,
                    UIA_ELEM_GET_CURRENT_PROP_VTBL,
                    UIA_CONTROL_TYPE_PROPERTY_ID,
                );
                let is_edit_ctrl = matches!(
                    ctrl_type,
                    Some(UIA_EDIT_CONTROL_TYPE_ID | UIA_COMBO_BOX_CONTROL_TYPE_ID)
                );
                let has_value = if is_edit_ctrl {
                    false
                } else {
                    uia_read_prop_bool(
                        elem,
                        UIA_ELEM_GET_CURRENT_PROP_VTBL,
                        UIA_IS_VALUE_PATTERN_AVAILABLE_PROPERTY_ID,
                    )
                    .unwrap_or(false)
                };
                if !is_edit_ctrl && !has_value {
                    com_release(elem);
                    return Some(false);
                }

                let is_read_only = uia_read_prop_bool(
                    elem,
                    UIA_ELEM_GET_CURRENT_PROP_VTBL,
                    UIA_VALUE_IS_READ_ONLY_PROPERTY_ID,
                )
                .unwrap_or(false);
                com_release(elem);
                Some(uia_props_indicate_editable(
                    ctrl_type,
                    false,
                    has_value,
                    is_read_only,
                ))
            }
        }
    }

    impl Drop for ThreadLocalUia {
        fn drop(&mut self) {
            unsafe {
                com_release(self.cache_request);
                com_release(self.uia);
                if self.com_initialized {
                    CoUninitialize();
                }
            }
        }
    }

    thread_local! {
        static THREAD_LOCAL_UIA: RefCell<Option<ThreadLocalUia>> = const { RefCell::new(None) };
    }

    /// Query Windows UI Automation for whether the currently focused element in any
    /// app (Chrome, Electron, VS Code, Discord, Notepad, Office, etc.) is an editable text input.
    /// Reuses a thread-local `IUIAutomation` + `IUIAutomationCacheRequest` for single-IPC queries.
    fn uia_focused_element_is_editable() -> Option<bool> {
        THREAD_LOCAL_UIA.with(|cell| {
            let mut slot = cell.borrow_mut();
            let cached = slot.get_or_insert_with(ThreadLocalUia::new);
            cached.query_focused_editable()
        })
    }

    pub fn foreground_focus_state_win32() -> super::ForegroundFocusState {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() {
                return super::ForegroundFocusState::ExternalNonInput;
            }
            let mut fg_pid: DWORD = 0;
            let fg_tid = GetWindowThreadProcessId(fg, &mut fg_pid);
            if fg_pid == GetCurrentProcessId() {
                return super::ForegroundFocusState::SelfApp;
            }

            // 1. Fast Win32 caret & terminal class check
            let mut gui: GUITHREADINFO = std::mem::zeroed();
            gui.cb_size = std::mem::size_of::<GUITHREADINFO>() as DWORD;
            if GetGUIThreadInfo(fg_tid, &mut gui) != 0 {
                let has_caret = !gui.hwnd_caret.is_null()
                    || (gui.flags & GUI_CARETBLINKING) != 0
                    || (gui.rc_caret.right > gui.rc_caret.left)
                    || (gui.rc_caret.bottom > gui.rc_caret.top);
                if has_caret {
                    return super::ForegroundFocusState::ExternalTextInput;
                }

                let target_hwnd = if !gui.hwnd_focus.is_null() {
                    gui.hwnd_focus
                } else {
                    fg
                };
                let mut buf = [0u16; 128];
                let len = GetClassNameW(target_hwnd, buf.as_mut_ptr(), buf.len() as i32);
                if len > 0 {
                    let class_name = String::from_utf16_lossy(&buf[..len as usize]);
                    if is_text_input_class(&class_name) {
                        return super::ForegroundFocusState::ExternalTextInput;
                    }
                }
            }

            // 2. Windows UI Automation check (covers Chrome, Edge, Electron, Discord, VS Code,
            //    Antigravity, Slack, Notion, WinUI 3, etc. that render custom carets)
            if uia_focused_element_is_editable() == Some(true) {
                return super::ForegroundFocusState::ExternalTextInput;
            }

            super::ForegroundFocusState::ExternalNonInput
        }
    }

    unsafe fn monitor_dpi_win32(mon: HMONITOR) -> f32 {
        if !mon.is_null() {
            let mut dpi_x: UINT = 0;
            let mut dpi_y: UINT = 0;
            let hr = unsafe { GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
            if hr >= 0 && dpi_x >= 96 {
                return dpi_x as f32;
            }
        }
        unsafe { GetDpiForSystem() }.max(96) as f32
    }

    unsafe fn active_monitor_dpi_win32() -> Option<f32> {
        let mut pt = POINT { x: 0, y: 0 };
        if unsafe { GetCursorPos(&mut pt) } == 0 {
            return None;
        }
        let mon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
        if mon.is_null() {
            return None;
        }
        Some(unsafe { monitor_dpi_win32(mon) })
    }

    pub fn active_monitor_work_area_win32() -> Option<(f32, f32, f32, f32)> {
        unsafe {
            let mut pt = POINT { x: 0, y: 0 };
            if GetCursorPos(&mut pt) == 0 {
                return None;
            }
            let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            if mon.is_null() {
                return None;
            }
            let mut info = MONITORINFO {
                cb_size: std::mem::size_of::<MONITORINFO>() as DWORD,
                rc_monitor: RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
                rc_work: RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
                dw_flags: 0,
            };
            if GetMonitorInfoW(mon, &mut info) == 0 {
                return None;
            }
            let dpi = monitor_dpi_win32(mon);
            Some(work_area_rect_to_logical(
                info.rc_work.left,
                info.rc_work.top,
                info.rc_work.right,
                info.rc_work.bottom,
                dpi,
            ))
        }
    }

    static HUD_HWND: AtomicUsize = AtomicUsize::new(0);
    const CLICK_THROUGH_UNKNOWN: u8 = 0;
    const CLICK_THROUGH_INTERACTIVE: u8 = 1;
    const CLICK_THROUGH_TRANSPARENT: u8 = 2;
    static HUD_CLICK_THROUGH_STATE: AtomicU8 = AtomicU8::new(CLICK_THROUGH_UNKNOWN);
    static HUD_CLOSING: AtomicBool = AtomicBool::new(false);
    static HUD_INITIAL_POSITIONED: AtomicBool = AtomicBool::new(false);
    static HUD_REVEAL_WAITING_FOR_POSITION: AtomicBool = AtomicBool::new(false);
    static HUD_POINTER_ENTRY_PENDING: AtomicBool = AtomicBool::new(false);
    static HUD_MOUSE_HOOK_WANTED_LAST: AtomicBool = AtomicBool::new(false);
    static HUD_SCREEN_BOUNDS: AtomicHudScreenBounds = AtomicHudScreenBounds::new();
    static HUD_HIT_TEST_RECTS: OnceLock<RwLock<Vec<HudRegionRect>>> = OnceLock::new();
    static HUD_ANIM_WAKEUP: OnceLock<RwLock<Option<Arc<dyn Fn() + Send + Sync>>>> = OnceLock::new();

    fn hud_click_through_state_from_u8(raw: u8) -> HudClickThroughState {
        match raw {
            CLICK_THROUGH_INTERACTIVE => HudClickThroughState::Interactive,
            CLICK_THROUGH_TRANSPARENT => HudClickThroughState::Transparent,
            _ => HudClickThroughState::Unknown,
        }
    }

    fn hud_hit_test_rects() -> &'static RwLock<Vec<HudRegionRect>> {
        HUD_HIT_TEST_RECTS.get_or_init(|| RwLock::new(Vec::new()))
    }

    fn hud_anim_wakeup_slot() -> &'static RwLock<Option<Arc<dyn Fn() + Send + Sync>>> {
        HUD_ANIM_WAKEUP.get_or_init(|| RwLock::new(None))
    }

    pub fn register_hud_anim_wakeup_win32(wakeup: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut guard) = hud_anim_wakeup_slot().write() {
            *guard = Some(wakeup);
        }
    }

    fn wake_hud_anim_loop_win32() {
        let cb = hud_anim_wakeup_slot()
            .try_read()
            .ok()
            .and_then(|guard| guard.as_ref().map(Arc::clone));
        if let Some(cb) = cb {
            cb();
        }
    }

    fn sync_hud_pointer_hook_win32() {
        let wanted = should_hud_pointer_hook_be_installed(
            HUD_HWND.load(Ordering::Acquire),
            HUD_CLOSING.load(Ordering::Acquire),
            hud_click_through_state_from_u8(HUD_CLICK_THROUGH_STATE.load(Ordering::Acquire)),
        );
        let prev_wanted = HUD_MOUSE_HOOK_WANTED_LAST.swap(wanted, Ordering::AcqRel);
        if wanted != prev_wanted {
            let tid = HOOK_THREAD_ID.load(Ordering::Acquire);
            if tid != 0 {
                unsafe {
                    PostThreadMessageW(tid, WM_HUD_POINTER_HOOK_SYNC, 0, 0);
                }
            }
        }
    }

    unsafe fn post_synthetic_mouse_sync_win32(hwnd: HWND) {
        let mut pt = POINT { x: 0, y: 0 };
        if unsafe { GetCursorPos(&mut pt) } == 0 {
            return;
        }
        if unsafe { ScreenToClient(hwnd, &mut pt) } == 0 {
            return;
        }
        let mouse_lparam = pack_mouse_lparam(pt.x, pt.y);
        let cursor_lparam = pack_set_cursor_lparam(HTCLIENT, WM_MOUSEMOVE as u16);
        unsafe {
            PostMessageW(hwnd, WM_MOUSEMOVE, 0, mouse_lparam);
            PostMessageW(hwnd, WM_SETCURSOR, hwnd as WPARAM, cursor_lparam);
        }
    }

    fn handle_hud_pointer_enter_on_ui_thread(hwnd_raw: usize) {
        HUD_POINTER_ENTRY_PENDING.store(false, Ordering::Release);
        let hwnd = hwnd_raw as HWND;
        let valid = !hwnd.is_null() && unsafe { IsWindow(hwnd) != 0 };
        if !is_matching_active_hud_hwnd(hwnd_raw, HUD_HWND.load(Ordering::Acquire), valid) {
            sync_hud_pointer_hook_win32();
            return;
        }
        let closing = HUD_CLOSING.load(Ordering::Acquire);
        if closing {
            unsafe {
                apply_hud_click_through_win32(hwnd, true);
            }
            return;
        }

        let mut pt = POINT { x: 0, y: 0 };
        let cursor_inside =
            if unsafe { GetCursorPos(&mut pt) != 0 && ScreenToClient(hwnd, &mut pt) != 0 } {
                let dpi = unsafe { hud_window_dpi(hwnd) };
                hud_hit_test_rects()
                    .read()
                    .map(|rects| {
                        !should_hud_be_click_through_physical(
                            &rects,
                            Some((pt.x, pt.y)),
                            dpi,
                            closing,
                        )
                    })
                    .unwrap_or(false)
            } else {
                false
            };

        if cursor_inside {
            unsafe {
                apply_hud_click_through_win32(hwnd, false);
            }
            wake_hud_anim_loop_win32();
        } else {
            sync_hud_pointer_hook_win32();
        }
    }

    unsafe fn apply_hud_click_through_win32(hwnd: HWND, click_through: bool) {
        let desired = if click_through {
            CLICK_THROUGH_TRANSPARENT
        } else {
            CLICK_THROUGH_INTERACTIVE
        };
        let prev_raw = HUD_CLICK_THROUGH_STATE.load(Ordering::Acquire);
        if prev_raw == desired {
            sync_hud_pointer_hook_win32();
            return;
        }
        let prev_state = hud_click_through_state_from_u8(prev_raw);
        let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
        let new_ex = if click_through {
            ex | WS_EX_LAYERED | WS_EX_TRANSPARENT
        } else {
            (ex | WS_EX_LAYERED) & !WS_EX_TRANSPARENT
        };
        if new_ex != ex {
            unsafe {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);
            }
        }
        HUD_CLICK_THROUGH_STATE.store(desired, Ordering::Release);
        HUD_POINTER_ENTRY_PENDING.store(false, Ordering::Release);
        sync_hud_pointer_hook_win32();

        let closing = HUD_CLOSING.load(Ordering::Acquire);
        if should_post_synthetic_mouse_sync(prev_state, click_through, closing) {
            unsafe {
                post_synthetic_mouse_sync_win32(hwnd);
            }
        }
    }

    unsafe fn hud_window_dpi(hwnd: HWND) -> f32 {
        let win_dpi = if !hwnd.is_null() {
            unsafe { GetDpiForWindow(hwnd) }
        } else {
            0
        };
        let dpi = if win_dpi >= 96 {
            win_dpi
        } else {
            unsafe { GetDpiForSystem() }.max(96)
        };
        dpi as f32
    }

    unsafe fn set_window_composition_attribute_transparent(hwnd: HWND) {
        type SetWindowCompositionAttributeFn =
            unsafe extern "system" fn(HWND, *mut WINDOWCOMPOSITIONATTRIBDATA) -> BOOL;

        let user32 = unsafe { GetModuleHandleA(c"user32.dll".as_ptr()) };
        if user32.is_null() {
            return;
        }
        let proc = unsafe { GetProcAddress(user32, c"SetWindowCompositionAttribute".as_ptr()) };
        if proc.is_null() {
            return;
        }
        let set_attr: SetWindowCompositionAttributeFn = unsafe { std::mem::transmute(proc) };
        let mut accent = AccentPolicy {
            accent_state: ACCENT_ENABLE_TRANSPARENTGRADIENT,
            accent_flags: 2,
            gradient_color: 0,
            animation_id: 0,
        };
        let mut data = WINDOWCOMPOSITIONATTRIBDATA {
            attrib: WCA_ACCENT_POLICY,
            pv_data: &mut accent as *mut AccentPolicy as *mut c_void,
            cb_data: std::mem::size_of::<AccentPolicy>(),
        };
        unsafe {
            let _ = set_attr(hwnd, &mut data);
        }
    }

    unsafe fn position_hud_window_win32(
        hwnd: HWND,
        logical_x: f32,
        logical_y: f32,
        logical_w: f32,
        logical_h: f32,
        extra_flags: UINT,
    ) {
        let target_dpi = unsafe { active_monitor_dpi_win32() }
            .unwrap_or_else(|| unsafe { hud_window_dpi(hwnd) });
        let (phys_x, phys_y, phys_w, phys_h) =
            logical_window_rect_to_physical(logical_x, logical_y, logical_w, logical_h, target_dpi);
        let dpi_before = unsafe { GetDpiForWindow(hwnd) };
        unsafe {
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                phys_x,
                phys_y,
                phys_w,
                phys_h,
                SWP_NOACTIVATE | extra_flags,
            );
            // If moving onto a monitor with a different DPI fired WM_DPICHANGED (where GPUI
            // applies Windows' suggested rect), snap the HWND back to our exact bounds.
            if GetDpiForWindow(hwnd) != dpi_before {
                SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    phys_x,
                    phys_y,
                    phys_w,
                    phys_h,
                    SWP_NOACTIVATE,
                );
            }
        }

        let mut origin = POINT { x: 0, y: 0 };
        let (origin_x, origin_y) = if unsafe { ClientToScreen(hwnd, &mut origin) } != 0 {
            (origin.x, origin.y)
        } else {
            (phys_x, phys_y)
        };
        let actual_dpi = unsafe { hud_window_dpi(hwnd) };
        if let Ok(rects) = hud_hit_test_rects().read() {
            let bounds = compute_hud_screen_bounds(origin_x, origin_y, actual_dpi, &rects);
            HUD_SCREEN_BOUNDS.store(origin_x, origin_y, bounds);
        } else {
            HUD_SCREEN_BOUNDS.reset();
        }
    }

    pub fn configure_hud_window_hidden_win32(hwnd_raw: usize) {
        clear_hud_window_win32();
        let hwnd = hwnd_raw as HWND;
        if hwnd.is_null() {
            return;
        }
        unsafe {
            if IsWindow(hwnd) == 0 {
                return;
            }
            HUD_HWND.store(hwnd_raw, Ordering::Release);
            HUD_INITIAL_POSITIONED.store(false, Ordering::Release);
            HUD_REVEAL_WAITING_FOR_POSITION.store(false, Ordering::Release);
            HUD_CLOSING.store(false, Ordering::Release);
            HUD_POINTER_ENTRY_PENDING.store(false, Ordering::Release);
            HUD_SCREEN_BOUNDS.reset();
            gpui_windows::set_transparent_pointer_enter_handler(Some(
                handle_hud_pointer_enter_on_ui_thread,
            ));
            gpui_windows::register_transparent_hit_test_window(hwnd_raw);

            // 1. Disable Windows 11 DWM drop shadow, corner rounding, and 1px DWM border ring
            //    while the HWND is still hidden so it never flashes chrome or shadow.
            let ncrp = DWMNCRP_DISABLED;
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_NCRENDERING_POLICY,
                &ncrp as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as DWORD,
            );
            let corner = DWMWCP_DONOTROUND;
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as DWORD,
            );
            let no_border = DWMWA_COLOR_NONE;
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                &no_border as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as DWORD,
            );

            // 2. Apply layered click-through + non-activating topmost toolwindow styles and
            //    transparent composition attributes while the HWND is still hidden.
            //    Keep WS_EX_LAYERED set for the full lifetime of the HUD without calling
            //    SetWindowRgn, SetLayeredWindowAttributes, or UpdateLayeredWindow.
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let new_ex = ex
                | WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_NOACTIVATE
                | WS_EX_TOOLWINDOW
                | WS_EX_TOPMOST;
            if new_ex != ex {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);
            }
            HUD_CLICK_THROUGH_STATE.store(CLICK_THROUGH_TRANSPARENT, Ordering::Release);
            sync_hud_pointer_hook_win32();
            set_window_composition_attribute_transparent(hwnd);
        }
    }

    pub fn position_hud_window_initial_win32(
        hwnd_raw: usize,
        logical_x: f32,
        logical_y: f32,
        logical_w: f32,
        logical_h: f32,
    ) {
        let hwnd = hwnd_raw as HWND;
        let valid = !hwnd.is_null() && unsafe { IsWindow(hwnd) != 0 };
        if !is_matching_active_hud_hwnd(hwnd_raw, HUD_HWND.load(Ordering::Acquire), valid) {
            return;
        }
        unsafe {
            // 1. Position and size the hidden HWND explicitly outside GPUI's AppCell borrow so
            //    WM_DPICHANGED / WM_SIZE / WM_MOVE synchronize scale_factor, viewport_size,
            //    display_id, and DirectX swap chain cleanly.
            position_hud_window_win32(
                hwnd,
                logical_x,
                logical_y,
                logical_w,
                logical_h,
                SWP_FRAMECHANGED,
            );
        }

        // 2. Queue a forced GPUI update on the hidden HWND so DirectX presents a fresh
        //    transparent frame on the resized swap chain before ShowWindow(SW_SHOWNOACTIVATE)
        //    reveals the window.
        gpui_windows::request_transparent_window_force_update(hwnd_raw);
        HUD_INITIAL_POSITIONED.store(true, Ordering::Release);
        if HUD_REVEAL_WAITING_FOR_POSITION.swap(false, Ordering::AcqRel) {
            let still_valid = unsafe { IsWindow(hwnd) != 0 };
            if is_matching_active_hud_hwnd(hwnd_raw, HUD_HWND.load(Ordering::Acquire), still_valid)
            {
                gpui_windows::request_transparent_window_reveal_no_activate(hwnd_raw);
            }
        }
    }

    pub fn reposition_hud_window_no_activate_win32(
        expected_hwnd: Option<usize>,
        logical_x: f32,
        logical_y: f32,
        logical_w: f32,
        logical_h: f32,
    ) {
        let Some(hwnd_raw) = expected_hwnd else {
            return;
        };
        let hwnd = hwnd_raw as HWND;
        let valid = !hwnd.is_null() && unsafe { IsWindow(hwnd) != 0 };
        if !is_matching_active_hud_hwnd(hwnd_raw, HUD_HWND.load(Ordering::Acquire), valid) {
            return;
        }
        unsafe {
            position_hud_window_win32(hwnd, logical_x, logical_y, logical_w, logical_h, 0);
        }
    }

    pub fn reveal_hud_window_no_activate_win32() {
        let hwnd_raw = HUD_HWND.load(Ordering::Acquire);
        let hwnd = hwnd_raw as HWND;
        if hwnd.is_null() {
            return;
        }
        unsafe {
            if IsWindow(hwnd) == 0 {
                return;
            }
        }
        if !HUD_INITIAL_POSITIONED.load(Ordering::Acquire) {
            HUD_REVEAL_WAITING_FOR_POSITION.store(true, Ordering::Release);
            if !HUD_INITIAL_POSITIONED.load(Ordering::Acquire) {
                return;
            }
            HUD_REVEAL_WAITING_FOR_POSITION.store(false, Ordering::Release);
        }
        gpui_windows::request_transparent_window_reveal_no_activate(hwnd_raw);
    }

    pub fn sync_hud_click_through_win32(
        rects: &[HudRegionRect],
        cursor_logical: Option<(f32, f32)>,
        closing: bool,
    ) {
        HUD_CLOSING.store(closing, Ordering::Release);
        let hwnd = HUD_HWND.load(Ordering::Acquire) as HWND;
        if hwnd.is_null() {
            return;
        }
        unsafe {
            if IsWindow(hwnd) == 0 {
                return;
            }
            let click_through = should_hud_be_click_through(rects, cursor_logical, closing);
            apply_hud_click_through_win32(hwnd, click_through);
        }
    }

    pub fn set_hud_closing_win32(closing: bool) {
        HUD_CLOSING.store(closing, Ordering::Release);
        if !closing {
            sync_hud_pointer_hook_win32();
            return;
        }
        let hwnd = HUD_HWND.load(Ordering::Acquire) as HWND;
        if hwnd.is_null() {
            sync_hud_pointer_hook_win32();
            return;
        }
        unsafe {
            if IsWindow(hwnd) != 0 {
                apply_hud_click_through_win32(hwnd, true);
            } else {
                sync_hud_pointer_hook_win32();
            }
        }
    }

    pub fn hud_cursor_position_logical_win32() -> Option<(f32, f32)> {
        let hwnd = HUD_HWND.load(Ordering::Acquire) as HWND;
        if hwnd.is_null() {
            return None;
        }
        unsafe {
            if IsWindow(hwnd) == 0 {
                return None;
            }
            let mut pt = POINT { x: 0, y: 0 };
            if GetCursorPos(&mut pt) == 0 {
                return None;
            }
            if ScreenToClient(hwnd, &mut pt) == 0 {
                return None;
            }
            let scale = hud_window_dpi(hwnd) / 96.0;
            Some((pt.x as f32 / scale, pt.y as f32 / scale))
        }
    }

    pub fn update_hud_hit_test_regions_win32(rects: &[HudRegionRect]) {
        let hwnd_raw = HUD_HWND.load(Ordering::Acquire);
        let hwnd = hwnd_raw as HWND;
        if hwnd.is_null() {
            return;
        }
        unsafe {
            if IsWindow(hwnd) == 0 {
                return;
            }
        }
        let filtered_rects: Vec<HudRegionRect> = rects
            .iter()
            .copied()
            .filter(|r| {
                r.x.is_finite()
                    && r.y.is_finite()
                    && r.width.is_finite()
                    && r.height.is_finite()
                    && r.width > 0.0
                    && r.height > 0.0
            })
            .collect();
        let rects_changed = hud_hit_test_rects()
            .read()
            .map(|guard| *guard != filtered_rects)
            .unwrap_or(true);
        if rects_changed {
            if let Ok(mut guard) = hud_hit_test_rects().write() {
                *guard = filtered_rects.clone();
            }
            if let Some((origin_x, origin_y, dpi)) = HUD_SCREEN_BOUNDS.origin_and_dpi() {
                let bounds = compute_hud_screen_bounds(origin_x, origin_y, dpi, &filtered_rects);
                HUD_SCREEN_BOUNDS.store(origin_x, origin_y, bounds);
            }
        }

        let converted = filtered_rects
            .iter()
            .map(|r| gpui_windows::TransparentHitTestRect {
                x: r.x,
                y: r.y,
                width: r.width,
                height: r.height,
                corner_radius: r.corner_radius,
            })
            .collect();
        gpui_windows::update_transparent_hit_test_rects(hwnd_raw, converted);

        // Immediately synchronize WS_EX_TRANSPARENT against the newly published rects so
        // cross-process click-through updates on the exact frame containers appear/disappear.
        let cursor = hud_cursor_position_logical_win32();
        let closing = HUD_CLOSING.load(Ordering::Acquire);
        let click_through = should_hud_be_click_through(&filtered_rects, cursor, closing);
        unsafe {
            apply_hud_click_through_win32(hwnd, click_through);
        }
    }

    pub fn clear_hud_window_win32() {
        let prev = HUD_HWND.swap(0, Ordering::AcqRel);
        HUD_CLICK_THROUGH_STATE.store(CLICK_THROUGH_UNKNOWN, Ordering::Release);
        HUD_CLOSING.store(false, Ordering::Release);
        HUD_INITIAL_POSITIONED.store(false, Ordering::Release);
        HUD_REVEAL_WAITING_FOR_POSITION.store(false, Ordering::Release);
        HUD_POINTER_ENTRY_PENDING.store(false, Ordering::Release);
        HUD_SCREEN_BOUNDS.reset();
        if let Ok(mut guard) = hud_hit_test_rects().write() {
            guard.clear();
        }
        if let Ok(mut guard) = hud_anim_wakeup_slot().write() {
            *guard = None;
        }
        sync_hud_pointer_hook_win32();
        if prev != 0 {
            gpui_windows::unregister_transparent_hit_test_window(prev);
        }
    }

    pub fn clear_hud_window_if_matching_win32(expected_hwnd: usize) {
        if expected_hwnd != 0 && HUD_HWND.load(Ordering::Acquire) == expected_hwnd {
            clear_hud_window_win32();
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::ptr::{self, addr_of};
    use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
    use std::sync::{Arc, OnceLock, RwLock};
    use std::time::{Duration, Instant};

    use objc2::encode::{Encode, Encoding};
    use objc2::rc::autoreleasepool;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{msg_send, sel};
    use objc2_foundation::NSString;

    use super::{
        AtomicHudScreenBounds, DICTATION_ACTIVE, ForegroundFocusState, HOOK_ENABLED, HOOK_PAUSED,
        HookState, HudRegionRect, MacOsPrivacyPane, MacOsVoiceTypingPermissions,
        appkit_mouse_to_hud_local, appkit_rect_to_gpui, ax_element_indicates_editable,
        compute_hud_screen_bounds, gpui_rect_to_appkit, hud_screen_bounds_contains_point,
        macos_keycode_to_vk, macos_modifier_flag_is_down, queue, shared_shortcuts,
        should_hud_be_click_through,
    };

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CG_HID_EVENT_TAP: u32 = 0;
    const K_CG_SESSION_EVENT_TAP: u32 = 1;
    const K_CG_HEAD_INSERT_EVENT_TAP: u32 = 0;
    const K_CG_EVENT_TAP_OPTION_DEFAULT: u32 = 0;
    const K_CG_EVENT_SOURCE_STATE_HID_SYSTEM_STATE: i32 = 1;

    const K_CG_EVENT_MOUSE_MOVED: u32 = 5;
    const K_CG_EVENT_KEY_DOWN: u32 = 10;
    const K_CG_EVENT_KEY_UP: u32 = 11;
    const K_CG_EVENT_FLAGS_CHANGED: u32 = 12;
    const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
    const K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;

    const K_CG_KEYBOARD_EVENT_KEYCODE: u32 = 9;
    const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;
    const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 1 << 20;
    const K_VK_ANSI_V: u16 = 0x09;

    const KOMMA_SYNTHETIC_EVENT_TAG: i64 = 0x4B4F_4D4D_4156_5401;

    // AppKit window constants
    const NS_STATUS_WINDOW_LEVEL: isize = 25;
    const NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES: usize = 1 << 0;
    const NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY: usize = 1 << 4;
    const NS_WINDOW_COLLECTION_BEHAVIOR_IGNORES_CYCLE: usize = 1 << 6;
    const NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY: usize = 1 << 8;
    const NS_WINDOW_STYLE_MASK_NONACTIVATING_PANEL: usize = 1 << 7;

    const CLICK_THROUGH_UNKNOWN: u8 = 0;
    const CLICK_THROUGH_INTERACTIVE: u8 = 1;
    const CLICK_THROUGH_TRANSPARENT: u8 = 2;

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default)]
    struct MacPoint {
        x: f64,
        y: f64,
    }

    unsafe impl Encode for MacPoint {
        const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default)]
    struct MacSize {
        width: f64,
        height: f64,
    }

    unsafe impl Encode for MacSize {
        const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default)]
    struct MacRect {
        origin: MacPoint,
        size: MacSize,
    }

    unsafe impl Encode for MacRect {
        const ENCODING: Encoding =
            Encoding::Struct("CGRect", &[MacPoint::ENCODING, MacSize::ENCODING]);
    }

    type CGEventTapCallBack = unsafe extern "C" fn(
        proxy: *mut c_void,
        event_type: u32,
        event: *mut c_void,
        user_info: *mut c_void,
    ) -> *mut c_void;

    unsafe extern "C" {
        fn pthread_main_np() -> libc::c_int;
        static _dispatch_main_q: c_void;
        fn dispatch_sync_f(
            queue: *mut c_void,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFRunLoopCommonModes: *const c_void;
        static kCFBooleanTrue: *const c_void;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;

        fn CFRelease(cf: *const c_void);
        fn CFGetTypeID(cf: *const c_void) -> usize;
        fn CFBooleanGetTypeID() -> usize;
        fn CFBooleanGetValue(boolean: *const c_void) -> u8;
        fn CFStringGetTypeID() -> usize;
        fn CFStringCreateWithBytes(
            alloc: *const c_void,
            bytes: *const u8,
            num_bytes: isize,
            encoding: u32,
            is_external_representation: u8,
        ) -> *const c_void;
        fn CFStringGetCString(
            the_string: *const c_void,
            buffer: *mut u8,
            buffer_size: isize,
            encoding: u32,
        ) -> u8;
        fn CFDictionaryCreate(
            allocator: *const c_void,
            keys: *const *const c_void,
            values: *const *const c_void,
            num_values: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> *const c_void;
        fn CFMachPortCreateRunLoopSource(
            allocator: *const c_void,
            port: *mut c_void,
            order: isize,
        ) -> *mut c_void;
        fn CFMachPortInvalidate(port: *mut c_void);
        fn CFRunLoopGetCurrent() -> *mut c_void;
        fn CFRunLoopAddSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
        fn CFRunLoopRemoveSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
        fn CFRunLoopRun();
        fn CFRunLoopStop(rl: *mut c_void);
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        static kAXTrustedCheckOptionPrompt: *const c_void;
        fn AXIsProcessTrusted() -> bool;
        fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
        fn AXUIElementCreateSystemWide() -> *mut c_void;
        fn AXUIElementCopyAttributeValue(
            element: *mut c_void,
            attribute: *const c_void,
            value: *mut *const c_void,
        ) -> i32;
        fn AXUIElementIsAttributeSettable(
            element: *mut c_void,
            attribute: *const c_void,
            settable: *mut u8,
        ) -> i32;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGPreflightListenEventAccess() -> bool;
        fn CGRequestListenEventAccess() -> bool;
        fn CGEventTapCreate(
            tap: u32,
            place: u32,
            options: u32,
            events_of_interest: u64,
            callback: CGEventTapCallBack,
            user_info: *mut c_void,
        ) -> *mut c_void;
        fn CGEventTapEnable(tap: *mut c_void, enable: bool);
        fn CGEventGetIntegerValueField(event: *mut c_void, field: u32) -> i64;
        fn CGEventSetIntegerValueField(event: *mut c_void, field: u32, value: i64);
        fn CGEventGetFlags(event: *mut c_void) -> u64;
        fn CGEventSetFlags(event: *mut c_void, flags: u64);
        fn CGEventGetLocation(event: *mut c_void) -> MacPoint;
        fn CGEventSourceCreate(state_id: i32) -> *mut c_void;
        fn CGEventCreateKeyboardEvent(
            source: *mut c_void,
            virtual_key: u16,
            key_down: bool,
        ) -> *mut c_void;
        fn CGEventPost(tap: u32, event: *mut c_void);
    }

    #[link(name = "AppKit", kind = "framework")]
    unsafe extern "C" {}

    fn run_on_main_thread_sync<R: Send, F: FnOnce() -> R + Send>(f: F) -> R {
        if unsafe { pthread_main_np() != 0 } {
            return autoreleasepool(|_| f());
        }

        struct Context<F, R> {
            func: Option<F>,
            result: Option<R>,
        }

        extern "C" fn trampoline<F: FnOnce() -> R, R>(ctx: *mut c_void) {
            let ctx = unsafe { &mut *(ctx as *mut Context<F, R>) };
            if let Some(func) = ctx.func.take() {
                ctx.result = Some(autoreleasepool(|_| func()));
            }
        }

        let mut ctx = Context {
            func: Some(f),
            result: None,
        };
        unsafe {
            dispatch_sync_f(
                addr_of!(_dispatch_main_q) as *mut c_void,
                (&mut ctx as *mut Context<F, R>).cast::<c_void>(),
                trampoline::<F, R>,
            );
        }
        ctx.result
            .expect("main-thread dispatch closure did not produce a result")
    }

    fn create_cf_string(s: &str) -> *const c_void {
        unsafe {
            CFStringCreateWithBytes(
                ptr::null(),
                s.as_ptr(),
                s.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
                0,
            )
        }
    }

    unsafe fn cf_string_to_rust(cf: *const c_void) -> Option<String> {
        if cf.is_null() {
            return None;
        }
        unsafe {
            if CFGetTypeID(cf) != CFStringGetTypeID() {
                return None;
            }
            let mut buf = [0u8; 256];
            if CFStringGetCString(
                cf,
                buf.as_mut_ptr(),
                buf.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
            ) != 0
            {
                let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                std::str::from_utf8(&buf[..len]).ok().map(str::to_string)
            } else {
                None
            }
        }
    }

    unsafe fn ax_copy_string_attr(elem: *mut c_void, attr_name: &str) -> Option<String> {
        let attr = create_cf_string(attr_name);
        if attr.is_null() {
            return None;
        }
        let mut val: *const c_void = ptr::null();
        let err = unsafe { AXUIElementCopyAttributeValue(elem, attr, &mut val) };
        unsafe { CFRelease(attr) };
        if err != 0 || val.is_null() {
            return None;
        }
        let out = unsafe { cf_string_to_rust(val) };
        unsafe { CFRelease(val) };
        out
    }

    unsafe fn ax_copy_bool_attr(elem: *mut c_void, attr_name: &str) -> Option<bool> {
        let attr = create_cf_string(attr_name);
        if attr.is_null() {
            return None;
        }
        let mut val: *const c_void = ptr::null();
        let err = unsafe { AXUIElementCopyAttributeValue(elem, attr, &mut val) };
        unsafe { CFRelease(attr) };
        if err != 0 || val.is_null() {
            return None;
        }
        let out = unsafe {
            if CFGetTypeID(val) == CFBooleanGetTypeID() {
                Some(CFBooleanGetValue(val) != 0)
            } else {
                None
            }
        };
        unsafe { CFRelease(val) };
        out
    }

    unsafe fn ax_is_attr_settable(elem: *mut c_void, attr_name: &str) -> bool {
        let attr = create_cf_string(attr_name);
        if attr.is_null() {
            return false;
        }
        let mut settable: u8 = 0;
        let err = unsafe { AXUIElementIsAttributeSettable(elem, attr, &mut settable) };
        unsafe { CFRelease(attr) };
        err == 0 && settable != 0
    }

    pub fn query_permissions_macos() -> MacOsVoiceTypingPermissions {
        let accessibility_granted = unsafe { AXIsProcessTrusted() };
        let input_monitoring_granted = unsafe { CGPreflightListenEventAccess() };
        MacOsVoiceTypingPermissions {
            accessibility_granted,
            input_monitoring_granted,
        }
    }

    pub fn open_privacy_pane_macos(pane: MacOsPrivacyPane) {
        match pane {
            MacOsPrivacyPane::Accessibility => unsafe {
                let keys = [kAXTrustedCheckOptionPrompt];
                let values = [kCFBooleanTrue];
                let dict = CFDictionaryCreate(
                    ptr::null(),
                    keys.as_ptr(),
                    values.as_ptr(),
                    1,
                    addr_of!(kCFTypeDictionaryKeyCallBacks),
                    addr_of!(kCFTypeDictionaryValueCallBacks),
                );
                if !dict.is_null() {
                    let _ = AXIsProcessTrustedWithOptions(dict);
                    CFRelease(dict);
                }
            },
            MacOsPrivacyPane::InputMonitoring => unsafe {
                let _ = CGRequestListenEventAccess();
            },
        }
        let _ = std::process::Command::new("/usr/bin/open")
            .arg(pane.settings_url())
            .spawn();
    }

    static HOOK_RUNNING: AtomicBool = AtomicBool::new(false);
    static HOOK_STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
    static HOOK_RUNLOOP: AtomicUsize = AtomicUsize::new(0);
    static HOOK_TAP_PORT: AtomicUsize = AtomicUsize::new(0);

    static HUD_NS_VIEW: AtomicUsize = AtomicUsize::new(0);
    static HUD_NS_WINDOW: AtomicUsize = AtomicUsize::new(0);
    static HUD_CLOSING: AtomicBool = AtomicBool::new(false);
    static HUD_INITIAL_POSITIONED: AtomicBool = AtomicBool::new(false);
    static HUD_REVEAL_WAITING_FOR_POSITION: AtomicBool = AtomicBool::new(false);
    static HUD_CLICK_THROUGH_STATE: AtomicU8 = AtomicU8::new(CLICK_THROUGH_UNKNOWN);
    static HUD_POINTER_ENTRY_PENDING: AtomicBool = AtomicBool::new(false);
    static HUD_SCREEN_BOUNDS: AtomicHudScreenBounds = AtomicHudScreenBounds::new();
    static HUD_HIT_TEST_RECTS: OnceLock<RwLock<Vec<HudRegionRect>>> = OnceLock::new();
    static HUD_ANIM_WAKEUP: OnceLock<RwLock<Option<Arc<dyn Fn() + Send + Sync>>>> =
        OnceLock::new();

    fn hud_hit_test_rects() -> &'static RwLock<Vec<HudRegionRect>> {
        HUD_HIT_TEST_RECTS.get_or_init(|| RwLock::new(Vec::new()))
    }

    fn hud_anim_wakeup_slot() -> &'static RwLock<Option<Arc<dyn Fn() + Send + Sync>>> {
        HUD_ANIM_WAKEUP.get_or_init(|| RwLock::new(None))
    }

    fn wake_hud_anim_loop_macos() {
        let cb = hud_anim_wakeup_slot()
            .read()
            .ok()
            .and_then(|g| g.clone());
        if let Some(wake) = cb {
            wake();
        }
    }

    thread_local! {
        static HOOK_STATE: RefCell<HookState> = RefCell::new(HookState::default());
    }

    unsafe extern "C" fn event_tap_callback(
        _proxy: *mut c_void,
        event_type: u32,
        event: *mut c_void,
        _user_info: *mut c_void,
    ) -> *mut c_void {
        if event_type == K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT
            || event_type == K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT
        {
            let tap = HOOK_TAP_PORT.load(Ordering::Acquire) as *mut c_void;
            if !tap.is_null() {
                unsafe { CGEventTapEnable(tap, true) };
            }
            return event;
        }

        if event.is_null() {
            return event;
        }

        if event_type == K_CG_EVENT_MOUSE_MOVED {
            if HUD_NS_WINDOW.load(Ordering::Relaxed) != 0
                && !HUD_CLOSING.load(Ordering::Relaxed)
                && HUD_CLICK_THROUGH_STATE.load(Ordering::Relaxed) == CLICK_THROUGH_TRANSPARENT
                && !HUD_POINTER_ENTRY_PENDING.load(Ordering::Relaxed)
            {
                if let Some(bounds) = HUD_SCREEN_BOUNDS.load() {
                    let loc = unsafe { CGEventGetLocation(event) };
                    if hud_screen_bounds_contains_point(
                        bounds,
                        loc.x.round() as i32,
                        loc.y.round() as i32,
                    ) && !HUD_POINTER_ENTRY_PENDING.swap(true, Ordering::AcqRel)
                    {
                        wake_hud_anim_loop_macos();
                    }
                }
            }
            return event;
        }

        // Ignore synthetic paste events injected by Komma itself.
        let user_data = unsafe { CGEventGetIntegerValueField(event, K_CG_EVENT_SOURCE_USER_DATA) };
        if user_data == KOMMA_SYNTHETIC_EVENT_TAG {
            return event;
        }

        if !HOOK_ENABLED.load(Ordering::Acquire) || HOOK_PAUSED.load(Ordering::Acquire) {
            HOOK_STATE.with(|st| {
                let mut st = st.borrow_mut();
                if !st.pressed.is_empty()
                    || st.holding_chord.is_some()
                    || st.latched_action.is_some()
                {
                    st.pressed.clear();
                    st.holding_chord = None;
                    st.hold_started_at = None;
                    st.latched_action = None;
                }
            });
            return event;
        }

        let keycode =
            unsafe { CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_KEYCODE) } as u16;
        let Some(vk) = macos_keycode_to_vk(keycode) else {
            return event;
        };

        let is_down = match event_type {
            K_CG_EVENT_KEY_DOWN => true,
            K_CG_EVENT_KEY_UP => false,
            K_CG_EVENT_FLAGS_CHANGED => {
                let flags = unsafe { CGEventGetFlags(event) };
                match macos_modifier_flag_is_down(keycode, flags) {
                    Some(down) => down,
                    None => return event,
                }
            }
            _ => return event,
        };

        let now = Instant::now();
        let dictation_active = DICTATION_ACTIVE.load(Ordering::Acquire);
        let shortcuts = shared_shortcuts()
            .lock()
            .map(|g| Arc::clone(&g))
            .unwrap_or_else(|_| Arc::new(super::CompiledShortcuts::default()));

        let (swallow, emitted) = HOOK_STATE.with(|st| {
            let mut st = st.borrow_mut();
            if is_down {
                st.handle_key_down(vk, now, dictation_active, &shortcuts)
            } else {
                (false, st.handle_key_up(vk, now))
            }
        });

        if let Some(ev) = emitted {
            queue().push(ev);
        }

        if swallow { ptr::null_mut() } else { event }
    }

    pub fn start_hook_thread() {
        let perms = query_permissions_macos();
        if perms.any_missing() {
            return;
        }
        if HOOK_RUNNING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        HOOK_STOP_REQUESTED.store(false, Ordering::Release);

        let spawned = std::thread::Builder::new()
            .name("komma-vt-hook".into())
            .spawn(|| unsafe {
                let mask: u64 = (1u64 << K_CG_EVENT_KEY_DOWN)
                    | (1u64 << K_CG_EVENT_KEY_UP)
                    | (1u64 << K_CG_EVENT_FLAGS_CHANGED)
                    | (1u64 << K_CG_EVENT_MOUSE_MOVED);

                let tap = CGEventTapCreate(
                    K_CG_SESSION_EVENT_TAP,
                    K_CG_HEAD_INSERT_EVENT_TAP,
                    K_CG_EVENT_TAP_OPTION_DEFAULT,
                    mask,
                    event_tap_callback,
                    ptr::null_mut(),
                );
                if tap.is_null() {
                    HOOK_RUNNING.store(false, Ordering::Release);
                    return;
                }

                let source = CFMachPortCreateRunLoopSource(ptr::null(), tap, 0);
                if source.is_null() {
                    CFMachPortInvalidate(tap);
                    CFRelease(tap as *const c_void);
                    HOOK_RUNNING.store(false, Ordering::Release);
                    return;
                }

                let rl = CFRunLoopGetCurrent();
                HOOK_TAP_PORT.store(tap as usize, Ordering::Release);
                HOOK_RUNLOOP.store(rl as usize, Ordering::Release);

                if !HOOK_STOP_REQUESTED.load(Ordering::Acquire) {
                    CFRunLoopAddSource(rl, source, kCFRunLoopCommonModes);
                    CGEventTapEnable(tap, true);
                    CFRunLoopRun();
                    CFRunLoopRemoveSource(rl, source, kCFRunLoopCommonModes);
                }

                HOOK_RUNLOOP.store(0, Ordering::Release);
                HOOK_TAP_PORT.store(0, Ordering::Release);
                CFMachPortInvalidate(tap);
                CFRelease(source as *const c_void);
                CFRelease(tap as *const c_void);
                HOOK_RUNNING.store(false, Ordering::Release);
            });

        if spawned.is_err() {
            HOOK_RUNNING.store(false, Ordering::Release);
        }
    }

    pub fn stop_hook_thread() {
        HOOK_STOP_REQUESTED.store(true, Ordering::Release);
        let rl = HOOK_RUNLOOP.load(Ordering::Acquire) as *mut c_void;
        if !rl.is_null() {
            unsafe { CFRunLoopStop(rl) };
        }
    }

    pub fn set_clipboard_text_macos(text: &str) -> bool {
        let text_owned = text.to_string();
        run_on_main_thread_sync(move || unsafe {
            let Some(pb_cls) = AnyClass::get(c"NSPasteboard") else {
                return false;
            };
            let pb: *mut AnyObject = msg_send![pb_cls, generalPasteboard];
            if pb.is_null() {
                return false;
            }
            let _: isize = msg_send![&*pb, clearContents];
            let ns_text = NSString::from_str(&text_owned);
            let pb_type = NSString::from_str("public.utf8-plain-text");
            let ok: bool = msg_send![&*pb, setString: &*ns_text, forType: &*pb_type];
            ok
        })
    }

    pub fn copy_and_paste_macos(text: &str) {
        if !set_clipboard_text_macos(text) {
            return;
        }
        std::thread::sleep(Duration::from_millis(40));
        unsafe {
            let source = CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_HID_SYSTEM_STATE);
            let down = CGEventCreateKeyboardEvent(source, K_VK_ANSI_V, true);
            let up = CGEventCreateKeyboardEvent(source, K_VK_ANSI_V, false);
            if !down.is_null() && !up.is_null() {
                CGEventSetFlags(down, K_CG_EVENT_FLAG_MASK_COMMAND);
                CGEventSetFlags(up, K_CG_EVENT_FLAG_MASK_COMMAND);
                CGEventSetIntegerValueField(
                    down,
                    K_CG_EVENT_SOURCE_USER_DATA,
                    KOMMA_SYNTHETIC_EVENT_TAG,
                );
                CGEventSetIntegerValueField(
                    up,
                    K_CG_EVENT_SOURCE_USER_DATA,
                    KOMMA_SYNTHETIC_EVENT_TAG,
                );
                CGEventPost(K_CG_HID_EVENT_TAP, down);
                std::thread::sleep(Duration::from_millis(15));
                CGEventPost(K_CG_HID_EVENT_TAP, up);
            }
            if !down.is_null() {
                CFRelease(down as *const c_void);
            }
            if !up.is_null() {
                CFRelease(up as *const c_void);
            }
            if !source.is_null() {
                CFRelease(source as *const c_void);
            }
        }
    }

    pub fn foreground_focus_state_macos() -> ForegroundFocusState {
        let front_pid = run_on_main_thread_sync(|| unsafe {
            let Some(ws_cls) = AnyClass::get(c"NSWorkspace") else {
                return None;
            };
            let ws: *mut AnyObject = msg_send![ws_cls, sharedWorkspace];
            if ws.is_null() {
                return None;
            }
            let app: *mut AnyObject = msg_send![&*ws, frontmostApplication];
            if app.is_null() {
                return None;
            }
            let pid: i32 = msg_send![&*app, processIdentifier];
            Some(pid)
        });

        if front_pid == Some(std::process::id() as i32) {
            return ForegroundFocusState::SelfApp;
        }

        if !unsafe { AXIsProcessTrusted() } {
            return ForegroundFocusState::ExternalNonInput;
        }

        unsafe {
            let system = AXUIElementCreateSystemWide();
            if system.is_null() {
                return ForegroundFocusState::ExternalNonInput;
            }

            let focused_attr = create_cf_string("AXFocusedUIElement");
            let mut focused: *const c_void = ptr::null();
            let mut err = if !focused_attr.is_null() {
                AXUIElementCopyAttributeValue(system, focused_attr, &mut focused)
            } else {
                -1
            };

            if err != 0 || focused.is_null() {
                let app_attr = create_cf_string("AXFocusedApplication");
                if !app_attr.is_null() {
                    let mut app_elem: *const c_void = ptr::null();
                    if AXUIElementCopyAttributeValue(system, app_attr, &mut app_elem) == 0
                        && !app_elem.is_null()
                    {
                        if !focused_attr.is_null() {
                            err = AXUIElementCopyAttributeValue(
                                app_elem as *mut c_void,
                                focused_attr,
                                &mut focused,
                            );
                        }
                        CFRelease(app_elem);
                    }
                    CFRelease(app_attr);
                }
            }

            if !focused_attr.is_null() {
                CFRelease(focused_attr);
            }
            CFRelease(system as *const c_void);

            if err != 0 || focused.is_null() {
                return ForegroundFocusState::ExternalNonInput;
            }

            let elem = focused as *mut c_void;
            let role = ax_copy_string_attr(elem, "AXRole");
            let subrole = ax_copy_string_attr(elem, "AXSubrole");
            let editable = ax_copy_bool_attr(elem, "AXEditable");
            let value_settable = ax_is_attr_settable(elem, "AXValue");
            CFRelease(focused);

            if ax_element_indicates_editable(
                role.as_deref(),
                subrole.as_deref(),
                editable,
                value_settable,
            ) {
                ForegroundFocusState::ExternalTextInput
            } else {
                ForegroundFocusState::ExternalNonInput
            }
        }
    }

    unsafe fn primary_screen_height_main_thread() -> Option<f64> {
        let screen_cls = AnyClass::get(c"NSScreen")?;
        let screens: *mut AnyObject = unsafe { msg_send![screen_cls, screens] };
        if screens.is_null() {
            return None;
        }
        let count: usize = unsafe { msg_send![&*screens, count] };
        if count == 0 {
            return None;
        }
        let primary: *mut AnyObject = unsafe { msg_send![&*screens, objectAtIndex: 0usize] };
        if primary.is_null() {
            return None;
        }
        let frame: MacRect = unsafe { msg_send![&*primary, frame] };
        Some(frame.size.height)
    }

    pub fn active_monitor_work_area_macos() -> Option<(f32, f32, f32, f32)> {
        run_on_main_thread_sync(|| unsafe {
            let screen_cls = AnyClass::get(c"NSScreen")?;
            let screens: *mut AnyObject = msg_send![screen_cls, screens];
            if screens.is_null() {
                return None;
            }
            let count: usize = msg_send![&*screens, count];
            if count == 0 {
                return None;
            }

            let primary: *mut AnyObject = msg_send![&*screens, objectAtIndex: 0usize];
            if primary.is_null() {
                return None;
            }
            let primary_frame: MacRect = msg_send![&*primary, frame];
            let primary_h = primary_frame.size.height;

            let mouse_loc = AnyClass::get(c"NSEvent").map(|ev_cls| {
                let pt: MacPoint = msg_send![ev_cls, mouseLocation];
                pt
            });

            let mut target_screen: *mut AnyObject = ptr::null_mut();
            if let Some(pt) = mouse_loc {
                for i in 0..count {
                    let s: *mut AnyObject = msg_send![&*screens, objectAtIndex: i];
                    if s.is_null() {
                        continue;
                    }
                    let f: MacRect = msg_send![&*s, frame];
                    if pt.x >= f.origin.x
                        && pt.x < f.origin.x + f.size.width
                        && pt.y >= f.origin.y
                        && pt.y < f.origin.y + f.size.height
                    {
                        target_screen = s;
                        break;
                    }
                }
            }

            if target_screen.is_null() {
                let main_s: *mut AnyObject = msg_send![screen_cls, mainScreen];
                target_screen = if !main_s.is_null() { main_s } else { primary };
            }

            let vis: MacRect = msg_send![&*target_screen, visibleFrame];
            Some(appkit_rect_to_gpui(
                vis.origin.x,
                vis.origin.y,
                vis.size.width,
                vis.size.height,
                primary_h,
            ))
        })
    }

    fn refresh_hud_screen_bounds_macos(logical_x: f32, logical_y: f32) {
        let rects = hud_hit_test_rects()
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let bounds = compute_hud_screen_bounds(
            logical_x.round() as i32,
            logical_y.round() as i32,
            96.0,
            &rects,
        );
        HUD_SCREEN_BOUNDS.store(logical_x.round() as i32, logical_y.round() as i32, bounds);
    }

    pub fn configure_hud_window_hidden_macos(ns_view_raw: usize) {
        if ns_view_raw == 0 {
            return;
        }
        HUD_NS_VIEW.store(ns_view_raw, Ordering::Release);
        HUD_CLOSING.store(false, Ordering::Release);
        HUD_INITIAL_POSITIONED.store(false, Ordering::Release);
        HUD_REVEAL_WAITING_FOR_POSITION.store(false, Ordering::Release);
        HUD_CLICK_THROUGH_STATE.store(CLICK_THROUGH_TRANSPARENT, Ordering::Release);
        HUD_POINTER_ENTRY_PENDING.store(false, Ordering::Release);

        let win_ptr = run_on_main_thread_sync(move || unsafe {
            let view = ns_view_raw as *mut AnyObject;
            let win: *mut AnyObject = msg_send![&*view, window];
            if win.is_null() {
                return 0usize;
            }

            let _: () = msg_send![&*win, setLevel: NS_STATUS_WINDOW_LEVEL];
            let behavior = NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES
                | NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY
                | NS_WINDOW_COLLECTION_BEHAVIOR_IGNORES_CYCLE
                | NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY;
            let _: () = msg_send![&*win, setCollectionBehavior: behavior];
            let _: () = msg_send![&*win, setOpaque: false];
            if let Some(color_cls) = AnyClass::get(c"NSColor") {
                let clear: *mut AnyObject = msg_send![color_cls, clearColor];
                if !clear.is_null() {
                    let _: () = msg_send![&*win, setBackgroundColor: &*clear];
                }
            }
            let _: () = msg_send![&*win, setHasShadow: false];
            let _: () = msg_send![&*win, setHidesOnDeactivate: false];
            let _: () = msg_send![&*win, setIgnoresMouseEvents: true];
            let _: () = msg_send![&*win, setAcceptsMouseMovedEvents: true];

            let is_panel: bool =
                msg_send![&*win, respondsToSelector: sel!(setFloatingPanel:)];
            if is_panel {
                let mask: usize = msg_send![&*win, styleMask];
                let _: () = msg_send![
                    &*win,
                    setStyleMask: mask | NS_WINDOW_STYLE_MASK_NONACTIVATING_PANEL
                ];
                let _: () = msg_send![&*win, setFloatingPanel: true];
                let _: () = msg_send![&*win, setBecomesKeyOnlyIfNeeded: true];
                let _: () = msg_send![&*win, setWorksWhenModal: true];
            }

            win as usize
        });

        HUD_NS_WINDOW.store(win_ptr, Ordering::Release);
    }

    fn set_hud_window_frame_macos(
        win_raw: usize,
        logical_x: f32,
        logical_y: f32,
        logical_w: f32,
        logical_h: f32,
    ) {
        if win_raw == 0 {
            return;
        }
        run_on_main_thread_sync(move || unsafe {
            let Some(primary_h) = primary_screen_height_main_thread() else {
                return;
            };
            let (ax, ay, aw, ah) =
                gpui_rect_to_appkit(logical_x, logical_y, logical_w, logical_h, primary_h);
            let rect = MacRect {
                origin: MacPoint { x: ax, y: ay },
                size: MacSize {
                    width: aw,
                    height: ah,
                },
            };
            let win = win_raw as *mut AnyObject;
            let _: () = msg_send![&*win, setFrame: rect, display: true];
        });
        refresh_hud_screen_bounds_macos(logical_x, logical_y);
    }

    pub fn position_hud_window_initial_macos(
        ns_view_raw: usize,
        logical_x: f32,
        logical_y: f32,
        logical_w: f32,
        logical_h: f32,
    ) {
        if ns_view_raw == 0 || HUD_NS_VIEW.load(Ordering::Acquire) != ns_view_raw {
            return;
        }
        let win_raw = HUD_NS_WINDOW.load(Ordering::Acquire);
        if win_raw == 0 {
            return;
        }
        set_hud_window_frame_macos(win_raw, logical_x, logical_y, logical_w, logical_h);
        HUD_INITIAL_POSITIONED.store(true, Ordering::Release);
        if HUD_REVEAL_WAITING_FOR_POSITION.swap(false, Ordering::AcqRel) {
            reveal_hud_window_no_activate_macos();
        }
    }

    pub fn reposition_hud_window_no_activate_macos(
        expected_ns_view: Option<usize>,
        logical_x: f32,
        logical_y: f32,
        logical_w: f32,
        logical_h: f32,
    ) {
        let current_view = HUD_NS_VIEW.load(Ordering::Acquire);
        if current_view == 0 {
            return;
        }
        if let Some(expected) = expected_ns_view {
            if expected == 0 || expected != current_view {
                return;
            }
        }
        let win_raw = HUD_NS_WINDOW.load(Ordering::Acquire);
        if win_raw == 0 {
            return;
        }
        set_hud_window_frame_macos(win_raw, logical_x, logical_y, logical_w, logical_h);
    }

    pub fn reveal_hud_window_no_activate_macos() {
        let win_raw = HUD_NS_WINDOW.load(Ordering::Acquire);
        if win_raw == 0 {
            return;
        }
        if !HUD_INITIAL_POSITIONED.load(Ordering::Acquire) {
            HUD_REVEAL_WAITING_FOR_POSITION.store(true, Ordering::Release);
            return;
        }
        run_on_main_thread_sync(move || unsafe {
            let win = win_raw as *mut AnyObject;
            let _: () = msg_send![&*win, orderFrontRegardless];
        });
    }

    fn apply_ignores_mouse_events_macos(click_through: bool) {
        let desired = if click_through {
            CLICK_THROUGH_TRANSPARENT
        } else {
            CLICK_THROUGH_INTERACTIVE
        };
        let prev = HUD_CLICK_THROUGH_STATE.swap(desired, Ordering::AcqRel);
        if prev == desired {
            return;
        }
        if !click_through {
            HUD_POINTER_ENTRY_PENDING.store(false, Ordering::Release);
        }
        let win_raw = HUD_NS_WINDOW.load(Ordering::Acquire);
        if win_raw == 0 {
            return;
        }
        run_on_main_thread_sync(move || unsafe {
            let win = win_raw as *mut AnyObject;
            let _: () = msg_send![&*win, setIgnoresMouseEvents: click_through];
        });
    }

    pub fn sync_hud_click_through_macos(
        rects: &[HudRegionRect],
        cursor_logical: Option<(f32, f32)>,
        closing: bool,
    ) {
        HUD_POINTER_ENTRY_PENDING.store(false, Ordering::Release);
        let click_through = should_hud_be_click_through(rects, cursor_logical, closing);
        apply_ignores_mouse_events_macos(click_through);
    }

    pub fn set_hud_closing_macos(closing: bool) {
        HUD_CLOSING.store(closing, Ordering::Release);
        if closing {
            apply_ignores_mouse_events_macos(true);
        }
    }

    pub fn hud_cursor_position_logical_macos() -> Option<(f32, f32)> {
        let win_raw = HUD_NS_WINDOW.load(Ordering::Acquire);
        if win_raw == 0 {
            return None;
        }
        run_on_main_thread_sync(move || unsafe {
            let ev_cls = AnyClass::get(c"NSEvent")?;
            let mouse: MacPoint = msg_send![ev_cls, mouseLocation];
            let win = win_raw as *mut AnyObject;
            let frame: MacRect = msg_send![&*win, frame];
            Some(appkit_mouse_to_hud_local(
                mouse.x,
                mouse.y,
                frame.origin.x,
                frame.origin.y,
                frame.size.height,
            ))
        })
    }

    pub fn update_hud_hit_test_regions_macos(rects: &[HudRegionRect]) {
        if let Ok(mut guard) = hud_hit_test_rects().write() {
            guard.clear();
            guard.extend_from_slice(rects);
        }
        if let Some((ox, oy, dpi)) = HUD_SCREEN_BOUNDS.origin_and_dpi() {
            let bounds = compute_hud_screen_bounds(ox, oy, dpi, rects);
            HUD_SCREEN_BOUNDS.store(ox, oy, bounds);
        }
    }

    pub fn register_hud_anim_wakeup_macos(wakeup: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut guard) = hud_anim_wakeup_slot().write() {
            *guard = Some(wakeup);
        }
    }

    pub fn clear_hud_window_macos() {
        HUD_NS_VIEW.store(0, Ordering::Release);
        HUD_NS_WINDOW.store(0, Ordering::Release);
        HUD_CLOSING.store(false, Ordering::Release);
        HUD_INITIAL_POSITIONED.store(false, Ordering::Release);
        HUD_REVEAL_WAITING_FOR_POSITION.store(false, Ordering::Release);
        HUD_CLICK_THROUGH_STATE.store(CLICK_THROUGH_UNKNOWN, Ordering::Release);
        HUD_POINTER_ENTRY_PENDING.store(false, Ordering::Release);
        HUD_SCREEN_BOUNDS.reset();
        if let Ok(mut guard) = hud_hit_test_rects().write() {
            guard.clear();
        }
        if let Ok(mut guard) = hud_anim_wakeup_slot().write() {
            *guard = None;
        }
    }

    pub fn clear_hud_window_if_matching_macos(expected_ns_view: usize) {
        if expected_ns_view != 0 && HUD_NS_VIEW.load(Ordering::Acquire) == expected_ns_view {
            clear_hud_window_macos();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_rects_to_physical_scales_accurately_across_dpi_levels() {
        let rect = HudRegionRect {
            x: 120.0,
            y: 234.0,
            width: 104.0,
            height: 32.0,
            corner_radius: 12.0,
        };

        for (scale, exp_left, exp_top, exp_right, exp_bottom, exp_ellipse) in [
            (1.0_f32, 119, 233, 225, 267, 22),
            (1.25_f32, 149, 291, 281, 334, 28),
            (1.5_f32, 179, 350, 337, 400, 33),
            (2.0_f32, 239, 467, 449, 533, 44),
        ] {
            let out = logical_rects_to_physical(&[rect], scale);
            assert_eq!(out.len(), 1, "scale={scale}");
            assert_eq!(
                out[0],
                PhysicalRoundRect {
                    left: exp_left,
                    top: exp_top,
                    right: exp_right,
                    bottom: exp_bottom,
                    ellipse: exp_ellipse,
                },
                "scale={scale}"
            );
        }
    }

    #[test]
    fn logical_rects_to_physical_filters_empty_and_degenerate_rects() {
        assert!(logical_rects_to_physical(&[], 1.5).is_empty());

        let rects = [
            HudRegionRect {
                x: 10.0,
                y: 20.0,
                width: 0.0,
                height: 30.0,
                corner_radius: 12.0,
            },
            HudRegionRect {
                x: 10.0,
                y: 20.0,
                width: 50.0,
                height: -5.0,
                corner_radius: 12.0,
            },
            HudRegionRect {
                x: f32::NAN,
                y: 20.0,
                width: 50.0,
                height: 30.0,
                corner_radius: 12.0,
            },
            HudRegionRect {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 10.0,
                corner_radius: 12.0,
            },
        ];
        let out = logical_rects_to_physical(&rects, 1.0);
        assert_eq!(out.len(), 1);
        // Left/top clamped to 0, ellipse clamped to min(width, height)
        assert_eq!(out[0].left, 0);
        assert_eq!(out[0].top, 0);
        assert_eq!(out[0].right, 11);
        assert_eq!(out[0].bottom, 11);
        assert_eq!(out[0].ellipse, 11);
    }

    #[test]
    fn mixed_dpi_monitor_work_area_and_physical_hud_bounds_align_above_taskbar() {
        const HUD_W: f32 = 344.0;
        const HUD_H: f32 = 276.0;
        const BOTTOM_MARGIN: f32 = 6.0;

        // Primary 100% monitor (0..1920, 0..1040) and secondary 150% monitor to the right (1920..4480, 0..1380)
        // plus a secondary 125% monitor to the left (-2560..0, 0..1380) and a 200% HiDPI monitor.
        for (left, top, right, bottom, dpi) in [
            (0, 0, 1920, 1040, 96.0_f32),
            (1920, 0, 4480, 1380, 144.0_f32),
            (-2560, 0, 0, 1380, 120.0_f32),
            (0, 0, 3840, 2080, 192.0_f32),
        ] {
            let scale = dpi / 96.0;
            let (wx, wy, ww, wh) = work_area_rect_to_logical(left, top, right, bottom, dpi);
            let hud_x = wx + (ww - HUD_W) * 0.5;
            let hud_y = wy + wh - HUD_H - BOTTOM_MARGIN;

            let (px, py, pw, ph) =
                logical_window_rect_to_physical(hud_x, hud_y, HUD_W, HUD_H, dpi);

            let expected_w = (HUD_W * scale).round() as i32;
            let expected_h = (HUD_H * scale).round() as i32;
            let expected_margin = (BOTTOM_MARGIN * scale).round() as i32;
            let monitor_center_x = (left + right) / 2;

            assert_eq!(pw, expected_w, "dpi={dpi}");
            assert_eq!(ph, expected_h, "dpi={dpi}");
            assert!(
                ((px + pw / 2) - monitor_center_x).abs() <= 1,
                "HUD should be centered horizontally on monitor at dpi={dpi}: px={px}, pw={pw}, center={monitor_center_x}"
            );
            assert!(
                ((py + ph) - (bottom - expected_margin)).abs() <= 1,
                "HUD should sit {expected_margin}px above taskbar at dpi={dpi}: py={py}, ph={ph}, bottom={bottom}"
            );
        }
    }

    #[test]
    fn dpi_helpers_fall_back_to_96_dpi_for_invalid_inputs() {
        assert_eq!(
            work_area_rect_to_logical(0, 0, 1920, 1040, 0.0),
            (0.0, 0.0, 1920.0, 1040.0)
        );
        assert_eq!(
            work_area_rect_to_logical(0, 0, 1920, 1040, f32::NAN),
            (0.0, 0.0, 1920.0, 1040.0)
        );
        assert_eq!(
            logical_window_rect_to_physical(100.0, 200.0, 344.0, 276.0, 0.0),
            (100, 200, 344, 276)
        );
    }

    #[test]
    fn hud_region_contains_point_handles_inside_outside_and_rounded_corners() {
        let pill = HudRegionRect {
            x: 120.0,
            y: 234.0,
            width: 104.0,
            height: 32.0,
            corner_radius: 12.0,
        };

        // Center and edges inside pill
        assert!(hud_region_contains_point(&pill, 172.0, 250.0));
        assert!(hud_region_contains_point(&pill, 132.0, 234.0));
        assert!(hud_region_contains_point(&pill, 120.0, 250.0));

        // Transparent area outside pill
        assert!(!hud_region_contains_point(&pill, 10.0, 10.0));
        assert!(!hud_region_contains_point(&pill, 119.5, 250.0));
        assert!(!hud_region_contains_point(&pill, 224.5, 250.0));
        assert!(!hud_region_contains_point(&pill, 172.0, 233.5));
        assert!(!hud_region_contains_point(&pill, 172.0, 266.5));

        // Outer corner cutout outside the 12px rounded arc -> transparent
        assert!(!hud_region_contains_point(&pill, 121.0, 235.0));
        assert!(!hud_region_contains_point(&pill, 223.0, 265.0));
        // Point inside the rounded corner arc -> interactive
        assert!(hud_region_contains_point(&pill, 126.0, 240.0));

        // Degenerate/NaN inputs never hit
        assert!(!hud_region_contains_point(&pill, f32::NAN, 250.0));
        let empty = HudRegionRect {
            width: 0.0,
            ..pill
        };
        assert!(!hud_region_contains_point(&empty, 120.0, 250.0));
    }

    #[test]
    fn hud_regions_hit_test_physical_accounts_for_per_monitor_dpi() {
        let regions = [
            HudRegionRect {
                x: 120.0,
                y: 234.0,
                width: 104.0,
                height: 32.0,
                corner_radius: 12.0,
            },
            HudRegionRect {
                x: 16.0,
                y: 40.0,
                width: 312.0,
                height: 186.0,
                corner_radius: 12.0,
            },
        ];

        for dpi in [96.0_f32, 120.0, 144.0, 192.0] {
            let scale = dpi / 96.0;
            // Inside bottom pill
            assert!(
                hud_regions_hit_test_physical(
                    &regions,
                    (172.0 * scale).round() as i32,
                    (250.0 * scale).round() as i32,
                    dpi,
                ),
                "dpi={dpi} bottom pill center should hit"
            );
            // Inside history card
            assert!(
                hud_regions_hit_test_physical(
                    &regions,
                    (150.0 * scale).round() as i32,
                    (120.0 * scale).round() as i32,
                    dpi,
                ),
                "dpi={dpi} history card center should hit"
            );
            // Transparent gap between history card (bottom 226) and bottom pill (top 234)
            assert!(
                !hud_regions_hit_test_physical(
                    &regions,
                    (172.0 * scale).round() as i32,
                    (230.0 * scale).round() as i32,
                    dpi,
                ),
                "dpi={dpi} transparent gap should pass through"
            );
            // Transparent margin outside both containers
            assert!(
                !hud_regions_hit_test_physical(
                    &regions,
                    (5.0 * scale).round() as i32,
                    (5.0 * scale).round() as i32,
                    dpi,
                ),
                "dpi={dpi} outer margin should pass through"
            );
        }

        // Empty region list is always click-through
        assert!(!hud_regions_hit_test_physical(&[], 172, 250, 96.0));
    }

    #[test]
    fn post_present_reveal_state_waits_for_first_transparent_present() {
        // Case 1: UI thread stalled beyond 16ms so reveal is requested before first Present().
        let mut stalled = HudPostPresentRevealState::default();
        assert!(
            !stalled.request_reveal(),
            "must not reveal before first transparent Present()"
        );
        assert!(!stalled.revealed);
        assert!(
            stalled.on_transparent_present(),
            "first transparent Present() must trigger deferred reveal"
        );
        assert!(stalled.revealed);
        // Subsequent presents or reveal requests are no-ops.
        assert!(!stalled.on_transparent_present());
        assert!(!stalled.request_reveal());

        // Case 2: Initial hidden WM_PAINT presents transparent frame before tick 1 requests reveal.
        let mut fast = HudPostPresentRevealState::default();
        assert!(
            !fast.on_transparent_present(),
            "present before reveal request must wait for reveal request"
        );
        assert!(fast.has_presented);
        assert!(!fast.revealed);
        assert!(
            fast.request_reveal(),
            "reveal request after transparent Present() posts reveal immediately"
        );
        assert!(fast.revealed);
        assert!(!fast.request_reveal());
        assert!(!fast.on_transparent_present());
    }

    #[test]
    fn compiled_shortcuts_precompile_default_and_custom_bindings() {
        let mut shortcuts = VoiceTypingShortcuts::default();
        shortcuts
            .hands_free
            .push(ShortcutBinding::single(["left Alt", "F9"]));
        let compiled = CompiledShortcuts::compile(&shortcuts);

        assert_eq!(compiled.hold_to_talk.len(), 1);
        assert_eq!(compiled.hold_to_talk[0].as_ref(), &[VK_LCONTROL, 0x20]);
        assert_eq!(compiled.hands_free_sequences.len(), 1);
        assert_eq!(
            compiled.hands_free_sequences[0].0.as_ref(),
            &[VK_LCONTROL, 0x20]
        );
        assert_eq!(
            compiled.hands_free_sequences[0].1.as_ref(),
            &[VK_LCONTROL, 0x20]
        );
        assert_eq!(compiled.hands_free_single.len(), 1);
        assert_eq!(compiled.hands_free_single[0].as_ref(), &[VK_LMENU, 0x78]);
        assert_eq!(compiled.cancel_voice_typing.len(), 1);
        assert_eq!(compiled.cancel_voice_typing[0].as_ref(), &[0x1B]);
        assert_eq!(compiled.paste_last_dictation.len(), 1);
        assert_eq!(
            compiled.paste_last_dictation[0].as_ref(),
            &[VK_LSHIFT, VK_LMENU, 0x5A]
        );
        assert_eq!(compiled.open_history.len(), 1);
        assert_eq!(
            compiled.open_history[0].as_ref(),
            &[VK_LSHIFT, VK_LMENU, 0x48]
        );
    }

    #[test]
    fn hook_state_handles_hold_repeat_double_tap_cancel_and_keyup_without_shortcuts() {
        let compiled = CompiledShortcuts::default();
        let mut st = HookState::default();
        let t0 = Instant::now();

        // Press Left Ctrl + Space -> HoldStart (swallowed)
        assert_eq!(
            st.handle_key_down(VK_LCONTROL, t0, false, &compiled),
            (false, None)
        );
        assert_eq!(
            st.handle_key_down(0x20, t0 + Duration::from_millis(10), false, &compiled),
            (true, Some(VoiceTypingHotkeyEvent::HoldStart))
        );
        assert!(st.holding_chord.is_some());

        // Key repeat of Space while holding -> swallowed, no new event
        assert_eq!(
            st.handle_key_down(0x20, t0 + Duration::from_millis(80), true, &compiled),
            (true, None)
        );

        // Quick release of Space -> HoldRelease (does not require CompiledShortcuts)
        assert_eq!(
            st.handle_key_up(0x20, t0 + Duration::from_millis(150)),
            Some(VoiceTypingHotkeyEvent::HoldRelease)
        );
        assert!(st.holding_chord.is_none());
        assert!(st.last_tap.is_some());

        // Second tap of Space within 420ms while Ctrl still held -> HandsFreeToggle
        assert_eq!(
            st.handle_key_down(0x20, t0 + Duration::from_millis(250), false, &compiled),
            (true, Some(VoiceTypingHotkeyEvent::HandsFreeToggle))
        );
        assert_eq!(st.handle_key_up(0x20, t0 + Duration::from_millis(280)), None);
        assert_eq!(
            st.handle_key_up(VK_LCONTROL, t0 + Duration::from_millis(290)),
            None
        );

        // Esc while dictating -> Cancel
        assert_eq!(
            st.handle_key_down(0x1B, t0 + Duration::from_millis(400), true, &compiled),
            (true, Some(VoiceTypingHotkeyEvent::Cancel))
        );
        assert_eq!(st.handle_key_up(0x1B, t0 + Duration::from_millis(420)), None);

        // Esc when not dictating -> not swallowed
        assert_eq!(
            st.handle_key_down(0x1B, t0 + Duration::from_millis(500), false, &compiled),
            (false, None)
        );
    }

    #[test]
    fn uia_props_indicate_editable_matches_expected_truth_table() {
        assert!(uia_props_indicate_editable(None, true, false, true));
        assert!(uia_props_indicate_editable(
            Some(UIA_EDIT_CONTROL_TYPE_ID),
            false,
            false,
            false
        ));
        assert!(!uia_props_indicate_editable(
            Some(UIA_EDIT_CONTROL_TYPE_ID),
            false,
            false,
            true
        ));
        assert!(uia_props_indicate_editable(
            Some(UIA_COMBO_BOX_CONTROL_TYPE_ID),
            false,
            false,
            false
        ));
        assert!(uia_props_indicate_editable(Some(50000), false, true, false));
        assert!(!uia_props_indicate_editable(Some(50000), false, true, true));
        assert!(!uia_props_indicate_editable(
            Some(50000),
            false,
            false,
            false
        ));
    }

    #[test]
    fn click_through_decision_across_100_to_200_dpi_and_lifecycle_states() {
        let waveform_pill = HudRegionRect {
            x: 132.0,
            y: 234.0,
            width: 80.0,
            height: 32.0,
            corner_radius: 12.0,
        };
        let history_card = HudRegionRect {
            x: 44.0,
            y: 40.0,
            width: 256.0,
            height: 186.0,
            corner_radius: 12.0,
        };
        let rects = [waveform_pill, history_card];

        for dpi in [96.0_f32, 120.0, 144.0, 192.0] {
            let scale = dpi / 96.0;

            // Inside waveform pill -> interactive (click-through = false)
            let inside_waveform = (
                (172.0 * scale).round() as i32,
                (250.0 * scale).round() as i32,
            );
            assert!(
                !should_hud_be_click_through_physical(&rects, Some(inside_waveform), dpi, false),
                "dpi={dpi}: cursor inside waveform pill must clear WS_EX_TRANSPARENT"
            );

            // Inside history card -> interactive (click-through = false)
            let inside_history = (
                (150.0 * scale).round() as i32,
                (120.0 * scale).round() as i32,
            );
            assert!(
                !should_hud_be_click_through_physical(&rects, Some(inside_history), dpi, false),
                "dpi={dpi}: cursor inside history card must clear WS_EX_TRANSPARENT"
            );

            // Transparent gap between history card and pill -> click-through = true
            let in_gap = (
                (172.0 * scale).round() as i32,
                (230.0 * scale).round() as i32,
            );
            assert!(
                should_hud_be_click_through_physical(&rects, Some(in_gap), dpi, false),
                "dpi={dpi}: transparent gap must set WS_EX_TRANSPARENT"
            );

            // Outer rounded corner cutout -> click-through = true
            let corner_cutout = (
                (133.0 * scale).round() as i32,
                (235.0 * scale).round() as i32,
            );
            assert!(
                should_hud_be_click_through_physical(&rects, Some(corner_cutout), dpi, false),
                "dpi={dpi}: outer rounded corner cutout must set WS_EX_TRANSPARENT"
            );

            // Closing HUD is always click-through even when cursor is inside a pill
            assert!(
                should_hud_be_click_through_physical(&rects, Some(inside_waveform), dpi, true),
                "dpi={dpi}: closing HUD must always be click-through"
            );

            // Empty regions or missing cursor are always click-through
            assert!(should_hud_be_click_through_physical(
                &[],
                Some(inside_waveform),
                dpi,
                false
            ));
            assert!(should_hud_be_click_through_physical(
                &rects, None, dpi, false
            ));
        }
    }

    #[test]
    fn stale_hwnd_guard_rejects_zero_mismatched_and_destroyed_windows() {
        assert!(is_matching_active_hud_hwnd(0x1234, 0x1234, true));
        assert!(!is_matching_active_hud_hwnd(0, 0, true));
        assert!(!is_matching_active_hud_hwnd(0x1234, 0, true));
        assert!(!is_matching_active_hud_hwnd(0x1234, 0x5678, true));
        assert!(!is_matching_active_hud_hwnd(0x1234, 0x1234, false));
    }

    #[test]
    fn initial_position_gate_defers_reveal_until_positioning_completes() {
        // Case 1: Reveal requested before deferred initial positioning completes
        let mut gate = HudInitialPositionGate::default();
        assert!(!gate.on_reveal_requested());
        assert!(gate.reveal_waiting);
        assert!(gate.on_initial_position_completed());
        assert!(gate.initial_positioned);
        assert!(!gate.reveal_waiting);
        // Subsequent reveal requests pass through immediately
        assert!(gate.on_reveal_requested());

        // Case 2: Initial positioning completes before reveal is requested
        let mut fast = HudInitialPositionGate::default();
        assert!(!fast.on_initial_position_completed());
        assert!(fast.on_reveal_requested());
    }

    #[test]
    fn deferred_hidden_draw_queue_deduplicates_and_filters_hidden_registered_windows() {
        let mut q = DeferredHiddenDrawQueue::default();

        // Ignore null, unregistered, and already-visible windows
        q.defer_if_hidden_registered(0, true, false);
        q.defer_if_hidden_registered(0x1001, false, false);
        q.defer_if_hidden_registered(0x1002, true, true);
        assert!(q.drain_for_retry().is_empty());

        // Deduplicate repeated deferred hidden draws for the same HWND
        q.defer_if_hidden_registered(0x2001, true, false);
        q.defer_if_hidden_registered(0x2001, true, false);
        q.defer_if_hidden_registered(0x2002, true, false);
        q.defer_if_hidden_registered(0x2001, true, false);

        assert_eq!(q.drain_for_retry(), vec![0x2001, 0x2002]);
        assert!(q.drain_for_retry().is_empty());
    }

    #[test]
    fn bounded_fallback_reveal_retries_force_update_and_breaks_deadlock_once() {
        // Case 1: Repeated reveal requests before Present() post force-update each time,
        // arm the 250ms fallback timer only once, and fallback timer breaks the deadlock once.
        let mut deadlocked = HudPostPresentRevealState::default();
        assert_eq!(
            deadlocked.request_reveal_action(),
            BoundedRevealAction::ForceUpdate {
                arm_fallback_timer: true
            }
        );
        assert!(deadlocked.fallback_timer_armed);
        assert_eq!(
            deadlocked.request_reveal_action(),
            BoundedRevealAction::ForceUpdate {
                arm_fallback_timer: false
            }
        );
        assert_eq!(
            deadlocked.on_fallback_timer(),
            BoundedRevealAction::PostReveal {
                cancel_fallback_timer: false
            }
        );
        assert!(deadlocked.revealed);
        assert!(!deadlocked.fallback_timer_armed);
        // Further timer fires, presents, or reveal requests are no-ops.
        assert_eq!(deadlocked.on_fallback_timer(), BoundedRevealAction::None);
        assert_eq!(
            deadlocked.on_transparent_present_action(),
            BoundedRevealAction::None
        );
        assert_eq!(
            deadlocked.request_reveal_action(),
            BoundedRevealAction::None
        );

        // Case 2: Transparent Present() arrives before 250ms fallback -> cancels timer & reveals.
        let mut recovered = HudPostPresentRevealState::default();
        assert_eq!(
            recovered.request_reveal_action(),
            BoundedRevealAction::ForceUpdate {
                arm_fallback_timer: true
            }
        );
        assert_eq!(
            recovered.on_transparent_present_action(),
            BoundedRevealAction::PostReveal {
                cancel_fallback_timer: true
            }
        );
        assert!(recovered.revealed);
        assert!(!recovered.fallback_timer_armed);
        assert_eq!(recovered.on_fallback_timer(), BoundedRevealAction::None);
    }

    #[test]
    fn post_present_reveal_state_invalidates_has_presented_on_unrevealed_resize() {
        // Case 1: Pre-resize present -> swap-chain resize -> reveal requested -> post-resize present.
        let mut state = HudPostPresentRevealState::default();
        assert_eq!(
            state.on_transparent_present_action(),
            BoundedRevealAction::None
        );
        assert!(state.has_presented);
        assert!(!state.revealed);

        assert_eq!(state.on_resize_action(), BoundedRevealAction::None);
        assert!(!state.has_presented);
        assert!(!state.revealed);
        assert!(!state.fallback_timer_armed);

        // Reveal requested after resize must force-update and arm fallback timer instead of
        // revealing the newly allocated blank swap-chain buffer.
        assert_eq!(
            state.request_reveal_action(),
            BoundedRevealAction::ForceUpdate {
                arm_fallback_timer: true
            }
        );
        assert!(state.reveal_requested);
        assert!(!state.revealed);
        assert!(state.fallback_timer_armed);

        // Post-resize transparent present reveals and cancels the armed fallback timer.
        assert_eq!(
            state.on_transparent_present_action(),
            BoundedRevealAction::PostReveal {
                cancel_fallback_timer: true
            }
        );
        assert!(state.has_presented);
        assert!(state.revealed);
        assert!(!state.fallback_timer_armed);

        // Case 2: Already-revealed window ignores resize invalidation and preserves `has_presented`.
        assert_eq!(state.on_resize_action(), BoundedRevealAction::None);
        assert!(state.has_presented);
        assert!(state.revealed);
        assert!(!state.fallback_timer_armed);
        assert_eq!(
            state.on_transparent_present_action(),
            BoundedRevealAction::None
        );

        // Case 3: Resize while reveal is already requested triggers forced update without
        // re-arming an already armed fallback timer, or arms it if unarmed.
        let mut reveal_then_resize = HudPostPresentRevealState::default();
        assert_eq!(
            reveal_then_resize.request_reveal_action(),
            BoundedRevealAction::ForceUpdate {
                arm_fallback_timer: true
            }
        );
        assert_eq!(
            reveal_then_resize.on_resize_action(),
            BoundedRevealAction::ForceUpdate {
                arm_fallback_timer: false
            }
        );
        assert!(!reveal_then_resize.has_presented);
        assert!(reveal_then_resize.fallback_timer_armed);
        assert_eq!(
            reveal_then_resize.on_transparent_present_action(),
            BoundedRevealAction::PostReveal {
                cancel_fallback_timer: true
            }
        );

        let mut unarmed_reveal_resize = HudPostPresentRevealState {
            has_presented: true,
            reveal_requested: true,
            revealed: false,
            fallback_timer_armed: false,
        };
        assert_eq!(
            unarmed_reveal_resize.on_resize_action(),
            BoundedRevealAction::ForceUpdate {
                arm_fallback_timer: true
            }
        );
        assert!(!unarmed_reveal_resize.has_presented);
        assert!(unarmed_reveal_resize.fallback_timer_armed);
        assert_eq!(
            unarmed_reveal_resize.on_fallback_timer(),
            BoundedRevealAction::PostReveal {
                cancel_fallback_timer: false
            }
        );
        assert!(unarmed_reveal_resize.revealed);
        assert!(!unarmed_reveal_resize.fallback_timer_armed);
    }

    #[test]
    fn hud_pointer_hook_lifecycle_transitions_install_and_unhook_strictly_when_click_through() {
        // Closed HUD -> never install hook.
        assert!(!should_hud_pointer_hook_be_installed(
            0,
            false,
            HudClickThroughState::Transparent
        ));
        assert_eq!(
            hud_pointer_hook_sync_action(false, false),
            HudPointerHookAction::None
        );

        // Open, not closing, click-through -> install hook.
        let wanted_open =
            should_hud_pointer_hook_be_installed(0x1234, false, HudClickThroughState::Transparent);
        assert!(wanted_open);
        assert_eq!(
            hud_pointer_hook_sync_action(false, wanted_open),
            HudPointerHookAction::Install
        );
        // Already installed & still wanted -> no-op.
        assert_eq!(
            hud_pointer_hook_sync_action(true, wanted_open),
            HudPointerHookAction::None
        );

        // Transition to interactive -> unhook immediately.
        let wanted_interactive =
            should_hud_pointer_hook_be_installed(0x1234, false, HudClickThroughState::Interactive);
        assert!(!wanted_interactive);
        assert_eq!(
            hud_pointer_hook_sync_action(true, wanted_interactive),
            HudPointerHookAction::Unhook
        );

        // Return to click-through -> reinstall hook.
        let wanted_again =
            should_hud_pointer_hook_be_installed(0x1234, false, HudClickThroughState::Transparent);
        assert!(wanted_again);
        assert_eq!(
            hud_pointer_hook_sync_action(false, wanted_again),
            HudPointerHookAction::Install
        );

        // Entering closing state -> unhook immediately even while WS_EX_TRANSPARENT is set.
        let wanted_closing =
            should_hud_pointer_hook_be_installed(0x1234, true, HudClickThroughState::Transparent);
        assert!(!wanted_closing);
        assert_eq!(
            hud_pointer_hook_sync_action(true, wanted_closing),
            HudPointerHookAction::Unhook
        );

        // Closed via clear_hud_window -> unhook and stay unhooked.
        let wanted_cleared =
            should_hud_pointer_hook_be_installed(0, false, HudClickThroughState::Unknown);
        assert!(!wanted_cleared);
        assert_eq!(
            hud_pointer_hook_sync_action(true, wanted_cleared),
            HudPointerHookAction::Unhook
        );
    }

    #[test]
    fn hud_pointer_entry_detection_respects_geometry_dpi_and_pending_dedup() {
        let rects = [
            HudRegionRect {
                x: 100.0,
                y: 234.0,
                width: 144.0,
                height: 30.0,
                corner_radius: 12.0,
            },
            HudRegionRect {
                x: 12.0,
                y: 44.0,
                width: 320.0,
                height: 180.0,
                corner_radius: 12.0,
            },
        ];

        for dpi in [96.0_f32, 120.0, 144.0, 192.0] {
            let scale = dpi / 96.0;
            let inside_pill = (
                (172.0 * scale).round() as i32,
                (249.0 * scale).round() as i32,
            );
            let inside_history = (
                (160.0 * scale).round() as i32,
                (120.0 * scale).round() as i32,
            );
            let in_gap = (
                (172.0 * scale).round() as i32,
                (229.0 * scale).round() as i32,
            );
            let corner_cutout = (
                (101.0 * scale).round() as i32,
                (235.0 * scale).round() as i32,
            );

            assert!(should_trigger_hud_pointer_entry(
                0xBEEF,
                false,
                HudClickThroughState::Transparent,
                false,
                &rects,
                inside_pill.0,
                inside_pill.1,
                dpi,
            ));
            assert!(should_trigger_hud_pointer_entry(
                0xBEEF,
                false,
                HudClickThroughState::Transparent,
                false,
                &rects,
                inside_history.0,
                inside_history.1,
                dpi,
            ));

            // Transparent gap and rounded corner cutout do not trigger entry.
            assert!(!should_trigger_hud_pointer_entry(
                0xBEEF,
                false,
                HudClickThroughState::Transparent,
                false,
                &rects,
                in_gap.0,
                in_gap.1,
                dpi,
            ));
            assert!(!should_trigger_hud_pointer_entry(
                0xBEEF,
                false,
                HudClickThroughState::Transparent,
                false,
                &rects,
                corner_cutout.0,
                corner_cutout.1,
                dpi,
            ));

            // Pending entry, interactive state, closing state, or empty rects suppress trigger.
            assert!(!should_trigger_hud_pointer_entry(
                0xBEEF,
                false,
                HudClickThroughState::Transparent,
                true,
                &rects,
                inside_pill.0,
                inside_pill.1,
                dpi,
            ));
            assert!(!should_trigger_hud_pointer_entry(
                0xBEEF,
                false,
                HudClickThroughState::Interactive,
                false,
                &rects,
                inside_pill.0,
                inside_pill.1,
                dpi,
            ));
            assert!(!should_trigger_hud_pointer_entry(
                0xBEEF,
                true,
                HudClickThroughState::Transparent,
                false,
                &rects,
                inside_pill.0,
                inside_pill.1,
                dpi,
            ));
            assert!(!should_trigger_hud_pointer_entry(
                0xBEEF,
                false,
                HudClickThroughState::Transparent,
                false,
                &[],
                inside_pill.0,
                inside_pill.1,
                dpi,
            ));
        }
    }

    #[test]
    fn hud_screen_bounds_covers_multi_dpi_regions_and_rejects_off_hud_points() {
        let rects = [
            HudRegionRect {
                x: 100.0,
                y: 234.0,
                width: 144.0,
                height: 30.0,
                corner_radius: 12.0,
            },
            HudRegionRect {
                x: 12.0,
                y: 44.0,
                width: 320.0,
                height: 180.0,
                corner_radius: 12.0,
            },
        ];
        let origin_x = 1200;
        let origin_y = 700;

        for dpi in [96.0_f32, 120.0, 144.0, 192.0] {
            let bounds = compute_hud_screen_bounds(origin_x, origin_y, dpi, &rects);
            assert!(!bounds.is_empty());
            assert_eq!(bounds.dpi, dpi);

            let scale = dpi / 96.0;
            // Union logical extent is x: [12, 332], y: [44, 264] with 1px padding.
            assert_eq!(bounds.left, origin_x + (12.0 * scale).floor() as i32 - 1);
            assert_eq!(bounds.top, origin_y + (44.0 * scale).floor() as i32 - 1);
            assert_eq!(bounds.right, origin_x + (332.0 * scale).ceil() as i32 + 1);
            assert_eq!(bounds.bottom, origin_y + (264.0 * scale).ceil() as i32 + 1);

            // Every point inside either HUD region must be accepted by the screen AABB.
            let inside_pill_client = (
                (172.0 * scale).round() as i32,
                (249.0 * scale).round() as i32,
            );
            let inside_history_client = (
                (160.0 * scale).round() as i32,
                (120.0 * scale).round() as i32,
            );
            assert!(hud_regions_hit_test_physical(
                &rects,
                inside_pill_client.0,
                inside_pill_client.1,
                dpi,
            ));
            assert!(hud_screen_bounds_contains_point(
                bounds,
                origin_x + inside_pill_client.0,
                origin_y + inside_pill_client.1,
            ));
            assert!(hud_screen_bounds_contains_point(
                bounds,
                origin_x + inside_history_client.0,
                origin_y + inside_history_client.1,
            ));

            // Off-HUD points outside the padded AABB are rejected immediately.
            assert!(!hud_screen_bounds_contains_point(
                bounds,
                bounds.left - 1,
                bounds.top,
            ));
            assert!(!hud_screen_bounds_contains_point(
                bounds,
                bounds.right + 1,
                bounds.bottom,
            ));
            assert!(!hud_screen_bounds_contains_point(
                bounds,
                bounds.left,
                bounds.top - 1,
            ));
            assert!(!hud_screen_bounds_contains_point(
                bounds,
                bounds.right,
                bounds.bottom + 1,
            ));
            assert!(!hud_screen_bounds_contains_point(bounds, 0, 0));
        }
    }

    #[test]
    fn hud_screen_bounds_handles_negative_multi_monitor_coordinates() {
        let rects = [HudRegionRect {
            x: 100.0,
            y: 234.0,
            width: 144.0,
            height: 30.0,
            corner_radius: 12.0,
        }];
        let origin_x = -1920;
        let origin_y = -600;
        let dpi = 120.0; // 1.25x

        let bounds = compute_hud_screen_bounds(origin_x, origin_y, dpi, &rects);
        assert!(!bounds.is_empty());
        assert_eq!(bounds.left, -1920 + 125 - 1);
        assert_eq!(bounds.top, -600 + 292 - 1);
        assert_eq!(bounds.right, -1920 + 305 + 1);
        assert_eq!(bounds.bottom, -600 + 330 + 1);

        assert!(hud_screen_bounds_contains_point(bounds, -1700, -290));
        assert!(!hud_screen_bounds_contains_point(bounds, -1920, -600));
        assert!(!hud_screen_bounds_contains_point(bounds, 100, 100));
    }

    #[test]
    fn hud_screen_bounds_empty_and_invalid_regions_reject_all_points() {
        let empty = compute_hud_screen_bounds(500, 500, 144.0, &[]);
        assert!(empty.is_empty());
        assert_eq!(empty.dpi, 144.0);
        assert!(!hud_screen_bounds_contains_point(empty, 0, 0));
        assert!(!hud_screen_bounds_contains_point(empty, 500, 500));

        let invalid = [
            HudRegionRect {
                x: f32::NAN,
                y: 0.0,
                width: 100.0,
                height: 50.0,
                corner_radius: 0.0,
            },
            HudRegionRect {
                x: 10.0,
                y: 10.0,
                width: 0.0,
                height: 50.0,
                corner_radius: 0.0,
            },
        ];
        let invalid_bounds = compute_hud_screen_bounds(100, 200, 96.0, &invalid);
        assert!(invalid_bounds.is_empty());
        assert!(!hud_screen_bounds_contains_point(invalid_bounds, 100, 200));
    }

    #[test]
    fn hud_screen_bounds_one_pixel_margin_prevents_fractional_dpi_edge_clipping() {
        // Fractional logical edges at 125% (120 DPI) and 150% (144 DPI):
        // x=10.3 * 1.25 = 12.875, right=20.7 * 1.25 = 25.875.
        let rect = HudRegionRect {
            x: 10.3,
            y: 20.3,
            width: 10.4,
            height: 10.4,
            corner_radius: 0.0,
        };
        let origin_x = 300;
        let origin_y = 400;

        for dpi in [120.0_f32, 144.0, 168.0] {
            let bounds = compute_hud_screen_bounds(origin_x, origin_y, dpi, &[rect]);
            // Exhaustively scan physical client pixels around the rect: every pixel that
            // passes exact `hud_regions_hit_test_physical` MUST pass `hud_screen_bounds_contains_point`.
            for cy in 20..=70 {
                for cx in 10..=50 {
                    if hud_regions_hit_test_physical(&[rect], cx, cy, dpi) {
                        assert!(
                            hud_screen_bounds_contains_point(
                                bounds,
                                origin_x + cx,
                                origin_y + cy,
                            ),
                            "screen bounds clipped valid hit-test point ({cx}, {cy}) at dpi={dpi}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn atomic_hud_screen_bounds_seqlock_lifecycle_and_non_blocking_writer_guard() {
        let cache = AtomicHudScreenBounds::new();
        assert_eq!(cache.load(), None);
        assert_eq!(cache.origin_and_dpi(), None);

        let rect = HudRegionRect {
            x: 100.0,
            y: 234.0,
            width: 144.0,
            height: 30.0,
            corner_radius: 12.0,
        };
        let bounds = compute_hud_screen_bounds(1000, 500, 144.0, &[rect]);
        cache.store(1000, 500, bounds);
        assert_eq!(cache.load(), Some(bounds));
        assert_eq!(cache.origin_and_dpi(), Some((1000, 500, 144.0)));

        // Region update with empty rects keeps origin+DPI valid while publishing an empty AABB.
        let (ox, oy, dpi) = cache.origin_and_dpi().unwrap();
        let empty = compute_hud_screen_bounds(ox, oy, dpi, &[]);
        cache.store(ox, oy, empty);
        let loaded = cache.load().unwrap();
        assert!(loaded.is_empty());
        assert!(!hud_screen_bounds_contains_point(loaded, 1150, 850));

        // Simulated concurrent writer (odd sequence number) returns None without blocking.
        cache.seq.fetch_add(1, Ordering::AcqRel);
        assert_eq!(cache.load(), None);
        assert_eq!(cache.origin_and_dpi(), None);
        cache.seq.fetch_add(1, Ordering::AcqRel);
        assert!(cache.load().is_some());

        // Reset invalidates cache without resetting sequence counter to 0 (no ABA).
        cache.reset();
        assert_eq!(cache.load(), None);
        assert_eq!(cache.origin_and_dpi(), None);
        assert!(cache.seq.load(Ordering::Acquire) > 0);
    }

    #[test]
    fn synthetic_mouse_sync_triggers_only_on_click_through_to_interactive_transition() {
        // Transparent -> Interactive while open: triggers synthetic WM_MOUSEMOVE + WM_SETCURSOR.
        assert!(should_post_synthetic_mouse_sync(
            HudClickThroughState::Transparent,
            false,
            false
        ));
        // Unknown -> Interactive while open: triggers sync.
        assert!(should_post_synthetic_mouse_sync(
            HudClickThroughState::Unknown,
            false,
            false
        ));
        // Already Interactive -> Interactive: no redundant synthetic mouse sync.
        assert!(!should_post_synthetic_mouse_sync(
            HudClickThroughState::Interactive,
            false,
            false
        ));
        // Interactive -> Transparent: never triggers synthetic mouse sync or wakes GPUI renders.
        assert!(!should_post_synthetic_mouse_sync(
            HudClickThroughState::Interactive,
            true,
            false
        ));
        // Closing HUD never triggers synthetic mouse sync.
        assert!(!should_post_synthetic_mouse_sync(
            HudClickThroughState::Transparent,
            false,
            true
        ));
    }

    #[test]
    fn synthetic_mouse_and_set_cursor_lparam_packing_round_trips_signed_coords() {
        let lp = pack_mouse_lparam(256, 180);
        assert_eq!((lp & 0xFFFF) as i16, 256);
        assert_eq!(((lp >> 16) & 0xFFFF) as i16, 180);

        let neg = pack_mouse_lparam(-12, -34);
        assert_eq!((neg & 0xFFFF) as i16, -12);
        assert_eq!(((neg >> 16) & 0xFFFF) as i16, -34);

        let clamped = pack_mouse_lparam(i32::MAX, i32::MIN);
        assert_eq!((clamped & 0xFFFF) as i16, i16::MAX);
        assert_eq!(((clamped >> 16) & 0xFFFF) as i16, i16::MIN);

        let cursor_lp = pack_set_cursor_lparam(1, 0x0200);
        assert_eq!((cursor_lp & 0xFFFF) as u16, 1);
        assert_eq!(((cursor_lp >> 16) & 0xFFFF) as u16, 0x0200);
    }

    #[test]
    fn macos_keycodes_map_to_canonical_vks_for_shortcuts() {
        // Modifiers (left/right Ctrl, Shift, Option, Command)
        assert_eq!(macos_keycode_to_vk(0x3B), Some(VK_LCONTROL));
        assert_eq!(macos_keycode_to_vk(0x3E), Some(VK_RCONTROL));
        assert_eq!(macos_keycode_to_vk(0x38), Some(VK_LSHIFT));
        assert_eq!(macos_keycode_to_vk(0x3C), Some(VK_RSHIFT));
        assert_eq!(macos_keycode_to_vk(0x3A), Some(VK_LMENU));
        assert_eq!(macos_keycode_to_vk(0x3D), Some(VK_RMENU));
        assert_eq!(macos_keycode_to_vk(0x37), Some(VK_LWIN));
        assert_eq!(macos_keycode_to_vk(0x36), Some(VK_RWIN));

        // Common shortcut keys (Space, Esc, Z, H, V, F12)
        assert_eq!(macos_keycode_to_vk(0x31), key_label_to_vk("Space"));
        assert_eq!(macos_keycode_to_vk(0x35), key_label_to_vk("Esc"));
        assert_eq!(macos_keycode_to_vk(0x06), key_label_to_vk("Z"));
        assert_eq!(macos_keycode_to_vk(0x04), key_label_to_vk("H"));
        assert_eq!(macos_keycode_to_vk(0x09), key_label_to_vk("V"));
        assert_eq!(macos_keycode_to_vk(0x6F), key_label_to_vk("F12"));
        assert_eq!(macos_keycode_to_vk(0xFFFF), None);
    }

    #[test]
    fn macos_modifier_flags_distinguish_left_and_right_press_release() {
        const CG_FLAG_CONTROL: u64 = 1 << 18;
        const CG_FLAG_COMMAND: u64 = 1 << 20;
        const NX_DEVICELCTL: u64 = 0x0000_0001;
        const NX_DEVICERCTL: u64 = 0x0000_2000;
        const NX_DEVICELCMD: u64 = 0x0000_0008;

        // Left Ctrl down, Right Ctrl up
        assert_eq!(
            macos_modifier_flag_is_down(0x3B, CG_FLAG_CONTROL | NX_DEVICELCTL),
            Some(true)
        );
        assert_eq!(
            macos_modifier_flag_is_down(0x3E, CG_FLAG_CONTROL | NX_DEVICELCTL),
            Some(false)
        );
        // Right Ctrl down while Left Ctrl is also down
        assert_eq!(
            macos_modifier_flag_is_down(0x3E, CG_FLAG_CONTROL | NX_DEVICELCTL | NX_DEVICERCTL),
            Some(true)
        );
        // Generic flag without device bits falls back to pressed
        assert_eq!(
            macos_modifier_flag_is_down(0x37, CG_FLAG_COMMAND),
            Some(true)
        );
        // Generic flag cleared -> released
        assert_eq!(macos_modifier_flag_is_down(0x37, NX_DEVICELCMD), Some(false));
        // Non-modifier keycode returns None
        assert_eq!(macos_modifier_flag_is_down(0x31, CG_FLAG_CONTROL), None);
    }

    #[test]
    fn macos_ax_element_editability_classification() {
        // Native text inputs
        assert!(ax_element_indicates_editable(
            Some("AXTextField"),
            None,
            None,
            false
        ));
        assert!(ax_element_indicates_editable(
            Some("AXTextArea"),
            None,
            None,
            false
        ));
        assert!(ax_element_indicates_editable(
            Some("AXComboBox"),
            None,
            None,
            false
        ));
        assert!(ax_element_indicates_editable(
            Some("AXGroup"),
            Some("AXSearchField"),
            None,
            false
        ));
        // Explicit AXEditable overrides role
        assert!(ax_element_indicates_editable(
            Some("AXWebArea"),
            None,
            Some(true),
            false
        ));
        assert!(!ax_element_indicates_editable(
            Some("AXTextField"),
            None,
            Some(false),
            true
        ));
        // Value settable indicates editable custom control
        assert!(ax_element_indicates_editable(
            Some("AXGroup"),
            None,
            None,
            true
        ));
        // Read-only / desktop / non-input elements
        assert!(!ax_element_indicates_editable(
            Some("AXStaticText"),
            None,
            None,
            false
        ));
        assert!(!ax_element_indicates_editable(
            Some("AXScrollArea"),
            None,
            None,
            false
        ));
        assert!(!ax_element_indicates_editable(None, None, None, false));
    }

    #[test]
    fn appkit_and_gpui_coordinate_conversions_round_trip_single_and_multi_monitor() {
        // Primary 1440x900 display with 25px menu bar and 70px bottom Dock:
        // AppKit visibleFrame = (0, 70, 1440, 805)
        let primary_h = 900.0;
        let gpui_work = appkit_rect_to_gpui(0.0, 70.0, 1440.0, 805.0, primary_h);
        assert_eq!(gpui_work, (0.0, 25.0, 1440.0, 805.0));

        // HUD placed 6px above bottom of work area: y = 25 + 805 - 276 - 6 = 548
        let (ax, ay, aw, ah) = gpui_rect_to_appkit(548.0, 548.0, 344.0, 276.0, primary_h);
        assert_eq!((ax, ay, aw, ah), (548.0, 76.0, 344.0, 276.0));

        // Secondary 1920x1080 display to the right (y=0 bottom-aligned, 25px menu bar)
        let sec_gpui = appkit_rect_to_gpui(1440.0, 0.0, 1920.0, 1055.0, primary_h);
        assert_eq!(sec_gpui, (1440.0, -155.0, 1920.0, 1055.0));
        let sec_back = gpui_rect_to_appkit(sec_gpui.0, sec_gpui.1, sec_gpui.2, sec_gpui.3, primary_h);
        assert_eq!(sec_back, (1440.0, 0.0, 1920.0, 1055.0));

        // Mouse point in AppKit screen space converted to HUD-local top-left space
        // Top-left corner of HUD window (win_x=548, win_y=76, win_h=276) is AppKit (548, 352)
        assert_eq!(appkit_mouse_to_hud_local(548.0, 352.0, 548.0, 76.0, 276.0), (0.0, 0.0));
        // Bottom-right corner (win_w=344) is AppKit (892, 76) -> HUD local (344, 276)
        assert_eq!(appkit_mouse_to_hud_local(892.0, 76.0, 548.0, 76.0, 276.0), (344.0, 276.0));
    }

    #[test]
    fn macos_permissions_and_privacy_pane_urls() {
        let granted = MacOsVoiceTypingPermissions {
            accessibility_granted: true,
            input_monitoring_granted: true,
        };
        assert!(granted.all_granted());
        assert!(!granted.any_missing());

        let missing_ax = MacOsVoiceTypingPermissions {
            accessibility_granted: false,
            input_monitoring_granted: true,
        };
        assert!(!missing_ax.all_granted());
        assert!(missing_ax.any_missing());

        assert_eq!(
            MacOsPrivacyPane::Accessibility.settings_url(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
        );
        assert_eq!(
            MacOsPrivacyPane::InputMonitoring.settings_url(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"
        );

        set_test_macos_permissions(Some(missing_ax));
        assert_eq!(macos_voice_typing_permissions(), Some(missing_ax));
        set_test_macos_permissions(None);
    }
}
