//! The key table binds the keys the widgets bound before the table, on each platform, and the
//! widgets register exactly those rows.

use std::collections::HashSet;

use gpui::{Keystroke, TestAppContext};

use super::{KeyEntry, KeyForms, KeyGroup, KeyRoute, entries};

/// `(keys, context, action)` of one binding.
type Binding = (&'static str, Option<&'static str>, &'static str);

/// A binding as the app registered it: its keystrokes, its context and its action name.
type Registered = (Vec<Keystroke>, Option<String>, &'static str);

/// The widgets' bindings on macOS, in the order the widgets registered them before the table.
const MAC_BINDINGS: &[Binding] = &[
    ("backspace", Some("TextArea"), "text_area::Backspace"),
    ("delete", Some("TextArea"), "text_area::Delete"),
    ("left", Some("TextArea"), "text_area::MoveLeft"),
    ("right", Some("TextArea"), "text_area::MoveRight"),
    ("up", Some("TextArea"), "text_area::MoveUp"),
    ("down", Some("TextArea"), "text_area::MoveDown"),
    ("shift-left", Some("TextArea"), "text_area::SelectLeft"),
    ("shift-right", Some("TextArea"), "text_area::SelectRight"),
    ("shift-up", Some("TextArea"), "text_area::SelectUp"),
    ("shift-down", Some("TextArea"), "text_area::SelectDown"),
    ("pageup", Some("TextArea"), "text_area::MovePageUp"),
    ("pagedown", Some("TextArea"), "text_area::MovePageDown"),
    ("shift-pageup", Some("TextArea"), "text_area::SelectPageUp"),
    (
        "shift-pagedown",
        Some("TextArea"),
        "text_area::SelectPageDown",
    ),
    ("home", Some("TextArea"), "text_area::MoveRowStart"),
    ("end", Some("TextArea"), "text_area::MoveRowEnd"),
    ("shift-home", Some("TextArea"), "text_area::SelectRowStart"),
    ("shift-end", Some("TextArea"), "text_area::SelectRowEnd"),
    ("cmd-a", Some("TextArea"), "text_area::SelectAll"),
    ("cmd-c", Some("TextArea"), "text_area::CopySelection"),
    ("cmd-x", Some("TextArea"), "text_area::CutSelection"),
    ("cmd-v", Some("TextArea"), "text_area::PasteText"),
    ("enter", Some("TextArea"), "text_area::Submit"),
    (
        "cmd-enter",
        Some("TextArea"),
        "text_area::SubmitWithModifier",
    ),
    ("shift-enter", Some("TextArea"), "text_area::InsertNewline"),
    ("escape", Some("TextArea"), "text_area::Cancel"),
    ("cmd-z", Some("TextArea"), "text_editing::Undo"),
    ("cmd-shift-z", Some("TextArea"), "text_editing::Redo"),
    ("alt-left", Some("TextArea"), "text_editing::MoveWordLeft"),
    ("alt-right", Some("TextArea"), "text_editing::MoveWordRight"),
    (
        "alt-shift-left",
        Some("TextArea"),
        "text_editing::SelectWordLeft",
    ),
    (
        "alt-shift-right",
        Some("TextArea"),
        "text_editing::SelectWordRight",
    ),
    (
        "alt-backspace",
        Some("TextArea"),
        "text_editing::DeleteWordBackward",
    ),
    (
        "alt-delete",
        Some("TextArea"),
        "text_editing::DeleteWordForward",
    ),
    ("cmd-left", Some("TextArea"), "text_area::MoveRowStart"),
    ("cmd-right", Some("TextArea"), "text_area::MoveRowEnd"),
    (
        "cmd-shift-left",
        Some("TextArea"),
        "text_area::SelectRowStart",
    ),
    (
        "cmd-shift-right",
        Some("TextArea"),
        "text_area::SelectRowEnd",
    ),
    ("cmd-up", Some("TextArea"), "text_area::MoveDocumentStart"),
    ("cmd-down", Some("TextArea"), "text_area::MoveDocumentEnd"),
    (
        "cmd-shift-up",
        Some("TextArea"),
        "text_area::SelectDocumentStart",
    ),
    (
        "cmd-shift-down",
        Some("TextArea"),
        "text_area::SelectDocumentEnd",
    ),
    ("escape", Some("ModelPicker"), "model_picker::Close"),
    ("up", Some("ModelPicker"), "model_picker::MoveUp"),
    ("down", Some("ModelPicker"), "model_picker::MoveDown"),
    (
        "alt-enter",
        Some("ModelPicker"),
        "model_picker::ToggleFavourite",
    ),
    ("cmd-1", Some("ModelPicker"), "model_picker::Shortcut1"),
    ("cmd-2", Some("ModelPicker"), "model_picker::Shortcut2"),
    ("cmd-3", Some("ModelPicker"), "model_picker::Shortcut3"),
    ("cmd-4", Some("ModelPicker"), "model_picker::Shortcut4"),
    (
        "up",
        Some("ReasoningSlider"),
        "reasoning_slider::RaiseLevel",
    ),
    (
        "right",
        Some("ReasoningSlider"),
        "reasoning_slider::RaiseLevel",
    ),
    (
        "down",
        Some("ReasoningSlider"),
        "reasoning_slider::LowerLevel",
    ),
    (
        "left",
        Some("ReasoningSlider"),
        "reasoning_slider::LowerLevel",
    ),
    (
        "home",
        Some("ReasoningSlider"),
        "reasoning_slider::FirstLevel",
    ),
    (
        "pagedown",
        Some("ReasoningSlider"),
        "reasoning_slider::FirstLevel",
    ),
    (
        "end",
        Some("ReasoningSlider"),
        "reasoning_slider::LastLevel",
    ),
    (
        "pageup",
        Some("ReasoningSlider"),
        "reasoning_slider::LastLevel",
    ),
    ("backspace", Some("TextField"), "text_field::Backspace"),
    ("delete", Some("TextField"), "text_field::Delete"),
    ("left", Some("TextField"), "text_field::MoveLeft"),
    ("right", Some("TextField"), "text_field::MoveRight"),
    ("shift-left", Some("TextField"), "text_field::SelectLeft"),
    ("shift-right", Some("TextField"), "text_field::SelectRight"),
    ("home", Some("TextField"), "text_field::MoveHome"),
    ("end", Some("TextField"), "text_field::MoveEnd"),
    ("shift-home", Some("TextField"), "text_field::SelectHome"),
    ("shift-end", Some("TextField"), "text_field::SelectEnd"),
    ("cmd-a", Some("TextField"), "text_field::SelectAll"),
    ("cmd-c", Some("TextField"), "text_field::CopySelection"),
    ("cmd-x", Some("TextField"), "text_field::CutSelection"),
    ("cmd-v", Some("TextField"), "text_field::PasteText"),
    ("enter", Some("TextField"), "text_field::Submit"),
    ("cmd-z", Some("TextField"), "text_editing::Undo"),
    ("cmd-shift-z", Some("TextField"), "text_editing::Redo"),
    ("alt-left", Some("TextField"), "text_editing::MoveWordLeft"),
    (
        "alt-right",
        Some("TextField"),
        "text_editing::MoveWordRight",
    ),
    (
        "alt-shift-left",
        Some("TextField"),
        "text_editing::SelectWordLeft",
    ),
    (
        "alt-shift-right",
        Some("TextField"),
        "text_editing::SelectWordRight",
    ),
    (
        "alt-backspace",
        Some("TextField"),
        "text_editing::DeleteWordBackward",
    ),
    (
        "alt-delete",
        Some("TextField"),
        "text_editing::DeleteWordForward",
    ),
    ("cmd-left", Some("TextField"), "text_field::MoveHome"),
    ("cmd-right", Some("TextField"), "text_field::MoveEnd"),
    (
        "cmd-shift-left",
        Some("TextField"),
        "text_field::SelectHome",
    ),
    (
        "cmd-shift-right",
        Some("TextField"),
        "text_field::SelectEnd",
    ),
    ("cmd-up", Some("TextField"), "text_field::MoveHome"),
    ("cmd-down", Some("TextField"), "text_field::MoveEnd"),
    ("cmd-shift-up", Some("TextField"), "text_field::SelectHome"),
    ("cmd-shift-down", Some("TextField"), "text_field::SelectEnd"),
    ("cmd-shift-m", Some("Composer"), "composer::OpenModelPicker"),
];

/// The widgets' bindings on the other platforms, in the order they were registered before the table.
const OTHER_BINDINGS: &[Binding] = &[
    ("backspace", Some("TextArea"), "text_area::Backspace"),
    ("delete", Some("TextArea"), "text_area::Delete"),
    ("left", Some("TextArea"), "text_area::MoveLeft"),
    ("right", Some("TextArea"), "text_area::MoveRight"),
    ("up", Some("TextArea"), "text_area::MoveUp"),
    ("down", Some("TextArea"), "text_area::MoveDown"),
    ("shift-left", Some("TextArea"), "text_area::SelectLeft"),
    ("shift-right", Some("TextArea"), "text_area::SelectRight"),
    ("shift-up", Some("TextArea"), "text_area::SelectUp"),
    ("shift-down", Some("TextArea"), "text_area::SelectDown"),
    ("pageup", Some("TextArea"), "text_area::MovePageUp"),
    ("pagedown", Some("TextArea"), "text_area::MovePageDown"),
    ("shift-pageup", Some("TextArea"), "text_area::SelectPageUp"),
    (
        "shift-pagedown",
        Some("TextArea"),
        "text_area::SelectPageDown",
    ),
    ("home", Some("TextArea"), "text_area::MoveRowStart"),
    ("end", Some("TextArea"), "text_area::MoveRowEnd"),
    ("shift-home", Some("TextArea"), "text_area::SelectRowStart"),
    ("shift-end", Some("TextArea"), "text_area::SelectRowEnd"),
    ("ctrl-a", Some("TextArea"), "text_area::SelectAll"),
    ("ctrl-c", Some("TextArea"), "text_area::CopySelection"),
    ("ctrl-x", Some("TextArea"), "text_area::CutSelection"),
    ("ctrl-v", Some("TextArea"), "text_area::PasteText"),
    ("enter", Some("TextArea"), "text_area::Submit"),
    (
        "ctrl-enter",
        Some("TextArea"),
        "text_area::SubmitWithModifier",
    ),
    ("shift-enter", Some("TextArea"), "text_area::InsertNewline"),
    ("escape", Some("TextArea"), "text_area::Cancel"),
    ("ctrl-z", Some("TextArea"), "text_editing::Undo"),
    ("ctrl-y", Some("TextArea"), "text_editing::Redo"),
    ("ctrl-shift-z", Some("TextArea"), "text_editing::Redo"),
    ("ctrl-left", Some("TextArea"), "text_editing::MoveWordLeft"),
    (
        "ctrl-right",
        Some("TextArea"),
        "text_editing::MoveWordRight",
    ),
    (
        "ctrl-shift-left",
        Some("TextArea"),
        "text_editing::SelectWordLeft",
    ),
    (
        "ctrl-shift-right",
        Some("TextArea"),
        "text_editing::SelectWordRight",
    ),
    (
        "ctrl-backspace",
        Some("TextArea"),
        "text_editing::DeleteWordBackward",
    ),
    (
        "ctrl-delete",
        Some("TextArea"),
        "text_editing::DeleteWordForward",
    ),
    (
        "ctrl-home",
        Some("TextArea"),
        "text_area::MoveDocumentStart",
    ),
    ("ctrl-end", Some("TextArea"), "text_area::MoveDocumentEnd"),
    (
        "ctrl-shift-home",
        Some("TextArea"),
        "text_area::SelectDocumentStart",
    ),
    (
        "ctrl-shift-end",
        Some("TextArea"),
        "text_area::SelectDocumentEnd",
    ),
    ("escape", Some("ModelPicker"), "model_picker::Close"),
    ("up", Some("ModelPicker"), "model_picker::MoveUp"),
    ("down", Some("ModelPicker"), "model_picker::MoveDown"),
    (
        "alt-enter",
        Some("ModelPicker"),
        "model_picker::ToggleFavourite",
    ),
    ("ctrl-1", Some("ModelPicker"), "model_picker::Shortcut1"),
    ("ctrl-2", Some("ModelPicker"), "model_picker::Shortcut2"),
    ("ctrl-3", Some("ModelPicker"), "model_picker::Shortcut3"),
    ("ctrl-4", Some("ModelPicker"), "model_picker::Shortcut4"),
    (
        "up",
        Some("ReasoningSlider"),
        "reasoning_slider::RaiseLevel",
    ),
    (
        "right",
        Some("ReasoningSlider"),
        "reasoning_slider::RaiseLevel",
    ),
    (
        "down",
        Some("ReasoningSlider"),
        "reasoning_slider::LowerLevel",
    ),
    (
        "left",
        Some("ReasoningSlider"),
        "reasoning_slider::LowerLevel",
    ),
    (
        "home",
        Some("ReasoningSlider"),
        "reasoning_slider::FirstLevel",
    ),
    (
        "pagedown",
        Some("ReasoningSlider"),
        "reasoning_slider::FirstLevel",
    ),
    (
        "end",
        Some("ReasoningSlider"),
        "reasoning_slider::LastLevel",
    ),
    (
        "pageup",
        Some("ReasoningSlider"),
        "reasoning_slider::LastLevel",
    ),
    ("backspace", Some("TextField"), "text_field::Backspace"),
    ("delete", Some("TextField"), "text_field::Delete"),
    ("left", Some("TextField"), "text_field::MoveLeft"),
    ("right", Some("TextField"), "text_field::MoveRight"),
    ("shift-left", Some("TextField"), "text_field::SelectLeft"),
    ("shift-right", Some("TextField"), "text_field::SelectRight"),
    ("home", Some("TextField"), "text_field::MoveHome"),
    ("end", Some("TextField"), "text_field::MoveEnd"),
    ("shift-home", Some("TextField"), "text_field::SelectHome"),
    ("shift-end", Some("TextField"), "text_field::SelectEnd"),
    ("ctrl-a", Some("TextField"), "text_field::SelectAll"),
    ("ctrl-c", Some("TextField"), "text_field::CopySelection"),
    ("ctrl-x", Some("TextField"), "text_field::CutSelection"),
    ("ctrl-v", Some("TextField"), "text_field::PasteText"),
    ("enter", Some("TextField"), "text_field::Submit"),
    ("ctrl-z", Some("TextField"), "text_editing::Undo"),
    ("ctrl-y", Some("TextField"), "text_editing::Redo"),
    ("ctrl-shift-z", Some("TextField"), "text_editing::Redo"),
    ("ctrl-left", Some("TextField"), "text_editing::MoveWordLeft"),
    (
        "ctrl-right",
        Some("TextField"),
        "text_editing::MoveWordRight",
    ),
    (
        "ctrl-shift-left",
        Some("TextField"),
        "text_editing::SelectWordLeft",
    ),
    (
        "ctrl-shift-right",
        Some("TextField"),
        "text_editing::SelectWordRight",
    ),
    (
        "ctrl-backspace",
        Some("TextField"),
        "text_editing::DeleteWordBackward",
    ),
    (
        "ctrl-delete",
        Some("TextField"),
        "text_editing::DeleteWordForward",
    ),
    ("ctrl-home", Some("TextField"), "text_field::MoveHome"),
    ("ctrl-end", Some("TextField"), "text_field::MoveEnd"),
    (
        "ctrl-shift-home",
        Some("TextField"),
        "text_field::SelectHome",
    ),
    ("ctrl-shift-end", Some("TextField"), "text_field::SelectEnd"),
    (
        "ctrl-shift-m",
        Some("Composer"),
        "composer::OpenModelPicker",
    ),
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

/// The keys one widget's row for `action` binds on one platform, in row order.
fn keys_in(group: KeyGroup, action: &str, mac: bool) -> Vec<&'static str> {
    entries()
        .iter()
        .filter(|row| row.group == group)
        .filter_map(|row| match row.route {
            KeyRoute::Binding { action: bound, .. } if bound().name() == action => {
                row.keys.form(mac)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn the_modifier_send_row_reads_send_from_any_line() {
    assert!(
        entries()
            .iter()
            .any(|entry| entry.label == "Send from any line")
    );
}

#[test]
fn mac_bindings_match_the_widgets_bindings_before_the_table() {
    assert_eq!(binding_rows(&entries(), true), MAC_BINDINGS);
}

#[test]
fn other_platform_bindings_match_the_widgets_bindings_before_the_table() {
    assert_eq!(binding_rows(&entries(), false), OTHER_BINDINGS);
}

#[test]
fn every_keystroke_parses_on_each_platform() {
    for row in entries() {
        for mac in [true, false] {
            if let Some(keys) = row.keys.form(mac) {
                assert!(Keystroke::parse(keys).is_ok(), "{keys} is not a keystroke");
            }
        }
    }
}

#[test]
fn every_row_has_a_label_and_no_context_binds_a_key_twice() {
    let rows = entries();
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

#[test]
fn command_or_control_spells_the_key_per_platform() {
    assert_eq!(
        crate::cmd_or_ctrl!("a"),
        KeyForms {
            mac: Some("cmd-a"),
            other: Some("ctrl-a"),
        }
    );
}

#[test]
fn undo_and_redo_use_command_on_macos_and_control_elsewhere() {
    assert_eq!(
        keys_in(KeyGroup::TextArea, "text_editing::Undo", true),
        ["cmd-z"]
    );
    assert_eq!(
        keys_in(KeyGroup::TextArea, "text_editing::Redo", true),
        ["cmd-shift-z"]
    );
    assert_eq!(
        keys_in(KeyGroup::TextArea, "text_editing::Undo", false),
        ["ctrl-z"]
    );
    assert_eq!(
        keys_in(KeyGroup::TextArea, "text_editing::Redo", false),
        ["ctrl-y", "ctrl-shift-z"]
    );
    assert_eq!(
        keys_in(KeyGroup::TextField, "text_editing::Undo", true),
        ["cmd-z"]
    );
    assert_eq!(
        keys_in(KeyGroup::TextField, "text_editing::Undo", false),
        ["ctrl-z"]
    );
}

#[test]
fn word_motion_and_deletion_use_option_on_macos_and_control_elsewhere() {
    assert_eq!(
        keys_in(KeyGroup::TextField, "text_editing::MoveWordLeft", true),
        ["alt-left"]
    );
    assert_eq!(
        keys_in(KeyGroup::TextField, "text_editing::SelectWordRight", true),
        ["alt-shift-right"]
    );
    assert_eq!(
        keys_in(KeyGroup::TextArea, "text_editing::DeleteWordBackward", true),
        ["alt-backspace"]
    );
    assert_eq!(
        keys_in(KeyGroup::TextArea, "text_editing::DeleteWordForward", true),
        ["alt-delete"]
    );
    assert_eq!(
        keys_in(KeyGroup::TextField, "text_editing::MoveWordLeft", false),
        ["ctrl-left"]
    );
    assert_eq!(
        keys_in(KeyGroup::TextField, "text_editing::SelectWordLeft", false),
        ["ctrl-shift-left"]
    );
    assert_eq!(
        keys_in(
            KeyGroup::TextArea,
            "text_editing::DeleteWordBackward",
            false
        ),
        ["ctrl-backspace"]
    );
    assert_eq!(
        keys_in(KeyGroup::TextArea, "text_editing::DeleteWordForward", false),
        ["ctrl-delete"]
    );
}

#[test]
fn line_and_document_edges_follow_each_platform() {
    assert_eq!(
        keys_in(KeyGroup::TextArea, "text_area::MoveRowStart", true),
        ["home", "cmd-left"]
    );
    assert_eq!(
        keys_in(KeyGroup::TextArea, "text_area::MoveDocumentStart", true),
        ["cmd-up"]
    );
    assert_eq!(
        keys_in(KeyGroup::TextArea, "text_area::MoveDocumentStart", false),
        ["ctrl-home"]
    );
    assert_eq!(
        keys_in(KeyGroup::TextArea, "text_area::SelectDocumentEnd", false),
        ["ctrl-shift-end"]
    );
    assert_eq!(
        keys_in(KeyGroup::TextField, "text_field::MoveHome", true),
        ["home", "cmd-left", "cmd-up"]
    );
    assert_eq!(
        keys_in(KeyGroup::TextField, "text_field::MoveHome", false),
        ["home", "ctrl-home"]
    );
}

#[gpui::test]
fn composer_bind_keys_registers_every_row_for_this_platform(cx: &mut TestAppContext) {
    cx.update(crate::components::composer::bind_keys);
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
    let mut expected: Vec<Registered> = binding_rows(&entries(), cfg!(target_os = "macos"))
        .into_iter()
        .map(|(keys, context, action)| {
            let keystroke = Keystroke::parse(keys).expect("the table's keys are valid keystrokes");
            (vec![keystroke], context.map(str::to_string), action)
        })
        .collect();
    registered.sort_by_key(|row| format!("{row:?}"));
    expected.sort_by_key(|row| format!("{row:?}"));
    assert_eq!(registered, expected);
}
