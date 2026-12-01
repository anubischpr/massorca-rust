//! Inline tokens of the text area: a picked mention is one character in the buffer, drawn as a
//! chip, sent as its wire text and copied as its plain text. The buffer keeps the character;
//! [`TokenSpan`] maps buffer offsets to the shaped text, where the chip shows its label.

use std::fmt;
use std::ops::Range;
use std::rc::Rc;

use gpui::{AnyElement, SharedString};

/// Blank space before a chip's label, wide enough for the 16 px icon that paints in it.
const ICON_SLOT: &str = "      ";
/// Blank space after a chip's label.
const CHIP_TAIL: &str = "  ";
/// The first private-use character; token `n` of an area uses `FIRST_GLYPH + n`.
const FIRST_GLYPH: u32 = 0xE000;
/// The private-use characters available to one area.
const GLYPH_LIMIT: u32 = 6400;

/// Builds a chip's icon each time the text area paints it.
#[derive(Clone)]
pub struct TokenIcon(Rc<dyn Fn() -> AnyElement>);

impl TokenIcon {
    pub fn new(build: impl Fn() -> AnyElement + 'static) -> Self {
        Self(Rc::new(build))
    }

    pub(crate) fn build(&self) -> AnyElement {
        (self.0)()
    }
}

impl fmt::Debug for TokenIcon {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TokenIcon")
    }
}

/// One inline token: its chip label, the text the message carries and the text Copy gives.
#[derive(Clone, Debug)]
pub struct InlineToken {
    pub label: SharedString,
    /// The text the message carries in its place. Empty when the token travels another way, as a file does.
    pub wire: SharedString,
    /// The plain text Copy writes, such as `@Claude`.
    pub copy: SharedString,
    pub icon: Option<TokenIcon>,
    /// The file the token attaches, for a file mention; read back by `TextArea::attachments`.
    pub attachment: Option<SharedString>,
}

impl InlineToken {
    pub fn new(
        label: impl Into<SharedString>,
        wire: impl Into<SharedString>,
        copy: impl Into<SharedString>,
    ) -> Self {
        Self {
            label: label.into(),
            wire: wire.into(),
            copy: copy.into(),
            icon: None,
            attachment: None,
        }
    }

    pub fn icon(mut self, icon: TokenIcon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn attachment(mut self, path: impl Into<SharedString>) -> Self {
        self.attachment = Some(path.into());
        self
    }
}

/// Where one token sits: its buffer range (one character) and its range in the shaped text.
#[derive(Clone, Debug)]
pub(crate) struct TokenSpan {
    pub(crate) buffer: Range<usize>,
    pub(crate) display: Range<usize>,
    pub(crate) icon: Option<TokenIcon>,
}

/// The private-use character for the next token of an area, or `None` once they run out.
pub(crate) fn next_glyph(issued: usize) -> Option<char> {
    let index = u32::try_from(issued)
        .ok()
        .filter(|index| *index < GLYPH_LIMIT)?;
    char::from_u32(FIRST_GLYPH + index)
}

/// The shaped text of `text`: each token character becomes its chip's label, and the spans
/// say where each chip sits.
pub(crate) fn display_for(text: &str, tokens: &[(char, InlineToken)]) -> (String, Vec<TokenSpan>) {
    let mut shaped = String::with_capacity(text.len());
    let mut spans = Vec::new();
    for (start, character) in text.char_indices() {
        let end = start + character.len_utf8();
        match tokens.iter().find(|(glyph, _)| *glyph == character) {
            Some((_, token)) => {
                let display_start = shaped.len();
                shaped.push_str(ICON_SLOT);
                shaped.push_str(&token.label);
                shaped.push_str(CHIP_TAIL);
                spans.push(TokenSpan {
                    buffer: start..end,
                    display: display_start..shaped.len(),
                    icon: token.icon.clone(),
                });
            }
            None => shaped.push(character),
        }
    }
    (shaped, spans)
}

/// The shaped offset of a buffer offset. An offset inside a token's character maps to its end.
pub(crate) fn display_offset(spans: &[TokenSpan], offset: usize) -> usize {
    let mut shift = 0isize;
    for span in spans {
        if offset <= span.buffer.start {
            break;
        }
        if offset < span.buffer.end {
            return span.display.end;
        }
        shift = span.display.end as isize - span.buffer.end as isize;
    }
    (offset as isize + shift) as usize
}

/// The buffer offset of a shaped offset. A click inside a chip places the caret after it.
pub(crate) fn buffer_offset(spans: &[TokenSpan], offset: usize) -> usize {
    let mut shift = 0isize;
    for span in spans {
        if offset <= span.display.start {
            break;
        }
        if offset < span.display.end {
            return span.buffer.end;
        }
        shift = span.buffer.end as isize - span.display.end as isize;
    }
    (offset as isize + shift) as usize
}

/// `text` with each token character replaced by the text `pick` chooses for its token.
pub(crate) fn expand(
    text: &str,
    tokens: &[(char, InlineToken)],
    pick: impl Fn(&InlineToken) -> &str,
) -> String {
    text.chars()
        .fold(String::with_capacity(text.len()), |mut out, character| {
            match tokens.iter().find(|(glyph, _)| *glyph == character) {
                Some((_, token)) => out.push_str(pick(token)),
                None => out.push(character),
            }
            out
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(label: &str) -> InlineToken {
        InlineToken::new(label, format!("@{label}"), format!("@{label}"))
    }

    fn glyph_tokens() -> Vec<(char, InlineToken)> {
        vec![(next_glyph(0).expect("a glyph"), token("Claude"))]
    }

    #[test]
    fn a_token_is_one_buffer_character_shown_as_its_label() {
        let glyph = next_glyph(0).expect("a glyph");
        let text = format!("a{glyph}b");
        let (shaped, spans) = display_for(&text, &glyph_tokens());
        assert_eq!(shaped, format!("a{ICON_SLOT}Claude{CHIP_TAIL}b"));
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].buffer, 1..1 + glyph.len_utf8());
        assert_eq!(
            &shaped[spans[0].display.clone()],
            format!("{ICON_SLOT}Claude{CHIP_TAIL}")
        );
    }

    #[test]
    fn offsets_around_a_token_map_to_its_edges() {
        let glyph = next_glyph(0).expect("a glyph");
        let (_, spans) = display_for(&format!("a{glyph}b"), &glyph_tokens());
        let chip = spans[0].display.clone();
        assert_eq!(display_offset(&spans, 0), 0);
        assert_eq!(display_offset(&spans, 1), 1, "before the token");
        assert_eq!(
            display_offset(&spans, 1 + glyph.len_utf8()),
            chip.end,
            "after the token"
        );
        assert_eq!(buffer_offset(&spans, 1), 1);
        assert_eq!(
            buffer_offset(&spans, chip.start + 3),
            1 + glyph.len_utf8(),
            "a click inside the chip"
        );
        assert_eq!(
            buffer_offset(&spans, chip.end + 1),
            1 + glyph.len_utf8() + 1
        );
    }

    #[test]
    fn sent_and_copied_text_carry_each_tokens_own_text() {
        let glyph = next_glyph(0).expect("a glyph");
        let tokens = vec![(
            glyph,
            InlineToken::new("Fix the build", "@Fix the build", "@Fix the build"),
        )];
        let text = format!("ask {glyph} now");
        assert_eq!(
            expand(&text, &tokens, |t| t.wire.as_ref()),
            "ask @Fix the build now"
        );
        let file = vec![(
            glyph,
            InlineToken::new("Composer.md", "", "@docs/Composer.md"),
        )];
        assert_eq!(
            expand(&text, &file, |t| t.wire.as_ref()),
            "ask  now",
            "a file travels as an attachment"
        );
        assert_eq!(
            expand(&text, &file, |t| t.copy.as_ref()),
            "ask @docs/Composer.md now"
        );
    }

    #[test]
    fn glyphs_are_distinct_and_run_out_at_the_limit() {
        assert_ne!(next_glyph(0), next_glyph(1));
        assert!(next_glyph(GLYPH_LIMIT as usize).is_none());
    }
}
