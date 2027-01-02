use std::borrow::Cow;

use gpui::{App, AppContext, Bounds, KeyBinding, WindowBounds, WindowOptions, px, size};
use gpui_platform::application;

use crate::persist::{Store, TabTarget};
use crate::shell::RootView;
use crate::shell::actions::*;
use crate::theme::{self, ThemeMode};

pub fn run() {
    crate::license::init();
    crate::updater::init();
    crate::tray::init();
    crate::voice_typing_os::init_global_hook();
    let app = application();
    app.on_reopen(|cx| {
        reopen_or_focus_main_window(cx);
    });
    app.run(move |cx: &mut App| {
        load_fonts(cx);
        let store = Store::open_default();
        let saved_mode = store.get("theme.mode").map(|v| match v.as_str() {
            "dark" => ThemeMode::Dark,
            _ => ThemeMode::Light,
        });
        theme::init(cx, Some(saved_mode.unwrap_or(ThemeMode::Light)));
        register_action_handlers(cx);
        bind_keys(cx);
        cx.set_menus(crate::shell::menu::native_menus());
        cx.on_app_quit(|cx| {
            shutdown_app_resources(cx);
            async {}
        })
        .detach();

        open_main_window(cx, store);
        cx.activate(true);
        crate::tray::capture_main_window();
    });
}

fn open_main_window(cx: &mut App, store: Store) -> gpui::WindowHandle<RootView> {
    let bounds = Bounds::centered(None, size(px(1200.), px(780.)), cx);

    let saved_scale = store
        .get("ui.scale")
        .and_then(|v| v.parse::<f32>().ok())
        .map(crate::shell::settings_modal::clamp_ui_scale)
        .unwrap_or(1.0);

    #[cfg(target_os = "macos")]
    let traffic_light_position = Some(crate::shell::chrome::macos_traffic_light_position(
        saved_scale,
    ));
    #[cfg(not(target_os = "macos"))]
    let traffic_light_position = None;

    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(760.), px(520.))),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Komma".into()),
                appears_transparent: true,
                traffic_light_position,
            }),
            ..Default::default()
        },
        move |window, cx| {
            window.set_rem_size(px(18.4 * saved_scale));
            let view = cx.new(move |cx| RootView::new(cx, store));
            view.update(cx, |_root, cx| {
                cx.observe_window_activation(window, |root, window, cx| {
                    let active = window.is_window_active();
                    root.set_window_active(active, cx);
                    if active {
                        root.refresh_model_readiness(cx);
                        root.refresh_os_reduced_motion(cx);
                    }
                })
                .detach();
            });
            let focus = view.read(cx).focus.clone();
            window.focus(&focus, cx);
            cx.set_global(RootHandle(view.downgrade()));
            let view_for_close = view.downgrade();
            window.on_window_should_close(cx, move |_window, cx| {
                handle_main_window_should_close(&view_for_close, cx)
            });
            view
        },
    )
    .expect("open komma window")
}

fn handle_main_window_should_close(view: &gpui::WeakEntity<RootView>, cx: &mut App) -> bool {
    let _ = view.update(cx, |root, _| root.flush_pending_saves());
    let close_to_tray = view
        .read_with(cx, |root, _| root.close_to_tray)
        .unwrap_or(false);
    if crate::tray::should_close_to_tray(close_to_tray) {
        crate::tray::capture_main_window();
        crate::tray::hide_main_window();
        false
    } else {
        crate::license::flush_pending_persist(std::time::Duration::from_secs(2));
        #[cfg(not(target_os = "macos"))]
        {
            crate::voice_typing_os::shutdown_global_hook();
            crate::tray::shutdown();
        }
        true
    }
}

fn reopen_or_focus_main_window(cx: &mut App) {
    reopen_or_focus_main_window_with_store(cx, Store::open_default);
}

fn reopen_or_focus_main_window_with_store(cx: &mut App, make_store: impl FnOnce() -> Store) {
    if let Some(window) = cx.windows().into_iter().find_map(|w| w.downcast::<RootView>()) {
        let _ = window.update(cx, |_, window, _| {
            window.activate_window();
        });
    } else {
        open_main_window(cx, make_store());
    }
    cx.activate(true);
    crate::tray::capture_main_window();
}

fn shutdown_app_resources(cx: &mut App) {
    with_root(cx, |root, _| root.flush_pending_saves());
    crate::license::flush_pending_persist(std::time::Duration::from_secs(2));
    crate::voice_typing_os::shutdown_global_hook();
    crate::tray::shutdown();
}

const BUNDLED_FONTS: &[(&str, &[u8])] = &[
    (
        "Geist-Regular.ttf",
        include_bytes!("../assets/fonts/Geist-Regular.ttf"),
    ),
    (
        "Geist-Medium.ttf",
        include_bytes!("../assets/fonts/Geist-Medium.ttf"),
    ),
    (
        "Geist-SemiBold.ttf",
        include_bytes!("../assets/fonts/Geist-SemiBold.ttf"),
    ),
    (
        "Geist-Bold.ttf",
        include_bytes!("../assets/fonts/Geist-Bold.ttf"),
    ),
    (
        "LibreBaskerville-Regular.ttf",
        include_bytes!("../assets/fonts/LibreBaskerville-Regular.ttf"),
    ),
    (
        "LibreBaskerville-Bold.ttf",
        include_bytes!("../assets/fonts/LibreBaskerville-Bold.ttf"),
    ),
    (
        "LibreBaskerville-Italic.ttf",
        include_bytes!("../assets/fonts/LibreBaskerville-Italic.ttf"),
    ),
    (
        "LibreBaskerville-BoldItalic.ttf",
        include_bytes!("../assets/fonts/LibreBaskerville-BoldItalic.ttf"),
    ),
    (
        "PaperMono-Regular.ttf",
        include_bytes!("../assets/fonts/PaperMono-Regular.ttf"),
    ),
];

fn load_fonts(cx: &mut App) {
    let fonts: Vec<Cow<'static, [u8]>> = BUNDLED_FONTS
        .iter()
        .map(|(_, bytes)| Cow::Borrowed(*bytes))
        .collect();
    cx.text_system()
        .add_fonts(fonts)
        .expect("failed to load bundled fonts");
}

fn with_root(cx: &mut App, f: impl FnOnce(&mut RootView, &mut gpui::Context<RootView>)) {
    if let Some(handle) = cx.try_global::<RootHandle>().map(|h| h.0.clone()) {
        let _ = handle.update(cx, f);
    }
}

fn register_action_handlers(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| {
        shutdown_app_resources(cx);
        cx.quit();
    });
    cx.on_action(|_: &Hide, cx| {
        let recording = cx
            .try_global::<RootHandle>()
            .and_then(|h| {
                h.0.read_with(cx, |root, _| root.is_recording_voice_typing_shortcut())
                    .ok()
            })
            .unwrap_or(false);
        if !recording {
            cx.hide();
        }
    });
    cx.on_action(|_: &Minimize, cx| {
        let recording = cx
            .try_global::<RootHandle>()
            .and_then(|h| {
                h.0.read_with(cx, |root, _| root.is_recording_voice_typing_shortcut())
                    .ok()
            })
            .unwrap_or(false);
        if !recording {
            if let Some(window) = cx.active_window() {
                let _ = window.update(cx, |_, window, _| {
                    window.minimize_window();
                });
            }
        }
    });
    cx.on_action(|_: &ToggleTheme, cx| {
        with_root(cx, |root, cx| {
            if !root.is_recording_voice_typing_shortcut() {
                root.toggle_theme(cx);
            }
        });
    });
    cx.on_action(|_: &ToggleSidebar, cx| {
        with_root(cx, |root, cx| {
            if !root.is_recording_voice_typing_shortcut() {
                root.toggle_sidebar(cx);
            }
        });
    });
    cx.on_action(|_: &ToggleTranscript, cx| {
        with_root(cx, |root, cx| {
            if !root.is_recording_voice_typing_shortcut() {
                root.toggle_transcript(cx);
            }
        });
    });
    cx.on_action(|_: &ToggleSettings, cx| {
        with_root(cx, |root, cx| {
            if !root.is_recording_voice_typing_shortcut() {
                root.toggle_settings(cx);
            }
        });
    });
    cx.on_action(|_: &ShowHome, cx| {
        with_root(cx, |root, cx| {
            if !root.is_recording_voice_typing_shortcut() {
                root.open_or_focus(TabTarget::Home, cx);
            }
        });
    });
    cx.on_action(|_: &ShowModels, cx| {
        with_root(cx, |root, cx| {
            if !root.is_recording_voice_typing_shortcut() {
                root.open_or_focus(TabTarget::Models, cx);
            }
        });
    });
    cx.on_action(|_: &NewMeeting, cx| {
        with_root(cx, |root, cx| {
            if !root.is_recording_voice_typing_shortcut() {
                root.create_and_open_meeting(cx);
            }
        });
    });
    cx.on_action(|_: &CloseTab, cx| {
        with_root(cx, |root, cx| {
            if !root.is_recording_voice_typing_shortcut() {
                root.close_active_tab(cx);
            }
        });
    });
    cx.on_action(|_: &Undo, cx| {
        with_root(cx, |root, cx| {
            if !root.is_recording_voice_typing_shortcut() {
                root.undo(cx);
            }
        });
    });
    cx.on_action(|_: &Redo, cx| {
        with_root(cx, |root, cx| {
            if !root.is_recording_voice_typing_shortcut() {
                root.redo(cx);
            }
        });
    });
}

fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("secondary-q", Quit, None),
        KeyBinding::new("secondary-n", NewMeeting, Some("KommaNormal")),
        KeyBinding::new("secondary-w", CloseTab, Some("KommaNormal")),
        KeyBinding::new("secondary-\\", ToggleSidebar, Some("KommaNormal")),
        KeyBinding::new("secondary-shift-t", ToggleTheme, Some("KommaNormal")),
        KeyBinding::new("secondary-j", ToggleTranscript, Some("KommaNormal")),
        KeyBinding::new("secondary-z", Undo, Some("KommaNormal")),
        KeyBinding::new("secondary-shift-z", Redo, Some("KommaNormal")),
        KeyBinding::new("secondary-,", ToggleSettings, Some("KommaNormal")),
        KeyBinding::new("secondary-h", Hide, Some("KommaNormal")),
        KeyBinding::new("secondary-m", Minimize, Some("KommaNormal")),
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{FONT_MONO, FONT_SERIF, FONT_UI};

    fn read_u16_be(bytes: &[u8], offset: usize) -> u16 {
        u16::from_be_bytes([bytes[offset], bytes[offset + 1]])
    }

    fn read_u32_be(bytes: &[u8], offset: usize) -> u32 {
        u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ])
    }

    fn find_sfnt_table<'a>(font: &'a [u8], tag: &[u8; 4]) -> Option<&'a [u8]> {
        if font.len() < 12 {
            return None;
        }
        let num_tables = read_u16_be(font, 4) as usize;
        for i in 0..num_tables {
            let rec = 12 + i * 16;
            if rec + 16 > font.len() {
                break;
            }
            if &font[rec..rec + 4] == tag {
                let offset = read_u32_be(font, rec + 8) as usize;
                let length = read_u32_be(font, rec + 12) as usize;
                return font.get(offset..offset + length);
            }
        }
        None
    }

    fn read_name_id(name_table: &[u8], target_id: u16) -> Option<String> {
        if name_table.len() < 6 {
            return None;
        }
        let count = read_u16_be(name_table, 2) as usize;
        let string_offset = read_u16_be(name_table, 4) as usize;
        let mut fallback_mac = None;
        for i in 0..count {
            let rec = 6 + i * 12;
            if rec + 12 > name_table.len() {
                break;
            }
            let platform_id = read_u16_be(name_table, rec);
            let encoding_id = read_u16_be(name_table, rec + 2);
            let name_id = read_u16_be(name_table, rec + 6);
            if name_id != target_id {
                continue;
            }
            let length = read_u16_be(name_table, rec + 8) as usize;
            let offset = string_offset + read_u16_be(name_table, rec + 10) as usize;
            let Some(raw) = name_table.get(offset..offset + length) else {
                continue;
            };
            // Prefer Windows Unicode BMP (platform 3, encoding 1) or Unicode (platform 0).
            if (platform_id == 3 && encoding_id == 1) || platform_id == 0 {
                let utf16: Vec<u16> = raw
                    .chunks_exact(2)
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                if let Ok(decoded) = String::from_utf16(&utf16) {
                    return Some(decoded);
                }
            } else if platform_id == 1 && encoding_id == 0 && fallback_mac.is_none() {
                fallback_mac = Some(raw.iter().map(|&b| b as char).collect());
            }
        }
        fallback_mac
    }

    #[test]
    fn bundled_fonts_expose_expected_static_family_weight_and_style() {
        let expected: &[(&str, &str, u16, bool, bool)] = &[
            ("Geist-Regular.ttf", FONT_UI, 400, false, false),
            ("Geist-Medium.ttf", FONT_UI, 500, false, false),
            ("Geist-SemiBold.ttf", FONT_UI, 600, false, false),
            ("Geist-Bold.ttf", FONT_UI, 700, false, true),
            (
                "LibreBaskerville-Regular.ttf",
                FONT_SERIF,
                400,
                false,
                false,
            ),
            ("LibreBaskerville-Bold.ttf", FONT_SERIF, 700, false, true),
            ("LibreBaskerville-Italic.ttf", FONT_SERIF, 400, true, false),
            (
                "LibreBaskerville-BoldItalic.ttf",
                FONT_SERIF,
                700,
                true,
                true,
            ),
            ("PaperMono-Regular.ttf", FONT_MONO, 400, false, false),
        ];

        assert_eq!(BUNDLED_FONTS.len(), expected.len());

        for ((file_name, bytes), &(exp_file, exp_family, exp_weight, exp_italic, exp_bold)) in
            BUNDLED_FONTS.iter().zip(expected.iter())
        {
            assert_eq!(*file_name, exp_file);
            assert!(
                find_sfnt_table(bytes, b"fvar").is_none(),
                "{file_name} must be a static TTF without an fvar table"
            );

            let name_table = find_sfnt_table(bytes, b"name")
                .unwrap_or_else(|| panic!("{file_name} missing name table"));
            // OpenType typographic family (nameID 16) takes precedence over legacy family (nameID 1).
            let family = read_name_id(name_table, 16)
                .or_else(|| read_name_id(name_table, 1))
                .unwrap_or_else(|| panic!("{file_name} missing family name"));
            assert_eq!(family, exp_family, "{file_name} family name mismatch");

            let os2 = find_sfnt_table(bytes, b"OS/2")
                .unwrap_or_else(|| panic!("{file_name} missing OS/2 table"));
            let weight_class = read_u16_be(os2, 4);
            assert_eq!(
                weight_class, exp_weight,
                "{file_name} OS/2 usWeightClass mismatch"
            );

            let fs_selection = read_u16_be(os2, 62);
            let head = find_sfnt_table(bytes, b"head")
                .unwrap_or_else(|| panic!("{file_name} missing head table"));
            let mac_style = read_u16_be(head, 44);

            assert_eq!(
                (fs_selection & 0x0001) != 0,
                exp_italic,
                "{file_name} OS/2 fsSelection ITALIC bit mismatch"
            );
            assert_eq!(
                (mac_style & 0x0002) != 0,
                exp_italic,
                "{file_name} head macStyle ITALIC bit mismatch"
            );
            assert_eq!(
                (fs_selection & 0x0020) != 0,
                exp_bold,
                "{file_name} OS/2 fsSelection BOLD bit mismatch"
            );
            assert_eq!(
                (mac_style & 0x0001) != 0,
                exp_bold,
                "{file_name} head macStyle BOLD bit mismatch"
            );
        }
    }

    #[test]
    fn load_fonts_registers_all_bundled_static_faces() {
        gpui_platform::headless().run(|cx| {
            load_fonts(cx);
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn close_callback_flushes_and_closes_when_tray_is_unsupported() {
        gpui_platform::headless().run(|cx| {
            theme::init(cx, Some(ThemeMode::Light));

            let db_path = std::env::temp_dir().join(format!(
                "komma-close-flush-test-{}.db",
                std::process::id()
            ));
            let _ = std::fs::remove_file(&db_path);
            let store = Store::open_at(&db_path);
            // Simulate an existing install that previously persisted ui.close_to_tray = "1".
            store.set("ui.close_to_tray", "1");
            let space_id = store.spaces()[0].id;
            let meeting_id = store.create_meeting(
                space_id,
                None,
                "Close Flush Test",
                0,
                "",
                0,
                "- [ ] Save before close",
                "",
            );

            let win = open_main_window(cx, store);
            let root_weak = cx
                .try_global::<RootHandle>()
                .expect("RootHandle global should be set")
                .0
                .clone();

            win.update(cx, |root, _window, cx| {
                root.open_or_focus(TabTarget::Meeting(meeting_id), cx);
                // Trigger a debounced note edit so pending_saves is non-empty.
                root.toggle_note_checkbox(0, cx);
                if !crate::tray::is_supported() {
                    assert!(
                        !root.close_to_tray,
                        "close_to_tray must default to false when tray is unsupported"
                    );
                    // Even if close_to_tray is somehow set to true at runtime, close must not trap.
                    root.close_to_tray = true;
                    root.set_close_to_tray(true, cx);
                }
            })
            .expect("update root view");

            let before_close = Store::open_at(&db_path)
                .meetings()
                .into_iter()
                .find(|m| m.id == meeting_id)
                .expect("meeting exists before close")
                .raw_notes;
            assert_eq!(
                before_close, "- [ ] Save before close",
                "debounced edit should still be pending before close flush"
            );

            let should_close = handle_main_window_should_close(&root_weak, cx);
            assert_eq!(should_close, !crate::tray::is_supported());

            let after_close = Store::open_at(&db_path)
                .meetings()
                .into_iter()
                .find(|m| m.id == meeting_id)
                .expect("meeting exists after close")
                .raw_notes;
            assert_eq!(
                after_close, "[x] Save before close",
                "close callback must flush pending note edits before closing"
            );

            let _ = std::fs::remove_file(&db_path);
            let _ = std::fs::remove_file(db_path.with_extension("db-wal"));
            let _ = std::fs::remove_file(db_path.with_extension("db-shm"));

            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn reopen_opens_main_window_when_closed_and_reuses_existing_window() {
        gpui_platform::headless().run(|cx| {
            theme::init(cx, Some(ThemeMode::Light));

            assert_eq!(cx.windows().len(), 0);

            // Reopening with no windows opens a new main RootView window.
            reopen_or_focus_main_window_with_store(cx, Store::open_in_memory);
            let windows_after_first = cx.windows();
            assert_eq!(windows_after_first.len(), 1);
            let first_window = windows_after_first[0]
                .downcast::<RootView>()
                .expect("opened window should be RootView");

            // Reopening while a main window already exists focuses it instead of creating duplicates.
            reopen_or_focus_main_window_with_store(cx, Store::open_in_memory);
            assert_eq!(cx.windows().len(), 1);

            // Closing the window and reopening creates a fresh usable main window.
            first_window
                .update(cx, |_, window, _| window.remove_window())
                .expect("close first window");
            assert_eq!(cx.windows().len(), 0);

            reopen_or_focus_main_window_with_store(cx, Store::open_in_memory);
            assert_eq!(cx.windows().len(), 1);
            assert!(cx.windows()[0].downcast::<RootView>().is_some());

            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }
}
