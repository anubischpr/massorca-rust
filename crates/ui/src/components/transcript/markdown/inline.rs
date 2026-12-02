//! Inline markdown: the styled spans of one run of text, such as emphasis, code and links. Pure text, no drawing.

/// A run of text that shares one style.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

/// The inline styles of a span. A link keeps its label; its address is not shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub link: bool,
}

/// The styled spans of one run of inline text.
pub fn spans(text: &str) -> Vec<Span> {
    let mut out = Vec::new();
    push_spans(text, Style::default(), &mut out);
    out
}

fn push_spans(mut text: &str, style: Style, out: &mut Vec<Span>) {
    let mut plain = String::new();
    while let Some(c) = text.chars().next() {
        if c == '\\'
            && let Some(escaped) = text[1..].chars().next().filter(char::is_ascii_punctuation)
        {
            plain.push(escaped);
            text = &text[1 + escaped.len_utf8()..];
        } else if c == '`' {
            let ticks = run_len(text, '`');
            if let Some(end) = closing_ticks(&text[ticks..], ticks) {
                flush(&mut plain, style, out);
                let code = trim_code(&text[ticks..ticks + end]);
                out.push(Span {
                    text: code.to_owned(),
                    style: Style {
                        code: true,
                        ..style
                    },
                });
                text = &text[ticks + end + ticks..];
            } else {
                plain.push_str(&text[..ticks]);
                text = &text[ticks..];
            }
        } else if let Some((label, after)) = link_at(text) {
            flush(&mut plain, style, out);
            let inner = if text.starts_with('!') {
                style
            } else {
                Style {
                    link: true,
                    ..style
                }
            };
            push_spans(label, inner, out);
            text = after;
        } else if c == '*' || c == '_' {
            let run = run_len(text, c);
            match emphasis_end(text, c, run, &plain) {
                Some(end) if run <= 2 => {
                    flush(&mut plain, style, out);
                    let emphasis = if run == 2 {
                        Style {
                            bold: true,
                            ..style
                        }
                    } else {
                        Style {
                            italic: true,
                            ..style
                        }
                    };
                    push_spans(&text[run..end], emphasis, out);
                    text = &text[end + run..];
                }
                _ => {
                    plain.push_str(&text[..run]);
                    text = &text[run..];
                }
            }
        } else {
            plain.push(c);
            text = &text[c.len_utf8()..];
        }
    }
    flush(&mut plain, style, out);
}

fn flush(plain: &mut String, style: Style, out: &mut Vec<Span>) {
    if !plain.is_empty() {
        out.push(Span {
            text: std::mem::take(plain),
            style,
        });
    }
}

/// How many `c` start `text`.
fn run_len(text: &str, c: char) -> usize {
    text.chars().take_while(|x| *x == c).count()
}

/// The byte index in `body` where the next run of exactly `ticks` backticks starts.
fn closing_ticks(body: &str, ticks: usize) -> Option<usize> {
    let mut index = 0;
    while let Some(c) = body[index..].chars().next() {
        if c == '`' {
            let run = run_len(&body[index..], '`');
            if run == ticks {
                return Some(index);
            }
            index += run;
        } else {
            index += c.len_utf8();
        }
    }
    None
}

/// A code span drops one space from each side when both are there, so `` ` a ` `` is `a`.
fn trim_code(code: &str) -> &str {
    if code.len() >= 2 && code.starts_with(' ') && code.ends_with(' ') && !code.trim().is_empty() {
        &code[1..code.len() - 1]
    } else {
        code
    }
}

/// A link `[label](address)`, or an image `![label](address)`, at the start of `text`: its label and what follows it.
fn link_at(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix('!').unwrap_or(text);
    let labelled = rest.strip_prefix('[')?;
    let close = labelled.find(']')?;
    let address = labelled[close + 1..].strip_prefix('(')?;
    let end = address.find(')')?;
    Some((&labelled[..close], &address[end + 1..]))
}

/// Where the closing run of `run` delimiters `delimiter` for the opener at the start of `text` begins, if it has one.
fn emphasis_end(text: &str, delimiter: char, run: usize, before: &str) -> Option<usize> {
    let opener_ok = delimiter == '*'
        || !before
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric);
    let body = &text[run..];
    let first = body.chars().next()?;
    if !opener_ok || first.is_whitespace() {
        return None;
    }
    let mut index = 0;
    while let Some(c) = body[index..].chars().next() {
        if c == delimiter {
            let closing = run_len(&body[index..], delimiter);
            let after_space = body[..index]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
            let followed_by_word = delimiter == '_'
                && body[index + closing..]
                    .chars()
                    .next()
                    .is_some_and(char::is_alphanumeric);
            if closing == run && !after_space && !followed_by_word {
                return Some(run + index);
            }
            index += closing;
        } else {
            index += c.len_utf8();
        }
    }
    None
}
