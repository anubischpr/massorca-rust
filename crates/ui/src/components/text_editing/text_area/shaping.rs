//! Shaping and measuring the multi-line text: the wrapped lines at a width, the runs that carry
//! the text colour and the IME underline, and the height the text needs.

use std::ops::Range;

use gpui::{App, Font, Hsla, Pixels, SharedString, TextRun, UnderlineStyle, Window, px};

use super::TextArea;
use crate::components::text_editing::layout::Shaped;
use crate::theme::ActiveTheme;
use crate::tokens::Palette;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InlineMentionKind {
    Agent,
    File,
    Session,
}

/// Finds whitespace-delimited `@agent:`, `@file:`, and `@session:` mention spans in `text`.
fn inline_mention_spans(text: &str) -> Vec<(Range<usize>, InlineMentionKind)> {
    let mut spans = Vec::new();
    let mut token_start: Option<usize> = None;

    for (idx, ch) in text.char_indices() {
        if ch.is_whitespace() {
            if let Some(start) = token_start.take()
                && let Some(kind) = classify_mention_token(&text[start..idx])
            {
                spans.push((start..idx, kind));
            }
        } else if token_start.is_none() {
            token_start = Some(idx);
        }
    }
    if let Some(start) = token_start
        && let Some(kind) = classify_mention_token(&text[start..])
    {
        spans.push((start..text.len(), kind));
    }

    spans
}

fn classify_mention_token(token: &str) -> Option<InlineMentionKind> {
    if token.starts_with("@agent:") && token.len() > "@agent:".len() {
        Some(InlineMentionKind::Agent)
    } else if token.starts_with("@file:") && token.len() > "@file:".len()
        || token.starts_with("@project:") && token.len() > "@project:".len()
    {
        Some(InlineMentionKind::File)
    } else if token.starts_with("@session:") && token.len() > "@session:".len()
        || token.starts_with("@team:") && token.len() > "@team:".len()
    {
        Some(InlineMentionKind::Session)
    } else {
        None
    }
}

impl TextArea {
    /// The text as lines wrapped to `width`; empty text shows the placeholder.
    pub(super) fn shape(&self, width: Pixels, window: &Window, cx: &App) -> Shaped {
        let palette = cx.theme().palette;
        let empty = self.buffer.is_empty();
        let text = if empty {
            self.placeholder.clone()
        } else {
            SharedString::from(self.buffer.text().to_owned())
        };
        let color = Hsla::from(if empty {
            palette.text.tertiary
        } else if self.disabled {
            palette.text.disabled
        } else {
            palette.text.primary
        });
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let highlight_palette = (!empty && self.highlight_mentions).then_some(&palette);
        let runs = self.runs(&text, color, style.font(), highlight_palette);
        let lines = window
            .text_system()
            .shape_text(text, font_size, &runs, Some(width), None)
            .map(|lines| lines.into_vec())
            .unwrap_or_default();
        Shaped::new(lines, line_height, width)
    }

    /// Runs for the shaped text: splits across inline `@` mentions and any active IME composition.
    fn runs(&self, text: &str, color: Hsla, font: Font, palette: Option<&Palette>) -> Vec<TextRun> {
        let len = text.len();
        let marked = self
            .buffer
            .marked()
            .filter(|_| !self.buffer.is_empty())
            .map(|range| range.start.min(len)..range.end.min(len));
        let mentions = palette
            .map(|_| inline_mention_spans(text))
            .unwrap_or_default();

        if marked.is_none() && mentions.is_empty() {
            return vec![TextRun {
                len,
                font,
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }];
        }

        let mut boundaries =
            Vec::with_capacity(2 + mentions.len() * 2 + usize::from(marked.is_some()) * 2);
        boundaries.push(0);
        boundaries.push(len);
        if let Some(range) = &marked {
            boundaries.push(range.start);
            boundaries.push(range.end);
        }
        for (range, _) in &mentions {
            boundaries.push(range.start);
            boundaries.push(range.end);
        }
        boundaries.sort_unstable();
        boundaries.dedup();

        let mut out = Vec::with_capacity(boundaries.len().saturating_sub(1));
        for pair in boundaries.windows(2) {
            let (start, end) = (pair[0], pair[1]);
            if start >= end {
                continue;
            }
            let mention = mentions
                .iter()
                .find(|(range, _)| start >= range.start && end <= range.end)
                .map(|(_, kind)| *kind);
            let (run_color, background_color) = match (mention, palette) {
                (Some(InlineMentionKind::Agent), Some(p)) => {
                    (p.accent.fg.into(), Some(p.accent.subtle_raised.into()))
                }
                (Some(InlineMentionKind::Session), Some(p)) => {
                    (p.status.info_fg.into(), Some(p.status.info_bg.into()))
                }
                (Some(InlineMentionKind::File), Some(p)) => {
                    (p.text.primary.into(), Some(p.surface.overlay.into()))
                }
                _ => (color, None),
            };
            let underline = marked
                .as_ref()
                .is_some_and(|range| start >= range.start && end <= range.end)
                .then_some(UnderlineStyle {
                    color: Some(run_color),
                    thickness: px(1.),
                    wavy: false,
                });
            out.push(TextRun {
                len: end - start,
                font: font.clone(),
                color: run_color,
                background_color,
                underline,
                strikethrough: None,
            });
        }
        out
    }

    /// The height the text needs at `width`, held between the minimum and the maximum.
    pub(super) fn height_for(&self, width: Pixels, window: &Window, cx: &App) -> Pixels {
        let content = f32::from(self.shape(width, window, cx).content_height);
        px(content.clamp(self.min_height, self.max_height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext, TestAppContext, font};

    #[test]
    fn inline_mention_spans_handle_utf8_boundaries_and_ignore_emails() {
        let text = "Crea una sesión hija utilizando @agent:antigravity y @file:src/main.rs o foo@agent:bar y @session:s-1";
        let spans = inline_mention_spans(text);
        let extracted: Vec<(&str, InlineMentionKind)> = spans
            .iter()
            .map(|(range, kind)| (&text[range.clone()], *kind))
            .collect();
        assert_eq!(
            extracted,
            vec![
                ("@agent:antigravity", InlineMentionKind::Agent),
                ("@file:src/main.rs", InlineMentionKind::File),
                ("@session:s-1", InlineMentionKind::Session),
            ]
        );
    }

    #[gpui::test]
    fn runs_cover_full_utf8_text_across_mentions_and_ime_mark(cx: &mut TestAppContext) {
        let area = cx.new(|cx| {
            TextArea::new(cx)
                .with_text("hola @agent:claude fin")
                .highlight_mentions(true)
        });
        let palette = Palette::DARK;
        area.update(cx, |area, _| {
            area.buffer.replace_and_mark(Some(6..11), "agent", None);
            let runs = area.runs(
                area.buffer.text(),
                palette.text.primary.into(),
                font(".SystemUIFont"),
                Some(&palette),
            );
            let total_len: usize = runs.iter().map(|run| run.len).sum();
            assert_eq!(total_len, area.buffer.text().len());
            assert!(
                runs.iter()
                    .any(|run| run.background_color == Some(palette.accent.subtle_raised.into())),
                "agent mention receives highlighted background run"
            );
            assert!(
                runs.iter().any(|run| run.underline.is_some()),
                "active IME mark preserves underline even when overlapping a mention"
            );
        });
    }
}
