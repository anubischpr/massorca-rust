//! Shell actions and their key bindings (handoff 2.3).

use gpui::{App, actions};

use super::key_table;

actions!(
    shell,
    [
        CloseOverlay,
        CycleRegionForward,
        CycleRegionBackward,
        RailPrevious,
        RailNext,
        RailFirst,
        RailLast,
        ToggleCommandPalette,
        OpenQuickOpen,
        OpenSettings,
        ToggleShortcutList,
        PaletteUp,
        PaletteDown
    ]
);

/// Binds the shell's keys. Widgets bind their own keys in their `bind_keys`.
pub fn bind_keys(cx: &mut App) {
    massorca_ui::key_table::register(cx, &key_table::shell_entries());
}
