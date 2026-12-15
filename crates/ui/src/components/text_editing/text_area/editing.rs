//! Caret movement, atomic inline mention navigation/deletion, the clipboard and the owner's
//! history keys of the multi-line text area.

use gpui::{ClipboardEntry, ClipboardItem, Context, Window, point};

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

    /// Deletes the selection, an entire inline mention token at/before the caret, or one grapheme backward.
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
        } else {
            self.edit(window, cx, TextBuffer::backspace);
        }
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
        let Some(at) = shaped.point_for_offset(self.buffer.cursor()) else {
            return;
        };
        let line = shaped.line_height;
        if self.emit_vertical_boundary && !extend {
            if down && at.y + line * 1.5 >= shaped.content_height {
                cx.emit(TextAreaEvent::BoundaryDown);
                return;
            }
            if !down && at.y < line {
                cx.emit(TextAreaEvent::BoundaryUp);
                return;
            }
        }
        let target = if down {
            let below = at.y + line * 1.5;
            if below >= shaped.content_height {
                self.buffer.text().len()
            } else {
                shaped.offset_for_point(point(at.x, below))
            }
        } else if at.y < line {
            0
        } else {
            shaped.offset_for_point(point(at.x, at.y - line * 0.5))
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
