//! Fast, lightweight GPUI code editor with virtualized line rendering, per-line syntax
//! highlighting, undo/redo, clipboard support, and inline ghost-text AI autocomplete.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    App, ClipboardItem, Context, ElementId, EventEmitter, FocusHandle, Focusable, FontStyle,
    HighlightStyle, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    ParentElement, Render, Role, ScrollStrategy, SharedString, StatefulInteractiveElement, Styled,
    StyledText, UniformListScrollHandle, Window, canvas, div, px, uniform_list,
};

use crate::icon::{Icon, IconName, IconSize};
use crate::style::FocusRing;
use crate::theme::{ActiveTheme, TextStyled};
use crate::tokens::{
    Color, Palette, RADIUS_MD, RADIUS_SM, SIZE_TOOLBAR, SPACE_1, SPACE_2, SPACE_3, TYPE_CAPTION,
    TYPE_MONO, TYPE_MONO_SM,
};

/// Fixed row height in logical pixels so `uniform_list` virtualizes arbitrarily large files.
const ROW_HEIGHT: f32 = 20.0;
/// Width of the line-number gutter in logical pixels.
const GUTTER_WIDTH: f32 = 52.0;
/// Approximate width of one monospace glyph at `TYPE_MONO` size, used for click-to-place cursor.
const APPROX_CHAR_WIDTH: f32 = 7.8;
/// Lines moved by PageUp / PageDown.
const PAGE_LINES: usize = 20;
/// Maximum undo snapshots kept in memory.
const MAX_UNDO_STEPS: usize = 200;

/// Supported languages for lightweight per-line syntax highlighting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CodeLanguage {
    Rust,
    TypeScript,
    JavaScript,
    Python,
    Json,
    Toml,
    Markdown,
    Html,
    Css,
    Sql,
    Shell,
    Yaml,
    Go,
    #[default]
    Plain,
}

impl CodeLanguage {
    /// Parses a language hint string (e.g. from `language_hint_for_path`) into a [`CodeLanguage`].
    pub fn from_hint(hint: &str) -> Self {
        match hint.trim().to_ascii_lowercase().as_str() {
            "rust" | "rs" => Self::Rust,
            "typescript" | "ts" | "tsx" => Self::TypeScript,
            "javascript" | "js" | "jsx" => Self::JavaScript,
            "python" | "py" => Self::Python,
            "json" | "jsonc" | "jsonl" => Self::Json,
            "toml" => Self::Toml,
            "markdown" | "md" => Self::Markdown,
            "html" | "htm" | "xml" | "svg" => Self::Html,
            "css" | "scss" | "sass" | "less" => Self::Css,
            "sql" => Self::Sql,
            "shell" | "sh" | "bash" | "zsh" | "ps1" => Self::Shell,
            "yaml" | "yml" => Self::Yaml,
            "go" => Self::Go,
            _ => Self::Plain,
        }
    }

    /// Infers a [`CodeLanguage`] directly from a file path.
    pub fn from_path(path: &str) -> Self {
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let lower = name.to_ascii_lowercase();
        if lower == "dockerfile" || lower == "makefile" {
            return Self::Shell;
        }
        lower
            .rsplit_once('.')
            .map(|(_, ext)| Self::from_hint(ext))
            .unwrap_or(Self::Plain)
    }

    /// Human-readable label shown in the editor footer.
    pub fn label(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::TypeScript => "TypeScript",
            Self::JavaScript => "JavaScript",
            Self::Python => "Python",
            Self::Json => "JSON",
            Self::Toml => "TOML",
            Self::Markdown => "Markdown",
            Self::Html => "HTML",
            Self::Css => "CSS",
            Self::Sql => "SQL",
            Self::Shell => "Shell",
            Self::Yaml => "YAML",
            Self::Go => "Go",
            Self::Plain => "Plain Text",
        }
    }

    /// Default indentation string inserted when pressing Tab with no ghost suggestion.
    pub fn indent_str(self) -> &'static str {
        match self {
            Self::TypeScript
            | Self::JavaScript
            | Self::Json
            | Self::Html
            | Self::Css
            | Self::Yaml
            | Self::Markdown => "  ",
            _ => "    ",
        }
    }
}

/// Classification of one highlighted token slice on a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Keyword,
    Type,
    String,
    Comment,
    Number,
    Attribute,
    Key,
}

/// One syntax-highlighted byte range inside a single line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxToken {
    pub range: Range<usize>,
    pub kind: TokenKind,
}

/// Lightweight per-line tokenizer (no heavy AST/tree-sitter dependency).
pub fn tokenize_line(language: CodeLanguage, line: &str) -> Vec<SyntaxToken> {
    if line.is_empty() || language == CodeLanguage::Plain {
        return Vec::new();
    }
    if language == CodeLanguage::Markdown {
        return tokenize_markdown_line(line);
    }
    if language == CodeLanguage::Html {
        return tokenize_html_line(line);
    }
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut tokens = Vec::new();
    let mut i = 0;

    while i < len {
        let b = bytes[i];
        // Line comments: `//`, `#`, `--`
        if matches!(
            language,
            CodeLanguage::Rust
                | CodeLanguage::TypeScript
                | CodeLanguage::JavaScript
                | CodeLanguage::Css
                | CodeLanguage::Go
        ) && b == b'/'
            && i + 1 < len
            && bytes[i + 1] == b'/'
        {
            tokens.push(SyntaxToken {
                range: i..len,
                kind: TokenKind::Comment,
            });
            break;
        }
        if matches!(
            language,
            CodeLanguage::Python | CodeLanguage::Toml | CodeLanguage::Shell | CodeLanguage::Yaml
        ) && b == b'#'
        {
            tokens.push(SyntaxToken {
                range: i..len,
                kind: TokenKind::Comment,
            });
            break;
        }
        if language == CodeLanguage::Sql && b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            tokens.push(SyntaxToken {
                range: i..len,
                kind: TokenKind::Comment,
            });
            break;
        }
        // Block comment segment on a single line `/* ... */`
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = if i + 1 < len { i + 2 } else { len };
            tokens.push(SyntaxToken {
                range: start..i,
                kind: TokenKind::Comment,
            });
            continue;
        }
        // Rust attribute `#[...]` or `#![...]`
        if language == CodeLanguage::Rust
            && b == b'#'
            && (bytes.get(i + 1) == Some(&b'[')
                || (bytes.get(i + 1) == Some(&b'!') && bytes.get(i + 2) == Some(&b'[')))
        {
            let start = i;
            while i < len && bytes[i] != b']' {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            tokens.push(SyntaxToken {
                range: start..i,
                kind: TokenKind::Attribute,
            });
            continue;
        }
        // TOML section header `[section]`
        if language == CodeLanguage::Toml && i == 0 && b == b'[' {
            let start = i;
            while i < len && bytes[i] != b']' {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            tokens.push(SyntaxToken {
                range: start..i,
                kind: TokenKind::Attribute,
            });
            continue;
        }
        // Quoted strings (`"`, `'`, `` ` ``)
        let is_quote = b == b'"'
            || (b == b'\'' && language != CodeLanguage::Rust)
            || (b == b'`'
                && matches!(
                    language,
                    CodeLanguage::TypeScript | CodeLanguage::JavaScript
                ));
        if is_quote {
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let kind = if language == CodeLanguage::Json && next_non_space(bytes, i) == Some(b':') {
                TokenKind::Key
            } else {
                TokenKind::String
            };
            tokens.push(SyntaxToken {
                range: start..i,
                kind,
            });
            continue;
        }
        // Numbers
        if b.is_ascii_digit()
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.')
            {
                i += 1;
            }
            tokens.push(SyntaxToken {
                range: start..i,
                kind: TokenKind::Number,
            });
            continue;
        }
        // Identifiers / keywords / types / keys
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
            {
                if bytes[i] == b'-'
                    && !matches!(
                        language,
                        CodeLanguage::Css | CodeLanguage::Toml | CodeLanguage::Yaml
                    )
                {
                    break;
                }
                i += 1;
            }
            let word = &line[start..i];
            if let Some(kind) = classify_word(language, word, next_non_space(bytes, i)) {
                tokens.push(SyntaxToken {
                    range: start..i,
                    kind,
                });
            }
            continue;
        }
        // Advance to next UTF-8 character boundary cleanly.
        let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
    tokens
}

fn tokenize_markdown_line(line: &str) -> Vec<SyntaxToken> {
    let trimmed = line.trim_start();
    let offset = line.len() - trimmed.len();
    if trimmed.starts_with('#') {
        return vec![SyntaxToken {
            range: offset..line.len(),
            kind: TokenKind::Keyword,
        }];
    }
    if trimmed.starts_with("```") {
        return vec![SyntaxToken {
            range: offset..line.len(),
            kind: TokenKind::Attribute,
        }];
    }
    if trimmed.starts_with('>') {
        return vec![SyntaxToken {
            range: offset..line.len(),
            kind: TokenKind::Comment,
        }];
    }
    let mut tokens = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            i += 1;
            while i < bytes.len() && bytes[i] != b'`' {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            tokens.push(SyntaxToken {
                range: start..i,
                kind: TokenKind::String,
            });
            continue;
        }
        i += line[i..].chars().next().map_or(1, char::len_utf8);
    }
    tokens
}

fn tokenize_html_line(line: &str) -> Vec<SyntaxToken> {
    let mut tokens = Vec::new();
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if bytes[i] == b'<' {
            if line[i..].starts_with("<!--") {
                let start = i;
                let end = line[i..].find("-->").map(|pos| i + pos + 3).unwrap_or(len);
                tokens.push(SyntaxToken {
                    range: start..end,
                    kind: TokenKind::Comment,
                });
                i = end;
                continue;
            }
            let start = i;
            i += 1;
            if i < len && bytes[i] == b'/' {
                i += 1;
            }
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
                i += 1;
            }
            if i > start + 1 {
                tokens.push(SyntaxToken {
                    range: start..i,
                    kind: TokenKind::Keyword,
                });
            }
            continue;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            let start = i;
            i += 1;
            while i < len && bytes[i] != quote {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            tokens.push(SyntaxToken {
                range: start..i,
                kind: TokenKind::String,
            });
            continue;
        }
        i += line[i..].chars().next().map_or(1, char::len_utf8);
    }
    tokens
}

fn next_non_space(bytes: &[u8], mut i: usize) -> Option<u8> {
    while i < bytes.len() {
        if !bytes[i].is_ascii_whitespace() {
            return Some(bytes[i]);
        }
        i += 1;
    }
    None
}

fn classify_word(language: CodeLanguage, word: &str, following: Option<u8>) -> Option<TokenKind> {
    match language {
        CodeLanguage::Rust => {
            if matches!(
                word,
                "fn" | "let"
                    | "mut"
                    | "pub"
                    | "struct"
                    | "enum"
                    | "impl"
                    | "trait"
                    | "for"
                    | "in"
                    | "while"
                    | "loop"
                    | "if"
                    | "else"
                    | "match"
                    | "return"
                    | "break"
                    | "continue"
                    | "use"
                    | "mod"
                    | "const"
                    | "static"
                    | "type"
                    | "where"
                    | "async"
                    | "await"
                    | "move"
                    | "ref"
                    | "as"
                    | "crate"
                    | "super"
                    | "self"
                    | "Self"
                    | "true"
                    | "false"
                    | "unsafe"
                    | "extern"
            ) {
                return Some(TokenKind::Keyword);
            }
            if matches!(
                word,
                "bool"
                    | "char"
                    | "str"
                    | "String"
                    | "Option"
                    | "Result"
                    | "Vec"
                    | "Box"
                    | "Arc"
                    | "Rc"
                    | "usize"
                    | "isize"
                    | "u8"
                    | "u16"
                    | "u32"
                    | "u64"
                    | "i8"
                    | "i16"
                    | "i32"
                    | "i64"
                    | "f32"
                    | "f64"
            ) || word.starts_with(|c: char| c.is_ascii_uppercase())
            {
                return Some(TokenKind::Type);
            }
            None
        }
        CodeLanguage::TypeScript | CodeLanguage::JavaScript => {
            if matches!(
                word,
                "const"
                    | "let"
                    | "var"
                    | "function"
                    | "return"
                    | "if"
                    | "else"
                    | "for"
                    | "while"
                    | "switch"
                    | "case"
                    | "break"
                    | "continue"
                    | "import"
                    | "export"
                    | "from"
                    | "default"
                    | "class"
                    | "extends"
                    | "implements"
                    | "interface"
                    | "type"
                    | "enum"
                    | "async"
                    | "await"
                    | "try"
                    | "catch"
                    | "finally"
                    | "throw"
                    | "new"
                    | "this"
                    | "true"
                    | "false"
                    | "null"
                    | "undefined"
                    | "typeof"
                    | "as"
                    | "readonly"
            ) {
                return Some(TokenKind::Keyword);
            }
            if matches!(
                word,
                "string" | "number" | "boolean" | "void" | "any" | "unknown" | "never" | "Promise"
            ) || word.starts_with(|c: char| c.is_ascii_uppercase())
            {
                return Some(TokenKind::Type);
            }
            None
        }
        CodeLanguage::Python => {
            if matches!(
                word,
                "def"
                    | "class"
                    | "return"
                    | "if"
                    | "elif"
                    | "else"
                    | "for"
                    | "in"
                    | "while"
                    | "break"
                    | "continue"
                    | "import"
                    | "from"
                    | "as"
                    | "try"
                    | "except"
                    | "finally"
                    | "raise"
                    | "with"
                    | "yield"
                    | "lambda"
                    | "pass"
                    | "and"
                    | "or"
                    | "not"
                    | "is"
                    | "async"
                    | "await"
                    | "True"
                    | "False"
                    | "None"
            ) {
                return Some(TokenKind::Keyword);
            }
            if matches!(
                word,
                "int" | "str" | "float" | "bool" | "list" | "dict" | "set" | "tuple"
            ) || word.starts_with(|c: char| c.is_ascii_uppercase())
            {
                return Some(TokenKind::Type);
            }
            None
        }
        CodeLanguage::Json => {
            matches!(word, "true" | "false" | "null").then_some(TokenKind::Keyword)
        }
        CodeLanguage::Toml => {
            if matches!(word, "true" | "false") {
                Some(TokenKind::Keyword)
            } else if following == Some(b'=') {
                Some(TokenKind::Key)
            } else {
                None
            }
        }
        CodeLanguage::Yaml => {
            if matches!(word, "true" | "false" | "null" | "yes" | "no") {
                Some(TokenKind::Keyword)
            } else if following == Some(b':') {
                Some(TokenKind::Key)
            } else {
                None
            }
        }
        CodeLanguage::Css => {
            if following == Some(b':') {
                Some(TokenKind::Key)
            } else {
                None
            }
        }
        CodeLanguage::Sql => {
            let upper = word.to_ascii_uppercase();
            matches!(
                upper.as_str(),
                "SELECT"
                    | "FROM"
                    | "WHERE"
                    | "INSERT"
                    | "INTO"
                    | "VALUES"
                    | "UPDATE"
                    | "SET"
                    | "DELETE"
                    | "CREATE"
                    | "TABLE"
                    | "ALTER"
                    | "DROP"
                    | "JOIN"
                    | "LEFT"
                    | "RIGHT"
                    | "INNER"
                    | "ON"
                    | "AND"
                    | "OR"
                    | "NOT"
                    | "NULL"
                    | "ORDER"
                    | "BY"
                    | "GROUP"
                    | "LIMIT"
                    | "AS"
                    | "DISTINCT"
                    | "PRIMARY"
                    | "KEY"
            )
            .then_some(TokenKind::Keyword)
        }
        CodeLanguage::Shell => matches!(
            word,
            "if" | "then"
                | "else"
                | "elif"
                | "fi"
                | "for"
                | "in"
                | "do"
                | "done"
                | "while"
                | "case"
                | "esac"
                | "function"
                | "return"
                | "export"
                | "local"
                | "echo"
                | "exit"
                | "true"
                | "false"
        )
        .then_some(TokenKind::Keyword),
        CodeLanguage::Go => {
            if matches!(
                word,
                "func"
                    | "package"
                    | "import"
                    | "type"
                    | "struct"
                    | "interface"
                    | "var"
                    | "const"
                    | "return"
                    | "if"
                    | "else"
                    | "for"
                    | "range"
                    | "switch"
                    | "case"
                    | "default"
                    | "go"
                    | "defer"
                    | "chan"
                    | "select"
                    | "map"
                    | "nil"
                    | "true"
                    | "false"
            ) {
                return Some(TokenKind::Keyword);
            }
            if matches!(
                word,
                "string" | "int" | "int64" | "uint" | "bool" | "byte" | "rune" | "error"
            ) {
                return Some(TokenKind::Type);
            }
            None
        }
        CodeLanguage::Markdown | CodeLanguage::Html | CodeLanguage::Plain => None,
    }
}

/// Snapshot stored in the undo/redo stack.
#[derive(Clone, Debug, PartialEq, Eq)]
struct EditorSnapshot {
    text: String,
    cursor: usize,
    anchor: Option<usize>,
}

/// Pure, GPUI-free text buffer + editing operations for [`CodeEditor`].
#[derive(Clone, Debug)]
pub struct CodeEditorBuffer {
    text: String,
    line_starts: Vec<usize>,
    cursor: usize,
    anchor: Option<usize>,
    preferred_col: Option<usize>,
    undo: Vec<EditorSnapshot>,
    redo: Vec<EditorSnapshot>,
    revision: u64,
    saved_revision: u64,
    ghost_text: Option<String>,
}

impl Default for CodeEditorBuffer {
    fn default() -> Self {
        Self::new("")
    }
}

impl CodeEditorBuffer {
    pub fn new(initial: &str) -> Self {
        let normalized = initial.replace("\r\n", "\n").replace('\r', "\n");
        let line_starts = compute_line_starts(&normalized);
        Self {
            text: normalized,
            line_starts,
            cursor: 0,
            anchor: None,
            preferred_col: None,
            undo: Vec::new(),
            redo: Vec::new(),
            revision: 0,
            saved_revision: 0,
            ghost_text: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn selection(&self) -> Option<Range<usize>> {
        let anchor = self.anchor?;
        if anchor == self.cursor {
            return None;
        }
        Some(anchor.min(self.cursor)..anchor.max(self.cursor))
    }

    pub fn selected_text(&self) -> Option<&str> {
        let range = self.selection()?;
        self.text.get(range)
    }

    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    pub fn mark_saved(&mut self) {
        self.saved_revision = self.revision;
    }

    /// Marks `saved_revision` as the last persisted revision; `is_dirty()` remains `true`
    /// if newer edits happened after `saved_revision`.
    pub fn mark_saved_at(&mut self, saved_revision: u64) {
        self.saved_revision = saved_revision;
    }

    pub fn ghost_text(&self) -> Option<&str> {
        self.ghost_text.as_deref()
    }

    pub fn set_ghost_text(&mut self, ghost: Option<String>) {
        self.ghost_text = ghost.filter(|text| !text.is_empty());
    }

    /// Dismisses active ghost text; returns `true` if there was one to clear.
    pub fn dismiss_ghost_text(&mut self) -> bool {
        self.ghost_text.take().is_some()
    }

    /// Accepts active ghost text by inserting it at the cursor; returns `true` when accepted.
    pub fn accept_ghost_text(&mut self) -> bool {
        let Some(suggestion) = self.ghost_text.take() else {
            return false;
        };
        self.insert_text(&suggestion);
        true
    }

    /// Replaces the entire buffer contents and resets undo/dirty state (used on file load/reload).
    pub fn reset_content(&mut self, content: &str) {
        self.text = content.replace("\r\n", "\n").replace('\r', "\n");
        self.line_starts = compute_line_starts(&self.text);
        self.cursor = self.cursor.min(self.text.len());
        while self.cursor > 0 && !self.text.is_char_boundary(self.cursor) {
            self.cursor -= 1;
        }
        self.anchor = None;
        self.preferred_col = None;
        self.undo.clear();
        self.redo.clear();
        self.ghost_text = None;
        self.revision = self.revision.wrapping_add(1);
        self.saved_revision = self.revision;
    }

    /// Byte range of 0-based `line_index` excluding its trailing `\n`.
    pub fn line_range(&self, line_index: usize) -> Range<usize> {
        let start = *self.line_starts.get(line_index).unwrap_or(&self.text.len());
        let end = match self.line_starts.get(line_index + 1) {
            Some(&next_start) => next_start.saturating_sub(1).max(start),
            None => self.text.len(),
        };
        start..end
    }

    /// Text slice of 0-based `line_index` without `\n`.
    pub fn line_text(&self, line_index: usize) -> &str {
        let range = self.line_range(line_index);
        &self.text[range]
    }

    /// Converts a UTF-8 byte offset into `(0-based line, 0-based char column)`.
    pub fn offset_to_line_col(&self, offset: usize) -> (usize, usize) {
        let clamped = offset.min(self.text.len());
        let line = match self.line_starts.binary_search(&clamped) {
            Ok(exact) => exact,
            Err(insert_pos) => insert_pos.saturating_sub(1),
        };
        let start = self.line_starts[line];
        let col = self.text[start..clamped].chars().count();
        (line, col)
    }

    /// Converts `(0-based line, 0-based char column)` into a UTF-8 byte offset.
    pub fn line_col_to_offset(&self, line: usize, col: usize) -> usize {
        let clamped_line = line.min(self.line_starts.len().saturating_sub(1));
        let range = self.line_range(clamped_line);
        let slice = &self.text[range.clone()];
        let rel = slice
            .char_indices()
            .nth(col)
            .map(|(byte_idx, _)| byte_idx)
            .unwrap_or(slice.len());
        range.start + rel
    }

    /// Extracts bounded `(prefix, suffix)` around the cursor for fill-in-the-middle completion.
    pub fn completion_context(
        &self,
        max_prefix_bytes: usize,
        max_suffix_bytes: usize,
    ) -> (String, String) {
        let before = &self.text[..self.cursor];
        let after = &self.text[self.cursor..];
        let prefix = if before.len() <= max_prefix_bytes {
            before
        } else {
            let mut start = before.len() - max_prefix_bytes;
            while start < before.len() && !before.is_char_boundary(start) {
                start += 1;
            }
            &before[start..]
        };
        let suffix = if after.len() <= max_suffix_bytes {
            after
        } else {
            let mut end = max_suffix_bytes;
            while end > 0 && !after.is_char_boundary(end) {
                end -= 1;
            }
            &after[..end]
        };
        (prefix.to_owned(), suffix.to_owned())
    }

    fn push_undo(&mut self) {
        self.undo.push(EditorSnapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
        });
        if self.undo.len() > MAX_UNDO_STEPS {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn finish_edit(&mut self) {
        self.line_starts = compute_line_starts(&self.text);
        self.preferred_col = None;
        self.ghost_text = None;
        self.revision = self.revision.wrapping_add(1);
    }

    /// Inserts UTF-8 text at the cursor (replacing any active selection).
    pub fn insert_text(&mut self, input: &str) {
        let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
        if normalized.is_empty() {
            return;
        }
        self.push_undo();
        if let Some(range) = self.selection() {
            self.text.replace_range(range.clone(), &normalized);
            self.cursor = range.start + normalized.len();
            self.anchor = None;
        } else {
            self.text.insert_str(self.cursor, &normalized);
            self.cursor += normalized.len();
        }
        self.finish_edit();
    }

    /// Inserts a newline carrying over the current line's indentation (and extra indent after `{`, `(`, `[`, `:`).
    pub fn insert_newline_auto_indent(&mut self, indent_unit: &str) {
        let (line, _) = self.offset_to_line_col(self.cursor);
        let line_range = self.line_range(line);
        let before_cursor = &self.text[line_range.start..self.cursor.min(line_range.end)];
        let leading_ws: String = before_cursor
            .chars()
            .take_while(|ch| *ch == ' ' || *ch == '\t')
            .collect();
        let trimmed_end = before_cursor.trim_end();
        let extra = if trimmed_end.ends_with(['{', '(', '[', ':']) {
            indent_unit
        } else {
            ""
        };
        let insertion = format!("\n{leading_ws}{extra}");
        self.insert_text(&insertion);
    }

    /// Handles Tab: accepts ghost text if present, otherwise inserts `indent_unit`.
    pub fn handle_tab(&mut self, indent_unit: &str) -> bool {
        if self.accept_ghost_text() {
            return true;
        }
        self.insert_text(indent_unit);
        false
    }

    /// Deletes the active selection or the character before the cursor.
    pub fn backspace(&mut self) -> bool {
        if let Some(range) = self.selection() {
            self.push_undo();
            self.text.replace_range(range.clone(), "");
            self.cursor = range.start;
            self.anchor = None;
            self.finish_edit();
            return true;
        }
        if self.cursor == 0 {
            return false;
        }
        let prev = prev_char_boundary(&self.text, self.cursor);
        self.push_undo();
        self.text.replace_range(prev..self.cursor, "");
        self.cursor = prev;
        self.finish_edit();
        true
    }

    /// Deletes the active selection or the character after the cursor.
    pub fn delete(&mut self) -> bool {
        if let Some(range) = self.selection() {
            self.push_undo();
            self.text.replace_range(range.clone(), "");
            self.cursor = range.start;
            self.anchor = None;
            self.finish_edit();
            return true;
        }
        if self.cursor >= self.text.len() {
            return false;
        }
        let next = next_char_boundary(&self.text, self.cursor);
        self.push_undo();
        self.text.replace_range(self.cursor..next, "");
        self.finish_edit();
        true
    }

    /// Cuts the active selection, returning the removed text.
    pub fn cut_selection(&mut self) -> Option<String> {
        let range = self.selection()?;
        let removed = self.text[range.clone()].to_owned();
        self.push_undo();
        self.text.replace_range(range.clone(), "");
        self.cursor = range.start;
        self.anchor = None;
        self.finish_edit();
        Some(removed)
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo.pop() else {
            return false;
        };
        self.redo.push(EditorSnapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
        });
        self.text = prev.text;
        self.cursor = prev.cursor;
        self.anchor = prev.anchor;
        self.line_starts = compute_line_starts(&self.text);
        self.preferred_col = None;
        self.ghost_text = None;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(EditorSnapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
        });
        self.text = next.text;
        self.cursor = next.cursor;
        self.anchor = next.anchor;
        self.line_starts = compute_line_starts(&self.text);
        self.preferred_col = None;
        self.ghost_text = None;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.cursor = self.text.len();
        self.preferred_col = None;
        self.ghost_text = None;
    }

    pub fn move_to(&mut self, offset: usize, extend: bool) {
        let target = clamp_char_boundary(&self.text, offset);
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else {
            self.anchor = None;
        }
        self.cursor = target;
        self.preferred_col = None;
        self.ghost_text = None;
    }

    pub fn move_left(&mut self, extend: bool) {
        if !extend && let Some(range) = self.selection() {
            self.cursor = range.start;
            self.anchor = None;
            self.preferred_col = None;
            self.ghost_text = None;
            return;
        }
        let next = prev_char_boundary(&self.text, self.cursor);
        self.move_to(next, extend);
    }

    pub fn move_right(&mut self, extend: bool) {
        if !extend && let Some(range) = self.selection() {
            self.cursor = range.end;
            self.anchor = None;
            self.preferred_col = None;
            self.ghost_text = None;
            return;
        }
        let next = next_char_boundary(&self.text, self.cursor);
        self.move_to(next, extend);
    }

    pub fn move_vertical(&mut self, delta: isize, extend: bool) {
        let (line, col) = self.offset_to_line_col(self.cursor);
        let desired_col = self.preferred_col.unwrap_or(col);
        let target_line = if delta < 0 {
            line.saturating_sub(delta.unsigned_abs())
        } else {
            (line + delta as usize).min(self.line_count().saturating_sub(1))
        };
        let target_offset = self.line_col_to_offset(target_line, desired_col);
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else {
            self.anchor = None;
        }
        self.cursor = target_offset;
        self.preferred_col = Some(desired_col);
        self.ghost_text = None;
    }

    pub fn move_home(&mut self, extend: bool) {
        let (line, _) = self.offset_to_line_col(self.cursor);
        let range = self.line_range(line);
        let slice = &self.text[range.clone()];
        let first_non_ws = slice
            .char_indices()
            .find(|(_, ch)| !ch.is_whitespace())
            .map(|(idx, _)| range.start + idx)
            .unwrap_or(range.start);
        let target = if self.cursor == first_non_ws {
            range.start
        } else {
            first_non_ws
        };
        self.move_to(target, extend);
    }

    pub fn move_end(&mut self, extend: bool) {
        let (line, _) = self.offset_to_line_col(self.cursor);
        let range = self.line_range(line);
        self.move_to(range.end, extend);
    }
}

fn compute_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    for (idx, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

fn prev_char_boundary(text: &str, offset: usize) -> usize {
    if offset == 0 {
        return 0;
    }
    let mut i = offset.min(text.len()) - 1;
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn next_char_boundary(text: &str, offset: usize) -> usize {
    if offset >= text.len() {
        return text.len();
    }
    let mut i = offset + 1;
    while i < text.len() && !text.is_char_boundary(i) {
        i += 1;
    }
    i
}

fn clamp_char_boundary(text: &str, offset: usize) -> usize {
    let mut clamped = offset.min(text.len());
    while clamped > 0 && !text.is_char_boundary(clamped) {
        clamped -= 1;
    }
    clamped
}

/// Events emitted by [`CodeEditor`] to its host (`work_panel_editor.rs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodeEditorEvent {
    /// Text buffer changed via typing, paste, undo/redo, or ghost-text acceptance.
    Changed { revision: u64, dirty: bool },
    /// User pressed `Ctrl+S` / `Cmd+S`.
    SaveRequested,
    /// User triggered autocomplete manually (`Ctrl+Space`) or paused after typing.
    CompletionRequested { manual: bool },
    /// User toggled autocomplete on/off from the editor footer badge.
    ToggleAutocomplete(bool),
}

/// Fast, lightweight GPUI code editor view.
#[derive(Debug)]
pub struct CodeEditor {
    id: ElementId,
    focus_handle: FocusHandle,
    scroll_handle: UniformListScrollHandle,
    origin_x: Rc<Cell<f32>>,
    buffer: CodeEditorBuffer,
    language: CodeLanguage,
    read_only: bool,
    autocomplete_enabled: bool,
    autocomplete_loading: bool,
    autocomplete_model: Option<SharedString>,
    autocomplete_unavailable_reason: Option<SharedString>,
}

impl EventEmitter<CodeEditorEvent> for CodeEditor {}

impl Focusable for CodeEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl CodeEditor {
    pub fn new(id: impl Into<ElementId>, language: CodeLanguage, cx: &mut Context<Self>) -> Self {
        Self {
            id: id.into(),
            focus_handle: cx.focus_handle().tab_stop(true),
            scroll_handle: UniformListScrollHandle::new(),
            origin_x: Rc::new(Cell::new(0.0)),
            buffer: CodeEditorBuffer::default(),
            language,
            read_only: false,
            autocomplete_enabled: true,
            autocomplete_loading: false,
            autocomplete_model: None,
            autocomplete_unavailable_reason: None,
        }
    }

    pub fn with_text(mut self, text: &str) -> Self {
        self.buffer = CodeEditorBuffer::new(text);
        self
    }

    pub fn read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    pub fn text(&self) -> &str {
        self.buffer.text()
    }

    pub fn buffer(&self) -> &CodeEditorBuffer {
        &self.buffer
    }

    pub fn language(&self) -> CodeLanguage {
        self.language
    }

    pub fn is_dirty(&self) -> bool {
        self.buffer.is_dirty()
    }

    pub fn cursor(&self) -> usize {
        self.buffer.cursor()
    }

    pub fn ghost_text(&self) -> Option<&str> {
        self.buffer.ghost_text()
    }

    pub fn autocomplete_enabled(&self) -> bool {
        self.autocomplete_enabled
    }

    pub fn set_language(&mut self, language: CodeLanguage, cx: &mut Context<Self>) {
        self.language = language;
        cx.notify();
    }

    pub fn set_content(&mut self, content: &str, cx: &mut Context<Self>) {
        self.buffer.reset_content(content);
        cx.notify();
    }

    pub fn mark_saved(&mut self, cx: &mut Context<Self>) {
        self.buffer.mark_saved();
        cx.notify();
    }

    pub fn mark_saved_at(&mut self, saved_revision: u64, cx: &mut Context<Self>) {
        self.buffer.mark_saved_at(saved_revision);
        cx.notify();
    }

    pub fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        self.read_only = read_only;
        cx.notify();
    }

    pub fn set_ghost_text(&mut self, ghost: Option<String>, cx: &mut Context<Self>) {
        self.buffer.set_ghost_text(ghost);
        cx.notify();
    }

    pub fn set_autocomplete_state(
        &mut self,
        enabled: bool,
        loading: bool,
        model: Option<SharedString>,
        unavailable_reason: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.autocomplete_enabled = enabled;
        self.autocomplete_loading = loading;
        self.autocomplete_model = model;
        self.autocomplete_unavailable_reason = unavailable_reason;
        if !enabled {
            self.buffer.dismiss_ghost_text();
        }
        cx.notify();
    }

    pub fn completion_context(
        &self,
        max_prefix_bytes: usize,
        max_suffix_bytes: usize,
    ) -> (String, String) {
        self.buffer
            .completion_context(max_prefix_bytes, max_suffix_bytes)
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus_handle, cx);
    }

    fn scroll_cursor_into_view(&self) {
        let (line, _) = self.buffer.offset_to_line_col(self.buffer.cursor());
        self.scroll_handle
            .scroll_to_item(line, ScrollStrategy::Nearest);
    }

    fn emit_changed(&mut self, trigger_completion: bool, cx: &mut Context<Self>) {
        self.scroll_cursor_into_view();
        cx.emit(CodeEditorEvent::Changed {
            revision: self.buffer.revision(),
            dirty: self.buffer.is_dirty(),
        });
        if trigger_completion && self.autocomplete_enabled && !self.read_only {
            cx.emit(CodeEditorEvent::CompletionRequested { manual: false });
        }
        cx.notify();
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        let primary = mods.control || mods.platform;
        let shift = mods.shift;

        // Save shortcut (Ctrl+S / Cmd+S)
        if primary && !mods.alt && key.eq_ignore_ascii_case("s") {
            cx.stop_propagation();
            cx.emit(CodeEditorEvent::SaveRequested);
            return;
        }
        // Manual autocomplete trigger (Ctrl+Space)
        if primary && !mods.alt && key == "space" {
            cx.stop_propagation();
            if self.autocomplete_enabled && !self.read_only {
                cx.emit(CodeEditorEvent::CompletionRequested { manual: true });
            }
            return;
        }
        // Select all (Ctrl+A / Cmd+A)
        if primary && !mods.alt && key.eq_ignore_ascii_case("a") {
            cx.stop_propagation();
            self.buffer.select_all();
            cx.notify();
            return;
        }
        // Copy (Ctrl+C / Cmd+C)
        if primary && !mods.alt && key.eq_ignore_ascii_case("c") {
            cx.stop_propagation();
            if let Some(selected) = self.buffer.selected_text() {
                cx.write_to_clipboard(ClipboardItem::new_string(selected.to_owned()));
            }
            return;
        }
        // Cut (Ctrl+X / Cmd+X)
        if primary && !mods.alt && key.eq_ignore_ascii_case("x") {
            cx.stop_propagation();
            if !self.read_only
                && let Some(removed) = self.buffer.cut_selection()
            {
                cx.write_to_clipboard(ClipboardItem::new_string(removed));
                self.emit_changed(false, cx);
            }
            return;
        }
        // Paste (Ctrl+V / Cmd+V)
        if primary && !mods.alt && key.eq_ignore_ascii_case("v") {
            cx.stop_propagation();
            if !self.read_only
                && let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
            {
                self.buffer.insert_text(&text);
                self.emit_changed(false, cx);
            }
            return;
        }
        // Undo / Redo (Ctrl+Z, Ctrl+Shift+Z, Ctrl+Y)
        if primary && !mods.alt && key.eq_ignore_ascii_case("z") {
            cx.stop_propagation();
            if !self.read_only {
                let changed = if shift {
                    self.buffer.redo()
                } else {
                    self.buffer.undo()
                };
                if changed {
                    self.emit_changed(false, cx);
                }
            }
            return;
        }
        if primary && !mods.alt && key.eq_ignore_ascii_case("y") {
            cx.stop_propagation();
            if !self.read_only && self.buffer.redo() {
                self.emit_changed(false, cx);
            }
            return;
        }

        // Navigation & editing keys without primary modifier
        if !primary && !mods.alt {
            match key {
                "escape" => {
                    if self.buffer.dismiss_ghost_text() {
                        cx.stop_propagation();
                        cx.notify();
                    }
                    return;
                }
                "tab" => {
                    cx.stop_propagation();
                    if !self.read_only {
                        let indent = self.language.indent_str();
                        let accepted = self.buffer.handle_tab(indent);
                        self.emit_changed(!accepted, cx);
                    }
                    return;
                }
                "enter" => {
                    cx.stop_propagation();
                    if !self.read_only {
                        let indent = self.language.indent_str();
                        self.buffer.insert_newline_auto_indent(indent);
                        self.emit_changed(true, cx);
                    }
                    return;
                }
                "backspace" => {
                    cx.stop_propagation();
                    if !self.read_only && self.buffer.backspace() {
                        self.emit_changed(false, cx);
                    }
                    return;
                }
                "delete" => {
                    cx.stop_propagation();
                    if !self.read_only && self.buffer.delete() {
                        self.emit_changed(false, cx);
                    }
                    return;
                }
                "left" => {
                    cx.stop_propagation();
                    self.buffer.move_left(shift);
                    self.scroll_cursor_into_view();
                    cx.notify();
                    return;
                }
                "right" => {
                    cx.stop_propagation();
                    self.buffer.move_right(shift);
                    self.scroll_cursor_into_view();
                    cx.notify();
                    return;
                }
                "up" => {
                    cx.stop_propagation();
                    self.buffer.move_vertical(-1, shift);
                    self.scroll_cursor_into_view();
                    cx.notify();
                    return;
                }
                "down" => {
                    cx.stop_propagation();
                    self.buffer.move_vertical(1, shift);
                    self.scroll_cursor_into_view();
                    cx.notify();
                    return;
                }
                "home" => {
                    cx.stop_propagation();
                    self.buffer.move_home(shift);
                    self.scroll_cursor_into_view();
                    cx.notify();
                    return;
                }
                "end" => {
                    cx.stop_propagation();
                    self.buffer.move_end(shift);
                    self.scroll_cursor_into_view();
                    cx.notify();
                    return;
                }
                "pageup" => {
                    cx.stop_propagation();
                    self.buffer.move_vertical(-(PAGE_LINES as isize), shift);
                    self.scroll_cursor_into_view();
                    cx.notify();
                    return;
                }
                "pagedown" => {
                    cx.stop_propagation();
                    self.buffer.move_vertical(PAGE_LINES as isize, shift);
                    self.scroll_cursor_into_view();
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }

        // Printable text insertion
        if !primary
            && !self.read_only
            && let Some(text) = event.keystroke.key_char.as_deref()
            && !text.is_empty()
            && !text.chars().all(char::is_control)
        {
            cx.stop_propagation();
            self.buffer.insert_text(text);
            self.emit_changed(true, cx);
        }
    }

    fn click_line(
        &mut self,
        line_index: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let line_len = self.buffer.line_text(line_index).chars().count();
        let local_x = f32::from(event.position.x) - self.origin_x.get();
        let col = if local_x > GUTTER_WIDTH {
            (((local_x - GUTTER_WIDTH) / APPROX_CHAR_WIDTH)
                .floor()
                .max(0.0) as usize)
                .min(line_len)
        } else {
            0
        };
        let offset = self.buffer.line_col_to_offset(line_index, col);
        self.buffer.move_to(offset, event.modifiers.shift);
        cx.notify();
    }

    fn toggle_autocomplete(&mut self, cx: &mut Context<Self>) {
        self.autocomplete_enabled = !self.autocomplete_enabled;
        if !self.autocomplete_enabled {
            self.buffer.dismiss_ghost_text();
        }
        cx.emit(CodeEditorEvent::ToggleAutocomplete(
            self.autocomplete_enabled,
        ));
        cx.notify();
    }

    fn footer_autocomplete_label(&self) -> String {
        if !self.autocomplete_enabled {
            return "Autocomplete: Off".to_owned();
        }
        if self.autocomplete_loading {
            return match &self.autocomplete_model {
                Some(model) => format!("Autocomplete: {model}…"),
                None => "Autocomplete: Thinking…".to_owned(),
            };
        }
        if let Some(model) = &self.autocomplete_model {
            return format!("Autocomplete: {model}");
        }
        if self.autocomplete_unavailable_reason.is_some() {
            return "Autocomplete: Unavailable".to_owned();
        }
        "Autocomplete: Auto".to_owned()
    }
}

fn token_color(kind: TokenKind, p: &Palette) -> Color {
    match kind {
        TokenKind::Keyword => p.accent.fg,
        TokenKind::Type => p.status.info_fg,
        TokenKind::String => p.status.success_fg,
        TokenKind::Comment => p.text.tertiary,
        TokenKind::Number => p.status.warning_fg,
        TokenKind::Attribute => p.agent.waiting,
        TokenKind::Key => p.status.info_fg,
    }
}

struct LineRenderCtx<'a> {
    language: CodeLanguage,
    cursor: usize,
    selection: Option<Range<usize>>,
    ghost: Option<&'a str>,
    focused: bool,
    palette: &'a Palette,
}

/// Composes overlapping highlight layers (lowest-to-highest precedence) into strictly sorted,
/// non-overlapping byte intervals suitable for `gpui::StyledText::with_highlights`.
fn flatten_highlights(
    layers: &[(Range<usize>, HighlightStyle)],
    max_len: usize,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut points: Vec<usize> = Vec::with_capacity(layers.len() * 2);
    for (range, _) in layers {
        let start = range.start.min(max_len);
        let end = range.end.min(max_len);
        if start < end {
            points.push(start);
            points.push(end);
        }
    }
    if points.is_empty() {
        return Vec::new();
    }
    points.sort_unstable();
    points.dedup();

    let mut out: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if a >= b {
            continue;
        }
        let mut merged = HighlightStyle::default();
        let mut any = false;
        for (range, style) in layers {
            if range.start <= a && range.end >= b {
                any = true;
                if style.color.is_some() {
                    merged.color = style.color;
                }
                if style.background_color.is_some() {
                    merged.background_color = style.background_color;
                }
                if style.font_style.is_some() {
                    merged.font_style = style.font_style;
                }
                if style.font_weight.is_some() {
                    merged.font_weight = style.font_weight;
                }
                if style.underline.is_some() {
                    merged.underline = style.underline;
                }
                if style.strikethrough.is_some() {
                    merged.strikethrough = style.strikethrough;
                }
                if style.fade_out.is_some() {
                    merged.fade_out = style.fade_out;
                }
            }
        }
        if any {
            if let Some(last) = out.last_mut()
                && last.0.end == a
                && last.1 == merged
            {
                last.0.end = b;
            } else {
                out.push((a..b, merged));
            }
        }
    }
    out
}

fn build_line_display_and_highlights(
    line_text: &str,
    line_range: Range<usize>,
    ctx: &LineRenderCtx<'_>,
) -> (String, Vec<(Range<usize>, HighlightStyle)>, usize) {
    let language = ctx.language;
    let cursor = ctx.cursor;
    let selection = ctx.selection.clone();
    let ghost = ctx.ghost;
    let focused = ctx.focused;
    let p = ctx.palette;
    let cursor_on_line = cursor >= line_range.start && cursor <= line_range.end;
    let cursor_col_byte = cursor.saturating_sub(line_range.start).min(line_text.len());
    let mut display_text = line_text.to_owned();
    let mut layers: Vec<(Range<usize>, HighlightStyle)> = Vec::new();

    // Base syntax tokens (lowest precedence).
    let base_tokens = tokenize_line(language, line_text);

    // If ghost text is active on this line, splice its first line directly after the cursor so it renders inline.
    let mut extra_ghost_lines = 0usize;
    let ghost_insert = if cursor_on_line && let Some(ghost_str) = ghost {
        let mut lines = ghost_str.lines();
        let first_line = lines.next().unwrap_or("");
        extra_ghost_lines = lines.count();
        if !first_line.is_empty() {
            Some(first_line)
        } else {
            None
        }
    } else {
        None
    };

    if let Some(ghost_first) = ghost_insert {
        let before = &line_text[..cursor_col_byte];
        let after = &line_text[cursor_col_byte..];
        display_text = format!("{before}{ghost_first}{after}");
        let ghost_len = ghost_first.len();
        for tok in base_tokens {
            let color = token_color(tok.kind, p);
            let style = HighlightStyle {
                color: Some(color.into()),
                font_style: (tok.kind == TokenKind::Comment).then_some(FontStyle::Italic),
                ..Default::default()
            };
            if tok.range.end <= cursor_col_byte {
                layers.push((tok.range, style));
            } else if tok.range.start >= cursor_col_byte {
                layers.push((
                    (tok.range.start + ghost_len)..(tok.range.end + ghost_len),
                    style,
                ));
            } else {
                if tok.range.start < cursor_col_byte {
                    layers.push((tok.range.start..cursor_col_byte, style));
                }
                if cursor_col_byte < tok.range.end {
                    layers.push((
                        (cursor_col_byte + ghost_len)..(tok.range.end + ghost_len),
                        style,
                    ));
                }
            }
        }
        layers.push((
            cursor_col_byte..(cursor_col_byte + ghost_len),
            HighlightStyle {
                color: Some(p.text.tertiary.into()),
                font_style: Some(FontStyle::Italic),
                ..Default::default()
            },
        ));
    } else {
        for tok in base_tokens {
            let color = token_color(tok.kind, p);
            layers.push((
                tok.range,
                HighlightStyle {
                    color: Some(color.into()),
                    font_style: (tok.kind == TokenKind::Comment).then_some(FontStyle::Italic),
                    ..Default::default()
                },
            ));
        }
    }

    // Selection highlight overlay (overrides syntax background, preserves syntax fg).
    if ghost_insert.is_none()
        && let Some(sel) = selection
    {
        let start = sel.start.max(line_range.start);
        let end = sel.end.min(line_range.end);
        if start < end {
            layers.push((
                (start - line_range.start)..(end - line_range.start),
                HighlightStyle {
                    background_color: Some(p.accent.subtle_canvas.into()),
                    ..Default::default()
                },
            ));
        }
    }

    // Visual caret highlight (highest precedence).
    if focused && cursor_on_line {
        if display_text.is_empty() {
            display_text.push(' ');
            layers.push((
                0..1,
                HighlightStyle {
                    background_color: Some(p.accent.default.into()),
                    color: Some(p.text.on_accent.into()),
                    ..Default::default()
                },
            ));
        } else if cursor_col_byte < display_text.len() {
            let next = next_char_boundary(&display_text, cursor_col_byte);
            layers.push((
                cursor_col_byte..next,
                HighlightStyle {
                    background_color: Some(p.accent.default.into()),
                    color: Some(p.text.on_accent.into()),
                    ..Default::default()
                },
            ));
        } else {
            let caret_start = display_text.len();
            display_text.push(' ');
            layers.push((
                caret_start..(caret_start + 1),
                HighlightStyle {
                    background_color: Some(p.accent.default.into()),
                    ..Default::default()
                },
            ));
        }
    } else if display_text.is_empty() {
        display_text.push(' ');
    }

    let highlights = flatten_highlights(&layers, display_text.len());
    (display_text, highlights, extra_ghost_lines)
}

fn render_code_line(
    line_index: usize,
    line_text: &str,
    line_range: Range<usize>,
    ctx: &LineRenderCtx<'_>,
) -> gpui::Div {
    let p = ctx.palette;
    let cursor_on_line = ctx.cursor >= line_range.start && ctx.cursor <= line_range.end;
    let (display_text, highlights, extra_ghost_lines) =
        build_line_display_and_highlights(line_text, line_range, ctx);

    let gutter_ink = if cursor_on_line {
        p.text.primary
    } else {
        p.text.tertiary
    };
    let row_bg = if cursor_on_line {
        p.surface.raised
    } else {
        p.surface.canvas
    };

    div()
        .flex()
        .items_center()
        .w_full()
        .h(px(ROW_HEIGHT))
        .bg(row_bg)
        .child(
            div()
                .flex_none()
                .w(px(GUTTER_WIDTH))
                .pr(px(SPACE_3))
                .text_right()
                .text_style(TYPE_MONO_SM)
                .tabular_figures()
                .text_color(gutter_ink)
                .child(format!("{}", line_index + 1)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(SPACE_2))
                .pr(px(SPACE_3))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_style(TYPE_MONO)
                .text_color(p.text.primary)
                .child(
                    StyledText::new(SharedString::from(display_text)).with_highlights(highlights),
                )
                .when(extra_ghost_lines > 0, |el| {
                    el.child(
                        div()
                            .flex_none()
                            .px(px(SPACE_1))
                            .rounded(px(RADIUS_SM))
                            .bg(p.surface.sunken)
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.tertiary)
                            .child(format!("+{extra_ghost_lines} lines · Tab")),
                    )
                }),
        )
}

impl Render for CodeEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let line_count = self.buffer.line_count();
        let (cursor_line, cursor_col) = self.buffer.offset_to_line_col(self.buffer.cursor());
        let autocomplete_label = self.footer_autocomplete_label();
        let autocomplete_enabled = self.autocomplete_enabled;
        let autocomplete_loading = self.autocomplete_loading;
        let has_ghost = self.buffer.ghost_text().is_some();

        let lines = uniform_list(
            (self.id.clone(), "lines"),
            line_count,
            cx.processor(move |this, range: Range<usize>, window, cx| {
                let palette = cx.theme().palette;
                let is_focused = this.focus_handle.is_focused(window);
                let cursor = this.buffer.cursor();
                let selection = this.buffer.selection();
                let ghost = this.buffer.ghost_text();
                let lang = this.language;
                range
                    .map(|line_idx| {
                        let line_range = this.buffer.line_range(line_idx);
                        let line_text = this.buffer.line_text(line_idx);
                        let row = render_code_line(
                            line_idx,
                            line_text,
                            line_range,
                            &LineRenderCtx {
                                language: lang,
                                cursor,
                                selection: selection.clone(),
                                ghost,
                                focused: is_focused,
                                palette: &palette,
                            },
                        );
                        row.id((
                            this.id.clone(),
                            SharedString::from(format!("line-{line_idx}")),
                        ))
                        .debug_selector(move || format!("code-editor-line-{line_idx}"))
                        .cursor_text()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |editor, event: &MouseDownEvent, window, cx| {
                                editor.click_line(line_idx, event, window, cx);
                            }),
                        )
                        .into_any_element()
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.scroll_handle)
        .flex_1()
        .size_full();

        let footer = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .h(px(SIZE_TOOLBAR - 4.0))
            .px(px(SPACE_3))
            .border_t_1()
            .border_color(p.border.subtle)
            .bg(p.surface.frame)
            .text_style(TYPE_CAPTION)
            .text_color(p.text.secondary)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_3))
                    .child(div().tabular_figures().child(format!(
                        "Ln {}, Col {}",
                        cursor_line + 1,
                        cursor_col + 1
                    )))
                    .child(self.language.label())
                    .child("UTF-8")
                    .when(self.buffer.is_dirty(), |el| {
                        el.child(div().text_color(p.status.warning_fg).child("Modified"))
                    })
                    .when(has_ghost, |el| {
                        el.child(
                            div()
                                .text_color(p.accent.fg)
                                .child("Tab to accept · Esc to dismiss"),
                        )
                    }),
            )
            .child(
                div()
                    .id((self.id.clone(), "autocomplete-toggle"))
                    .debug_selector(|| "code-editor-autocomplete-toggle".to_owned())
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .px(px(SPACE_2))
                    .py(px(2.0))
                    .rounded(px(RADIUS_MD))
                    .cursor_pointer()
                    .when(autocomplete_enabled, |el| {
                        el.bg(p.accent.subtle_canvas).text_color(p.accent.fg)
                    })
                    .when(!autocomplete_enabled, |el| {
                        el.bg(p.surface.sunken).text_color(p.text.tertiary)
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_autocomplete(cx);
                    }))
                    .child(
                        Icon::new(if autocomplete_loading {
                            IconName::LoaderCircle
                        } else {
                            IconName::Sparkles
                        })
                        .size(IconSize::XSmall)
                        .color(if autocomplete_enabled {
                            p.accent.fg
                        } else {
                            p.text.tertiary
                        }),
                    )
                    .child(autocomplete_label),
            );

        let origin_x_probe = self.origin_x.clone();
        let bounds_probe = canvas(
            move |bounds, _, _| {
                origin_x_probe.set(f32::from(bounds.origin.x));
            },
            |_, (), _, _| {},
        )
        .w_full()
        .h(px(0.0));

        div()
            .id(self.id.clone())
            .debug_selector(|| "code-editor".to_owned())
            .role(Role::MultilineTextInput)
            .aria_label("Code editor")
            .track_focus(&self.focus_handle)
            .focus_ring(&theme)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .size_full()
            .bg(p.surface.canvas)
            .on_key_down(cx.listener(Self::handle_key_down))
            .child(bounds_probe)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .child(lines),
            )
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{AppContext, Modifiers, TestAppContext};

    use super::*;

    #[test]
    fn buffer_editing_auto_indent_undo_redo_and_selection_work() {
        let mut buf = CodeEditorBuffer::new("fn main() {");
        assert!(!buf.is_dirty());
        buf.move_end(false);
        buf.insert_newline_auto_indent("    ");
        assert_eq!(buf.text(), "fn main() {\n    ");
        assert!(buf.is_dirty());

        buf.insert_text("let x = 1;");
        assert_eq!(buf.text(), "fn main() {\n    let x = 1;");

        assert!(buf.undo());
        assert_eq!(buf.text(), "fn main() {\n    ");
        assert!(buf.redo());
        assert_eq!(buf.text(), "fn main() {\n    let x = 1;");

        buf.select_all();
        assert_eq!(buf.selected_text(), Some("fn main() {\n    let x = 1;"));
        let cut = buf.cut_selection();
        assert_eq!(cut.as_deref(), Some("fn main() {\n    let x = 1;"));
        assert_eq!(buf.text(), "");
    }

    #[test]
    fn ghost_text_accepts_on_tab_and_dismisses_on_esc() {
        let mut buf = CodeEditorBuffer::new("let total = ");
        buf.move_end(false);
        buf.set_ghost_text(Some("a + b;".to_owned()));
        assert_eq!(buf.ghost_text(), Some("a + b;"));

        let accepted = buf.handle_tab("    ");
        assert!(accepted, "Tab with ghost text must accept suggestion");
        assert_eq!(buf.text(), "let total = a + b;");
        assert_eq!(buf.ghost_text(), None);

        buf.set_ghost_text(Some(" // sum".to_owned()));
        assert!(buf.dismiss_ghost_text());
        assert_eq!(buf.ghost_text(), None);
        assert!(!buf.handle_tab("    "), "Tab without ghost text indents");
        assert_eq!(buf.text(), "let total = a + b;    ");
    }

    #[test]
    fn syntax_tokenizer_highlights_rust_ts_python_json_toml_and_sql() {
        let rust = tokenize_line(
            CodeLanguage::Rust,
            "pub fn count(n: usize) -> usize { 42 } // hi",
        );
        assert!(rust.iter().any(|t| t.kind == TokenKind::Keyword));
        assert!(rust.iter().any(|t| t.kind == TokenKind::Type));
        assert!(rust.iter().any(|t| t.kind == TokenKind::Number));
        assert!(rust.iter().any(|t| t.kind == TokenKind::Comment));

        let json = tokenize_line(CodeLanguage::Json, r#"  "enabled": true, "count": 5"#);
        assert!(json.iter().any(|t| t.kind == TokenKind::Key));
        assert!(json.iter().any(|t| t.kind == TokenKind::Keyword));
        assert!(json.iter().any(|t| t.kind == TokenKind::Number));

        let sql = tokenize_line(CodeLanguage::Sql, "SELECT * FROM users -- all");
        assert!(sql.iter().any(|t| t.kind == TokenKind::Keyword));
        assert!(sql.iter().any(|t| t.kind == TokenKind::Comment));

        let py = tokenize_line(CodeLanguage::Python, "def greet(name: str): # hello");
        assert!(py.iter().any(|t| t.kind == TokenKind::Keyword));
        assert!(py.iter().any(|t| t.kind == TokenKind::Comment));
    }

    #[gpui::test]
    fn code_editor_gpui_handles_typing_ghost_tab_ctrl_s_and_autocomplete_toggle(
        cx: &mut TestAppContext,
    ) {
        let events: Rc<RefCell<Vec<CodeEditorEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let events_sink = events.clone();
        let (view, cx) = cx.add_window_view(|_, cx| {
            let editor = cx.new(|cx| {
                CodeEditor::new("test-editor", CodeLanguage::Rust, cx).with_text("let a = ")
            });
            let _sub = cx.subscribe(&editor, move |_, _, event: &CodeEditorEvent, _| {
                events_sink.borrow_mut().push(event.clone());
            });
            struct Host {
                editor: gpui::Entity<CodeEditor>,
                _sub: gpui::Subscription,
            }
            impl Render for Host {
                fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                    div().size_full().child(self.editor.clone())
                }
            }
            Host { editor, _sub }
        });
        cx.run_until_parked();

        // Focus editor and set ghost text at end of line.
        view.update(cx, |host, cx| {
            host.editor.update(cx, |ed, cx| {
                ed.buffer.move_end(false);
                ed.set_ghost_text(Some("10;".to_owned()), cx);
            });
        });
        let focus = view.read_with(cx, |host, cx| host.editor.read(cx).focus_handle(cx));
        cx.update(|window, cx| window.focus(&focus, cx));

        // Tab accepts ghost text.
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        view.read_with(cx, |host, cx| {
            assert_eq!(host.editor.read(cx).text(), "let a = 10;");
            assert!(host.editor.read(cx).is_dirty());
        });

        // Ctrl+S emits SaveRequested.
        cx.simulate_keystrokes("ctrl-s");
        cx.run_until_parked();
        assert!(
            events
                .borrow()
                .iter()
                .any(|e| matches!(e, CodeEditorEvent::SaveRequested)),
            "Ctrl+S must emit SaveRequested"
        );

        // Clicking autocomplete footer toggle emits ToggleAutocomplete(false).
        let toggle = cx
            .debug_bounds("code-editor-autocomplete-toggle")
            .expect("autocomplete footer pill renders")
            .center();
        cx.simulate_click(toggle, Modifiers::none());
        cx.run_until_parked();
        assert!(
            events
                .borrow()
                .iter()
                .any(|e| matches!(e, CodeEditorEvent::ToggleAutocomplete(false))),
            "clicking autocomplete pill toggles autocomplete off"
        );
    }

    #[test]
    fn highlights_are_strictly_sorted_and_non_overlapping_with_caret_and_selection_over_syntax() {
        let palette = Palette::DARK;
        let line = "pub fn answer() -> usize { 42 }";
        let (display, highlights, _) = build_line_display_and_highlights(
            line,
            0..line.len(),
            &LineRenderCtx {
                language: CodeLanguage::Rust,
                cursor: 0,              // sits directly inside the `pub` keyword token
                selection: Some(0..13), // overlaps `pub`, `fn`, and `answer`
                ghost: None,
                focused: true,
                palette: &palette,
            },
        );
        assert_eq!(display, line);
        assert!(!highlights.is_empty());
        let mut prev_end = 0usize;
        for (range, _) in &highlights {
            assert!(range.start < range.end, "non-empty range: {range:?}");
            assert!(
                range.start >= prev_end,
                "highlights must be strictly non-overlapping: prev_end={prev_end}, range={range:?}"
            );
            assert!(range.end <= display.len(), "within text bounds: {range:?}");
            prev_end = range.end;
        }
        // Caret at byte 0..1 overrides foreground/background over `pub`.
        assert_eq!(highlights[0].0, 0..1);
        assert_eq!(
            highlights[0].1.background_color,
            Some(palette.accent.default.into())
        );
        assert_eq!(highlights[0].1.color, Some(palette.text.on_accent.into()));
        // Remaining `ub` (1..3) keeps keyword fg + selection bg.
        assert_eq!(highlights[1].0, 1..3);
        assert_eq!(highlights[1].1.color, Some(palette.accent.fg.into()));
        assert_eq!(
            highlights[1].1.background_color,
            Some(palette.accent.subtle_canvas.into())
        );
    }

    #[gpui::test]
    fn clicking_line_in_offset_container_places_cursor_using_element_relative_x(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| {
            let editor = cx.new(|cx| {
                CodeEditor::new("offset-editor", CodeLanguage::Rust, cx)
                    .with_text("pub fn main() {}")
            });
            struct OffsetHost {
                editor: gpui::Entity<CodeEditor>,
            }
            impl Render for OffsetHost {
                fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                    div().size_full().pl(px(300.0)).child(self.editor.clone())
                }
            }
            OffsetHost { editor }
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let line_bounds = cx
            .debug_bounds("code-editor-line-0")
            .expect("line 0 renders");
        let click_point = gpui::point(
            line_bounds.origin.x + px(GUTTER_WIDTH + APPROX_CHAR_WIDTH * 2.5),
            line_bounds.center().y,
        );
        cx.simulate_click(click_point, Modifiers::none());
        cx.run_until_parked();
        // Also draw while focused with caret sitting on highlighted keyword `pub`.
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let cursor = view.read_with(cx, |host, cx| host.editor.read(cx).cursor());
        assert!(
            (1..=4).contains(&cursor),
            "clicking near col 2 inside a 300px-offset editor must place cursor near col 2, got {cursor}"
        );
    }
}
