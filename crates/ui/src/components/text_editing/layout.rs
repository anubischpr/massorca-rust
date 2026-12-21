//! The wrapped layout of the multi-line text: which visual row a byte offset sits on, where the
//! caret and the selection are painted, and how far the text scrolls to keep the caret in view.
//! Supports both plain `WrappedLine` shaping (`Shaped`) and mixed text + atomic inline mention
//! pills (`InlineLayout`, `inline_mention_pill`).

use std::ops::Range;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, BorderStyle, Bounds, ContentMask, Corners, Font, FontStyle, FontWeight, Hsla,
    InteractiveElement, IntoElement, PaintQuad, ParentElement, Pixels, Point, ShapedLine,
    SharedString, Size, StatefulInteractiveElement, StrikethroughStyle, Styled, TextAlign, TextRun,
    UnderlineStyle, Window, WrappedLine, div, fill, point, px, quad, size,
};

use crate::components::agent_icon::{AgentIcon, AgentIconSize, AgentKind};
use crate::components::file_icon;
use crate::components::team_character::{CharacterState, TeamCharacterMark, TeamShape};
use crate::components::tooltip::{Tooltip, tooltip_view};
use crate::icon::{Icon, IconName, IconSize};
use crate::text_preferences::monospace_family;
use crate::theme::{ActiveTheme, TextStyled};
use crate::tokens::{
    DURATION_TOOLTIP_DELAY, RADIUS_FULL, SPACE_1, SPACE_HALF, TYPE_CAPTION, TYPE_LABEL,
};

const INLINE_PILL_HEIGHT: f32 = 20.0;
const INLINE_PILL_NAME_MAX: usize = 28;
const INLINE_PILL_CHAR_SIZE: f32 = 14.0;

/// Truncates a pill display name with an ellipsis when longer than `max` characters.
pub fn truncate_inline_name(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        return name.to_owned();
    }
    let kept: String = name.chars().take(max.saturating_sub(1)).collect();
    format!("{kept}…")
}

/// Visual icon displayed inside an inline mention pill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InlinePillIcon {
    Agent(AgentKind),
    Character {
        shape: TeamShape,
        state: CharacterState,
    },
    File(SharedString),
    Icon(IconName),
}

/// Color tone for an inline mention pill's soft background and kind label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlinePillTone {
    Accent,
    Info,
    Neutral,
}

/// Optional click target metadata carried by an interactive inline pill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InlinePillTarget {
    File { path: String, line: Option<u32> },
}

/// Specification for one inline mention pill rendered inside flowing text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlinePillSpec {
    pub range: Range<usize>,
    pub id: SharedString,
    pub icon: InlinePillIcon,
    pub name: SharedString,
    pub kind: SharedString,
    pub tone: InlinePillTone,
    pub description: Option<SharedString>,
    pub pill_selector: Option<SharedString>,
    pub icon_selector: Option<SharedString>,
    pub kind_selector: Option<SharedString>,
    pub click_target: Option<InlinePillTarget>,
}

/// Builds the visual element for an inline mention pill (icon + name + kind + soft background).
pub fn inline_mention_pill(spec: &InlinePillSpec, selected: bool, cx: &App) -> AnyElement {
    let p = &cx.theme().palette;
    let (bg, border, kind_color) = if selected {
        (p.selection.bg, p.accent.fg, p.text.primary)
    } else {
        match spec.tone {
            InlinePillTone::Accent => (p.accent.subtle_raised, p.border.subtle, p.accent.fg),
            InlinePillTone::Info => (p.status.info_bg, p.border.subtle, p.status.info_fg),
            InlinePillTone::Neutral => (p.surface.sunken, p.border.subtle, p.text.tertiary),
        }
    };

    let icon_el: AnyElement = match &spec.icon {
        InlinePillIcon::Agent(agent) => AgentIcon::new(*agent)
            .size(AgentIconSize::XSmall)
            .into_any_element(),
        InlinePillIcon::Character { shape, state } => {
            TeamCharacterMark::new(*shape, spec.name.clone())
                .id(format!("inline-pill-char-{}", spec.id))
                .size(INLINE_PILL_CHAR_SIZE)
                .state(*state)
                .into_any_element()
        }
        InlinePillIcon::File(path) => file_icon::file_glyph(path.as_ref(), p),
        InlinePillIcon::Icon(icon) => {
            let color = match spec.tone {
                InlinePillTone::Accent => p.accent.fg,
                InlinePillTone::Info => p.status.info_fg,
                InlinePillTone::Neutral => p.text.secondary,
            };
            Icon::new(*icon)
                .size(IconSize::XSmall)
                .color(color)
                .into_any_element()
        }
    };

    let icon_wrap = div()
        .flex_none()
        .flex()
        .items_center()
        .when_some(spec.icon_selector.clone(), |el, selector| {
            el.debug_selector(move || selector.to_string())
        })
        .child(icon_el);

    let name = truncate_inline_name(spec.name.as_ref(), INLINE_PILL_NAME_MAX);
    let description = spec
        .description
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let accessible_label: SharedString = match description {
        Some(desc) => format!("{} — {desc}", spec.name).into(),
        None if spec.kind.is_empty() => spec.name.clone(),
        None => format!("{} ({})", spec.name, spec.kind).into(),
    };
    let tooltip_text: Option<SharedString> = description.map(|_| accessible_label.clone());
    let pill = div()
        .id(SharedString::from(format!("inline-pill-{}", spec.id)))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(SPACE_1))
        .h(px(INLINE_PILL_HEIGHT))
        .px(px(SPACE_1 + SPACE_HALF))
        .rounded(px(RADIUS_FULL))
        .bg(bg)
        .border_1()
        .border_color(border)
        .aria_label(accessible_label)
        .when(spec.click_target.is_some(), |el| el.cursor_pointer())
        .when_some(tooltip_text, |el, tip| {
            el.tooltip_show_delay(DURATION_TOOLTIP_DELAY)
                .tooltip(tooltip_view(Tooltip::new(tip)))
        })
        .when_some(spec.pill_selector.clone(), |el, selector| {
            el.debug_selector(move || selector.to_string())
        })
        .child(icon_wrap)
        .child(
            div()
                .flex_none()
                .text_style(TYPE_LABEL)
                .text_color(p.text.primary)
                .child(name),
        )
        .when(!spec.kind.is_empty(), |el| {
            el.child(
                div()
                    .flex_none()
                    .text_style(TYPE_CAPTION)
                    .text_color(kind_color)
                    .when_some(spec.kind_selector.clone(), |el, selector| {
                        el.debug_selector(move || selector.to_string())
                    })
                    .child(spec.kind.clone()),
            )
        });

    // Reserve 1px horizontal breathing room around each inline pill inside text flow.
    div()
        .flex()
        .flex_none()
        .items_center()
        .px(px(1.0))
        .child(pill)
        .into_any_element()
}

/// Optional styling span overlaid onto plain text segments (IME underline, typed `@` highlight,
/// or live Markdown formatting).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InlineTextSpan {
    pub range: Range<usize>,
    pub color: Option<Hsla>,
    pub background_color: Option<Hsla>,
    pub underline: Option<UnderlineStyle>,
    pub font_weight: Option<FontWeight>,
    pub font_style: Option<FontStyle>,
    pub monospace: bool,
    pub strikethrough: Option<StrikethroughStyle>,
}

/// Visual block-level decoration attached to a hard line in [`InlineLayout`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineBlockDecoration {
    CodeFence {
        open: bool,
        close: bool,
        inside: bool,
    },
    Blockquote,
    HorizontalRule,
}

/// Per-hard-line layout overrides for [`InlineLayout::shape`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LineLayoutStyle {
    /// Left indent applied to the first visual row of the hard line.
    pub left_indent: Pixels,
    /// Additional indent applied to wrapped continuation rows of the hard line.
    pub hanging_indent: Pixels,
    /// Optional per-line font size override (e.g. Markdown headings).
    pub font_size: Option<Pixels>,
    /// Optional per-line height override (e.g. Markdown headings).
    pub line_height: Option<Pixels>,
    /// Optional block decoration painted behind the line.
    pub decoration: Option<LineBlockDecoration>,
}

/// One placed segment on a wrapped visual row.
#[derive(Debug)]
pub enum RowSegment {
    Text {
        range: Range<usize>,
        line: Box<ShapedLine>,
        x: Pixels,
        width: Pixels,
    },
    Pill {
        range: Range<usize>,
        pill_index: usize,
        x: Pixels,
        width: Pixels,
        height: Pixels,
    },
}

impl RowSegment {
    pub fn range(&self) -> &Range<usize> {
        match self {
            Self::Text { range, .. } | Self::Pill { range, .. } => range,
        }
    }

    pub fn x(&self) -> Pixels {
        match self {
            Self::Text { x, .. } | Self::Pill { x, .. } => *x,
        }
    }

    pub fn width(&self) -> Pixels {
        match self {
            Self::Text { width, .. } | Self::Pill { width, .. } => *width,
        }
    }

    pub fn right(&self) -> Pixels {
        self.x() + self.width()
    }
}

/// One wrapped visual row in [`InlineLayout`].
#[derive(Debug)]
pub struct VisualRow {
    pub y: Pixels,
    pub height: Pixels,
    pub text_line_height: Pixels,
    pub left_indent: Pixels,
    pub byte_start: usize,
    pub byte_end: usize,
    pub hard_line_end: bool,
    pub decoration: Option<LineBlockDecoration>,
    pub segments: Vec<RowSegment>,
}

/// Laid-out multiline text interleaved with atomic inline pill elements.
#[derive(Debug)]
pub struct InlineLayout {
    pub rows: Vec<VisualRow>,
    pub line_height: Pixels,
    pub text_line_height: Pixels,
    pub wrap_width: Option<Pixels>,
    pub content_width: Pixels,
    pub content_height: Pixels,
    pub text_len: usize,
}

/// Inputs describing text and measured inline pills for [`InlineLayout::shape`].
#[derive(Debug)]
pub struct InlineShapeRequest<'a> {
    pub text: &'a str,
    pub font: Font,
    pub font_size: Pixels,
    pub line_height: Pixels,
    pub color: Hsla,
    pub wrap_width: Option<Pixels>,
    pub spans: &'a [InlineTextSpan],
    pub pills: &'a [(Range<usize>, Size<Pixels>)],
    pub line_styles: &'a [LineLayoutStyle],
}

impl InlineLayout {
    /// Shapes `req.text` into wrapped visual rows, placing measured inline pills atomically.
    pub fn shape(req: InlineShapeRequest<'_>, window: &Window) -> Self {
        let text = req.text;
        let text_line_height = req.line_height;

        // Filter and order pills safely within bounds on single hard lines.
        let mut pills: Vec<(usize, Range<usize>, Size<Pixels>)> = req
            .pills
            .iter()
            .enumerate()
            .filter(|(_, (range, _))| {
                range.start < range.end
                    && range.end <= text.len()
                    && text.is_char_boundary(range.start)
                    && text.is_char_boundary(range.end)
                    && !text[range.clone()].contains('\n')
            })
            .map(|(idx, (range, sz))| (idx, range.clone(), *sz))
            .collect();
        pills.sort_by_key(|(_, range, _)| range.start);

        let mut cursor = FlowCursor::new(text_line_height);
        let mut line_start = 0usize;
        let mut pill_cursor = 0usize;

        let clamp_indent = |indent: Pixels| -> Pixels {
            let clamped = px(f32::from(indent).max(0.));
            if let Some(max_w) = req.wrap_width {
                let limit = px((f32::from(max_w) - 24.0).max(0.));
                clamped.min(limit)
            } else {
                clamped
            }
        };

        for (line_idx, raw_line) in text.split('\n').enumerate() {
            let line_end = line_start + raw_line.len();
            let line_style = req.line_styles.get(line_idx).copied().unwrap_or_default();
            let line_font_size = line_style.font_size.unwrap_or(req.font_size);
            let line_height = line_style.line_height.unwrap_or(text_line_height);
            let first_indent = clamp_indent(line_style.left_indent);
            let cont_indent = clamp_indent(line_style.left_indent + line_style.hanging_indent);

            while pill_cursor < pills.len() && pills[pill_cursor].1.end <= line_start {
                pill_cursor += 1;
            }

            if line_start == line_end {
                cursor.push_empty_line(
                    line_start,
                    line_height,
                    first_indent,
                    line_style.decoration,
                );
                line_start = line_end + '\n'.len_utf8();
                continue;
            }

            cursor.begin_line(
                line_start,
                line_height,
                first_indent,
                cont_indent,
                line_style.decoration,
            );

            // Collect ordered chunks (text slices + pills) across this hard line.
            let mut pos = line_start;
            while pos < line_end {
                if pill_cursor < pills.len() && pills[pill_cursor].1.start < line_end {
                    let (pill_index, ref pill_range, pill_size) = pills[pill_cursor];
                    if pill_range.start > pos {
                        Self::layout_text_slice(
                            text,
                            pos..pill_range.start,
                            line_font_size,
                            &req,
                            window,
                            &mut cursor,
                        );
                        pos = pill_range.start;
                    }
                    if pill_range.start == pos {
                        if let Some(max_w) = req.wrap_width
                            && f32::from(cursor.cur_x) > f32::from(cursor.row_indent)
                            && f32::from(cursor.cur_x + pill_size.width) > f32::from(max_w)
                        {
                            cursor.flush_row(false, pos);
                        }
                        cursor.push_pill(pill_range.clone(), pill_index, pill_size);
                        pos = pill_range.end;
                    }
                    pill_cursor += 1;
                } else {
                    Self::layout_text_slice(
                        text,
                        pos..line_end,
                        line_font_size,
                        &req,
                        window,
                        &mut cursor,
                    );
                    pos = line_end;
                }
            }

            cursor.row_end = line_end;
            cursor.flush_row(true, line_end + '\n'.len_utf8());
            line_start = line_end + '\n'.len_utf8();
        }

        let content_height = px(f32::from(cursor.y).max(f32::from(text_line_height)));
        Self {
            rows: cursor.rows,
            line_height: text_line_height,
            text_line_height,
            wrap_width: req.wrap_width,
            content_width: cursor.max_row_width.ceil(),
            content_height,
            text_len: text.len(),
        }
    }

    fn layout_text_slice(
        text: &str,
        slice_range: Range<usize>,
        font_size: Pixels,
        req: &InlineShapeRequest<'_>,
        window: &Window,
        cursor: &mut FlowCursor,
    ) {
        let mut cur = slice_range.start;
        while cur < slice_range.end {
            let rem_range = cur..slice_range.end;
            let rem_str = &text[rem_range.clone()];
            let runs = runs_for_slice(rem_range.clone(), req.color, &req.font, req.spans);
            let shaped = window.text_system().shape_line(
                SharedString::from(rem_str.to_owned()),
                font_size,
                &runs,
                None,
            );
            let Some(max_w) = req.wrap_width else {
                cursor.push_text(rem_range, shaped, slice_range.end);
                break;
            };

            if f32::from(cursor.cur_x + shaped.width()) <= f32::from(max_w) {
                cursor.push_text(rem_range, shaped, slice_range.end);
                break;
            }

            let avail = px((f32::from(max_w) - f32::from(cursor.cur_x)).max(0.));
            let at_row_start = f32::from(cursor.cur_x) <= f32::from(cursor.row_indent);
            match find_wrap_split(rem_str, &shaped, avail, at_row_start) {
                None => {
                    cursor.push_text(rem_range, shaped, slice_range.end);
                    break;
                }
                Some(0) => {
                    cursor.flush_row(false, cur);
                }
                Some(split) => {
                    let head_range = cur..cur + split;
                    let head_runs =
                        runs_for_slice(head_range.clone(), req.color, &req.font, req.spans);
                    let head_line = window.text_system().shape_line(
                        SharedString::from(text[head_range.clone()].to_owned()),
                        font_size,
                        &head_runs,
                        None,
                    );
                    cur += split;
                    cursor.push_text(head_range, head_line, cur);

                    if cur < slice_range.end {
                        cursor.flush_row(false, cur);
                    }
                }
            }
        }
    }

    pub fn row_index_for_offset(&self, offset: usize) -> Option<usize> {
        if self.rows.is_empty() {
            return None;
        }
        let offset = offset.min(self.text_len);
        self.rows
            .iter()
            .position(|row| {
                offset >= row.byte_start
                    && (offset < row.byte_end || (row.hard_line_end && offset == row.byte_end))
            })
            .or_else(|| Some(self.rows.len() - 1))
    }

    /// Returns the visual row height for `offset`, falling back to `self.line_height`.
    pub fn row_height_for_offset(&self, offset: usize) -> Pixels {
        self.row_index_for_offset(offset)
            .map_or(self.line_height, |idx| self.rows[idx].height)
    }

    /// The caret position of `offset`, relative to the top-left of the content.
    pub fn point_for_offset(&self, offset: usize) -> Option<Point<Pixels>> {
        let row_idx = self.row_index_for_offset(offset)?;
        let row = &self.rows[row_idx];
        let offset = offset.clamp(row.byte_start, row.byte_end);
        for seg in &row.segments {
            let range = seg.range();
            if offset >= range.start && offset <= range.end {
                let x = match seg {
                    RowSegment::Text { line, x, .. } => *x + line.x_for_index(offset - range.start),
                    RowSegment::Pill { x, width, .. } => {
                        if offset <= range.start {
                            *x
                        } else {
                            *x + *width
                        }
                    }
                };
                return Some(point(x, row.y));
            }
        }
        Some(point(row.left_indent, row.y))
    }

    /// The text offset under a content-relative point, before grapheme snapping.
    pub fn offset_for_point(&self, at: Point<Pixels>) -> usize {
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
            let right = seg.right();
            if at.x < right {
                return match seg {
                    RowSegment::Text { range, line, x, .. } => {
                        let local_x = px((f32::from(at.x) - f32::from(*x)).max(0.));
                        let within = line.closest_index_for_x(local_x).min(range.len());
                        range.start + within
                    }
                    RowSegment::Pill {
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

    /// Returns the pill byte range under `at` if the pointer is directly over a pill.
    pub fn pill_range_for_point(&self, at: Point<Pixels>) -> Option<Range<usize>> {
        if at.y < px(0.) || at.y >= self.content_height {
            return None;
        }
        let row = self
            .rows
            .iter()
            .find(|row| at.y >= row.y && at.y < row.y + row.height)?;
        for seg in &row.segments {
            if let RowSegment::Pill {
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

    /// The visual row that holds `offset`, as absolute byte offsets.
    pub fn row_range(&self, offset: usize) -> Range<usize> {
        let Some(row_idx) = self.row_index_for_offset(offset) else {
            return 0..0;
        };
        let row = &self.rows[row_idx];
        row.byte_start..row.byte_end
    }

    /// Selection rectangles in window coordinates for text segments and selected empty lines.
    /// Pills handle their own selected visual highlight in [`inline_mention_pill`].
    pub fn selection_quads(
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
                        point(origin.x + row.left_indent, origin.y + row.y),
                        point(
                            origin.x + row.left_indent + px(6.),
                            origin.y + row.y + row.height,
                        ),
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
                if let RowSegment::Text {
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

    /// Rounded pill background quads for inline text ranges (e.g. inline code) painted behind
    /// selection, text, and caret.
    pub fn span_background_quads(
        &self,
        ranges: &[Range<usize>],
        origin: Point<Pixels>,
        bg: Hsla,
        border: Hsla,
        radius: Pixels,
    ) -> Vec<PaintQuad> {
        let mut quads = Vec::new();
        for range in ranges {
            if range.start >= range.end {
                continue;
            }
            for row in &self.rows {
                if row.byte_end <= range.start || row.byte_start >= range.end {
                    continue;
                }
                for seg in &row.segments {
                    let RowSegment::Text {
                        range: text_range,
                        line,
                        x,
                        ..
                    } = seg
                    else {
                        continue;
                    };
                    let from = range.start.max(text_range.start);
                    let to = range.end.min(text_range.end);
                    if from >= to {
                        continue;
                    }
                    let left = line.x_for_index(from - text_range.start);
                    let right = line.x_for_index(to - text_range.start);
                    if right > left {
                        let pad_x = px(2.0);
                        let pad_y = px(1.0);
                        let top = origin.y + row.y + pad_y;
                        let height = px((f32::from(row.height) - f32::from(pad_y) * 2.0).max(2.0));
                        let bounds = Bounds::new(
                            point(origin.x + *x + left - pad_x, top),
                            size(right - left + pad_x * 2.0, height),
                        );
                        quads.push(quad(
                            bounds,
                            Corners::all(radius),
                            bg,
                            px(1.0),
                            border,
                            BorderStyle::Solid,
                        ));
                    }
                }
            }
        }
        quads
    }

    /// Prepaints all placed pill elements at their computed positions relative to `origin`.
    pub fn prepaint_pills(
        &self,
        pills: &mut [AnyElement],
        origin: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        for row in &self.rows {
            for seg in &row.segments {
                if let RowSegment::Pill {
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

    /// Paints background decorations, selection quads, text segments, pills, and optional caret
    /// clipped to `bounds`.
    pub fn paint(&self, frame: InlinePaint<'_>, window: &mut Window, cx: &mut App) {
        let bounds = frame.bounds;
        let origin = frame.origin;
        let pills = frame.pills;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for bg in frame.backgrounds {
                window.paint_quad(bg);
            }
            for quad in frame.selection {
                window.paint_quad(quad);
            }
            for row in &self.rows {
                let row_text_lh = row.text_line_height;
                let text_dy = px(((f32::from(row.height) - f32::from(row_text_lh)) * 0.5).max(0.));
                for seg in &row.segments {
                    match seg {
                        RowSegment::Text { line, x, .. } => {
                            line.paint(
                                point(origin.x + *x, origin.y + row.y + text_dy),
                                row_text_lh,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            )
                            .ok();
                        }
                        RowSegment::Pill { pill_index, .. } => {
                            if let Some(pill) = pills.get_mut(*pill_index) {
                                pill.paint(window, cx);
                            }
                        }
                    }
                }
            }
            if let Some(caret) = frame.caret {
                window.paint_quad(caret);
            }
        });
    }
}

/// Visual frame inputs for [`InlineLayout::paint`].
pub struct InlinePaint<'a> {
    pub bounds: Bounds<Pixels>,
    pub origin: Point<Pixels>,
    pub backgrounds: Vec<PaintQuad>,
    pub selection: Vec<PaintQuad>,
    pub pills: &'a mut [AnyElement],
    pub caret: Option<PaintQuad>,
}

impl std::fmt::Debug for InlinePaint<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InlinePaint")
            .field("bounds", &self.bounds)
            .field("origin", &self.origin)
            .field("backgrounds_len", &self.backgrounds.len())
            .field("selection_len", &self.selection.len())
            .field("pills_len", &self.pills.len())
            .field("has_caret", &self.caret.is_some())
            .finish()
    }
}

struct FlowCursor {
    rows: Vec<VisualRow>,
    row_segments: Vec<RowSegment>,
    y: Pixels,
    max_row_width: Pixels,
    cur_x: Pixels,
    row_indent: Pixels,
    cont_indent: Pixels,
    row_height: Pixels,
    line_text_height: Pixels,
    row_start: usize,
    row_end: usize,
    decoration: Option<LineBlockDecoration>,
    text_line_height: Pixels,
}

impl FlowCursor {
    fn new(text_line_height: Pixels) -> Self {
        Self {
            rows: Vec::new(),
            row_segments: Vec::new(),
            y: px(0.),
            max_row_width: px(0.),
            cur_x: px(0.),
            row_indent: px(0.),
            cont_indent: px(0.),
            row_height: text_line_height,
            line_text_height: text_line_height,
            row_start: 0,
            row_end: 0,
            decoration: None,
            text_line_height,
        }
    }

    fn begin_line(
        &mut self,
        line_start: usize,
        line_height: Pixels,
        first_indent: Pixels,
        cont_indent: Pixels,
        decoration: Option<LineBlockDecoration>,
    ) {
        self.row_indent = first_indent;
        self.cont_indent = cont_indent;
        self.cur_x = first_indent;
        self.row_start = line_start;
        self.row_end = line_start;
        self.line_text_height = line_height;
        self.row_height = line_height;
        self.decoration = decoration;
        self.row_segments.clear();
    }

    fn push_empty_line(
        &mut self,
        line_start: usize,
        line_height: Pixels,
        left_indent: Pixels,
        decoration: Option<LineBlockDecoration>,
    ) {
        self.rows.push(VisualRow {
            y: self.y,
            height: line_height,
            text_line_height: line_height,
            left_indent,
            byte_start: line_start,
            byte_end: line_start,
            hard_line_end: true,
            decoration,
            segments: Vec::new(),
        });
        self.y += line_height;
    }

    fn push_text(&mut self, range: Range<usize>, line: ShapedLine, row_end: usize) {
        let width = line.width();
        self.row_segments.push(RowSegment::Text {
            range,
            line: Box::new(line),
            x: self.cur_x,
            width,
        });
        self.cur_x += width;
        self.row_end = row_end;
    }

    fn push_pill(&mut self, range: Range<usize>, pill_index: usize, pill_size: Size<Pixels>) {
        self.row_height = self.row_height.max(pill_size.height);
        self.row_segments.push(RowSegment::Pill {
            range: range.clone(),
            pill_index,
            x: self.cur_x,
            width: pill_size.width,
            height: pill_size.height,
        });
        self.cur_x += pill_size.width;
        self.row_end = range.end;
    }

    fn flush_row(&mut self, hard_line_end: bool, next_start: usize) {
        self.max_row_width = self.max_row_width.max(self.cur_x);
        self.rows.push(VisualRow {
            y: self.y,
            height: self.row_height,
            text_line_height: self.line_text_height,
            left_indent: self.row_indent,
            byte_start: self.row_start,
            byte_end: self.row_end,
            hard_line_end,
            decoration: self.decoration,
            segments: std::mem::take(&mut self.row_segments),
        });
        self.y += self.row_height;
        if hard_line_end {
            self.row_indent = px(0.);
            self.cur_x = px(0.);
            self.line_text_height = self.text_line_height;
            self.row_height = self.text_line_height;
            self.decoration = None;
        } else {
            self.row_indent = self.cont_indent;
            self.cur_x = self.cont_indent;
            self.row_height = self.line_text_height;
        }
        self.row_start = next_start;
    }
}

fn runs_for_slice(
    slice_range: Range<usize>,
    default_color: Hsla,
    font: &Font,
    spans: &[InlineTextSpan],
) -> Vec<TextRun> {
    let len = slice_range.len();
    if len == 0 {
        return Vec::new();
    }
    let overlapping: Vec<&InlineTextSpan> = spans
        .iter()
        .filter(|span| span.range.start < slice_range.end && span.range.end > slice_range.start)
        .collect();
    if overlapping.is_empty() {
        return vec![TextRun {
            len,
            font: font.clone(),
            color: default_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }];
    }
    let mut boundaries = Vec::with_capacity(2 + overlapping.len() * 2);
    boundaries.push(slice_range.start);
    boundaries.push(slice_range.end);
    for span in &overlapping {
        boundaries.push(span.range.start.max(slice_range.start));
        boundaries.push(span.range.end.min(slice_range.end));
    }
    boundaries.sort_unstable();
    boundaries.dedup();
    let mut runs = Vec::with_capacity(boundaries.len().saturating_sub(1));
    for pair in boundaries.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        if start >= end {
            continue;
        }
        let mut run_font = font.clone();
        let mut color = default_color;
        let mut background_color = None;
        let mut underline = None;
        let mut strikethrough = None;
        for span in &overlapping {
            if start >= span.range.start && end <= span.range.end {
                if let Some(c) = span.color {
                    color = c;
                }
                if let Some(bg) = span.background_color {
                    background_color = Some(bg);
                }
                if let Some(ul) = span.underline {
                    underline = Some(ul);
                }
                if let Some(st) = span.strikethrough {
                    strikethrough = Some(st);
                }
                if let Some(weight) = span.font_weight {
                    run_font.weight = weight;
                }
                if let Some(style) = span.font_style {
                    run_font.style = style;
                }
                if span.monospace {
                    run_font.family = monospace_family();
                }
            }
        }
        runs.push(TextRun {
            len: end - start,
            font: run_font,
            color,
            background_color,
            underline,
            strikethrough,
        });
    }
    runs
}

fn find_wrap_split(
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

/// The lines of the last shaping, with the byte offset and the top of each hard line.
#[derive(Debug)]
pub struct Shaped {
    pub lines: Vec<WrappedLine>,
    starts: Vec<usize>,
    pub tops: Vec<Pixels>,
    pub line_height: Pixels,
    wrap_width: Pixels,
    pub content_height: Pixels,
}

impl Shaped {
    pub fn new(lines: Vec<WrappedLine>, line_height: Pixels, wrap_width: Pixels) -> Self {
        let mut starts = Vec::with_capacity(lines.len());
        let mut tops = Vec::with_capacity(lines.len());
        let (mut start, mut top) = (0, px(0.));
        for line in &lines {
            starts.push(start);
            tops.push(top);
            start += line.len() + '\n'.len_utf8();
            top += line.size(line_height).height;
        }
        let content_height = px(f32::from(top).max(f32::from(line_height)));
        Self {
            lines,
            starts,
            tops,
            line_height,
            wrap_width,
            content_height,
        }
    }

    /// The hard line that holds `offset`; a newline belongs to the line before it.
    fn line_for_offset(&self, offset: usize) -> usize {
        self.starts
            .partition_point(|&start| start <= offset)
            .saturating_sub(1)
    }

    /// The caret position of `offset`, relative to the top-left of the content.
    pub fn point_for_offset(&self, offset: usize) -> Option<Point<Pixels>> {
        let line = self.line_for_offset(offset);
        let local = offset.checked_sub(*self.starts.get(line)?)?;
        let at = self
            .lines
            .get(line)?
            .position_for_index(local, self.line_height)?;
        Some(point(at.x, at.y + self.tops[line]))
    }

    /// The text offset under a content-relative point, before grapheme snapping.
    pub fn offset_for_point(&self, at: Point<Pixels>) -> usize {
        let Some(last) = self.lines.len().checked_sub(1) else {
            return 0;
        };
        if at.y < px(0.) {
            return 0;
        }
        if at.y >= self.content_height {
            return self.starts[last] + self.lines[last].len();
        }
        let line = (0..=last)
            .find(|&i| at.y < self.tops[i] + self.lines[i].size(self.line_height).height)
            .unwrap_or(last);
        let max_y = (f32::from(self.lines[line].size(self.line_height).height) - 0.01).max(0.);
        let y = px((f32::from(at.y) - f32::from(self.tops[line])).clamp(0., max_y));
        let within =
            match self.lines[line].closest_index_for_position(point(at.x, y), self.line_height) {
                Ok(index) | Err(index) => index,
            };
        self.starts[line] + within.min(self.lines[line].len())
    }

    /// The visual row that holds `offset`, as absolute byte offsets.
    pub fn row_range(&self, offset: usize) -> Range<usize> {
        let line = self.line_for_offset(offset);
        let start = self.starts[line];
        let wrapped = &self.lines[line];
        let rows = row_starts(wrapped);
        let local = offset - start;
        let row = rows.partition_point(|&s| s <= local).saturating_sub(1);
        let end = rows.get(row + 1).copied().unwrap_or(wrapped.len());
        start + rows[row]..start + end
    }

    /// Selection rectangles in window coordinates, one per visual row. A row that wraps
    /// onward is selected to the wrap width, as editors draw a line break inside a selection.
    pub fn selection_quads(
        &self,
        range: Range<usize>,
        origin: Point<Pixels>,
        color: Hsla,
    ) -> Vec<PaintQuad> {
        let mut quads = Vec::new();
        for (index, line) in self.lines.iter().enumerate() {
            let start = self.starts[index];
            let end = start + line.len();
            let (from, to) = (range.start.max(start), range.end.min(end));
            if from >= to {
                continue;
            }
            let rows = row_starts(line);
            for (row, &row_start) in rows.iter().enumerate() {
                let row_end = rows.get(row + 1).copied().unwrap_or(line.len());
                let (a, b) = ((from - start).max(row_start), (to - start).min(row_end));
                if a >= b {
                    continue;
                }
                let Some(left) = line.position_for_index(a, self.line_height) else {
                    continue;
                };
                let wraps_on = b == row_end && row + 1 < rows.len();
                let right = if wraps_on {
                    self.wrap_width
                } else {
                    line.position_for_index(b, self.line_height)
                        .map_or(left.x, |p| p.x)
                };
                let top = origin.y + self.tops[index] + left.y;
                let bounds = Bounds::from_corners(
                    point(origin.x + left.x, top),
                    point(origin.x + right, top + self.line_height),
                );
                quads.push(fill(bounds, color));
            }
        }
        quads
    }
}

/// Byte offsets, within a hard line, where each visual row starts.
fn row_starts(line: &WrappedLine) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(line.wrap_boundaries().iter().map(|boundary| {
        line.unwrapped_layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix].index
    }));
    starts
}

/// The scroll offset that keeps the caret row in view when `caret` is given, and never
/// leaves empty space below the last row.
pub fn scroll_for_caret(
    scroll: f32,
    caret: Option<f32>,
    line_height: f32,
    viewport: f32,
    content: f32,
) -> f32 {
    let max = (content - viewport).max(0.);
    let mut scroll = scroll.clamp(0., max);
    if let Some(top) = caret {
        if top < scroll {
            scroll = top;
        } else if top + line_height > scroll + viewport {
            scroll = top + line_height - viewport;
        }
    }
    scroll.clamp(0., max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, font, size};

    #[test]
    fn scroll_brings_a_caret_below_the_viewport_into_view() {
        assert_eq!(scroll_for_caret(0., Some(300.), 22., 100., 400.), 222.);
    }

    #[test]
    fn scroll_brings_a_caret_above_the_viewport_into_view() {
        assert_eq!(scroll_for_caret(150., Some(40.), 22., 100., 400.), 40.);
    }

    #[test]
    fn scroll_stays_put_without_a_caret_request_and_never_passes_the_content() {
        assert_eq!(scroll_for_caret(50., None, 22., 100., 400.), 50.);
        assert_eq!(scroll_for_caret(500., None, 22., 100., 400.), 300.);
        assert_eq!(scroll_for_caret(30., Some(10.), 22., 100., 60.), 0.);
    }

    #[gpui::test]
    fn inline_layout_maps_multiline_paragraphs_and_pills_accurately(cx: &mut TestAppContext) {
        let text = "Ask @Mara to inspect @project:duwest\n\nand verify crates/ui wrapping across multiple lines.";
        let mara_start = text.find("@Mara").unwrap();
        let mara_end = mara_start + "@Mara".len();
        let proj_start = text.find("@project:duwest").unwrap();
        let proj_end = proj_start + "@project:duwest".len();
        let pills = vec![
            (mara_start..mara_end, size(px(80.), px(20.))),
            (proj_start..proj_end, size(px(110.), px(20.))),
        ];
        let window = cx.add_window(|_, _| gpui::Empty);
        window
            .update(cx, |_, window, _| {
                let layout = InlineLayout::shape(
                    InlineShapeRequest {
                        text,
                        font: font(".SystemUIFont"),
                        font_size: px(14.),
                        line_height: px(20.),
                        color: Hsla::black(),
                        wrap_width: Some(px(220.)),
                        spans: &[],
                        pills: &pills,
                        line_styles: &[],
                    },
                    window,
                );
                assert!(
                    layout.rows.len() >= 4,
                    "wrapping + blank paragraph produces multiple visual rows"
                );
                assert_eq!(layout.offset_for_point(point(px(10.), px(-5.))), 0);
                assert_eq!(
                    layout.offset_for_point(point(px(10.), layout.content_height + px(20.))),
                    text.len()
                );

                // Point inside left half vs right half of @Mara pill snaps to pill boundaries.
                let mara_pos = layout.point_for_offset(mara_start).expect("pill start");
                assert_eq!(
                    layout.offset_for_point(point(mara_pos.x + px(5.), mara_pos.y + px(10.))),
                    mara_start
                );
                assert_eq!(
                    layout.offset_for_point(point(mara_pos.x + px(75.), mara_pos.y + px(10.))),
                    mara_end
                );

                // Selection quads cover text across multiple rows without dropping any row.
                let quads =
                    layout.selection_quads(0..text.len(), point(px(0.), px(0.)), Hsla::red());
                assert!(quads.len() >= 3);
            })
            .unwrap();
    }

    #[gpui::test]
    fn inline_layout_handles_variable_heading_heights_and_indented_wrapped_lists(
        cx: &mut TestAppContext,
    ) {
        let heading = "# Big Heading";
        let list_item = "- This is a long bullet item that wraps onto a continuation visual row";
        let text = format!("{heading}\n{list_item}");
        let list_start = heading.len() + 1;
        let line_styles = vec![
            LineLayoutStyle {
                font_size: Some(px(20.0)),
                line_height: Some(px(30.0)),
                ..Default::default()
            },
            LineLayoutStyle {
                left_indent: px(12.0),
                hanging_indent: px(16.0),
                ..Default::default()
            },
        ];

        let window = cx.add_window(|_, _| gpui::Empty);
        window
            .update(cx, |_, window, _| {
                let layout = InlineLayout::shape(
                    InlineShapeRequest {
                        text: &text,
                        font: font(".SystemUIFont"),
                        font_size: px(14.0),
                        line_height: px(20.0),
                        color: Hsla::black(),
                        wrap_width: Some(px(180.0)),
                        spans: &[],
                        pills: &[],
                        line_styles: &line_styles,
                    },
                    window,
                );

                // First row uses the heading's custom height; list rows start below y = 30.
                assert_eq!(layout.rows[0].height, px(30.0));
                assert_eq!(layout.row_height_for_offset(0), px(30.0));
                assert_eq!(layout.row_height_for_offset(list_start), px(20.0));

                let list_first_row_idx = layout.row_index_for_offset(list_start).unwrap();
                assert!(
                    layout.rows.len() > list_first_row_idx + 1,
                    "list item should wrap onto at least two visual rows"
                );
                let first_list_row = &layout.rows[list_first_row_idx];
                let cont_list_row = &layout.rows[list_first_row_idx + 1];
                assert_eq!(first_list_row.y, px(30.0));
                assert_eq!(first_list_row.left_indent, px(12.0));
                assert_eq!(cont_list_row.left_indent, px(28.0));

                // Cursor positions reflect per-row indent and heading y offset.
                let list_start_pt = layout.point_for_offset(list_start).unwrap();
                assert_eq!(list_start_pt, point(px(12.0), px(30.0)));
                let cont_start_pt = layout.point_for_offset(cont_list_row.byte_start).unwrap();
                assert_eq!(cont_start_pt, point(px(28.0), cont_list_row.y));

                // Hit-testing inside the left indent gutter clamps to that row's byte_start.
                assert_eq!(
                    layout.offset_for_point(point(px(4.0), cont_list_row.y + px(8.0))),
                    cont_list_row.byte_start
                );
                // Hit-testing inside the heading row hits the heading text, not the list.
                let hit_heading = layout.offset_for_point(point(px(20.0), px(15.0)));
                assert!(hit_heading <= heading.len());
            })
            .unwrap();
    }
}
