//! Multi-line text input for the composer and the queued-message editor. It edits the
//! [`TextBuffer`] of the single-line field and wraps it to the width it is given; the wrapping
//! lives in [`super::layout`] and the element that paints it in `text_area::element`.

mod editing;
mod element;
pub(crate) mod inline_token;
mod pointer;
mod render;
mod shaping;

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, Bounds, Context, ElementId, EventEmitter, FocusHandle, Focusable, Pixels, Point,
    SharedString, Window, actions, point, px,
};

use super::input::{self, InputHost, impl_input_handler};
use super::layout::Shaped;
use super::{TextBuffer, normalize_line_breaks};
use crate::key_table::{self, KeyGroup};
use crate::tokens::{SIZE_COMPOSER_MAX_HEIGHT, SIZE_COMPOSER_MIN_HEIGHT};
use inline_token::{expand, next_glyph};

pub use inline_token::{InlineToken, TokenIcon};

actions!(
    text_area,
    [
        Backspace,
        Delete,
        MoveLeft,
        MoveRight,
        MoveUp,
        MoveDown,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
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

/// A key the owner decides about: sending, queueing or leaving the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAreaKey {
    /// Plain Enter.
    Enter,
    /// Enter with the primary modifier (Ctrl on Windows and Linux, Command on macOS).
    ModifiedEnter,
    /// Escape.
    Escape,
    /// Up, only while the owner claims navigation (see `set_claims_navigation`).
    Up,
    /// Down, only while the owner claims navigation.
    Down,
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
    /// The caret moved by a key; the owner may re-read the text around it.
    CaretMoved,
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
    shaped: Option<Rc<Shaped>>,
    bounds: Option<Bounds<Pixels>>,
    scroll: Pixels,
    /// Scroll so the caret row is in view on the next paint; set by edits and caret moves.
    ensure_caret: bool,
    selecting: bool,
    /// The tokens in the buffer, each by the private-use character that stands for it.
    tokens: Vec<(char, InlineToken)>,
    /// Whether the owner takes Up, Down (and Tab) for its own list; see `set_claims_navigation`.
    claims_navigation: bool,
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
            tokens: Vec::new(),
            claims_navigation: false,
        }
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

    /// The accessible name, for example "Message to Claude".
    pub fn label(mut self, text: impl Into<SharedString>) -> Self {
        self.label = text.into();
        self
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

    /// Whether an IME composition is in progress; Enter then confirms it.
    pub fn is_composing(&self) -> bool {
        self.buffer.marked().is_some()
    }

    /// Lets the owner take Up, Down and Tab for its own list: while set they emit `Key` events
    /// and the caret stays put.
    pub fn set_claims_navigation(&mut self, claims: bool) {
        self.claims_navigation = claims;
    }

    /// Inserts a token at the caret, replacing the selection, without a window.
    pub fn insert_token(&mut self, token: InlineToken, cx: &mut Context<Self>) {
        let text = self.register_token(token);
        self.edit_in_place(|buffer| buffer.insert(&text), cx);
    }

    /// Replaces the `bytes` before the caret with a token, as accepting a mention does.
    pub fn replace_before_caret_with_token(
        &mut self,
        bytes: usize,
        token: InlineToken,
        cx: &mut Context<Self>,
    ) {
        let text = self.register_token(token);
        let end = self.buffer.cursor();
        let start = end.saturating_sub(bytes);
        self.edit_in_place(
            |buffer| {
                buffer.move_to(start);
                buffer.select_to(end);
                buffer.insert(&text)
            },
            cx,
        );
    }

    /// The attachment paths of the tokens still in the text, in order.
    pub fn attachments(&self) -> Vec<SharedString> {
        self.buffer
            .text()
            .chars()
            .filter_map(|character| {
                let (_, token) = self.tokens.iter().find(|(glyph, _)| *glyph == character)?;
                token.attachment.clone()
            })
            .collect()
    }

    /// The text a message carries: each token's wire text in its place.
    pub fn sent_text(&self) -> String {
        expand(self.buffer.text(), &self.tokens, |token| {
            token.wire.as_ref()
        })
    }

    /// The caret in the last paint, relative to the top-left of the text.
    pub fn caret_point(&self) -> Option<Point<Pixels>> {
        self.shaped.as_ref()?.point_for_offset(self.buffer.cursor())
    }

    /// The plain text of a range, each token as its copy text.
    fn plain_text(&self, range: Range<usize>) -> String {
        expand(&self.buffer.text()[range], &self.tokens, |token| {
            token.copy.as_ref()
        })
    }

    /// Records a token and returns the text that stands for it in the buffer.
    fn register_token(&mut self, token: InlineToken) -> String {
        match next_glyph(self.tokens.len()) {
            Some(glyph) => {
                self.tokens.push((glyph, token));
                glyph.to_string()
            }
            None => token.wire.to_string(),
        }
    }

    /// Replaces the whole text without a window; emits `Changed` when the text differed.
    pub fn set_text_in_place(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = normalize_line_breaks(text);
        self.edit_in_place(|buffer| buffer.set_text(&text), cx);
    }

    /// Empties the area without a window, as after a send.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.set_text_in_place("", cx);
    }

    /// Writes a line break at the caret without a window (Enter in the newline setting).
    pub fn insert_newline(&mut self, cx: &mut Context<Self>) {
        self.edit_in_place(|buffer| buffer.insert("\n"), cx);
    }

    /// Writes `text` at the caret without a window, as an accepted mention's trailing space does.
    pub fn insert_text_in_place(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = normalize_line_breaks(text);
        self.edit_in_place(|buffer| buffer.insert(&text), cx);
    }

    /// Applies a change without a window, as the owner's clear and line break do.
    fn edit_in_place(
        &mut self,
        change: impl FnOnce(&mut TextBuffer) -> bool,
        cx: &mut Context<Self>,
    ) {
        if self.editable() {
            self.input_will_edit();
            if change(&mut self.buffer) {
                cx.emit(TextAreaEvent::Changed);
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
        self.input_will_edit();
        let changed = self.buffer.set_text(&text);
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
        cx.emit(TextAreaEvent::Changed);
    }

    fn sanitize_insert(text: &str) -> String {
        normalize_line_breaks(text)
    }

    fn input_will_edit(&mut self) {
        self.ensure_caret = true;
    }

    fn layout_bounds(
        &self,
        range: Range<usize>,
        element_bounds: Bounds<Pixels>,
    ) -> Option<Bounds<Pixels>> {
        let shaped = self.shaped.as_ref()?;
        let start = shaped.point_for_offset(range.start)?;
        let end = shaped.point_for_offset(range.end)?;
        let top = element_bounds.top() - self.scroll;
        Some(Bounds::from_corners(
            point(element_bounds.left() + start.x, top + start.y),
            point(
                element_bounds.left() + end.x,
                top + end.y + shaped.line_height,
            ),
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
    fn a_token_is_one_step_for_the_caret_and_one_press_to_delete(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx));
        focus_and_draw(&area, cx);
        cx.simulate_input("x");
        area.update(cx, |area, cx| {
            area.insert_token(InlineToken::new("Claude", "@Claude", "@Claude"), cx)
        });
        cx.simulate_input("y");
        cx.simulate_keystrokes("left left");
        assert_eq!(
            area.read_with(cx, |area, _| area.cursor()),
            1,
            "the token is one step"
        );
        cx.simulate_keystrokes("delete");
        assert_eq!(
            text_of(&area, cx),
            "xy",
            "one press removes the whole token"
        );
    }

    #[gpui::test]
    fn copy_gives_the_plain_text_and_send_gives_the_wire_text(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx));
        focus_and_draw(&area, cx);
        cx.simulate_input("ask ");
        area.update(cx, |area, cx| {
            area.insert_token(
                InlineToken::new("Fix the build", "@Fix the build", "@Fix the build"),
                cx,
            )
        });
        cx.simulate_input(" now");
        assert_eq!(
            area.read_with(cx, |area, _| area.sent_text()),
            "ask @Fix the build now"
        );
        cx.simulate_keystrokes("secondary-a");
        cx.simulate_keystrokes("secondary-c");
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("ask @Fix the build now")
        );
    }

    #[gpui::test]
    fn up_and_down_reach_the_owner_while_it_claims_them(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (area, cx) = cx.add_window_view(|_, cx| TextArea::new(cx).with_text("ab\ncd"));
        area.update(cx, |area, _| area.set_claims_navigation(true));
        let events = record_events(&area, cx);
        focus_and_draw(&area, cx);
        cx.simulate_keystrokes("up down");
        assert_eq!(
            *events.borrow(),
            vec![
                TextAreaEvent::Key(TextAreaKey::Up),
                TextAreaEvent::Key(TextAreaKey::Down),
            ]
        );
        assert_eq!(
            area.read_with(cx, |area, _| area.cursor()),
            5,
            "the caret stays put"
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
}
