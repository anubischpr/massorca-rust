//! The shell's rows of the key-binding table. The design system's rows live in `massorca_ui::key_table`.

use massorca_ui::key_table::{KeyEntry, KeyForms, KeyGroup, KeyRoute};
use massorca_ui::{cmd_or_ctrl, key_binding_route};

use super::actions::{
    CloseOverlay, CycleRegionBackward, CycleRegionForward, OpenQuickOpen, OpenSettings,
    PaletteDown, PaletteUp, RailFirst, RailLast, RailNext, RailPrevious, ToggleCommandPalette,
    ToggleShortcutList,
};

/// Every row the app binds or handles: the design system's rows, then the shell's.
pub fn all_entries() -> Vec<KeyEntry> {
    let mut rows = massorca_ui::key_table::entries();
    rows.extend(shell_entries());
    rows
}

/// The shell's rows, in registration order. The Tab rows are handled by the shell's root key
/// listener rather than bound, so they are listed here for the shortcut list only.
#[rustfmt::skip]
pub fn shell_entries() -> Vec<KeyEntry> {
    vec![
        KeyEntry::new(KeyGroup::Shell, "Close the overlay", KeyForms::same("escape"), None, key_binding_route!(CloseOverlay)),
        KeyEntry::new(KeyGroup::Shell, "Move focus to the next region", KeyForms::same("f6"), None, key_binding_route!(CycleRegionForward)),
        KeyEntry::new(KeyGroup::Shell, "Move focus to the previous region", KeyForms::same("shift-f6"), None, key_binding_route!(CycleRegionBackward)),
        KeyEntry::new(KeyGroup::Shell, "Open the command palette", cmd_or_ctrl!("k"), None, key_binding_route!(ToggleCommandPalette)),
        KeyEntry::new(KeyGroup::Shell, "Open quick open", cmd_or_ctrl!("p"), None, key_binding_route!(OpenQuickOpen)),
        KeyEntry::new(KeyGroup::Shell, "Open settings", cmd_or_ctrl!(","), None, key_binding_route!(OpenSettings)),
        KeyEntry::new(KeyGroup::Shell, "Show keyboard shortcuts", cmd_or_ctrl!("/"), None, key_binding_route!(ToggleShortcutList)),
        KeyEntry::new(KeyGroup::Shell, "Show keyboard shortcuts from a terminal", KeyForms::other_only("ctrl-shift-/"), None, key_binding_route!(ToggleShortcutList)),
        KeyEntry::new(KeyGroup::Rail, "Select the previous rail item", KeyForms::same("up"), Some("ActivityRail"), key_binding_route!(RailPrevious)),
        KeyEntry::new(KeyGroup::Rail, "Select the next rail item", KeyForms::same("down"), Some("ActivityRail"), key_binding_route!(RailNext)),
        KeyEntry::new(KeyGroup::Rail, "Select the first rail item", KeyForms::same("home"), Some("ActivityRail"), key_binding_route!(RailFirst)),
        KeyEntry::new(KeyGroup::Rail, "Select the last rail item", KeyForms::same("end"), Some("ActivityRail"), key_binding_route!(RailLast)),
        KeyEntry::new(KeyGroup::Palette, "Move up the command palette", KeyForms::same("up"), Some("CommandPalette"), key_binding_route!(PaletteUp)),
        KeyEntry::new(KeyGroup::Palette, "Move down the command palette", KeyForms::same("down"), Some("CommandPalette"), key_binding_route!(PaletteDown)),
        KeyEntry::new(KeyGroup::Shell, "Move focus to the next control", KeyForms::same("tab"), None, KeyRoute::RootListener),
        KeyEntry::new(KeyGroup::Shell, "Move focus to the previous control", KeyForms::same("shift-tab"), None, KeyRoute::RootListener),
    ]
}
