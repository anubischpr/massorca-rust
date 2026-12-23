//! Multi-line text input for the composer and the queued-message editor. It edits the
//! [`TextBuffer`] of the single-line field and wraps it to the width it is given; the wrapping
//! lives in [`super::layout`] and the element that paints it in `text_area::element`.

mod editing;
mod element;
mod markdown;
mod pointer;
mod render;
mod shaping;

use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, Bounds, Context, ElementId, EventEmitter, FocusHandle, Focusable, Pixels, Point,
    SharedString, Window, actions, point, px,
};

use super::input::{self, InputHost, impl_input_handler};
use super::layout::InlineLayout;
use super::{TextBuffer, normalize_line_breaks};
use crate::components::composer::MentionChip;
use crate::key_table::{self, KeyGroup};
use crate::tokens::{SIZE_COMPOSER_MAX_HEIGHT, SIZE_COMPOSER_MIN_HEIGHT};

actions!(
    text_area,
    [
        Backspace,
        Delete,
        MoveLeft,
        MoveRight,
        MoveUp,
        MoveDown,
        MovePageUp,
        MovePageDown,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectPageUp,
        SelectPageDown,
        MoveRowStart,
        MoveRowEnd,
        SelectRowStart,
        SelectRowEnd,
        MoveDocumentStart,
        MoveDocumentEnd,
        SelectDocumentStart,
        SelectDocumentEnd,
        SelectAll,
        CopySelection,
        CutSelection,
        PasteText,
        Submit,
        SubmitWithModifier,
        InsertNewline,
        Cancel,
    ]
);

pub(crate) const KEY_CONTEXT: &str = "TextArea";

/// Binds the text area keys under its key context; apps call this once at startup.
pub fn bind_keys(cx: &mut App) {
    key_table::bind_group(cx, KeyGroup::TextArea);
}

/// An inline mention token tracked at a UTF-8 byte range inside a [`TextArea`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineMention {
    pub range: Range<usize>,
    pub chip: MentionChip,
}

/// A key the owner decides about: sending, queueing, leaving the editor, or driving an open popup menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAreaKey {
    /// Plain Enter.
    Enter,
    /// Enter with the primary modifier (Ctrl on Windows and Linux, Command on macOS).
    ModifiedEnter,
    /// Escape.
    Escape,
    /// Up arrow while `intercept_menu_keys` is enabled.
    Up,
    /// Down arrow while `intercept_menu_keys` is enabled.
    Down,
    /// Tab while `intercept_menu_keys` is enabled.
    Tab,
    /// Paste was invoked when the clipboard contains an image entry.
    PasteImage,
    /// Paste was invoked when the clipboard contains external file paths.
    PasteExternalPaths,
}

/// What a [`TextArea`] emits; subscribe with `cx.subscribe`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAreaEvent {
    /// The text changed by typing, paste, composition, clearing or `set_text`.
    Changed,
    /// A key the owner decides about; the area inserts no text for it.
    Key(TextAreaKey),
    /// Up in an empty area: the owner may restore an earlier draft.
    HistoryPrevious,
    /// Down in an empty area.
    HistoryNext,
    /// Up on the top visual row when `emit_vertical_boundary` is enabled.
    BoundaryUp,
    /// Down on the bottom visual row when `emit_vertical_boundary` is enabled.
    BoundaryDown,
}

/// Multi-line text input. It owns its text and focus; the owner subscribes to its events.
#[derive(Debug)]
pub struct TextArea {
    id: ElementId,
    focus_handle: FocusHandle,
    buffer: TextBuffer,
    placeholder: SharedString,
    label: SharedString,
    min_height: f32,
    max_height: f32,
    disabled: bool,
    /// The last paint, for hit tests, the caret and IME geometry.
    shaped: Option<Rc<InlineLayout>>,
    bounds: Option<Bounds<Pixels>>,
    scroll: Pixels,
    /// Scroll so the caret row is in view on the next paint; set by edits and caret moves.
    ensure_caret: bool,
    selecting: bool,
    /// Highlight inline `@agent:`, `@file:`, and `@session:` mention tokens.
    highlight_mentions: bool,
    /// Enable live Markdown visual styling and smart list/code-block keyboard editing.
    markdown_formatting: bool,
    /// When true, Up/Down/Tab emit [`TextAreaKey`] events instead of moving the caret or tabbing away.
    intercept_menu_keys: bool,
    /// When true, Up at the first visual row or Down at the last visual row emits boundary events.
    emit_vertical_boundary: bool,
    /// Tracked inline mention pills embedded directly in `buffer`.
    mentions: Vec<InlineMention>,
    /// Catalog of known mention chips keyed by their `insert` token for undo/redo and draft restore.
    mention_catalog: BTreeMap<String, MentionChip>,
    /// Snapshot of text captured right before a `TextBuffer` edit to reconcile inline mention ranges.
    pre_edit_text: Option<String>,
}

impl EventEmitter<TextAreaEvent> for TextArea {}

impl Focusable for TextArea {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TextArea {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            id: "text-area".into(),
            focus_handle: cx.focus_handle().tab_stop(true),
            buffer: TextBuffer::new(""),
            placeholder: SharedString::default(),
            label: SharedString::default(),
            min_height: SIZE_COMPOSER_MIN_HEIGHT,
            max_height: SIZE_COMPOSER_MAX_HEIGHT,
            disabled: false,
            shaped: None,
            bounds: None,
            scroll: px(0.),
            ensure_caret: false,
            selecting: false,
            highlight_mentions: false,
            markdown_formatting: false,
            intercept_menu_keys: false,
            emit_vertical_boundary: false,
            mentions: Vec::new(),
            mention_catalog: BTreeMap::new(),
            pre_edit_text: None,
        }
    }

    /// Enables or disables inline `@agent:`/`@file:`/`@session:` token styling.
    pub fn highlight_mentions(mut self, enabled: bool) -> Self {
        self.highlight_mentions = enabled;
        self
    }

    /// Enables or disables live Markdown formatting and smart list/code-block editing.
    pub fn markdown_formatting(mut self, enabled: bool) -> Self {
        self.markdown_formatting = enabled;
        self
    }

    /// Enables or disables intercepting Up, Down, and Tab as [`TextAreaKey`] events for an open menu.
    pub fn set_intercept_menu_keys(&mut self, intercept: bool) {
        self.intercept_menu_keys = intercept;
    }

    /// Enables emitting `BoundaryUp` / `BoundaryDown` when vertical arrow navigation hits the top or bottom row.
    pub fn emit_vertical_boundary(mut self, enabled: bool) -> Self {
        self.emit_vertical_boundary = enabled;
        self
    }

    /// Moves the caret to the start of the text without requiring a window handle.
    pub fn move_cursor_to_start(&mut self, cx: &mut Context<Self>) {
        self.buffer.move_home();
        self.ensure_caret = true;
        cx.notify();
    }

    /// Moves the caret to the end of the text without requiring a window handle.
    pub fn move_cursor_to_end(&mut self, cx: &mut Context<Self>) {
        self.buffer.move_end();
        self.ensure_caret = true;
        cx.notify();
    }

    /// The element id; an owner with several areas gives each its own.
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }

    pub fn placeholder(mut self, text: impl Into<SharedString>) -> Self {
        self.placeholder = text.into();
        self
    }

    /// Updates the placeholder text shown while the area is empty.
    pub fn set_placeholder(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.placeholder = text.into();
        cx.notify();
    }

    /// The accessible name, for example "Message to Claude".
    pub fn label(mut self, text: impl Into<SharedString>) -> Self {
        self.label = text.into();
        self
    }

    /// Updates the accessible name of the area.
    pub fn set_label(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.label = text.into();
        cx.notify();
    }

    /// Height limits in logical pixels: the area grows from `min` to `max`, then scrolls.
    pub fn heights(mut self, min: f32, max: f32) -> Self {
        self.min_height = min;
        self.max_height = max.max(min);
        self
    }

    pub fn with_text(mut self, text: impl AsRef<str>) -> Self {
        self.buffer = TextBuffer::new(normalize_line_breaks(text.as_ref()));
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn text(&self) -> &str {
        self.buffer.text()
    }

    pub fn cursor(&self) -> usize {
        self.buffer.cursor()
    }

    /// Active inline mentions currently embedded in the text, ordered by byte start.
    pub fn inline_mentions(&self) -> &[InlineMention] {
        &self.mentions
    }

    /// Active mention chips currently embedded in the text, ordered by byte start.
    pub fn mention_chips(&self) -> Vec<MentionChip> {
        self.mentions.iter().map(|m| m.chip.clone()).collect()
    }

    /// Whether any inline mention overlaps UTF-8 byte `range`.
    pub fn has_mention_overlapping(&self, range: &Range<usize>) -> bool {
        self.mentions
            .iter()
            .any(|m| m.range.start < range.end && m.range.end > range.start)
    }

    /// Replaces UTF-8 byte `range` with `chip.insert` (plus a trailing space when not already
    /// followed by whitespace) and registers `chip` as an atomic inline mention pill.
    pub fn insert_mention_at_range(
        &mut self,
        range: Range<usize>,
        chip: MentionChip,
        cx: &mut Context<Self>,
    ) {
        if !self.editable() {
            return;
        }
        let text = self.buffer.text();
        let start = range.start.min(text.len());
        let end = range.end.min(text.len()).max(start);
        let needs_leading_space = start > 0
            && text[..start].chars().next_back().is_some_and(|ch| {
                !ch.is_whitespace() && !matches!(ch, '(' | '[' | '{' | '"' | '\'')
            });
        let followed_by_space = text
            .get(end..)
            .is_some_and(|rest| rest.starts_with(char::is_whitespace));
        let token = chip.insert.as_ref();
        let mut replacement = String::with_capacity(
            usize::from(needs_leading_space) + token.len() + usize::from(!followed_by_space),
        );
        if needs_leading_space {
            replacement.push(' ');
        }
        replacement.push_str(token);
        if !followed_by_space {
            replacement.push(' ');
        }
        let token_start = start + usize::from(needs_leading_space);
        let token_range = token_start..token_start + token.len();

        let old_text = text.to_owned();
        self.input_will_edit();
        let changed = self.buffer.replace_byte_range(start..end, &replacement);
        if followed_by_space {
            // Advance caret past the single existing space so typing continues smoothly.
            let next_pos = token_range.end
                + self.buffer.text()[token_range.end..]
                    .chars()
                    .next()
                    .map_or(0, char::len_utf8);
            self.buffer.move_to(next_pos);
        }
        self.reconcile_mentions(&old_text, false);
        self.mentions
            .retain(|m| m.range.end <= token_range.start || m.range.start >= token_range.end);
        self.mention_catalog
            .insert(chip.insert.to_string(), chip.clone());
        self.mentions.push(InlineMention {
            range: token_range,
            chip,
        });
        self.mentions.sort_by_key(|m| m.range.start);
        if changed {
            cx.emit(TextAreaEvent::Changed);
        }
        cx.notify();
    }

    /// Removes the inline mention with `id` from the buffer, returning `true` if removed.
    pub fn remove_mention_by_id(&mut self, id: u64, cx: &mut Context<Self>) -> bool {
        if !self.editable() {
            return false;
        }
        let Some(pos) = self.mentions.iter().position(|m| m.chip.id == id) else {
            return false;
        };
        let range = self.mentions[pos].range.clone();
        let text = self.buffer.text();
        let delete_end = if text
            .get(range.end..)
            .is_some_and(|rest| rest.starts_with(' '))
        {
            range.end + 1
        } else {
            range.end
        };
        let delete_range = range.start..delete_end;
        self.edit_in_place(|buffer| buffer.replace_byte_range(delete_range, ""), cx);
        true
    }

    /// Clears tracked inline mention pills without changing plain text.
    pub fn clear_mentions(&mut self, cx: &mut Context<Self>) {
        if !self.mentions.is_empty() || !self.mention_catalog.is_empty() {
            self.mentions.clear();
            self.mention_catalog.clear();
            cx.notify();
        }
    }

    /// Whether an IME composition is in progress; Enter then confirms it.
    pub fn is_composing(&self) -> bool {
        self.buffer.marked().is_some()
    }

    /// Replaces the whole text without a window; emits `Changed` when the text differed.
    pub fn set_text_in_place(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = normalize_line_breaks(text);
        if text.is_empty() {
            self.mentions.clear();
            self.mention_catalog.clear();
        }
        let old_text = self.buffer.text().to_owned();
        if self.editable() {
            self.input_will_edit();
            if self.buffer.set_text(&text) {
                self.reconcile_mentions(&old_text, !text.is_empty());
                cx.emit(TextAreaEvent::Changed);
            }
            cx.notify();
        }
    }

    /// Empties the area without a window, as after a send.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.set_text_in_place("", cx);
    }

    /// Writes a line break at the caret without a window (Enter in the newline setting).
    pub fn insert_newline(&mut self, cx: &mut Context<Self>) {
        self.insert_newline_in_place(cx);
    }

    /// Replaces UTF-8 byte `range` with `replacement` without a window, moving the caret after it.
    pub fn replace_range_in_place(
        &mut self,
        range: Range<usize>,
        replacement: &str,
        cx: &mut Context<Self>,
    ) {
        let replacement = normalize_line_breaks(replacement);
        self.edit_in_place(|buffer| buffer.replace_byte_range(range, &replacement), cx);
    }

    /// Applies a change without a window, as the owner's clear and line break do.
    fn edit_in_place(
        &mut self,
        change: impl FnOnce(&mut TextBuffer) -> bool,
        cx: &mut Context<Self>,
    ) {
        if self.editable() {
            let old_text = self.buffer.text().to_owned();
            self.input_will_edit();
            if change(&mut self.buffer) {
                self.reconcile_mentions(&old_text, false);
                cx.emit(TextAreaEvent::Changed);
            } else {
                self.pre_edit_text = None;
            }
            cx.notify();
        }
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        self.disabled = disabled;
        cx.notify();
    }

    /// Replaces the text and puts the caret at its end; emits `Changed` only when it differs.
    pub fn set_text(&mut self, text: impl AsRef<str>, window: &mut Window, cx: &mut Context<Self>) {
        let text = normalize_line_breaks(text.as_ref());
        if text.is_empty() {
            self.mentions.clear();
            self.mention_catalog.clear();
        }
        let old_text = self.buffer.text().to_owned();
        self.input_will_edit();
        let changed = self.buffer.set_text(&text);
        if changed {
            self.reconcile_mentions(&old_text, !text.is_empty());
        } else {
            self.pre_edit_text = None;
        }
        input::after_edit(self, changed, window, cx);
    }

    /// Writes `text` over the selection, as typing does.
    pub fn insert_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = normalize_line_breaks(text);
        self.edit(window, cx, |buffer| buffer.insert(&text));
    }

    /// Moves focus into the area; a disabled area never takes focus.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        if !self.disabled {
            window.focus(&self.focus_handle, cx);
        }
    }

    fn editable(&self) -> bool {
        !self.disabled
    }

    /// Applies a text change when the area accepts input.
    fn edit(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut TextBuffer) -> bool,
    ) {
        input::edit(self, window, cx, change);
    }

    /// Updates tracked inline mention byte ranges after `buffer.text()` changes from `old_text`.
    /// When `restore_catalog` is true (undo, redo, or non-empty `set_text`), restores any
    /// previously cataloged mention tokens present in the newly inserted/restored regions.
    pub(super) fn reconcile_mentions(&mut self, old_text: &str, restore_catalog: bool) {
        self.pre_edit_text = None;
        let new_text = self.buffer.text();
        if old_text == new_text {
            self.mentions.retain(|m| {
                m.range.end <= new_text.len()
                    && new_text.get(m.range.clone()) == Some(m.chip.insert.as_ref())
            });
            return;
        }

        let mut prefix = 0usize;
        for (a, b) in old_text.char_indices().zip(new_text.chars()) {
            if old_text[a.0..].starts_with(b) {
                prefix = a.0 + b.len_utf8();
            } else {
                break;
            }
        }
        let old_rem = &old_text[prefix..];
        let new_rem = &new_text[prefix..];
        let mut suffix = 0usize;
        for (ca, cb) in old_rem.chars().rev().zip(new_rem.chars().rev()) {
            if ca == cb {
                suffix += ca.len_utf8();
            } else {
                break;
            }
        }

        let old_edit = prefix..old_text.len() - suffix;
        let new_edit = prefix..new_text.len() - suffix;
        let delta = new_text.len() as isize - old_text.len() as isize;

        let mut updated = Vec::with_capacity(self.mentions.len());
        for mut mention in self.mentions.drain(..) {
            if mention.range.end <= old_edit.start {
                if new_text.get(mention.range.clone()) == Some(mention.chip.insert.as_ref()) {
                    updated.push(mention);
                }
            } else if mention.range.start >= old_edit.end {
                let start = (mention.range.start as isize + delta) as usize;
                let end = (mention.range.end as isize + delta) as usize;
                let shifted = start..end;
                if new_text.get(shifted.clone()) == Some(mention.chip.insert.as_ref()) {
                    mention.range = shifted;
                    updated.push(mention);
                }
            }
        }

        if restore_catalog && !self.mention_catalog.is_empty() {
            for (token, chip) in &self.mention_catalog {
                if token.is_empty() {
                    continue;
                }
                let mut search_from = 0usize;
                while let Some(rel) = new_text[search_from..].find(token.as_str()) {
                    let start = search_from + rel;
                    let end = start + token.len();
                    search_from = end;
                    let overlaps_existing = updated
                        .iter()
                        .any(|m| m.range.start < end && m.range.end > start);
                    if overlaps_existing {
                        continue;
                    }
                    let leading_ok = start == 0
                        || new_text[..start]
                            .chars()
                            .next_back()
                            .is_some_and(|ch| !ch.is_alphanumeric() && ch != '_');
                    let trailing_ok = end == new_text.len()
                        || new_text[end..].chars().next().is_some_and(|ch| {
                            ch.is_whitespace()
                                || matches!(ch, ',' | '.' | ';' | ':' | ')' | ']' | '!' | '?')
                        });
                    let touches_edit = start < new_edit.end && end > new_edit.start;
                    if leading_ok && trailing_ok && (touches_edit || old_text.is_empty()) {
                        updated.push(InlineMention {
                            range: start..end,
                            chip: chip.clone(),
                        });
                    }
                }
            }
        }

        updated.sort_by_key(|m| m.range.start);
        self.mentions = updated;
    }
}

impl InputHost for TextArea {
    fn text_buffer(&self) -> &TextBuffer {
        &self.buffer
    }

    fn text_buffer_mut(&mut self) -> &mut TextBuffer {
        &mut self.buffer
    }

    fn input_accepts(&self) -> bool {
        self.editable()
    }

    fn input_focus(&self) -> &FocusHandle {
        &self.focus_handle
    }

    fn input_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(old_text) = self.pre_edit_text.take() {
            self.reconcile_mentions(&old_text, false);
        }
        cx.emit(TextAreaEvent::Changed);
    }

    fn sanitize_insert(text: &str) -> String {
        normalize_line_breaks(text)
    }

    fn input_will_edit(&mut self) {
        self.ensure_caret = true;
        self.pre_edit_text = Some(self.buffer.text().to_owned());
    }

    fn layout_bounds(
        &self,
        range: Range<usize>,
        element_bounds: Bounds<Pixels>,
    ) -> Option<Bounds<Pixels>> {
        let shaped = self.shaped.as_ref()?;
        let start = shaped.point_for_offset(range.start)?;
        let end = shaped.point_for_offset(range.end)?;
        let end_height = shaped.row_height_for_offset(range.end);
        let top = element_bounds.top() - self.scroll;
        Some(Bounds::from_corners(
            point(element_bounds.left() + start.x, top + start.y),
            point(element_bounds.left() + end.x, top + end.y + end_height),
        ))
    }

    fn offset_at(&self, position: Point<Pixels>) -> Option<usize> {
        let bounds = self.bounds?;
        let shaped = self.shaped.as_ref()?;
        let at = point(
            position.x - bounds.left(),
            position.y - bounds.top() + self.scroll,
        );
        Some(self.buffer.snap_to_grapheme(shaped.offset_for_point(at)))
    }
}

impl_input_handler!(TextArea);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::agent_icon::AgentKind;
    use crate::components::composer::MentionKind;
    use crate::components::team_character::{CharacterState, TeamShape};
    use crate::key_table::{REDO_KEYS, UNDO_KEYS, platform_keys};
    use gpui::{
        ClipboardItem, Entity, EntityInputHandler, Modifiers, MouseButton, MouseDownEvent,
        TestAppContext, VisualTestContext,
    };
    use std::cell::RefCell;

    /// Subscribes to an area and collects the events it emits.
    fn record_events(
        area: &Entity<TextArea>,
        cx: &mut VisualTestContext,
    ) -> Rc<RefCell<Vec<TextAreaEvent>>> {
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = events.clone();
        cx.update(|_, cx| {
            cx.subscribe(area, move |_, event: &TextAreaEvent, _| {
                sink.borrow_mut().push(*event)
            })
            .detach();
        });
        events
    }

    /// Focuses an area and redraws, so the platform input handler is installed.
    fn focus_and_draw(area: &Entity<TextArea>, cx: &mut VisualTestContext) {
        area.update_in(cx, |area, window, cx| {
            area.focus(window, cx);
            window.refresh();
        });
        cx.run_until_parked();
    }

    fn text_of(area: &Entity<TextArea>, cx: &VisualTestContext) -> String {
        area.read_with(cx, |area, _| area.text().to_owned())
    }

    #[gpui::test]
    fn typing_and_shift_enter_build_lines(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx));
        focus_and_draw(&area, cx);
        cx.simulate_input("ab");
        cx.simulate_keystrokes("shift-enter");
        cx.simulate_input("c");
        assert_eq!(text_of(&area, cx), "ab\nc");
    }

    #[gpui::test]
    fn plain_and_modified_enter_go_to_the_owner_without_text(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx));
        let events = record_events(&area, cx);
        focus_and_draw(&area, cx);
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes("secondary-enter");
        assert_eq!(
            *events.borrow(),
            vec![
                TextAreaEvent::Key(TextAreaKey::Enter),
                TextAreaEvent::Key(TextAreaKey::ModifiedEnter),
            ]
        );
        assert_eq!(text_of(&area, cx), "");
    }

    #[gpui::test]
    fn escape_and_up_on_an_empty_area_reach_the_owner(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx));
        let events = record_events(&area, cx);
        focus_and_draw(&area, cx);
        cx.simulate_keystrokes("escape up");
        assert_eq!(
            *events.borrow(),
            vec![
                TextAreaEvent::Key(TextAreaKey::Escape),
                TextAreaEvent::HistoryPrevious,
            ]
        );
    }

    #[gpui::test]
    fn up_and_down_move_between_lines_once_drawn(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx).with_text("ab\ncd"));
        focus_and_draw(&area, cx);
        cx.simulate_keystrokes("up");
        assert!(area.read_with(cx, |area, _| area.cursor() < 3));
        cx.simulate_keystrokes("down");
        assert!(area.read_with(cx, |area, _| area.cursor() >= 3));
    }

    #[gpui::test]
    fn paste_keeps_line_breaks_and_flattens_crlf(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx));
        focus_and_draw(&area, cx);
        cx.write_to_clipboard(ClipboardItem::new_string("x\r\ny".to_owned()));
        cx.simulate_keystrokes("secondary-v");
        assert_eq!(text_of(&area, cx), "x\ny");
    }

    #[gpui::test]
    fn height_grows_with_the_text_and_stops_at_the_maximum(cx: &mut TestAppContext) {
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx).heights(44., 176.));
        let empty = area.update_in(cx, |area, window, cx| area.height_for(px(300.), window, cx));
        assert_eq!(f32::from(empty), 44.);
        area.update_in(cx, |area, window, cx| {
            area.set_text(
                (0..30)
                    .map(|i| i.to_string())
                    .collect::<Vec<_>>()
                    .join("\n"),
                window,
                cx,
            );
        });
        let full = area.update_in(cx, |area, window, cx| area.height_for(px(300.), window, cx));
        assert_eq!(f32::from(full), 176.);
    }

    #[gpui::test]
    fn composition_is_marked_then_committed(cx: &mut TestAppContext) {
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx));
        focus_and_draw(&area, cx);
        area.update_in(cx, |area, window, cx| {
            area.replace_and_mark_text_in_range(None, "ni", None, window, cx);
            assert_eq!(area.marked_text_range(window, cx), Some(0..2));
        });
        area.update_in(cx, |area, window, cx| {
            area.replace_text_in_range(None, "你", window, cx);
            assert_eq!(area.text(), "你");
            assert_eq!(area.marked_text_range(window, cx), None);
        });
    }

    #[gpui::test]
    fn undo_and_redo_keys_step_through_typing(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx));
        focus_and_draw(&area, cx);
        cx.simulate_input("ab");
        cx.simulate_keystrokes(UNDO_KEYS);
        assert_eq!(text_of(&area, cx), "");
        cx.simulate_keystrokes(REDO_KEYS);
        assert_eq!(text_of(&area, cx), "ab");
    }

    /// A left-button press at `position` that is the `clicks`th click in a row.
    fn press_at(position: Point<Pixels>, clicks: usize) -> MouseDownEvent {
        MouseDownEvent {
            position,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: clicks,
            first_mouse: false,
        }
    }

    #[gpui::test]
    fn word_keys_move_select_and_delete_by_the_word(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx).with_text("one two three"));
        focus_and_draw(&area, cx);
        cx.simulate_keystrokes(platform_keys("alt-left", "ctrl-left"));
        assert_eq!(area.read_with(cx, |area, _| area.cursor()), 8);
        cx.simulate_keystrokes(platform_keys("alt-shift-left", "ctrl-shift-left"));
        assert_eq!(area.read_with(cx, |area, _| area.buffer.selected()), 4..8);
        cx.simulate_keystrokes(platform_keys("alt-backspace", "ctrl-backspace"));
        assert_eq!(text_of(&area, cx), "one three");
    }

    #[gpui::test]
    fn document_keys_go_to_the_start_and_end_of_all_the_text(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx).with_text("ab\ncd"));
        focus_and_draw(&area, cx);
        cx.simulate_keystrokes(platform_keys("cmd-up", "ctrl-home"));
        assert_eq!(area.read_with(cx, |area, _| area.cursor()), 0);
        cx.simulate_keystrokes(platform_keys("cmd-down", "ctrl-end"));
        assert_eq!(area.read_with(cx, |area, _| area.cursor()), 5);
        cx.simulate_keystrokes(platform_keys("cmd-shift-up", "ctrl-shift-home"));
        assert_eq!(area.read_with(cx, |area, _| area.buffer.selected()), 0..5);
    }

    #[gpui::test]
    fn home_end_and_select_all_keys_already_work_on_the_visual_row(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx).with_text("ab\ncd"));
        focus_and_draw(&area, cx);
        cx.simulate_keystrokes("home");
        assert_eq!(area.read_with(cx, |area, _| area.cursor()), 3);
        cx.simulate_keystrokes("end");
        assert_eq!(area.read_with(cx, |area, _| area.cursor()), 5);
        cx.simulate_keystrokes("shift-home");
        assert_eq!(area.read_with(cx, |area, _| area.buffer.selected()), 3..5);
        cx.simulate_keystrokes(platform_keys("cmd-a", "ctrl-a"));
        assert_eq!(area.read_with(cx, |area, _| area.buffer.selected()), 0..5);
    }

    #[gpui::test]
    fn forward_word_delete_and_shift_word_right_work_in_the_area(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx).with_text("one two three"));
        focus_and_draw(&area, cx);
        cx.simulate_keystrokes(platform_keys("cmd-up", "ctrl-home"));
        cx.simulate_keystrokes(platform_keys("alt-shift-right", "ctrl-shift-right"));
        assert_eq!(area.read_with(cx, |area, _| area.buffer.selected()), 0..3);
        cx.simulate_keystrokes(platform_keys("alt-delete", "ctrl-delete"));
        assert_eq!(text_of(&area, cx), " two three");
    }

    #[gpui::test]
    fn a_double_click_selects_a_word_and_a_triple_click_its_line(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (area, cx) =
            cx.add_window_view(|_, cx| TextArea::new(cx).with_text("one two\nthree four"));
        focus_and_draw(&area, cx);
        let (bounds, line, two, three) = area.read_with(cx, |area, _| {
            let shaped = area.shaped.as_ref().expect("the area is painted");
            (
                area.bounds.expect("the area is painted"),
                shaped.line_height,
                shaped.point_for_offset(4).expect("offset 4 is laid out"),
                shaped.point_for_offset(8).expect("offset 8 is laid out"),
            )
        });
        let at = |spot: Point<Pixels>| {
            point(
                bounds.left() + spot.x + px(1.),
                bounds.top() + spot.y + line * 0.5,
            )
        };
        area.update_in(cx, |area, window, cx| {
            area.mouse_down(&press_at(at(two), 2), window, cx)
        });
        assert_eq!(area.read_with(cx, |area, _| area.buffer.selected()), 4..7);
        area.update_in(cx, |area, window, cx| {
            area.mouse_down(&press_at(at(three), 3), window, cx)
        });
        assert_eq!(area.read_with(cx, |area, _| area.buffer.selected()), 8..18);
    }

    #[gpui::test]
    fn disabled_area_keeps_its_text(cx: &mut TestAppContext) {
        let (area, cx) =
            cx.add_window_view(|_, cx| TextArea::new(cx).with_text("draft").disabled(true));
        focus_and_draw(&area, cx);
        cx.simulate_input("x");
        assert_eq!(text_of(&area, cx), "draft");
        area.update_in(cx, |area, window, cx| {
            assert!(!area.accepts_text_input(window, cx));
        });
    }

    #[gpui::test]
    fn inline_mention_renders_pill_navigates_atomically_and_deletes_atomically_on_backspace(
        cx: &mut TestAppContext,
    ) {
        use crate::components::composer::MentionCharacter;

        cx.update(bind_keys);
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx));
        focus_and_draw(&area, cx);
        cx.simulate_input("ask @ma");

        let mara_chip = MentionChip {
            id: 7,
            kind: MentionKind::Bot(Some(MentionCharacter {
                shape: TeamShape::Hexagon,
                state: CharacterState::Idle,
            })),
            agent: Some(AgentKind::Claude),
            key: "b1".into(),
            label: "Mara".into(),
            detail: Some("Reviewer".into()),
            insert: "@Mara".into(),
        };

        area.update(cx, |area, cx| {
            area.insert_mention_at_range(4..7, mara_chip.clone(), cx);
        });
        cx.run_until_parked();

        assert_eq!(text_of(&area, cx), "ask @Mara ");
        assert_eq!(area.read_with(cx, |a, _| a.inline_mentions().len()), 1);
        assert_eq!(
            area.read_with(cx, |a, _| a.inline_mentions()[0].range.clone()),
            4..9
        );
        assert!(cx.debug_bounds("composer-inline-mention-7").is_some());
        assert!(cx.debug_bounds("composer-inline-mention-agent-7").is_some());
        assert!(cx.debug_bounds("composer-inline-mention-kind-7").is_some());

        // Left from after space -> `9` (`|@Mara ` -> `@Mara|`), Left again jumps atomically to `4`.
        cx.simulate_keystrokes("left");
        assert_eq!(area.read_with(cx, |a, _| a.cursor()), 9);
        cx.simulate_keystrokes("left");
        assert_eq!(area.read_with(cx, |a, _| a.cursor()), 4);
        cx.simulate_keystrokes("right");
        assert_eq!(area.read_with(cx, |a, _| a.cursor()), 9);

        // Single Backspace at `9` deletes the entire `@Mara` pill atomically, leaving `"ask  "`.
        cx.simulate_keystrokes("backspace");
        assert_eq!(text_of(&area, cx), "ask  ");
        assert!(area.read_with(cx, |a, _| a.inline_mentions().is_empty()));
        assert!(cx.debug_bounds("composer-inline-mention-7").is_none());

        // Undo restores `@Mara` and re-links its inline mention pill.
        cx.simulate_keystrokes(UNDO_KEYS);
        cx.run_until_parked();
        assert_eq!(text_of(&area, cx), "ask @Mara ");
        assert_eq!(area.read_with(cx, |a, _| a.inline_mentions().len()), 1);
        assert!(cx.debug_bounds("composer-inline-mention-7").is_some());

        // Editing before the pill shifts its range without breaking it.
        cx.simulate_keystrokes(platform_keys("cmd-up", "ctrl-home"));
        cx.simulate_input("please ");
        cx.run_until_parked();
        assert_eq!(text_of(&area, cx), "please ask @Mara ");
        assert_eq!(
            area.read_with(cx, |a, _| a.inline_mentions()[0].range.clone()),
            11..16
        );
    }

    #[gpui::test]
    fn paste_image_and_external_paths_emit_dedicated_events_without_mutating_text(
        cx: &mut TestAppContext,
    ) {
        use gpui::{ClipboardEntry, ExternalPaths, Image, ImageFormat};
        use std::path::PathBuf;

        cx.update(bind_keys);
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx).with_text("hello"));
        let events = record_events(&area, cx);
        focus_and_draw(&area, cx);

        let img = Image {
            format: ImageFormat::Png,
            bytes: vec![1, 2, 3, 4],
            id: 42,
        };
        cx.write_to_clipboard(ClipboardItem::new_image(&img));
        cx.simulate_keystrokes("secondary-v");
        assert_eq!(text_of(&area, cx), "hello");
        assert_eq!(
            *events.borrow(),
            vec![TextAreaEvent::Key(TextAreaKey::PasteImage)]
        );

        events.borrow_mut().clear();
        let paths = ExternalPaths(vec![PathBuf::from("/tmp/example.png")].into());
        cx.write_to_clipboard(ClipboardItem::from(ClipboardEntry::ExternalPaths(paths)));
        cx.simulate_keystrokes("secondary-v");
        assert_eq!(text_of(&area, cx), "hello");
        assert_eq!(
            *events.borrow(),
            vec![TextAreaEvent::Key(TextAreaKey::PasteExternalPaths)]
        );
    }

    #[gpui::test]
    fn page_navigation_and_shift_page_selection_work(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let text = (0..40)
            .map(|i| format!("line {i:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        let line_len = "line 00\n".len();
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx).with_text(text));
        focus_and_draw(&area, cx);

        cx.simulate_keystrokes(platform_keys("cmd-up", "ctrl-home"));
        assert_eq!(area.read_with(cx, |area, _| area.cursor()), 0);

        cx.simulate_keystrokes("pagedown");
        let after_down = area.read_with(cx, |area, _| area.cursor());
        assert_eq!(after_down, 16 * line_len);

        cx.simulate_keystrokes("shift-pagedown");
        let selected_down = area.read_with(cx, |area, _| area.buffer.selected());
        assert_eq!(selected_down, (16 * line_len)..(32 * line_len));

        cx.simulate_keystrokes("pageup");
        assert_eq!(area.read_with(cx, |area, _| area.cursor()), 16 * line_len);

        cx.simulate_keystrokes("shift-pageup");
        let selected_up = area.read_with(cx, |area, _| area.buffer.selected());
        assert_eq!(selected_up, 0..(16 * line_len));
    }

    #[gpui::test]
    fn insert_mention_at_range_adds_leading_space_only_when_adjacent_to_word(
        cx: &mut TestAppContext,
    ) {
        use crate::components::composer::{MentionChip, MentionKind};

        let make_chip = |id| MentionChip {
            id,
            kind: MentionKind::File,
            agent: None,
            key: "docs/plan.md".into(),
            label: "docs/plan.md".into(),
            detail: None,
            insert: "@file:docs/plan.md".into(),
        };

        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx).with_text("archivo"));
        focus_and_draw(&area, cx);
        area.update(cx, |area, cx| {
            area.insert_mention_at_range(7..7, make_chip(1), cx);
        });
        assert_eq!(text_of(&area, cx), "archivo @file:docs/plan.md ");
        assert_eq!(
            area.read_with(cx, |area, _| area.mentions[0].range.clone()),
            8..26
        );

        let (area2, cx2) = cx.add_window_view(|_, cx| TextArea::new(cx).with_text("review "));
        focus_and_draw(&area2, cx2);
        area2.update(cx2, |area, cx| {
            area.insert_mention_at_range(7..7, make_chip(2), cx);
        });
        assert_eq!(text_of(&area2, cx2), "review @file:docs/plan.md ");
        assert_eq!(
            area2.read_with(cx2, |area, _| area.mentions[0].range.clone()),
            7..25
        );
    }

    #[gpui::test]
    fn markdown_shift_enter_continues_auto_increments_and_exits_lists(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (area, cx) = cx.add_window_view(|_, cx| {
            TextArea::new(cx)
                .markdown_formatting(true)
                .with_text("- first")
        });
        focus_and_draw(&area, cx);

        // Non-empty bullet continues with matching marker.
        cx.simulate_keystrokes("shift-enter");
        assert_eq!(text_of(&area, cx), "- first\n- ");

        // Empty bullet clears the marker to exit the list.
        cx.simulate_keystrokes("shift-enter");
        assert_eq!(text_of(&area, cx), "- first\n");

        // Ordered list auto-increments and preserves delimiter (`1. ` -> `2. `, `2) ` -> `3) `).
        area.update_in(cx, |area, window, cx| {
            area.set_text("  1. alpha", window, cx);
        });
        cx.simulate_keystrokes("shift-enter");
        assert_eq!(text_of(&area, cx), "  1. alpha\n  2. ");

        // `insert_newline` (used when `enter_inserts_newline` is true) shares the same behavior.
        area.update(cx, |area, cx| {
            area.set_text_in_place("2) beta", cx);
            area.insert_newline(cx);
        });
        assert_eq!(text_of(&area, cx), "2) beta\n3) ");

        // When mention menu is open (`intercept_menu_keys`), smart list continuation is suppressed.
        area.update(cx, |area, cx| {
            area.set_text_in_place("- item", cx);
            area.set_intercept_menu_keys(true);
            area.insert_newline(cx);
        });
        assert_eq!(text_of(&area, cx), "- item\n");
    }

    #[gpui::test]
    fn markdown_tab_indents_lists_and_code_blocks_but_falls_through_on_plain_prose(
        cx: &mut TestAppContext,
    ) {
        use gpui::{
            AppContext, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, div,
        };

        struct TabHost {
            area: Entity<TextArea>,
            bubbled_tabs: Rc<RefCell<usize>>,
        }

        impl Render for TabHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let bubbled = self.bubbled_tabs.clone();
                div()
                    .on_key_down(move |event: &KeyDownEvent, _, cx| {
                        if event.keystroke.key == "tab" {
                            *bubbled.borrow_mut() += 1;
                            cx.stop_propagation();
                        }
                    })
                    .child(self.area.clone())
            }
        }

        cx.update(bind_keys);
        let bubbled = Rc::new(RefCell::new(0usize));
        let bubbled_for_host = bubbled.clone();
        let (host, cx) = cx.add_window_view(|_, cx| {
            let area = cx.new(|cx| {
                TextArea::new(cx)
                    .markdown_formatting(true)
                    .with_text("- item")
            });
            TabHost {
                area,
                bubbled_tabs: bubbled_for_host,
            }
        });
        let area = host.read_with(cx, |host, _| host.area.clone());
        focus_and_draw(&area, cx);

        // List item: Tab indents by 2 spaces and stops propagation; Shift+Tab outdents.
        cx.simulate_keystrokes("tab");
        assert_eq!(text_of(&area, cx), "  - item");
        assert_eq!(*bubbled.borrow(), 0);
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(text_of(&area, cx), "- item");
        assert_eq!(*bubbled.borrow(), 0);

        // Inside fenced code block: Tab indents by 2 spaces and stops propagation; Shift+Tab outdents.
        area.update_in(cx, |area, window, cx| {
            area.set_text("```\nlet x = 1;\n```", window, cx);
            area.buffer.move_to("```\nlet".len());
        });
        cx.simulate_keystrokes("tab");
        assert_eq!(text_of(&area, cx), "```\n  let x = 1;\n```");
        assert_eq!(*bubbled.borrow(), 0);
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(text_of(&area, cx), "```\nlet x = 1;\n```");
        assert_eq!(*bubbled.borrow(), 0);

        // Plain prose: Tab must NOT indent and must bubble up for focus traversal.
        area.update_in(cx, |area, window, cx| {
            area.set_text("plain prose", window, cx);
        });
        cx.simulate_keystrokes("tab");
        assert_eq!(text_of(&area, cx), "plain prose");
        assert_eq!(*bubbled.borrow(), 1);
    }

    #[gpui::test]
    fn markdown_backspace_removes_empty_list_prefix_and_indent_without_breaking_mentions(
        cx: &mut TestAppContext,
    ) {
        use crate::components::composer::{MentionChip, MentionKind};

        cx.update(bind_keys);
        let (area, cx) = cx.add_window_view(|_, cx| {
            TextArea::new(cx)
                .markdown_formatting(true)
                .with_text("  - ")
        });
        focus_and_draw(&area, cx);

        // First Backspace clears the empty `- ` list marker, leaving the 2-space indent.
        cx.simulate_keystrokes("backspace");
        assert_eq!(text_of(&area, cx), "  ");
        // Second Backspace clears the 2-space indent step in one press.
        cx.simulate_keystrokes("backspace");
        assert_eq!(text_of(&area, cx), "");

        // Atomic mention deletion still deletes the whole mention token on Backspace.
        let chip = MentionChip {
            id: 1,
            kind: MentionKind::File,
            agent: None,
            key: "a.rs".into(),
            label: "a.rs".into(),
            detail: None,
            insert: "@file:a.rs".into(),
        };
        area.update(cx, |area, cx| {
            area.set_text_in_place("- ", cx);
            area.insert_mention_at_range(2..2, chip, cx);
            // Move caret right after `@file:a.rs` (before trailing space).
            let end = area.mentions[0].range.end;
            area.buffer.move_to(end);
        });
        cx.simulate_keystrokes("backspace");
        assert_eq!(text_of(&area, cx), "-  ");
        assert!(area.read_with(cx, |area, _| area.mentions.is_empty()));
    }

    #[gpui::test]
    fn multiline_markdown_tab_and_shift_tab_preserve_inline_mentions(cx: &mut TestAppContext) {
        use crate::components::composer::{MentionChip, MentionKind};

        cx.update(bind_keys);
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx).markdown_formatting(true));
        focus_and_draw(&area, cx);

        let main_chip = MentionChip {
            id: 1,
            kind: MentionKind::File,
            agent: None,
            key: "src/main.rs".into(),
            label: "src/main.rs".into(),
            detail: None,
            insert: "@file:src/main.rs".into(),
        };
        let lib_chip = MentionChip {
            id: 2,
            kind: MentionKind::File,
            agent: None,
            key: "src/lib.rs".into(),
            label: "src/lib.rs".into(),
            detail: None,
            insert: "@file:src/lib.rs".into(),
        };
        area.update(cx, |area, cx| {
            area.set_text_in_place("- check \n- fix ", cx);
            let first_slot = "- check ".len();
            area.insert_mention_at_range(first_slot..first_slot, main_chip, cx);
            let second_slot = area.buffer.text().len();
            area.insert_mention_at_range(second_slot..second_slot, lib_chip, cx);
            let len = area.buffer.text().len();
            area.buffer.move_to(0);
            area.buffer.select_to(len);
        });

        let expected_base = "- check @file:src/main.rs\n- fix @file:src/lib.rs ";
        assert_eq!(text_of(&area, cx), expected_base);

        // Multi-line Tab indents both list items and shifts both inline mentions losslessly.
        cx.simulate_keystrokes("tab");
        let expected_indented = "  - check @file:src/main.rs\n  - fix @file:src/lib.rs ";
        assert_eq!(text_of(&area, cx), expected_indented);
        area.read_with(cx, |area, _| {
            assert_eq!(area.mentions.len(), 2);
            for mention in &area.mentions {
                assert_eq!(
                    area.buffer.text().get(mention.range.clone()),
                    Some(mention.chip.insert.as_ref())
                );
            }
        });

        // Multi-line Shift+Tab outdents both list items and restores both inline mentions.
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(text_of(&area, cx), expected_base);
        area.read_with(cx, |area, _| {
            assert_eq!(area.mentions.len(), 2);
            for mention in &area.mentions {
                assert_eq!(
                    area.buffer.text().get(mention.range.clone()),
                    Some(mention.chip.insert.as_ref())
                );
            }
        });
    }
}
