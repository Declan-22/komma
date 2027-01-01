use gpui::{WeakEntity, actions};

use super::root::RootView;

actions!(
    komma,
    [
        Quit,
        Hide,
        Minimize,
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
    ]
);

pub struct RootHandle(pub WeakEntity<RootView>);

impl gpui::Global for RootHandle {}
