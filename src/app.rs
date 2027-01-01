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
    application().run(move |cx: &mut App| {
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

        let bounds = Bounds::centered(None, size(px(1200.), px(780.)), cx);

        let saved_scale = store
            .get("ui.scale")
            .and_then(|v| v.parse::<f32>().ok())
            .map(crate::shell::settings_modal::clamp_ui_scale)
            .unwrap_or(1.0);

        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(760.), px(520.))),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("Komma".into()),
                    appears_transparent: true,
                    traffic_light_position: None,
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
                    let _ = view_for_close.update(cx, |root, _| root.flush_pending_saves());
                    let close_to_tray = view_for_close
                        .read_with(cx, |root, _| root.close_to_tray)
                        .unwrap_or(false);
                    if close_to_tray {
                        crate::tray::capture_main_window();
                        crate::tray::hide_main_window();
                        false
                    } else {
                        crate::license::flush_pending_persist(std::time::Duration::from_secs(2));
                        crate::voice_typing_os::shutdown_global_hook();
                        crate::tray::shutdown();
                        true
                    }
                });
                view
            },
        )
        .expect("open komma window");

        cx.activate(true);
        crate::tray::capture_main_window();
    });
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
    let handle = cx.global::<RootHandle>().0.clone();
    let _ = handle.update(cx, f);
}

fn register_action_handlers(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| {
        with_root(cx, |root, _| root.flush_pending_saves());
        crate::license::flush_pending_persist(std::time::Duration::from_secs(2));
        crate::voice_typing_os::shutdown_global_hook();
        crate::tray::shutdown();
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
