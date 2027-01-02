use gpui::{WeakEntity, actions};

use super::root::RootView;

actions!(
    komma,
    [
        Quit,
        Hide,
        Minimize,
        Zoom,
        CloseWindow,
        ToggleTheme,
        ToggleSidebar,
        ToggleTranscript,
        ToggleSettings,
        ShowHome,
        ShowModels,
        NewMeeting,
        CloseTab,
        Undo,
        Redo,
        Cut,
        Copy,
        Paste,
        SelectAll,
    ]
);

pub struct RootHandle(pub WeakEntity<RootView>);

impl gpui::Global for RootHandle {}
