//! The shell's key table: its rows bind what the shell bound before the table, and the app binds
//! exactly those rows.

use std::collections::HashSet;

use gpui::{Keystroke, TestAppContext};
use massorca_ui::key_table::{KeyEntry, KeyRoute};

use super::actions;
use super::key_table::{all_entries, shell_entries};

/// `(keys, context, action)` of one binding.
type Binding = (&'static str, Option<&'static str>, &'static str);

/// A binding as the app registered it: its keystrokes, its context and its action name.
type Registered = (Vec<Keystroke>, Option<String>, &'static str);

/// The shell's bindings on macOS, in registration order.
const MAC_BINDINGS: &[Binding] = &[
    ("escape", None, "shell::CloseOverlay"),
    ("f6", None, "shell::CycleRegionForward"),
    ("shift-f6", None, "shell::CycleRegionBackward"),
    ("cmd-k", None, "shell::ToggleCommandPalette"),
    ("cmd-p", None, "shell::OpenQuickOpen"),
    ("cmd-,", None, "shell::OpenSettings"),
    ("cmd-/", None, "shell::ToggleShortcutList"),
    ("up", Some("ActivityRail"), "shell::RailPrevious"),
    ("down", Some("ActivityRail"), "shell::RailNext"),
    ("home", Some("ActivityRail"), "shell::RailFirst"),
    ("end", Some("ActivityRail"), "shell::RailLast"),
    ("up", Some("CommandPalette"), "shell::PaletteUp"),
    ("down", Some("CommandPalette"), "shell::PaletteDown"),
];

/// The shell's bindings on the other platforms, in registration order.
const OTHER_BINDINGS: &[Binding] = &[
    ("escape", None, "shell::CloseOverlay"),
    ("f6", None, "shell::CycleRegionForward"),
    ("shift-f6", None, "shell::CycleRegionBackward"),
    ("ctrl-k", None, "shell::ToggleCommandPalette"),
    ("ctrl-p", None, "shell::OpenQuickOpen"),
    ("ctrl-,", None, "shell::OpenSettings"),
    ("ctrl-/", None, "shell::ToggleShortcutList"),
    ("ctrl-shift-/", None, "shell::ToggleShortcutList"),
    ("up", Some("ActivityRail"), "shell::RailPrevious"),
    ("down", Some("ActivityRail"), "shell::RailNext"),
    ("home", Some("ActivityRail"), "shell::RailFirst"),
    ("end", Some("ActivityRail"), "shell::RailLast"),
    ("up", Some("CommandPalette"), "shell::PaletteUp"),
    ("down", Some("CommandPalette"), "shell::PaletteDown"),
];

/// The bindings `rows` make on one platform, in row order. Listener rows bind nothing.
fn binding_rows(rows: &[KeyEntry], mac: bool) -> Vec<Binding> {
    rows.iter()
        .filter_map(|row| match row.route {
            KeyRoute::Binding { action, .. } => row
                .keys
                .form(mac)
                .map(|keys| (keys, row.context, action().name())),
            KeyRoute::RootListener => None,
        })
        .collect()
}

#[test]
fn shell_rows_bind_what_the_shell_bound_before_the_table() {
    assert_eq!(binding_rows(&shell_entries(), true), MAC_BINDINGS);
    assert_eq!(binding_rows(&shell_entries(), false), OTHER_BINDINGS);
}

#[gpui::test]
fn bind_keys_registers_the_shell_rows_for_this_platform(cx: &mut TestAppContext) {
    cx.update(actions::bind_keys);
    let mut registered: Vec<Registered> = cx.update(|cx| {
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        keymap
            .bindings()
            .map(|binding| {
                (
                    binding
                        .keystrokes()
                        .iter()
                        .map(|key| key.inner().clone())
                        .collect(),
                    binding.predicate().map(|predicate| predicate.to_string()),
                    binding.action().name(),
                )
            })
            .collect()
    });
    let mut expected: Vec<Registered> = binding_rows(&shell_entries(), cfg!(target_os = "macos"))
        .into_iter()
        .map(|(keys, context, action)| {
            let keystroke = Keystroke::parse(keys).expect("the shell's keys are valid keystrokes");
            (vec![keystroke], context.map(str::to_string), action)
        })
        .collect();
    registered.sort_by_key(|row| format!("{row:?}"));
    expected.sort_by_key(|row| format!("{row:?}"));
    assert_eq!(registered, expected);
}

#[test]
fn every_row_has_a_label_and_no_context_binds_a_key_twice() {
    let rows = all_entries();
    assert!(rows.iter().all(|row| !row.label.is_empty()));
    for mac in [true, false] {
        let mut seen = HashSet::new();
        for (keys, context, action) in binding_rows(&rows, mac) {
            assert!(
                seen.insert((keys, context)),
                "{keys} is bound twice in {context:?} for {action}"
            );
        }
    }
}
