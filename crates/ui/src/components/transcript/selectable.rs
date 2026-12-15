//! Shared selectable rich-text message body, floating selection pill (`Quote`, `Side question`),
//! Copy/Reply icon buttons, and quote/side-question composer banners used by both Bot Teams
//! Conference Room and Workspaces session transcripts.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, App, AvailableSpace, Bounds, ClipboardItem, Context, CursorStyle,
    DispatchPhase, Element, ElementId, Entity, FocusHandle, Focusable, Font, FontStyle, FontWeight,
    GlobalElementId, Hsla, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PaintQuad, Pixels, Point, Render, ShapedLine, SharedString, Size, Style,
    TextAlign, TextRun, UnderlineStyle, WeakEntity, Window, anchored, canvas, deferred, div, fill,
    font, point, px, size,
};

use crate::components::badge::{Badge, BadgeTone};
use crate::components::button::{Button, ButtonSize, ButtonVariant};
use crate::components::icon_button::{IconButton, IconButtonVariant};
use crate::components::popover::OverlayLayer;
use crate::components::segmented_control::{
    Segment, SegmentedControl, SegmentedSize, SegmentedStyle,
};
use crate::components::text_editing::layout::{
    InlinePillSpec, InlinePillTarget, inline_mention_pill,
};
use crate::components::text_editing::{TextBuffer, normalize_line_breaks};
use crate::components::tooltip::TooltipTrigger;
use crate::icon::IconName;
use crate::style::Surface;
use crate::text_preferences::{interface_family, monospace_family};
use crate::theme::{ActiveTheme, TextStyled};
use crate::tokens::{
    Color, FontFamily, Palette, RADIUS_FULL, RADIUS_MD, SPACE_1, SPACE_2, SPACE_3, SPACE_4,
    TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION, TYPE_MONO, TYPE_TITLE_SM, TextStyleToken,
};

/// Bubble color tone determining text, link, code, and quote contrast colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageBubbleTone {
    Person,
    Bot,
}

/// Palette-derived colors used while shaping and painting a [`SelectableMessage`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BubbleColors {
    pub text: Color,
    pub bold_text: Color,
    pub muted: Color,
    pub link: Color,
    pub inline_code_bg: Color,
    pub code_block_bg: Color,
    pub code_block_border: Color,
    pub table_header_bg: Color,
    pub table_alt_bg: Color,
    pub table_border: Color,
    pub quote_bar: Color,
    pub rule: Color,
    pub selection_bg: Color,
}

/// Resolves contrast-safe colors for `tone` from `p`.
pub fn bubble_colors(tone: MessageBubbleTone, p: &Palette) -> BubbleColors {
    match tone {
        MessageBubbleTone::Person => {
            let on = p.accent.on;
            BubbleColors {
                text: on,
                bold_text: on,
                muted: Color { a: 0.88, ..on },
                link: on,
                inline_code_bg: Color::rgba8(0, 0, 0, 0.22),
                code_block_bg: Color::rgba8(0, 0, 0, 0.24),
                code_block_border: Color::rgba8(255, 255, 255, 0.22),
                table_header_bg: Color::rgba8(0, 0, 0, 0.22),
                table_alt_bg: Color::rgba8(0, 0, 0, 0.10),
                table_border: Color::rgba8(255, 255, 255, 0.22),
                quote_bar: on,
                rule: Color::rgba8(255, 255, 255, 0.26),
                selection_bg: Color::rgba8(255, 255, 255, 0.28),
            }
        }
        MessageBubbleTone::Bot => BubbleColors {
            text: p.text.primary,
            bold_text: if p.surface.canvas.luminance() < 0.5 {
                Color::rgba8(255, 255, 255, 1.0)
            } else {
                Color::rgba8(10, 10, 14, 1.0)
            },
            muted: p.text.secondary,
            link: p.accent.fg,
            inline_code_bg: p.fill.selected_raised,
            code_block_bg: p.surface.sunken,
            code_block_border: p.border.subtle,
            table_header_bg: p.surface.sunken,
            table_alt_bg: Color {
                a: 0.45,
                ..p.surface.sunken
            },
            table_border: p.border.subtle,
            quote_bar: p.border.strong,
            rule: p.border.subtle,
            selection_bg: p.selection.bg,
        },
    }
}

/// Inline text styling attributes for parsed Markdown runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MdStyle {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub link: Option<String>,
}

/// One inline element inside a parsed block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MdInline {
    Text {
        range: Range<usize>,
        text: String,
        style: MdStyle,
    },
    Mention {
        range: Range<usize>,
        raw: String,
        pill_index: usize,
    },
}

/// One item in a Markdown bullet or numbered list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MdListItem {
    pub number: Option<u32>,
    pub blocks: Vec<MdBlock>,
}

/// Column alignment in a GFM Markdown table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableAlign {
    Left,
    Center,
    Right,
}

/// Parsed GFM Markdown table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MdTable {
    pub alignments: Vec<TableAlign>,
    pub headers: Vec<Vec<MdInline>>,
    pub rows: Vec<Vec<Vec<MdInline>>>,
}

/// Block-level AST node for selectable rich messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MdBlock {
    Heading {
        level: u8,
        inlines: Vec<MdInline>,
    },
    Paragraph {
        inlines: Vec<MdInline>,
    },
    Code {
        language: Option<String>,
        range: Range<usize>,
        text: String,
    },
    List {
        ordered: bool,
        items: Vec<MdListItem>,
    },
    Quote {
        blocks: Vec<MdBlock>,
    },
    Table(MdTable),
    Rule,
}

/// Parsed message document together with inline pills and contiguous copyable plain text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedMarkdown {
    pub blocks: Vec<MdBlock>,
    pub pills: Vec<InlinePillSpec>,
    pub plain_text: String,
}

/// Parses inline pill tokens from plain text slices outside code spans.
pub trait PillParser {
    type Item;

    /// Finds non-overlapping inline pill tokens in `text`, ordered by `range.start`.
    fn find_pills(&self, text: &str) -> Vec<(Range<usize>, Self::Item)>;

    /// Builds an [`InlinePillSpec`] for one matched token placed at `plain_text[range]` with `pill_index`.
    fn build_pill(
        &self,
        item: Self::Item,
        range: Range<usize>,
        pill_index: usize,
    ) -> InlinePillSpec;
}

/// A no-op [`PillParser`] for messages without inline pills.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoPills;

impl PillParser for NoPills {
    type Item = ();

    fn find_pills(&self, _text: &str) -> Vec<(Range<usize>, Self::Item)> {
        Vec::new()
    }

    fn build_pill(
        &self,
        _item: Self::Item,
        _range: Range<usize>,
        _pill_index: usize,
    ) -> InlinePillSpec {
        unreachable!("NoPills never returns tokens")
    }
}

/// How a [`SelectableMessage`] interprets its source text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseMode {
    /// Full GFM Markdown + inline pills.
    Markdown,
    /// Verbatim plain text (preserving `*`, `_`, `#`, etc.) + inline pills.
    PlainWithPills,
}

/// Parses Markdown together with inline pills from `parser`, producing structured blocks,
/// monotonically numbered `InlinePillSpec` items, and a contiguous copyable `plain_text`.
pub fn parse_markdown<P: PillParser>(text: &str, parser: &P) -> ParsedMarkdown {
    let normalized = normalize_line_breaks(text);
    let raw_lines: Vec<&str> = normalized.split('\n').collect();
    let mut ctx = MdParseCtx {
        parser,
        pills: Vec::new(),
        plain: String::new(),
    };
    let blocks = parse_md_blocks(&raw_lines, &mut ctx, false);
    ParsedMarkdown {
        blocks,
        pills: ctx.pills,
        plain_text: ctx.plain,
    }
}

const CODE_HEADER_HEIGHT: f32 = 34.0;
const CODE_COPY_FEEDBACK_MS: u64 = 1500;

/// Metadata for one top-level fenced code block in a [`ParsedMarkdown`] document.
#[derive(Clone, Debug, PartialEq, Eq)]
struct OuterCodeBlockMeta {
    index: usize,
    language: Option<String>,
    raw_text: String,
    supports_preview: bool,
}

/// Returns whether a fenced code block with `language` supports toggling between Raw and Markdown Preview.
pub(super) fn code_block_supports_preview(language: Option<&str>) -> bool {
    let Some(lang) = language.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let primary = lang.split_whitespace().next().unwrap_or(lang);
    matches!(
        primary.to_ascii_lowercase().as_str(),
        "md" | "markdown" | "mdx" | "txt" | "text" | "plain" | "plaintext" | "prompt"
    )
}

fn collect_outer_code_blocks(blocks: &[MdBlock]) -> Vec<OuterCodeBlockMeta> {
    fn walk(blocks: &[MdBlock], out: &mut Vec<OuterCodeBlockMeta>) {
        for block in blocks {
            match block {
                MdBlock::Code { language, text, .. } => {
                    out.push(OuterCodeBlockMeta {
                        index: out.len(),
                        language: language.clone(),
                        raw_text: text.clone(),
                        supports_preview: code_block_supports_preview(language.as_deref()),
                    });
                }
                MdBlock::Quote { blocks } => walk(blocks, out),
                MdBlock::List { items, .. } => {
                    for item in items {
                        walk(&item.blocks, out);
                    }
                }
                MdBlock::Heading { .. }
                | MdBlock::Paragraph { .. }
                | MdBlock::Table(_)
                | MdBlock::Rule => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(blocks, &mut out);
    out
}

fn shift_range_by(range: &Range<usize>, delta: usize) -> Range<usize> {
    (range.start + delta)..(range.end + delta)
}

fn shift_inlines(inlines: &[MdInline], delta: usize) -> Vec<MdInline> {
    inlines
        .iter()
        .map(|inline| match inline {
            MdInline::Text { range, text, style } => MdInline::Text {
                range: shift_range_by(range, delta),
                text: text.clone(),
                style: style.clone(),
            },
            MdInline::Mention {
                range,
                raw,
                pill_index,
            } => MdInline::Mention {
                range: shift_range_by(range, delta),
                raw: raw.clone(),
                pill_index: *pill_index,
            },
        })
        .collect()
}

fn shift_blocks(blocks: &[MdBlock], delta: usize) -> Vec<MdBlock> {
    blocks
        .iter()
        .map(|block| match block {
            MdBlock::Heading { level, inlines } => MdBlock::Heading {
                level: *level,
                inlines: shift_inlines(inlines, delta),
            },
            MdBlock::Paragraph { inlines } => MdBlock::Paragraph {
                inlines: shift_inlines(inlines, delta),
            },
            MdBlock::Code {
                language,
                range,
                text,
            } => MdBlock::Code {
                language: language.clone(),
                range: shift_range_by(range, delta),
                text: text.clone(),
            },
            MdBlock::List { ordered, items } => MdBlock::List {
                ordered: *ordered,
                items: items
                    .iter()
                    .map(|item| MdListItem {
                        number: item.number,
                        blocks: shift_blocks(&item.blocks, delta),
                    })
                    .collect(),
            },
            MdBlock::Quote { blocks } => MdBlock::Quote {
                blocks: shift_blocks(blocks, delta),
            },
            MdBlock::Table(table) => MdBlock::Table(MdTable {
                alignments: table.alignments.clone(),
                headers: table
                    .headers
                    .iter()
                    .map(|cell| shift_inlines(cell, delta))
                    .collect(),
                rows: table
                    .rows
                    .iter()
                    .map(|row| row.iter().map(|cell| shift_inlines(cell, delta)).collect())
                    .collect(),
            }),
            MdBlock::Rule => MdBlock::Rule,
        })
        .collect()
}

fn remap_offset(pos: usize, shifts: &[(usize, isize)], max_len: usize) -> usize {
    let mut delta = 0isize;
    for &(old_end, shift) in shifts {
        if old_end <= pos {
            delta += shift;
        }
    }
    pos.saturating_add_signed(delta).min(max_len)
}

fn remap_range(range: &Range<usize>, shifts: &[(usize, isize)], max_len: usize) -> Range<usize> {
    remap_offset(range.start, shifts, max_len)..remap_offset(range.end, shifts, max_len)
}

fn remap_inlines(inlines: &[MdInline], shifts: &[(usize, isize)], max_len: usize) -> Vec<MdInline> {
    inlines
        .iter()
        .map(|inline| match inline {
            MdInline::Text { range, text, style } => MdInline::Text {
                range: remap_range(range, shifts, max_len),
                text: text.clone(),
                style: style.clone(),
            },
            MdInline::Mention {
                range,
                raw,
                pill_index,
            } => MdInline::Mention {
                range: remap_range(range, shifts, max_len),
                raw: raw.clone(),
                pill_index: *pill_index,
            },
        })
        .collect()
}

fn remap_blocks(
    blocks: &[MdBlock],
    shifts: &[(usize, isize)],
    preview_ranges: &HashMap<usize, Range<usize>>,
    max_len: usize,
    next_code_idx: &mut usize,
) -> Vec<MdBlock> {
    blocks
        .iter()
        .map(|block| match block {
            MdBlock::Heading { level, inlines } => MdBlock::Heading {
                level: *level,
                inlines: remap_inlines(inlines, shifts, max_len),
            },
            MdBlock::Paragraph { inlines } => MdBlock::Paragraph {
                inlines: remap_inlines(inlines, shifts, max_len),
            },
            MdBlock::Code {
                language,
                range,
                text,
            } => {
                let idx = *next_code_idx;
                *next_code_idx += 1;
                let next_range = preview_ranges
                    .get(&idx)
                    .cloned()
                    .unwrap_or_else(|| remap_range(range, shifts, max_len));
                MdBlock::Code {
                    language: language.clone(),
                    range: next_range,
                    text: text.clone(),
                }
            }
            MdBlock::List { ordered, items } => MdBlock::List {
                ordered: *ordered,
                items: items
                    .iter()
                    .map(|item| MdListItem {
                        number: item.number,
                        blocks: remap_blocks(
                            &item.blocks,
                            shifts,
                            preview_ranges,
                            max_len,
                            next_code_idx,
                        ),
                    })
                    .collect(),
            },
            MdBlock::Quote { blocks } => MdBlock::Quote {
                blocks: remap_blocks(blocks, shifts, preview_ranges, max_len, next_code_idx),
            },
            MdBlock::Table(table) => MdBlock::Table(MdTable {
                alignments: table.alignments.clone(),
                headers: table
                    .headers
                    .iter()
                    .map(|cell| remap_inlines(cell, shifts, max_len))
                    .collect(),
                rows: table
                    .rows
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|cell| remap_inlines(cell, shifts, max_len))
                            .collect()
                    })
                    .collect(),
            }),
            MdBlock::Rule => MdBlock::Rule,
        })
        .collect()
}

/// Rebuilds `doc` when one or more outer code blocks are switched into Markdown preview mode,
/// updating `plain_text`, remapping block and pill ranges, and returning the parsed subtrees per
/// previewed code block index.
pub(super) fn rebuild_doc_for_previews(
    base: &ParsedMarkdown,
    preview_blocks: &HashSet<usize>,
) -> (ParsedMarkdown, HashMap<usize, Vec<MdBlock>>) {
    if preview_blocks.is_empty() {
        return (base.clone(), HashMap::new());
    }

    fn collect_ranges<'a>(blocks: &'a [MdBlock], out: &mut Vec<(usize, Range<usize>, &'a str)>) {
        for block in blocks {
            match block {
                MdBlock::Code { range, text, .. } => {
                    out.push((out.len(), range.clone(), text.as_str()));
                }
                MdBlock::Quote { blocks } => collect_ranges(blocks, out),
                MdBlock::List { items, .. } => {
                    for item in items {
                        collect_ranges(&item.blocks, out);
                    }
                }
                MdBlock::Heading { .. }
                | MdBlock::Paragraph { .. }
                | MdBlock::Table(_)
                | MdBlock::Rule => {}
            }
        }
    }

    let mut code_entries = Vec::new();
    collect_ranges(&base.blocks, &mut code_entries);

    let mut new_plain = String::new();
    let mut cursor = 0usize;
    let mut shifts = Vec::new();
    let mut preview_ranges = HashMap::new();
    let mut preview_trees = HashMap::new();

    for (idx, old_range, raw_text) in code_entries {
        if !preview_blocks.contains(&idx) {
            continue;
        }
        if old_range.start < cursor || old_range.end > base.plain_text.len() {
            continue;
        }
        new_plain.push_str(&base.plain_text[cursor..old_range.start]);
        let new_start = new_plain.len();
        let parsed = parse_markdown(raw_text, &NoPills);
        new_plain.push_str(&parsed.plain_text);
        let new_end = new_plain.len();

        let old_len = old_range.end - old_range.start;
        let new_len = new_end - new_start;
        let delta = new_len as isize - old_len as isize;
        shifts.push((old_range.end, delta));
        preview_ranges.insert(idx, new_start..new_end);
        preview_trees.insert(idx, shift_blocks(&parsed.blocks, new_start));
        cursor = old_range.end;
    }
    new_plain.push_str(&base.plain_text[cursor..]);

    let max_len = new_plain.len();
    let mut next_code_idx = 0usize;
    let blocks = remap_blocks(
        &base.blocks,
        &shifts,
        &preview_ranges,
        max_len,
        &mut next_code_idx,
    );
    let pills = base
        .pills
        .iter()
        .map(|pill| {
            let mut next = pill.clone();
            next.range = remap_range(&pill.range, &shifts, max_len);
            next
        })
        .collect();

    (
        ParsedMarkdown {
            blocks,
            pills,
            plain_text: new_plain,
        },
        preview_trees,
    )
}

/// Parses verbatim plain text together with inline pills from `parser`, keeping `plain_text`
/// identical to the line-break-normalized input for lossless copy.
pub fn parse_plain_with_pills<P: PillParser>(text: &str, parser: &P) -> ParsedMarkdown {
    let normalized = normalize_line_breaks(text);
    let mut ctx = MdParseCtx {
        parser,
        pills: Vec::new(),
        plain: String::new(),
    };
    let found = parser.find_pills(&normalized);
    let mut inlines = Vec::new();
    let mut pos = 0usize;
    for (range, item) in found {
        if range.start < pos
            || range.end > normalized.len()
            || !normalized.is_char_boundary(range.start)
            || !normalized.is_char_boundary(range.end)
        {
            continue;
        }
        if range.start > pos {
            inlines.push(ctx.push_text(&normalized[pos..range.start], MdStyle::default()));
        }
        let raw = &normalized[range.clone()];
        inlines.push(ctx.push_mention(raw, item));
        pos = range.end;
    }
    if pos < normalized.len() {
        inlines.push(ctx.push_text(&normalized[pos..], MdStyle::default()));
    }
    ParsedMarkdown {
        blocks: vec![MdBlock::Paragraph { inlines }],
        pills: ctx.pills,
        plain_text: ctx.plain,
    }
}

struct MdParseCtx<'a, P: PillParser> {
    parser: &'a P,
    pills: Vec<InlinePillSpec>,
    plain: String,
}

impl<P: PillParser> MdParseCtx<'_, P> {
    fn push_block_sep(&mut self, has_prev: bool) {
        if has_prev && !self.plain.is_empty() {
            self.plain.push_str("\n\n");
        }
    }

    fn push_text(&mut self, s: &str, style: MdStyle) -> MdInline {
        let start = self.plain.len();
        self.plain.push_str(s);
        let end = self.plain.len();
        MdInline::Text {
            range: start..end,
            text: s.to_owned(),
            style,
        }
    }

    fn push_mention(&mut self, raw: &str, item: P::Item) -> MdInline {
        let start = self.plain.len();
        self.plain.push_str(raw);
        let end = self.plain.len();
        let pill_index = self.pills.len();
        let spec = self.parser.build_pill(item, start..end, pill_index);
        self.pills.push(spec);
        MdInline::Mention {
            range: start..end,
            raw: raw.to_owned(),
            pill_index,
        }
    }
}

fn parse_md_blocks<P: PillParser>(
    lines: &[&str],
    ctx: &mut MdParseCtx<'_, P>,
    inside_item: bool,
) -> Vec<MdBlock> {
    let mut blocks = Vec::new();
    let mut i = 0usize;
    let mut has_prev = false;
    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty() {
            i += 1;
            continue;
        }
        ctx.push_block_sep(has_prev || inside_item && !blocks.is_empty());
        has_prev = true;

        if let Some((marker, open_len, language)) = md_fence_open(line) {
            let start = i + 1;
            i = start;
            while i < lines.len() && !md_fence_close(lines[i], marker, open_len) {
                i += 1;
            }
            let body = lines[start..i].join("\n");
            let byte_start = ctx.plain.len();
            ctx.plain.push_str(&body);
            let byte_end = ctx.plain.len();
            blocks.push(MdBlock::Code {
                language,
                range: byte_start..byte_end,
                text: body,
            });
            if i < lines.len() {
                i += 1;
            }
        } else if let Some((level, heading_text)) = md_heading(line) {
            let inlines = parse_md_inlines(heading_text, MdStyle::default(), ctx);
            blocks.push(MdBlock::Heading { level, inlines });
            i += 1;
        } else if md_is_rule(line) {
            blocks.push(MdBlock::Rule);
            i += 1;
        } else if md_is_quote(line) {
            let inner: Vec<&str> = lines[i..]
                .iter()
                .take_while(|l| md_is_quote(l))
                .map(|l| md_strip_quote(l))
                .collect();
            i += inner.len();
            let inner_blocks = parse_md_blocks(&inner, ctx, false);
            blocks.push(MdBlock::Quote {
                blocks: inner_blocks,
            });
        } else if let Some(first) = md_list_line(line) {
            let (block, next) = md_list_at(lines, i, first, ctx);
            blocks.push(block);
            i = next;
        } else if let Some((table_block, next)) = md_table_at(lines, i, ctx) {
            blocks.push(table_block);
            i = next;
        } else {
            let start = i;
            i += 1;
            while i < lines.len() && !lines[i].trim().is_empty() && !md_starts_block(lines, i) {
                i += 1;
            }
            let joined = lines[start..i].join("\n");
            let inlines = parse_md_inlines(&joined, MdStyle::default(), ctx);
            blocks.push(MdBlock::Paragraph { inlines });
        }
    }
    blocks
}

fn md_starts_block(lines: &[&str], index: usize) -> bool {
    let line = lines[index];
    md_fence_open(line).is_some()
        || md_heading(line).is_some()
        || md_is_rule(line)
        || md_is_quote(line)
        || md_list_line(line).is_some()
        || md_is_table_start(lines, index)
}

fn split_gfm_table_row(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return None;
    }
    let inner = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let inner = if let Some(stripped) = inner.strip_suffix('|')
        && !stripped.ends_with('\\')
    {
        stripped
    } else {
        inner
    };
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut chars = inner.chars().peekable();
    let mut backtick_run = 0usize;
    while let Some(ch) = chars.next() {
        if ch == '\\'
            && backtick_run == 0
            && let Some(&next) = chars.peek()
            && next == '|'
        {
            current.push('|');
            chars.next();
            continue;
        }
        if ch == '`' {
            let mut run = 1usize;
            while chars.peek() == Some(&'`') {
                chars.next();
                run += 1;
            }
            if backtick_run == 0 {
                backtick_run = run;
            } else if backtick_run == run {
                backtick_run = 0;
            }
            for _ in 0..run {
                current.push('`');
            }
            continue;
        }
        if ch == '|' && backtick_run == 0 {
            cells.push(current.trim().to_owned());
            current.clear();
            continue;
        }
        current.push(ch);
    }
    cells.push(current.trim().to_owned());
    (!cells.is_empty()).then_some(cells)
}

fn parse_gfm_separator_row(line: &str, expected_cols: usize) -> Option<Vec<TableAlign>> {
    if !line.contains('|') {
        return None;
    }
    let cells = split_gfm_table_row(line)?;
    if cells.len() != expected_cols {
        return None;
    }
    let mut alignments = Vec::with_capacity(cells.len());
    for cell in cells {
        let trimmed = cell.trim();
        if trimmed.is_empty() {
            return None;
        }
        let left_colon = trimmed.starts_with(':');
        let right_colon = trimmed.ends_with(':') && trimmed.len() > 1;
        let dashes = trimmed.strip_prefix(':').unwrap_or(trimmed);
        let dashes = dashes.strip_suffix(':').unwrap_or(dashes);
        if dashes.is_empty() || !dashes.chars().all(|ch| ch == '-') {
            return None;
        }
        let align = match (left_colon, right_colon) {
            (true, true) => TableAlign::Center,
            (false, true) => TableAlign::Right,
            _ => TableAlign::Left,
        };
        alignments.push(align);
    }
    Some(alignments)
}

fn md_is_table_start(lines: &[&str], index: usize) -> bool {
    let Some(next_line) = lines.get(index + 1).copied() else {
        return false;
    };
    let Some(headers) = split_gfm_table_row(lines[index]) else {
        return false;
    };
    parse_gfm_separator_row(next_line, headers.len()).is_some()
}

fn md_table_at<P: PillParser>(
    lines: &[&str],
    start: usize,
    ctx: &mut MdParseCtx<'_, P>,
) -> Option<(MdBlock, usize)> {
    let next_line = lines.get(start + 1).copied()?;
    let header_cells = split_gfm_table_row(lines[start])?;
    let alignments = parse_gfm_separator_row(next_line, header_cells.len())?;
    let cols = alignments.len();
    let mut headers = Vec::with_capacity(cols);
    for (col_idx, cell_text) in header_cells.iter().enumerate() {
        if col_idx > 0 {
            ctx.plain.push('\t');
        }
        headers.push(parse_md_inlines(cell_text, MdStyle::default(), ctx));
    }

    let mut rows = Vec::new();
    let mut i = start + 2;
    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty()
            || md_fence_open(line).is_some()
            || md_heading(line).is_some()
            || md_is_rule(line)
            || md_is_quote(line)
            || md_list_line(line).is_some()
            || !line.contains('|')
        {
            break;
        }
        let Some(mut raw_cells) = split_gfm_table_row(line) else {
            break;
        };
        raw_cells.truncate(cols);
        while raw_cells.len() < cols {
            raw_cells.push(String::new());
        }
        ctx.plain.push('\n');
        let mut row_cells = Vec::with_capacity(cols);
        for (col_idx, cell_text) in raw_cells.iter().enumerate() {
            if col_idx > 0 {
                ctx.plain.push('\t');
            }
            row_cells.push(parse_md_inlines(cell_text, MdStyle::default(), ctx));
        }
        rows.push(row_cells);
        i += 1;
    }

    Some((
        MdBlock::Table(MdTable {
            alignments,
            headers,
            rows,
        }),
        i,
    ))
}

fn md_fence_open(line: &str) -> Option<(char, usize, Option<String>)> {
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
    Some((marker, run, (!info.is_empty()).then(|| info.to_owned())))
}

fn md_fence_close(line: &str, marker: char, open_len: usize) -> bool {
    let trimmed = line.trim();
    trimmed.len() >= open_len && trimmed.chars().all(|c| c == marker)
}

fn md_heading(line: &str) -> Option<(u8, &str)> {
    let trimmed = line.trim_start();
    let level = trimmed.bytes().take_while(|b| *b == b'#').count();
    let rest = &trimmed[level..];
    if !(1..=6).contains(&level) || !(rest.is_empty() || rest.starts_with(' ')) {
        return None;
    }
    let body = rest.trim();
    let stripped = body.trim_end_matches('#');
    let text = if stripped.len() < body.len() && (stripped.is_empty() || stripped.ends_with(' ')) {
        stripped.trim_end()
    } else {
        body
    };
    Some((level as u8, text))
}

fn md_is_rule(line: &str) -> bool {
    let mut marks = line.chars().filter(|c| !c.is_whitespace());
    let Some(first) = marks.next() else {
        return false;
    };
    matches!(first, '-' | '*' | '_') && marks.clone().count() >= 2 && marks.all(|c| c == first)
}

fn md_is_quote(line: &str) -> bool {
    line.trim_start().starts_with('>')
}

fn md_strip_quote(line: &str) -> &str {
    let rest = line.trim_start().strip_prefix('>').unwrap_or(line);
    rest.strip_prefix(' ').unwrap_or(rest)
}

struct MdListMarker<'a> {
    indent: usize,
    ordered: bool,
    number: Option<u32>,
    content: &'a str,
    content_col: usize,
}

fn md_list_line(line: &str) -> Option<MdListMarker<'_>> {
    let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
    let rest = &line[indent..];
    let (marker_len, ordered, number) = match rest.chars().next()? {
        '-' | '*' | '+' => (1, false, None),
        _ => {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0
                || digits > 9
                || !matches!(rest.as_bytes().get(digits).copied(), Some(b'.' | b')'))
            {
                return None;
            }
            (digits + 1, true, rest[..digits].parse::<u32>().ok())
        }
    };
    let after = &rest[marker_len..];
    if !after.starts_with(' ') && !after.is_empty() {
        return None;
    }
    let content = after.trim_start();
    Some(MdListMarker {
        indent,
        ordered,
        number,
        content,
        content_col: indent + marker_len + (after.len() - content.len()),
    })
}

fn md_list_at<P: PillParser>(
    lines: &[&str],
    start: usize,
    first: MdListMarker<'_>,
    ctx: &mut MdParseCtx<'_, P>,
) -> (MdBlock, usize) {
    let (base, ordered) = (first.indent, first.ordered);
    let mut items = Vec::new();
    let mut marker = first;
    let mut i = start;
    loop {
        if !items.is_empty() {
            ctx.plain.push('\n');
        }
        let mut body = vec![marker.content];
        i += 1;
        while i < lines.len() {
            let line = lines[i];
            if line.trim().is_empty() {
                break;
            }
            let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
            if indent > base {
                let strip = indent.min(marker.content_col);
                body.push(&line[strip..]);
            } else {
                break;
            }
            i += 1;
        }
        let item_blocks = parse_md_blocks(&body, ctx, true);
        items.push(MdListItem {
            number: marker.number,
            blocks: item_blocks,
        });
        match lines.get(i).copied().and_then(md_list_line) {
            Some(next) if next.indent == base && next.ordered == ordered => marker = next,
            _ => return (MdBlock::List { ordered, items }, i),
        }
    }
}

fn parse_md_inlines<P: PillParser>(
    text: &str,
    base_style: MdStyle,
    ctx: &mut MdParseCtx<'_, P>,
) -> Vec<MdInline> {
    let mut mentions: Vec<(Range<usize>, Option<P::Item>)> = if base_style.code {
        Vec::new()
    } else {
        ctx.parser
            .find_pills(text)
            .into_iter()
            .map(|(range, item)| (range, Some(item)))
            .collect()
    };
    let mut out = Vec::new();
    parse_md_inlines_slice(
        text,
        0..text.len(),
        base_style,
        &mut mentions,
        ctx,
        &mut out,
    );
    out
}

fn range_overlaps_mention<T>(range: Range<usize>, mentions: &[(Range<usize>, T)]) -> bool {
    mentions
        .iter()
        .any(|(r, _)| range.start < r.end && range.end > r.start)
}

fn offset_inside_mention<T>(offset: usize, mentions: &[(Range<usize>, T)]) -> bool {
    mentions
        .iter()
        .any(|(r, _)| offset >= r.start && offset < r.end)
}

fn parse_md_inlines_slice<P: PillParser>(
    full: &str,
    slice_range: Range<usize>,
    style: MdStyle,
    mentions: &mut [(Range<usize>, Option<P::Item>)],
    ctx: &mut MdParseCtx<'_, P>,
    out: &mut Vec<MdInline>,
) {
    let mut pos = slice_range.start;
    let end = slice_range.end;
    let mut plain = String::new();

    let flush_plain = |plain: &mut String, ctx: &mut MdParseCtx<'_, P>, out: &mut Vec<MdInline>| {
        if !plain.is_empty() {
            let chunk = std::mem::take(plain);
            out.push(ctx.push_text(&chunk, style.clone()));
        }
    };

    while pos < end {
        if let Some(slot_idx) = mentions
            .iter()
            .position(|(r, item)| r.start == pos && r.end <= end && item.is_some())
        {
            flush_plain(&mut plain, ctx, out);
            let mention_range = mentions[slot_idx].0.clone();
            if let Some(item) = mentions[slot_idx].1.take() {
                let raw = &full[mention_range.clone()];
                out.push(ctx.push_mention(raw, item));
            }
            pos = mention_range.end;
            continue;
        }

        let rest = &full[pos..end];
        let Some(ch) = rest.chars().next() else {
            break;
        };

        if ch == '\\'
            && let Some(escaped) = rest[1..].chars().next().filter(char::is_ascii_punctuation)
        {
            plain.push(escaped);
            pos += 1 + escaped.len_utf8();
            continue;
        }

        if ch == '`' {
            let ticks = rest.chars().take_while(|c| *c == '`').count();
            if let Some(close_rel) = md_closing_ticks(&rest[ticks..], ticks) {
                let code_range = (pos + ticks)..(pos + ticks + close_rel);
                if !range_overlaps_mention(pos..(code_range.end + ticks), mentions) {
                    flush_plain(&mut plain, ctx, out);
                    let raw_code = &rest[ticks..ticks + close_rel];
                    let trimmed = if raw_code.len() >= 2
                        && raw_code.starts_with(' ')
                        && raw_code.ends_with(' ')
                        && !raw_code.trim().is_empty()
                    {
                        &raw_code[1..raw_code.len() - 1]
                    } else {
                        raw_code
                    };
                    out.push(ctx.push_text(
                        trimmed,
                        MdStyle {
                            code: true,
                            ..style.clone()
                        },
                    ));
                    pos += ticks + close_rel + ticks;
                    continue;
                }
            }
            plain.push_str(&rest[..ticks]);
            pos += ticks;
            continue;
        }

        if (ch == '[' || ch == '!')
            && let Some((label_range, url, consumed_len)) = md_link_at(full, pos, end)
            && !offset_inside_mention(pos, mentions)
        {
            flush_plain(&mut plain, ctx, out);
            let inner_style = if ch == '!' {
                style.clone()
            } else {
                MdStyle {
                    link: Some(url),
                    ..style.clone()
                }
            };
            parse_md_inlines_slice(full, label_range, inner_style, mentions, ctx, out);
            pos += consumed_len;
            continue;
        }

        if style.link.is_none()
            && (rest.starts_with("https://")
                || rest.starts_with("http://")
                || rest.starts_with("file:///"))
            && (pos == 0
                || full[..pos]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_whitespace() || matches!(c, '(' | '[' | '<')))
        {
            let url_len = bare_url_len(rest);
            let min_len = if rest.starts_with("file:///") {
                "file:///".len()
            } else {
                "https://".len()
            };
            if url_len > min_len {
                flush_plain(&mut plain, ctx, out);
                let url = &rest[..url_len];
                out.push(ctx.push_text(
                    url,
                    MdStyle {
                        link: Some(url.to_owned()),
                        ..style.clone()
                    },
                ));
                pos += url_len;
                continue;
            }
        }

        if (ch == '*' || ch == '_') && !offset_inside_mention(pos, mentions) {
            let run = rest.chars().take_while(|c| *c == ch).count();
            if run <= 2
                && let Some(close_rel) = md_emphasis_end(full, pos, end, ch, run, &plain, mentions)
            {
                flush_plain(&mut plain, ctx, out);
                let emphasis = if run == 2 {
                    MdStyle {
                        bold: true,
                        ..style.clone()
                    }
                } else {
                    MdStyle {
                        italic: true,
                        ..style.clone()
                    }
                };
                let inner_range = (pos + run)..(pos + close_rel);
                parse_md_inlines_slice(full, inner_range, emphasis, mentions, ctx, out);
                pos += close_rel + run;
                continue;
            }
            plain.push_str(&rest[..run]);
            pos += run;
            continue;
        }

        plain.push(ch);
        pos += ch.len_utf8();
    }

    flush_plain(&mut plain, ctx, out);
}

fn md_closing_ticks(body: &str, ticks: usize) -> Option<usize> {
    let mut idx = 0usize;
    while let Some(c) = body[idx..].chars().next() {
        if c == '`' {
            let run = body[idx..].chars().take_while(|x| *x == '`').count();
            if run == ticks {
                return Some(idx);
            }
            idx += run;
        } else {
            idx += c.len_utf8();
        }
    }
    None
}

fn md_link_at(full: &str, start: usize, end: usize) -> Option<(Range<usize>, String, usize)> {
    let slice = &full[start..end];
    let is_image = slice.starts_with('!');
    let prefix_len = usize::from(is_image);
    let after_bang = &slice[prefix_len..];
    let labelled = after_bang.strip_prefix('[')?;
    let close = labelled.find(']')?;
    let after_label = &labelled[close + 1..];
    let address = after_label.strip_prefix('(')?;
    let addr_end = address.find(')')?;
    let url = address[..addr_end].trim();
    if url.is_empty() {
        return None;
    }
    let label_start = start + prefix_len + 1;
    let label_end = label_start + close;
    let consumed = prefix_len + 1 + close + 1 + 1 + addr_end + 1;
    Some((label_start..label_end, url.to_owned(), consumed))
}

fn bare_url_len(rest: &str) -> usize {
    let raw_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let mut candidate = &rest[..raw_end];
    while let Some(last) = candidate.chars().next_back() {
        if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"')
            || (last == ')' && !candidate.contains('('))
            || (last == ']' && !candidate.contains('['))
        {
            candidate = &candidate[..candidate.len() - last.len_utf8()];
        } else {
            break;
        }
    }
    candidate.len()
}

fn md_emphasis_end<T>(
    full: &str,
    pos: usize,
    end: usize,
    delimiter: char,
    run: usize,
    before: &str,
    mentions: &[(Range<usize>, T)],
) -> Option<usize> {
    let rest = &full[pos..end];
    let opener_ok = delimiter == '*'
        || !before
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric);
    let body = &rest[run..];
    let first = body.chars().next()?;
    if !opener_ok || first.is_whitespace() {
        return None;
    }
    let mut idx = 0usize;
    while let Some(c) = body[idx..].chars().next() {
        if c == delimiter {
            let abs = pos + run + idx;
            let closing = body[idx..].chars().take_while(|x| *x == delimiter).count();
            if !offset_inside_mention(abs, mentions) {
                let after_space = body[..idx]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace);
                let followed_by_word = delimiter == '_'
                    && body[idx + closing..]
                        .chars()
                        .next()
                        .is_some_and(char::is_alphanumeric);
                if closing == run && !after_space && !followed_by_word {
                    return Some(run + idx);
                }
            }
            idx += closing;
        } else {
            idx += c.len_utf8();
        }
    }
    None
}

enum DocBox {
    RoundedPanel {
        top: Pixels,
        left: Pixels,
        width: Pixels,
        height: Pixels,
        bg: Hsla,
        border: Hsla,
        radius: Pixels,
    },
    FillRect {
        top: Pixels,
        left: Pixels,
        width: Pixels,
        height: Pixels,
        color: Hsla,
    },
    VerticalBar {
        top: Pixels,
        left: Pixels,
        width: Pixels,
        height: Pixels,
        color: Hsla,
    },
    Rule {
        top: Pixels,
        left: Pixels,
        width: Pixels,
        color: Hsla,
    },
    Label {
        x: Pixels,
        y: Pixels,
        line_height: Pixels,
        line: Box<ShapedLine>,
    },
}

enum DocSegment {
    Text {
        range: Range<usize>,
        line: Box<ShapedLine>,
        x: Pixels,
        width: Pixels,
        links: Vec<(Range<usize>, String)>,
    },
    Pill {
        range: Range<usize>,
        pill_index: usize,
        x: Pixels,
        width: Pixels,
        height: Pixels,
    },
}

impl DocSegment {
    fn range(&self) -> &Range<usize> {
        match self {
            Self::Text { range, .. } | Self::Pill { range, .. } => range,
        }
    }

    fn x(&self) -> Pixels {
        match self {
            Self::Text { x, .. } | Self::Pill { x, .. } => *x,
        }
    }

    fn right(&self) -> Pixels {
        match self {
            Self::Text { x, width, .. } | Self::Pill { x, width, .. } => *x + *width,
        }
    }
}

struct DocRow {
    y: Pixels,
    height: Pixels,
    text_line_height: Pixels,
    byte_start: usize,
    byte_end: usize,
    segments: Vec<DocSegment>,
}

struct CodeBlockLayout {
    index: usize,
    header_bounds: Bounds<Pixels>,
    toolbar_size: Size<Pixels>,
}

/// Shaped and wrapped layout of a [`ParsedMarkdown`] document, supporting hit testing, link lookup,
/// and selection geometry.
pub struct DocShaped {
    rows: Vec<DocRow>,
    boxes: Vec<DocBox>,
    code_blocks: Vec<CodeBlockLayout>,
    content_width: Pixels,
    content_height: Pixels,
    text_len: usize,
}

impl std::fmt::Debug for DocShaped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocShaped")
            .field("rows", &self.rows.len())
            .field("boxes", &self.boxes.len())
            .field("code_blocks", &self.code_blocks.len())
            .field("content_width", &self.content_width)
            .field("content_height", &self.content_height)
            .field("text_len", &self.text_len)
            .finish()
    }
}

impl DocShaped {
    #[expect(
        clippy::too_many_arguments,
        reason = "shapes document layout with measured pill and code-header sizes and preview trees"
    )]
    fn shape(
        doc: &ParsedMarkdown,
        wrap_width: Option<Pixels>,
        pill_sizes: &[(Range<usize>, Size<Pixels>)],
        preview_trees: &HashMap<usize, Vec<MdBlock>>,
        code_header_sizes: &[Size<Pixels>],
        colors: BubbleColors,
        body_token: TextStyleToken,
        on_shape: Option<fn()>,
        window: &Window,
    ) -> Self {
        if let Some(hook) = on_shape {
            hook();
        }
        let mut builder = DocLayoutBuilder {
            boxes: Vec::new(),
            rows: Vec::new(),
            code_blocks: Vec::new(),
            y: px(0.),
            max_width: px(0.),
            pill_sizes,
            preview_trees,
            code_header_sizes,
            next_code_index: 0,
            in_code_preview: false,
            colors,
            body_token,
            window,
        };
        builder.layout_blocks(&doc.blocks, px(0.), wrap_width, false);
        let content_height = builder.y;
        Self {
            rows: builder.rows,
            boxes: builder.boxes,
            code_blocks: builder.code_blocks,
            content_width: builder.max_width.ceil(),
            content_height,
            text_len: doc.plain_text.len(),
        }
    }

    fn point_in_code_header(&self, at: Point<Pixels>) -> bool {
        self.code_blocks
            .iter()
            .any(|cb| cb.header_bounds.contains(&at))
    }

    fn offset_for_point(&self, at: Point<Pixels>) -> usize {
        let Some(last) = self.rows.last() else {
            return 0;
        };
        if at.y < px(0.) {
            return 0;
        }
        if at.y >= self.content_height {
            return self.text_len;
        }
        let row = self
            .rows
            .iter()
            .find(|row| at.y < row.y + row.height)
            .unwrap_or(last);
        let Some(first) = row.segments.first() else {
            return row.byte_start;
        };
        if at.x <= first.x() {
            return row.byte_start;
        }
        for seg in &row.segments {
            if at.x < seg.right() {
                return match seg {
                    DocSegment::Text { range, line, x, .. } => {
                        let local_x = px((f32::from(at.x) - f32::from(*x)).max(0.));
                        let within = line.closest_index_for_x(local_x).min(range.len());
                        range.start + within
                    }
                    DocSegment::Pill {
                        range, x, width, ..
                    } => {
                        if f32::from(at.x) < f32::from(*x) + f32::from(*width) * 0.5 {
                            range.start
                        } else {
                            range.end
                        }
                    }
                };
            }
        }
        row.byte_end
    }

    fn pill_range_for_point(&self, at: Point<Pixels>) -> Option<Range<usize>> {
        if at.y < px(0.) || at.y >= self.content_height {
            return None;
        }
        let row = self
            .rows
            .iter()
            .find(|row| at.y >= row.y && at.y < row.y + row.height)?;
        for seg in &row.segments {
            if let DocSegment::Pill {
                range, x, width, ..
            } = seg
                && at.x >= *x
                && at.x <= *x + *width
            {
                return Some(range.clone());
            }
        }
        None
    }

    fn pill_index_for_point(&self, at: Point<Pixels>) -> Option<usize> {
        if at.y < px(0.) || at.y >= self.content_height {
            return None;
        }
        let row = self
            .rows
            .iter()
            .find(|row| at.y >= row.y && at.y < row.y + row.height)?;
        for seg in &row.segments {
            if let DocSegment::Pill {
                pill_index,
                x,
                width,
                ..
            } = seg
                && at.x >= *x
                && at.x <= *x + *width
            {
                return Some(*pill_index);
            }
        }
        None
    }

    /// Returns the window-space midpoint and target of the first clickable inline pill, for tests.
    pub fn first_clickable_pill_point(
        &self,
        pills: &[InlinePillSpec],
        origin: Point<Pixels>,
    ) -> Option<(Point<Pixels>, InlinePillTarget)> {
        for row in &self.rows {
            for seg in &row.segments {
                if let DocSegment::Pill {
                    pill_index,
                    x,
                    width,
                    ..
                } = seg
                    && let Some(target) = pills
                        .get(*pill_index)
                        .and_then(|spec| spec.click_target.clone())
                {
                    let mid_x = origin.x + *x + px(f32::from(*width) * 0.5);
                    let mid_y = origin.y + row.y + px(f32::from(row.height) * 0.5);
                    return Some((point(mid_x, mid_y), target));
                }
            }
        }
        None
    }

    fn link_at_point(&self, at: Point<Pixels>) -> Option<&str> {
        if at.y < px(0.) || at.y >= self.content_height {
            return None;
        }
        let row = self
            .rows
            .iter()
            .find(|row| at.y >= row.y && at.y < row.y + row.height)?;
        for seg in &row.segments {
            if let DocSegment::Text {
                range,
                line,
                x,
                width,
                links,
            } = seg
                && at.x >= *x
                && at.x < *x + *width
            {
                let local_x = px((f32::from(at.x) - f32::from(*x)).max(0.));
                let offset = range.start + line.closest_index_for_x(local_x).min(range.len());
                if let Some((_, url)) = links
                    .iter()
                    .find(|(link_range, _)| offset >= link_range.start && offset < link_range.end)
                {
                    return Some(url.as_str());
                }
            }
        }
        None
    }

    /// Returns the window-space midpoint and URL of the first link in the shaped layout, for tests.
    pub fn first_link_point(&self, origin: Point<Pixels>) -> Option<(Point<Pixels>, String)> {
        for row in &self.rows {
            for seg in &row.segments {
                if let DocSegment::Text {
                    range,
                    line,
                    x,
                    links,
                    ..
                } = seg
                    && let Some((link_range, url)) = links.first()
                {
                    let start = link_range.start.saturating_sub(range.start);
                    let end = link_range.end.saturating_sub(range.start).min(range.len());
                    let left = line.x_for_index(start);
                    let right = line.x_for_index(end);
                    let mid_x = origin.x + *x + px((f32::from(left) + f32::from(right)) * 0.5);
                    let mid_y = origin.y + row.y + px(f32::from(row.height) * 0.5);
                    return Some((point(mid_x, mid_y), url.clone()));
                }
            }
        }
        None
    }

    fn hover_link_quads(
        &self,
        hovered_url: Option<&str>,
        origin: Point<Pixels>,
        colors: BubbleColors,
    ) -> (Vec<PaintQuad>, Vec<PaintQuad>) {
        let Some(target) = hovered_url else {
            return (Vec::new(), Vec::new());
        };
        let mut bg_quads = Vec::new();
        let mut underline_quads = Vec::new();
        let mut hover_bg = Hsla::from(colors.link);
        hover_bg.a *= 0.16;
        let underline_color = Hsla::from(colors.link);

        for row in &self.rows {
            let text_dy =
                px(((f32::from(row.height) - f32::from(row.text_line_height)) * 0.5).max(0.));
            for seg in &row.segments {
                if let DocSegment::Text {
                    range,
                    line,
                    x,
                    links,
                    ..
                } = seg
                {
                    for (link_range, url) in links {
                        if url != target {
                            continue;
                        }
                        let start = link_range.start.saturating_sub(range.start);
                        let end = link_range.end.saturating_sub(range.start).min(range.len());
                        let left = line.x_for_index(start);
                        let right = line.x_for_index(end);
                        if right > left {
                            let top = origin.y + row.y + text_dy;
                            let bottom = top + row.text_line_height;
                            bg_quads.push(fill(
                                Bounds::from_corners(
                                    point(origin.x + *x + left, top),
                                    point(origin.x + *x + right, bottom),
                                ),
                                hover_bg,
                            ));
                            underline_quads.push(fill(
                                Bounds::from_corners(
                                    point(origin.x + *x + left, bottom - px(2.0)),
                                    point(origin.x + *x + right, bottom),
                                ),
                                underline_color,
                            ));
                        }
                    }
                }
            }
        }
        (bg_quads, underline_quads)
    }

    fn selection_quads(
        &self,
        range: Range<usize>,
        origin: Point<Pixels>,
        color: Hsla,
    ) -> Vec<PaintQuad> {
        let mut quads = Vec::new();
        if range.start >= range.end {
            return quads;
        }
        for row in &self.rows {
            if row.segments.is_empty() {
                if range.start <= row.byte_start && range.end > row.byte_start {
                    let bounds = Bounds::from_corners(
                        point(origin.x, origin.y + row.y),
                        point(origin.x + px(6.), origin.y + row.y + row.height),
                    );
                    quads.push(fill(bounds, color));
                }
                continue;
            }
            for seg in &row.segments {
                let seg_range = seg.range();
                let from = range.start.max(seg_range.start);
                let to = range.end.min(seg_range.end);
                if from >= to {
                    continue;
                }
                if let DocSegment::Text {
                    range: text_range,
                    line,
                    x,
                    ..
                } = seg
                {
                    let left = line.x_for_index(from - text_range.start);
                    let right = line.x_for_index(to - text_range.start);
                    if right > left {
                        let bounds = Bounds::from_corners(
                            point(origin.x + *x + left, origin.y + row.y),
                            point(origin.x + *x + right, origin.y + row.y + row.height),
                        );
                        quads.push(fill(bounds, color));
                    }
                }
            }
        }
        quads
    }

    fn prepaint_pills(
        &self,
        pills: &mut [AnyElement],
        origin: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        for row in &self.rows {
            for seg in &row.segments {
                if let DocSegment::Pill {
                    pill_index,
                    x,
                    height,
                    ..
                } = seg
                    && let Some(pill) = pills.get_mut(*pill_index)
                {
                    let dy = px(((f32::from(row.height) - f32::from(*height)) * 0.5).max(0.));
                    pill.prepaint_at(point(origin.x + *x, origin.y + row.y + dy), window, cx);
                }
            }
        }
    }

    fn prepaint_code_headers(
        &self,
        headers: &mut [AnyElement],
        origin: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        for cb in &self.code_blocks {
            let Some(header) = headers.get_mut(cb.index) else {
                continue;
            };
            let x = origin.x + cb.header_bounds.right() - px(SPACE_2) - cb.toolbar_size.width;
            let dy = px(((f32::from(cb.header_bounds.size.height)
                - f32::from(cb.toolbar_size.height))
                * 0.5)
                .max(0.));
            let y = origin.y + cb.header_bounds.top() + dy;
            header.prepaint_at(point(x, y), window, cx);
        }
    }

    fn paint(
        &self,
        bounds: Bounds<Pixels>,
        quads: DocPaintQuads,
        pills: &mut [AnyElement],
        window: &mut Window,
        cx: &mut App,
    ) {
        let origin = bounds.origin;
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            for box_item in &self.boxes {
                match box_item {
                    DocBox::RoundedPanel {
                        top,
                        left,
                        width,
                        height,
                        bg,
                        border,
                        radius,
                    } => {
                        let panel_bounds = Bounds::new(
                            point(origin.x + *left, origin.y + *top),
                            size(*width, *height),
                        );
                        window.paint_quad(gpui::quad(
                            panel_bounds,
                            *radius,
                            *bg,
                            px(1.0),
                            *border,
                            gpui::BorderStyle::Solid,
                        ));
                    }
                    DocBox::FillRect {
                        top,
                        left,
                        width,
                        height,
                        color,
                    } => {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(origin.x + *left, origin.y + *top),
                                size(*width, *height),
                            ),
                            *color,
                        ));
                    }
                    DocBox::VerticalBar {
                        top,
                        left,
                        width,
                        height,
                        color,
                    } => {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(origin.x + *left, origin.y + *top),
                                size(*width, *height),
                            ),
                            *color,
                        ));
                    }
                    DocBox::Rule {
                        top,
                        left,
                        width,
                        color,
                    } => {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(origin.x + *left, origin.y + *top),
                                size(*width, px(1.0)),
                            ),
                            *color,
                        ));
                    }
                    DocBox::Label {
                        x,
                        y,
                        line_height,
                        line,
                    } => {
                        line.paint(
                            point(origin.x + *x, origin.y + *y),
                            *line_height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        )
                        .ok();
                    }
                }
            }
            for quad in quads.selection {
                window.paint_quad(quad);
            }
            for quad in quads.link_highlights {
                window.paint_quad(quad);
            }
            for row in &self.rows {
                let text_dy =
                    px(((f32::from(row.height) - f32::from(row.text_line_height)) * 0.5).max(0.));
                for seg in &row.segments {
                    match seg {
                        DocSegment::Text { line, x, .. } => {
                            let pos = point(origin.x + *x, origin.y + row.y + text_dy);
                            line.paint_background(
                                pos,
                                row.text_line_height,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            )
                            .ok();
                            line.paint(
                                pos,
                                row.text_line_height,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            )
                            .ok();
                        }
                        DocSegment::Pill { pill_index, .. } => {
                            if let Some(pill) = pills.get_mut(*pill_index) {
                                pill.paint(window, cx);
                            }
                        }
                    }
                }
            }
            for quad in quads.link_underlines {
                window.paint_quad(quad);
            }
        });
    }
}

struct DocLayoutBuilder<'a> {
    boxes: Vec<DocBox>,
    rows: Vec<DocRow>,
    code_blocks: Vec<CodeBlockLayout>,
    y: Pixels,
    max_width: Pixels,
    pill_sizes: &'a [(Range<usize>, Size<Pixels>)],
    preview_trees: &'a HashMap<usize, Vec<MdBlock>>,
    code_header_sizes: &'a [Size<Pixels>],
    next_code_index: usize,
    in_code_preview: bool,
    colors: BubbleColors,
    body_token: TextStyleToken,
    window: &'a Window,
}

impl DocLayoutBuilder<'_> {
    fn layout_blocks(
        &mut self,
        blocks: &[MdBlock],
        left: Pixels,
        wrap_width: Option<Pixels>,
        muted: bool,
    ) {
        let block_gap = px(SPACE_2);
        for (idx, block) in blocks.iter().enumerate() {
            if idx > 0 {
                self.y += block_gap;
            }
            match block {
                MdBlock::Paragraph { inlines } => {
                    self.layout_inlines(inlines, self.body_token, left, wrap_width, muted, false);
                }
                MdBlock::Heading { level, inlines } => {
                    let token = if *level == 1 {
                        TYPE_TITLE_SM
                    } else {
                        TYPE_BODY_STRONG
                    };
                    self.layout_inlines(inlines, token, left, wrap_width, muted, true);
                }
                MdBlock::Code {
                    language,
                    range,
                    text,
                } => {
                    self.layout_code_block(
                        language.as_deref(),
                        range.clone(),
                        text,
                        left,
                        wrap_width,
                    );
                }
                MdBlock::List { ordered, items } => {
                    self.layout_list(*ordered, items, left, wrap_width, muted);
                }
                MdBlock::Quote { blocks } => {
                    let quote_indent = px(SPACE_3);
                    let bar_top = self.y;
                    let inner_wrap = wrap_width.map(|w| px((f32::from(w) - SPACE_3).max(40.)));
                    self.layout_blocks(blocks, left + quote_indent, inner_wrap, true);
                    let bar_height =
                        px((f32::from(self.y - bar_top)).max(self.body_token.line_height));
                    self.boxes.push(DocBox::VerticalBar {
                        top: bar_top,
                        left,
                        width: px(2.0),
                        height: bar_height,
                        color: Hsla::from(self.colors.quote_bar),
                    });
                }
                MdBlock::Table(table) => {
                    self.layout_table(table, left, wrap_width, muted);
                }
                MdBlock::Rule => {
                    let rule_w = wrap_width.unwrap_or(px(240.0));
                    self.y += px(SPACE_1);
                    self.boxes.push(DocBox::Rule {
                        top: self.y,
                        left,
                        width: rule_w,
                        color: Hsla::from(self.colors.rule),
                    });
                    self.y += px(SPACE_1 + 1.0);
                    self.max_width = self.max_width.max(left + rule_w);
                }
            }
        }
    }

    fn layout_table(
        &mut self,
        table: &MdTable,
        left: Pixels,
        wrap_width: Option<Pixels>,
        muted: bool,
    ) {
        let cols = table.headers.len();
        if cols == 0 {
            return;
        }
        let cell_pad_x = px(SPACE_2);
        let cell_pad_y = px(6.0);
        let token = TYPE_BODY_SM;
        let min_col_w = 48.0_f32;
        let pad_x_total = f32::from(cell_pad_x) * 2.0;

        let mut intrinsic_widths = vec![min_col_w; cols];
        let empty_previews = HashMap::new();
        let measure_cell = |inlines: &[MdInline], force_bold: bool| -> f32 {
            let mut probe = DocLayoutBuilder {
                boxes: Vec::new(),
                rows: Vec::new(),
                code_blocks: Vec::new(),
                y: px(0.),
                max_width: px(0.),
                pill_sizes: self.pill_sizes,
                preview_trees: &empty_previews,
                code_header_sizes: &[],
                next_code_index: 0,
                in_code_preview: true,
                colors: self.colors,
                body_token: self.body_token,
                window: self.window,
            };
            probe.layout_inlines(inlines, token, px(0.), None, muted, force_bold);
            f32::from(probe.max_width) + pad_x_total
        };
        for (c, cell) in table.headers.iter().enumerate() {
            intrinsic_widths[c] = intrinsic_widths[c].max(measure_cell(cell, true));
        }
        for row in &table.rows {
            for (c, cell) in row.iter().enumerate() {
                if c < cols {
                    intrinsic_widths[c] = intrinsic_widths[c].max(measure_cell(cell, false));
                }
            }
        }

        let total_intrinsic: f32 = intrinsic_widths.iter().sum();
        let col_widths_f: Vec<f32> = if let Some(max_w) = wrap_width {
            let avail = f32::from(max_w).max(40.0);
            if total_intrinsic <= avail {
                intrinsic_widths
            } else {
                let floor_w = (avail / cols as f32).min(56.0);
                let excess: f32 = intrinsic_widths
                    .iter()
                    .map(|w| (*w - floor_w).max(0.0))
                    .sum();
                let target_excess = (avail - floor_w * cols as f32).max(0.0);
                intrinsic_widths
                    .iter()
                    .map(|w| {
                        if excess > 0.0 {
                            floor_w + (*w - floor_w).max(0.0) * (target_excess / excess)
                        } else {
                            avail / cols as f32
                        }
                    })
                    .collect()
            }
        } else {
            intrinsic_widths
        };

        let col_widths: Vec<Pixels> = col_widths_f.into_iter().map(px).collect();
        let table_width: Pixels = col_widths.iter().copied().fold(px(0.), |a, b| a + b);
        let mut col_lefts = Vec::with_capacity(cols);
        let mut x_cursor = left;
        for &w in &col_widths {
            col_lefts.push(x_cursor);
            x_cursor += w;
        }

        let table_top = self.y;
        let total_rows = 1 + table.rows.len();
        let mut row_boundaries = Vec::with_capacity(total_rows);

        let all_rows = std::iter::once((&table.headers, true, 0usize)).chain(
            table
                .rows
                .iter()
                .enumerate()
                .map(|(idx, row)| (row, false, idx + 1)),
        );

        for (cells, is_header, row_idx) in all_rows {
            let row_top = self.y;
            let content_top = row_top + cell_pad_y;
            let mut per_col_rows: Vec<Vec<DocRow>> = Vec::with_capacity(cols);
            let mut max_visual_lines = 0usize;

            for c in 0..cols {
                let inner_left = col_lefts[c] + cell_pad_x;
                let inner_w =
                    px((f32::from(col_widths[c]) - f32::from(cell_pad_x) * 2.0).max(12.0));
                let mut cell_builder = DocLayoutBuilder {
                    boxes: Vec::new(),
                    rows: Vec::new(),
                    code_blocks: Vec::new(),
                    y: content_top,
                    max_width: px(0.),
                    pill_sizes: self.pill_sizes,
                    preview_trees: &empty_previews,
                    code_header_sizes: &[],
                    next_code_index: 0,
                    in_code_preview: true,
                    colors: self.colors,
                    body_token: self.body_token,
                    window: self.window,
                };
                if let Some(cell_inlines) = cells.get(c) {
                    cell_builder.layout_inlines(
                        cell_inlines,
                        token,
                        inner_left,
                        Some(inner_w),
                        muted,
                        is_header,
                    );
                }
                let align = table.alignments.get(c).copied().unwrap_or(TableAlign::Left);
                if align != TableAlign::Left {
                    for row in &mut cell_builder.rows {
                        let used =
                            row.segments.last().map_or(px(0.), |seg| seg.right()) - inner_left;
                        let free = (f32::from(inner_w) - f32::from(used)).max(0.0);
                        let dx = match align {
                            TableAlign::Left => px(0.),
                            TableAlign::Center => px(free * 0.5),
                            TableAlign::Right => px(free),
                        };
                        if f32::from(dx) > 0.0 {
                            for seg in &mut row.segments {
                                match seg {
                                    DocSegment::Text { x, .. } | DocSegment::Pill { x, .. } => {
                                        *x += dx;
                                    }
                                }
                            }
                        }
                    }
                }
                max_visual_lines = max_visual_lines.max(cell_builder.rows.len());
                per_col_rows.push(cell_builder.rows);
            }

            let mut cur_y = content_top;
            let mut col_iters: Vec<std::vec::IntoIter<DocRow>> =
                per_col_rows.into_iter().map(Vec::into_iter).collect();
            let default_lh = px(token.line_height);
            for _ in 0..max_visual_lines {
                let mut line_h = default_lh;
                let mut merged_segments = Vec::new();
                let mut byte_start = usize::MAX;
                let mut byte_end = 0usize;
                for iter in &mut col_iters {
                    if let Some(cell_row) = iter.next() {
                        line_h = line_h.max(cell_row.height);
                        for seg in cell_row.segments {
                            let r = seg.range();
                            byte_start = byte_start.min(r.start);
                            byte_end = byte_end.max(r.end);
                            merged_segments.push(seg);
                        }
                    }
                }
                if byte_start == usize::MAX {
                    let fallback = self.rows.last().map_or(0, |r| r.byte_end);
                    byte_start = fallback;
                    byte_end = fallback;
                }
                self.rows.push(DocRow {
                    y: cur_y,
                    height: line_h,
                    text_line_height: default_lh,
                    byte_start,
                    byte_end,
                    segments: merged_segments,
                });
                cur_y += line_h;
            }
            if max_visual_lines == 0 {
                cur_y += default_lh;
            }

            let row_bottom = cur_y + cell_pad_y;
            let row_height = row_bottom - row_top;
            if is_header {
                self.boxes.push(DocBox::FillRect {
                    top: row_top + px(1.0),
                    left: left + px(1.0),
                    width: (table_width - px(2.0)).max(px(0.)),
                    height: (row_height - px(1.0)).max(px(0.)),
                    color: Hsla::from(self.colors.table_header_bg),
                });
            } else if row_idx % 2 == 0 {
                self.boxes.push(DocBox::FillRect {
                    top: row_top,
                    left: left + px(1.0),
                    width: (table_width - px(2.0)).max(px(0.)),
                    height: row_height,
                    color: Hsla::from(self.colors.table_alt_bg),
                });
            }
            row_boundaries.push(row_bottom);
            self.y = row_bottom;
        }

        let table_height = self.y - table_top;
        for &boundary_y in row_boundaries
            .iter()
            .take(row_boundaries.len().saturating_sub(1))
        {
            self.boxes.push(DocBox::Rule {
                top: boundary_y,
                left,
                width: table_width,
                color: Hsla::from(self.colors.table_border),
            });
        }
        for &col_x in col_lefts.iter().skip(1) {
            self.boxes.push(DocBox::VerticalBar {
                top: table_top,
                left: col_x,
                width: px(1.0),
                height: table_height,
                color: Hsla::from(self.colors.table_border),
            });
        }
        self.boxes.push(DocBox::RoundedPanel {
            top: table_top,
            left,
            width: table_width,
            height: table_height,
            bg: Hsla::transparent_black(),
            border: Hsla::from(self.colors.table_border),
            radius: px(RADIUS_MD),
        });
        self.max_width = self.max_width.max(left + table_width);
    }

    fn layout_code_block(
        &mut self,
        language: Option<&str>,
        range: Range<usize>,
        text: &str,
        left: Pixels,
        wrap_width: Option<Pixels>,
    ) {
        let pad = px(SPACE_3);
        let box_top = self.y;
        let inner_left = left + pad;
        let inner_wrap = wrap_width.map(|w| px((f32::from(w) - SPACE_3 * 2.0).max(40.)));

        if self.in_code_preview {
            self.y += pad;
            if let Some(lang) = language {
                let cap_lh = px(TYPE_CAPTION.line_height);
                let cap_font = font_for_style(false, false, false, TYPE_CAPTION);
                let cap_run = TextRun {
                    len: lang.len(),
                    font: cap_font,
                    color: Hsla::from(self.colors.muted),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let shaped_cap = self.window.text_system().shape_line(
                    SharedString::from(lang.to_owned()),
                    px(TYPE_CAPTION.size),
                    &[cap_run],
                    None,
                );
                self.max_width = self.max_width.max(inner_left + shaped_cap.width() + pad);
                self.boxes.push(DocBox::Label {
                    x: inner_left,
                    y: self.y,
                    line_height: cap_lh,
                    line: Box::new(shaped_cap),
                });
                self.y += cap_lh + px(SPACE_1);
            }
            let code_inline = MdInline::Text {
                range,
                text: text.to_owned(),
                style: MdStyle::default(),
            };
            self.layout_inlines(
                &[code_inline],
                TYPE_MONO,
                inner_left,
                inner_wrap,
                false,
                false,
            );
            self.y += pad;
            let box_width = wrap_width
                .unwrap_or_else(|| (self.max_width - left + pad).max(px(120.)))
                .max(px(80.));
            self.max_width = self.max_width.max(left + box_width);
            self.boxes.push(DocBox::RoundedPanel {
                top: box_top,
                left,
                width: box_width,
                height: self.y - box_top,
                bg: Hsla::from(self.colors.code_block_bg),
                border: Hsla::from(self.colors.code_block_border),
                radius: px(RADIUS_MD),
            });
            return;
        }

        let code_index = self.next_code_index;
        self.next_code_index += 1;
        let toolbar_size = self
            .code_header_sizes
            .get(code_index)
            .copied()
            .unwrap_or_default();
        let header_h = px(CODE_HEADER_HEIGHT);
        let mut label_w = px(0.);

        if let Some(lang) = language {
            let cap_lh = px(TYPE_CAPTION.line_height);
            let cap_font = font_for_style(false, false, false, TYPE_CAPTION);
            let cap_run = TextRun {
                len: lang.len(),
                font: cap_font,
                color: Hsla::from(self.colors.muted),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped_cap = self.window.text_system().shape_line(
                SharedString::from(lang.to_owned()),
                px(TYPE_CAPTION.size),
                &[cap_run],
                None,
            );
            label_w = shaped_cap.width();
            let cap_y =
                box_top + px(((CODE_HEADER_HEIGHT - TYPE_CAPTION.line_height) * 0.5).max(0.));
            self.boxes.push(DocBox::Label {
                x: inner_left,
                y: cap_y,
                line_height: cap_lh,
                line: Box::new(shaped_cap),
            });
        }

        let min_header_width = pad + label_w + px(SPACE_2) + toolbar_size.width + px(SPACE_2);
        self.max_width = self.max_width.max(left + min_header_width);
        self.y = box_top + header_h + px(1.0) + px(SPACE_2);

        if let Some(inner_blocks) = self.preview_trees.get(&code_index).cloned() {
            self.in_code_preview = true;
            self.layout_blocks(&inner_blocks, inner_left, inner_wrap, false);
            self.in_code_preview = false;
        } else {
            let code_inline = MdInline::Text {
                range,
                text: text.to_owned(),
                style: MdStyle::default(),
            };
            self.layout_inlines(
                &[code_inline],
                TYPE_MONO,
                inner_left,
                inner_wrap,
                false,
                false,
            );
        }

        self.y += pad;
        let box_width = wrap_width
            .unwrap_or_else(|| {
                (self.max_width - left + pad)
                    .max(min_header_width)
                    .max(px(120.))
            })
            .max(px(80.));
        self.max_width = self.max_width.max(left + box_width);
        self.boxes.push(DocBox::RoundedPanel {
            top: box_top,
            left,
            width: box_width,
            height: self.y - box_top,
            bg: Hsla::from(self.colors.code_block_bg),
            border: Hsla::from(self.colors.code_block_border),
            radius: px(RADIUS_MD),
        });
        self.boxes.push(DocBox::Rule {
            top: box_top + header_h,
            left: left + px(1.0),
            width: (box_width - px(2.0)).max(px(0.)),
            color: Hsla::from(self.colors.code_block_border),
        });
        self.code_blocks.push(CodeBlockLayout {
            index: code_index,
            header_bounds: Bounds::new(point(left, box_top), size(box_width, header_h)),
            toolbar_size,
        });
    }

    fn layout_list(
        &mut self,
        ordered: bool,
        items: &[MdListItem],
        left: Pixels,
        wrap_width: Option<Pixels>,
        muted: bool,
    ) {
        let marker_indent = px(SPACE_4 + SPACE_1);
        let marker_font = font_for_style(false, false, false, self.body_token);
        let marker_lh = px(self.body_token.line_height);
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                self.y += px(SPACE_1);
            }
            let marker_text = if ordered {
                let num = item
                    .number
                    .unwrap_or_else(|| u32::try_from(index + 1).unwrap_or(u32::MAX));
                format!("{num}.")
            } else {
                "•".to_owned()
            };
            let marker_run = TextRun {
                len: marker_text.len(),
                font: marker_font.clone(),
                color: Hsla::from(self.colors.muted),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped_marker = self.window.text_system().shape_line(
                SharedString::from(marker_text),
                px(self.body_token.size),
                &[marker_run],
                None,
            );
            self.boxes.push(DocBox::Label {
                x: left,
                y: self.y,
                line_height: marker_lh,
                line: Box::new(shaped_marker),
            });
            let inner_wrap =
                wrap_width.map(|w| px((f32::from(w) - f32::from(marker_indent)).max(40.)));
            self.layout_blocks(&item.blocks, left + marker_indent, inner_wrap, muted);
        }
    }

    fn layout_inlines(
        &mut self,
        inlines: &[MdInline],
        token: TextStyleToken,
        left: Pixels,
        wrap_width: Option<Pixels>,
        muted: bool,
        force_bold: bool,
    ) {
        let line_height = px(token.line_height);
        let font_size = px(token.size);
        let default_ink = Hsla::from(if muted {
            self.colors.muted
        } else {
            self.colors.text
        });
        let bold_ink = Hsla::from(if muted {
            self.colors.muted
        } else {
            self.colors.bold_text
        });
        let link_ink = Hsla::from(self.colors.link);
        let code_bg = Hsla::from(self.colors.inline_code_bg);

        let mut hard_lines: Vec<Vec<InlinePart>> = vec![Vec::new()];
        for inline in inlines {
            match inline {
                MdInline::Mention {
                    range, pill_index, ..
                } => {
                    let pill_size = self
                        .pill_sizes
                        .get(*pill_index)
                        .map_or(size(px(40.), px(20.)), |(_, sz)| *sz);
                    hard_lines.last_mut().unwrap().push(InlinePart::Pill {
                        range: range.clone(),
                        pill_index: *pill_index,
                        size: pill_size,
                    });
                }
                MdInline::Text { range, text, style } => {
                    let mut cursor = 0usize;
                    for piece in text.split('\n') {
                        if cursor > 0 {
                            hard_lines.push(Vec::new());
                        }
                        if !piece.is_empty() {
                            let piece_start = range.start + cursor;
                            let piece_end = piece_start + piece.len();
                            hard_lines.last_mut().unwrap().push(InlinePart::Text {
                                range: piece_start..piece_end,
                                text: piece.to_owned(),
                                style: style.clone(),
                            });
                        }
                        cursor += piece.len() + 1;
                    }
                }
            }
        }

        for parts in hard_lines {
            let line_byte_start = parts.first().map_or_else(
                || self.rows.last().map_or(0, |r| r.byte_end),
                |p| p.range().start,
            );
            if parts.is_empty() {
                self.rows.push(DocRow {
                    y: self.y,
                    height: line_height,
                    text_line_height: line_height,
                    byte_start: line_byte_start,
                    byte_end: line_byte_start,
                    segments: Vec::new(),
                });
                self.y += line_height;
                continue;
            }

            let mut cur_x = left;
            let mut row_height = line_height;
            let mut row_start = line_byte_start;
            let mut row_end = line_byte_start;
            let mut row_segments: Vec<DocSegment> = Vec::new();
            let max_right = wrap_width.map(|w| left + w);

            let mut idx = 0usize;
            while idx < parts.len() {
                match &parts[idx] {
                    InlinePart::Pill {
                        range,
                        pill_index,
                        size: pill_size,
                    } => {
                        if let Some(limit_x) = max_right
                            && cur_x > left
                            && cur_x + pill_size.width > limit_x
                        {
                            self.flush_doc_row(
                                line_height,
                                row_height,
                                row_start,
                                row_end,
                                &mut row_segments,
                            );
                            cur_x = left;
                            row_height = line_height;
                            row_start = range.start;
                        }
                        row_height = row_height.max(pill_size.height);
                        row_segments.push(DocSegment::Pill {
                            range: range.clone(),
                            pill_index: *pill_index,
                            x: cur_x,
                            width: pill_size.width,
                            height: pill_size.height,
                        });
                        cur_x += pill_size.width;
                        row_end = range.end;
                        idx += 1;
                    }
                    InlinePart::Text { .. } => {
                        let start_idx = idx;
                        while idx < parts.len() && matches!(parts[idx], InlinePart::Text { .. }) {
                            idx += 1;
                        }
                        let text_parts = &parts[start_idx..idx];
                        let full_str: String = text_parts
                            .iter()
                            .filter_map(|p| match p {
                                InlinePart::Text { text, .. } => Some(text.as_str()),
                                _ => None,
                            })
                            .collect();
                        let seg_byte_start = text_parts[0].range().start;
                        let mut char_offset = 0usize;
                        while char_offset < full_str.len() {
                            let rem = &full_str[char_offset..];
                            let abs_start = seg_byte_start + char_offset;
                            let abs_end = seg_byte_start + full_str.len();
                            let (runs, links) = build_runs_for_slice(
                                text_parts,
                                abs_start..abs_end,
                                token,
                                force_bold,
                                default_ink,
                                bold_ink,
                                link_ink,
                                code_bg,
                            );
                            let shaped = self.window.text_system().shape_line(
                                SharedString::from(rem.to_owned()),
                                font_size,
                                &runs,
                                None,
                            );
                            let Some(limit_x) = max_right else {
                                let w = shaped.width();
                                row_segments.push(DocSegment::Text {
                                    range: abs_start..abs_end,
                                    line: Box::new(shaped),
                                    x: cur_x,
                                    width: w,
                                    links,
                                });
                                cur_x += w;
                                row_end = abs_end;
                                break;
                            };
                            if cur_x + shaped.width() <= limit_x {
                                let w = shaped.width();
                                row_segments.push(DocSegment::Text {
                                    range: abs_start..abs_end,
                                    line: Box::new(shaped),
                                    x: cur_x,
                                    width: w,
                                    links,
                                });
                                cur_x += w;
                                row_end = abs_end;
                                break;
                            }
                            let avail = px((f32::from(limit_x) - f32::from(cur_x)).max(0.));
                            let at_row_start = cur_x <= left;
                            match find_doc_wrap_split(rem, &shaped, avail, at_row_start) {
                                None => {
                                    let w = shaped.width();
                                    row_segments.push(DocSegment::Text {
                                        range: abs_start..abs_end,
                                        line: Box::new(shaped),
                                        x: cur_x,
                                        width: w,
                                        links,
                                    });
                                    cur_x += w;
                                    row_end = abs_end;
                                    break;
                                }
                                Some(0) => {
                                    self.flush_doc_row(
                                        line_height,
                                        row_height,
                                        row_start,
                                        row_end,
                                        &mut row_segments,
                                    );
                                    cur_x = left;
                                    row_height = line_height;
                                    row_start = abs_start;
                                }
                                Some(split) => {
                                    let head_end = abs_start + split;
                                    let (head_runs, head_links) = build_runs_for_slice(
                                        text_parts,
                                        abs_start..head_end,
                                        token,
                                        force_bold,
                                        default_ink,
                                        bold_ink,
                                        link_ink,
                                        code_bg,
                                    );
                                    let head_shaped = self.window.text_system().shape_line(
                                        SharedString::from(rem[..split].to_owned()),
                                        font_size,
                                        &head_runs,
                                        None,
                                    );
                                    let w = head_shaped.width();
                                    row_segments.push(DocSegment::Text {
                                        range: abs_start..head_end,
                                        line: Box::new(head_shaped),
                                        x: cur_x,
                                        width: w,
                                        links: head_links,
                                    });
                                    cur_x += w;
                                    char_offset += split;
                                    row_end = head_end;
                                    if char_offset < full_str.len() {
                                        self.flush_doc_row(
                                            line_height,
                                            row_height,
                                            row_start,
                                            row_end,
                                            &mut row_segments,
                                        );
                                        cur_x = left;
                                        row_height = line_height;
                                        row_start = head_end;
                                    }
                                }
                            }
                        }
                    }
                }
            }

            self.flush_doc_row(
                line_height,
                row_height,
                row_start,
                row_end,
                &mut row_segments,
            );
        }
    }

    fn flush_doc_row(
        &mut self,
        text_line_height: Pixels,
        row_height: Pixels,
        byte_start: usize,
        byte_end: usize,
        segments: &mut Vec<DocSegment>,
    ) {
        let row_right = segments.last().map_or(px(0.), |seg| seg.right());
        self.max_width = self.max_width.max(row_right);
        self.rows.push(DocRow {
            y: self.y,
            height: row_height,
            text_line_height,
            byte_start,
            byte_end,
            segments: std::mem::take(segments),
        });
        self.y += row_height;
    }
}

enum InlinePart {
    Text {
        range: Range<usize>,
        text: String,
        style: MdStyle,
    },
    Pill {
        range: Range<usize>,
        pill_index: usize,
        size: Size<Pixels>,
    },
}

impl InlinePart {
    fn range(&self) -> &Range<usize> {
        match self {
            Self::Text { range, .. } | Self::Pill { range, .. } => range,
        }
    }
}

fn font_for_style(bold: bool, italic: bool, code: bool, token: TextStyleToken) -> Font {
    let mono = code || token.family == FontFamily::Mono;
    Font {
        weight: if bold {
            FontWeight(700.0)
        } else {
            FontWeight(f32::from(token.weight))
        },
        style: if italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
        ..font(if mono {
            monospace_family()
        } else {
            interface_family()
        })
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "maps inline text slices to GPUI TextRuns with bold, link, and inline-code colors"
)]
fn build_runs_for_slice(
    parts: &[InlinePart],
    slice_range: Range<usize>,
    token: TextStyleToken,
    force_bold: bool,
    default_ink: Hsla,
    bold_ink: Hsla,
    link_ink: Hsla,
    code_bg: Hsla,
) -> (Vec<TextRun>, Vec<(Range<usize>, String)>) {
    let mut runs = Vec::new();
    let mut links = Vec::new();
    for part in parts {
        let InlinePart::Text { range, style, .. } = part else {
            continue;
        };
        let from = slice_range.start.max(range.start);
        let to = slice_range.end.min(range.end);
        if from >= to {
            continue;
        }
        let is_link = style.link.is_some();
        if let Some(url) = &style.link {
            links.push((from..to, url.clone()));
        }
        let is_bold = style.bold || force_bold;
        runs.push(TextRun {
            len: to - from,
            font: font_for_style(is_bold, style.italic, style.code, token),
            color: if is_link {
                link_ink
            } else if is_bold {
                bold_ink
            } else {
                default_ink
            },
            background_color: style.code.then_some(code_bg),
            underline: is_link.then(|| UnderlineStyle {
                thickness: px(1.0),
                color: Some(link_ink),
                wavy: false,
            }),
            strikethrough: None,
        });
    }
    (runs, links)
}

fn find_doc_wrap_split(
    slice: &str,
    line: &ShapedLine,
    avail: Pixels,
    at_row_start: bool,
) -> Option<usize> {
    let mut limit = line.closest_index_for_x(avail).min(slice.len());
    while limit > 0 && !slice.is_char_boundary(limit) {
        limit -= 1;
    }
    while limit > 0 && f32::from(line.x_for_index(limit)) > f32::from(avail) {
        limit = slice[..limit]
            .char_indices()
            .next_back()
            .map_or(0, |(idx, _)| idx);
    }
    if limit == slice.len() {
        return None;
    }
    if let Some(ws_end) = slice[..limit]
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        .map(|(idx, ch)| idx + ch.len_utf8())
        && ws_end > 0
    {
        return Some(ws_end);
    }
    if limit > 0
        && slice[limit..]
            .chars()
            .next()
            .is_some_and(char::is_whitespace)
    {
        return Some(limit);
    }
    if !at_row_start {
        return Some(0);
    }
    if limit > 0 {
        Some(limit)
    } else {
        slice.chars().next().map(char::len_utf8)
    }
}

struct CachedDocShaped {
    wrap_width: Option<Pixels>,
    colors: BubbleColors,
    body_token: TextStyleToken,
    pill_sizes: Vec<(Range<usize>, Size<Pixels>)>,
    code_header_sizes: Vec<Size<Pixels>>,
    preview_gen: u64,
    shaped: Rc<DocShaped>,
}

/// Callback invoked when a clickable file inline pill is clicked inside a [`SelectableMessage`].
pub type FileClickHandler = Rc<dyn Fn(String, Option<u32>, &mut Window, &mut App)>;

/// Callback invoked on a plain click (without drag selection, link, or pill target) inside a [`SelectableMessage`].
pub type PlainClickHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Configuration for creating a [`SelectableMessage`] entity.
pub struct SelectableMessageConfig {
    pub id: ElementId,
    pub selector: String,
    pub message_id: String,
    pub speaker_name: String,
    pub content_fingerprint: u64,
    pub tone: MessageBubbleTone,
    pub body_token: TextStyleToken,
    pub fill_width: bool,
    pub link_feedback_prefix: String,
    pub active_selection: Rc<RefCell<Option<WeakEntity<SelectableMessage>>>>,
    pub on_selection_change: Rc<dyn Fn(&mut App)>,
    pub on_shape: Option<fn()>,
}

impl std::fmt::Debug for SelectableMessageConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelectableMessageConfig")
            .field("selector", &self.selector)
            .field("message_id", &self.message_id)
            .field("speaker_name", &self.speaker_name)
            .field("tone", &self.tone)
            .finish_non_exhaustive()
    }
}

/// Read-only selectable and copyable (`Ctrl+C` / `Cmd+C`) message body text supporting Markdown,
/// inline pills, clickable links, and multiline mouse drag selection.
pub struct SelectableMessage {
    id: ElementId,
    selector: String,
    focus_handle: FocusHandle,
    message_id: String,
    speaker_name: String,
    content_fingerprint: u64,
    raw_text: String,
    tone: MessageBubbleTone,
    body_token: TextStyleToken,
    fill_width: bool,
    link_feedback_prefix: String,
    base_doc: ParsedMarkdown,
    doc: ParsedMarkdown,
    code_blocks: Vec<OuterCodeBlockMeta>,
    preview_blocks: HashSet<usize>,
    preview_trees: HashMap<usize, Vec<MdBlock>>,
    preview_gen: u64,
    copied_code_block: Option<usize>,
    copied_code_gen: u64,
    buffer: TextBuffer,
    preferred_col: Option<usize>,
    shaped: Option<Rc<DocShaped>>,
    shaped_cache: RefCell<Vec<CachedDocShaped>>,
    bounds: Option<Bounds<Pixels>>,
    selection_bounds: Option<Bounds<Pixels>>,
    selecting: bool,
    mouse_down_pos: Option<Point<Pixels>>,
    hovered_link: Option<String>,
    hovered_pill: Option<InlinePillTarget>,
    hovered_code_header: bool,
    link_feedback: Option<(String, bool)>,
    active_selection: Rc<RefCell<Option<WeakEntity<SelectableMessage>>>>,
    on_selection_change: Rc<dyn Fn(&mut App)>,
    on_file_click: Option<FileClickHandler>,
    on_plain_click: Option<PlainClickHandler>,
    on_shape: Option<fn()>,
}

impl std::fmt::Debug for SelectableMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelectableMessage")
            .field("message_id", &self.message_id)
            .field("speaker_name", &self.speaker_name)
            .finish_non_exhaustive()
    }
}

impl Focusable for SelectableMessage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl SelectableMessage {
    /// Creates a new selectable message parsed according to `mode` and `parser`.
    pub fn new<P: PillParser>(
        config: SelectableMessageConfig,
        text: &str,
        mode: ParseMode,
        parser: &P,
        on_parse: Option<fn()>,
        cx: &mut Context<Self>,
    ) -> Self {
        if let Some(hook) = on_parse {
            hook();
        }
        let base_doc = parse_for_mode(text, mode, parser);
        let code_blocks = collect_outer_code_blocks(&base_doc.blocks);
        let buffer = TextBuffer::new(base_doc.plain_text.clone());
        Self {
            id: config.id,
            selector: config.selector,
            focus_handle: cx.focus_handle(),
            message_id: config.message_id,
            speaker_name: config.speaker_name,
            content_fingerprint: config.content_fingerprint,
            raw_text: text.to_owned(),
            tone: config.tone,
            body_token: config.body_token,
            fill_width: config.fill_width,
            link_feedback_prefix: config.link_feedback_prefix,
            doc: base_doc.clone(),
            base_doc,
            code_blocks,
            preview_blocks: HashSet::new(),
            preview_trees: HashMap::new(),
            preview_gen: 0,
            copied_code_block: None,
            copied_code_gen: 0,
            buffer,
            preferred_col: None,
            shaped: None,
            shaped_cache: RefCell::new(Vec::new()),
            bounds: None,
            selection_bounds: None,
            selecting: false,
            mouse_down_pos: None,
            hovered_link: None,
            hovered_pill: None,
            hovered_code_header: false,
            link_feedback: None,
            active_selection: config.active_selection,
            on_selection_change: config.on_selection_change,
            on_file_click: None,
            on_plain_click: None,
            on_shape: config.on_shape,
        }
    }

    /// Updates cached content and only re-parses when text, message id, fingerprint, or tone changes.
    #[expect(
        clippy::too_many_arguments,
        reason = "updates cached message metadata and only re-parses when content or pill state changes"
    )]
    pub fn set_content_if_changed<P: PillParser>(
        &mut self,
        text: &str,
        message_id: &str,
        speaker_name: &str,
        content_fingerprint: u64,
        tone: MessageBubbleTone,
        mode: ParseMode,
        parser: &P,
        on_parse: Option<fn()>,
        cx: &mut Context<Self>,
    ) {
        if self.speaker_name != speaker_name {
            self.speaker_name = speaker_name.to_owned();
        }
        if self.raw_text == text
            && self.message_id == message_id
            && self.content_fingerprint == content_fingerprint
            && self.tone == tone
        {
            return;
        }
        if let Some(hook) = on_parse {
            hook();
        }
        let next_base = parse_for_mode(text, mode, parser);
        let message_changed = self.message_id != message_id;
        self.message_id = message_id.to_owned();
        self.content_fingerprint = content_fingerprint;
        if message_changed {
            self.preview_blocks.clear();
            self.preview_trees.clear();
            self.copied_code_block = None;
            self.copied_code_gen = self.copied_code_gen.wrapping_add(1);
            self.preview_gen = self.preview_gen.wrapping_add(1);
        }
        if self.raw_text != text || self.base_doc != next_base || self.tone != tone {
            self.code_blocks = collect_outer_code_blocks(&next_base.blocks);
            self.preview_blocks.retain(|idx| {
                self.code_blocks
                    .get(*idx)
                    .is_some_and(|meta| meta.supports_preview)
            });
            let (next_doc, next_trees) = rebuild_doc_for_previews(&next_base, &self.preview_blocks);
            if self.buffer.text() != next_doc.plain_text {
                self.buffer.set_text(&next_doc.plain_text);
            }
            self.raw_text = text.to_owned();
            self.tone = tone;
            self.base_doc = next_base;
            self.doc = next_doc;
            self.preview_trees = next_trees;
            self.preview_gen = self.preview_gen.wrapping_add(1);
            self.shaped = None;
            self.shaped_cache.borrow_mut().clear();
            self.selection_bounds = None;
            self.hovered_link = None;
            self.hovered_pill = None;
            self.hovered_code_header = false;
            self.link_feedback = None;
            cx.notify();
        }
    }

    pub fn message_id(&self) -> &str {
        &self.message_id
    }

    pub fn speaker_name(&self) -> &str {
        &self.speaker_name
    }

    pub fn bounds(&self) -> Option<Bounds<Pixels>> {
        self.bounds
    }

    pub fn selection_bounds(&self) -> Option<Bounds<Pixels>> {
        self.selection_bounds
    }

    pub fn is_selecting(&self) -> bool {
        self.selecting
    }

    pub fn hovered_link(&self) -> Option<&str> {
        self.hovered_link.as_deref()
    }

    pub fn hovered_pill(&self) -> Option<&InlinePillTarget> {
        self.hovered_pill.as_ref()
    }

    pub fn set_on_file_click(&mut self, handler: Option<FileClickHandler>) {
        self.on_file_click = handler;
    }

    pub fn set_on_plain_click(&mut self, handler: Option<PlainClickHandler>) {
        self.on_plain_click = handler;
    }

    pub fn code_block_count(&self) -> usize {
        self.code_blocks.len()
    }

    pub fn code_block_raw_text(&self, index: usize) -> Option<&str> {
        self.code_blocks
            .get(index)
            .map(|meta| meta.raw_text.as_str())
    }

    pub fn is_code_block_preview(&self, index: usize) -> bool {
        self.preview_blocks.contains(&index)
    }

    pub fn set_code_block_preview(&mut self, index: usize, preview: bool, cx: &mut Context<Self>) {
        let Some(meta) = self.code_blocks.get(index) else {
            return;
        };
        if preview && !meta.supports_preview {
            return;
        }
        let changed = if preview {
            self.preview_blocks.insert(index)
        } else {
            self.preview_blocks.remove(&index)
        };
        if !changed {
            return;
        }
        let (next_doc, next_trees) = rebuild_doc_for_previews(&self.base_doc, &self.preview_blocks);
        self.doc = next_doc;
        self.preview_trees = next_trees;
        self.preview_gen = self.preview_gen.wrapping_add(1);
        self.buffer.set_text(&self.doc.plain_text);
        self.selection_bounds = None;
        self.shaped = None;
        self.shaped_cache.borrow_mut().clear();
        self.hovered_link = None;
        self.hovered_pill = None;
        self.notify_owner(cx);
        cx.notify();
    }

    pub fn copy_code_block(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        let Some(raw) = self.code_block_raw_text(index).map(str::to_owned) else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(raw));
        self.copied_code_block = Some(index);
        self.copied_code_gen = self.copied_code_gen.wrapping_add(1);
        let generation = self.copied_code_gen;
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(CODE_COPY_FEEDBACK_MS))
                .await;
            let _ = weak.update(cx, |msg, cx| {
                if msg.copied_code_gen == generation && msg.copied_code_block.take().is_some() {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
        true
    }

    pub fn link_feedback(&self) -> Option<(&str, bool)> {
        self.link_feedback
            .as_ref()
            .map(|(text, err)| (text.as_str(), *err))
    }

    pub fn first_link_point(&self) -> Option<(Point<Pixels>, String)> {
        let bounds = self.bounds?;
        let shaped = self.shaped.as_ref()?;
        shaped.first_link_point(bounds.origin)
    }

    pub fn first_clickable_pill_point(&self) -> Option<(Point<Pixels>, InlinePillTarget)> {
        let bounds = self.bounds?;
        let shaped = self.shaped.as_ref()?;
        shaped.first_clickable_pill_point(&self.doc.pills, bounds.origin)
    }

    pub fn selected_text(&self) -> Option<String> {
        let selected = self.buffer.selected_text();
        if selected.is_empty() {
            None
        } else {
            Some(selected.to_owned())
        }
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.selection_bounds = None;
        if !self.buffer.selected().is_empty() {
            let cursor = self.buffer.cursor();
            self.buffer.move_to(cursor);
            (self.on_selection_change)(cx);
            cx.notify();
        }
    }

    pub fn copy_selection(&self, cx: &App) -> bool {
        let selected = self.buffer.selected_text();
        if selected.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(selected.to_owned()));
        true
    }

    pub fn copy_selection_or_all(&self, cx: &App) {
        let selected = self.buffer.selected_text();
        let text = if selected.is_empty() {
            self.raw_text.clone()
        } else {
            selected.to_owned()
        };
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn claim_active_selection(&self, cx: &mut Context<Self>) {
        let current_id = cx.entity_id();
        let previous = self
            .active_selection
            .borrow_mut()
            .replace(cx.entity().downgrade());
        if let Some(prev) = previous.and_then(|weak| weak.upgrade())
            && prev.entity_id() != current_id
        {
            prev.update(cx, |msg, cx| msg.clear_selection(cx));
        }
    }

    fn notify_owner(&self, cx: &mut App) {
        (self.on_selection_change)(cx);
    }

    fn shape_doc_cached(
        &self,
        wrap_width: Option<Pixels>,
        pills: &[(Range<usize>, Size<Pixels>)],
        code_header_sizes: &[Size<Pixels>],
        window: &Window,
        cx: &App,
    ) -> Rc<DocShaped> {
        let colors = bubble_colors(self.tone, &cx.theme().palette);
        let body_token = self.body_token;
        let preview_gen = self.preview_gen;
        if let Some(cached) = self.shaped_cache.borrow().iter().find(|cached| {
            cached.wrap_width == wrap_width
                && cached.colors == colors
                && cached.body_token == body_token
                && cached.preview_gen == preview_gen
                && cached.pill_sizes == pills
                && cached.code_header_sizes == code_header_sizes
        }) {
            return cached.shaped.clone();
        }
        let shaped = Rc::new(DocShaped::shape(
            &self.doc,
            wrap_width,
            pills,
            &self.preview_trees,
            code_header_sizes,
            colors,
            body_token,
            self.on_shape,
            window,
        ));
        let mut cache = self.shaped_cache.borrow_mut();
        if cache.len() >= 4 {
            cache.remove(0);
        }
        cache.push(CachedDocShaped {
            wrap_width,
            colors,
            body_token,
            pill_sizes: pills.to_vec(),
            code_header_sizes: code_header_sizes.to_vec(),
            preview_gen,
            shaped: shaped.clone(),
        });
        shaped
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        let (Some(bounds), Some(shaped)) = (self.bounds, self.shaped.as_ref()) else {
            return self.buffer.cursor();
        };
        let at = point(position.x - bounds.left(), position.y - bounds.top());
        self.buffer.snap_to_grapheme(shaped.offset_for_point(at))
    }

    fn pill_at(&self, position: Point<Pixels>) -> Option<Range<usize>> {
        let (Some(bounds), Some(shaped)) = (self.bounds, self.shaped.as_ref()) else {
            return None;
        };
        let at = point(position.x - bounds.left(), position.y - bounds.top());
        shaped.pill_range_for_point(at)
    }

    fn link_at(&self, position: Point<Pixels>) -> Option<&str> {
        let (Some(bounds), Some(shaped)) = (self.bounds, self.shaped.as_ref()) else {
            return None;
        };
        let at = point(position.x - bounds.left(), position.y - bounds.top());
        shaped.link_at_point(at)
    }

    fn clickable_pill_at(&self, position: Point<Pixels>) -> Option<InlinePillTarget> {
        let (Some(bounds), Some(shaped)) = (self.bounds, self.shaped.as_ref()) else {
            return None;
        };
        let at = point(position.x - bounds.left(), position.y - bounds.top());
        let pill_index = shaped.pill_index_for_point(at)?;
        self.doc
            .pills
            .get(pill_index)
            .and_then(|spec| spec.click_target.clone())
    }

    fn point_in_code_header(&self, position: Point<Pixels>) -> bool {
        let (Some(bounds), Some(shaped)) = (self.bounds, self.shaped.as_ref()) else {
            return false;
        };
        let at = point(position.x - bounds.left(), position.y - bounds.top());
        shaped.point_in_code_header(at)
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.point_in_code_header(event.position) {
            return;
        }
        window.focus(&self.focus_handle, cx);
        self.claim_active_selection(cx);
        self.preferred_col = None;
        self.selecting = true;
        self.mouse_down_pos = Some(event.position);
        let prev = self.buffer.selected();
        let index = self.index_at(event.position);
        let pill = self.pill_at(event.position);
        match (event.click_count, event.modifiers.shift) {
            (1, true) => self.buffer.select_to(index),
            (2, _) => {
                if let Some(range) = pill {
                    self.buffer.move_to(range.start);
                    self.buffer.select_to(range.end);
                } else {
                    self.buffer.select_word_at(index);
                }
            }
            (n, _) if n >= 3 => self.buffer.select_line_at(index),
            _ => self.buffer.move_to(index),
        }
        if self.buffer.selected() != prev {
            self.notify_owner(cx);
        }
        cx.notify();
        cx.stop_propagation();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (next_header, next_hover, next_pill) = if self.selecting {
            (false, None, None)
        } else if self.point_in_code_header(event.position) {
            (true, None, None)
        } else {
            (
                false,
                self.link_at(event.position).map(str::to_owned),
                self.clickable_pill_at(event.position),
            )
        };
        let mut changed = false;
        if self.hovered_code_header != next_header {
            self.hovered_code_header = next_header;
            changed = true;
        }
        if self.hovered_link != next_hover {
            self.hovered_link = next_hover;
            changed = true;
        }
        if self.hovered_pill != next_pill {
            self.hovered_pill = next_pill;
            changed = true;
        }
        if self.selecting {
            let prev = self.buffer.selected();
            let index = self.index_at(event.position);
            self.buffer.select_to(index);
            if self.buffer.selected() != prev {
                self.notify_owner(cx);
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn hover_changed(&mut self, hovered: &bool, _: &mut Window, cx: &mut Context<Self>) {
        if !*hovered
            && (self.hovered_code_header
                || self.hovered_link.is_some()
                || self.hovered_pill.is_some())
        {
            self.hovered_code_header = false;
            self.hovered_link = None;
            self.hovered_pill = None;
            cx.notify();
        }
    }

    fn open_clicked_pill(
        &mut self,
        target: InlinePillTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            InlinePillTarget::File { path, line } => {
                if let Some(handler) = self.on_file_click.clone() {
                    handler(path, line, window, cx);
                }
            }
        }
    }

    fn open_clicked_link(&mut self, url: &str, cx: &mut Context<Self>) {
        if url.len() >= 7 && url.is_char_boundary(7) && url[..7].eq_ignore_ascii_case("file://") {
            match decode_file_url(url) {
                Some(path) if path.exists() => {
                    cx.open_with_system(&path);
                    let label = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .map_or_else(|| path.display().to_string(), str::to_owned);
                    self.link_feedback = Some((format!("Opened {label}"), false));
                }
                Some(path) => {
                    self.link_feedback =
                        Some((format!("File not found: {}", path.display()), true));
                }
                None => {
                    self.link_feedback =
                        Some((format!("Could not open link: invalid file URL {url}"), true));
                }
            }
        } else if url.starts_with("http://") || url.starts_with("https://") {
            cx.open_url(url);
            self.link_feedback = Some((format!("Opened {url}"), false));
        } else {
            self.link_feedback = Some((format!("Unsupported link: {url}"), true));
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.selecting {
            self.selecting = false;
            if let Some(down_pos) = self.mouse_down_pos.take()
                && self.buffer.selected().is_empty()
                && (event.position.x - down_pos.x).abs() <= px(4.0)
                && (event.position.y - down_pos.y).abs() <= px(4.0)
            {
                if let Some(url) = self.link_at(event.position).map(str::to_owned) {
                    self.open_clicked_link(&url, cx);
                } else if let Some(target) = self.clickable_pill_at(event.position) {
                    self.open_clicked_pill(target, window, cx);
                } else if let Some(handler) = self.on_plain_click.clone() {
                    window.defer(cx, move |window, cx| handler(window, cx));
                }
            }
            if !self.buffer.selected().is_empty() {
                self.notify_owner(cx);
            }
            cx.notify();
        }
    }

    fn move_or_select_to(
        &mut self,
        target: usize,
        extend: bool,
        clear_preferred_col: bool,
        cx: &mut Context<Self>,
    ) {
        if clear_preferred_col {
            self.preferred_col = None;
        }
        let prev = self.buffer.selected();
        if extend {
            self.buffer.select_to(target);
        } else {
            self.buffer.move_to(target);
        }
        if !self.buffer.selected().is_empty() {
            self.claim_active_selection(cx);
        }
        if self.buffer.selected() != prev {
            self.notify_owner(cx);
        }
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        const PAGE_LINES: isize = 16;
        let mods = event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        let primary = mods.secondary(cx);
        let shift = mods.shift;

        if primary && !mods.alt {
            match key {
                "c" if !shift => {
                    if self.copy_selection(cx) {
                        cx.stop_propagation();
                    }
                    return;
                }
                "a" if !shift => {
                    self.preferred_col = None;
                    self.claim_active_selection(cx);
                    self.buffer.select_all();
                    self.notify_owner(cx);
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                "left" => {
                    let target = if !shift && !self.buffer.selected().is_empty() {
                        self.buffer.selected().start
                    } else {
                        self.buffer.prev_word_boundary(self.buffer.cursor())
                    };
                    self.move_or_select_to(target, shift, true, cx);
                    cx.stop_propagation();
                    return;
                }
                "right" => {
                    let target = if !shift && !self.buffer.selected().is_empty() {
                        self.buffer.selected().end
                    } else {
                        self.buffer.next_word_boundary(self.buffer.cursor())
                    };
                    self.move_or_select_to(target, shift, true, cx);
                    cx.stop_propagation();
                    return;
                }
                "home" => {
                    self.move_or_select_to(0, shift, true, cx);
                    cx.stop_propagation();
                    return;
                }
                "end" => {
                    let end = self.buffer.text().len();
                    self.move_or_select_to(end, shift, true, cx);
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }

        if mods.alt && !primary {
            match key {
                "left" => {
                    let target = if !shift && !self.buffer.selected().is_empty() {
                        self.buffer.selected().start
                    } else {
                        self.buffer.prev_word_boundary(self.buffer.cursor())
                    };
                    self.move_or_select_to(target, shift, true, cx);
                    cx.stop_propagation();
                    return;
                }
                "right" => {
                    let target = if !shift && !self.buffer.selected().is_empty() {
                        self.buffer.selected().end
                    } else {
                        self.buffer.next_word_boundary(self.buffer.cursor())
                    };
                    self.move_or_select_to(target, shift, true, cx);
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }

        if !primary && !mods.alt {
            match key {
                "escape" if !shift && !self.buffer.selected().is_empty() => {
                    self.preferred_col = None;
                    self.clear_selection(cx);
                    cx.stop_propagation();
                }
                "left" => {
                    let target = if !shift && !self.buffer.selected().is_empty() {
                        self.buffer.selected().start
                    } else {
                        self.buffer.prev_boundary(self.buffer.cursor())
                    };
                    self.move_or_select_to(target, shift, true, cx);
                    cx.stop_propagation();
                }
                "right" => {
                    let target = if !shift && !self.buffer.selected().is_empty() {
                        self.buffer.selected().end
                    } else {
                        self.buffer.next_boundary(self.buffer.cursor())
                    };
                    self.move_or_select_to(target, shift, true, cx);
                    cx.stop_propagation();
                }
                "up" => {
                    let target = vertical_line_offset(
                        self.buffer.text(),
                        self.buffer.cursor(),
                        -1,
                        &mut self.preferred_col,
                    );
                    self.move_or_select_to(target, shift, false, cx);
                    cx.stop_propagation();
                }
                "down" => {
                    let target = vertical_line_offset(
                        self.buffer.text(),
                        self.buffer.cursor(),
                        1,
                        &mut self.preferred_col,
                    );
                    self.move_or_select_to(target, shift, false, cx);
                    cx.stop_propagation();
                }
                "pageup" => {
                    let target = vertical_line_offset(
                        self.buffer.text(),
                        self.buffer.cursor(),
                        -PAGE_LINES,
                        &mut self.preferred_col,
                    );
                    self.move_or_select_to(target, shift, false, cx);
                    cx.stop_propagation();
                }
                "pagedown" => {
                    let target = vertical_line_offset(
                        self.buffer.text(),
                        self.buffer.cursor(),
                        PAGE_LINES,
                        &mut self.preferred_col,
                    );
                    self.move_or_select_to(target, shift, false, cx);
                    cx.stop_propagation();
                }
                "home" => {
                    let (start, _) = line_bounds_at(self.buffer.text(), self.buffer.cursor());
                    self.move_or_select_to(start, shift, true, cx);
                    cx.stop_propagation();
                }
                "end" => {
                    let (_, end) = line_bounds_at(self.buffer.text(), self.buffer.cursor());
                    self.move_or_select_to(end, shift, true, cx);
                    cx.stop_propagation();
                }
                _ => {}
            }
        }
    }
}

fn line_bounds_at(text: &str, offset: usize) -> (usize, usize) {
    let mut clamped = offset.min(text.len());
    while clamped > 0 && !text.is_char_boundary(clamped) {
        clamped -= 1;
    }
    let start = text[..clamped].rfind('\n').map_or(0, |idx| idx + 1);
    let end = text[clamped..]
        .find('\n')
        .map_or(text.len(), |rel| clamped + rel);
    (start, end)
}

fn vertical_line_offset(
    text: &str,
    cursor: usize,
    delta_lines: isize,
    preferred_col: &mut Option<usize>,
) -> usize {
    let mut starts = vec![0usize];
    for (idx, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            starts.push(idx + 1);
        }
    }
    let mut clamped = cursor.min(text.len());
    while clamped > 0 && !text.is_char_boundary(clamped) {
        clamped -= 1;
    }
    let line_idx = starts
        .partition_point(|&start| start <= clamped)
        .saturating_sub(1);
    let line_start = starts[line_idx];
    let col_chars = text[line_start..clamped].chars().count();
    let desired_col = *preferred_col.get_or_insert(col_chars);
    if delta_lines < -1 && line_idx < delta_lines.unsigned_abs() {
        *preferred_col = None;
        return 0;
    }
    if delta_lines > 1 && line_idx + (delta_lines as usize) >= starts.len() {
        *preferred_col = None;
        return text.len();
    }
    let target_line = if delta_lines < 0 {
        line_idx.saturating_sub(delta_lines.unsigned_abs())
    } else {
        (line_idx + delta_lines as usize).min(starts.len().saturating_sub(1))
    };
    let target_start = starts[target_line];
    let target_end = starts
        .get(target_line + 1)
        .map_or(text.len(), |&next| next.saturating_sub(1).max(target_start));
    text[target_start..target_end]
        .char_indices()
        .nth(desired_col)
        .map_or(target_end, |(rel, _)| target_start + rel)
}

fn parse_for_mode<P: PillParser>(text: &str, mode: ParseMode, parser: &P) -> ParsedMarkdown {
    match mode {
        ParseMode::Markdown => parse_markdown(text, parser),
        ParseMode::PlainWithPills => parse_plain_with_pills(text, parser),
    }
}

impl Render for SelectableMessage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selector = self.selector.clone();
        let theme = *cx.theme();
        let colors = bubble_colors(self.tone, &theme.palette);
        let cursor = if self.hovered_code_header {
            CursorStyle::Arrow
        } else if self.hovered_link.is_some() || self.hovered_pill.is_some() {
            CursorStyle::PointingHand
        } else {
            CursorStyle::IBeam
        };
        let feedback = self.link_feedback.as_ref().map(|(text, is_error)| {
            let line_id = self.message_id.clone();
            let prefix = self.link_feedback_prefix.clone();
            let color = if *is_error {
                theme.palette.status.danger_fg
            } else {
                colors.muted
            };
            div()
                .debug_selector(move || format!("{prefix}{line_id}"))
                .pt(px(SPACE_1))
                .text_style(TYPE_CAPTION)
                .text_color(color)
                .child(text.clone())
        });
        div()
            .id(self.id.clone())
            .min_w_0()
            .when(self.fill_width, |el| el.w_full())
            .debug_selector(move || selector.clone())
            .track_focus(&self.focus_handle)
            .cursor(cursor)
            .text_style(self.body_token)
            .text_color(colors.text)
            .on_hover(cx.listener(Self::hover_changed))
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .child(SelectableMessageElement {
                message: cx.entity(),
            })
            .children(feedback)
    }
}

fn build_code_block_toolbar(
    message: &Entity<SelectableMessage>,
    msg_id: &ElementId,
    meta: &OuterCodeBlockMeta,
    is_preview: bool,
    is_copied: bool,
) -> AnyElement {
    let code_index = meta.index;
    let copy_label = if is_copied { "Copied" } else { "Copy" };
    let copy_icon = if is_copied {
        IconName::Check
    } else {
        IconName::Copy
    };
    let copy_entity = message.clone();
    let copy_btn = IconButton::new(
        (msg_id.clone(), format!("code-copy-btn-{code_index}")),
        copy_icon,
        copy_label,
    )
    .size(ButtonSize::Compact)
    .variant(IconButtonVariant::Ghost)
    .toggle(is_copied)
    .on_click(move |_, cx| {
        copy_entity.update(cx, |msg, cx| {
            msg.copy_code_block(code_index, cx);
        });
    });

    let mut row = div()
        .id((msg_id.clone(), format!("code-header-{code_index}")))
        .debug_selector(move || format!("code-block-header-{code_index}"))
        .flex()
        .items_center()
        .gap(px(SPACE_1))
        .cursor_default()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

    if meta.supports_preview {
        let preview_entity = message.clone();
        row = row.child(
            SegmentedControl::new(
                (msg_id.clone(), format!("code-mode-{code_index}")),
                "Code block view mode",
                vec![Segment::text("Preview"), Segment::text("Raw")],
            )
            .style(SegmentedStyle::Pill)
            .size(SegmentedSize::Compact)
            .selected(if is_preview { 0 } else { 1 })
            .on_change(move |selected, _, cx| {
                preview_entity.update(cx, |msg, cx| {
                    msg.set_code_block_preview(code_index, selected == 0, cx);
                });
            }),
        );
    }

    row.child(
        div()
            .debug_selector(move || format!("code-copy-{code_index}"))
            .child(TooltipTrigger::new(
                (msg_id.clone(), format!("code-copy-tip-{code_index}")),
                copy_label,
                copy_btn,
            )),
    )
    .into_any_element()
}

struct SelectableMessageElement {
    message: Entity<SelectableMessage>,
}

struct SelectableRequestState {
    pills: Vec<AnyElement>,
    pill_sizes: Vec<(Range<usize>, Size<Pixels>)>,
    code_headers: Vec<AnyElement>,
    code_header_sizes: Vec<Size<Pixels>>,
}

struct DocPaintQuads {
    selection: Vec<PaintQuad>,
    link_highlights: Vec<PaintQuad>,
    link_underlines: Vec<PaintQuad>,
}

struct SelectablePrepaint {
    shaped: Rc<DocShaped>,
    quads: DocPaintQuads,
    pills: Vec<AnyElement>,
    code_headers: Vec<AnyElement>,
}

impl Element for SelectableMessageElement {
    type RequestLayoutState = SelectableRequestState;
    type PrepaintState = SelectablePrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let (selected, specs, msg_id, code_metas, preview_blocks, copied_block) = {
            let msg = self.message.read(cx);
            (
                msg.buffer.selected(),
                msg.doc.pills.clone(),
                msg.id.clone(),
                msg.code_blocks.clone(),
                msg.preview_blocks.clone(),
                msg.copied_code_block,
            )
        };
        let mut pills = Vec::with_capacity(specs.len());
        let mut pill_sizes = Vec::with_capacity(specs.len());
        for spec in &specs {
            let pill_selected = selected.start < spec.range.end && selected.end > spec.range.start;
            let mut el = inline_mention_pill(spec, pill_selected, cx);
            let measured = el.layout_as_root(
                size(AvailableSpace::MinContent, AvailableSpace::MinContent),
                window,
                cx,
            );
            pills.push(el);
            pill_sizes.push((spec.range.clone(), measured));
        }

        let mut code_headers = Vec::with_capacity(code_metas.len());
        let mut code_header_sizes = Vec::with_capacity(code_metas.len());
        for meta in &code_metas {
            let mut el = build_code_block_toolbar(
                &self.message,
                &msg_id,
                meta,
                preview_blocks.contains(&meta.index),
                copied_block == Some(meta.index),
            );
            let measured = el.layout_as_root(
                size(AvailableSpace::MinContent, AvailableSpace::MinContent),
                window,
                cx,
            );
            code_headers.push(el);
            code_header_sizes.push(measured);
        }

        let style = Style::default();
        let message = self.message.clone();
        let sizes = pill_sizes.clone();
        let header_sizes = code_header_sizes.clone();
        let layout = window.request_measured_layout(style, move |known, available, window, cx| {
            let wrap_width = known.width.or(match available.width {
                AvailableSpace::Definite(width) => Some(width),
                AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
            });
            let shaped =
                message
                    .read(cx)
                    .shape_doc_cached(wrap_width, &sizes, &header_sizes, window, cx);
            let width = known.width.unwrap_or(shaped.content_width);
            size(width, shaped.content_height)
        });
        (
            layout,
            SelectableRequestState {
                pills,
                pill_sizes,
                code_headers,
                code_header_sizes,
            },
        )
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> SelectablePrepaint {
        let msg_ref = self.message.read(cx);
        let colors = bubble_colors(msg_ref.tone, &cx.theme().palette);
        let shaped = msg_ref.shape_doc_cached(
            Some(bounds.size.width),
            &state.pill_sizes,
            &state.code_header_sizes,
            window,
            cx,
        );
        let selected = msg_ref.buffer.selected();
        let selection = if !selected.is_empty() {
            shaped.selection_quads(selected, bounds.origin, Hsla::from(colors.selection_bg))
        } else {
            Vec::new()
        };
        let (link_highlights, link_underlines) =
            shaped.hover_link_quads(msg_ref.hovered_link.as_deref(), bounds.origin, colors);
        let selection_bounds = selection_bounds_from_quads(&selection);
        let mut pills = std::mem::take(&mut state.pills);
        shaped.prepaint_pills(&mut pills, bounds.origin, window, cx);
        let mut code_headers = std::mem::take(&mut state.code_headers);
        shaped.prepaint_code_headers(&mut code_headers, bounds.origin, window, cx);
        let stored = shaped.clone();
        self.message.update(cx, |msg, _| {
            msg.bounds = Some(bounds);
            msg.selection_bounds = selection_bounds;
            msg.shaped = Some(stored);
        });
        SelectablePrepaint {
            shaped,
            quads: DocPaintQuads {
                selection,
                link_highlights,
                link_underlines,
            },
            pills,
            code_headers,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut SelectablePrepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let selecting = self.message.read(cx).selecting;
        if selecting {
            let msg_move = self.message.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && !bounds.contains(&event.position) {
                    msg_move.update(cx, |msg, cx| msg.mouse_move(event, window, cx));
                }
            });
            let msg_up = self.message.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                    msg_up.update(cx, |msg, cx| msg.mouse_up(event, window, cx));
                }
            });
        }
        let quads = DocPaintQuads {
            selection: std::mem::take(&mut prepaint.quads.selection),
            link_highlights: std::mem::take(&mut prepaint.quads.link_highlights),
            link_underlines: std::mem::take(&mut prepaint.quads.link_underlines),
        };
        prepaint
            .shaped
            .paint(bounds, quads, &mut prepaint.pills, window, cx);
        if !prepaint.code_headers.is_empty() {
            window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                for header in &mut prepaint.code_headers {
                    header.paint(window, cx);
                }
            });
        }
    }
}

/// Decodes a `file:///` (or `file://localhost/...`) URL into a local [`PathBuf`], handling
/// Windows drive letters (`file:///D:/...`), percent-encoding, and fragment/query stripping.
pub fn decode_file_url(url: &str) -> Option<PathBuf> {
    if url.len() < 7 || !url.is_char_boundary(7) || !url[..7].eq_ignore_ascii_case("file://") {
        return None;
    }
    let mut rest = &url[7..];
    if rest.len() >= 10
        && rest.is_char_boundary(9)
        && rest[..9].eq_ignore_ascii_case("localhost")
        && rest.as_bytes()[9] == b'/'
    {
        rest = &rest[9..];
    }
    let path_part = rest.split('#').next().unwrap_or(rest);
    let path_part = path_part.split('?').next().unwrap_or(path_part);
    let decoded = percent_decode_url_path(path_part)?;
    let normalized = strip_windows_drive_leading_slash(&decoded);
    if normalized.trim().is_empty() || normalized == "/" {
        return None;
    }
    Some(PathBuf::from(normalized))
}

fn percent_decode_url_path(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%' {
            let hi = *bytes.get(idx + 1)?;
            let lo = *bytes.get(idx + 2)?;
            let hex = [hi, lo];
            let hex_str = std::str::from_utf8(&hex).ok()?;
            let val = u8::from_str_radix(hex_str, 16).ok()?;
            out.push(val);
            idx += 3;
        } else {
            out.push(bytes[idx]);
            idx += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn strip_windows_drive_leading_slash(path: &str) -> &str {
    let bytes = path.as_bytes();
    if bytes.len() >= 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
        && (bytes.len() == 3 || matches!(bytes[3], b'/' | b'\\'))
    {
        &path[1..]
    } else {
        path
    }
}

fn selection_bounds_from_quads(quads: &[PaintQuad]) -> Option<Bounds<Pixels>> {
    let mut iter = quads.iter();
    let first = iter.next()?.bounds;
    let mut min_x = first.origin.x;
    let mut min_y = first.origin.y;
    let mut max_x = first.origin.x + first.size.width;
    let mut max_y = first.origin.y + first.size.height;
    for q in iter {
        min_x = min_x.min(q.bounds.origin.x);
        min_y = min_y.min(q.bounds.origin.y);
        max_x = max_x.max(q.bounds.origin.x + q.bounds.size.width);
        max_y = max_y.max(q.bounds.origin.y + q.bounds.size.height);
    }
    Some(Bounds::from_corners(
        point(min_x, min_y),
        point(max_x, max_y),
    ))
}

/// Selected message metadata handed to `Quote` / `Side question` / `Reply` handlers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionExcerpt {
    pub message_id: String,
    pub speaker: String,
    pub text: String,
}

/// Compact floating pill shown below an active text selection with `Quote` and `Side question`.
pub fn selection_pill_overlay(
    active_selection: &Rc<RefCell<Option<WeakEntity<SelectableMessage>>>>,
    actions_bounds_slot: &Rc<RefCell<Option<Bounds<Pixels>>>>,
    id_prefix: &str,
    on_quote: impl Fn(SelectionExcerpt, &mut Window, &mut App) + 'static,
    on_side_question: impl Fn(SelectionExcerpt, &mut Window, &mut App) + 'static,
    window: &Window,
    cx: &App,
) -> Option<AnyElement> {
    let weak = active_selection.borrow().clone()?;
    let msg_entity = weak.upgrade()?;
    let msg = msg_entity.read(cx);
    if msg.selecting {
        return None;
    }
    let selected = msg.selected_text()?;
    let trimmed = selected.trim().to_owned();
    if trimmed.is_empty() {
        return None;
    }
    let sel_bounds = msg.selection_bounds.or(msg.bounds)?;
    let viewport = window.viewport_size();
    if sel_bounds.bottom() < px(0.) || sel_bounds.top() > viewport.height {
        return None;
    }
    let pill_w = 216.0_f32;
    let pill_h = 34.0_f32;
    let margin = 8.0_f32;
    let gap = 6.0_f32;
    let max_x = (f32::from(viewport.width) - pill_w - margin).max(margin);
    let max_y = (f32::from(viewport.height) - pill_h - margin).max(margin);
    let pos_x = f32::from(sel_bounds.left()).clamp(margin, max_x);
    let below_y = f32::from(sel_bounds.bottom()) + gap;
    let pos_y = if below_y <= max_y {
        below_y
    } else {
        (f32::from(sel_bounds.top()) - pill_h - gap).clamp(margin, max_y)
    };

    let p = cx.theme().palette;
    let excerpt = SelectionExcerpt {
        message_id: msg.message_id.clone(),
        speaker: msg.speaker_name.clone(),
        text: trimmed,
    };
    let msg_bounds = msg.bounds;
    let actions_bounds_slot = actions_bounds_slot.clone();

    let pill_id = format!("{id_prefix}-pill");
    let pill_selector = pill_id.clone();
    let quote_id = format!("{id_prefix}-quote");
    let sq_id = format!("{id_prefix}-side-question");

    let quote_excerpt = excerpt.clone();
    let quote_msg = msg_entity.clone();
    let sq_msg = msg_entity.clone();
    let dismiss_msg = msg_entity;

    let pill = div()
        .id(pill_id)
        .debug_selector(move || pill_selector.clone())
        .occlude()
        .flex()
        .items_center()
        .gap(px(SPACE_1))
        .px(px(SPACE_2))
        .py(px(SPACE_1))
        .rounded(px(RADIUS_FULL))
        .bg(p.surface.overlay)
        .border_1()
        .border_color(p.border.default)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down_out(move |event, _, cx| {
            let inside_msg = msg_bounds.is_some_and(|b| b.contains(&event.position));
            let inside_actions = actions_bounds_slot
                .borrow()
                .is_some_and(|b| b.contains(&event.position));
            if !inside_msg && !inside_actions {
                dismiss_msg.update(cx, |msg, cx| msg.clear_selection(cx));
            }
        })
        .child(
            Button::new(quote_id, "Quote")
                .leading_icon(IconName::MessageSquare)
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .on_click(move |window, cx| {
                    on_quote(quote_excerpt.clone(), window, cx);
                    quote_msg.update(cx, |msg, cx| msg.clear_selection(cx));
                }),
        )
        .child(
            Button::new(sq_id, "Side question")
                .leading_icon(IconName::CircleHelp)
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .on_click(move |window, cx| {
                    on_side_question(excerpt.clone(), window, cx);
                    sq_msg.update(cx, |msg, cx| msg.clear_selection(cx));
                }),
        );

    Some(
        deferred(
            anchored()
                .position(point(px(pos_x), px(pos_y)))
                .anchor(Anchor::TopLeft)
                .snap_to_window_with_margin(px(SPACE_2))
                .child(pill),
        )
        .priority(OverlayLayer::Page.priority())
        .into_any_element(),
    )
}

/// Compact always-visible Copy and Reply/Quote icon buttons for a message bubble.
#[expect(
    clippy::too_many_arguments,
    reason = "builds Copy and Reply/Quote icon buttons with shared selection state and action callback"
)]
pub fn message_copy_reply_actions(
    id_prefix: &str,
    message_id: &str,
    raw_text: &str,
    speaker_name: String,
    selected_text: Option<&str>,
    selectable: Option<Entity<SelectableMessage>>,
    surface: Surface,
    on_reply: impl Fn(SelectionExcerpt, bool, &mut Window, &mut App) + 'static,
) -> Vec<AnyElement> {
    if raw_text.is_empty() {
        return Vec::new();
    }
    let has_selection = selected_text.is_some();
    let quote_source = selected_text.unwrap_or(raw_text).to_owned();
    let mut icons = Vec::with_capacity(2);
    if let Some(msg) = selectable.clone() {
        let copy_btn = IconButton::new(
            format!("{id_prefix}-copy-{message_id}"),
            IconName::Copy,
            "Copy",
        )
        .size(ButtonSize::Compact)
        .surface(surface)
        .on_click(move |_, cx| {
            msg.read(cx).copy_selection_or_all(cx);
        });
        icons.push(
            TooltipTrigger::new(
                format!("{id_prefix}-copy-tip-{message_id}"),
                "Copy",
                copy_btn,
            )
            .into_any_element(),
        );
    }
    let reply_tip = if has_selection {
        "Quote selection"
    } else {
        "Reply"
    };
    let target = SelectionExcerpt {
        message_id: message_id.to_owned(),
        speaker: speaker_name,
        text: quote_source,
    };
    let clear_msg = selectable;
    let reply_btn = IconButton::new(
        format!("{id_prefix}-reply-{message_id}"),
        IconName::MessageSquare,
        reply_tip,
    )
    .size(ButtonSize::Compact)
    .surface(surface)
    .on_click(move |window, cx| {
        on_reply(target.clone(), has_selection, window, cx);
        if let Some(msg) = &clear_msg {
            msg.update(cx, |msg, cx| msg.clear_selection(cx));
        }
    });
    icons.push(
        TooltipTrigger::new(
            format!("{id_prefix}-reply-tip-{message_id}"),
            reply_tip,
            reply_btn,
        )
        .into_any_element(),
    );
    icons
}

/// Attaches a transparent bounds probe on an active message's Copy/Reply row so clicking those
/// buttons does not dismiss the active selection via `on_mouse_down_out`.
pub fn attach_actions_bounds_probe(
    el: gpui::Div,
    is_active: bool,
    slot: Rc<RefCell<Option<Bounds<Pixels>>>>,
) -> gpui::Div {
    if !is_active {
        return el;
    }
    el.relative().child(
        canvas(
            move |bounds, _, _| {
                *slot.borrow_mut() = Some(bounds);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0(),
    )
}

/// Clamps `text` to at most `max_lines` and `max_chars`, appending `…` when truncated.
pub fn clamp_preview(text: &str, max_lines: usize, max_chars: usize) -> String {
    let normalized = text.trim();
    if normalized.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = normalized.lines().map(str::trim).collect();
    let mut kept_lines = Vec::with_capacity(lines.len().min(max_lines));
    let mut line_truncated = false;
    for (idx, line) in lines.iter().enumerate() {
        if idx >= max_lines {
            line_truncated = true;
            break;
        }
        kept_lines.push(*line);
    }
    let joined = kept_lines.join("\n");
    let count = joined.chars().count();
    if count > max_chars {
        let head: String = joined.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", head.trim_end())
    } else if line_truncated {
        format!("{}…", joined.trim_end())
    } else {
        joined
    }
}

/// Formats `text` as a Markdown blockquote (`> ...`) preserving lines.
pub fn quoted_markdown_block(text: &str) -> String {
    text.lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Action callback used by [`QuoteBannerProps`] jump and cancel controls.
pub type BannerAction = Rc<dyn Fn(&mut Window, &mut App)>;

/// Properties for rendering a reply/quote or side-question banner above a composer.
pub struct QuoteBannerProps {
    pub banner_selector: &'static str,
    pub bar_selector: Option<&'static str>,
    pub jump_id: &'static str,
    pub jump_selector: Option<&'static str>,
    pub author_selector: Option<&'static str>,
    pub preview_selector: Option<&'static str>,
    pub cancel_id: &'static str,
    pub cancel_tooltip: &'static str,
    pub author: SharedString,
    pub preview: SharedString,
    pub badge: Option<(&'static str, BadgeTone)>,
    pub bar_color: Color,
    pub author_color: Color,
    pub on_jump: Option<BannerAction>,
    pub on_cancel: BannerAction,
}

impl std::fmt::Debug for QuoteBannerProps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QuoteBannerProps")
            .field("banner_selector", &self.banner_selector)
            .field("author", &self.author)
            .field("preview", &self.preview)
            .finish_non_exhaustive()
    }
}

/// Renders a compact WhatsApp-style reply/quote or contextual side-question banner above a composer.
pub fn quote_banner_view(props: QuoteBannerProps, p: Palette) -> AnyElement {
    let on_cancel = props.on_cancel;
    let body = div()
        .id(props.jump_id)
        .when_some(props.jump_selector, |el, selector| {
            el.debug_selector(move || selector.to_owned())
        })
        .flex_1()
        .min_w_0()
        .when_some(props.on_jump, |el, on_jump| {
            el.cursor_pointer()
                .on_click(move |_, window, cx| on_jump(window, cx))
        })
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .text_style(TYPE_BODY_STRONG)
                        .text_color(props.author_color)
                        .when_some(props.author_selector, |el, selector| {
                            el.debug_selector(move || selector.to_owned())
                        })
                        .child(props.author),
                )
                .when_some(props.badge, |row, (label, tone)| {
                    row.child(Badge::tag(label).tone(tone))
                }),
        )
        .child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .when_some(props.preview_selector, |el, selector| {
                    el.debug_selector(move || selector.to_owned())
                })
                .child(props.preview),
        );

    div()
        .flex()
        .items_stretch()
        .gap(px(SPACE_2))
        .px(px(SPACE_3))
        .py(px(SPACE_2))
        .rounded(px(RADIUS_MD))
        .bg(p.surface.raised)
        .border_1()
        .border_color(p.border.subtle)
        .debug_selector(move || props.banner_selector.to_owned())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .w(px(3.0))
                .flex_none()
                .rounded(px(RADIUS_FULL))
                .bg(props.bar_color)
                .when_some(props.bar_selector, |el, selector| {
                    el.debug_selector(move || selector.to_owned())
                }),
        )
        .child(body)
        .child(
            div().flex_none().flex().items_center().child(
                IconButton::new(props.cancel_id, IconName::X, props.cancel_tooltip)
                    .size(ButtonSize::Compact)
                    .surface(Surface::Raised)
                    .on_click(move |window, cx| on_cancel(window, cx)),
            ),
        )
        .into_any_element()
}
