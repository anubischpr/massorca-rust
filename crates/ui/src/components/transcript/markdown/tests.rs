//! The markdown subset: what the parser makes of each construct, and the styled runs the renderer gives each span.

use gpui::{FontStyle, FontWeight, Hsla, SharedString, TextRun};

use super::inline::{Span, Style, spans};
use super::parse::{Block, Item, blocks};
use super::prose_cache::{ProseCache, parses_on_this_thread};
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

fn item(number: Option<u32>, blocks: Vec<Block>) -> Item {
    Item { number, blocks }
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
fn plain_text_is_one_unstyled_paragraph() {
    assert_eq!(
        blocks("Reading the parser now."),
        [Block::Paragraph(vec![plain("Reading the parser now.")])]
    );
}

#[test]
fn headings_keep_their_level_and_their_inline_spans() {
    assert_eq!(
        blocks("## Archivos principales"),
        [Block::Heading {
            level: 2,
            spans: vec![plain("Archivos principales")],
        }]
    );
    assert_eq!(
        blocks("### `propuesta-duwest.html` (42 KB) ###"),
        [Block::Heading {
            level: 3,
            spans: vec![styled("propuesta-duwest.html", code()), plain(" (42 KB)")],
        }]
    );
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
fn a_fenced_block_keeps_its_text_and_language_and_is_not_read_as_markdown() {
    let source = "```rust\nfn main() {\n    *x = `1`;\n}\n```";
    assert_eq!(
        blocks(source),
        [Block::Code {
            language: Some("rust".to_owned()),
            text: "fn main() {\n    *x = `1`;\n}".to_owned(),
        }]
    );
}

#[test]
fn an_unclosed_fence_runs_to_the_end_while_text_streams_in() {
    assert_eq!(
        blocks("```\nlet a = 1;"),
        [Block::Code {
            language: None,
            text: "let a = 1;".to_owned(),
        }]
    );
    assert_eq!(
        blocks("```"),
        [Block::Code {
            language: None,
            text: String::new(),
        }]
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
fn nested_lists_keep_their_items_and_numbers() {
    let source = "1. first\n   - inner a\n   - inner b\n2. second";
    assert_eq!(
        blocks(source),
        [Block::List {
            ordered: true,
            items: vec![
                item(
                    Some(1),
                    vec![
                        Block::Paragraph(vec![plain("first")]),
                        Block::List {
                            ordered: false,
                            items: vec![
                                item(None, vec![Block::Paragraph(vec![plain("inner a")])]),
                                item(None, vec![Block::Paragraph(vec![plain("inner b")])]),
                            ],
                        },
                    ],
                ),
                item(Some(2), vec![Block::Paragraph(vec![plain("second")])]),
            ],
        }]
    );
}

#[test]
fn a_continuation_line_belongs_to_its_list_item() {
    assert_eq!(
        blocks("- one\n  more words"),
        [Block::List {
            ordered: false,
            items: vec![item(
                None,
                vec![Block::Paragraph(vec![plain("one\nmore words")])]
            )],
        }]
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
fn a_table_splits_its_header_and_rows_into_cells() {
    let source = "| Name | Size |\n|---|---|\n| a.html | 42 KB |";
    assert_eq!(
        blocks(source),
        [Block::Table {
            header: vec![vec![plain("Name")], vec![plain("Size")]],
            rows: vec![vec![vec![plain("a.html")], vec![plain("42 KB")]]],
        }]
    );
}

#[test]
fn a_block_quote_holds_blocks_of_its_own() {
    assert_eq!(
        blocks("> note\n> - item"),
        [Block::Quote(vec![
            Block::Paragraph(vec![plain("note")]),
            Block::List {
                ordered: false,
                items: vec![item(None, vec![Block::Paragraph(vec![plain("item")])])],
            },
        ])]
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
fn three_dashes_on_their_own_line_are_a_rule() {
    assert_eq!(
        blocks("above\n\n---\n\nbelow"),
        [
            Block::Paragraph(vec![plain("above")]),
            Block::Rule,
            Block::Paragraph(vec![plain("below")]),
        ]
    );
}

#[test]
fn a_line_break_inside_a_paragraph_is_kept() {
    assert_eq!(
        blocks("first line\nsecond line"),
        [Block::Paragraph(vec![plain("first line\nsecond line")])]
    );
}

#[test]
fn a_blank_line_separates_paragraphs() {
    assert_eq!(
        blocks("a\n\nb"),
        [
            Block::Paragraph(vec![plain("a")]),
            Block::Paragraph(vec![plain("b")]),
        ]
    );
}

#[test]
fn every_prefix_of_a_message_parses_while_it_streams_in() {
    let message = "## Plan\n\nRead **two** files:\n- `a.rs` with [docs](https://x.y)\n  1. nested\n\n> quoted\n\n| k | v |\n|---|---|\n| a | b |\n\n```rust\nfn f() {}\n```\n";
    for (end, _) in message.char_indices() {
        let _ = blocks(&message[..end]);
        let _ = spans(&message[..end]);
    }
    assert_eq!(blocks(message).len(), 6);
    assert!(matches!(blocks(message).last(), Some(Block::Code { .. })));
}

#[test]
fn earlier_blocks_do_not_change_as_more_text_streams_in() {
    let before = blocks("## Plan\n\nFirst paragraph.");
    let after = blocks("## Plan\n\nFirst paragraph.\n\nSecond, still arriving **bo");
    assert!(!before.is_empty());
    assert_eq!(&after[..before.len()], &before[..]);
}

#[test]
fn a_bold_span_is_a_bold_run() {
    let runs = runs_of("**Sentipensantes**");
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].font.weight, FontWeight(700.0));
    assert_eq!(runs[0].font.style, FontStyle::Normal);
}

#[test]
fn an_italic_span_is_an_italic_run() {
    let runs = runs_of("*soft*");
    assert_eq!(runs[0].font.style, FontStyle::Italic);
}

#[test]
fn inline_code_is_a_mono_run_on_the_selected_raised_fill() {
    let runs = runs_of("`code`");
    assert_eq!(runs[0].font.family, monospace_family());
    assert_eq!(
        runs[0].background_color,
        Some(Hsla::from(palette().fill.selected_raised))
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

#[test]
fn the_same_text_of_a_row_is_parsed_once() {
    let cache = ProseCache::default();
    let answer: SharedString = "answer".into();
    let before = parses_on_this_thread();
    cache.blocks(&answer, "## Plan\n\nSome **text**.");
    cache.blocks(&answer, "## Plan\n\nSome **text**.");
    assert_eq!(parses_on_this_thread() - before, 1);
}

#[test]
fn a_changed_text_is_parsed_again_but_a_repeat_is_not() {
    let cache = ProseCache::default();
    let answer: SharedString = "answer".into();
    let before = parses_on_this_thread();
    cache.blocks(&answer, "abc");
    cache.blocks(&answer, "abc");
    cache.blocks(&answer, "xyz");
    cache.blocks(&answer, "xyz, grown");
    assert_eq!(parses_on_this_thread() - before, 3);
}

#[test]
fn each_row_keeps_its_own_blocks() {
    let cache = ProseCache::default();
    let answer: SharedString = "answer".into();
    let other: SharedString = "other".into();
    let before = parses_on_this_thread();
    cache.blocks(&answer, "same");
    cache.blocks(&other, "same");
    cache.blocks(&answer, "same");
    cache.blocks(&other, "same");
    assert_eq!(parses_on_this_thread() - before, 2);
}

#[test]
fn nested_three_backtick_fence_does_not_close_outer_four_backtick_container() {
    let md = concat!(
        "````markdown\n",
        "Keep updating the native block:\n\n",
        "```massorca-checklist\n",
        "- [ ] Recover base\n",
        "```\n\n",
        "Update it during execution.\n",
        "## 9. TESTS\n",
        "````\n\n",
        "Outside prose."
    );
    let parsed = blocks(md);
    assert_eq!(parsed.len(), 2);
    let Block::Code { language, text } = &parsed[0] else {
        panic!("expected outer code block, got {parsed:?}");
    };
    assert_eq!(language.as_deref(), Some("markdown"));
    assert!(text.contains("```massorca-checklist"));
    assert!(text.contains("Update it during execution."));
    assert!(text.contains("## 9. TESTS"));
    assert!(matches!(parsed[1], Block::Paragraph(_)));
}
