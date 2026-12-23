//! Caret movement, atomic inline mention navigation/deletion, the clipboard and the owner's
//! history keys of the multi-line text area.

use std::ops::Range;

use gpui::{ClipboardEntry, ClipboardItem, Context, Window, point};

use super::markdown;
use super::{TextArea, TextAreaEvent, TextAreaKey};
use crate::components::text_editing::input::{self, InputHost};
use crate::components::text_editing::{TextBuffer, normalize_line_breaks};

impl TextArea {
    /// Moves or selects the caret without changing the text.
    pub(super) fn move_caret(
        &mut self,
        change: impl FnOnce(&mut TextBuffer),
        ensure_caret: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_caret = ensure_caret;
        change(&mut self.buffer);
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    /// Moves or selects one grapheme (or one atomic inline mention) horizontally.
    pub(super) fn move_horizontal_atomic(
        &mut self,
        right: bool,
        extend: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let selected = self.buffer.selected();
        if !extend && !selected.is_empty() {
            let target = if right { selected.end } else { selected.start };
            self.move_caret(move |buffer| buffer.move_to(target), true, window, cx);
            return;
        }
        let cursor = self.buffer.cursor();
        let mut target = if right {
            self.buffer.next_boundary(cursor)
        } else {
            self.buffer.prev_boundary(cursor)
        };
        if right {
            if let Some(m) = self
                .mentions
                .iter()
                .find(|m| target > m.range.start && target <= m.range.end)
            {
                target = m.range.end;
            }
        } else if let Some(m) = self
            .mentions
            .iter()
            .find(|m| target >= m.range.start && target < m.range.end)
        {
            target = m.range.start;
        }
        self.move_caret(
            move |buffer| {
                if extend {
                    buffer.select_to(target);
                } else {
                    buffer.move_to(target);
                }
            },
            true,
            window,
            cx,
        );
    }

    /// Deletes the selection, an entire inline mention token at/before the caret, an empty Markdown
    /// list prefix / indent step (when `markdown_formatting` is enabled), or one grapheme backward.
    pub(super) fn backspace_atomic(&mut self, window: &Window, cx: &mut Context<Self>) {
        let mention_range = if self.buffer.selected().is_empty() {
            let cursor = self.buffer.cursor();
            self.mentions
                .iter()
                .find(|m| cursor > m.range.start && cursor <= m.range.end)
                .map(|m| m.range.clone())
        } else {
            None
        };
        if let Some(range) = mention_range {
            self.edit(window, cx, |buffer| buffer.replace_byte_range(range, ""));
            return;
        }
        if self.markdown_formatting
            && !self.intercept_menu_keys
            && !self.is_composing()
            && self.buffer.selected().is_empty()
            && let Some(range) = compute_smart_backspace(self.buffer.text(), self.buffer.cursor())
            && !self.has_mention_overlapping(&range)
        {
            self.edit(window, cx, |buffer| buffer.replace_byte_range(range, ""));
            return;
        }
        self.edit(window, cx, TextBuffer::backspace);
    }

    /// Inserts a newline with smart Markdown list continuation/exit when enabled (`Shift+Enter`).
    pub(super) fn insert_newline_smart(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.markdown_formatting
            && !self.intercept_menu_keys
            && !self.is_composing()
            && self.buffer.selected().is_empty()
            && let Some((range, replacement)) =
                compute_smart_newline(self.buffer.text(), self.buffer.cursor())
            && !self.has_mention_overlapping(&range)
        {
            self.edit(window, cx, |buffer| {
                buffer.replace_byte_range(range, &replacement)
            });
            return;
        }
        self.edit(window, cx, |buffer| buffer.insert("\n"));
    }

    /// Inserts a newline without a window handle (`Enter` when `enter_inserts_newline` is true),
    /// applying the same smart Markdown list continuation/exit rules as `Shift+Enter`.
    pub(super) fn insert_newline_in_place(&mut self, cx: &mut Context<Self>) {
        if self.markdown_formatting
            && !self.intercept_menu_keys
            && !self.is_composing()
            && self.buffer.selected().is_empty()
            && let Some((range, replacement)) =
                compute_smart_newline(self.buffer.text(), self.buffer.cursor())
            && !self.has_mention_overlapping(&range)
        {
            self.edit_in_place(|buffer| buffer.replace_byte_range(range, &replacement), cx);
            return;
        }
        self.edit_in_place(|buffer| buffer.insert("\n"), cx);
    }

    /// Handles `Tab` / `Shift+Tab` indent and outdent ONLY when every line touched by the
    /// cursor/selection is a Markdown list item or inside a fenced code block. Returns `true`
    /// when the keystroke was handled (caller should stop propagation), or `false` on plain prose
    /// so focus traversal stays intact.
    pub(super) fn handle_markdown_tab(
        &mut self,
        outdent: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.markdown_formatting
            || self.intercept_menu_keys
            || !self.editable()
            || self.is_composing()
        {
            return false;
        }

        let text = self.buffer.text();
        let selected = self.buffer.selected();
        let was_reversed = self.buffer.reversed();
        let start_line_idx = markdown::line_index_at(text, selected.start);
        let effective_end = if !selected.is_empty()
            && selected.end > selected.start
            && text.as_bytes()[selected.end - 1] == b'\n'
        {
            selected.end - 1
        } else {
            selected.end
        };
        let end_line_idx = markdown::line_index_at(text, effective_end);

        let mut lines: Vec<(usize, usize, &str)> = Vec::new();
        let mut line_start = 0usize;
        for (idx, raw_line) in text.split('\n').enumerate() {
            let line_end = line_start + raw_line.len();
            if idx >= start_line_idx && idx <= end_line_idx {
                let is_list = markdown::parse_list_line(raw_line).is_some();
                let in_fence = markdown::is_line_in_code_fence(text, idx);
                if !is_list && !in_fence {
                    return false;
                }
                lines.push((line_start, line_end, raw_line));
            }
            line_start = line_end + '\n'.len_utf8();
        }
        if lines.is_empty() {
            return false;
        }

        let block_start = lines[0].0;
        let block_end = lines[lines.len() - 1].1;
        let mut replacement = String::with_capacity(block_end - block_start + lines.len() * 2);
        let mut new_sel_start = selected.start;
        let mut new_sel_end = selected.end;
        let mut delta_so_far: isize = 0;

        let mut line_edits: Vec<(usize, usize, isize)> = Vec::with_capacity(lines.len());

        for (i, &(orig_start, _, raw_line)) in lines.iter().enumerate() {
            if i > 0 {
                replacement.push('\n');
            }
            if !outdent {
                replacement.push_str("  ");
                replacement.push_str(raw_line);
                line_edits.push((orig_start, 0, 2));
                if selected.start >= orig_start {
                    new_sel_start = (new_sel_start as isize + 2) as usize;
                }
                if selected.end >= orig_start {
                    new_sel_end = (new_sel_end as isize + 2) as usize;
                }
                delta_so_far += 2;
            } else {
                let remove = if raw_line.starts_with("  ") {
                    2
                } else if raw_line.starts_with(' ') || raw_line.starts_with('\t') {
                    1
                } else {
                    0
                };
                replacement.push_str(&raw_line[remove..]);
                if remove > 0 {
                    line_edits.push((orig_start, remove, -(remove as isize)));
                    let shifted_start = (orig_start as isize + delta_so_far) as usize;
                    if new_sel_start >= shifted_start + remove {
                        new_sel_start -= remove;
                    } else if new_sel_start > shifted_start {
                        new_sel_start = shifted_start;
                    }
                    if new_sel_end >= shifted_start + remove {
                        new_sel_end -= remove;
                    } else if new_sel_end > shifted_start {
                        new_sel_end = shifted_start;
                    }
                    delta_so_far -= remove as isize;
                }
            }
        }

        if replacement == text[block_start..block_end] {
            return true;
        }

        let prior_mentions = self.mentions.clone();
        self.edit(window, cx, |buffer| {
            let changed = buffer.replace_byte_range(block_start..block_end, &replacement);
            if changed {
                if was_reversed {
                    buffer.move_to(new_sel_end);
                    buffer.select_to(new_sel_start);
                } else if new_sel_start == new_sel_end {
                    buffer.move_to(new_sel_start);
                } else {
                    buffer.move_to(new_sel_start);
                    buffer.select_to(new_sel_end);
                }
            }
            changed
        });
        if !prior_mentions.is_empty() {
            let mut shifted_mentions = Vec::with_capacity(prior_mentions.len());
            for mut mention in prior_mentions {
                let mut shift: isize = 0;
                let mut untouched = true;
                for &(orig_start, removed_len, delta) in &line_edits {
                    if mention.range.start >= orig_start + removed_len {
                        shift += delta;
                    } else if mention.range.end > orig_start {
                        untouched = false;
                        break;
                    }
                }
                if untouched {
                    let new_start = (mention.range.start as isize + shift) as usize;
                    let new_end = (mention.range.end as isize + shift) as usize;
                    if self.buffer.text().get(new_start..new_end)
                        == Some(mention.chip.insert.as_ref())
                    {
                        mention.range = new_start..new_end;
                        shifted_mentions.push(mention);
                    }
                }
            }
            self.mentions = shifted_mentions;
        }
        true
    }

    /// Deletes the selection, an entire inline mention token at/after the caret, or one grapheme forward.
    pub(super) fn delete_atomic(&mut self, window: &Window, cx: &mut Context<Self>) {
        let mention_range = if self.buffer.selected().is_empty() {
            let cursor = self.buffer.cursor();
            self.mentions
                .iter()
                .find(|m| cursor >= m.range.start && cursor < m.range.end)
                .map(|m| m.range.clone())
        } else {
            None
        };
        if let Some(range) = mention_range {
            self.edit(window, cx, |buffer| buffer.replace_byte_range(range, ""));
        } else {
            self.edit(window, cx, TextBuffer::delete);
        }
    }

    /// Deletes backward to the previous word boundary, expanding across any touched inline mention.
    pub(super) fn delete_word_backward_atomic(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.buffer.selected().is_empty() {
            self.edit(window, cx, TextBuffer::delete_word_backward);
            return;
        }
        let cursor = self.buffer.cursor();
        let mut start = self.buffer.prev_word_boundary(cursor);
        if let Some(m) = self
            .mentions
            .iter()
            .find(|m| start < m.range.end && cursor > m.range.start)
        {
            start = start.min(m.range.start);
        }
        if start < cursor {
            self.edit(window, cx, |buffer| {
                buffer.replace_byte_range(start..cursor, "")
            });
        }
    }

    /// Deletes forward to the next word boundary, expanding across any touched inline mention.
    pub(super) fn delete_word_forward_atomic(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.buffer.selected().is_empty() {
            self.edit(window, cx, TextBuffer::delete_word_forward);
            return;
        }
        let cursor = self.buffer.cursor();
        let mut end = self.buffer.next_word_boundary(cursor);
        if let Some(m) = self
            .mentions
            .iter()
            .find(|m| cursor < m.range.end && end > m.range.start)
        {
            end = end.max(m.range.end);
        }
        if end > cursor {
            self.edit(window, cx, |buffer| {
                buffer.replace_byte_range(cursor..end, "")
            });
        }
    }

    /// Undoes the last edit, restoring any cataloged inline mention pills that reappear.
    pub(super) fn edit_undo(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let old_text = self.buffer.text().to_owned();
        self.input_will_edit();
        let changed = self.buffer.undo();
        if changed {
            self.reconcile_mentions(&old_text, true);
        } else {
            self.pre_edit_text = None;
        }
        input::after_edit(self, changed, window, cx);
    }

    /// Redoes the last undone edit, restoring any cataloged inline mention pills that reappear.
    pub(super) fn edit_redo(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let old_text = self.buffer.text().to_owned();
        self.input_will_edit();
        let changed = self.buffer.redo();
        if changed {
            self.reconcile_mentions(&old_text, true);
        } else {
            self.pre_edit_text = None;
        }
        input::after_edit(self, changed, window, cx);
    }

    /// Up and Down move between visual rows; with nothing typed they ask the owner for history.
    pub(super) fn move_vertical(
        &mut self,
        down: bool,
        extend: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.buffer.is_empty() {
            let event = if self.emit_vertical_boundary && !extend {
                if down {
                    TextAreaEvent::BoundaryDown
                } else {
                    TextAreaEvent::BoundaryUp
                }
            } else if down {
                TextAreaEvent::HistoryNext
            } else {
                TextAreaEvent::HistoryPrevious
            };
            cx.emit(event);
            return;
        }
        let Some(shaped) = self.shaped.clone() else {
            return;
        };
        let cursor = self.buffer.cursor();
        let Some(row_idx) = shaped.row_index_for_offset(cursor) else {
            return;
        };
        let Some(at) = shaped.point_for_offset(cursor) else {
            return;
        };
        if self.emit_vertical_boundary && !extend {
            if down && row_idx + 1 >= shaped.rows.len() {
                cx.emit(TextAreaEvent::BoundaryDown);
                return;
            }
            if !down && row_idx == 0 {
                cx.emit(TextAreaEvent::BoundaryUp);
                return;
            }
        }
        let target = if down {
            if let Some(next_row) = shaped.rows.get(row_idx + 1) {
                shaped.offset_for_point(point(at.x, next_row.y + next_row.height * 0.5))
            } else {
                self.buffer.text().len()
            }
        } else if let Some(prev_row) = row_idx.checked_sub(1).and_then(|i| shaped.rows.get(i)) {
            shaped.offset_for_point(point(at.x, prev_row.y + prev_row.height * 0.5))
        } else {
            0
        };
        self.move_caret(
            move |buffer| {
                if extend {
                    buffer.select_to(target)
                } else {
                    buffer.move_to(target)
                }
            },
            true,
            window,
            cx,
        );
    }

    /// PageUp and PageDown move or extend selection by one visual page (`PAGE_LINES` rows).
    pub(super) fn move_vertical_page(
        &mut self,
        down: bool,
        extend: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        const PAGE_LINES: f32 = 16.0;
        if self.buffer.is_empty() {
            return;
        }
        let target = if let Some(shaped) = self.shaped.clone()
            && let Some(at) = shaped.point_for_offset(self.buffer.cursor())
        {
            let line = shaped.line_height;
            if down {
                let target_y = at.y + line * (PAGE_LINES + 0.5);
                if target_y >= shaped.content_height {
                    self.buffer.text().len()
                } else {
                    shaped.offset_for_point(point(at.x, target_y))
                }
            } else {
                let target_y = at.y - line * (PAGE_LINES - 0.5);
                if target_y < line {
                    0
                } else {
                    shaped.offset_for_point(point(at.x, target_y))
                }
            }
        } else if down {
            self.buffer.text().len()
        } else {
            0
        };
        self.move_caret(
            move |buffer| {
                if extend {
                    buffer.select_to(target)
                } else {
                    buffer.move_to(target)
                }
            },
            true,
            window,
            cx,
        );
    }

    /// Home and End go to the visual row the caret is on.
    pub(super) fn move_row_edge(
        &mut self,
        end: bool,
        extend: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let target = match self.shaped.as_ref() {
            Some(shaped) => {
                let row = shaped.row_range(self.buffer.cursor());
                if end { row.end } else { row.start }
            }
            None if end => self.buffer.text().len(),
            None => 0,
        };
        self.move_caret(
            move |buffer| {
                if extend {
                    buffer.select_to(target)
                } else {
                    buffer.move_to(target)
                }
            },
            true,
            window,
            cx,
        );
    }

    pub(super) fn copy_selection(&mut self, cx: &mut Context<Self>) {
        let selected = self.buffer.selected_text();
        if !selected.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(selected.to_owned()));
        }
    }

    pub(super) fn cut_selection(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.copy_selection(cx);
        self.edit(window, cx, |buffer| buffer.insert(""));
    }

    pub(super) fn paste_text(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        let has_external_paths = item.entries().iter().any(
            |entry| matches!(entry, ClipboardEntry::ExternalPaths(paths) if !paths.0.is_empty()),
        );
        if has_external_paths {
            cx.emit(TextAreaEvent::Key(TextAreaKey::PasteExternalPaths));
            return;
        }
        let has_image = item
            .entries()
            .iter()
            .any(|entry| matches!(entry, ClipboardEntry::Image(_)));
        let text: String = item
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                ClipboardEntry::String(s) => Some(s.text.as_str()),
                _ => None,
            })
            .collect();
        if !text.is_empty() {
            let text = normalize_line_breaks(&text);
            self.edit(window, cx, |buffer| buffer.insert(&text));
        } else if has_image {
            cx.emit(TextAreaEvent::Key(TextAreaKey::PasteImage));
        }
    }
}

fn compute_smart_newline(text: &str, cursor: usize) -> Option<(Range<usize>, String)> {
    let line_range = markdown::line_bounds_at(text, cursor);
    let line_idx = markdown::line_index_at(text, cursor);
    if markdown::is_line_in_code_fence(text, line_idx) {
        return None;
    }
    let line = &text[line_range.clone()];
    let list = markdown::parse_list_line(line)?;
    let marker_abs_end = line_range.start + list.marker_end;
    if cursor < marker_abs_end {
        return None;
    }
    if text[marker_abs_end..line_range.end].trim().is_empty() {
        Some((line_range, String::new()))
    } else {
        Some((cursor..cursor, format!("\n{}", list.next_prefix())))
    }
}

fn compute_smart_backspace(text: &str, cursor: usize) -> Option<Range<usize>> {
    let line_range = markdown::line_bounds_at(text, cursor);
    let line = &text[line_range.clone()];
    let col = cursor.checked_sub(line_range.start)?;
    if let Some(list) = markdown::parse_list_line(line)
        && col == list.marker_end
        && line[list.marker_end..].is_empty()
    {
        return Some(line_range.start + list.indent_len..line_range.start + list.marker_end);
    }
    if col >= 2 && line[..col].bytes().all(|b| b == b' ') {
        let step = if col.is_multiple_of(2) { 2 } else { 1 };
        return Some(cursor - step..cursor);
    }
    None
}
