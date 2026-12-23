//! Live Markdown analyzer and smart-editing helpers for [`super::TextArea`].
//!
//! All ranges are raw UTF-8 byte offsets into the underlying `TextBuffer` so IME composition,
//! drag selection, cursor movement, Undo/Redo, and atomic inline mention pills stay 1:1 with
//! the raw Markdown source.

use std::ops::Range;

use gpui::{FontStyle, FontWeight, Hsla, Pixels, StrikethroughStyle, px};

use crate::components::text_editing::layout::{
    InlineTextSpan, LineBlockDecoration, LineLayoutStyle,
};
use crate::tokens::{Palette, SPACE_1, SPACE_2, SPACE_3};

/// Output of analyzing a Markdown buffer for live rendering in [`super::TextArea`].
#[derive(Debug, Default)]
pub(super) struct MarkdownAnalysis {
    pub(super) spans: Vec<InlineTextSpan>,
    pub(super) line_styles: Vec<LineLayoutStyle>,
    pub(super) inline_code_ranges: Vec<Range<usize>>,
}

/// Kind of Markdown list marker on a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ListMarker {
    Unordered(char),
    Ordered { number: u64, delimiter: char },
}

/// Parsed list-item prefix on a single hard line (offsets relative to the line start).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ListLineInfo {
    /// Byte length of leading spaces before the list marker.
    pub(super) indent_len: usize,
    /// Byte offset immediately after the marker and its required trailing space.
    pub(super) marker_end: usize,
    /// Parsed unordered or ordered marker.
    pub(super) marker: ListMarker,
}

impl ListLineInfo {
    /// Formats the continuation prefix (matching indent + next marker) for a new list item.
    pub(super) fn next_prefix(&self) -> String {
        let indent = " ".repeat(self.indent_len);
        match self.marker {
            ListMarker::Unordered(ch) => format!("{indent}{ch} "),
            ListMarker::Ordered { number, delimiter } => {
                format!("{indent}{}{} ", number.saturating_add(1), delimiter)
            }
        }
    }
}

/// Returns the byte range (`line_start..line_end`, excluding `\n`) of the hard line containing `offset`.
pub(super) fn line_bounds_at(text: &str, offset: usize) -> Range<usize> {
    let clamped = offset.min(text.len());
    let start = text[..clamped].rfind('\n').map_or(0, |pos| pos + 1);
    let end = text[clamped..]
        .find('\n')
        .map_or(text.len(), |rel| clamped + rel);
    start..end
}

/// Returns the 0-based hard line index containing byte `offset`.
pub(super) fn line_index_at(text: &str, offset: usize) -> usize {
    let clamped = offset.min(text.len());
    text[..clamped].bytes().filter(|&b| b == b'\n').count()
}

/// Parses an unordered (`- `, `* `, `+ `) or ordered (`1. `, `2) `) list marker at the start of `line`.
pub(super) fn parse_list_line(line: &str) -> Option<ListLineInfo> {
    let bytes = line.as_bytes();
    let mut indent_len = 0usize;
    while indent_len < bytes.len() && bytes[indent_len] == b' ' {
        indent_len += 1;
    }
    let rest = &line[indent_len..];
    let first = rest.as_bytes().first().copied()?;

    if matches!(first, b'-' | b'*' | b'+') && rest.as_bytes().get(1) == Some(&b' ') {
        return Some(ListLineInfo {
            indent_len,
            marker_end: indent_len + 2,
            marker: ListMarker::Unordered(first as char),
        });
    }

    if first.is_ascii_digit() {
        let mut digits = 0usize;
        while digits < rest.len() && rest.as_bytes()[digits].is_ascii_digit() {
            digits += 1;
        }
        if digits > 0 && digits <= 9 {
            let delim = rest.as_bytes().get(digits).copied()?;
            if matches!(delim, b'.' | b')') && rest.as_bytes().get(digits + 1) == Some(&b' ') {
                let number = rest[..digits].parse::<u64>().ok()?;
                return Some(ListLineInfo {
                    indent_len,
                    marker_end: indent_len + digits + 2,
                    marker: ListMarker::Ordered {
                        number,
                        delimiter: delim as char,
                    },
                });
            }
        }
    }

    None
}

/// Returns `true` when `target_line_index` lies inside a fenced code block (body lines between
/// an opening fence and its closing fence or EOF).
pub(super) fn is_line_in_code_fence(text: &str, target_line_index: usize) -> bool {
    let mut active_fence: Option<(char, usize)> = None;
    for (idx, raw_line) in text.split('\n').enumerate() {
        if let Some((fence_ch, fence_len)) = active_fence {
            if is_closing_fence(raw_line, fence_ch, fence_len) {
                active_fence = None;
                if idx == target_line_index {
                    return false;
                }
            } else if idx == target_line_index {
                return true;
            }
        } else if let Some(fence) = parse_opening_fence(raw_line) {
            active_fence = Some(fence);
            if idx == target_line_index {
                return false;
            }
        } else if idx == target_line_index {
            return false;
        }
    }
    false
}

/// Analyzes `text` as live Markdown, producing per-line layout styles, inline styling spans,
/// and inline code background ranges. Any byte range in `excluded` (atomic mentions, IME marked
/// composition) always takes precedence and is excluded from Markdown styling.
pub(super) fn analyze_markdown(
    text: &str,
    base_font_size: Pixels,
    base_line_height: Pixels,
    palette: &Palette,
    excluded: &[Range<usize>],
) -> MarkdownAnalysis {
    let mut spans = Vec::new();
    let mut line_styles = Vec::new();
    let mut inline_code_ranges = Vec::new();

    let dim_color: Hsla = palette.text.tertiary.into();
    let secondary_color: Hsla = palette.text.secondary.into();
    let accent_color: Hsla = palette.accent.fg.into();

    let mut active_fence: Option<(char, usize)> = None;
    let mut line_start = 0usize;

    for raw_line in text.split('\n') {
        let line_end = line_start + raw_line.len();

        if let Some((fence_ch, fence_len)) = active_fence {
            if is_closing_fence(raw_line, fence_ch, fence_len) {
                active_fence = None;
                line_styles.push(LineLayoutStyle {
                    left_indent: px(SPACE_2),
                    decoration: Some(LineBlockDecoration::CodeFence {
                        open: false,
                        close: true,
                        inside: false,
                    }),
                    ..Default::default()
                });
                if line_start < line_end {
                    spans.push(InlineTextSpan {
                        range: line_start..line_end,
                        color: Some(dim_color),
                        monospace: true,
                        ..Default::default()
                    });
                }
            } else {
                line_styles.push(LineLayoutStyle {
                    left_indent: px(SPACE_2),
                    decoration: Some(LineBlockDecoration::CodeFence {
                        open: false,
                        close: false,
                        inside: true,
                    }),
                    ..Default::default()
                });
                if line_start < line_end {
                    spans.push(InlineTextSpan {
                        range: line_start..line_end,
                        monospace: true,
                        ..Default::default()
                    });
                }
            }
            line_start = line_end + '\n'.len_utf8();
            continue;
        }

        if let Some(fence) = parse_opening_fence(raw_line) {
            active_fence = Some(fence);
            line_styles.push(LineLayoutStyle {
                left_indent: px(SPACE_2),
                decoration: Some(LineBlockDecoration::CodeFence {
                    open: true,
                    close: false,
                    inside: false,
                }),
                ..Default::default()
            });
            if line_start < line_end {
                spans.push(InlineTextSpan {
                    range: line_start..line_end,
                    color: Some(dim_color),
                    monospace: true,
                    ..Default::default()
                });
            }
        } else if is_horizontal_rule(raw_line) {
            line_styles.push(LineLayoutStyle {
                decoration: Some(LineBlockDecoration::HorizontalRule),
                ..Default::default()
            });
            if line_start < line_end {
                spans.push(InlineTextSpan {
                    range: line_start..line_end,
                    color: Some(dim_color),
                    ..Default::default()
                });
            }
        } else if let Some((level, prefix_end)) = parse_atx_heading(raw_line) {
            let (fs_scale, lh_scale) = match level {
                1 => (1.35_f32, 1.30_f32),
                2 => (1.22_f32, 1.20_f32),
                3 => (1.12_f32, 1.12_f32),
                _ => (1.05_f32, 1.06_f32),
            };
            line_styles.push(LineLayoutStyle {
                font_size: Some(px(f32::from(base_font_size) * fs_scale)),
                line_height: Some(px(f32::from(base_line_height) * lh_scale)),
                ..Default::default()
            });
            spans.push(InlineTextSpan {
                range: line_start..line_start + prefix_end,
                color: Some(dim_color),
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            });
            let body_start = line_start + prefix_end;
            if body_start < line_end {
                spans.push(InlineTextSpan {
                    range: body_start..line_end,
                    font_weight: Some(FontWeight::BOLD),
                    ..Default::default()
                });
                scan_inline(
                    text,
                    body_start..line_end,
                    palette,
                    excluded,
                    &mut spans,
                    &mut inline_code_ranges,
                );
            }
        } else if let Some(prefix_end) = parse_blockquote_prefix(raw_line) {
            line_styles.push(LineLayoutStyle {
                left_indent: px(SPACE_3),
                decoration: Some(LineBlockDecoration::Blockquote),
                ..Default::default()
            });
            spans.push(InlineTextSpan {
                range: line_start..line_start + prefix_end,
                color: Some(dim_color),
                ..Default::default()
            });
            let body_start = line_start + prefix_end;
            if body_start < line_end {
                spans.push(InlineTextSpan {
                    range: body_start..line_end,
                    color: Some(secondary_color),
                    ..Default::default()
                });
                scan_inline(
                    text,
                    body_start..line_end,
                    palette,
                    excluded,
                    &mut spans,
                    &mut inline_code_ranges,
                );
            }
        } else if let Some(list) = parse_list_line(raw_line) {
            let level = (list.indent_len / 2).min(6);
            let left_indent = px(SPACE_1 + (level as f32) * SPACE_3);
            let hanging_indent = match list.marker {
                ListMarker::Unordered(_) => px(14.0),
                ListMarker::Ordered { number, .. } => {
                    let digits = number.to_string().len();
                    px(14.0 + (digits.saturating_sub(1) as f32) * 7.0)
                }
            };
            line_styles.push(LineLayoutStyle {
                left_indent,
                hanging_indent,
                ..Default::default()
            });
            let marker_start = line_start + list.indent_len;
            let marker_end = line_start + list.marker_end;
            let marker_weight = match list.marker {
                ListMarker::Unordered(_) => FontWeight::BOLD,
                ListMarker::Ordered { .. } => FontWeight::SEMIBOLD,
            };
            spans.push(InlineTextSpan {
                range: marker_start..marker_end,
                color: Some(accent_color),
                font_weight: Some(marker_weight),
                ..Default::default()
            });
            if marker_end < line_end {
                scan_inline(
                    text,
                    marker_end..line_end,
                    palette,
                    excluded,
                    &mut spans,
                    &mut inline_code_ranges,
                );
            }
        } else {
            line_styles.push(LineLayoutStyle::default());
            if line_start < line_end {
                scan_inline(
                    text,
                    line_start..line_end,
                    palette,
                    excluded,
                    &mut spans,
                    &mut inline_code_ranges,
                );
            }
        }

        line_start = line_end + '\n'.len_utf8();
    }

    if !excluded.is_empty() {
        spans = subtract_excluded_spans(spans, excluded);
        inline_code_ranges = subtract_excluded_ranges(inline_code_ranges, excluded);
    }

    MarkdownAnalysis {
        spans,
        line_styles,
        inline_code_ranges,
    }
}

fn leading_spaces_up_to_three(line: &str) -> Option<usize> {
    let count = line.bytes().take_while(|&b| b == b' ').count();
    (count <= 3).then_some(count)
}

fn parse_opening_fence(line: &str) -> Option<(char, usize)> {
    let indent = leading_spaces_up_to_three(line)?;
    let rest = &line[indent..];
    let first = rest.as_bytes().first().copied()?;
    if !matches!(first, b'`' | b'~') {
        return None;
    }
    let len = rest.bytes().take_while(|&b| b == first).count();
    if len < 3 {
        return None;
    }
    let info = &rest[len..];
    if first == b'`' && info.contains('`') {
        return None;
    }
    Some((first as char, len))
}

fn is_closing_fence(line: &str, fence_ch: char, min_len: usize) -> bool {
    let Some(indent) = leading_spaces_up_to_three(line) else {
        return false;
    };
    let rest = &line[indent..];
    let fence_byte = fence_ch as u8;
    let len = rest.bytes().take_while(|&b| b == fence_byte).count();
    len >= min_len && rest[len..].trim().is_empty()
}

fn is_horizontal_rule(line: &str) -> bool {
    let Some(indent) = leading_spaces_up_to_three(line) else {
        return false;
    };
    let rest = &line[indent..];
    let mut marker: Option<u8> = None;
    let mut count = 0usize;
    for b in rest.bytes() {
        if b == b' ' || b == b'\t' {
            continue;
        }
        if matches!(b, b'-' | b'*' | b'_') {
            if let Some(m) = marker {
                if m != b {
                    return false;
                }
            } else {
                marker = Some(b);
            }
            count += 1;
        } else {
            return false;
        }
    }
    count >= 3
}

fn parse_atx_heading(line: &str) -> Option<(usize, usize)> {
    let indent = leading_spaces_up_to_three(line)?;
    let rest = &line[indent..];
    let hashes = rest.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && rest.as_bytes().get(hashes) == Some(&b' ') {
        Some((hashes, indent + hashes + 1))
    } else {
        None
    }
}

fn parse_blockquote_prefix(line: &str) -> Option<usize> {
    let indent = leading_spaces_up_to_three(line)?;
    let bytes = line.as_bytes();
    if bytes.get(indent) != Some(&b'>') {
        return None;
    }
    let mut pos = indent;
    while pos < bytes.len() && bytes[pos] == b'>' {
        pos += 1;
        if bytes.get(pos) == Some(&b' ') {
            pos += 1;
        }
    }
    Some(pos)
}

fn is_excluded(pos: usize, excluded: &[Range<usize>]) -> bool {
    excluded.iter().any(|r| pos >= r.start && pos < r.end)
}

fn next_excluded_end(pos: usize, excluded: &[Range<usize>]) -> Option<usize> {
    excluded
        .iter()
        .find(|r| pos >= r.start && pos < r.end)
        .map(|r| r.end)
}

fn is_word_boundary_before(text: &str, pos: usize) -> bool {
    text[..pos]
        .chars()
        .next_back()
        .is_none_or(|ch| !ch.is_alphanumeric())
}

fn is_word_boundary_after(text: &str, pos: usize) -> bool {
    text[pos..]
        .chars()
        .next()
        .is_none_or(|ch| !ch.is_alphanumeric())
}

fn scan_inline(
    text: &str,
    range: Range<usize>,
    palette: &Palette,
    excluded: &[Range<usize>],
    spans: &mut Vec<InlineTextSpan>,
    inline_code_ranges: &mut Vec<Range<usize>>,
) {
    let dim_color: Hsla = palette.text.tertiary.into();
    let end = range.end;
    let bytes = text.as_bytes();
    let mut i = range.start;

    while i < end {
        if let Some(skip_to) = next_excluded_end(i, excluded) {
            i = skip_to.min(end);
            continue;
        }

        // Backslash escape for ASCII punctuation.
        if bytes[i] == b'\\'
            && i + 1 < end
            && bytes[i + 1].is_ascii_punctuation()
            && !is_excluded(i + 1, excluded)
        {
            i += 2;
            continue;
        }

        // Inline code: `...`
        if bytes[i] == b'`'
            && let Some(close) = find_closing_delimiter(text, i + 1, end, "`", false, excluded)
            && close > i + 1
        {
            spans.push(InlineTextSpan {
                range: i..i + 1,
                color: Some(dim_color),
                monospace: true,
                ..Default::default()
            });
            spans.push(InlineTextSpan {
                range: i + 1..close,
                monospace: true,
                ..Default::default()
            });
            spans.push(InlineTextSpan {
                range: close..close + 1,
                color: Some(dim_color),
                monospace: true,
                ..Default::default()
            });
            inline_code_ranges.push(i..close + 1);
            i = close + 1;
            continue;
        }

        // Strikethrough: ~~...~~
        if text[i..end].starts_with("~~")
            && let Some(close) = find_closing_delimiter(text, i + 2, end, "~~", false, excluded)
        {
            let inner = &text[i + 2..close];
            if !inner.is_empty()
                && !inner.starts_with(char::is_whitespace)
                && !inner.ends_with(char::is_whitespace)
            {
                spans.push(InlineTextSpan {
                    range: i..i + 2,
                    color: Some(dim_color),
                    ..Default::default()
                });
                spans.push(InlineTextSpan {
                    range: i + 2..close,
                    color: Some(dim_color),
                    strikethrough: Some(StrikethroughStyle {
                        thickness: px(1.0),
                        color: Some(dim_color),
                    }),
                    ..Default::default()
                });
                spans.push(InlineTextSpan {
                    range: close..close + 2,
                    color: Some(dim_color),
                    ..Default::default()
                });
                scan_inline(
                    text,
                    i + 2..close,
                    palette,
                    excluded,
                    spans,
                    inline_code_ranges,
                );
                i = close + 2;
                continue;
            }
        }

        // Bold + Italic: ***...***
        if text[i..end].starts_with("***")
            && let Some(close) = find_closing_delimiter(text, i + 3, end, "***", false, excluded)
        {
            let inner = &text[i + 3..close];
            if !inner.is_empty()
                && !inner.starts_with(char::is_whitespace)
                && !inner.ends_with(char::is_whitespace)
            {
                spans.push(InlineTextSpan {
                    range: i..i + 3,
                    color: Some(dim_color),
                    ..Default::default()
                });
                spans.push(InlineTextSpan {
                    range: i + 3..close,
                    font_weight: Some(FontWeight::BOLD),
                    font_style: Some(FontStyle::Italic),
                    ..Default::default()
                });
                spans.push(InlineTextSpan {
                    range: close..close + 3,
                    color: Some(dim_color),
                    ..Default::default()
                });
                scan_inline(
                    text,
                    i + 3..close,
                    palette,
                    excluded,
                    spans,
                    inline_code_ranges,
                );
                i = close + 3;
                continue;
            }
        }

        // Bold: **...** or __...__
        if text[i..end].starts_with("**") || text[i..end].starts_with("__") {
            let delim = &text[i..i + 2];
            let check_word = delim == "__";
            if (!check_word || is_word_boundary_before(text, i))
                && let Some(close) =
                    find_closing_delimiter(text, i + 2, end, delim, check_word, excluded)
            {
                let inner = &text[i + 2..close];
                if !inner.is_empty()
                    && !inner.starts_with(char::is_whitespace)
                    && !inner.ends_with(char::is_whitespace)
                {
                    spans.push(InlineTextSpan {
                        range: i..i + 2,
                        color: Some(dim_color),
                        ..Default::default()
                    });
                    spans.push(InlineTextSpan {
                        range: i + 2..close,
                        font_weight: Some(FontWeight::BOLD),
                        ..Default::default()
                    });
                    spans.push(InlineTextSpan {
                        range: close..close + 2,
                        color: Some(dim_color),
                        ..Default::default()
                    });
                    scan_inline(
                        text,
                        i + 2..close,
                        palette,
                        excluded,
                        spans,
                        inline_code_ranges,
                    );
                    i = close + 2;
                    continue;
                }
            }
        }

        // Italic: *...* or _..._
        if bytes[i] == b'*' || bytes[i] == b'_' {
            let delim = &text[i..i + 1];
            let check_word = delim == "_";
            if (!check_word || is_word_boundary_before(text, i))
                && let Some(close) =
                    find_closing_delimiter(text, i + 1, end, delim, check_word, excluded)
            {
                let inner = &text[i + 1..close];
                if !inner.is_empty()
                    && !inner.starts_with(char::is_whitespace)
                    && !inner.ends_with(char::is_whitespace)
                {
                    spans.push(InlineTextSpan {
                        range: i..i + 1,
                        color: Some(dim_color),
                        ..Default::default()
                    });
                    spans.push(InlineTextSpan {
                        range: i + 1..close,
                        font_style: Some(FontStyle::Italic),
                        ..Default::default()
                    });
                    spans.push(InlineTextSpan {
                        range: close..close + 1,
                        color: Some(dim_color),
                        ..Default::default()
                    });
                    scan_inline(
                        text,
                        i + 1..close,
                        palette,
                        excluded,
                        spans,
                        inline_code_ranges,
                    );
                    i = close + 1;
                    continue;
                }
            }
        }

        i += text[i..end].chars().next().map_or(1, char::len_utf8);
    }
}

fn find_closing_delimiter(
    text: &str,
    from: usize,
    end: usize,
    delim: &str,
    check_word_after: bool,
    excluded: &[Range<usize>],
) -> Option<usize> {
    let mut pos = from;
    let bytes = text.as_bytes();
    while pos + delim.len() <= end {
        if let Some(skip_to) = next_excluded_end(pos, excluded) {
            pos = skip_to.min(end);
            continue;
        }
        if delim != "`"
            && bytes[pos] == b'\\'
            && pos + 1 < end
            && bytes[pos + 1].is_ascii_punctuation()
        {
            pos += 2;
            continue;
        }
        if text[pos..end].starts_with(delim) {
            let after = pos + delim.len();
            // Avoid matching inside a longer run of the same single-char delimiter (e.g. `**` when looking for `*`).
            if delim.len() == 1
                && (delim == "*" || delim == "_")
                && bytes.get(after) == Some(&delim.as_bytes()[0])
            {
                pos += 2;
                continue;
            }
            if !check_word_after || is_word_boundary_after(text, after) {
                return Some(pos);
            }
        }
        pos += text[pos..end].chars().next().map_or(1, char::len_utf8);
    }
    None
}

fn subtract_excluded_ranges(
    ranges: Vec<Range<usize>>,
    excluded: &[Range<usize>],
) -> Vec<Range<usize>> {
    let mut out = Vec::with_capacity(ranges.len());
    for range in ranges {
        let mut pieces = vec![range];
        for excl in excluded {
            let mut next = Vec::with_capacity(pieces.len());
            for piece in pieces {
                if excl.end <= piece.start || excl.start >= piece.end {
                    next.push(piece);
                } else {
                    if piece.start < excl.start {
                        next.push(piece.start..excl.start);
                    }
                    if excl.end < piece.end {
                        next.push(excl.end..piece.end);
                    }
                }
            }
            pieces = next;
        }
        out.extend(pieces.into_iter().filter(|r| r.start < r.end));
    }
    out
}

fn subtract_excluded_spans(
    spans: Vec<InlineTextSpan>,
    excluded: &[Range<usize>],
) -> Vec<InlineTextSpan> {
    let mut out = Vec::with_capacity(spans.len());
    for span in spans {
        let pieces = subtract_excluded_ranges(vec![span.range.clone()], excluded);
        for piece in pieces {
            let mut cloned = span.clone();
            cloned.range = piece;
            out.push(cloned);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn analyze(text: &str, excluded: &[Range<usize>]) -> MarkdownAnalysis {
        analyze_markdown(text, px(14.0), px(20.0), &Palette::DARK, excluded)
    }

    #[test]
    fn headings_scale_font_and_dim_hash_prefix() {
        let text = "# Title\n## Subtitle\n### Deep\n#### Level 4";
        let res = analyze(text, &[]);
        assert_eq!(res.line_styles.len(), 4);
        assert!(
            f32::from(res.line_styles[0].font_size.unwrap())
                > f32::from(res.line_styles[1].font_size.unwrap())
        );
        assert!(
            f32::from(res.line_styles[1].font_size.unwrap())
                > f32::from(res.line_styles[2].font_size.unwrap())
        );
        assert!(
            f32::from(res.line_styles[2].font_size.unwrap())
                > f32::from(res.line_styles[3].font_size.unwrap())
        );
        assert!(
            f32::from(res.line_styles[0].line_height.unwrap()) > 20.0,
            "heading line height scales above base line height"
        );
        // `# ` prefix is dimmed; `Title` is bold.
        let dim: Hsla = Palette::DARK.text.tertiary.into();
        assert!(
            res.spans
                .iter()
                .any(|s| s.range == (0..2) && s.color == Some(dim))
        );
        assert!(
            res.spans
                .iter()
                .any(|s| s.range == (2..7) && s.font_weight == Some(FontWeight::BOLD))
        );
    }

    #[test]
    fn nested_unordered_and_ordered_lists_compute_indents_and_accent_markers() {
        let text = "- top\n  * nested\n    + deeper\n1. first\n  12) second";
        let res = analyze(text, &[]);
        assert_eq!(res.line_styles.len(), 5);
        assert!(
            f32::from(res.line_styles[0].left_indent) < f32::from(res.line_styles[1].left_indent)
        );
        assert!(
            f32::from(res.line_styles[1].left_indent) < f32::from(res.line_styles[2].left_indent)
        );
        assert!(f32::from(res.line_styles[0].hanging_indent) > 0.0);
        assert!(
            f32::from(res.line_styles[4].hanging_indent)
                > f32::from(res.line_styles[3].hanging_indent),
            "two-digit ordered marker reserves wider hanging indent"
        );
        let accent: Hsla = Palette::DARK.accent.fg.into();
        let accent_count = res.spans.iter().filter(|s| s.color == Some(accent)).count();
        assert_eq!(
            accent_count, 5,
            "all five list markers receive accent color"
        );
    }

    #[test]
    fn fenced_code_blocks_mark_open_inside_close_and_skip_inline_markdown() {
        let text = "```rust\nlet **not_bold** = `x`;\n```\n~~~sh\necho hi\n~~~";
        let res = analyze(text, &[]);
        assert_eq!(res.line_styles.len(), 6);
        assert_eq!(
            res.line_styles[0].decoration,
            Some(LineBlockDecoration::CodeFence {
                open: true,
                close: false,
                inside: false,
            })
        );
        assert_eq!(
            res.line_styles[1].decoration,
            Some(LineBlockDecoration::CodeFence {
                open: false,
                close: false,
                inside: true,
            })
        );
        assert_eq!(
            res.line_styles[2].decoration,
            Some(LineBlockDecoration::CodeFence {
                open: false,
                close: true,
                inside: false,
            })
        );
        assert_eq!(
            res.line_styles[3].decoration,
            Some(LineBlockDecoration::CodeFence {
                open: true,
                close: false,
                inside: false,
            })
        );
        assert!(
            res.inline_code_ranges.is_empty(),
            "backticks inside fenced code blocks are not treated as inline code pills"
        );
        assert!(
            res.spans.iter().all(|s| s.font_weight.is_none()),
            "** inside fenced code blocks is not bolded"
        );
        assert!(res.spans.iter().all(|s| s.monospace));
    }

    #[test]
    fn inline_code_bold_italic_strikethrough_and_intraword_underscores() {
        let text = "Use `cmd` with **bold**, *ital*, _under_, ~~old~~ and snake_case_var";
        let res = analyze(text, &[]);

        let cmd_start = text.find("`cmd`").unwrap();
        assert_eq!(res.inline_code_ranges, vec![cmd_start..cmd_start + 5]);

        let bold_start = text.find("bold").unwrap();
        assert!(
            res.spans
                .iter()
                .any(|s| s.range == (bold_start..bold_start + 4)
                    && s.font_weight == Some(FontWeight::BOLD))
        );

        let ital_start = text.find("ital").unwrap();
        assert!(
            res.spans
                .iter()
                .any(|s| s.range == (ital_start..ital_start + 4)
                    && s.font_style == Some(FontStyle::Italic))
        );

        let under_start = text.find("under").unwrap();
        assert!(
            res.spans
                .iter()
                .any(|s| s.range == (under_start..under_start + 5)
                    && s.font_style == Some(FontStyle::Italic))
        );

        let old_start = text.find("~~old~~").unwrap() + 2;
        assert!(
            res.spans
                .iter()
                .any(|s| s.range == (old_start..old_start + 3) && s.strikethrough.is_some())
        );

        let snake_start = text.find("snake_case_var").unwrap();
        let snake_end = snake_start + "snake_case_var".len();
        assert!(
            !res.spans
                .iter()
                .any(|s| s.range.start < snake_end && s.range.end > snake_start),
            "intraword underscores must not trigger italic formatting"
        );
    }

    #[test]
    fn blockquote_and_horizontal_rule_decorations_are_detected() {
        let text = "> quoted *text*\n---";
        let res = analyze(text, &[]);
        assert_eq!(
            res.line_styles[0].decoration,
            Some(LineBlockDecoration::Blockquote)
        );
        assert!(f32::from(res.line_styles[0].left_indent) > 0.0);
        assert_eq!(
            res.line_styles[1].decoration,
            Some(LineBlockDecoration::HorizontalRule)
        );
    }

    #[test]
    fn excluded_mention_and_ime_ranges_take_precedence_over_markdown() {
        let text = "**ask @file:src/my_file_name.rs now**";
        let mention_start = text.find("@file:src/my_file_name.rs").unwrap();
        let mention_end = mention_start + "@file:src/my_file_name.rs".len();
        let mention_range = mention_start..mention_end;
        let res = analyze(text, std::slice::from_ref(&mention_range));

        assert!(
            res.spans
                .iter()
                .all(|s| s.range.end <= mention_start || s.range.start >= mention_end),
            "no Markdown span may overlap an atomic mention or IME range"
        );
        // Surrounding bold text before and after the mention still receives bold styling.
        assert!(
            res.spans
                .iter()
                .any(|s| s.range == (2..mention_start) && s.font_weight == Some(FontWeight::BOLD))
        );
        assert!(
            res.spans
                .iter()
                .any(|s| s.range == (mention_end..text.len() - 2)
                    && s.font_weight == Some(FontWeight::BOLD))
        );
    }
}
