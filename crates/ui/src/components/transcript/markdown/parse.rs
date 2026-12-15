//! Markdown source as blocks: headings, paragraphs, fenced code, lists, quotes, tables and rules. Pure text, no drawing.

use super::inline::{Span, spans};

/// One block of a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Heading {
        level: u8,
        spans: Vec<Span>,
    },
    Paragraph(Vec<Span>),
    /// A fenced block: its text is kept verbatim and never read as markdown.
    Code {
        language: Option<String>,
        text: String,
    },
    List {
        ordered: bool,
        items: Vec<Item>,
    },
    Quote(Vec<Block>),
    Table {
        header: Vec<Vec<Span>>,
        rows: Vec<Vec<Vec<Span>>>,
    },
    Rule,
}

/// One list item: its number as written (ordered lists) and its blocks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub number: Option<u32>,
    pub blocks: Vec<Block>,
}

/// The blocks of `source`, in order. An unclosed fence runs to the end and a partial marker stays literal, so a message
/// that is still streaming parses like a finished one.
pub fn blocks(source: &str) -> Vec<Block> {
    let lines: Vec<&str> = source.lines().collect();
    parse_lines(&lines)
}

fn parse_lines(lines: &[&str]) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty() {
            i += 1;
        } else if let Some((marker, open_len, language)) = fence_open(line) {
            let start = i + 1;
            i = start;
            while i < lines.len() && !is_fence_close(lines[i], marker, open_len) {
                i += 1;
            }
            let text = lines[start..i].join("\n");
            blocks.push(Block::Code { language, text });
            i += 1; // the closing fence, or one past the end
        } else if let Some((level, text)) = heading(line) {
            blocks.push(Block::Heading {
                level,
                spans: spans(text),
            });
            i += 1;
        } else if is_rule(line) {
            blocks.push(Block::Rule);
            i += 1;
        } else if is_quote(line) {
            let inner: Vec<&str> = lines[i..]
                .iter()
                .take_while(|line| is_quote(line))
                .map(|line| strip_quote(line))
                .collect();
            i += inner.len();
            blocks.push(Block::Quote(parse_lines(&inner)));
        } else if is_table_start(lines, i) {
            let (block, next) = table_at(lines, i);
            blocks.push(block);
            i = next;
        } else if let Some(first) = list_line(line) {
            let (block, next) = list_at(lines, i, first);
            blocks.push(block);
            i = next;
        } else {
            let start = i;
            i += 1;
            while i < lines.len() && !lines[i].trim().is_empty() && !starts_block(lines, i) {
                i += 1;
            }
            let text: Vec<&str> = lines[start..i].iter().map(|line| line.trim()).collect();
            blocks.push(Block::Paragraph(spans(&text.join("\n"))));
        }
    }
    blocks
}

/// Whether the line at `i` begins a block, which ends a paragraph before it.
fn starts_block(lines: &[&str], i: usize) -> bool {
    let line = lines[i];
    fence_open(line).is_some()
        || heading(line).is_some()
        || is_rule(line)
        || is_quote(line)
        || is_table_start(lines, i)
        || list_line(line).is_some()
}

/// The fence character, run length, and info string of an opening code fence (``` or ~~~).
fn fence_open(line: &str) -> Option<(char, usize, Option<String>)> {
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

fn is_fence_close(line: &str, marker: char, open_len: usize) -> bool {
    let trimmed = line.trim();
    trimmed.len() >= open_len && trimmed.chars().all(|c| c == marker)
}

/// The level and text of an ATX heading (`## Title`).
fn heading(line: &str) -> Option<(u8, &str)> {
    let trimmed = line.trim_start();
    let level = trimmed.bytes().take_while(|b| *b == b'#').count();
    let rest = &trimmed[level..];
    if !(1..=6).contains(&level) || !(rest.is_empty() || rest.starts_with(' ')) {
        return None;
    }
    Some((level as u8, strip_closing_hashes(rest.trim())))
}

/// `Title ##` is `Title`, but `C#` keeps its hash.
fn strip_closing_hashes(text: &str) -> &str {
    let body = text.trim_end_matches('#');
    if body.len() < text.len() && (body.is_empty() || body.ends_with(' ')) {
        body.trim_end()
    } else {
        text
    }
}

/// A thematic break: three or more of `-`, `*` or `_` on one line, spaces allowed between them.
fn is_rule(line: &str) -> bool {
    let mut marks = line.chars().filter(|c| !c.is_whitespace());
    let Some(first) = marks.next() else {
        return false;
    };
    matches!(first, '-' | '*' | '_') && marks.clone().count() >= 2 && marks.all(|c| c == first)
}

fn is_quote(line: &str) -> bool {
    line.trim_start().starts_with('>')
}

fn strip_quote(line: &str) -> &str {
    let rest = line.trim_start().strip_prefix('>').unwrap_or(line);
    rest.strip_prefix(' ').unwrap_or(rest)
}

/// Whether a table header sits at `i`: a line with a pipe, over a `|---|` delimiter row.
fn is_table_start(lines: &[&str], i: usize) -> bool {
    lines[i].contains('|') && lines.get(i + 1).is_some_and(|next| is_delimiter_row(next))
}

fn is_delimiter_row(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.contains('|')
        && trimmed.contains('-')
        && trimmed.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

/// The table at `start` and the index after its last row.
fn table_at(lines: &[&str], start: usize) -> (Block, usize) {
    let header = split_cells(lines[start]);
    let mut next = start + 2;
    let mut rows = Vec::new();
    while next < lines.len() && lines[next].contains('|') && !lines[next].trim().is_empty() {
        rows.push(split_cells(lines[next]));
        next += 1;
    }
    (Block::Table { header, rows }, next)
}

/// The cells of one table row; an escaped pipe stays inside its cell.
fn split_cells(line: &str) -> Vec<Vec<Span>> {
    let trimmed = line.trim();
    let inner = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    unescaped_pipes(inner)
        .into_iter()
        .map(|cell| spans(cell.trim()))
        .collect()
}

fn unescaped_pipes(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut cells = Vec::new();
    let mut start = 0;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'|' && (index == 0 || bytes[index - 1] != b'\\') {
            cells.push(&text[start..index]);
            start = index + 1;
        }
    }
    cells.push(&text[start..]);
    cells
}

/// A list item's marker line: its indent, kind, number, content, and the column its content starts at.
struct ListLine<'a> {
    indent: usize,
    ordered: bool,
    number: Option<u32>,
    content: &'a str,
    content_col: usize,
}

fn list_line(line: &str) -> Option<ListLine<'_>> {
    let indent = leading_spaces(line);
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
    if !after.is_empty() && !after.starts_with(' ') {
        return None;
    }
    let content = after.trim_start();
    Some(ListLine {
        indent,
        ordered,
        number,
        content,
        content_col: indent + marker_len + (after.len() - content.len()),
    })
}

/// The list that starts with `first` at `start`, and the index after its last line.
fn list_at(lines: &[&str], start: usize, first: ListLine<'_>) -> (Block, usize) {
    let (base, ordered) = (first.indent, first.ordered);
    let mut items = Vec::new();
    let mut marker = first;
    let mut i = start;
    loop {
        let mut body = vec![marker.content];
        i += 1;
        while i < lines.len() {
            let line = lines[i];
            if line.trim().is_empty() {
                if !indented_after_blank(lines, i, base) {
                    break;
                }
                body.push("");
            } else if leading_spaces(line) > base {
                let strip = leading_spaces(line).min(marker.content_col);
                body.push(&line[strip..]);
            } else {
                break;
            }
            i += 1;
        }
        items.push(Item {
            number: marker.number,
            blocks: parse_lines(&body),
        });
        match lines.get(i).copied().and_then(list_line) {
            Some(next) if next.indent == base && next.ordered == ordered => marker = next,
            _ => return (Block::List { ordered, items }, i),
        }
    }
}

/// Whether the first non-blank line from `from` is indented past `base`, which keeps a blank line inside an item.
fn indented_after_blank(lines: &[&str], from: usize, base: usize) -> bool {
    lines[from..]
        .iter()
        .find(|line| !line.trim().is_empty())
        .is_some_and(|line| leading_spaces(line) > base)
}

/// The number of leading spaces and tabs, in bytes.
fn leading_spaces(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}
