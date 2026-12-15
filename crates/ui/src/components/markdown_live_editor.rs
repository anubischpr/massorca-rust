//! Block-based WYSIWYG Markdown live editor (`Obsidian` / `Typora` style): renders full GFM
//! Markdown blocks (headings, word-wrapped paragraphs, bordered tables, lists, quotes, rules,
//! and fenced code blocks with Copy controls) via [`SelectableMessage`], and opens any clicked
//! block inline in a raw [`TextArea`] editor.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    App, Context, ElementId, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    MouseButton, Render, ScrollHandle, Subscription, WeakEntity, Window, div, px,
};

use crate::components::scroll_area::{ScrollArea, ScrollAxis};
use crate::components::text_editing::text_area::{TextArea, TextAreaEvent, TextAreaKey};
use crate::components::transcript::{
    MessageBubbleTone, NoPills, ParseMode, PlainClickHandler, SelectableMessage,
    SelectableMessageConfig,
};
use crate::theme::{ActiveTheme, TextStyled};
use crate::tokens::{RADIUS_MD, SPACE_1, SPACE_2, SPACE_4, SPACE_5, TYPE_BODY, TYPE_CHAT};

/// One contiguous top-level Markdown block mapped losslessly to a UTF-8 byte range in source text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveBlock {
    pub raw_range: Range<usize>,
    pub raw: String,
}

#[derive(Clone, Copy)]
struct LineSlice<'a> {
    start: usize,
    end: usize,
    text: &'a str,
}

fn scan_lines(source: &str) -> Vec<LineSlice<'_>> {
    let mut out = Vec::new();
    let bytes = source.as_bytes();
    let mut start = 0usize;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            let end = if idx > start && bytes[idx - 1] == b'\r' {
                idx - 1
            } else {
                idx
            };
            out.push(LineSlice {
                start,
                end,
                text: &source[start..end],
            });
            start = idx + 1;
        }
    }
    if start < source.len() {
        let end = if source.ends_with('\r') {
            source.len() - 1
        } else {
            source.len()
        };
        out.push(LineSlice {
            start,
            end,
            text: &source[start..end],
        });
    }
    out
}

fn fence_open(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start();
    let marker = trimmed.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let run = trimmed.chars().take_while(|c| *c == marker).count();
    if run < 3 {
        return None;
    }
    let info = trimmed[run..].trim();
    if marker == '`' && info.contains('`') {
        return None;
    }
    Some((marker, run))
}

fn is_fence_close(line: &str, marker: char, open_len: usize) -> bool {
    let trimmed = line.trim();
    trimmed.len() >= open_len && trimmed.chars().all(|c| c == marker)
}

fn is_heading(line: &str) -> bool {
    let trimmed = line.trim_start();
    let level = trimmed.bytes().take_while(|b| *b == b'#').count();
    let rest = &trimmed[level..];
    (1..=6).contains(&level) && (rest.is_empty() || rest.starts_with(' '))
}

fn is_rule(line: &str) -> bool {
    let mut marks = line.chars().filter(|c| !c.is_whitespace());
    let Some(first) = marks.next() else {
        return false;
    };
    matches!(first, '-' | '*' | '_') && marks.clone().count() >= 2 && marks.all(|c| c == first)
}

fn is_quote(line: &str) -> bool {
    line.trim_start().starts_with('>')
}

fn is_table_delimiter_row(line: &str) -> bool {
    let trimmed = line.trim();
    if !trimmed.contains('|') || !trimmed.contains('-') {
        return false;
    }
    if !trimmed
        .chars()
        .all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
    {
        return false;
    }
    let inner = trimmed
        .strip_prefix('|')
        .unwrap_or(trimmed)
        .strip_suffix('|')
        .unwrap_or(trimmed.strip_prefix('|').unwrap_or(trimmed));
    inner
        .split('|')
        .all(|cell| cell.trim().chars().any(|c| c == '-'))
}

fn is_table_start(lines: &[LineSlice<'_>], idx: usize) -> bool {
    lines[idx].text.contains('|')
        && lines
            .get(idx + 1)
            .is_some_and(|next| is_table_delimiter_row(next.text))
}

fn list_indent(line: &str) -> Option<usize> {
    let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
    let rest = &line[indent..];
    let marker_len = match rest.chars().next()? {
        '-' | '*' | '+' => 1,
        _ => {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0
                || digits > 9
                || !matches!(rest.as_bytes().get(digits).copied(), Some(b'.' | b')'))
            {
                return None;
            }
            digits + 1
        }
    };
    let after = &rest[marker_len..];
    (after.is_empty() || after.starts_with(' ') || after.starts_with('\t')).then_some(indent)
}

fn starts_new_block(lines: &[LineSlice<'_>], idx: usize) -> bool {
    let line = lines[idx].text;
    fence_open(line).is_some()
        || is_heading(line)
        || is_rule(line)
        || is_quote(line)
        || list_indent(line).is_some()
        || is_table_start(lines, idx)
}

/// Splits `source` into top-level Markdown blocks preserving exact UTF-8 byte slices.
pub fn split_markdown_blocks(source: &str) -> Vec<LiveBlock> {
    let lines = scan_lines(source);
    let mut blocks = Vec::new();
    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i].text;
        if line.trim().is_empty() {
            i += 1;
            continue;
        }
        let start = lines[i].start;
        let end = if let Some((marker, open_len)) = fence_open(line) {
            let mut k = i + 1;
            while k < lines.len() && !is_fence_close(lines[k].text, marker, open_len) {
                k += 1;
            }
            let last = if k < lines.len() { k } else { k - 1 };
            i = if k < lines.len() { k + 1 } else { k };
            lines[last].end
        } else if is_table_start(&lines, i) {
            let mut k = i + 2;
            while k < lines.len()
                && !lines[k].text.trim().is_empty()
                && lines[k].text.contains('|')
                && fence_open(lines[k].text).is_none()
                && !is_heading(lines[k].text)
                && !is_rule(lines[k].text)
                && !is_quote(lines[k].text)
            {
                k += 1;
            }
            let last = k - 1;
            i = k;
            lines[last].end
        } else if is_heading(line) || is_rule(line) {
            i += 1;
            lines[i - 1].end
        } else if is_quote(line) {
            let mut k = i + 1;
            while k < lines.len() && !lines[k].text.trim().is_empty() && is_quote(lines[k].text) {
                k += 1;
            }
            i = k;
            lines[k - 1].end
        } else if let Some(base_indent) = list_indent(line) {
            let mut k = i + 1;
            while k < lines.len() && !lines[k].text.trim().is_empty() {
                if list_indent(lines[k].text).is_some() {
                    k += 1;
                    continue;
                }
                let indent =
                    lines[k].text.len() - lines[k].text.trim_start_matches([' ', '\t']).len();
                if indent > base_indent && !starts_new_block(&lines, k) {
                    k += 1;
                } else {
                    break;
                }
            }
            i = k;
            lines[k - 1].end
        } else {
            let mut k = i + 1;
            while k < lines.len()
                && !lines[k].text.trim().is_empty()
                && !starts_new_block(&lines, k)
            {
                k += 1;
            }
            i = k;
            lines[k - 1].end
        };
        blocks.push(LiveBlock {
            raw_range: start..end,
            raw: source[start..end].to_owned(),
        });
    }
    blocks
}

/// Events emitted by [`MarkdownLiveEditor`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownLiveEditorEvent {
    /// Emitted whenever an inline block edit changes the full Markdown document string.
    Changed(String),
    /// Emitted when an active inline block commits back to rendered Markdown.
    Committed,
    /// Emitted when the user presses `Ctrl+S` / `Cmd+S`.
    SaveRequested,
    /// Emitted when the user interacts with a block (focusing or editing).
    Interacted,
}

/// Obsidian/Typora-style WYSIWYG Markdown live editor over full rendered GFM blocks.
#[derive(Debug)]
pub struct MarkdownLiveEditor {
    id: ElementId,
    focus_handle: FocusHandle,
    markdown: String,
    blocks: Vec<LiveBlock>,
    block_views: Vec<Entity<SelectableMessage>>,
    active_selection: Rc<RefCell<Option<WeakEntity<SelectableMessage>>>>,
    active_block: Option<usize>,
    active_editor: Entity<TextArea>,
    pending_focus: bool,
    suppress_change: bool,
    read_only: bool,
    scroll_handle: ScrollHandle,
    _editor_sub: Subscription,
}

impl EventEmitter<MarkdownLiveEditorEvent> for MarkdownLiveEditor {}

impl Focusable for MarkdownLiveEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl MarkdownLiveEditor {
    /// Creates an empty [`MarkdownLiveEditor`].
    pub fn new(id: impl Into<ElementId>, cx: &mut Context<Self>) -> Self {
        let id = id.into();
        let active_editor = cx.new(|cx| {
            TextArea::new(cx)
                .id((id.clone(), "active-editor"))
                .label("Markdown block editor")
                .heights(24.0, 520.0)
                .emit_vertical_boundary(true)
        });
        let editor_sub = cx.subscribe(&active_editor, |this, _, event: &TextAreaEvent, cx| {
            this.on_active_editor_event(event, cx);
        });
        Self {
            id,
            focus_handle: cx.focus_handle(),
            markdown: String::new(),
            blocks: Vec::new(),
            block_views: Vec::new(),
            active_selection: Rc::new(RefCell::new(None)),
            active_block: None,
            active_editor,
            pending_focus: false,
            suppress_change: false,
            read_only: false,
            scroll_handle: ScrollHandle::new(),
            _editor_sub: editor_sub,
        }
    }

    /// Builder helper initializing the editor with Markdown source text.
    pub fn with_text(mut self, markdown: &str, cx: &mut Context<Self>) -> Self {
        self.set_content(markdown, cx);
        self
    }

    /// Returns the full Markdown source string managed by this live editor.
    pub fn content(&self) -> &str {
        &self.markdown
    }

    /// Returns the number of top-level Markdown blocks currently tracked.
    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    /// Returns the index of the block currently open for inline editing, if any.
    pub fn active_block(&self) -> Option<usize> {
        self.active_block
    }

    /// Exposes the inline active [`TextArea`] entity (primarily for tests and focus inspection).
    pub fn active_editor(&self) -> &Entity<TextArea> {
        &self.active_editor
    }

    /// Exposes the vertical [`ScrollHandle`].
    pub fn scroll_handle(&self) -> &ScrollHandle {
        &self.scroll_handle
    }

    /// Resets the scroll offset back to the top-left origin.
    pub fn reset_scroll(&mut self) {
        self.scroll_handle.set_offset(gpui::point(px(0.0), px(0.0)));
    }

    /// Enables or disables editing (closing any active block when becoming read-only).
    pub fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        if self.read_only == read_only {
            return;
        }
        self.read_only = read_only;
        if read_only {
            self.commit_active_block(cx);
        }
        self.active_editor
            .update(cx, |area, cx| area.set_disabled(read_only, cx));
        cx.notify();
    }

    /// Replaces the entire Markdown source when `markdown` differs from current content.
    pub fn set_content(&mut self, markdown: &str, cx: &mut Context<Self>) {
        if self.markdown == markdown {
            return;
        }
        self.markdown = markdown.to_owned();
        self.active_block = None;
        self.blocks = split_markdown_blocks(&self.markdown);
        self.sync_block_views(cx);
        cx.notify();
    }

    /// Opens block `index` for inline raw Markdown editing and focuses the inline [`TextArea`].
    pub fn open_block_for_edit(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_block_for_edit_internal(index, true, Some(window), cx);
    }

    fn open_block_for_edit_internal(
        &mut self,
        mut index: usize,
        cursor_at_end: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.read_only || index >= self.blocks.len() {
            return;
        }
        if self.active_block == Some(index) {
            if let Some(window) = window {
                let editor = self.active_editor.clone();
                editor.update(cx, |area, cx| area.focus(window, cx));
            } else {
                self.pending_focus = true;
                cx.notify();
            }
            return;
        }
        let target_start = self.blocks[index].raw_range.start;
        if self.active_block.is_some() {
            self.commit_active_block(cx);
            index = self
                .blocks
                .iter()
                .position(|block| {
                    block.raw_range.start == target_start
                        || (block.raw_range.start <= target_start
                            && target_start <= block.raw_range.end)
                })
                .unwrap_or_else(|| index.min(self.blocks.len().saturating_sub(1)));
            if index >= self.blocks.len() {
                return;
            }
        }

        let raw = self.blocks[index].raw.clone();
        self.active_block = Some(index);
        self.suppress_change = true;
        let focus_now = window.is_some();
        self.active_editor.update(cx, |area, cx| {
            area.set_text_in_place(&raw, cx);
            if cursor_at_end {
                area.move_cursor_to_end(cx);
            } else {
                area.move_cursor_to_start(cx);
            }
            if let Some(window) = window {
                area.focus(window, cx);
            }
        });
        self.suppress_change = false;
        if !focus_now {
            self.pending_focus = true;
        }
        cx.emit(MarkdownLiveEditorEvent::Interacted);
        cx.notify();
    }

    fn step_to_adjacent_block(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(idx) = self.active_block else {
            return;
        };
        let next_idx = if delta < 0 {
            let Some(prev) = idx.checked_sub(1) else {
                return;
            };
            prev
        } else {
            let next = idx + 1;
            if next >= self.blocks.len() {
                return;
            }
            next
        };
        self.open_block_for_edit_internal(next_idx, delta < 0, None, cx);
    }

    /// Commits the currently open inline block back into rendered GFM Markdown blocks, reconciling
    /// any pending edit in `active_editor` that has not flushed through `TextAreaEvent::Changed` yet.
    pub fn commit_active_block(&mut self, cx: &mut Context<Self>) {
        let Some(idx) = self.active_block.take() else {
            return;
        };
        if let Some(block) = self.blocks.get(idx) {
            let edited = self.active_editor.read(cx).text().to_owned();
            let old_range = block.raw_range.clone();
            if self.markdown.get(old_range.clone()) != Some(edited.as_str()) {
                self.markdown.replace_range(old_range, &edited);
                cx.emit(MarkdownLiveEditorEvent::Interacted);
                cx.emit(MarkdownLiveEditorEvent::Changed(self.markdown.clone()));
            }
        }
        self.blocks = split_markdown_blocks(&self.markdown);
        self.sync_block_views(cx);
        cx.emit(MarkdownLiveEditorEvent::Committed);
        cx.notify();
    }

    /// Appends a new blank block at the end of the document and opens it for editing.
    pub fn append_block_and_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        if self.active_block.is_some() {
            self.commit_active_block(cx);
        }
        if !self.markdown.is_empty() && !self.markdown.ends_with("\n\n") {
            if self.markdown.ends_with('\n') {
                self.markdown.push('\n');
            } else {
                self.markdown.push_str("\n\n");
            }
        }
        let start = self.markdown.len();
        self.blocks.push(LiveBlock {
            raw_range: start..start,
            raw: String::new(),
        });
        self.sync_block_views(cx);
        let idx = self.blocks.len().saturating_sub(1);
        self.open_block_for_edit(idx, window, cx);
        cx.emit(MarkdownLiveEditorEvent::Changed(self.markdown.clone()));
    }

    fn on_active_editor_event(&mut self, event: &TextAreaEvent, cx: &mut Context<Self>) {
        match event {
            TextAreaEvent::Changed => {
                if self.suppress_change {
                    return;
                }
                let Some(idx) = self.active_block else {
                    return;
                };
                if idx >= self.blocks.len() {
                    return;
                }
                let edited = self.active_editor.read(cx).text().to_owned();
                let old_range = self.blocks[idx].raw_range.clone();
                if self.markdown.get(old_range.clone()) == Some(edited.as_str()) {
                    return;
                }
                self.markdown.replace_range(old_range.clone(), &edited);
                let new_end = old_range.start + edited.len();
                self.blocks[idx].raw_range = old_range.start..new_end;
                self.blocks[idx].raw = edited;
                let delta = (new_end - old_range.start) as isize - old_range.len() as isize;
                if delta != 0 {
                    for later in self.blocks.iter_mut().skip(idx + 1) {
                        later.raw_range.start = later.raw_range.start.saturating_add_signed(delta);
                        later.raw_range.end = later.raw_range.end.saturating_add_signed(delta);
                    }
                }
                cx.emit(MarkdownLiveEditorEvent::Interacted);
                cx.emit(MarkdownLiveEditorEvent::Changed(self.markdown.clone()));
                cx.notify();
            }
            TextAreaEvent::Key(TextAreaKey::Enter) => {
                self.active_editor
                    .update(cx, |area, cx| area.insert_newline(cx));
            }
            TextAreaEvent::Key(TextAreaKey::Escape) => {
                self.commit_active_block(cx);
            }
            TextAreaEvent::BoundaryUp => self.step_to_adjacent_block(-1, cx),
            TextAreaEvent::BoundaryDown => self.step_to_adjacent_block(1, cx),
            TextAreaEvent::Key(_) | TextAreaEvent::HistoryPrevious | TextAreaEvent::HistoryNext => {
            }
        }
    }

    fn sync_block_views(&mut self, cx: &mut Context<Self>) {
        let count = self.blocks.len();
        self.block_views.truncate(count);
        for (idx, block) in self.blocks.iter().enumerate() {
            let block_id = format!("md-live-msg-{idx}");
            let fp = fingerprint_block(&block.raw, idx);
            if let Some(existing) = self.block_views.get(idx).cloned() {
                existing.update(cx, |msg, cx| {
                    msg.set_content_if_changed(
                        &block.raw,
                        &block_id,
                        "",
                        fp,
                        MessageBubbleTone::Bot,
                        ParseMode::Markdown,
                        &NoPills,
                        None,
                        cx,
                    );
                });
            } else {
                let active_selection = self.active_selection.clone();
                let view_weak = cx.entity().downgrade();
                let on_selection_change: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
                    let _ = view_weak.update(cx, |_, cx| cx.notify());
                });
                let click_weak = cx.entity().downgrade();
                let on_plain_click: PlainClickHandler = Rc::new(move |window, cx| {
                    let _ = click_weak.update(cx, |this, cx| {
                        this.open_block_for_edit(idx, window, cx);
                    });
                });
                let entity = cx.new(|cx| {
                    let mut msg = SelectableMessage::new(
                        SelectableMessageConfig {
                            id: (self.id.clone(), format!("block-{idx}")).into(),
                            selector: format!("md-live-rendered-{idx}"),
                            message_id: block_id,
                            speaker_name: String::new(),
                            content_fingerprint: fp,
                            tone: MessageBubbleTone::Bot,
                            body_token: TYPE_CHAT,
                            fill_width: true,
                            link_feedback_prefix: format!("md-live-link-{idx}-"),
                            active_selection,
                            on_selection_change,
                            on_shape: None,
                        },
                        &block.raw,
                        ParseMode::Markdown,
                        &NoPills,
                        None,
                        cx,
                    );
                    msg.set_on_plain_click(Some(on_plain_click));
                    msg
                });
                self.block_views.push(entity);
            }
        }
    }
}

impl Render for MarkdownLiveEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.pending_focus) && self.active_block.is_some() {
            let editor = self.active_editor.clone();
            editor.update(cx, |area, cx| area.focus(window, cx));
        }
        let p = cx.theme().palette;
        let active_idx = self.active_block;
        let read_only = self.read_only;

        let mut doc = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .px(px(SPACE_5))
            .py(px(SPACE_4));

        for (idx, view) in self.block_views.iter().enumerate() {
            if active_idx == Some(idx) {
                doc = doc.child(
                    div()
                        .id((self.id.clone(), format!("active-card-{idx}")))
                        .debug_selector(move || format!("md-live-active-{idx}"))
                        .w_full()
                        .min_w_0()
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .rounded(px(RADIUS_MD))
                        .bg(p.surface.raised)
                        .border_l_2()
                        .border_color(p.accent.r#default)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .text_style(TYPE_BODY)
                                .text_color(p.text.primary)
                                .child(self.active_editor.clone()),
                        ),
                );
            } else {
                let block_view = view.clone();
                let mut slot = div()
                    .id((self.id.clone(), format!("slot-{idx}")))
                    .debug_selector(move || format!("md-live-block-{idx}"))
                    .w_full()
                    .min_w_0()
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .rounded(px(RADIUS_MD))
                    .child(block_view);
                if !read_only {
                    let hover_bg = p.fill.hover_canvas;
                    slot = slot
                        .hover(move |s| s.bg(hover_bg))
                        .cursor_text()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.open_block_for_edit(idx, window, cx);
                            }),
                        );
                }
                doc = doc.child(slot);
            }
        }

        let mut tail = div()
            .id((self.id.clone(), "tail"))
            .debug_selector(|| "md-live-tail".to_owned())
            .w_full()
            .min_h(px(72.0))
            .flex_1();
        if !read_only {
            tail = tail.cursor_text().on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if this.active_block.is_some() {
                        this.commit_active_block(cx);
                    } else {
                        this.append_block_and_edit(window, cx);
                    }
                }),
            );
        }
        doc = doc.child(tail);

        div()
            .id(self.id.clone())
            .debug_selector(|| "markdown-live-editor".to_owned())
            .track_focus(&self.focus_handle)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .size_full()
            .bg(p.surface.canvas)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let mods = event.keystroke.modifiers;
                if mods.secondary(cx) && !mods.alt && !mods.shift && event.keystroke.key == "s" {
                    cx.emit(MarkdownLiveEditorEvent::SaveRequested);
                    cx.stop_propagation();
                } else if event.keystroke.key == "escape"
                    && !mods.control
                    && !mods.alt
                    && !mods.platform
                    && this.active_block.is_some()
                {
                    this.commit_active_block(cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                ScrollArea::new((self.id.clone(), "scroll"))
                    .axis(ScrollAxis::Vertical)
                    .handle(self.scroll_handle.clone())
                    .focusable(false)
                    .child(doc),
            )
    }
}

fn fingerprint_block(text: &str, index: usize) -> u64 {
    let mut hasher = DefaultHasher::new();
    index.hash(&mut hasher);
    text.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    use super::*;

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }

    #[test]
    fn split_markdown_blocks_preserves_headings_tables_fences_lists_and_exact_ranges() {
        let source = concat!(
            "# Plan Title\n\n",
            "Intro paragraph line 1\nline 2.\n\n",
            "| ID | Rule |\n",
            "|---|---|\n",
            "| D01 | First rule |\n\n",
            "- One\n- Two\n\n",
            "```rust\nfn main() {}\n```\n",
        );
        let blocks = split_markdown_blocks(source);
        assert_eq!(blocks.len(), 5);
        assert_eq!(blocks[0].raw, "# Plan Title");
        assert_eq!(blocks[1].raw, "Intro paragraph line 1\nline 2.");
        assert_eq!(
            blocks[2].raw,
            "| ID | Rule |\n|---|---|\n| D01 | First rule |"
        );
        assert_eq!(blocks[3].raw, "- One\n- Two");
        assert_eq!(blocks[4].raw, "```rust\nfn main() {}\n```");
        for block in &blocks {
            assert_eq!(&source[block.raw_range.clone()], block.raw);
        }
    }

    #[gpui::test]
    fn markdown_live_editor_renders_formatted_blocks_edits_in_place_and_commits_on_escape(
        cx: &mut TestAppContext,
    ) {
        let events: Rc<RefCell<Vec<MarkdownLiveEditorEvent>>> = Rc::default();
        let events_sink = events.clone();
        let initial = "# Heading One\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\nFinal paragraph.";
        let (view, cx) = cx.add_window_view(|_, cx| {
            let entity = cx.entity().clone();
            cx.subscribe(&entity, move |_, _, event: &MarkdownLiveEditorEvent, _| {
                events_sink.borrow_mut().push(event.clone());
            })
            .detach();
            MarkdownLiveEditor::new("live-test", cx).with_text(initial, cx)
        });
        draw(cx);

        view.read_with(cx, |ed, _| {
            assert_eq!(ed.block_count(), 3);
            assert_eq!(ed.active_block(), None);
            assert_eq!(ed.content(), initial);
        });
        assert!(cx.debug_bounds("md-live-block-0").is_some());
        assert!(cx.debug_bounds("md-live-block-1").is_some());
        assert!(cx.debug_bounds("md-live-block-2").is_some());

        // Clicking block 0 opens the inline raw TextArea editor on the heading block.
        let b0 = cx.debug_bounds("md-live-block-0").expect("block 0 bounds");
        cx.simulate_click(b0.center(), Modifiers::none());
        draw(cx);

        assert!(cx.debug_bounds("md-live-active-0").is_some());
        view.read_with(cx, |ed, cx| {
            assert_eq!(ed.active_block(), Some(0));
            assert_eq!(ed.active_editor().read(cx).text(), "# Heading One");
        });

        // Editing inside active_editor updates full Markdown document while preserving table & footer.
        view.update(cx, |ed, cx| {
            ed.active_editor().update(cx, |area, cx| {
                area.set_text_in_place("# Heading Updated", cx);
            });
        });
        draw(cx);

        view.read_with(cx, |ed, _| {
            assert_eq!(
                ed.content(),
                "# Heading Updated\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\nFinal paragraph."
            );
        });
        assert!(events.borrow().iter().any(|ev| matches!(
            ev,
            MarkdownLiveEditorEvent::Changed(text) if text.starts_with("# Heading Updated\n\n| A | B |")
        )));

        // Pressing Escape commits the edited block back to rendered WYSIWYG Markdown.
        cx.simulate_keystrokes("escape");
        draw(cx);

        view.read_with(cx, |ed, _| {
            assert_eq!(ed.active_block(), None);
            assert_eq!(ed.block_count(), 3);
        });
        assert!(cx.debug_bounds("md-live-active-0").is_none());
        assert!(cx.debug_bounds("md-live-block-0").is_some());
    }

    #[gpui::test]
    fn clicking_another_rendered_block_while_editing_never_double_leases(cx: &mut TestAppContext) {
        let initial = "# Heading One\n\nMiddle paragraph.\n\nFinal paragraph.";
        let (view, cx) = cx.add_window_view(|_, cx| {
            MarkdownLiveEditor::new("live-switch-test", cx).with_text(initial, cx)
        });
        draw(cx);

        // Open block 0 by clicking inside its rendered SelectableMessage.
        let r0 = cx
            .debug_bounds("md-live-rendered-0")
            .expect("rendered block 0 bounds");
        cx.simulate_click(r0.center(), Modifiers::none());
        draw(cx);
        assert!(cx.debug_bounds("md-live-active-0").is_some());

        // Modify block 0 without manually committing first.
        view.update(cx, |ed, cx| {
            ed.active_editor().update(cx, |area, cx| {
                area.set_text_in_place("# Heading Edited", cx)
            });
        });
        draw(cx);

        // Click directly inside another block's SelectableMessage (md-live-rendered-2):
        // previously panicked with GPUI double_lease_panic during mouse_up -> sync_block_views.
        let r2 = cx
            .debug_bounds("md-live-rendered-2")
            .expect("rendered block 2 bounds");
        cx.simulate_click(r2.center(), Modifiers::none());
        draw(cx);

        assert!(cx.debug_bounds("md-live-active-2").is_some());
        view.read_with(cx, |ed, cx| {
            assert_eq!(ed.active_block(), Some(2));
            assert_eq!(ed.active_editor().read(cx).text(), "Final paragraph.");
            assert_eq!(
                ed.content(),
                "# Heading Edited\n\nMiddle paragraph.\n\nFinal paragraph."
            );
        });
    }

    #[gpui::test]
    fn boundary_up_and_down_step_seamlessly_between_blocks(cx: &mut TestAppContext) {
        cx.update(crate::components::text_editing::text_area::bind_keys);
        let initial = "First block.\n\nSecond block.";
        let (view, cx) = cx.add_window_view(|_, cx| {
            MarkdownLiveEditor::new("live-nav-test", cx).with_text(initial, cx)
        });
        draw(cx);

        let r0 = cx
            .debug_bounds("md-live-rendered-0")
            .expect("rendered block 0 bounds");
        cx.simulate_click(r0.center(), Modifiers::none());
        draw(cx);

        cx.simulate_keystrokes("down");
        draw(cx);
        view.read_with(cx, |ed, cx| {
            assert_eq!(ed.active_block(), Some(1));
            let area = ed.active_editor().read(cx);
            assert_eq!(area.text(), "Second block.");
            assert_eq!(area.cursor(), 0);
        });

        cx.simulate_keystrokes("up");
        draw(cx);
        view.read_with(cx, |ed, cx| {
            assert_eq!(ed.active_block(), Some(0));
            let area = ed.active_editor().read(cx);
            assert_eq!(area.text(), "First block.");
            assert_eq!(area.cursor(), "First block.".len());
        });
    }

    #[test]
    fn nested_three_backtick_fence_stays_inside_four_backtick_live_block() {
        let md = concat!(
            "````markdown\n",
            "```massorca-checklist\n",
            "- [ ] Task A\n",
            "```\n",
            "Trailing instructions inside container.\n",
            "````\n\n",
            "After container."
        );
        let blocks = split_markdown_blocks(md);
        assert_eq!(blocks.len(), 2);
        assert!(
            blocks[0]
                .raw
                .contains("Trailing instructions inside container.")
        );
        assert_eq!(blocks[1].raw, "After container.");
    }
}
