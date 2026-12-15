//! Fast, lightweight GPUI code editor with virtualized line rendering, per-line syntax
//! highlighting, undo/redo, clipboard support, and inline ghost-text AI autocomplete.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, ClipboardItem, Context, DragMoveEvent, ElementId, EmptyView, EventEmitter,
    FocusHandle, Focusable, FontStyle, FontWeight, HighlightStyle, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, ParentElement, Render, Role, ScrollEvent,
    ScrollStrategy, SharedString, StatefulInteractiveElement, StrikethroughStyle, Styled,
    StyledText, UnderlineStyle, UniformListScrollHandle, Window, canvas, div, px, uniform_list,
};

use crate::components::scroll_area::{dragged_scroll, thumb};
use crate::icon::{Icon, IconName, IconSize};
use crate::style::FocusRing;
use crate::theme::{ActiveTheme, TextStyled};
use crate::tokens::{
    Color, Palette, RADIUS_MD, RADIUS_SM, RADIUS_XS, SIZE_SCROLLBAR_THICKNESS, SIZE_TOOLBAR,
    SPACE_1, SPACE_2, SPACE_3, TYPE_CAPTION, TYPE_MONO, TYPE_MONO_SM,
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
            "markdown" | "md" | "mdx" => Self::Markdown,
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
    max_line_chars: usize,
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
        let max_line_chars = compute_max_line_chars(&normalized);
        Self {
            text: normalized,
            line_starts,
            max_line_chars,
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

    /// Maximum character count across all lines in the buffer.
    pub fn max_line_chars(&self) -> usize {
        self.max_line_chars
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
        self.max_line_chars = compute_max_line_chars(&self.text);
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

    /// Replaces the buffer contents while preserving `saved_revision` so `is_dirty()` remains `true`.
    pub fn replace_content_dirty(&mut self, content: &str) {
        self.text = content.replace("\r\n", "\n").replace('\r', "\n");
        self.line_starts = compute_line_starts(&self.text);
        self.max_line_chars = compute_max_line_chars(&self.text);
        self.cursor = self.cursor.min(self.text.len());
        while self.cursor > 0 && !self.text.is_char_boundary(self.cursor) {
            self.cursor -= 1;
        }
        self.anchor = None;
        self.preferred_col = None;
        self.ghost_text = None;
        self.revision = self.revision.wrapping_add(1);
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
        self.max_line_chars = compute_max_line_chars(&self.text);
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
        self.max_line_chars = compute_max_line_chars(&self.text);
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
        self.max_line_chars = compute_max_line_chars(&self.text);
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

    /// Moves or extends the selection one word left.
    pub fn move_word_left(&mut self, extend: bool) {
        if !extend && let Some(range) = self.selection() {
            self.move_to(range.start, false);
            return;
        }
        let target = prev_word_boundary(&self.text, self.cursor);
        self.move_to(target, extend);
    }

    /// Moves or extends the selection one word right.
    pub fn move_word_right(&mut self, extend: bool) {
        if !extend && let Some(range) = self.selection() {
            self.move_to(range.end, false);
            return;
        }
        let target = next_word_boundary(&self.text, self.cursor);
        self.move_to(target, extend);
    }

    /// Moves or extends the selection to the start of the document.
    pub fn move_doc_start(&mut self, extend: bool) {
        self.move_to(0, extend);
    }

    /// Moves or extends the selection to the end of the document.
    pub fn move_doc_end(&mut self, extend: bool) {
        self.move_to(self.text.len(), extend);
    }

    /// Deletes the active selection or the word immediately before the cursor.
    pub fn delete_word_backward(&mut self) -> bool {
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
        let start = prev_word_boundary(&self.text, self.cursor);
        if start == self.cursor {
            return false;
        }
        self.push_undo();
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
        self.finish_edit();
        true
    }

    /// Deletes the active selection or the word immediately after the cursor.
    pub fn delete_word_forward(&mut self) -> bool {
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
        let end = next_word_boundary(&self.text, self.cursor);
        if end == self.cursor {
            return false;
        }
        self.push_undo();
        self.text.replace_range(self.cursor..end, "");
        self.finish_edit();
        true
    }

    /// Selects the word (or contiguous whitespace/punctuation run) around byte `offset`.
    pub fn select_word_at(&mut self, offset: usize) {
        let range = word_range_at(&self.text, clamp_char_boundary(&self.text, offset));
        self.anchor = Some(range.start);
        self.cursor = range.end;
        self.preferred_col = None;
        self.ghost_text = None;
    }

    /// Selects the entire 0-based `line_index`.
    pub fn select_line_at(&mut self, line_index: usize) {
        let range = self.line_range(line_index);
        self.anchor = Some(range.start);
        self.cursor = range.end;
        self.preferred_col = None;
        self.ghost_text = None;
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn prev_word_boundary(text: &str, offset: usize) -> usize {
    let mut pos = clamp_char_boundary(text, offset);
    while pos > 0 {
        let prev = prev_char_boundary(text, pos);
        let ch = text[prev..pos].chars().next().unwrap_or(' ');
        if ch == '\n' {
            if pos == clamp_char_boundary(text, offset) {
                return prev;
            }
            break;
        }
        if !ch.is_whitespace() {
            break;
        }
        pos = prev;
    }
    if pos == 0 {
        return 0;
    }
    let last_prev = prev_char_boundary(text, pos);
    let target_is_word = text[last_prev..pos]
        .chars()
        .next()
        .is_some_and(is_word_char);
    while pos > 0 {
        let prev = prev_char_boundary(text, pos);
        let ch = text[prev..pos].chars().next().unwrap_or(' ');
        if ch.is_whitespace() || is_word_char(ch) != target_is_word {
            break;
        }
        pos = prev;
    }
    pos
}

fn next_word_boundary(text: &str, offset: usize) -> usize {
    let mut pos = clamp_char_boundary(text, offset);
    let len = text.len();
    if pos >= len {
        return len;
    }
    let ch0 = text[pos..].chars().next().unwrap_or(' ');
    if ch0 == '\n' {
        return next_char_boundary(text, pos);
    }
    if !ch0.is_whitespace() {
        let target_is_word = is_word_char(ch0);
        while pos < len {
            let ch = text[pos..].chars().next().unwrap_or(' ');
            if ch.is_whitespace() || is_word_char(ch) != target_is_word {
                break;
            }
            pos = next_char_boundary(text, pos);
        }
    }
    while pos < len {
        let ch = text[pos..].chars().next().unwrap_or(' ');
        if ch == '\n' || !ch.is_whitespace() {
            break;
        }
        pos = next_char_boundary(text, pos);
    }
    pos
}

fn word_range_at(text: &str, offset: usize) -> Range<usize> {
    let len = text.len();
    if len == 0 {
        return 0..0;
    }
    let mut pos = clamp_char_boundary(text, offset);
    if pos == len {
        pos = prev_char_boundary(text, pos);
    }
    let Some(ch) = text[pos..].chars().next() else {
        return pos..pos;
    };
    if ch == '\n' {
        return pos..pos;
    }
    if is_word_char(ch) {
        let mut start = pos;
        while start > 0 {
            let prev = prev_char_boundary(text, start);
            if text[prev..start].chars().next().is_some_and(is_word_char) {
                start = prev;
            } else {
                break;
            }
        }
        let mut end = next_char_boundary(text, pos);
        while end < len {
            if text[end..].chars().next().is_some_and(is_word_char) {
                end = next_char_boundary(text, end);
            } else {
                break;
            }
        }
        start..end
    } else if ch.is_whitespace() {
        let mut start = pos;
        while start > 0 {
            let prev = prev_char_boundary(text, start);
            if text[prev..start]
                .chars()
                .next()
                .is_some_and(|c| c.is_whitespace() && c != '\n')
            {
                start = prev;
            } else {
                break;
            }
        }
        let mut end = next_char_boundary(text, pos);
        while end < len {
            if text[end..]
                .chars()
                .next()
                .is_some_and(|c| c.is_whitespace() && c != '\n')
            {
                end = next_char_boundary(text, end);
            } else {
                break;
            }
        }
        start..end
    } else {
        pos..next_char_boundary(text, pos)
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

fn compute_max_line_chars(text: &str) -> usize {
    text.split('\n')
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0)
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
    /// User clicked or typed inside the editor (used by hosts to pin ephemeral preview tabs).
    Interacted,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct HorizontalScrollDrag {
    start_x: f32,
    start_scroll_x: f32,
}

/// Payload for GPUI thumb drag tracking on the horizontal scrollbar.
struct DraggedHorizontalThumb;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MarkdownFenceState {
    Outside,
    Opening(CodeLanguage),
    Inside(CodeLanguage),
    Closing,
}

/// Fast, lightweight GPUI code editor view.
#[derive(Debug)]
pub struct CodeEditor {
    id: ElementId,
    focus_handle: FocusHandle,
    scroll_handle: UniformListScrollHandle,
    origin_x: Rc<Cell<f32>>,
    viewport_width: Rc<Cell<f32>>,
    scroll_x: f32,
    h_scroll_drag: Option<HorizontalScrollDrag>,
    mouse_selecting: bool,
    buffer: CodeEditorBuffer,
    language: CodeLanguage,
    read_only: bool,
    markdown_live_preview: bool,
    markdown_fences: Vec<MarkdownFenceState>,
    markdown_fences_revision: u64,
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
            viewport_width: Rc::new(Cell::new(0.0)),
            scroll_x: 0.0,
            h_scroll_drag: None,
            mouse_selecting: false,
            buffer: CodeEditorBuffer::default(),
            language,
            read_only: false,
            markdown_live_preview: false,
            markdown_fences: Vec::new(),
            markdown_fences_revision: u64::MAX,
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

    /// Returns whether inline Markdown Live Edit formatting is enabled.
    pub fn markdown_live_preview(&self) -> bool {
        self.markdown_live_preview
    }

    /// Current horizontal scroll offset in logical pixels.
    pub fn scroll_x(&self) -> f32 {
        self.scroll_x
    }

    pub fn set_language(&mut self, language: CodeLanguage, cx: &mut Context<Self>) {
        self.language = language;
        self.markdown_fences_revision = u64::MAX;
        cx.notify();
    }

    /// Enables or disables inline Markdown Live Edit mode over the same buffer and `uniform_list`.
    pub fn set_markdown_live_preview(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.markdown_live_preview == enabled {
            return;
        }
        self.markdown_live_preview = enabled;
        self.markdown_fences_revision = u64::MAX;
        if enabled {
            self.ensure_markdown_fences();
        }
        cx.notify();
    }

    pub fn set_content(&mut self, content: &str, cx: &mut Context<Self>) {
        self.buffer.reset_content(content);
        self.markdown_fences_revision = u64::MAX;
        self.clamp_scroll_x();
        cx.notify();
    }

    /// Replaces editor contents while keeping dirty state (used when syncing from Live Edit).
    pub fn replace_content_dirty(&mut self, content: &str, cx: &mut Context<Self>) {
        self.buffer.replace_content_dirty(content);
        self.markdown_fences_revision = u64::MAX;
        self.clamp_scroll_x();
        cx.notify();
    }

    /// Resets both vertical and horizontal scroll positions back to `(0, 0)`.
    pub fn reset_scroll(&mut self) {
        self.scroll_x = 0.0;
        self.h_scroll_drag = None;
        self.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
    }

    /// Scrolls the editor vertically so the `0`-based `line` sits at the top of the viewport
    /// (clamped to the last line of the buffer). Does not alter the cursor or selection.
    pub fn scroll_to_line(&mut self, line: usize, cx: &mut Context<Self>) {
        let clamped = line.min(self.buffer.line_count().saturating_sub(1));
        self.scroll_handle
            .scroll_to_item(clamped, ScrollStrategy::Top);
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

    fn code_viewport_width(&self) -> f32 {
        let total = self.viewport_width.get();
        if total <= GUTTER_WIDTH + SPACE_3 {
            return 0.0;
        }
        total - GUTTER_WIDTH - SPACE_3
    }

    fn max_scroll_x(&self) -> f32 {
        let viewport = self.code_viewport_width();
        let max_chars = self.buffer.max_line_chars();
        if viewport <= 0.0 || max_chars == 0 {
            return 0.0;
        }
        let content_width = max_chars as f32 * APPROX_CHAR_WIDTH + APPROX_CHAR_WIDTH * 2.0;
        (content_width - viewport).max(0.0)
    }

    fn clamp_scroll_x(&mut self) {
        self.scroll_x = self.scroll_x.clamp(0.0, self.max_scroll_x());
    }

    fn ensure_markdown_fences(&mut self) {
        if !(self.markdown_live_preview && self.language == CodeLanguage::Markdown) {
            return;
        }
        let rev = self.buffer.revision();
        let line_count = self.buffer.line_count();
        if self.markdown_fences_revision == rev && self.markdown_fences.len() == line_count {
            return;
        }
        self.markdown_fences = compute_markdown_fence_states(&self.buffer);
        self.markdown_fences_revision = rev;
    }

    fn scroll_cursor_into_view(&mut self) {
        let (line, col) = self.buffer.offset_to_line_col(self.buffer.cursor());
        self.scroll_handle
            .scroll_to_item(line, ScrollStrategy::Nearest);

        let viewport = self.code_viewport_width();
        if viewport <= 0.0 {
            return;
        }
        let cursor_x = col as f32 * APPROX_CHAR_WIDTH;
        let caret_right_x = cursor_x + APPROX_CHAR_WIDTH;
        if cursor_x < self.scroll_x {
            self.scroll_x = cursor_x;
        } else if caret_right_x > self.scroll_x + viewport {
            self.scroll_x = caret_right_x - viewport;
        }
        self.clamp_scroll_x();
    }

    fn handle_scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(window.line_height());
        let delta_x = f32::from(delta.x);
        let delta_y = f32::from(delta.y);
        let shift_vertical =
            event.modifiers.shift && delta_x.abs() <= f32::EPSILON && delta_y.abs() > f32::EPSILON;
        let pure_horizontal = delta_y.abs() <= f32::EPSILON && delta_x.abs() > f32::EPSILON;
        if shift_vertical || pure_horizontal {
            // `uniform_list` does not set `restrict_scroll_to_axis`, so its bubble-phase handler
            // adds both `Shift + delta.y` and pure `delta.x` into vertical `scroll_offset.y`.
            // Undo that unintended vertical step so horizontal scroll stays strictly horizontal.
            let stolen_y = if shift_vertical { delta.y } else { delta.x };
            let base = self.scroll_handle.0.borrow().base_handle.clone();
            let cur = base.offset();
            base.set_offset(gpui::point(cur.x, cur.y - stolen_y));
            if shift_vertical {
                cx.stop_propagation();
            }
        }
        let max_x = self.max_scroll_x();
        if max_x <= 0.0 {
            return;
        }
        let horiz_delta = if delta_x.abs() > f32::EPSILON {
            delta_x
        } else if event.modifiers.shift {
            delta_y
        } else {
            0.0
        };
        if horiz_delta.abs() <= f32::EPSILON {
            return;
        }
        let next = (self.scroll_x - horiz_delta).clamp(0.0, max_x);
        if (next - self.scroll_x).abs() > f32::EPSILON {
            self.scroll_x = next;
            cx.notify();
        }
    }

    fn emit_changed(&mut self, trigger_completion: bool, cx: &mut Context<Self>) {
        self.scroll_cursor_into_view();
        cx.emit(CodeEditorEvent::Interacted);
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

        // Word & document shortcuts (`Ctrl+[Shift]+Left/Right/Home/End/Backspace/Delete`)
        if primary && !mods.alt {
            match key {
                "left" => {
                    cx.stop_propagation();
                    self.buffer.move_word_left(shift);
                    self.scroll_cursor_into_view();
                    cx.notify();
                    return;
                }
                "right" => {
                    cx.stop_propagation();
                    self.buffer.move_word_right(shift);
                    self.scroll_cursor_into_view();
                    cx.notify();
                    return;
                }
                "home" => {
                    cx.stop_propagation();
                    self.buffer.move_doc_start(shift);
                    self.scroll_cursor_into_view();
                    cx.notify();
                    return;
                }
                "end" => {
                    cx.stop_propagation();
                    self.buffer.move_doc_end(shift);
                    self.scroll_cursor_into_view();
                    cx.notify();
                    return;
                }
                "backspace" => {
                    cx.stop_propagation();
                    if !self.read_only && self.buffer.delete_word_backward() {
                        self.emit_changed(false, cx);
                    }
                    return;
                }
                "delete" => {
                    cx.stop_propagation();
                    if !self.read_only && self.buffer.delete_word_forward() {
                        self.emit_changed(false, cx);
                    }
                    return;
                }
                _ => {}
            }
        }

        // Option/Alt+Left/Right word navigation & selection (macOS convention)
        if mods.alt && !primary {
            match key {
                "left" => {
                    cx.stop_propagation();
                    self.buffer.move_word_left(shift);
                    self.scroll_cursor_into_view();
                    cx.notify();
                    return;
                }
                "right" => {
                    cx.stop_propagation();
                    self.buffer.move_word_right(shift);
                    self.scroll_cursor_into_view();
                    cx.notify();
                    return;
                }
                _ => {}
            }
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
                    let (line, _) = self.buffer.offset_to_line_col(self.buffer.cursor());
                    if line < PAGE_LINES {
                        self.buffer.move_doc_start(shift);
                    } else {
                        self.buffer.move_vertical(-(PAGE_LINES as isize), shift);
                    }
                    self.scroll_cursor_into_view();
                    cx.notify();
                    return;
                }
                "pagedown" => {
                    cx.stop_propagation();
                    let (line, _) = self.buffer.offset_to_line_col(self.buffer.cursor());
                    if line + PAGE_LINES >= self.buffer.line_count() {
                        self.buffer.move_doc_end(shift);
                    } else {
                        self.buffer.move_vertical(PAGE_LINES as isize, shift);
                    }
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

    fn offset_at_line_x(&mut self, line_index: usize, position_x: gpui::Pixels, cx: &App) -> usize {
        self.ensure_markdown_fences();
        let line_range = self.buffer.line_range(line_index);
        let line_text = self.buffer.line_text(line_index);
        let line_len = line_text.chars().count();
        let local_x = f32::from(position_x) - self.origin_x.get();
        let display_col = if local_x > GUTTER_WIDTH {
            ((local_x - GUTTER_WIDTH + self.scroll_x) / APPROX_CHAR_WIDTH)
                .floor()
                .max(0.0) as usize
        } else {
            0
        };
        let cursor = self.buffer.cursor();
        let selection = self.buffer.selection();
        let cursor_on_line = cursor >= line_range.start && cursor <= line_range.end;
        let line_has_selection = line_intersects_selection(&line_range, selection.as_ref());
        let use_live_map = self.markdown_live_preview
            && self.language == CodeLanguage::Markdown
            && !cursor_on_line
            && !line_has_selection;
        let col = if use_live_map {
            let fence_state = self
                .markdown_fences
                .get(line_index)
                .copied()
                .unwrap_or(MarkdownFenceState::Outside);
            let palette = cx.theme().palette;
            let formatted = format_markdown_live_line(line_text, fence_state, &palette);
            formatted.map_display_col(display_col).min(line_len)
        } else {
            display_col.min(line_len)
        };
        self.buffer.line_col_to_offset(line_index, col)
    }

    fn click_line(
        &mut self,
        line_index: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let offset = self.offset_at_line_x(line_index, event.position.x, cx);
        match (event.click_count, event.modifiers.shift) {
            (2, _) => {
                self.mouse_selecting = false;
                self.buffer.select_word_at(offset);
            }
            (n, _) if n >= 3 => {
                self.mouse_selecting = false;
                self.buffer.select_line_at(line_index);
            }
            _ => {
                self.mouse_selecting = true;
                self.buffer.move_to(offset, event.modifiers.shift);
            }
        }
        self.scroll_cursor_into_view();
        cx.emit(CodeEditorEvent::Interacted);
        cx.stop_propagation();
        cx.notify();
    }

    fn drag_select_line(
        &mut self,
        line_index: usize,
        event: &gpui::MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        if !self.mouse_selecting {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.mouse_selecting = false;
            return;
        }
        let offset = self.offset_at_line_x(line_index, event.position.x, cx);
        if self.buffer.cursor() != offset {
            self.buffer.move_to(offset, true);
            self.scroll_cursor_into_view();
            cx.notify();
        }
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
    scroll_x: f32,
    markdown_live_preview: bool,
    fence_state: MarkdownFenceState,
    palette: &'a Palette,
}

fn line_intersects_selection(line_range: &Range<usize>, selection: Option<&Range<usize>>) -> bool {
    let Some(sel) = selection else {
        return false;
    };
    if line_range.is_empty() {
        sel.start <= line_range.start && sel.end >= line_range.start
    } else {
        sel.start < line_range.end && sel.end > line_range.start
    }
}

fn compute_markdown_fence_states(buffer: &CodeEditorBuffer) -> Vec<MarkdownFenceState> {
    let count = buffer.line_count();
    let mut states = Vec::with_capacity(count);
    let mut active_fence: Option<(char, usize, CodeLanguage)> = None;

    for idx in 0..count {
        let line = buffer.line_text(idx);
        let trimmed = line.trim_start();
        if let Some((fence_char, fence_len, fence_lang)) = active_fence {
            let run_len = trimmed.chars().take_while(|&c| c == fence_char).count();
            let rest = &trimmed[run_len..];
            if run_len >= fence_len && rest.trim().is_empty() {
                states.push(MarkdownFenceState::Closing);
                active_fence = None;
            } else {
                states.push(MarkdownFenceState::Inside(fence_lang));
            }
            continue;
        }

        let fence_char = if trimmed.starts_with("```") {
            Some('`')
        } else if trimmed.starts_with("~~~") {
            Some('~')
        } else {
            None
        };
        if let Some(ch) = fence_char {
            let run_len = trimmed.chars().take_while(|&c| c == ch).count();
            let info = trimmed[run_len..].trim();
            if ch == '`' && info.contains('`') {
                states.push(MarkdownFenceState::Outside);
                continue;
            }
            let lang_hint = info.split_whitespace().next().unwrap_or("");
            let lang = CodeLanguage::from_hint(lang_hint);
            states.push(MarkdownFenceState::Opening(lang));
            active_fence = Some((ch, run_len, lang));
        } else {
            states.push(MarkdownFenceState::Outside);
        }
    }

    states
}

#[derive(Clone, Debug, PartialEq)]
struct FormattedMarkdownLine {
    display_text: String,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    display_to_raw_cols: Vec<usize>,
    is_divider: bool,
    is_quote: bool,
    is_code_block: bool,
}

impl FormattedMarkdownLine {
    /// Maps a 0-based column in `display_text` to the corresponding 0-based column in raw text.
    fn map_display_col(&self, display_col: usize) -> usize {
        if self.display_to_raw_cols.is_empty() {
            return 0;
        }
        self.display_to_raw_cols
            .get(display_col)
            .copied()
            .unwrap_or_else(|| *self.display_to_raw_cols.last().unwrap_or(&0))
    }
}

fn is_markdown_divider(trimmed: &str) -> bool {
    let trimmed = trimmed.trim_end();
    let mut chars = trimmed.chars().filter(|c| !c.is_whitespace());
    let Some(first) = chars.next() else {
        return false;
    };
    if !matches!(first, '-' | '*' | '_') {
        return false;
    }
    let mut count = 1usize;
    for ch in chars {
        if ch != first {
            return false;
        }
        count += 1;
    }
    count >= 3
}

fn merge_highlight_style(base: HighlightStyle, overlay: HighlightStyle) -> HighlightStyle {
    HighlightStyle {
        color: overlay.color.or(base.color),
        background_color: overlay.background_color.or(base.background_color),
        font_weight: overlay.font_weight.or(base.font_weight),
        font_style: overlay.font_style.or(base.font_style),
        underline: overlay.underline.or(base.underline),
        strikethrough: overlay.strikethrough.or(base.strikethrough),
        fade_out: overlay.fade_out.or(base.fade_out),
    }
}

fn find_matching_backticks(s: &str, tick_count: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = tick_count;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            if i - start == tick_count && start > tick_count {
                return Some(start);
            }
            continue;
        }
        i += s[i..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

fn find_closing_double_delim(
    raw_slice: &str,
    pos: usize,
    delim: &str,
    require_word_boundary: bool,
) -> Option<usize> {
    let rest = &raw_slice[pos..];
    if rest.len() <= 4 {
        return None;
    }
    if require_word_boundary
        && pos > 0
        && raw_slice[..pos]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
    {
        return None;
    }
    let inner_start = &rest[2..];
    if inner_start.starts_with(char::is_whitespace) {
        return None;
    }
    let mut search_at = 2;
    while let Some(rel) = rest[search_at..].find(delim) {
        let end_pos = search_at + rel;
        if end_pos > 2
            && !rest[2..end_pos]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace)
        {
            if require_word_boundary
                && rest[end_pos + 2..]
                    .chars()
                    .next()
                    .is_some_and(char::is_alphanumeric)
            {
                search_at = end_pos + 2;
                continue;
            }
            return Some(end_pos);
        }
        search_at = end_pos + 1;
    }
    None
}

fn find_closing_single_delim(
    raw_slice: &str,
    pos: usize,
    delim: char,
    require_word_boundary: bool,
) -> Option<usize> {
    let rest = &raw_slice[pos..];
    if rest.len() <= 2 {
        return None;
    }
    if require_word_boundary
        && pos > 0
        && raw_slice[..pos]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
    {
        return None;
    }
    let after_open = &rest[1..];
    if after_open.starts_with(char::is_whitespace) || after_open.starts_with(delim) {
        return None;
    }
    let mut idx = 1;
    while idx < rest.len() {
        let ch = rest[idx..].chars().next()?;
        if ch == '\\' {
            idx += 1;
            if let Some(next_ch) = rest[idx..].chars().next() {
                idx += next_ch.len_utf8();
            }
            continue;
        }
        if ch == delim {
            let prev_is_ws = rest[1..idx]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
            let next_is_same = rest[idx + 1..].starts_with(delim);
            if idx > 1 && !prev_is_ws && !next_is_same {
                if require_word_boundary
                    && rest[idx + 1..]
                        .chars()
                        .next()
                        .is_some_and(char::is_alphanumeric)
                {
                    idx += 1;
                    continue;
                }
                return Some(idx);
            }
        }
        idx += ch.len_utf8();
    }
    None
}

fn parse_markdown_link(rest: &str) -> Option<(usize, usize)> {
    if !rest.starts_with('[') {
        return None;
    }
    let close_bracket = rest[1..].find(']').map(|idx| idx + 1)?;
    if close_bracket <= 1 || !rest[close_bracket + 1..].starts_with('(') {
        return None;
    }
    let url_start = close_bracket + 2;
    let close_paren = rest[url_start..].find(')').map(|idx| url_start + idx)?;
    Some((close_bracket, close_paren))
}

fn parse_markdown_inline(
    raw_slice: &str,
    raw_col_start: usize,
    base_style: HighlightStyle,
    palette: &Palette,
    out_text: &mut String,
    out_col_map: &mut Vec<usize>,
    out_layers: &mut Vec<(Range<usize>, HighlightStyle)>,
) {
    let mut pos = 0usize;
    let mut raw_col = raw_col_start;

    while pos < raw_slice.len() {
        let rest = &raw_slice[pos..];

        // Escaped markdown punctuation (`\*`, `\_`, etc.).
        if rest.starts_with('\\')
            && let Some(escaped) = rest[1..].chars().next()
            && matches!(escaped, '*' | '_' | '`' | '[' | ']' | '~' | '\\')
        {
            let start = out_text.len();
            out_text.push(escaped);
            out_col_map.push(raw_col + 1);
            if base_style != HighlightStyle::default() {
                out_layers.push((start..out_text.len(), base_style));
            }
            pos += 1 + escaped.len_utf8();
            raw_col += 2;
            continue;
        }

        // Inline code span: `code`
        if rest.starts_with('`') {
            let tick_count = rest.bytes().take_while(|&b| b == b'`').count();
            if let Some(end_rel) = find_matching_backticks(rest, tick_count) {
                let inner = &rest[tick_count..end_rel];
                let inner_raw_col = raw_col + tick_count;
                let disp_start = out_text.len();
                for (offset_col, ch) in inner.chars().enumerate() {
                    out_text.push(ch);
                    out_col_map.push(inner_raw_col + offset_col);
                }
                let disp_end = out_text.len();
                if disp_start < disp_end {
                    let style = merge_highlight_style(
                        base_style,
                        HighlightStyle {
                            color: Some(palette.status.success_fg.into()),
                            background_color: Some(palette.fill.selected_raised.into()),
                            ..Default::default()
                        },
                    );
                    out_layers.push((disp_start..disp_end, style));
                }
                let consumed_bytes = end_rel + tick_count;
                raw_col += rest[..consumed_bytes].chars().count();
                pos += consumed_bytes;
                continue;
            }
        }

        // Link: [label](url)
        if rest.starts_with('[')
            && let Some((close_bracket, close_paren)) = parse_markdown_link(rest)
        {
            let label = &rest[1..close_bracket];
            let link_style = merge_highlight_style(
                base_style,
                HighlightStyle {
                    color: Some(palette.accent.fg.into()),
                    underline: Some(UnderlineStyle {
                        thickness: px(1.0),
                        color: Some(palette.accent.fg.into()),
                        wavy: false,
                    }),
                    ..Default::default()
                },
            );
            parse_markdown_inline(
                label,
                raw_col + 1,
                link_style,
                palette,
                out_text,
                out_col_map,
                out_layers,
            );
            let consumed_bytes = close_paren + 1;
            raw_col += rest[..consumed_bytes].chars().count();
            pos += consumed_bytes;
            continue;
        }

        // Bold: **text** or __text__
        if (rest.starts_with("**") || rest.starts_with("__"))
            && let Some(end_rel) =
                find_closing_double_delim(raw_slice, pos, &rest[..2], rest.starts_with("__"))
        {
            let bold_style = merge_highlight_style(
                base_style,
                HighlightStyle {
                    font_weight: Some(FontWeight::BOLD),
                    ..Default::default()
                },
            );
            parse_markdown_inline(
                &rest[2..end_rel],
                raw_col + 2,
                bold_style,
                palette,
                out_text,
                out_col_map,
                out_layers,
            );
            let consumed_bytes = end_rel + 2;
            raw_col += rest[..consumed_bytes].chars().count();
            pos += consumed_bytes;
            continue;
        }

        // Strikethrough: ~~text~~
        if rest.starts_with("~~")
            && let Some(end_rel) = find_closing_double_delim(raw_slice, pos, "~~", false)
        {
            let strike_style = merge_highlight_style(
                base_style,
                HighlightStyle {
                    color: Some(palette.text.tertiary.into()),
                    strikethrough: Some(StrikethroughStyle {
                        thickness: px(1.0),
                        color: Some(palette.text.tertiary.into()),
                    }),
                    ..Default::default()
                },
            );
            parse_markdown_inline(
                &rest[2..end_rel],
                raw_col + 2,
                strike_style,
                palette,
                out_text,
                out_col_map,
                out_layers,
            );
            let consumed_bytes = end_rel + 2;
            raw_col += rest[..consumed_bytes].chars().count();
            pos += consumed_bytes;
            continue;
        }

        // Italic: *text* or _text_
        if (rest.starts_with('*') || rest.starts_with('_'))
            && let Some(delim) = rest.chars().next()
            && let Some(end_rel) = find_closing_single_delim(raw_slice, pos, delim, delim == '_')
        {
            let italic_style = merge_highlight_style(
                base_style,
                HighlightStyle {
                    font_style: Some(FontStyle::Italic),
                    ..Default::default()
                },
            );
            parse_markdown_inline(
                &rest[1..end_rel],
                raw_col + 1,
                italic_style,
                palette,
                out_text,
                out_col_map,
                out_layers,
            );
            let consumed_bytes = end_rel + 1;
            raw_col += rest[..consumed_bytes].chars().count();
            pos += consumed_bytes;
            continue;
        }

        // Literal character.
        let ch = rest.chars().next().expect("non-empty slice has char");
        let start = out_text.len();
        out_text.push(ch);
        out_col_map.push(raw_col);
        if base_style != HighlightStyle::default() {
            out_layers.push((start..out_text.len(), base_style));
        }
        pos += ch.len_utf8();
        raw_col += 1;
    }
}

fn format_markdown_live_line(
    line_text: &str,
    fence_state: MarkdownFenceState,
    palette: &Palette,
) -> FormattedMarkdownLine {
    let raw_chars = line_text.chars().count();
    let mut display_text = String::new();
    let mut display_to_raw_cols = Vec::new();
    let mut layers: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut is_divider = false;
    let mut is_quote = false;
    let mut is_code_block = false;

    match fence_state {
        MarkdownFenceState::Opening(_) => {
            is_code_block = true;
            let trimmed = line_text.trim_start();
            let indent_chars = line_text[..line_text.len() - trimmed.len()].chars().count();
            let fence_chars = trimmed
                .chars()
                .take_while(|&c| c == '`' || c == '~')
                .count();
            let info = trimmed[fence_chars..].trim();
            if !info.is_empty() {
                let info_offset = line_text.len() - trimmed.len() + fence_chars;
                let leading_ws_in_info = trimmed[fence_chars..]
                    .chars()
                    .take_while(|c| c.is_whitespace())
                    .count();
                let start_col = indent_chars + fence_chars + leading_ws_in_info;
                let _ = info_offset;
                for (idx, ch) in info.chars().enumerate() {
                    display_text.push(ch);
                    display_to_raw_cols.push(start_col + idx);
                }
                layers.push((
                    0..display_text.len(),
                    HighlightStyle {
                        color: Some(palette.text.tertiary.into()),
                        font_style: Some(FontStyle::Italic),
                        ..Default::default()
                    },
                ));
            }
        }
        MarkdownFenceState::Closing => {
            is_code_block = true;
        }
        MarkdownFenceState::Inside(lang) => {
            is_code_block = true;
            display_text.push_str(line_text);
            for col in 0..raw_chars {
                display_to_raw_cols.push(col);
            }
            for tok in tokenize_line(lang, line_text) {
                let color = token_color(tok.kind, palette);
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
        MarkdownFenceState::Outside => {
            let indent_bytes = line_text
                .char_indices()
                .find(|(_, ch)| *ch != ' ' && *ch != '\t')
                .map_or(line_text.len(), |(idx, _)| idx);
            let indent_slice = &line_text[..indent_bytes];
            let indent_chars = indent_slice.chars().count();
            let trimmed = &line_text[indent_bytes..];

            if is_markdown_divider(trimmed) {
                is_divider = true;
            } else if let Some(hashes) = trimmed
                .bytes()
                .take_while(|&b| b == b'#')
                .count()
                .checked_sub(0)
                .filter(|&n| (1..=6).contains(&n) && trimmed.as_bytes().get(n) == Some(&b' '))
            {
                for (idx, ch) in indent_slice.chars().enumerate() {
                    display_text.push(ch);
                    display_to_raw_cols.push(idx);
                }
                let content = &trimmed[hashes + 1..];
                let raw_col_start = indent_chars + hashes + 1;
                let heading_color = if hashes <= 2 {
                    palette.accent.fg
                } else {
                    palette.text.primary
                };
                parse_markdown_inline(
                    content,
                    raw_col_start,
                    HighlightStyle {
                        color: Some(heading_color.into()),
                        font_weight: Some(FontWeight::BOLD),
                        ..Default::default()
                    },
                    palette,
                    &mut display_text,
                    &mut display_to_raw_cols,
                    &mut layers,
                );
            } else if trimmed.starts_with('>')
                && (trimmed.len() == 1 || trimmed.as_bytes().get(1) == Some(&b' '))
            {
                is_quote = true;
                for (idx, ch) in indent_slice.chars().enumerate() {
                    display_text.push(ch);
                    display_to_raw_cols.push(idx);
                }
                let skip = if trimmed.starts_with("> ") { 2 } else { 1 };
                let content = &trimmed[skip..];
                parse_markdown_inline(
                    content,
                    indent_chars + skip,
                    HighlightStyle {
                        color: Some(palette.text.secondary.into()),
                        font_style: Some(FontStyle::Italic),
                        ..Default::default()
                    },
                    palette,
                    &mut display_text,
                    &mut display_to_raw_cols,
                    &mut layers,
                );
            } else if matches!(trimmed.as_bytes().first(), Some(b'-' | b'*' | b'+'))
                && (trimmed.get(1..6) == Some(" [ ] ")
                    || trimmed.get(1..6) == Some(" [x] ")
                    || trimmed.get(1..6) == Some(" [X] "))
            {
                for (idx, ch) in indent_slice.chars().enumerate() {
                    display_text.push(ch);
                    display_to_raw_cols.push(idx);
                }
                let checked = !matches!(trimmed.as_bytes().get(3), Some(b' '));
                let box_char = if checked { '☑' } else { '☐' };
                let box_color = if checked {
                    palette.status.success_fg
                } else {
                    palette.text.tertiary
                };
                let box_start = display_text.len();
                display_text.push(box_char);
                display_to_raw_cols.push(indent_chars);
                let box_end = display_text.len();
                display_text.push(' ');
                display_to_raw_cols.push(indent_chars + 5);
                layers.push((
                    box_start..box_end,
                    HighlightStyle {
                        color: Some(box_color.into()),
                        ..Default::default()
                    },
                ));
                let content = &trimmed[6..];
                let content_style = if checked {
                    HighlightStyle {
                        color: Some(palette.text.secondary.into()),
                        ..Default::default()
                    }
                } else {
                    HighlightStyle::default()
                };
                parse_markdown_inline(
                    content,
                    indent_chars + 6,
                    content_style,
                    palette,
                    &mut display_text,
                    &mut display_to_raw_cols,
                    &mut layers,
                );
            } else if matches!(trimmed.as_bytes().first(), Some(b'-' | b'*' | b'+'))
                && trimmed.as_bytes().get(1) == Some(&b' ')
            {
                for (idx, ch) in indent_slice.chars().enumerate() {
                    display_text.push(ch);
                    display_to_raw_cols.push(idx);
                }
                let bullet_start = display_text.len();
                display_text.push('•');
                display_to_raw_cols.push(indent_chars);
                let bullet_end = display_text.len();
                display_text.push(' ');
                display_to_raw_cols.push(indent_chars + 1);
                layers.push((
                    bullet_start..bullet_end,
                    HighlightStyle {
                        color: Some(palette.accent.fg.into()),
                        ..Default::default()
                    },
                ));
                let content = &trimmed[2..];
                parse_markdown_inline(
                    content,
                    indent_chars + 2,
                    HighlightStyle::default(),
                    palette,
                    &mut display_text,
                    &mut display_to_raw_cols,
                    &mut layers,
                );
            } else {
                parse_markdown_inline(
                    line_text,
                    0,
                    HighlightStyle::default(),
                    palette,
                    &mut display_text,
                    &mut display_to_raw_cols,
                    &mut layers,
                );
            }
        }
    }

    if display_text.is_empty() {
        display_text.push(' ');
        display_to_raw_cols.push(0);
    }
    display_to_raw_cols.push(raw_chars);

    let highlights = flatten_highlights(&layers, display_text.len());
    FormattedMarkdownLine {
        display_text,
        highlights,
        display_to_raw_cols,
        is_divider,
        is_quote,
        is_code_block,
    }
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
                    background_color: Some(p.selection.bg.into()),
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
    let line_has_selection = line_intersects_selection(&line_range, ctx.selection.as_ref());
    let use_live_markdown = ctx.markdown_live_preview
        && ctx.language == CodeLanguage::Markdown
        && !cursor_on_line
        && !line_has_selection;

    let (display_text, highlights, extra_ghost_lines, is_divider, is_quote, is_code_block) =
        if use_live_markdown {
            let formatted = format_markdown_live_line(line_text, ctx.fence_state, p);
            (
                formatted.display_text,
                formatted.highlights,
                0usize,
                formatted.is_divider,
                formatted.is_quote,
                formatted.is_code_block,
            )
        } else {
            let (text, hl, extra_ghost) =
                build_line_display_and_highlights(line_text, line_range, ctx);
            (text, hl, extra_ghost, false, false, false)
        };

    let gutter_ink = if cursor_on_line {
        p.text.primary
    } else {
        p.text.tertiary
    };
    let row_bg = if cursor_on_line {
        p.surface.raised
    } else if is_code_block {
        p.surface.sunken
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
                .h_full()
                .flex()
                .items_center()
                .justify_end()
                .pr(px(SPACE_3))
                .when(is_quote, |el| el.border_r_2().border_color(p.border.strong))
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
                .when(is_divider, |el| {
                    el.child(div().flex_1().h(px(1.0)).bg(p.border.subtle))
                })
                .when(!is_divider, |el| {
                    el.child(
                        div().flex_none().ml(px(-ctx.scroll_x)).child(
                            StyledText::new(SharedString::from(display_text))
                                .with_highlights(highlights),
                        ),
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
                    })
                }),
        )
}

impl Render for CodeEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_markdown_fences();
        self.clamp_scroll_x();
        let theme = *cx.theme();
        let p = theme.palette;
        let line_count = self.buffer.line_count();
        let (cursor_line, cursor_col) = self.buffer.offset_to_line_col(self.buffer.cursor());
        let autocomplete_label = self.footer_autocomplete_label();
        let autocomplete_enabled = self.autocomplete_enabled;
        let autocomplete_loading = self.autocomplete_loading;
        let has_ghost = self.buffer.ghost_text().is_some();
        let max_scroll_x = self.max_scroll_x();
        let code_viewport = self.code_viewport_width();
        let scroll_x = self.scroll_x;

        let lines = uniform_list(
            (self.id.clone(), "lines"),
            line_count,
            cx.processor(move |this, range: Range<usize>, window, cx| {
                this.ensure_markdown_fences();
                let palette = cx.theme().palette;
                let is_focused = this.focus_handle.is_focused(window);
                let cursor = this.buffer.cursor();
                let selection = this.buffer.selection();
                let ghost = this.buffer.ghost_text();
                let lang = this.language;
                let scroll_x = this.scroll_x;
                let markdown_live_preview = this.markdown_live_preview;
                range
                    .map(|line_idx| {
                        let line_range = this.buffer.line_range(line_idx);
                        let line_text = this.buffer.line_text(line_idx);
                        let fence_state = this
                            .markdown_fences
                            .get(line_idx)
                            .copied()
                            .unwrap_or(MarkdownFenceState::Outside);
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
                                scroll_x,
                                markdown_live_preview,
                                fence_state,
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
                        .on_mouse_move(cx.listener(
                            move |editor, event: &gpui::MouseMoveEvent, _, cx| {
                                editor.drag_select_line(line_idx, event, cx);
                            },
                        ))
                        .into_any_element()
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.scroll_handle)
        .flex_1()
        .size_full();

        let horizontal_scrollbar = if max_scroll_x > 0.0
            && let Some(geom) = thumb(code_viewport, max_scroll_x, scroll_x)
        {
            let bar_height = SIZE_SCROLLBAR_THICKNESS + SPACE_1 * 2.0;
            Some(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .w_full()
                    .h(px(bar_height))
                    .bg(p.surface.canvas)
                    .child(div().flex_none().w(px(GUTTER_WIDTH)).h_full())
                    .child(
                        div()
                            .id((self.id.clone(), "hscroll-track"))
                            .debug_selector(|| "code-editor-hscroll-track".to_owned())
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                    let pointer = f32::from(event.position.x)
                                        - this.origin_x.get()
                                        - GUTTER_WIDTH;
                                    let viewport = this.code_viewport_width();
                                    let max_x = this.max_scroll_x();
                                    let Some(current) = thumb(viewport, max_x, this.scroll_x)
                                    else {
                                        return;
                                    };
                                    let step = if pointer < current.start {
                                        -viewport
                                    } else if pointer > current.start + current.length {
                                        viewport
                                    } else {
                                        return;
                                    };
                                    this.scroll_x = (this.scroll_x + step).clamp(0.0, max_x);
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .id((self.id.clone(), "hscroll-thumb"))
                                    .debug_selector(|| "code-editor-hscroll-thumb".to_owned())
                                    .absolute()
                                    .top(px(SPACE_1))
                                    .left(px(geom.start))
                                    .w(px(geom.length))
                                    .h(px(SIZE_SCROLLBAR_THICKNESS))
                                    .rounded(px(RADIUS_XS))
                                    .bg(p.border.strong)
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                                            this.h_scroll_drag = Some(HorizontalScrollDrag {
                                                start_x: f32::from(event.position.x),
                                                start_scroll_x: this.scroll_x,
                                            });
                                            cx.notify();
                                        }),
                                    )
                                    .on_drag(DraggedHorizontalThumb, |_, _, _, cx| {
                                        cx.new(|_| EmptyView)
                                    })
                                    .on_drag_move::<DraggedHorizontalThumb>(cx.listener(
                                        |this,
                                         event: &DragMoveEvent<DraggedHorizontalThumb>,
                                         _,
                                         cx| {
                                            let Some(drag) = this.h_scroll_drag else {
                                                return;
                                            };
                                            let delta =
                                                f32::from(event.event.position.x) - drag.start_x;
                                            let next = dragged_scroll(
                                                this.code_viewport_width(),
                                                this.max_scroll_x(),
                                                drag.start_scroll_x,
                                                delta,
                                            );
                                            if (next - this.scroll_x).abs() > f32::EPSILON {
                                                this.scroll_x = next;
                                                cx.notify();
                                            }
                                        },
                                    )),
                            ),
                    ),
            )
        } else {
            None
        };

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
        let viewport_width_probe = self.viewport_width.clone();
        let entity_id = cx.entity_id();
        let bounds_probe = canvas(
            move |bounds, _, cx| {
                let prev_width = viewport_width_probe.get();
                let next_width = f32::from(bounds.size.width);
                origin_x_probe.set(f32::from(bounds.origin.x));
                viewport_width_probe.set(next_width);
                if (next_width - prev_width).abs() > 0.5 {
                    cx.notify(entity_id);
                }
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
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.mouse_selecting = false;
                    if this.h_scroll_drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.mouse_selecting = false;
                    if this.h_scroll_drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .child(bounds_probe)
            .child(
                div()
                    .id((self.id.clone(), "lines-viewport"))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .on_scroll(cx.listener(Self::handle_scroll))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            window.focus(&this.focus_handle, cx);
                            cx.emit(CodeEditorEvent::Interacted);
                        }),
                    )
                    .child(lines),
            )
            .children(horizontal_scrollbar)
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{Modifiers, TestAppContext};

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
                scroll_x: 0.0,
                markdown_live_preview: false,
                fence_state: MarkdownFenceState::Outside,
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
            Some(palette.selection.bg.into())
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

    #[test]
    fn mdx_language_hint_and_path_map_to_markdown() {
        assert_eq!(CodeLanguage::from_hint("mdx"), CodeLanguage::Markdown);
        assert_eq!(CodeLanguage::from_hint("MDX"), CodeLanguage::Markdown);
        assert_eq!(
            CodeLanguage::from_path("docs/getting-started.mdx"),
            CodeLanguage::Markdown
        );
    }

    #[test]
    fn buffer_max_line_chars_tracks_edits_undo_redo_and_reset() {
        let mut buf = CodeEditorBuffer::new("short\nlonger line here\nmid");
        assert_eq!(buf.max_line_chars(), 16);

        buf.move_to(buf.line_col_to_offset(0, 5), false);
        buf.insert_text(" + much much longer text");
        assert_eq!(buf.max_line_chars(), 29);

        assert!(buf.undo());
        assert_eq!(buf.max_line_chars(), 16);
        assert!(buf.redo());
        assert_eq!(buf.max_line_chars(), 29);

        buf.reset_content("abc\n12");
        assert_eq!(buf.max_line_chars(), 3);
    }

    #[test]
    fn markdown_live_formatter_handles_blocks_inlines_fences_and_col_mapping() {
        let palette = Palette::DARK;

        let heading =
            format_markdown_live_line("## **Title** here", MarkdownFenceState::Outside, &palette);
        assert_eq!(heading.display_text, "Title here");
        // Display col 0 ('T') maps to raw col 5 (after "## **").
        assert_eq!(heading.map_display_col(0), 5);
        // Display col 5 (' ') maps to raw col 12 (after "## **Title**").
        assert_eq!(heading.map_display_col(5), 12);

        let link_line = format_markdown_live_line(
            "See [Docs](https://example.com) and ~~old~~ `code` _ital_ snake_case",
            MarkdownFenceState::Outside,
            &palette,
        );
        assert_eq!(
            link_line.display_text,
            "See Docs and old code ital snake_case"
        );
        // 'D' in "Docs" is display col 4 -> raw col 5 (after "See [").
        assert_eq!(link_line.map_display_col(4), 5);
        // 'a' in "and" is display col 9 -> raw col 32 (after "See [Docs](https://example.com) ").
        assert_eq!(link_line.map_display_col(9), 32);
        // 'c' in "code" is display col 17 -> raw col 45 (after opening '`').
        assert_eq!(link_line.map_display_col(17), 45);
        // snake_case underscores are preserved.
        assert!(link_line.display_text.contains("snake_case"));

        let bullet =
            format_markdown_live_line("- Bullet *item*", MarkdownFenceState::Outside, &palette);
        assert_eq!(bullet.display_text, "• Bullet item");
        assert_eq!(bullet.map_display_col(2), 2);
        assert_eq!(bullet.map_display_col(9), 10);

        let unchecked =
            format_markdown_live_line("- [ ] Todo", MarkdownFenceState::Outside, &palette);
        assert_eq!(unchecked.display_text, "☐ Todo");
        assert_eq!(unchecked.map_display_col(2), 6);

        let checked =
            format_markdown_live_line("- [x] Done", MarkdownFenceState::Outside, &palette);
        assert_eq!(checked.display_text, "☑ Done");
        assert_eq!(checked.map_display_col(2), 6);

        let quote =
            format_markdown_live_line("> Quoted **note**", MarkdownFenceState::Outside, &palette);
        assert!(quote.is_quote);
        assert_eq!(quote.display_text, "Quoted note");
        assert_eq!(quote.map_display_col(0), 2);

        let divider = format_markdown_live_line("---", MarkdownFenceState::Outside, &palette);
        assert!(divider.is_divider);

        let doc = CodeEditorBuffer::new("```rust\nlet **x** = 1;\n```\nafter");
        let fences = compute_markdown_fence_states(&doc);
        assert_eq!(
            fences,
            vec![
                MarkdownFenceState::Opening(CodeLanguage::Rust),
                MarkdownFenceState::Inside(CodeLanguage::Rust),
                MarkdownFenceState::Closing,
                MarkdownFenceState::Outside,
            ]
        );
        let inside_fence = format_markdown_live_line("let **x** = 1;", fences[1], &palette);
        assert!(inside_fence.is_code_block);
        assert_eq!(inside_fence.display_text, "let **x** = 1;");
        assert_eq!(inside_fence.map_display_col(4), 4);
    }

    #[gpui::test]
    fn horizontal_scroll_wheel_shift_wheel_drag_click_and_reset_work(cx: &mut TestAppContext) {
        let long_line = (0..120)
            .map(|i| char::from(b'a' + (i % 26) as u8))
            .collect::<String>();
        let content = (0..40)
            .map(|i| {
                if i == 0 {
                    long_line.clone()
                } else {
                    format!("line {i}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");

        let events: Rc<RefCell<Vec<CodeEditorEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let events_sink = events.clone();

        let (view, cx) = cx.add_window_view(|_, cx| {
            let editor = cx.new(|cx| {
                CodeEditor::new("hscroll-editor", CodeLanguage::Plain, cx).with_text(&content)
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
                    div()
                        .w(px(320.0))
                        .h(px(220.0))
                        .flex()
                        .flex_col()
                        .child(self.editor.clone())
                }
            }
            Host { editor, _sub }
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let thumb_bounds = cx
            .debug_bounds("code-editor-hscroll-thumb")
            .expect("horizontal scrollbar thumb renders on overflow");
        let track_bounds = cx
            .debug_bounds("code-editor-hscroll-track")
            .expect("horizontal scrollbar track renders on overflow");
        assert!(thumb_bounds.size.width > px(0.0));
        assert!(track_bounds.size.width > thumb_bounds.size.width);
        assert!(
            cx.debug_bounds("code-editor-line-0").is_some(),
            "line 0 must exist before scroll"
        );

        let editor_bounds = cx.debug_bounds("code-editor").expect("code-editor bounds");

        // Horizontal scroll delta moves scroll_x right.
        cx.simulate_event(ScrollEvent {
            position: editor_bounds.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(-80.0), px(0.0))),
            modifiers: Modifiers::none(),
            ..Default::default()
        });
        cx.run_until_parked();
        let after_horiz_wheel = view.read_with(cx, |host, cx| host.editor.read(cx).scroll_x());
        assert!(
            (after_horiz_wheel - 80.0).abs() < 1.0,
            "expected scroll_x near 80.0, got {after_horiz_wheel}"
        );

        // Shift + vertical wheel also scrolls horizontally.
        cx.simulate_event(ScrollEvent {
            position: editor_bounds.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-40.0))),
            modifiers: Modifiers::shift(),
            ..Default::default()
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let (after_shift_wheel, scroll_y_after_shift) = view.read_with(cx, |host, cx| {
            let ed = host.editor.read(cx);
            (
                ed.scroll_x(),
                f32::from(ed.scroll_handle.0.borrow().base_handle.offset().y),
            )
        });
        assert!(
            (after_shift_wheel - 120.0).abs() < 1.0,
            "expected scroll_x near 120.0 after Shift+wheel, got {after_shift_wheel}"
        );
        assert_eq!(
            scroll_y_after_shift, 0.0,
            "Shift+wheel must not scroll vertically"
        );

        // Dragging the thumb updates scroll_x within bounds.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let thumb_center = cx
            .debug_bounds("code-editor-hscroll-thumb")
            .expect("thumb bounds")
            .center();
        cx.simulate_mouse_down(thumb_center, MouseButton::Left, Modifiers::none());
        for dx in [2.0, 20.0, 40.0] {
            cx.simulate_mouse_move(
                thumb_center + gpui::point(px(dx), px(0.0)),
                MouseButton::Left,
                Modifiers::none(),
            );
        }
        cx.simulate_mouse_up(
            thumb_center + gpui::point(px(40.0), px(0.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.run_until_parked();
        let (after_drag, max_x) = view.read_with(cx, |host, cx| {
            let ed = host.editor.read(cx);
            (ed.scroll_x(), ed.max_scroll_x())
        });
        assert!(
            after_drag > after_shift_wheel && after_drag <= max_x,
            "drag must increase scroll_x ({after_drag}) within max ({max_x})"
        );

        // Clicking line 0 with active scroll_x accounts for +scroll_x and emits Interacted.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let line0_bounds = cx
            .debug_bounds("code-editor-line-0")
            .expect("line 0 renders");
        let click_point = gpui::point(
            line0_bounds.origin.x + px(GUTTER_WIDTH + APPROX_CHAR_WIDTH * 3.0),
            line0_bounds.center().y,
        );
        cx.simulate_click(click_point, Modifiers::none());
        cx.run_until_parked();
        let (cursor_after_click, expected_min_col) = view.read_with(cx, |host, cx| {
            let ed = host.editor.read(cx);
            (
                ed.cursor(),
                (ed.scroll_x() / APPROX_CHAR_WIDTH).floor() as usize,
            )
        });
        assert!(
            cursor_after_click >= expected_min_col,
            "clicking at scrolled position must place cursor >= {expected_min_col}, got {cursor_after_click}"
        );
        assert!(
            events
                .borrow()
                .iter()
                .any(|e| matches!(e, CodeEditorEvent::Interacted)),
            "clicking line must emit CodeEditorEvent::Interacted"
        );

        // Typing also emits CodeEditorEvent::Interacted.
        events.borrow_mut().clear();
        cx.simulate_keystrokes("x");
        cx.run_until_parked();
        assert!(
            events
                .borrow()
                .iter()
                .any(|e| matches!(e, CodeEditorEvent::Interacted)),
            "typing must emit CodeEditorEvent::Interacted"
        );

        // Moving cursor to end scrolls horizontally to keep caret in view; home scrolls back.
        cx.simulate_keystrokes("end");
        cx.run_until_parked();
        let scroll_at_end = view.read_with(cx, |host, cx| host.editor.read(cx).scroll_x());
        assert!(scroll_at_end > 200.0);

        cx.simulate_keystrokes("home");
        cx.run_until_parked();
        let scroll_at_home = view.read_with(cx, |host, cx| host.editor.read(cx).scroll_x());
        assert_eq!(scroll_at_home, 0.0);

        // scroll_to_line scrolls vertically; reset_scroll returns scroll_x and vertical offset to 0.
        view.update(cx, |host, cx| {
            host.editor.update(cx, |ed, cx| {
                ed.scroll_to_line(30, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let scroll_y_after_jump = view.read_with(cx, |host, cx| {
            -f32::from(
                host.editor
                    .read(cx)
                    .scroll_handle
                    .0
                    .borrow()
                    .base_handle
                    .offset()
                    .y,
            )
        });
        assert!(
            scroll_y_after_jump > 0.0,
            "scroll_to_line(30) must scroll vertically, got {scroll_y_after_jump}"
        );
        assert!(
            cx.debug_bounds("code-editor-line-30").is_some(),
            "line 30 must render after scroll_to_line(30)"
        );

        view.update(cx, |host, cx| {
            host.editor.update(cx, |ed, cx| {
                ed.scroll_x = 50.0;
                ed.reset_scroll();
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let (reset_x, reset_y) = view.read_with(cx, |host, cx| {
            let ed = host.editor.read(cx);
            (
                ed.scroll_x(),
                f32::from(ed.scroll_handle.0.borrow().base_handle.offset().y),
            )
        });
        assert_eq!(reset_x, 0.0);
        assert_eq!(reset_y, 0.0);
        assert!(
            cx.debug_bounds("code-editor-line-0").is_some(),
            "line 0 must render after reset_scroll"
        );
    }

    #[gpui::test]
    fn markdown_live_edit_click_maps_display_col_to_raw_col_and_emits_interacted(
        cx: &mut TestAppContext,
    ) {
        let doc = "# Heading\n[Docs](https://example.com) tail\n- **Bold** item";
        let events: Rc<RefCell<Vec<CodeEditorEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let events_sink = events.clone();

        let (view, cx) = cx.add_window_view(|_, cx| {
            let editor = cx.new(|cx| {
                let mut ed =
                    CodeEditor::new("live-md-editor", CodeLanguage::Markdown, cx).with_text(doc);
                ed.set_markdown_live_preview(true, cx);
                ed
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
                    div()
                        .w(px(640.0))
                        .h(px(240.0))
                        .flex()
                        .flex_col()
                        .child(self.editor.clone())
                }
            }
            Host { editor, _sub }
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        // Cursor starts on line 0, so line 1 is inactive and displays "Docs tail".
        // Click display col 5 ('t' in "tail"): raw line 1 is "[Docs](https://example.com) tail",
        // where 't' sits at raw column 28.
        let line1_bounds = cx
            .debug_bounds("code-editor-line-1")
            .expect("line 1 renders");
        let click_point = gpui::point(
            line1_bounds.origin.x + px(GUTTER_WIDTH + APPROX_CHAR_WIDTH * 5.5),
            line1_bounds.center().y,
        );
        cx.simulate_click(click_point, Modifiers::none());
        cx.run_until_parked();

        let (line, col) = view.read_with(cx, |host, cx| {
            let ed = host.editor.read(cx);
            ed.buffer().offset_to_line_col(ed.cursor())
        });
        assert_eq!(line, 1);
        assert!(
            (27..=29).contains(&col),
            "clicking 't' in formatted \"Docs tail\" must map near raw col 28, got {col}"
        );
        assert!(
            events
                .borrow()
                .iter()
                .any(|e| matches!(e, CodeEditorEvent::Interacted))
        );
    }

    #[test]
    fn buffer_word_doc_and_multi_click_selection_helpers() {
        let mut buf = CodeEditorBuffer::new("alpha beta_two\ngamma delta");
        buf.move_word_right(true);
        assert_eq!(buf.selected_text(), Some("alpha "));
        buf.move_word_right(true);
        assert_eq!(buf.selected_text(), Some("alpha beta_two"));
        buf.move_word_left(true);
        assert_eq!(buf.selected_text(), Some("alpha "));
        buf.move_doc_end(true);
        assert_eq!(buf.selected_text(), Some("alpha beta_two\ngamma delta"));
        buf.move_doc_start(false);
        assert_eq!(buf.cursor(), 0);
        assert_eq!(buf.selection(), None);

        buf.select_word_at(8);
        assert_eq!(buf.selected_text(), Some("beta_two"));
        buf.select_line_at(1);
        assert_eq!(buf.selected_text(), Some("gamma delta"));
    }

    #[gpui::test]
    fn keyboard_and_mouse_drag_selection_copy_to_clipboard(cx: &mut TestAppContext) {
        let doc = "hello world\nsecond line\nthird line";
        let (view, cx) = cx.add_window_view(|_, cx| {
            CodeEditor::new("sel-editor", CodeLanguage::Markdown, cx).with_text(doc)
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let focus = view.read_with(cx, |ed, cx| ed.focus_handle(cx));
        cx.update(|window, cx| window.focus(&focus, cx));

        // Shift+Right & Ctrl+Shift+Right
        cx.simulate_keystrokes("ctrl-shift-right");
        cx.run_until_parked();
        view.read_with(cx, |ed, _| {
            assert_eq!(ed.buffer().selected_text(), Some("hello "));
        });

        // Ctrl+Shift+End & Ctrl+C
        cx.simulate_keystrokes("ctrl-shift-end ctrl-c");
        cx.run_until_parked();
        view.read_with(cx, |ed, _| {
            assert_eq!(ed.buffer().selected_text(), Some(doc));
        });
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .inspect(|copied| assert_eq!(copied, doc))
            .expect("clipboard text after Ctrl+C");

        // Ctrl+Shift+Home clears back to 0 when starting from 0 -> select from end back to start
        cx.simulate_keystrokes("ctrl-end ctrl-shift-home");
        cx.run_until_parked();
        view.read_with(cx, |ed, _| {
            assert_eq!(ed.buffer().selected_text(), Some(doc));
        });

        // Shift+PageDown from start selects whole 3-line doc
        cx.simulate_keystrokes("ctrl-home shift-pagedown");
        cx.run_until_parked();
        view.read_with(cx, |ed, _| {
            assert_eq!(ed.buffer().selected_text(), Some(doc));
        });

        // Mouse drag selection across line 0
        let line0 = cx
            .debug_bounds("code-editor-line-0")
            .expect("line 0 renders");
        let start = gpui::point(
            line0.origin.x + px(GUTTER_WIDTH + APPROX_CHAR_WIDTH * 0.2),
            line0.center().y,
        );
        let end = gpui::point(
            line0.origin.x + px(GUTTER_WIDTH + APPROX_CHAR_WIDTH * 5.2),
            line0.center().y,
        );
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();

        view.read_with(cx, |ed, _| {
            assert_eq!(ed.buffer().selected_text(), Some("hello"));
        });
    }
}
