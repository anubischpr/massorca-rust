//! The rows of the Keyboard shortcuts popover (A108). The list holds no keys of its own: it reads the
//! shortcut table, groups its rows as the spec orders them and filters them by the search.

use massorca_ui::key_table::{KeyEntry, KeyGroup};

/// The note under Agent commands while no session is focused (A108).
pub const NO_SESSION_NOTE: &str = "Type / in a session's composer to see its agent's commands.";

/// The height of one row: `size.control.default`.
pub const ROW_HEIGHT: f32 = 28.0;

/// The height of a group header.
pub const HEADER_HEIGHT: f32 = 24.0;

/// The group headers, in the order the list shows them.
const TITLES: [&str; 6] = [
    "Composer",
    "Agent commands",
    "General",
    "Text fields",
    "Navigation",
    "Command palette",
];

/// The index of the Agent commands group in `TITLES`.
const AGENT_COMMANDS: usize = 1;

/// One row: the action, and its keys spelled as Kbd reads them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutRow {
    pub label: &'static str,
    /// The keys as Kbd spells them, such as `Mod+Shift+M`; `Mod` is Command on macOS and Ctrl elsewhere.
    pub keys: String,
}

/// A group under one header. A note takes the place of rows in a group that has none to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutGroup {
    pub title: &'static str,
    pub rows: Vec<ShortcutRow>,
    pub note: Option<&'static str>,
}

/// The groups the list shows on a platform for `query`, in the order the list gives them. A row
/// shows when its label or its keys contain `query`, ignoring case; a group with no row left hides.
/// Rows with no key on that platform are left out, and the Agent commands note shows only without a
/// query.
pub fn groups(entries: &[KeyEntry], mac: bool, query: &str) -> Vec<ShortcutGroup> {
    let query = query.trim().to_lowercase();
    let mut rows: Vec<Vec<ShortcutRow>> = vec![Vec::new(); TITLES.len()];
    for entry in entries {
        let Some(keys) = entry.keys.form(mac) else {
            continue;
        };
        let row = ShortcutRow {
            label: entry.label,
            keys: kbd_spelling(keys),
        };
        if query.is_empty()
            || row.label.to_lowercase().contains(&query)
            || row.keys.to_lowercase().contains(&query)
        {
            rows[section(entry.group)].push(row);
        }
    }
    TITLES
        .iter()
        .zip(rows)
        .enumerate()
        .filter_map(|(index, (&title, rows))| {
            let note = (index == AGENT_COMMANDS && query.is_empty()).then_some(NO_SESSION_NOTE);
            (!rows.is_empty() || note.is_some()).then_some(ShortcutGroup { title, rows, note })
        })
        .collect()
}

/// The height the groups take: a header per group and a row height per row or note.
pub fn content_height(groups: &[ShortcutGroup]) -> f32 {
    groups
        .iter()
        .map(|group| {
            let lines = group.rows.len() + usize::from(group.note.is_some());
            HEADER_HEIGHT + lines as f32 * ROW_HEIGHT
        })
        .sum()
}

/// The group index a table group lists under: the composer's rows first, then General, then the rest.
fn section(group: KeyGroup) -> usize {
    match group {
        KeyGroup::TextArea
        | KeyGroup::Composer
        | KeyGroup::ModelPicker
        | KeyGroup::ReasoningSlider => 0,
        KeyGroup::Shell => 2,
        KeyGroup::TextField => 3,
        KeyGroup::Rail => 4,
        KeyGroup::Palette => 5,
    }
}

/// The table's keys spelled as Kbd reads them: `cmd-shift-m` as `Mod+Shift+M`, `escape` as `Escape`.
pub fn kbd_spelling(keys: &str) -> String {
    let parts: Vec<&str> = keys.split('-').collect();
    let Some((key, modifiers)) = parts.split_last() else {
        return String::new();
    };
    let mut spelled: Vec<String> = modifiers
        .iter()
        .map(|modifier| modifier_name(modifier).to_owned())
        .collect();
    spelled.push(key_name(key));
    spelled.join("+")
}

fn modifier_name(modifier: &str) -> &str {
    match modifier {
        "cmd" => "Mod",
        "ctrl" => "Ctrl",
        "alt" => "Alt",
        "shift" => "Shift",
        other => other,
    }
}

fn key_name(key: &str) -> String {
    match key {
        "enter" => "Enter".to_owned(),
        "escape" => "Escape".to_owned(),
        "backspace" => "Backspace".to_owned(),
        "delete" => "Delete".to_owned(),
        "tab" => "Tab".to_owned(),
        "space" => "Space".to_owned(),
        "up" => "Up".to_owned(),
        "down" => "Down".to_owned(),
        "left" => "Left".to_owned(),
        "right" => "Right".to_owned(),
        "home" => "Home".to_owned(),
        "end" => "End".to_owned(),
        "pageup" => "PageUp".to_owned(),
        "pagedown" => "PageDown".to_owned(),
        other => other.to_uppercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use massorca_ui::key_table::{KeyForms, KeyRoute};

    fn row(group: KeyGroup, label: &'static str, keys: KeyForms) -> KeyEntry {
        KeyEntry::new(group, label, keys, None, KeyRoute::RootListener)
    }

    fn labels(groups: &[ShortcutGroup]) -> Vec<&'static str> {
        groups
            .iter()
            .flat_map(|group| group.rows.iter().map(|row| row.label))
            .collect()
    }

    #[test]
    fn kbd_spelling_names_modifiers_and_keys_the_way_kbd_reads_them() {
        assert_eq!(kbd_spelling("cmd-shift-m"), "Mod+Shift+M");
        assert_eq!(kbd_spelling("ctrl-shift-/"), "Ctrl+Shift+/");
        assert_eq!(kbd_spelling("alt-enter"), "Alt+Enter");
        assert_eq!(kbd_spelling("escape"), "Escape");
        assert_eq!(kbd_spelling("pagedown"), "PageDown");
        assert_eq!(kbd_spelling("shift-f6"), "Shift+F6");
        assert_eq!(kbd_spelling("cmd-,"), "Mod+,");
    }

    #[test]
    fn the_groups_come_in_the_order_the_list_gives_them() {
        let entries = [
            row(KeyGroup::Rail, "Next rail item", KeyForms::same("down")),
            row(
                KeyGroup::Palette,
                "Move down the palette",
                KeyForms::same("down"),
            ),
            row(KeyGroup::Shell, "Open settings", KeyForms::same("cmd-,")),
            row(KeyGroup::TextField, "Select all", KeyForms::same("cmd-a")),
            row(KeyGroup::TextArea, "Send", KeyForms::same("enter")),
        ];
        let titles: Vec<&str> = groups(&entries, true, "")
            .iter()
            .map(|group| group.title)
            .collect();
        assert_eq!(
            titles,
            [
                "Composer",
                "Agent commands",
                "General",
                "Text fields",
                "Navigation",
                "Command palette",
            ]
        );
    }

    #[test]
    fn a_row_without_a_key_on_this_platform_is_left_out() {
        let entries = [
            row(KeyGroup::Shell, "Undo here", KeyForms::mac_only("cmd-z")),
            row(
                KeyGroup::Shell,
                "Undo there",
                KeyForms::other_only("ctrl-z"),
            ),
        ];
        assert_eq!(labels(&groups(&entries, true, "")), ["Undo here"]);
        assert_eq!(labels(&groups(&entries, false, "")), ["Undo there"]);
    }

    #[test]
    fn the_search_matches_labels_and_keys_and_hides_the_groups_without_a_match() {
        let entries = [
            row(KeyGroup::Shell, "Open settings", KeyForms::same("cmd-,")),
            row(KeyGroup::Shell, "Quick open", KeyForms::same("cmd-p")),
            row(KeyGroup::Rail, "Next rail item", KeyForms::same("down")),
        ];
        assert_eq!(
            labels(&groups(&entries, true, "SETTINGS")),
            ["Open settings"]
        );
        assert_eq!(labels(&groups(&entries, true, "mod+p")), ["Quick open"]);
        let found = groups(&entries, true, "settings");
        let titles: Vec<&str> = found.iter().map(|group| group.title).collect();
        assert_eq!(titles, ["General"]);
        assert!(groups(&entries, true, "xyz").is_empty());
    }

    #[test]
    fn the_agent_commands_note_shows_only_without_a_query() {
        let entries = [row(
            KeyGroup::Shell,
            "Open settings",
            KeyForms::same("cmd-,"),
        )];
        let agent = |found: &[ShortcutGroup]| {
            found
                .iter()
                .find(|group| group.title == "Agent commands")
                .and_then(|group| group.note)
        };
        assert_eq!(agent(&groups(&entries, true, "")), Some(NO_SESSION_NOTE));
        assert_eq!(agent(&groups(&entries, true, "settings")), None);
    }

    #[test]
    fn the_list_holds_every_row_of_the_table_on_the_platform() {
        let table = massorca_ui::key_table::entries();
        let on_mac = table
            .iter()
            .filter(|entry| entry.keys.form(true).is_some())
            .count();
        let listed: usize = groups(&table, true, "")
            .iter()
            .map(|group| group.rows.len())
            .sum();
        assert_eq!(listed, on_mac);
    }

    #[test]
    fn the_content_height_counts_a_header_and_a_line_per_row_and_note() {
        let entries = [row(
            KeyGroup::Shell,
            "Open settings",
            KeyForms::same("cmd-,"),
        )];
        let found = groups(&entries, true, "");
        // General: one header and one row. Agent commands: one header and the note.
        let expected = (HEADER_HEIGHT + ROW_HEIGHT) + (HEADER_HEIGHT + ROW_HEIGHT);
        assert_eq!(content_height(&found), expected);
    }
}
