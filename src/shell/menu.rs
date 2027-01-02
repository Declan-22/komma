//! Top-bar menu model (ported directly from Peeklet).

use gpui::{Action, OsAction, SharedString, SystemMenuType};

use super::actions::{
    CloseTab, CloseWindow, Copy, Cut, Hide, Minimize, NewMeeting, Paste, Quit, Redo, SelectAll,
    ShowHome, ShowModels, ToggleSettings, ToggleSidebar, ToggleTheme, ToggleTranscript, Undo, Zoom,
};

/// Formats a primary-modifier shortcut for display on the given platform.
///
/// On macOS this uses standard Command/Shift glyphs (`⌘N`, `⇧⌘Z`); on Windows
/// and Linux it uses `Ctrl+` labels (`Ctrl+N`, `Ctrl+Shift+Z`).
pub fn format_shortcut_for_platform(is_macos: bool, shift: bool, key: &str) -> String {
    if is_macos {
        if shift {
            format!("⇧⌘{key}")
        } else {
            format!("⌘{key}")
        }
    } else if shift {
        format!("Ctrl+Shift+{key}")
    } else {
        format!("Ctrl+{key}")
    }
}

/// Formats a primary-modifier shortcut for the current target OS.
pub fn format_primary_shortcut(shift: bool, key: &str) -> String {
    format_shortcut_for_platform(cfg!(target_os = "macos"), shift, key)
}

pub struct Menu {
    pub label: SharedString,
    pub items: Vec<MenuItem>,
}

pub struct MenuEntry {
    pub label: SharedString,
    pub shortcut: Option<SharedString>,
    pub action: Box<dyn Action>,
}

pub enum MenuItem {
    Separator,
    Entry(MenuEntry),
}

impl MenuEntry {
    pub fn new(label: impl Into<SharedString>, action: impl Action + Clone + 'static) -> Self {
        Self {
            label: label.into(),
            shortcut: None,
            action: Box::new(action),
        }
    }
}

impl MenuItem {
    pub fn entry(label: impl Into<SharedString>, action: impl Action + Clone + 'static) -> Self {
        Self::Entry(MenuEntry::new(label, action))
    }

    pub fn separator() -> Self {
        Self::Separator
    }

    pub fn shortcut(mut self, shortcut: impl Into<SharedString>) -> Self {
        if let Self::Entry(ref mut entry) = self {
            entry.shortcut = Some(shortcut.into());
        }
        self
    }
}

pub fn default_menus() -> Vec<Menu> {
    vec![
        Menu {
            label: "File".into(),
            items: vec![
                MenuItem::entry("New Meeting", NewMeeting)
                    .shortcut(format_primary_shortcut(false, "N")),
                MenuItem::separator(),
                MenuItem::entry("Close Tab", CloseTab)
                    .shortcut(format_primary_shortcut(false, "W")),
                MenuItem::separator(),
                MenuItem::entry("Quit", Quit).shortcut(format_primary_shortcut(false, "Q")),
            ],
        },
        Menu {
            label: "Edit".into(),
            items: vec![
                MenuItem::entry("Undo", Undo).shortcut(format_primary_shortcut(false, "Z")),
                MenuItem::entry("Redo", Redo).shortcut(format_primary_shortcut(true, "Z")),
            ],
        },
        Menu {
            label: "View".into(),
            items: vec![
                MenuItem::entry("Home", ShowHome),
                MenuItem::entry("Local Models", ShowModels),
                MenuItem::separator(),
                MenuItem::entry("Toggle Sidebar", ToggleSidebar)
                    .shortcut(format_primary_shortcut(false, "\\")),
                MenuItem::entry("Toggle Transcript", ToggleTranscript)
                    .shortcut(format_primary_shortcut(false, "J")),
                MenuItem::separator(),
                MenuItem::entry("Toggle Theme", ToggleTheme)
                    .shortcut(format_primary_shortcut(true, "T")),
                MenuItem::entry("Settings", ToggleSettings)
                    .shortcut(format_primary_shortcut(false, ",")),
            ],
        },
    ]
}

/// Builds the native system menu bar registered via `cx.set_menus(...)` (used on macOS).
pub fn native_menus() -> Vec<gpui::Menu> {
    vec![
        gpui::Menu::new("Komma").items([
            gpui::MenuItem::action("Settings…", ToggleSettings),
            gpui::MenuItem::separator(),
            gpui::MenuItem::os_submenu("Services", SystemMenuType::Services),
            gpui::MenuItem::separator(),
            gpui::MenuItem::action("Hide Komma", Hide),
            gpui::MenuItem::separator(),
            gpui::MenuItem::action("Quit Komma", Quit),
        ]),
        gpui::Menu::new("File").items([
            gpui::MenuItem::action("New Meeting", NewMeeting),
            gpui::MenuItem::separator(),
            gpui::MenuItem::action("Close Tab", CloseTab),
        ]),
        gpui::Menu::new("Edit").items([
            gpui::MenuItem::os_action("Undo", Undo, OsAction::Undo),
            gpui::MenuItem::os_action("Redo", Redo, OsAction::Redo),
            gpui::MenuItem::separator(),
            gpui::MenuItem::os_action("Cut", Cut, OsAction::Cut),
            gpui::MenuItem::os_action("Copy", Copy, OsAction::Copy),
            gpui::MenuItem::os_action("Paste", Paste, OsAction::Paste),
            gpui::MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
        gpui::Menu::new("View").items([
            gpui::MenuItem::action("Home", ShowHome),
            gpui::MenuItem::action("Local Models", ShowModels),
            gpui::MenuItem::separator(),
            gpui::MenuItem::action("Toggle Sidebar", ToggleSidebar),
            gpui::MenuItem::action("Toggle Transcript", ToggleTranscript),
            gpui::MenuItem::separator(),
            gpui::MenuItem::action("Toggle Theme", ToggleTheme),
        ]),
        gpui::Menu::new("Window").items([
            gpui::MenuItem::action("Minimize", Minimize),
            gpui::MenuItem::action("Zoom", Zoom),
            gpui::MenuItem::separator(),
            gpui::MenuItem::action("Close Window", CloseWindow),
        ]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_formatter_renders_macos_symbols_and_non_macos_ctrl_labels() {
        assert_eq!(format_shortcut_for_platform(true, false, "N"), "⌘N");
        assert_eq!(format_shortcut_for_platform(true, false, "\\"), "⌘\\");
        assert_eq!(format_shortcut_for_platform(true, false, ","), "⌘,");
        assert_eq!(format_shortcut_for_platform(true, true, "Z"), "⇧⌘Z");
        assert_eq!(format_shortcut_for_platform(true, true, "T"), "⇧⌘T");

        assert_eq!(format_shortcut_for_platform(false, false, "N"), "Ctrl+N");
        assert_eq!(
            format_shortcut_for_platform(false, false, "\\"),
            "Ctrl+\\"
        );
        assert_eq!(format_shortcut_for_platform(false, false, ","), "Ctrl+,");
        assert_eq!(
            format_shortcut_for_platform(false, true, "Z"),
            "Ctrl+Shift+Z"
        );
        assert_eq!(
            format_shortcut_for_platform(false, true, "T"),
            "Ctrl+Shift+T"
        );
    }

    #[test]
    fn native_menus_include_standard_macos_top_level_menus() {
        let menus = native_menus();
        let names: Vec<&str> = menus.iter().map(|m| m.name.as_ref()).collect();
        assert_eq!(names, vec!["Komma", "File", "Edit", "View", "Window"]);
    }

    #[test]
    fn native_menus_include_standard_edit_and_window_items() {
        let menus = native_menus();

        let edit = menus
            .iter()
            .find(|m| m.name.as_ref() == "Edit")
            .expect("Edit menu should exist");
        let edit_items: Vec<(&str, Option<OsAction>)> = edit
            .items
            .iter()
            .filter_map(|item| match item {
                gpui::MenuItem::Action {
                    name, os_action, ..
                } => Some((name.as_ref(), *os_action)),
                _ => None,
            })
            .collect();
        let edit_names: Vec<&str> = edit_items.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            edit_names,
            vec!["Undo", "Redo", "Cut", "Copy", "Paste", "Select All"]
        );
        assert!(matches!(edit_items[0].1, Some(OsAction::Undo)));
        assert!(matches!(edit_items[1].1, Some(OsAction::Redo)));
        assert!(matches!(edit_items[2].1, Some(OsAction::Cut)));
        assert!(matches!(edit_items[3].1, Some(OsAction::Copy)));
        assert!(matches!(edit_items[4].1, Some(OsAction::Paste)));
        assert!(matches!(edit_items[5].1, Some(OsAction::SelectAll)));

        let window = menus
            .iter()
            .find(|m| m.name.as_ref() == "Window")
            .expect("Window menu should exist");
        let window_items: Vec<&str> = window
            .items
            .iter()
            .filter_map(|item| match item {
                gpui::MenuItem::Action { name, .. } => Some(name.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(window_items, vec!["Minimize", "Zoom", "Close Window"]);
    }

    #[test]
    fn default_menus_use_platform_shortcut_labels() {
        let menus = default_menus();
        let shortcuts: Vec<String> = menus
            .iter()
            .flat_map(|m| m.items.iter())
            .filter_map(|item| match item {
                MenuItem::Entry(e) => e.shortcut.as_ref().map(|s| s.to_string()),
                MenuItem::Separator => None,
            })
            .collect();
        assert!(shortcuts.contains(&format_primary_shortcut(false, "N")));
        assert!(shortcuts.contains(&format_primary_shortcut(false, "W")));
        assert!(shortcuts.contains(&format_primary_shortcut(false, "Q")));
        assert!(shortcuts.contains(&format_primary_shortcut(false, "Z")));
        assert!(shortcuts.contains(&format_primary_shortcut(true, "Z")));
        assert!(shortcuts.contains(&format_primary_shortcut(false, "\\")));
        assert!(shortcuts.contains(&format_primary_shortcut(false, "J")));
        assert!(shortcuts.contains(&format_primary_shortcut(true, "T")));
        assert!(shortcuts.contains(&format_primary_shortcut(false, ",")));
    }
}
