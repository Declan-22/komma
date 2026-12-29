//! Voice typing configuration, shortcut bindings, and zero-dependency serialization.

/// Actions that can be bound to keyboard shortcuts for Voice typing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VoiceTypingAction {
    HoldToTalk,
    HandsFree,
    PasteLastDictation,
    OpenHistory,
    CancelVoiceTyping,
}

impl VoiceTypingAction {
    pub const ALL: [Self; 5] = [
        Self::HoldToTalk,
        Self::HandsFree,
        Self::PasteLastDictation,
        Self::OpenHistory,
        Self::CancelVoiceTyping,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::HoldToTalk => "hold_to_talk",
            Self::HandsFree => "hands_free",
            Self::PasteLastDictation => "paste_last_dictation",
            Self::OpenHistory => "open_history",
            Self::CancelVoiceTyping => "cancel_voice_typing",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "hold_to_talk" => Some(Self::HoldToTalk),
            "hands_free" => Some(Self::HandsFree),
            "paste_last_dictation" => Some(Self::PasteLastDictation),
            "open_history" => Some(Self::OpenHistory),
            "cancel_voice_typing" => Some(Self::CancelVoiceTyping),
            _ => None,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::HoldToTalk => "Hold to talk",
            Self::HandsFree => "Hands-free",
            Self::PasteLastDictation => "Paste last dictation",
            Self::OpenHistory => "Open history",
            Self::CancelVoiceTyping => "Cancel voice typing",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::HoldToTalk => "Hold to start voice typing. Release to finish.",
            Self::HandsFree => "Press to start voice typing. Press again to finish.",
            Self::PasteLastDictation => "Paste your last dictation again, in any app.",
            Self::OpenHistory => "Open your voice typing history, from any app.",
            Self::CancelVoiceTyping => "Stop voice typing without pasting.",
        }
    }
}

/// A simultaneous key combination (e.g. `["left Ctrl", "left Win"]` or `["Esc"]`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutChord {
    pub keys: Vec<String>,
}

impl ShortcutChord {
    pub fn new(keys: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            keys: keys.into_iter().map(Into::into).collect(),
        }
    }
}

/// A keyboard shortcut binding: 1 chord for a single press, or 2 chords for a
/// two-step sequence (e.g. double-tap `left Ctrl + left Win` then `left Ctrl + left Win`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutBinding {
    pub chords: Vec<ShortcutChord>,
}

impl ShortcutBinding {
    pub fn single(keys: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            chords: vec![ShortcutChord::new(keys)],
        }
    }

    pub fn sequence(chords: Vec<ShortcutChord>) -> Self {
        Self { chords }
    }
}

/// All persisted keyboard shortcuts for Voice typing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceTypingShortcuts {
    pub hold_to_talk: Vec<ShortcutBinding>,
    pub hands_free: Vec<ShortcutBinding>,
    pub paste_last_dictation: Vec<ShortcutBinding>,
    pub open_history: Vec<ShortcutBinding>,
    pub cancel_voice_typing: Vec<ShortcutBinding>,
}

impl Default for VoiceTypingShortcuts {
    fn default() -> Self {
        Self {
            hold_to_talk: vec![ShortcutBinding::single(["left Ctrl", "Space"])],
            hands_free: vec![ShortcutBinding::sequence(vec![
                ShortcutChord::new(["left Ctrl", "Space"]),
                ShortcutChord::new(["left Ctrl", "Space"]),
            ])],
            paste_last_dictation: vec![ShortcutBinding::single(["left Shift", "left Alt", "Z"])],
            open_history: vec![ShortcutBinding::single(["left Shift", "left Alt", "H"])],
            cancel_voice_typing: vec![ShortcutBinding::single(["Esc"])],
        }
    }
}

impl VoiceTypingShortcuts {
    pub fn bindings(&self, action: VoiceTypingAction) -> &[ShortcutBinding] {
        match action {
            VoiceTypingAction::HoldToTalk => &self.hold_to_talk,
            VoiceTypingAction::HandsFree => &self.hands_free,
            VoiceTypingAction::PasteLastDictation => &self.paste_last_dictation,
            VoiceTypingAction::OpenHistory => &self.open_history,
            VoiceTypingAction::CancelVoiceTyping => &self.cancel_voice_typing,
        }
    }

    pub fn bindings_mut(&mut self, action: VoiceTypingAction) -> &mut Vec<ShortcutBinding> {
        match action {
            VoiceTypingAction::HoldToTalk => &mut self.hold_to_talk,
            VoiceTypingAction::HandsFree => &mut self.hands_free,
            VoiceTypingAction::PasteLastDictation => &mut self.paste_last_dictation,
            VoiceTypingAction::OpenHistory => &mut self.open_history,
            VoiceTypingAction::CancelVoiceTyping => &mut self.cancel_voice_typing,
        }
    }

    /// Primary shortcut displayed on the Voice typing summary row ("Keyboard shortcuts").
    pub fn primary_start_binding(&self) -> Option<&ShortcutBinding> {
        self.hold_to_talk
            .first()
            .or_else(|| self.hands_free.first())
    }

    /// Returns the conflicting action if `candidate` is already bound anywhere
    /// (excluding `exclude`, e.g. the slot currently being edited).
    pub fn find_conflict(
        &self,
        candidate: &ShortcutBinding,
        exclude: Option<(VoiceTypingAction, usize)>,
    ) -> Option<VoiceTypingAction> {
        for action in VoiceTypingAction::ALL {
            for (idx, existing) in self.bindings(action).iter().enumerate() {
                if exclude == Some((action, idx)) {
                    continue;
                }
                if existing == candidate {
                    return Some(action);
                }
            }
        }
        None
    }

    /// Encode to a compact, human-readable string for SQLite `settings` storage.
    pub fn encode(&self) -> String {
        let mut lines = Vec::with_capacity(VoiceTypingAction::ALL.len());
        for action in VoiceTypingAction::ALL {
            let encoded_bindings: Vec<String> = self
                .bindings(action)
                .iter()
                .filter(|b| !b.chords.is_empty())
                .map(|binding| {
                    binding
                        .chords
                        .iter()
                        .filter(|c| !c.keys.is_empty())
                        .map(|chord| chord.keys.join("+"))
                        .collect::<Vec<_>>()
                        .join(">")
                })
                .filter(|s| !s.is_empty())
                .collect();
            lines.push(format!("{}={}", action.id(), encoded_bindings.join("|")));
        }
        lines.join("\n")
    }

    /// Decode from SQLite `settings` storage, falling back to defaults for any missing action.
    pub fn decode(raw: &str) -> Self {
        let mut out = Self::default();
        for line in raw.lines() {
            let Some((id, val)) = line.split_once('=') else {
                continue;
            };
            let Some(action) = VoiceTypingAction::from_id(id.trim()) else {
                continue;
            };
            let mut bindings = Vec::new();
            for part in val.split('|') {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                let chords: Vec<ShortcutChord> = part
                    .split('>')
                    .map(|chord_str| {
                        let keys: Vec<String> = chord_str
                            .split('+')
                            .map(|k| k.trim().to_string())
                            .filter(|k| !k.is_empty())
                            .collect();
                        ShortcutChord { keys }
                    })
                    .filter(|c| !c.keys.is_empty())
                    .collect();
                if !chords.is_empty() {
                    bindings.push(ShortcutBinding { chords });
                }
            }
            *out.bindings_mut(action) = bindings;
        }
        out
    }
}

/// Checks if a key chord conflicts with an existing Komma app or standard editing shortcut.
/// Returns the human-readable name of what that existing shortcut already does.
pub fn find_reserved_app_conflict(keys: &[String]) -> Option<&'static str> {
    let norm: Vec<String> = keys
        .iter()
        .map(|k| {
            let stripped = k
                .strip_prefix("left ")
                .or_else(|| k.strip_prefix("right "))
                .unwrap_or(k);
            stripped.to_ascii_lowercase()
        })
        .collect();
    let refs: Vec<&str> = norm.iter().map(String::as_str).collect();
    match refs.as_slice() {
        ["ctrl", "w"] | ["cmd", "w"] => Some("Close Tab"),
        ["ctrl", "n"] | ["cmd", "n"] => Some("New Meeting"),
        ["ctrl", "q"] | ["cmd", "q"] | ["alt", "f4"] => Some("Quit"),
        ["ctrl", "z"] | ["cmd", "z"] => Some("Undo"),
        ["ctrl", "shift", "z"] | ["cmd", "shift", "z"] | ["ctrl", "y"] => Some("Redo"),
        ["ctrl", "\\"] | ["cmd", "\\"] => Some("Toggle Sidebar"),
        ["ctrl", "j"] | ["cmd", "j"] => Some("Toggle Transcript"),
        ["ctrl", "shift", "t"] | ["cmd", "shift", "t"] => Some("Toggle Theme"),
        ["ctrl", "c"] | ["cmd", "c"] => Some("Copy"),
        ["ctrl", "v"] | ["cmd", "v"] => Some("Paste"),
        ["ctrl", "x"] | ["cmd", "x"] => Some("Cut"),
        ["ctrl", "a"] | ["cmd", "a"] => Some("Select All"),
        ["ctrl", "f"] | ["cmd", "f"] => Some("Find"),
        _ => None,
    }
}

/// Returns true if `key` is a standalone modifier key event (e.g. Windows/GPUI
/// emitting `KeyDownEvent { key: "control" }` when Ctrl is pressed).
pub fn is_modifier_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "control"
            | "ctrl"
            | "lcontrol"
            | "rcontrol"
            | "shift"
            | "lshift"
            | "rshift"
            | "alt"
            | "lalt"
            | "ralt"
            | "option"
            | "platform"
            | "super"
            | "meta"
            | "win"
            | "lwin"
            | "rwin"
            | "cmd"
            | "command"
    )
}

/// Format a GPUI key name into a clean display label for keycap pills.
pub fn format_gpui_key_label(key: &str) -> Option<String> {
    if is_modifier_key(key) {
        return None;
    }
    let label = match key {
        "escape" => "Esc",
        "space" => "Space",
        "enter" => "Enter",
        "tab" => "Tab",
        "backspace" => "Backspace",
        "delete" => "Delete",
        "up" => "Up",
        "down" => "Down",
        "left" => "Left",
        "right" => "Right",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "insert" => "Insert",
        "+" => "Plus",
        "|" => "Pipe",
        ">" => "Greater",
        "=" => "Equals",
        other if other.len() == 1 => {
            let ch = other.chars().next()?;
            if ch.is_ascii_alphanumeric() {
                return Some(ch.to_ascii_uppercase().to_string());
            }
            return Some(other.to_string());
        }
        other
            if other.starts_with('f')
                && other.len() <= 3
                && other[1..].chars().all(|c| c.is_ascii_digit()) =>
        {
            return Some(other.to_ascii_uppercase());
        }
        "" => return None,
        other => other,
    };
    Some(label.to_string())
}

/// Build an ordered list of keycap labels from GPUI modifiers + optional key name.
pub fn build_chord_from_gpui(mods: gpui::Modifiers, key: Option<&str>) -> Vec<String> {
    let key_lower = key.map(|k| k.to_ascii_lowercase());
    let has_ctrl = mods.control
        || matches!(
            key_lower.as_deref(),
            Some("control" | "ctrl" | "lcontrol" | "rcontrol")
        );
    let has_platform = mods.platform
        || matches!(
            key_lower.as_deref(),
            Some("platform" | "super" | "meta" | "win" | "lwin" | "rwin" | "cmd" | "command")
        );
    let has_shift = mods.shift
        || matches!(key_lower.as_deref(), Some("shift" | "lshift" | "rshift"));
    let has_alt = mods.alt
        || matches!(key_lower.as_deref(), Some("alt" | "lalt" | "ralt" | "option"));

    let mut keys = Vec::new();
    if has_ctrl {
        keys.push("left Ctrl".to_string());
    }
    if has_platform {
        #[cfg(target_os = "macos")]
        keys.push("left Cmd".to_string());
        #[cfg(not(target_os = "macos"))]
        keys.push("left Win".to_string());
    }
    if has_shift {
        keys.push("left Shift".to_string());
    }
    if has_alt {
        #[cfg(target_os = "macos")]
        keys.push("left Opt".to_string());
        #[cfg(not(target_os = "macos"))]
        keys.push("left Alt".to_string());
    }
    if let Some(k) = key.and_then(format_gpui_key_label) {
        if !keys.iter().any(|existing| existing == &k) {
            keys.push(k);
        }
    }
    keys
}

/// Apply saved Voice Typing phrase replacements (case-insensitive, word-boundary safe,
/// longest trigger phrase first so multi-word triggers take priority).
pub fn apply_voice_typing_replacements(
    text: &str,
    replacements: &[crate::persist::VoiceTypingReplacement],
) -> String {
    if text.is_empty() || replacements.is_empty() {
        return text.to_string();
    }
    let mut rules: Vec<(&str, &str)> = replacements
        .iter()
        .map(|r| (r.trigger.trim(), r.replacement.as_str()))
        .filter(|(t, _)| !t.is_empty())
        .collect();
    if rules.is_empty() {
        return text.to_string();
    }
    rules.sort_by(|a, b| b.0.len().cmp(&a.0.len()));

    let mut current = text.to_string();
    for (trigger, replacement) in rules {
        let trig_lower = trigger.to_ascii_lowercase();
        let cur_lower = current.to_ascii_lowercase();
        if !cur_lower.contains(&trig_lower) {
            continue;
        }
        let mut out = String::with_capacity(current.len());
        let mut pos = 0usize;
        let bytes = current.as_bytes();
        while let Some(rel) = cur_lower[pos..].find(&trig_lower) {
            let start = pos + rel;
            let end = start + trigger.len();
            let left_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
            let right_ok = end >= bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if left_ok && right_ok {
                out.push_str(&current[pos..start]);
                out.push_str(replacement);
                pos = end;
            } else {
                let step = current[start..].chars().next().map_or(1, char::len_utf8);
                out.push_str(&current[pos..start + step]);
                pos = start + step;
            }
        }
        out.push_str(&current[pos..]);
        current = out;
    }
    current
}

/// Languages supported by Komma's multilingual Parakeet v3 voice typing model.
pub const VOICE_TYPING_LANGUAGES: &[&str] = &[
    "English",
    "Bulgarian",
    "Croatian",
    "Czech",
    "Danish",
    "Dutch",
    "Estonian",
    "Finnish",
    "French",
    "German",
    "Greek",
    "Hungarian",
    "Italian",
    "Latvian",
    "Lithuanian",
    "Maltese",
    "Polish",
    "Portuguese",
    "Romanian",
    "Russian",
    "Slovak",
    "Slovenian",
    "Spanish",
    "Swedish",
    "Ukrainian",
];

pub fn decode_voice_typing_languages(raw: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(s) = raw {
        for part in s.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() && !out.iter().any(|l| l == trimmed) {
                out.push(trimmed.to_string());
            }
        }
    }
    if out.is_empty() {
        out.push("English".to_string());
    }
    out
}

pub fn encode_voice_typing_languages(langs: &[String]) -> String {
    langs
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_encode_decode_roundtrip() {
        let mut shortcuts = VoiceTypingShortcuts::default();
        shortcuts.hold_to_talk.push(ShortcutBinding::single(["F8"]));
        shortcuts.open_history.clear();

        let encoded = shortcuts.encode();
        let decoded = VoiceTypingShortcuts::decode(&encoded);
        assert_eq!(decoded, shortcuts);
    }

    #[test]
    fn default_shortcuts_match_expected_bindings() {
        let s = VoiceTypingShortcuts::default();
        assert_eq!(s.hold_to_talk.len(), 1);
        assert_eq!(s.hands_free.len(), 1);
        assert_eq!(s.hands_free[0].chords.len(), 2);
        assert_eq!(s.paste_last_dictation.len(), 1);
        assert_eq!(s.open_history.len(), 1);
        assert_eq!(s.cancel_voice_typing.len(), 1);
        assert_eq!(
            s.primary_start_binding(),
            Some(&ShortcutBinding::single(["left Ctrl", "Space"]))
        );
    }

    #[test]
    fn format_gpui_key_label_normalizes_keys() {
        assert_eq!(format_gpui_key_label("escape").as_deref(), Some("Esc"));
        assert_eq!(format_gpui_key_label("space").as_deref(), Some("Space"));
        assert_eq!(format_gpui_key_label("z").as_deref(), Some("Z"));
        assert_eq!(format_gpui_key_label("f12").as_deref(), Some("F12"));
    }

    #[test]
    fn apply_replacements_handles_multibyte_utf8_rejected_boundaries() {
        let accented = vec![crate::persist::VoiceTypingReplacement {
            id: 1,
            trigger: "é".to_string(),
            replacement: "e".to_string(),
        }];
        assert_eq!(apply_voice_typing_replacements("aé", &accented), "aé");
        assert_eq!(apply_voice_typing_replacements("éa", &accented), "éa");
        assert_eq!(apply_voice_typing_replacements("é", &accented), "e");
        assert_eq!(apply_voice_typing_replacements("aé é", &accented), "aé e");

        let cyrillic = vec![crate::persist::VoiceTypingReplacement {
            id: 2,
            trigger: "привет".to_string(),
            replacement: "hello".to_string(),
        }];
        assert_eq!(
            apply_voice_typing_replacements("1привет", &cyrillic),
            "1привет"
        );
        assert_eq!(
            apply_voice_typing_replacements("привет1", &cyrillic),
            "привет1"
        );
        assert_eq!(
            apply_voice_typing_replacements("1привет привет", &cyrillic),
            "1привет hello"
        );

        let three_and_four_byte = vec![
            crate::persist::VoiceTypingReplacement {
                id: 3,
                trigger: "€".to_string(),
                replacement: "EUR".to_string(),
            },
            crate::persist::VoiceTypingReplacement {
                id: 4,
                trigger: "🚀".to_string(),
                replacement: "rocket".to_string(),
            },
        ];
        assert_eq!(
            apply_voice_typing_replacements("5€ € a🚀 🚀", &three_and_four_byte),
            "5€ EUR a🚀 rocket"
        );
    }

    #[test]
    fn apply_replacements_preserves_ascii_and_longest_first_behavior() {
        let replacements = vec![
            crate::persist::VoiceTypingReplacement {
                id: 1,
                trigger: "komma".to_string(),
                replacement: "Komma".to_string(),
            },
            crate::persist::VoiceTypingReplacement {
                id: 2,
                trigger: "komma app".to_string(),
                replacement: "Komma Desktop".to_string(),
            },
        ];
        assert_eq!(
            apply_voice_typing_replacements("use KOMMA app, not subkomma or komma", &replacements),
            "use Komma Desktop, not subkomma or Komma"
        );
    }
}
