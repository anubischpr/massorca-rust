//! Draws parsed markdown: each block is an element, and each paragraph is one `StyledText` whose runs carry the spans'
//! styles, in the chat type scale and the palette.

use gpui::prelude::*;
use gpui::{
    AnyElement, Font, FontStyle, FontWeight, Hsla, SharedString, StyledText, TextRun,
    UnderlineStyle, div, font, px,
};

use super::inline::{Span, Style};
use super::parse::{Block, Item};
use super::prose_cache::ProseCache;
use crate::components::transcript::cards::caption;
use crate::text_preferences::{interface_family, monospace_family};
use crate::theme::TextStyled;
use crate::tokens::{
    FontFamily, Palette, RADIUS_MD, RADIUS_SM, SPACE_1, SPACE_2, SPACE_3, SPACE_4,
    TYPE_BODY_STRONG, TYPE_CHAT, TYPE_LABEL, TYPE_MONO, TYPE_TITLE_SM, TextStyleToken,
};

/// A prose row drawn from its cached blocks, which are parsed again only when the row's text changes.
pub(in crate::components::transcript) fn render_prose(
    cache: &ProseCache,
    id: &SharedString,
    text: &str,
    p: Palette,
) -> AnyElement {
    render_blocks(&cache.blocks(id, text), p)
}

/// The blocks of one message as a column of elements.
fn render_blocks(blocks: &[Block], p: Palette) -> AnyElement {
    let ink = Hsla::from(p.text.primary);
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .children(blocks.iter().map(|block| block_element(block, ink, p)))
        .into_any_element()
}

fn block_element(block: &Block, ink: Hsla, p: Palette) -> AnyElement {
    match block {
        Block::Paragraph(spans) => span_text(spans, TYPE_CHAT, ink, p),
        Block::Heading { level, spans } => {
            let token = if *level == 1 {
                TYPE_TITLE_SM
            } else {
                TYPE_BODY_STRONG
            };
            span_text(spans, token, ink, p)
        }
        Block::Code { language, text } => code_block(language.as_deref(), text, p),
        Block::List { ordered, items } => list(*ordered, items, ink, p),
        Block::Quote(inner) => quote(inner, p),
        Block::Table { header, rows } => table(header, rows, p),
        Block::Rule => div().h(px(1.0)).bg(p.border.subtle).into_any_element(),
    }
}

/// One paragraph of inline text as a single `StyledText`, in `token`'s type.
fn span_text(spans: &[Span], token: TextStyleToken, ink: Hsla, p: Palette) -> AnyElement {
    let (text, runs) = text_runs(spans, token, ink, p);
    if runs.is_empty() {
        return div().into_any_element();
    }
    div()
        .text_style(token)
        .text_color(ink)
        .child(StyledText::new(text).with_runs(runs))
        .into_any_element()
}

/// The text of `spans` joined, with one run per span. A run's family follows its style and the token, its weight is
/// semibold when bold, and a link takes the accent colour and an underline.
pub(super) fn text_runs(
    spans: &[Span],
    token: TextStyleToken,
    ink: Hsla,
    p: Palette,
) -> (SharedString, Vec<TextRun>) {
    let accent = Hsla::from(p.accent.fg);
    let mut text = String::new();
    let mut runs = Vec::new();
    for span in spans.iter().filter(|span| !span.text.is_empty()) {
        text.push_str(&span.text);
        runs.push(TextRun {
            len: span.text.len(),
            font: run_font(span.style, token),
            color: if span.style.link { accent } else { ink },
            background_color: span.style.code.then(|| Hsla::from(p.surface.sunken)),
            underline: span.style.link.then(|| UnderlineStyle {
                thickness: px(1.0),
                color: Some(accent),
                wavy: false,
            }),
            strikethrough: None,
        });
    }
    (SharedString::from(text), runs)
}

fn run_font(style: Style, token: TextStyleToken) -> Font {
    let mono = style.code || token.family == FontFamily::Mono;
    Font {
        weight: if style.bold {
            FontWeight(600.0)
        } else {
            FontWeight(f32::from(token.weight))
        },
        style: if style.italic {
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

/// A fenced block: an optional language caption over its verbatim text in mono, on a sunken well.
fn code_block(language: Option<&str>, text: &str, p: Palette) -> AnyElement {
    let body = Span {
        text: text.to_owned(),
        style: Style::default(),
    };
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .p(px(SPACE_3))
        .rounded(px(RADIUS_MD))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.sunken)
        .when_some(language, |well, language| well.child(caption(language, p)))
        .child(span_text(
            std::slice::from_ref(&body),
            TYPE_MONO,
            Hsla::from(p.text.primary),
            p,
        ))
        .into_any_element()
}

/// A list: each item's marker (a bullet or its number) beside its blocks, indented under the list.
fn list(ordered: bool, items: &[Item], ink: Hsla, p: Palette) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .pl(px(SPACE_4))
        .children(items.iter().enumerate().map(|(index, item)| {
            let marker = if ordered {
                let number = item
                    .number
                    .unwrap_or_else(|| u32::try_from(index + 1).unwrap_or(u32::MAX));
                format!("{number}.")
            } else {
                "•".to_owned()
            };
            div()
                .flex()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .flex_none()
                        .min_w(px(SPACE_4))
                        .text_style(TYPE_CHAT)
                        .text_color(p.text.secondary)
                        .child(SharedString::from(marker)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_1))
                        .children(item.blocks.iter().map(|block| block_element(block, ink, p))),
                )
                .into_any_element()
        }))
        .into_any_element()
}

/// A block quote: a 2 px rule on the left, and its blocks in the secondary text colour.
fn quote(blocks: &[Block], p: Palette) -> AnyElement {
    let ink = Hsla::from(p.text.secondary);
    div()
        .flex()
        .gap(px(SPACE_3))
        .child(div().w(px(2.0)).flex_none().bg(p.border.strong))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .children(blocks.iter().map(|block| block_element(block, ink, p))),
        )
        .into_any_element()
}

/// A table: its header and rows in a bordered grid, each cell wrapping within its column.
fn table(header: &[Vec<Span>], rows: &[Vec<Vec<Span>>], p: Palette) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(RADIUS_SM))
        .border_1()
        .border_color(p.border.subtle)
        .child(table_row(header, true, p))
        .children(rows.iter().map(|row| table_row(row, false, p)))
        .into_any_element()
}

fn table_row(cells: &[Vec<Span>], header: bool, p: Palette) -> AnyElement {
    let (token, ink) = if header {
        (TYPE_LABEL, Hsla::from(p.text.secondary))
    } else {
        (TYPE_CHAT, Hsla::from(p.text.primary))
    };
    div()
        .flex()
        .border_b_1()
        .border_color(p.border.subtle)
        .children(cells.iter().map(|cell| {
            div()
                .flex_1()
                .min_w_0()
                .p(px(SPACE_2))
                .child(span_text(cell, token, ink, p))
        }))
        .into_any_element()
}
