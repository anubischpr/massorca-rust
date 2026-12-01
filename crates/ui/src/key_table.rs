//! The key-binding table: every shortcut the design system binds, as one list of rows. Widgets
//! register their rows from it, and a shortcut list reads the same rows, so the two cannot drift.

use gpui::{Action, App, KeyBinding};

use crate::components::composer;
use crate::components::model_picker::reasoning_slider::{
    self, FirstLevel, LastLevel, LowerLevel, RaiseLevel,
};
use crate::components::model_picker::{
    self, Close, MoveDown, MoveUp, Shortcut1, Shortcut2, Shortcut3, Shortcut4, ToggleFavourite,
};
use crate::components::text_editing::text_area;
use crate::components::text_editing::{
    DeleteWordBackward, DeleteWordForward, MoveWordLeft, MoveWordRight, Redo, SelectWordLeft,
    SelectWordRight, Undo,
};
use crate::components::text_field;

/// The keys of one row on each platform; `None` where that platform binds nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyForms {
    pub mac: Option<&'static str>,
    pub other: Option<&'static str>,
}

impl KeyForms {
    /// The same keys on every platform.
    pub const fn same(keys: &'static str) -> Self {
        Self {
            mac: Some(keys),
            other: Some(keys),
        }
    }

    /// Keys bound on macOS only.
    pub const fn mac_only(keys: &'static str) -> Self {
        Self {
            mac: Some(keys),
            other: None,
        }
    }

    /// Keys bound on the other platforms only.
    pub const fn other_only(keys: &'static str) -> Self {
        Self {
            mac: None,
            other: Some(keys),
        }
    }

    /// The keys bound on the macOS platform when `mac` is set, otherwise on the others.
    pub const fn form(self, mac: bool) -> Option<&'static str> {
        if mac { self.mac } else { self.other }
    }
}

/// How a row takes effect: a key binding that runs an action, or a root listener.
#[derive(Clone, Copy, Debug)]
pub enum KeyRoute {
    /// Registered through `KeyBinding::new` with the row's keys and context.
    Binding {
        action: fn() -> Box<dyn Action>,
        bind: fn(&'static str, Option<&str>) -> KeyBinding,
    },
    /// Handled by a root key listener, not a binding. Listed so the shortcut list is complete.
    RootListener,
}

/// The widget or part of the app a row belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyGroup {
    Shell,
    Rail,
    Palette,
    Composer,
    TextArea,
    TextField,
    ModelPicker,
    ReasoningSlider,
}

/// One shortcut row: what it does, where it is bound and how.
#[derive(Clone, Copy, Debug)]
pub struct KeyEntry {
    pub group: KeyGroup,
    pub label: &'static str,
    pub keys: KeyForms,
    pub context: Option<&'static str>,
    pub route: KeyRoute,
}

impl KeyEntry {
    pub const fn new(
        group: KeyGroup,
        label: &'static str,
        keys: KeyForms,
        context: Option<&'static str>,
        route: KeyRoute,
    ) -> Self {
        Self {
            group,
            label,
            keys,
            context,
            route,
        }
    }
}

/// Command on macOS and Control elsewhere, as a `KeyForms`: `KeyBinding` cannot spell `secondary-`.
#[macro_export]
macro_rules! cmd_or_ctrl {
    ($key:literal) => {
        $crate::key_table::KeyForms {
            mac: Some(concat!("cmd-", $key)),
            other: Some(concat!("ctrl-", $key)),
        }
    };
}

/// The route that binds `$action` through `KeyBinding::new`, with the row's keys and context.
#[macro_export]
macro_rules! key_binding_route {
    ($action:path) => {
        $crate::key_table::KeyRoute::Binding {
            action: || -> ::std::boxed::Box<dyn ::gpui::Action> { ::std::boxed::Box::new($action) },
            bind: |keys: &'static str, context: Option<&str>| {
                ::gpui::KeyBinding::new(keys, $action, context)
            },
        }
    };
}

/// Every row the design system binds, grouped by widget and in each widget's registration order.
pub fn entries() -> Vec<KeyEntry> {
    let mut rows = text_area_rows();
    rows.extend(model_picker_rows());
    rows.extend(reasoning_slider_rows());
    rows.extend(text_field_rows());
    rows.extend(composer_rows());
    rows
}

/// Registers the bindings of `rows` for the platform this build targets, in order. Listener rows
/// are not bindings and are skipped.
pub fn register(cx: &mut App, rows: &[KeyEntry]) {
    let bindings: Vec<KeyBinding> = rows
        .iter()
        .filter_map(|row| match row.route {
            KeyRoute::Binding { bind, .. } => row
                .keys
                .form(cfg!(target_os = "macos"))
                .map(|keys| bind(keys, row.context)),
            KeyRoute::RootListener => None,
        })
        .collect();
    cx.bind_keys(bindings);
}

/// Registers the bindings of one group of the design system's rows.
pub fn bind_group(cx: &mut App, group: KeyGroup) {
    let rows: Vec<KeyEntry> = entries()
        .into_iter()
        .filter(|row| row.group == group)
        .collect();
    register(cx, &rows);
}

#[rustfmt::skip]
fn text_area_rows() -> Vec<KeyEntry> {
    let context = Some(text_area::KEY_CONTEXT);
    let row = |label: &'static str, keys: KeyForms, route: KeyRoute| {
        KeyEntry::new(KeyGroup::TextArea, label, keys, context, route)
    };
    vec![
        row("Delete before the caret", KeyForms::same("backspace"), key_binding_route!(text_area::Backspace)),
        row("Delete after the caret", KeyForms::same("delete"), key_binding_route!(text_area::Delete)),
        row("Move left", KeyForms::same("left"), key_binding_route!(text_area::MoveLeft)),
        row("Move right", KeyForms::same("right"), key_binding_route!(text_area::MoveRight)),
        row("Move up a line", KeyForms::same("up"), key_binding_route!(text_area::MoveUp)),
        row("Move down a line", KeyForms::same("down"), key_binding_route!(text_area::MoveDown)),
        row("Extend the selection left", KeyForms::same("shift-left"), key_binding_route!(text_area::SelectLeft)),
        row("Extend the selection right", KeyForms::same("shift-right"), key_binding_route!(text_area::SelectRight)),
        row("Extend the selection up a line", KeyForms::same("shift-up"), key_binding_route!(text_area::SelectUp)),
        row("Extend the selection down a line", KeyForms::same("shift-down"), key_binding_route!(text_area::SelectDown)),
        row("Go to the start of the line", KeyForms::same("home"), key_binding_route!(text_area::MoveRowStart)),
        row("Go to the end of the line", KeyForms::same("end"), key_binding_route!(text_area::MoveRowEnd)),
        row("Extend the selection to the start of the line", KeyForms::same("shift-home"), key_binding_route!(text_area::SelectRowStart)),
        row("Extend the selection to the end of the line", KeyForms::same("shift-end"), key_binding_route!(text_area::SelectRowEnd)),
        row("Select all", crate::cmd_or_ctrl!("a"), key_binding_route!(text_area::SelectAll)),
        row("Copy", crate::cmd_or_ctrl!("c"), key_binding_route!(text_area::CopySelection)),
        row("Cut", crate::cmd_or_ctrl!("x"), key_binding_route!(text_area::CutSelection)),
        row("Paste", crate::cmd_or_ctrl!("v"), key_binding_route!(text_area::PasteText)),
        row("Send", KeyForms::same("enter"), key_binding_route!(text_area::Submit)),
        row("Send with the modifier", crate::cmd_or_ctrl!("enter"), key_binding_route!(text_area::SubmitWithModifier)),
        row("New line", KeyForms::same("shift-enter"), key_binding_route!(text_area::InsertNewline)),
        row("Cancel", KeyForms::same("escape"), key_binding_route!(text_area::Cancel)),
        // Shared editing shortcuts, macOS form first, then the other platforms' form.
        row("Undo", KeyForms::mac_only("cmd-z"), key_binding_route!(Undo)),
        row("Redo", KeyForms::mac_only("cmd-shift-z"), key_binding_route!(Redo)),
        row("Move one word left", KeyForms::mac_only("alt-left"), key_binding_route!(MoveWordLeft)),
        row("Move one word right", KeyForms::mac_only("alt-right"), key_binding_route!(MoveWordRight)),
        row("Extend the selection one word left", KeyForms::mac_only("alt-shift-left"), key_binding_route!(SelectWordLeft)),
        row("Extend the selection one word right", KeyForms::mac_only("alt-shift-right"), key_binding_route!(SelectWordRight)),
        row("Delete the word before the caret", KeyForms::mac_only("alt-backspace"), key_binding_route!(DeleteWordBackward)),
        row("Delete the word after the caret", KeyForms::mac_only("alt-delete"), key_binding_route!(DeleteWordForward)),
        row("Go to the start of the line", KeyForms::mac_only("cmd-left"), key_binding_route!(text_area::MoveRowStart)),
        row("Go to the end of the line", KeyForms::mac_only("cmd-right"), key_binding_route!(text_area::MoveRowEnd)),
        row("Extend the selection to the start of the line", KeyForms::mac_only("cmd-shift-left"), key_binding_route!(text_area::SelectRowStart)),
        row("Extend the selection to the end of the line", KeyForms::mac_only("cmd-shift-right"), key_binding_route!(text_area::SelectRowEnd)),
        row("Go to the start of the text", KeyForms::mac_only("cmd-up"), key_binding_route!(text_area::MoveDocumentStart)),
        row("Go to the end of the text", KeyForms::mac_only("cmd-down"), key_binding_route!(text_area::MoveDocumentEnd)),
        row("Extend the selection to the start of the text", KeyForms::mac_only("cmd-shift-up"), key_binding_route!(text_area::SelectDocumentStart)),
        row("Extend the selection to the end of the text", KeyForms::mac_only("cmd-shift-down"), key_binding_route!(text_area::SelectDocumentEnd)),
        row("Undo", KeyForms::other_only("ctrl-z"), key_binding_route!(Undo)),
        row("Redo", KeyForms::other_only("ctrl-y"), key_binding_route!(Redo)),
        row("Redo", KeyForms::other_only("ctrl-shift-z"), key_binding_route!(Redo)),
        row("Move one word left", KeyForms::other_only("ctrl-left"), key_binding_route!(MoveWordLeft)),
        row("Move one word right", KeyForms::other_only("ctrl-right"), key_binding_route!(MoveWordRight)),
        row("Extend the selection one word left", KeyForms::other_only("ctrl-shift-left"), key_binding_route!(SelectWordLeft)),
        row("Extend the selection one word right", KeyForms::other_only("ctrl-shift-right"), key_binding_route!(SelectWordRight)),
        row("Delete the word before the caret", KeyForms::other_only("ctrl-backspace"), key_binding_route!(DeleteWordBackward)),
        row("Delete the word after the caret", KeyForms::other_only("ctrl-delete"), key_binding_route!(DeleteWordForward)),
        row("Go to the start of the text", KeyForms::other_only("ctrl-home"), key_binding_route!(text_area::MoveDocumentStart)),
        row("Go to the end of the text", KeyForms::other_only("ctrl-end"), key_binding_route!(text_area::MoveDocumentEnd)),
        row("Extend the selection to the start of the text", KeyForms::other_only("ctrl-shift-home"), key_binding_route!(text_area::SelectDocumentStart)),
        row("Extend the selection to the end of the text", KeyForms::other_only("ctrl-shift-end"), key_binding_route!(text_area::SelectDocumentEnd)),
    ]
}

#[rustfmt::skip]
fn text_field_rows() -> Vec<KeyEntry> {
    let context = Some(text_field::KEY_CONTEXT);
    let row = |label: &'static str, keys: KeyForms, route: KeyRoute| {
        KeyEntry::new(KeyGroup::TextField, label, keys, context, route)
    };
    vec![
        row("Delete before the caret", KeyForms::same("backspace"), key_binding_route!(text_field::Backspace)),
        row("Delete after the caret", KeyForms::same("delete"), key_binding_route!(text_field::Delete)),
        row("Move left", KeyForms::same("left"), key_binding_route!(text_field::MoveLeft)),
        row("Move right", KeyForms::same("right"), key_binding_route!(text_field::MoveRight)),
        row("Extend the selection left", KeyForms::same("shift-left"), key_binding_route!(text_field::SelectLeft)),
        row("Extend the selection right", KeyForms::same("shift-right"), key_binding_route!(text_field::SelectRight)),
        row("Go to the start of the field", KeyForms::same("home"), key_binding_route!(text_field::MoveHome)),
        row("Go to the end of the field", KeyForms::same("end"), key_binding_route!(text_field::MoveEnd)),
        row("Extend the selection to the start of the field", KeyForms::same("shift-home"), key_binding_route!(text_field::SelectHome)),
        row("Extend the selection to the end of the field", KeyForms::same("shift-end"), key_binding_route!(text_field::SelectEnd)),
        row("Select all", crate::cmd_or_ctrl!("a"), key_binding_route!(text_field::SelectAll)),
        row("Copy", crate::cmd_or_ctrl!("c"), key_binding_route!(text_field::CopySelection)),
        row("Cut", crate::cmd_or_ctrl!("x"), key_binding_route!(text_field::CutSelection)),
        row("Paste", crate::cmd_or_ctrl!("v"), key_binding_route!(text_field::PasteText)),
        row("Submit", KeyForms::same("enter"), key_binding_route!(text_field::Submit)),
        // Shared editing shortcuts, macOS form first, then the other platforms' form.
        row("Undo", KeyForms::mac_only("cmd-z"), key_binding_route!(Undo)),
        row("Redo", KeyForms::mac_only("cmd-shift-z"), key_binding_route!(Redo)),
        row("Move one word left", KeyForms::mac_only("alt-left"), key_binding_route!(MoveWordLeft)),
        row("Move one word right", KeyForms::mac_only("alt-right"), key_binding_route!(MoveWordRight)),
        row("Extend the selection one word left", KeyForms::mac_only("alt-shift-left"), key_binding_route!(SelectWordLeft)),
        row("Extend the selection one word right", KeyForms::mac_only("alt-shift-right"), key_binding_route!(SelectWordRight)),
        row("Delete the word before the caret", KeyForms::mac_only("alt-backspace"), key_binding_route!(DeleteWordBackward)),
        row("Delete the word after the caret", KeyForms::mac_only("alt-delete"), key_binding_route!(DeleteWordForward)),
        row("Go to the start of the field", KeyForms::mac_only("cmd-left"), key_binding_route!(text_field::MoveHome)),
        row("Go to the end of the field", KeyForms::mac_only("cmd-right"), key_binding_route!(text_field::MoveEnd)),
        row("Extend the selection to the start of the field", KeyForms::mac_only("cmd-shift-left"), key_binding_route!(text_field::SelectHome)),
        row("Extend the selection to the end of the field", KeyForms::mac_only("cmd-shift-right"), key_binding_route!(text_field::SelectEnd)),
        row("Go to the start of the field", KeyForms::mac_only("cmd-up"), key_binding_route!(text_field::MoveHome)),
        row("Go to the end of the field", KeyForms::mac_only("cmd-down"), key_binding_route!(text_field::MoveEnd)),
        row("Extend the selection to the start of the field", KeyForms::mac_only("cmd-shift-up"), key_binding_route!(text_field::SelectHome)),
        row("Extend the selection to the end of the field", KeyForms::mac_only("cmd-shift-down"), key_binding_route!(text_field::SelectEnd)),
        row("Undo", KeyForms::other_only("ctrl-z"), key_binding_route!(Undo)),
        row("Redo", KeyForms::other_only("ctrl-y"), key_binding_route!(Redo)),
        row("Redo", KeyForms::other_only("ctrl-shift-z"), key_binding_route!(Redo)),
        row("Move one word left", KeyForms::other_only("ctrl-left"), key_binding_route!(MoveWordLeft)),
        row("Move one word right", KeyForms::other_only("ctrl-right"), key_binding_route!(MoveWordRight)),
        row("Extend the selection one word left", KeyForms::other_only("ctrl-shift-left"), key_binding_route!(SelectWordLeft)),
        row("Extend the selection one word right", KeyForms::other_only("ctrl-shift-right"), key_binding_route!(SelectWordRight)),
        row("Delete the word before the caret", KeyForms::other_only("ctrl-backspace"), key_binding_route!(DeleteWordBackward)),
        row("Delete the word after the caret", KeyForms::other_only("ctrl-delete"), key_binding_route!(DeleteWordForward)),
        row("Go to the start of the field", KeyForms::other_only("ctrl-home"), key_binding_route!(text_field::MoveHome)),
        row("Go to the end of the field", KeyForms::other_only("ctrl-end"), key_binding_route!(text_field::MoveEnd)),
        row("Extend the selection to the start of the field", KeyForms::other_only("ctrl-shift-home"), key_binding_route!(text_field::SelectHome)),
        row("Extend the selection to the end of the field", KeyForms::other_only("ctrl-shift-end"), key_binding_route!(text_field::SelectEnd)),
    ]
}

#[rustfmt::skip]
fn model_picker_rows() -> Vec<KeyEntry> {
    let context = Some(model_picker::KEY_CONTEXT);
    let row = |label: &'static str, keys: KeyForms, route: KeyRoute| {
        KeyEntry::new(KeyGroup::ModelPicker, label, keys, context, route)
    };
    vec![
        row("Close the model picker", KeyForms::same("escape"), key_binding_route!(Close)),
        row("Move up the list", KeyForms::same("up"), key_binding_route!(MoveUp)),
        row("Move down the list", KeyForms::same("down"), key_binding_route!(MoveDown)),
        row("Favourite or unfavourite the model", KeyForms::same("alt-enter"), key_binding_route!(ToggleFavourite)),
        row("Shortcut 1", crate::cmd_or_ctrl!("1"), key_binding_route!(Shortcut1)),
        row("Shortcut 2", crate::cmd_or_ctrl!("2"), key_binding_route!(Shortcut2)),
        row("Shortcut 3", crate::cmd_or_ctrl!("3"), key_binding_route!(Shortcut3)),
        row("Shortcut 4", crate::cmd_or_ctrl!("4"), key_binding_route!(Shortcut4)),
    ]
}

#[rustfmt::skip]
fn reasoning_slider_rows() -> Vec<KeyEntry> {
    let context = Some(reasoning_slider::KEY_CONTEXT);
    let row = |label: &'static str, keys: KeyForms, route: KeyRoute| {
        KeyEntry::new(KeyGroup::ReasoningSlider, label, keys, context, route)
    };
    vec![
        row("Raise the reasoning level", KeyForms::same("up"), key_binding_route!(RaiseLevel)),
        row("Raise the reasoning level", KeyForms::same("right"), key_binding_route!(RaiseLevel)),
        row("Lower the reasoning level", KeyForms::same("down"), key_binding_route!(LowerLevel)),
        row("Lower the reasoning level", KeyForms::same("left"), key_binding_route!(LowerLevel)),
        row("Go to the bottom level", KeyForms::same("home"), key_binding_route!(FirstLevel)),
        row("Go to the bottom level", KeyForms::same("pagedown"), key_binding_route!(FirstLevel)),
        row("Go to the top level", KeyForms::same("end"), key_binding_route!(LastLevel)),
        row("Go to the top level", KeyForms::same("pageup"), key_binding_route!(LastLevel)),
    ]
}

fn composer_rows() -> Vec<KeyEntry> {
    vec![
        KeyEntry::new(
            KeyGroup::Composer,
            "Open the model picker",
            crate::cmd_or_ctrl!("shift-m"),
            Some(composer::KEY_CONTEXT),
            key_binding_route!(composer::OpenModelPicker),
        ),
        KeyEntry::new(
            KeyGroup::Composer,
            "Mention an agent, file or session",
            KeyForms::same("@"),
            Some(composer::KEY_CONTEXT),
            KeyRoute::RootListener,
        ),
        KeyEntry::new(
            KeyGroup::Composer,
            "Accept the highlighted mention",
            KeyForms::same("tab"),
            Some(composer::KEY_CONTEXT),
            KeyRoute::RootListener,
        ),
    ]
}

/// Undo and redo as the platform spells them, for the input tests.
#[cfg(test)]
pub(crate) const UNDO_KEYS: &str = if cfg!(target_os = "macos") {
    "cmd-z"
} else {
    "ctrl-z"
};

#[cfg(test)]
pub(crate) const REDO_KEYS: &str = if cfg!(target_os = "macos") {
    "cmd-shift-z"
} else {
    "ctrl-y"
};

/// The key string of the platform this build targets, for tests that drive the keyboard.
#[cfg(test)]
pub(crate) fn platform_keys(macos: &'static str, elsewhere: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        macos
    } else {
        elsewhere
    }
}

#[cfg(test)]
mod tests;
