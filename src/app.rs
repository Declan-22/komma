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

fn load_fonts(cx: &mut App) {
    let fonts: Vec<Cow<'static, [u8]>> = vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/Geist-VariableFont_wght.ttf")),
        Cow::Borrowed(include_bytes!(
            "../assets/fonts/LibreBaskerville-VariableFont.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../assets/fonts/LibreBaskerville-Italic-VariableFont.ttf"
        )),
        Cow::Borrowed(include_bytes!("../assets/fonts/PaperMono-Regular.ttf")),
    ];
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
