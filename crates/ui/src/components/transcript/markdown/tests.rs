//! The inline markdown subset: what the parser makes of emphasis, code and links, and the styled runs the renderer gives
//! each span.

use gpui::{FontStyle, FontWeight, Hsla, TextRun};

use super::inline::{Span, Style, spans};
use super::render::text_runs;
use crate::text_preferences::monospace_family;
use crate::theme::Theme;
use crate::tokens::{Appearance, Palette, TYPE_CHAT};

fn plain(text: &str) -> Span {
    styled(text, Style::default())
}

fn styled(text: &str, style: Style) -> Span {
    Span {
        text: text.to_owned(),
        style,
    }
}

fn bold() -> Style {
    Style {
        bold: true,
        ..Style::default()
    }
}

fn italic() -> Style {
    Style {
        italic: true,
        ..Style::default()
    }
}

fn code() -> Style {
    Style {
        code: true,
        ..Style::default()
    }
}

fn link() -> Style {
    Style {
        link: true,
        ..Style::default()
    }
}

fn palette() -> Palette {
    Theme::new(Appearance::Light).palette
}

fn ink() -> Hsla {
    Hsla::from(palette().text.primary)
}

fn runs_of(source: &str) -> Vec<TextRun> {
    text_runs(&spans(source), TYPE_CHAT, ink(), palette()).1
}

#[test]
fn bold_italic_and_inline_code_are_separate_spans() {
    assert_eq!(
        spans("**Sentipensantes** and *soft* and `code`"),
        [
            styled("Sentipensantes", bold()),
            plain(" and "),
            styled("soft", italic()),
            plain(" and "),
            styled("code", code()),
        ]
    );
}

#[test]
fn a_partial_marker_stays_literal_until_it_closes() {
    assert_eq!(spans("Hello **wor"), [plain("Hello **wor")]);
    assert_eq!(
        spans("Hello **world**"),
        [plain("Hello "), styled("world", bold())]
    );
}

#[test]
fn a_link_keeps_its_label_as_a_link_span_and_drops_its_address() {
    assert_eq!(
        spans("see [the docs](https://example.com) now"),
        [plain("see "), styled("the docs", link()), plain(" now")]
    );
}

#[test]
fn underscores_inside_a_word_are_not_emphasis() {
    assert_eq!(
        spans("use snake_case_names here"),
        [plain("use snake_case_names here")]
    );
}

#[test]
fn escaped_markers_are_literal() {
    assert_eq!(spans(r"\*not bold\*"), [plain("*not bold*")]);
}

#[test]
fn a_bold_span_is_a_semibold_run() {
    let runs = runs_of("**Sentipensantes**");
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].font.weight, FontWeight(600.0));
    assert_eq!(runs[0].font.style, FontStyle::Normal);
}

#[test]
fn an_italic_span_is_an_italic_run() {
    let runs = runs_of("*soft*");
    assert_eq!(runs[0].font.style, FontStyle::Italic);
}

#[test]
fn inline_code_is_a_mono_run_on_the_sunken_fill() {
    let runs = runs_of("`code`");
    assert_eq!(runs[0].font.family, monospace_family());
    assert_eq!(
        runs[0].background_color,
        Some(Hsla::from(palette().surface.sunken))
    );
}

#[test]
fn a_link_run_is_accent_coloured_and_underlined() {
    let runs = runs_of("[docs](https://example.com)");
    assert_eq!(runs[0].color, Hsla::from(palette().accent.fg));
    assert!(runs[0].underline.is_some());
}

#[test]
fn runs_cover_the_whole_text_in_order() {
    let source = "Read **two** files: `a.rs` [docs](u)";
    let (text, runs) = text_runs(&spans(source), TYPE_CHAT, ink(), palette());
    let joined: String = spans(source)
        .iter()
        .map(|span| span.text.as_str())
        .collect();
    assert_eq!(text.as_ref(), joined.as_str());
    assert_eq!(runs.iter().map(|run| run.len).sum::<usize>(), text.len());
}
