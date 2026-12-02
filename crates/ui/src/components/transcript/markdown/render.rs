//! Draws agent prose as styled runs: each paragraph is one `StyledText` whose runs carry the spans' styles, in the chat
//! type scale and the palette.

use gpui::prelude::*;
use gpui::{
    AnyElement, Font, FontStyle, FontWeight, Hsla, SharedString, StyledText, TextRun,
    UnderlineStyle, div, font, px,
};

use super::inline::{Span, Style, spans};
use crate::text_preferences::{interface_family, monospace_family};
use crate::theme::TextStyled;
use crate::tokens::{FontFamily, Palette, TYPE_CHAT, TextStyleToken};

/// The markdown source drawn as styled text in the chat style.
pub(in crate::components::transcript) fn render_markdown(source: &str, p: Palette) -> AnyElement {
    span_text(&spans(source), TYPE_CHAT, Hsla::from(p.text.primary), p)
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
