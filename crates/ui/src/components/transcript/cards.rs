//! The transcript rows other than the approval card: messages, reasoning, tool and subagent steps, plan, diff, notices and
//! turn footers. Each draws in the tokens of ConversationMessageList.md, AgentStatus.md and DiffView.md.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, App, Bounds, Div, ElementId, Entity, FocusHandle, ImageSource,
    KeyDownEvent, MouseButton, ObjectFit, Pixels, Role, SharedString, WeakEntity, Window, anchored,
    canvas, deferred, div, img, px,
};

use crate::components::agent_icon::AgentKind;
use crate::components::agent_status::{AgentState, AgentStatus, AgentStatusSize};
use crate::components::button::ButtonSize;
use crate::components::composer::attachment_chip_face;
use crate::components::diff_view::{DiffModel, DiffView};
use crate::components::icon_button::IconButton;
use crate::components::plan_view::{Plan, PlanStatus, PlanView};
use crate::components::popover::{OVERLAY_PANEL_RADIUS, OverlayLayer, overlay_surface};
use crate::components::text_editing::layout::{
    InlinePillIcon, InlinePillSpec, InlinePillTarget, InlinePillTone,
};
use crate::components::tooltip::{Tooltip, tooltip_view};
use crate::icon::{Icon, IconName, IconSize};
use crate::style::{FocusRing, Surface};
use crate::theme::{ActiveTheme, TextStyled, Theme};
use crate::tokens::{
    DURATION_TOOLTIP_DELAY, LAYOUT_CONVERSATION_READING, Palette, RADIUS_FULL, RADIUS_LG,
    RADIUS_MD, RADIUS_SM, SPACE_1, SPACE_2, SPACE_3, TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION,
    TYPE_CHAT, TYPE_MONO_SM, TYPE_TITLE_SM,
};

use super::fold::Fold;
use super::selectable::{
    PillParser, SelectableMessage, SelectionExcerpt, attach_actions_bounds_probe, clamp_preview,
    message_copy_reply_actions,
};
use super::{
    NoticeLevel, StepRow, StepState, TranscriptAction, TranscriptActionHandler,
    TranscriptAnnotationComment, TranscriptAttachment, TranscriptReplyRef, TurnState,
};

/// A diff in a transcript is a snippet; the Work panel opens the whole file.
const SNIPPET_HEIGHT: f32 = 240.0;
const BUBBLE_QUOTE_MAX_LINES: usize = 3;
const BUBBLE_QUOTE_MAX_CHARS: usize = 180;

/// Kind of inline `@` mention or `/` command token recognized inside a session user message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UserInlineTokenKind {
    Agent(AgentKind),
    File,
    Folder,
    Session,
    Bot,
    Project,
    Command,
}

/// One parsed inline `@` mention or `/` command token inside a session user message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUserToken {
    pub range: Range<usize>,
    pub display: String,
    pub kind: UserInlineTokenKind,
}

/// Parses inline `@agent:<id>`, `@file:<path>`, `@session:<id>`, `@bot:<name>`, `@project:<name>`,
/// and `/command` tokens from `text`.
pub fn parse_user_inline_tokens(text: &str) -> Vec<ParsedUserToken> {
    let mut out = Vec::new();
    let mut pos = 0usize;

    while pos < text.len() {
        let rest = &text[pos..];
        let Some(ch) = rest.chars().next() else {
            break;
        };

        if let Some(url_len) = url_span_at(text, pos) {
            pos += url_len;
            continue;
        }

        if ch == '@' {
            let after = &text[pos + 1..];
            let raw_len = after.find(char::is_whitespace).unwrap_or(after.len());
            let trimmed = strip_trailing_token_punct(&after[..raw_len]);
            if let Some((display, kind, _raw_id, _target)) = classify_at_token(trimmed) {
                let end = pos + 1 + trimmed.len();
                out.push(ParsedUserToken {
                    range: pos..end,
                    display,
                    kind,
                });
                pos = end;
                continue;
            }
        } else if ch == '/' && valid_command_lead(text, pos) {
            let after = &text[pos + 1..];
            let raw_len = after.find(char::is_whitespace).unwrap_or(after.len());
            let trimmed = strip_trailing_token_punct(&after[..raw_len]);
            if is_valid_slash_command(trimmed) {
                let end = pos + 1 + trimmed.len();
                out.push(ParsedUserToken {
                    range: pos..end,
                    display: format!("/{trimmed}"),
                    kind: UserInlineTokenKind::Command,
                });
                pos = end;
                continue;
            }
        }

        pos += ch.len_utf8();
    }

    out
}

fn valid_mention_lead(text: &str, at: usize) -> bool {
    at == 0
        || text[..at]
            .chars()
            .next_back()
            .is_some_and(|ch| !ch.is_alphanumeric() && !matches!(ch, '_' | '.' | '-' | '/'))
}

fn valid_command_lead(text: &str, slash: usize) -> bool {
    slash == 0
        || text[..slash]
            .chars()
            .next_back()
            .is_some_and(|ch| ch.is_whitespace() || matches!(ch, '(' | '['))
}

fn strip_trailing_token_punct(token: &str) -> &str {
    token.trim_end_matches([',', ';', ':', ')', ']', '"', '\'', '!', '?', '.', '*'])
}

fn is_valid_slash_command(body: &str) -> bool {
    let mut chars = body.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | ':'))
}

fn strip_prefix_ascii_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    if text.len() < prefix.len() {
        return None;
    }
    text.get(..prefix.len())?
        .eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

fn agent_kind_from_id(id: &str) -> AgentKind {
    match id.to_ascii_lowercase().as_str() {
        "claude" => AgentKind::Claude,
        "codex" => AgentKind::Codex,
        "antigravity" => AgentKind::Antigravity,
        "gentle-shell" | "gentleshell" | "gentle_shell" => AgentKind::GentleShell,
        "gemini" => AgentKind::Gemini,
        "opencode" => AgentKind::OpenCode,
        "cursor" => AgentKind::Cursor,
        _ => AgentKind::Unknown,
    }
}

fn canonical_agent_id(kind: AgentKind) -> Option<&'static str> {
    match kind {
        AgentKind::Claude => Some("claude"),
        AgentKind::Codex => Some("codex"),
        AgentKind::Antigravity => Some("antigravity"),
        AgentKind::GentleShell => Some("gentle-shell"),
        AgentKind::Gemini => Some("gemini"),
        AgentKind::OpenCode => Some("opencode"),
        AgentKind::Cursor => Some("cursor"),
        AgentKind::Unknown => None,
    }
}

/// Concise built-in fallback descriptions for well-known coding agents when no catalog summary is supplied.
pub(crate) fn fallback_agent_description(kind: AgentKind) -> Option<&'static str> {
    match kind {
        AgentKind::Claude => Some("Anthropic's Claude Code agent, run in your workspaces."),
        AgentKind::Codex => Some("OpenAI's Codex agent, run in your workspaces."),
        AgentKind::Antigravity => Some("Google's Antigravity agent, run in your workspaces."),
        AgentKind::GentleShell => Some("The Gentle Shell coding agent, run in your workspaces."),
        AgentKind::Gemini => Some("Google's Gemini CLI coding agent."),
        AgentKind::OpenCode => Some("OpenCode terminal coding agent."),
        AgentKind::Cursor => Some("Cursor CLI coding agent."),
        AgentKind::Unknown => None,
    }
}

fn resolve_agent_description(
    raw_id: Option<&str>,
    kind: AgentKind,
    descriptions: Option<&BTreeMap<String, SharedString>>,
) -> Option<SharedString> {
    if let Some(catalog) = descriptions {
        if let Some(id) = raw_id
            && let Some(desc) = catalog
                .get(&id.to_ascii_lowercase())
                .filter(|s| !s.trim().is_empty())
        {
            return Some(desc.clone());
        }
        if let Some(canonical) = canonical_agent_id(kind)
            && let Some(desc) = catalog.get(canonical).filter(|s| !s.trim().is_empty())
        {
            return Some(desc.clone());
        }
    }
    fallback_agent_description(kind).map(SharedString::from)
}

fn classify_at_token(
    body: &str,
) -> Option<(
    String,
    UserInlineTokenKind,
    Option<String>,
    Option<InlinePillTarget>,
)> {
    if let Some(id) = strip_prefix_ascii_ci(body, "agent:").filter(|v| !v.is_empty()) {
        let kind = agent_kind_from_id(id);
        let display = if kind == AgentKind::Unknown {
            id.to_owned()
        } else {
            kind.label().to_owned()
        };
        return Some((
            display,
            UserInlineTokenKind::Agent(kind),
            Some(id.to_owned()),
            None,
        ));
    }
    if let Some(raw_path) = strip_prefix_ascii_ci(body, "file:").filter(|v| !v.is_empty()) {
        let (path, line) = split_file_ref_line(raw_path);
        return Some((
            raw_path.to_owned(),
            UserInlineTokenKind::File,
            None,
            Some(InlinePillTarget::File { path, line }),
        ));
    }
    if let Some(path) = strip_prefix_ascii_ci(body, "folder:").filter(|v| !v.is_empty()) {
        return Some((path.to_owned(), UserInlineTokenKind::Folder, None, None));
    }
    if let Some(id) = strip_prefix_ascii_ci(body, "session:").filter(|v| !v.is_empty()) {
        return Some((id.to_owned(), UserInlineTokenKind::Session, None, None));
    }
    if let Some(name) = strip_prefix_ascii_ci(body, "bot:").filter(|v| !v.is_empty()) {
        return Some((name.to_owned(), UserInlineTokenKind::Bot, None, None));
    }
    if let Some(name) = strip_prefix_ascii_ci(body, "project:").filter(|v| !v.is_empty()) {
        return Some((name.to_owned(), UserInlineTokenKind::Project, None, None));
    }
    None
}

/// One parsed inline mention token inside assistant prose (`ProseMentionParser`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedProseMention {
    pub range: Range<usize>,
    pub display: String,
    pub kind: UserInlineTokenKind,
    pub raw_id: Option<String>,
    pub click_target: Option<InlinePillTarget>,
}

fn bare_agent_kind(id: &str) -> Option<AgentKind> {
    let kind = agent_kind_from_id(id);
    (kind != AgentKind::Unknown).then_some(kind)
}

fn valid_bare_agent_tail(tail: &str) -> bool {
    let Some(next) = tail.chars().next() else {
        return true;
    };
    if next.is_whitespace()
        || matches!(
            next,
            ',' | ';' | ')' | ']' | '}' | '"' | '\'' | '!' | '?' | '*' | '~'
        )
    {
        return true;
    }
    if next == ':' || next == '.' {
        return tail[1..]
            .chars()
            .next()
            .is_none_or(|after| !after.is_alphanumeric() && !matches!(after, '_' | '-' | '/'));
    }
    false
}

fn md_fence_open_line(line: &str) -> Option<(char, usize)> {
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
    Some((marker, run))
}

fn md_fence_close_line(line: &str, marker: char, open_len: usize) -> bool {
    let trimmed = line.trim();
    trimmed.len() >= open_len && trimmed.chars().all(|c| c == marker)
}

fn prose_closing_ticks(body: &str, ticks: usize) -> Option<usize> {
    let mut idx = 0usize;
    while let Some(c) = body[idx..].chars().next() {
        if c == '`' {
            let run = body[idx..].chars().take_while(|x| *x == '`').count();
            if run == ticks {
                return Some(idx);
            }
            idx += run;
        } else {
            idx += c.len_utf8();
        }
    }
    None
}

fn has_known_file_extension(ext_lower: &str) -> bool {
    matches!(
        ext_lower,
        "rs" | "ts"
            | "tsx"
            | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "json"
            | "jsonc"
            | "toml"
            | "yaml"
            | "yml"
            | "md"
            | "mdx"
            | "txt"
            | "html"
            | "htm"
            | "css"
            | "scss"
            | "sass"
            | "less"
            | "svg"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "ico"
            | "py"
            | "pyi"
            | "go"
            | "java"
            | "kt"
            | "kts"
            | "swift"
            | "c"
            | "cc"
            | "cpp"
            | "cxx"
            | "h"
            | "hh"
            | "hpp"
            | "cs"
            | "rb"
            | "php"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "ps1"
            | "bat"
            | "cmd"
            | "sql"
            | "lock"
            | "xml"
            | "ini"
            | "cfg"
            | "conf"
            | "env"
            | "csv"
            | "tsv"
            | "proto"
            | "graphql"
            | "gql"
            | "vue"
            | "svelte"
            | "astro"
            | "lua"
            | "zig"
            | "nim"
            | "ex"
            | "exs"
            | "erl"
            | "hrl"
            | "hs"
            | "ml"
            | "mli"
            | "clj"
            | "cljs"
            | "scala"
            | "r"
            | "jl"
            | "dart"
            | "tf"
            | "tfvars"
            | "hcl"
            | "nix"
            | "cmake"
            | "mk"
            | "diff"
            | "patch"
            | "log"
            | "wasm"
            | "wat"
            | "wit"
            | "wgsl"
            | "glsl"
            | "hlsl"
            | "pdf"
            | "prisma"
            | "sol"
    )
}

fn is_plausible_path_extension(ext_lower: &str) -> bool {
    if has_known_file_extension(ext_lower) {
        return true;
    }
    if ext_lower.len() < 2 || ext_lower.len() > 10 {
        return false;
    }
    let mut chars = ext_lower.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic() && chars.all(|ch| ch.is_ascii_alphanumeric())
}

fn split_hash_line_fragment(raw: &str) -> (&str, Option<u32>) {
    let Some((prefix, frag)) = raw.rsplit_once('#') else {
        return (raw, None);
    };
    let rest = frag.strip_prefix('L').or_else(|| frag.strip_prefix('l'));
    if let Some(after_l) = rest {
        let digits: String = after_l
            .chars()
            .take_while(|ch| ch.is_ascii_digit())
            .collect();
        if !digits.is_empty()
            && let Ok(line) = digits.parse::<u32>()
            && line > 0
        {
            let tail = &after_l[digits.len()..];
            let valid_tail = tail.is_empty()
                || tail
                    .strip_prefix("-L")
                    .or_else(|| tail.strip_prefix("-l"))
                    .or_else(|| tail.strip_prefix('-'))
                    .is_some_and(|end| !end.is_empty() && end.chars().all(|c| c.is_ascii_digit()));
            if valid_tail {
                return (prefix, Some(line));
            }
        }
    }
    (raw, None)
}

fn has_file_extension(path: &str) -> bool {
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let Some((stem, ext)) = file.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty() && is_plausible_path_extension(&ext.to_ascii_lowercase())
}

fn split_file_ref_line(raw: &str) -> (String, Option<u32>) {
    let (without_frag, frag_line) = split_hash_line_fragment(raw);
    if frag_line.is_some() {
        return (without_frag.to_owned(), frag_line);
    }
    if let Some((prefix, last)) = without_frag.rsplit_once(':')
        && !last.is_empty()
        && last.chars().all(|ch| ch.is_ascii_digit())
    {
        if let Some((inner_prefix, line_part)) = prefix.rsplit_once(':')
            && !line_part.is_empty()
            && line_part.chars().all(|ch| ch.is_ascii_digit())
            && has_file_extension(inner_prefix)
            && let Ok(line) = line_part.parse::<u32>()
            && line > 0
        {
            return (inner_prefix.to_owned(), Some(line));
        }
        if has_file_extension(prefix)
            && let Ok(line) = last.parse::<u32>()
            && line > 0
        {
            return (prefix.to_owned(), Some(line));
        }
    }
    (without_frag.to_owned(), None)
}

fn parse_file_token(raw: &str, require_slash: bool) -> Option<(String, Option<u32>)> {
    if raw.is_empty()
        || raw.starts_with(['#', '@'])
        || raw.contains("://")
        || strip_prefix_ascii_ci(raw, "mailto:").is_some()
        || strip_prefix_ascii_ci(raw, "tel:").is_some()
        || strip_prefix_ascii_ci(raw, "javascript:").is_some()
        || strip_prefix_ascii_ci(raw, "data:").is_some()
    {
        return None;
    }
    if raw.chars().any(|ch| {
        ch.is_whitespace()
            || ch.is_control()
            || matches!(
                ch,
                '(' | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '<'
                    | '>'
                    | '*'
                    | '?'
                    | '|'
                    | '"'
                    | '\''
                    | '='
                    | ','
                    | ';'
                    | '!'
                    | '&'
                    | '$'
                    | '`'
            )
    }) {
        return None;
    }
    let (path, line) = split_file_ref_line(raw);
    let drive_colon = path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && path.as_bytes().get(1) == Some(&b':')
        && matches!(path.as_bytes().get(2), Some(b'\\' | b'/'));
    let has_disallowed_colon = if drive_colon {
        path[2..].contains(':')
    } else {
        path.contains(':')
    };
    if has_disallowed_colon {
        return None;
    }
    if path.is_empty()
        || path.ends_with(['/', '\\', '.'])
        || path
            .split(['/', '\\'])
            .any(|seg| seg.is_empty() || seg == "..")
    {
        // Allow leading `/` for absolute POSIX paths when `require_slash` is false, or `./` prefix.
        let allowed_abs = !require_slash
            && path.starts_with('/')
            && !path.starts_with("//")
            && !path[1..]
                .split('/')
                .any(|seg| seg.is_empty() || seg == "..");
        let allowed_dot_rel = path.starts_with("./")
            && !path[2..]
                .split('/')
                .any(|seg| seg.is_empty() || seg == "..");
        if !allowed_abs && !allowed_dot_rel {
            return None;
        }
    }
    let has_slash = path.contains('/') || path.contains('\\');
    if require_slash && !has_slash {
        return None;
    }
    let file_name = path.rsplit(['/', '\\']).next()?;
    let (stem, ext) = file_name.rsplit_once('.')?;
    if stem.is_empty() || ext.is_empty() {
        return None;
    }
    let ext_lower = ext.to_ascii_lowercase();
    if has_slash {
        if !is_plausible_path_extension(&ext_lower) {
            return None;
        }
    } else if !has_known_file_extension(&ext_lower) {
        return None;
    }
    Some((path, line))
}

fn valid_relative_path_lead(text: &str, pos: usize) -> bool {
    pos == 0
        || text[..pos].chars().next_back().is_some_and(|ch| {
            ch.is_whitespace() || matches!(ch, '(' | '[' | '{' | '<' | '"' | '\'' | '*' | '_' | '|')
        })
}

fn prose_md_link_at(text: &str, pos: usize) -> Option<(String, String, Option<u32>, usize)> {
    if pos > 0 && text.as_bytes().get(pos - 1) == Some(&b'!') {
        return None;
    }
    let rest = &text[pos..];
    let after_open = rest.strip_prefix('[')?;
    let close_label = after_open.find(']')?;
    let raw_label = &after_open[..close_label];
    if raw_label.contains('[') || raw_label.contains('\n') {
        return None;
    }
    let after_label = &after_open[close_label + 1..];
    let after_paren = after_label.strip_prefix('(')?;
    let close_url = after_paren.find(')')?;
    let raw_url = after_paren[..close_url].trim();
    if raw_url.contains('\n') || raw_url.is_empty() {
        return None;
    }
    let (path, line) = parse_file_token(raw_url, false)?;
    let trimmed_label = raw_label.trim();
    let clean_label = trimmed_label
        .strip_prefix('`')
        .and_then(|s| s.strip_suffix('`'))
        .unwrap_or(trimmed_label)
        .trim();
    if clean_label.is_empty() {
        return None;
    }
    let consumed = 1 + close_label + 1 + 1 + close_url + 1;
    Some((clean_label.to_owned(), path, line, consumed))
}

fn bare_url_span_len(rest: &str) -> usize {
    let raw_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let mut candidate = &rest[..raw_end];
    while let Some(last) = candidate.chars().next_back() {
        if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"')
            || (last == ')' && !candidate.contains('('))
            || (last == ']' && !candidate.contains('['))
        {
            candidate = &candidate[..candidate.len() - last.len_utf8()];
        } else {
            break;
        }
    }
    candidate.len()
}

fn url_span_at(text: &str, pos: usize) -> Option<usize> {
    let rest = &text[pos..];
    let min_len = if rest.starts_with("file:///") {
        "file:///".len()
    } else if rest.starts_with("https://") {
        "https://".len()
    } else if rest.starts_with("http://") {
        "http://".len()
    } else {
        return None;
    };
    if !valid_relative_path_lead(text, pos) {
        return None;
    }
    let url_len = bare_url_span_len(rest);
    (url_len > min_len).then_some(url_len)
}

/// Parses `@agent:`, `@file:`, `@session:`, `@bot:`, `@project:`, bare known `@<agent>` handles,
/// backticked file/path tokens (`src/foo.rs`, `foo.rs:42`), local Markdown file links
/// (`[label](relative/path.rs#L42)`), and safe relative paths containing `/` + file extension
/// from Markdown prose while skipping fenced code blocks and non-file inline code.
pub fn parse_prose_inline_mentions(text: &str) -> Vec<ParsedProseMention> {
    let mut out = Vec::new();
    let mut pos = 0usize;

    while pos < text.len() {
        if pos == 0 || text.as_bytes().get(pos - 1) == Some(&b'\n') {
            let line_end = text[pos..].find('\n').map_or(text.len(), |rel| pos + rel);
            let line = &text[pos..line_end];
            if let Some((marker, open_len)) = md_fence_open_line(line) {
                pos = (line_end + 1).min(text.len());
                while pos < text.len() {
                    let next_end = text[pos..].find('\n').map_or(text.len(), |rel| pos + rel);
                    let fence_line = &text[pos..next_end];
                    pos = (next_end + 1).min(text.len());
                    if md_fence_close_line(fence_line, marker, open_len) {
                        break;
                    }
                }
                continue;
            }
        }

        let rest = &text[pos..];
        let Some(ch) = rest.chars().next() else {
            break;
        };

        if ch == '\\'
            && let Some(escaped) = rest[1..].chars().next().filter(char::is_ascii_punctuation)
        {
            pos += 1 + escaped.len_utf8();
            continue;
        }

        if ch == '`' {
            let ticks = rest.chars().take_while(|c| *c == '`').count();
            if let Some(close_rel) = prose_closing_ticks(&rest[ticks..], ticks) {
                if ticks == 1 {
                    let inner = rest[1..1 + close_rel].trim();
                    if let Some((path, line)) = parse_file_token(inner, false) {
                        let end = pos + 1 + close_rel + 1;
                        out.push(ParsedProseMention {
                            range: pos..end,
                            display: inner.to_owned(),
                            kind: UserInlineTokenKind::File,
                            raw_id: None,
                            click_target: Some(InlinePillTarget::File { path, line }),
                        });
                        pos = end;
                        continue;
                    }
                }
                pos += ticks + close_rel + ticks;
                continue;
            }
            pos += ticks;
            continue;
        }

        if ch == '['
            && let Some((label, path, line, consumed)) = prose_md_link_at(text, pos)
        {
            let end = pos + consumed;
            out.push(ParsedProseMention {
                range: pos..end,
                display: label,
                kind: UserInlineTokenKind::File,
                raw_id: None,
                click_target: Some(InlinePillTarget::File { path, line }),
            });
            pos = end;
            continue;
        }

        if let Some(url_len) = url_span_at(text, pos) {
            pos += url_len;
            continue;
        }

        if ch == '@' {
            let after = &text[pos + 1..];
            let raw_len = after.find(char::is_whitespace).unwrap_or(after.len());
            let trimmed = strip_trailing_token_punct(&after[..raw_len]);
            if let Some((display, kind, raw_id, click_target)) = classify_at_token(trimmed) {
                let end = pos + 1 + trimmed.len();
                out.push(ParsedProseMention {
                    range: pos..end,
                    display,
                    kind,
                    raw_id,
                    click_target,
                });
                pos = end;
                continue;
            }

            if valid_mention_lead(text, pos) {
                let handle_len = after
                    .bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                    .count();
                if handle_len > 0 {
                    let handle = &after[..handle_len];
                    let tail = &after[handle_len..];
                    if let Some(agent_kind) = bare_agent_kind(handle)
                        && valid_bare_agent_tail(tail)
                    {
                        let end = pos + 1 + handle_len;
                        out.push(ParsedProseMention {
                            range: pos..end,
                            display: agent_kind.label().to_owned(),
                            kind: UserInlineTokenKind::Agent(agent_kind),
                            raw_id: Some(handle.to_owned()),
                            click_target: None,
                        });
                        pos = end;
                        continue;
                    }
                }
            }
        }

        if !matches!(ch, '/' | '\\' | '@') && valid_relative_path_lead(text, pos) {
            let raw_len = rest
                .find(|c: char| {
                    c.is_whitespace()
                        || matches!(
                            c,
                            '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | '"' | '\'' | '`' | '|'
                        )
                })
                .unwrap_or(rest.len());
            let trimmed = strip_trailing_token_punct(&rest[..raw_len]).trim_end_matches('_');
            if !trimmed.starts_with(['/', '\\'])
                && let Some((path, line)) = parse_file_token(trimmed, true)
            {
                let end = pos + trimmed.len();
                out.push(ParsedProseMention {
                    range: pos..end,
                    display: trimmed.to_owned(),
                    kind: UserInlineTokenKind::File,
                    raw_id: None,
                    click_target: Some(InlinePillTarget::File { path, line }),
                });
                pos = end;
                continue;
            }
        }

        pos += ch.len_utf8();
    }

    out
}

#[expect(
    clippy::too_many_arguments,
    reason = "builds an InlinePillSpec with optional click target, selectors, and agent description"
)]
fn build_inline_token_pill(
    msg_id: &str,
    display: String,
    kind: UserInlineTokenKind,
    raw_id: Option<&str>,
    click_target: Option<InlinePillTarget>,
    range: Range<usize>,
    pill_index: usize,
    descriptions: Option<&BTreeMap<String, SharedString>>,
) -> InlinePillSpec {
    let pill_selector = Some(SharedString::from(format!(
        "transcript-inline-pill-{msg_id}-{pill_index}"
    )));
    let icon_selector = || {
        Some(SharedString::from(format!(
            "transcript-inline-pill-icon-{msg_id}-{pill_index}"
        )))
    };
    let (icon, icon_sel, kind_label, tone, description) = match kind {
        UserInlineTokenKind::Agent(agent) => (
            InlinePillIcon::Agent(agent),
            Some(SharedString::from(format!(
                "transcript-inline-pill-agent-{msg_id}-{pill_index}"
            ))),
            "Agent",
            InlinePillTone::Accent,
            resolve_agent_description(raw_id, agent, descriptions),
        ),
        UserInlineTokenKind::File => {
            let icon_path = match &click_target {
                Some(InlinePillTarget::File { path, .. }) => path.clone(),
                None => display.clone(),
            };
            (
                InlinePillIcon::File(icon_path.into()),
                Some(SharedString::from(format!(
                    "transcript-inline-pill-file-icon-{msg_id}-{pill_index}"
                ))),
                "",
                InlinePillTone::Neutral,
                None,
            )
        }
        UserInlineTokenKind::Folder => (
            InlinePillIcon::Icon(IconName::Folder),
            Some(SharedString::from(format!(
                "transcript-inline-pill-folder-icon-{msg_id}-{pill_index}"
            ))),
            "Folder",
            InlinePillTone::Neutral,
            None,
        ),
        UserInlineTokenKind::Session => (
            InlinePillIcon::Icon(IconName::MessageSquare),
            icon_selector(),
            "Session",
            InlinePillTone::Info,
            None,
        ),
        UserInlineTokenKind::Bot => (
            InlinePillIcon::Icon(IconName::Bot),
            icon_selector(),
            "Bot",
            InlinePillTone::Accent,
            None,
        ),
        UserInlineTokenKind::Project => (
            InlinePillIcon::Icon(IconName::Folder),
            icon_selector(),
            "Project",
            InlinePillTone::Neutral,
            None,
        ),
        UserInlineTokenKind::Command => (
            InlinePillIcon::Icon(IconName::Command),
            icon_selector(),
            "Command",
            InlinePillTone::Info,
            None,
        ),
    };
    let kind_selector = (!kind_label.is_empty())
        .then(|| SharedString::from(format!("transcript-inline-pill-kind-{msg_id}-{pill_index}")));
    InlinePillSpec {
        range,
        id: SharedString::from(format!("transcript-{msg_id}-{pill_index}")),
        icon,
        name: display.into(),
        kind: kind_label.into(),
        tone,
        description,
        pill_selector,
        icon_selector: icon_sel,
        kind_selector,
        click_target,
    }
}

/// [`PillParser`] for Workspaces user messages (`@agent:`, `@file:`, `@session:`, `@bot:`, `@project:`, `/command`).
pub(super) struct UserTokenParser<'a> {
    pub(super) msg_id: &'a str,
    pub(super) descriptions: Option<&'a BTreeMap<String, SharedString>>,
}

impl PillParser for UserTokenParser<'_> {
    type Item = ParsedUserToken;

    fn find_pills(&self, text: &str) -> Vec<(Range<usize>, Self::Item)> {
        parse_user_inline_tokens(text)
            .into_iter()
            .map(|token| (token.range.clone(), token))
            .collect()
    }

    fn build_pill(
        &self,
        item: Self::Item,
        range: Range<usize>,
        pill_index: usize,
    ) -> InlinePillSpec {
        let click_target = (item.kind == UserInlineTokenKind::File).then(|| {
            let (path, line) = split_file_ref_line(&item.display);
            InlinePillTarget::File { path, line }
        });
        build_inline_token_pill(
            self.msg_id,
            item.display,
            item.kind,
            None,
            click_target,
            range,
            pill_index,
            self.descriptions,
        )
    }
}

/// Markdown-safe [`PillParser`] for assistant prose (`@agent:`, `@file:`, `@session:`, `@bot:`,
/// `@project:`, bare known agent handles, backticked file paths, local file links, and safe
/// relative paths with `/` + file extension).
pub(super) struct ProseMentionParser<'a> {
    pub(super) msg_id: &'a str,
    pub(super) descriptions: Option<&'a BTreeMap<String, SharedString>>,
}

impl PillParser for ProseMentionParser<'_> {
    type Item = ParsedProseMention;

    fn find_pills(&self, text: &str) -> Vec<(Range<usize>, Self::Item)> {
        parse_prose_inline_mentions(text)
            .into_iter()
            .map(|mention| (mention.range.clone(), mention))
            .collect()
    }

    fn build_pill(
        &self,
        item: Self::Item,
        range: Range<usize>,
        pill_index: usize,
    ) -> InlinePillSpec {
        build_inline_token_pill(
            self.msg_id,
            item.display,
            item.kind,
            item.raw_id.as_deref(),
            item.click_target,
            range,
            pill_index,
            self.descriptions,
        )
    }
}

/// The person's message, right-aligned in a raised bubble.
pub fn user_message(text: &SharedString, p: Palette) -> AnyElement {
    div()
        .flex()
        .justify_end()
        .child(
            div()
                .max_w(px(LAYOUT_CONVERSATION_READING))
                .px(px(SPACE_3))
                .py(px(SPACE_2))
                .rounded(px(RADIUS_LG))
                .bg(p.surface.raised)
                .text_style(TYPE_CHAT)
                .text_color(p.text.primary)
                .child(text.clone()),
        )
        .into_any_element()
}

/// Compact clickable referential quote card rendered inside a sent user message bubble.
fn reply_quote_card(
    msg_id: &SharedString,
    reply: &TranscriptReplyRef,
    on_jump: impl Fn(SharedString, &mut Window, &mut App) + 'static,
    p: Palette,
) -> AnyElement {
    let preview = clamp_preview(
        reply.preview.as_ref(),
        BUBBLE_QUOTE_MAX_LINES,
        BUBBLE_QUOTE_MAX_CHARS,
    );
    let target_id = reply.item_id.clone();
    let card_id = SharedString::from(format!("transcript-quote-jump-{msg_id}"));
    let quote_selector = format!("transcript-quote-{msg_id}");
    let bar_selector = format!("transcript-quote-bar-{msg_id}");
    let jump_selector = format!("transcript-quote-jump-{msg_id}");
    let author_selector = format!("transcript-quote-author-{msg_id}");
    div()
        .id(card_id)
        .debug_selector(move || quote_selector.clone())
        .flex()
        .items_stretch()
        .gap(px(SPACE_2))
        .px(px(SPACE_2))
        .py(px(SPACE_1))
        .rounded(px(RADIUS_SM))
        .bg(p.surface.sunken)
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| on_jump(target_id.clone(), window, cx))
        .child(
            div()
                .w(px(3.0))
                .flex_none()
                .rounded(px(RADIUS_FULL))
                .bg(p.accent.default)
                .debug_selector(move || bar_selector.clone()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .debug_selector(move || jump_selector.clone())
                .child(
                    div()
                        .text_style(TYPE_BODY_STRONG)
                        .text_color(p.accent.fg)
                        .debug_selector(move || author_selector.clone())
                        .child(reply.speaker.clone()),
                )
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.secondary)
                        .child(preview),
                ),
        )
        .into_any_element()
}

/// Antigravity-style header pill rendered at the top of an annotated user message bubble:
/// `Commented on:` + `IconName::MessageSquare` + clickable `1 Comment` / `N Comments` trigger.
fn annotations_pill(
    msg_id: &SharedString,
    annotations: &[TranscriptAnnotationComment],
    trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    on_open_comments: impl Fn(Rc<Cell<Option<Bounds<Pixels>>>>, &mut Window, &mut App) + 'static,
    p: Palette,
) -> AnyElement {
    let count = annotations.len();
    let count_label = if count == 1 {
        "1 Comment".to_owned()
    } else {
        format!("{count} Comments")
    };
    let pill_selector = format!("transcript-annotations-pill-{msg_id}");
    let trigger_selector = format!("transcript-annotations-trigger-{msg_id}");
    let trigger_id = SharedString::from(format!("transcript-annotations-trigger-{msg_id}"));
    let hover_color = p.accent.default;
    let probe_bounds = trigger_bounds.clone();

    let trigger = div()
        .id(trigger_id)
        .debug_selector(move || trigger_selector.clone())
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(px(SPACE_1))
        .rounded(px(RADIUS_SM))
        .px(px(SPACE_1))
        .py(px(1.0))
        .text_style(TYPE_BODY_SM)
        .text_color(p.accent.fg)
        .hover(move |style| style.text_color(hover_color).bg(p.surface.sunken))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            on_open_comments(trigger_bounds.clone(), window, cx);
        })
        .child(
            Icon::new(IconName::MessageSquare)
                .size(IconSize::XSmall)
                .color(p.accent.fg),
        )
        .child(count_label);

    div()
        .relative()
        .self_start()
        .debug_selector(move || pill_selector.clone())
        .flex()
        .items_center()
        .gap(px(SPACE_1))
        .px(px(SPACE_2))
        .py(px(SPACE_1))
        .rounded(px(RADIUS_FULL))
        .bg(p.surface.sunken)
        .border_1()
        .border_color(p.border.subtle)
        .child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .child("Commented on:"),
        )
        .child(trigger)
        .child(
            canvas(
                move |bounds, _, _| {
                    probe_bounds.set(Some(bounds));
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
        .into_any_element()
}

fn annotation_display_host(url: &str, page_title: Option<&str>) -> String {
    let trimmed = url.trim();
    if !trimmed.is_empty() {
        let rest = trimmed
            .strip_prefix("https://")
            .or_else(|| trimmed.strip_prefix("http://"))
            .unwrap_or(trimmed);
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("").trim();
        if !authority.is_empty() {
            return authority.to_owned();
        }
    }
    if let Some(title) = page_title.map(str::trim).filter(|t| !t.is_empty()) {
        return title.to_owned();
    }
    "Browser".to_owned()
}

fn fit_comment_preview_size(width: u32, height: u32, max_w: f32, max_h: f32) -> (f32, f32) {
    let w = width.max(1) as f32;
    let h = height.max(1) as f32;
    let scale = (max_w / w).min(max_h / h).min(1.0);
    ((w * scale).max(24.0), (h * scale).max(20.0))
}

/// Floating `Comments` popover showing grouped host pills, collapsible comment counts,
/// element labels, `ElementPreview` thumbnails, and comment bodies.
#[expect(
    clippy::too_many_arguments,
    reason = "renders the floating Comments popover overlay anchored to its user-bubble pill"
)]
pub(super) fn comments_popover(
    annotations: &[TranscriptAnnotationComment],
    trigger_bounds: &Rc<Cell<Option<Bounds<Pixels>>>>,
    collapsed_groups: &HashSet<String>,
    focus_handle: &FocusHandle,
    on_close: impl Fn(&mut Window, &mut App) + Clone + 'static,
    on_toggle_group: impl Fn(String, &mut Window, &mut App) + Clone + 'static,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let theme = *cx.theme();
    let p = theme.palette;

    let mut groups: Vec<(String, Vec<(usize, &TranscriptAnnotationComment)>)> = Vec::new();
    for (idx, ann) in annotations.iter().enumerate() {
        let host = annotation_display_host(ann.page_url.as_ref(), ann.page_title.as_deref());
        if let Some((_, items)) = groups
            .iter_mut()
            .find(|(existing, _)| existing.eq_ignore_ascii_case(&host))
        {
            items.push((idx, ann));
        } else {
            groups.push((host, vec![(idx, ann)]));
        }
    }

    let mut body = div()
        .id("transcript-comments-body")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(SPACE_3))
        .pb(px(SPACE_3))
        .flex()
        .flex_col()
        .gap(px(SPACE_3));

    for (group_idx, (host, items)) in groups.into_iter().enumerate() {
        let collapsed = collapsed_groups.contains(&host);
        let count = items.len();
        let count_label = if count == 1 {
            "1 comment".to_owned()
        } else {
            format!("{count} comments")
        };
        let host_for_toggle = host.clone();
        let toggle_group = on_toggle_group.clone();
        let host_pill = div()
            .debug_selector(move || format!("transcript-comments-host-{group_idx}"))
            .self_start()
            .flex()
            .items_center()
            .gap(px(SPACE_1))
            .px(px(SPACE_2))
            .py(px(2.0))
            .rounded(px(RADIUS_SM))
            .bg(p.surface.sunken)
            .border_1()
            .border_color(p.border.subtle)
            .child(
                Icon::new(IconName::Globe)
                    .size(IconSize::XSmall)
                    .color(p.text.tertiary),
            )
            .child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.primary)
                    .child(host),
            );

        let accordion = div()
            .id(SharedString::from(format!(
                "transcript-comments-accordion-{group_idx}"
            )))
            .debug_selector(move || format!("transcript-comments-accordion-{group_idx}"))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .py(px(SPACE_1))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| {
                toggle_group(host_for_toggle.clone(), window, cx);
            })
            .child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child(count_label),
            )
            .child(
                Icon::new(if collapsed {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronUp
                })
                .size(IconSize::XSmall)
                .color(p.text.tertiary),
            );

        let mut group_col = div()
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(host_pill)
            .child(accordion);

        if !collapsed {
            let mut cards_col = div().flex().flex_col().gap(px(SPACE_2));
            for (card_idx, ann) in items {
                let mut header_body = div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.secondary)
                            .child(ann.label.clone()),
                    );
                if let Some(preview) = &ann.preview {
                    let (draw_w, draw_h) =
                        fit_comment_preview_size(preview.width, preview.height, 292.0, 96.0);
                    header_body = header_body.child(
                        div()
                            .debug_selector(move || {
                                format!("transcript-comments-preview-{card_idx}")
                            })
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .p(px(SPACE_1))
                            .rounded(px(RADIUS_SM))
                            .bg(p.surface.canvas)
                            .border_1()
                            .border_color(p.border.subtle)
                            .child(
                                img(preview.image_source())
                                    .w(px(draw_w))
                                    .h(px(draw_h))
                                    .max_w(px(292.0))
                                    .max_h(px(96.0))
                                    .object_fit(ObjectFit::Contain),
                            ),
                    );
                }

                let top_row = div()
                    .flex()
                    .items_stretch()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .w(px(2.0))
                            .flex_none()
                            .rounded(px(RADIUS_FULL))
                            .bg(p.border.strong),
                    )
                    .child(header_body);

                let comment_text = ann.comment.trim();
                let card = div()
                    .debug_selector(move || format!("transcript-comments-card-{card_idx}"))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .p(px(SPACE_2))
                    .rounded(px(RADIUS_MD))
                    .bg(p.surface.sunken)
                    .border_1()
                    .border_color(p.border.subtle)
                    .child(top_row)
                    .when(!comment_text.is_empty(), |card| {
                        card.child(
                            div()
                                .text_style(TYPE_BODY_SM)
                                .text_color(p.text.primary)
                                .child(ann.comment.clone()),
                        )
                    });
                cards_col = cards_col.child(card);
            }
            group_col = group_col.child(cards_col);
        }

        body = body.child(group_col);
    }

    let close_btn_cb = on_close.clone();
    let close_key_cb = on_close.clone();
    let close_out_cb = on_close;
    let outside_trigger_bounds = trigger_bounds.clone();

    let panel = comments_popover_surface(&theme)
        .id("transcript-comments-popover")
        .debug_selector(|| "transcript-comments-popover".to_owned())
        .occlude()
        .track_focus(focus_handle)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down_out(move |event, window, cx| {
            let inside_trigger = outside_trigger_bounds
                .get()
                .is_some_and(|b| b.contains(&event.position));
            if !inside_trigger {
                close_out_cb(window, cx);
            }
        })
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            let mods = event.keystroke.modifiers;
            if event.keystroke.key == "escape" && !mods.control && !mods.alt && !mods.platform {
                cx.stop_propagation();
                close_key_cb(window, cx);
            }
        })
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .px(px(SPACE_3))
                .pt(px(SPACE_3))
                .pb(px(SPACE_1))
                .child(
                    div()
                        .text_style(TYPE_TITLE_SM)
                        .text_color(p.text.primary)
                        .child("Comments"),
                )
                .child(
                    div()
                        .debug_selector(|| "transcript-comments-close".to_owned())
                        .child(
                            IconButton::new("transcript-comments-close-btn", IconName::X, "Close")
                                .size(ButtonSize::Compact)
                                .surface(Surface::Overlay)
                                .on_click(move |window, cx| close_btn_cb(window, cx)),
                        ),
                ),
        )
        .child(
            div()
                .flex_none()
                .px(px(SPACE_3))
                .pb(px(SPACE_2))
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .child("Artifact Comments"),
        )
        .child(body);

    let layer = match trigger_bounds.get() {
        Some(target) => anchored()
            .attach(target, Anchor::BottomRight)
            .anchor(Anchor::TopRight)
            .offset(gpui::point(px(0.0), px(SPACE_2)))
            .snap_to_window_with_margin(px(SPACE_2)),
        None => {
            let viewport = window.viewport_size();
            anchored()
                .position(gpui::point(
                    px((f32::from(viewport.width) - 376.0).max(16.0)),
                    px(64.0),
                ))
                .anchor(Anchor::TopLeft)
                .snap_to_window_with_margin(px(SPACE_2))
        }
    };

    deferred(layer.child(panel))
        .priority(OverlayLayer::Page.priority() + 1)
        .into_any_element()
}

/// The person's selectable message with optional referential quote card, Antigravity-style
/// annotation pill, inline `@` / `/` pills, and always-visible Copy & Reply icon buttons.
#[expect(
    clippy::too_many_arguments,
    reason = "renders user message bubble with optional quote card, annotations pill, highlight, selectable body, and shared actions"
)]
pub(super) fn user_message_bubble(
    id: &SharedString,
    text: &SharedString,
    reply_to: Option<&TranscriptReplyRef>,
    annotations: &[TranscriptAnnotationComment],
    attachment_chips: Option<AnyElement>,
    comment_trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    on_open_comments: impl Fn(Rc<Cell<Option<Bounds<Pixels>>>>, &mut Window, &mut App) + 'static,
    highlight: Option<AnyElement>,
    selectable: Option<Entity<SelectableMessage>>,
    active_selection: &Rc<RefCell<Option<WeakEntity<SelectableMessage>>>>,
    actions_bounds: &Rc<RefCell<Option<Bounds<Pixels>>>>,
    on_reply: impl Fn(SelectionExcerpt, bool, &mut Window, &mut App) + 'static,
    on_jump: impl Fn(SharedString, &mut Window, &mut App) + 'static,
    p: Palette,
    cx: &App,
) -> AnyElement {
    let selected_text = selectable
        .as_ref()
        .and_then(|msg| msg.read(cx).selected_text());
    let is_active_selection = selectable.as_ref().is_some_and(|s| {
        selected_text.is_some()
            && active_selection
                .borrow()
                .as_ref()
                .is_some_and(|w| w.entity_id() == s.entity_id())
    });
    let action_icons = message_copy_reply_actions(
        "transcript",
        id.as_ref(),
        text.as_ref(),
        "You".to_owned(),
        selected_text.as_deref(),
        selectable.clone(),
        Surface::Canvas,
        on_reply,
    );
    let actions = attach_actions_bounds_probe(
        div()
            .flex()
            .items_center()
            .gap(px(SPACE_1))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(action_icons),
        is_active_selection,
        actions_bounds.clone(),
    );
    let quote = reply_to.map(|reply| reply_quote_card(id, reply, on_jump, p));
    let comments_pill = (!annotations.is_empty())
        .then(|| annotations_pill(id, annotations, comment_trigger_bounds, on_open_comments, p));
    let bubble = div()
        .relative()
        .max_w(px(LAYOUT_CONVERSATION_READING))
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .px(px(SPACE_3))
        .py(px(SPACE_2))
        .rounded(px(RADIUS_LG))
        .bg(p.surface.raised)
        .text_style(TYPE_CHAT)
        .text_color(p.text.primary)
        .when_some(quote, |bubble, card| bubble.child(card))
        .when_some(comments_pill, |bubble, pill| bubble.child(pill))
        .when_some(attachment_chips, |bubble, chips| bubble.child(chips))
        .when_some(selectable, |bubble, msg| bubble.child(msg))
        .when_some(highlight, |bubble, overlay| bubble.child(overlay));

    div()
        .flex()
        .flex_col()
        .items_end()
        .gap(px(SPACE_1))
        .child(bubble)
        .when(!action_icons_empty(text), |col| col.child(actions))
        .into_any_element()
}

/// The files sent with a user message, as the composer showed them before the send: one chip each, wrapping. A chip
/// is a button: a click, Enter or Space asks the owner to open the file with [`TranscriptAction::OpenAttachment`].
pub(super) fn attachment_chips(
    view_key: &SharedString,
    msg_id: &SharedString,
    attachments: &[TranscriptAttachment],
    on_action: Option<TranscriptActionHandler>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = *cx.theme();
    let p = theme.palette;
    let mut row = div()
        .debug_selector({
            let selector = format!("transcript-attachments-{msg_id}");
            move || selector
        })
        .flex()
        .flex_wrap()
        .gap(px(SPACE_1));
    for (ix, attachment) in attachments.iter().enumerate() {
        let selector = format!("transcript-attachment-{msg_id}-{ix}");
        let thumb_selector = format!("transcript-attachment-thumb-{msg_id}-{ix}");
        // The chip keeps its focus across frames, so Tab lands on it and Enter or Space opens it.
        let focus = window
            .use_keyed_state(
                ElementId::Name(format!("{view_key}-attachment-focus:{msg_id}:{ix}").into()),
                cx,
                |_, cx| cx.focus_handle(),
            )
            .read(cx)
            .clone()
            .tab_stop(true);
        let face = attachment_chip_face(
            &attachment.name,
            attachment.thumbnail.clone().map(ImageSource::from),
            move || thumb_selector,
            &p,
        )
        .hover(move |style| style.border_color(p.border.strong));
        let handler = on_action.clone();
        let (message_id, path) = (msg_id.clone(), attachment.path.clone());
        let chip = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .role(Role::Button)
            .aria_label(format!("Open {}", attachment.name))
            .track_focus(&focus)
            .focus_ring(&theme)
            .rounded(px(RADIUS_FULL))
            .cursor_pointer()
            .tooltip_show_delay(DURATION_TOOLTIP_DELAY)
            .tooltip(tooltip_view(Tooltip::new(attachment.name.clone())))
            // A press on a chip opens it; it does not start a text selection in the bubble.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| {
                if let Some(handler) = &handler {
                    handler(
                        TranscriptAction::OpenAttachment {
                            message_id: message_id.clone(),
                            path: path.clone(),
                        },
                        window,
                        cx,
                    );
                }
            })
            .child(face);
        row = row.child(chip);
    }
    row.into_any_element()
}

/// The assistant's selectable Markdown prose with always-visible Copy & Reply icon buttons.
#[expect(
    clippy::too_many_arguments,
    reason = "renders assistant prose with optional highlight, selectable markdown body, and shared actions"
)]
pub(super) fn prose_bubble(
    id: &SharedString,
    text: &SharedString,
    assistant_name: &SharedString,
    highlight: Option<AnyElement>,
    selectable: Option<Entity<SelectableMessage>>,
    active_selection: &Rc<RefCell<Option<WeakEntity<SelectableMessage>>>>,
    actions_bounds: &Rc<RefCell<Option<Bounds<Pixels>>>>,
    on_reply: impl Fn(SelectionExcerpt, bool, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let selected_text = selectable
        .as_ref()
        .and_then(|msg| msg.read(cx).selected_text());
    let is_active_selection = selectable.as_ref().is_some_and(|s| {
        selected_text.is_some()
            && active_selection
                .borrow()
                .as_ref()
                .is_some_and(|w| w.entity_id() == s.entity_id())
    });
    let action_icons = message_copy_reply_actions(
        "transcript",
        id.as_ref(),
        text.as_ref(),
        assistant_name.to_string(),
        selected_text.as_deref(),
        selectable.clone(),
        Surface::Canvas,
        on_reply,
    );
    let actions = attach_actions_bounds_probe(
        div()
            .flex()
            .items_center()
            .gap(px(SPACE_1))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(action_icons),
        is_active_selection,
        actions_bounds.clone(),
    );

    let body = div()
        .relative()
        .w_full()
        .min_w_0()
        .rounded(px(RADIUS_LG))
        .when_some(selectable, |el, msg| el.child(msg))
        .when_some(highlight, |el, overlay| el.child(overlay));

    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(SPACE_1))
        .child(body)
        .when(!action_icons_empty(text), |col| col.child(actions))
        .into_any_element()
}

fn action_icons_empty(text: &SharedString) -> bool {
    text.is_empty()
}

/// Opens or closes a thinking row.
pub type ThinkingToggle = Rc<dyn Fn(&mut Window, &mut App)>;

/// The agent's reasoning: a toggle that opens the text. The toggle carries a running glyph while the agent thinks.
pub fn thinking(
    id: &SharedString,
    text: &SharedString,
    streaming: bool,
    expanded: bool,
    toggle: ThinkingToggle,
    p: Palette,
) -> AnyElement {
    let toggle_key = format!("{id}-thinking-toggle");
    let toggle_row = div()
        .id(toggle_key.clone())
        .debug_selector(move || toggle_key)
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .cursor_pointer()
        .when(streaming, |row| {
            row.child(AgentStatus::new(AgentState::Running).size(AgentStatusSize::XSmall))
        })
        .child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child("Thinking"),
        )
        .child(
            Icon::new(if expanded {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .size(IconSize::XSmall)
            .color(p.text.tertiary),
        )
        .on_click(move |_, window, cx| toggle(window, cx));
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(toggle_row)
        .when(expanded, |col| {
            let text_key = format!("{id}-thinking-text");
            col.child(
                div()
                    .debug_selector(move || text_key)
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child(text.clone()),
            )
        })
        .into_any_element()
}

/// A tool call or a subagent: its status glyph and word, its input in mono, and its output in a sunken well. A failed
/// step is drawn on the error tint.
pub fn step(step: &StepRow, p: Palette) -> AnyElement {
    let (agent, word) = step_status(step.state);
    let tint = match step.state {
        StepState::Failed => p.agent.error_bg,
        _ => p.surface.raised,
    };
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .px(px(SPACE_3))
        .py(px(SPACE_2))
        .rounded(px(RADIUS_LG))
        .bg(tint)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(SPACE_2))
                .child(AgentStatus::new(agent).size(AgentStatusSize::Small))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_style(TYPE_MONO_SM)
                        .text_color(p.text.primary)
                        .child(step.title.clone()),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .flex_none()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child(word),
                ),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_style(TYPE_MONO_SM)
                .text_color(p.text.secondary)
                .child(step.detail.clone()),
        )
        .when_some(step.output.clone(), |card, output| {
            card.child(sunken_text(&output, step.truncated, p))
        })
        .into_any_element()
}

/// The status glyph and word a step shows.
fn step_status(state: StepState) -> (AgentState, &'static str) {
    match state {
        StepState::Running => (AgentState::Running, "Running"),
        StepState::Done => (AgentState::Done, "Done"),
        StepState::Failed => (AgentState::Error, "Failed"),
        StepState::Interrupted => (AgentState::Idle, "Interrupted"),
    }
}

/// A fold's header: "Thinking", a live glyph when running, then the step count and the last step's name.
pub(super) fn fold_header(
    id: &SharedString,
    fold: &Fold,
    expanded: bool,
    toggle: ThinkingToggle,
    p: Palette,
) -> AnyElement {
    let failed = fold.failed_count();
    let summary = if failed > 0 {
        format!(
            "{} · {} ({failed} failed)",
            fold.count_text(),
            fold.last_name()
        )
    } else {
        format!("{} · {}", fold.count_text(), fold.last_name())
    };
    let status = fold.running().then_some((AgentState::Running, false));
    disclosure(
        id,
        status,
        SharedString::from("Thinking"),
        Some(SharedString::from(summary)),
        expanded,
        toggle,
        p,
    )
}

/// A tool step's one-line header: its glyph, tool name, target, status word and a chevron. A click calls `toggle`.
pub fn step_header(
    id: &SharedString,
    step: &StepRow,
    expanded: bool,
    toggle: ThinkingToggle,
    p: Palette,
) -> AnyElement {
    let (agent, word) = step_status(step.state);
    let key = format!("{id}-toggle");
    div()
        .id(key.clone())
        .debug_selector(move || key)
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .cursor_pointer()
        .child(AgentStatus::new(agent).size(AgentStatusSize::Small))
        .child(
            div()
                .flex_none()
                .text_style(TYPE_MONO_SM)
                .text_color(p.text.primary)
                .child(step.title.clone()),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_style(TYPE_MONO_SM)
                .text_color(p.text.secondary)
                .child(step.detail.clone()),
        )
        .child(caption(word, p))
        .child(chevron(expanded, p))
        .on_click(move |_, window, cx| toggle(window, cx))
        .into_any_element()
}

/// A tool step's body: its output in a sunken well, or "No output" when it printed nothing.
pub fn step_body(id: &SharedString, step: &StepRow, p: Palette) -> AnyElement {
    let key = format!("{id}-body");
    div()
        .debug_selector(move || key)
        .min_w_0()
        .child(match &step.output {
            Some(output) => sunken_text(output, step.truncated, p),
            None => caption("No output", p),
        })
        .into_any_element()
}

/// A one-line disclosure: an optional status glyph, a title, a detail and a chevron. A click calls `toggle`.
fn disclosure(
    id: &SharedString,
    status: Option<(AgentState, bool)>,
    title: SharedString,
    detail: Option<SharedString>,
    expanded: bool,
    toggle: ThinkingToggle,
    p: Palette,
) -> AnyElement {
    let key = format!("{id}-toggle");
    let fail_id = id.clone();
    div()
        .id(key.clone())
        .debug_selector(move || key)
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .cursor_pointer()
        .when_some(status, |row, (state, is_failure)| {
            let glyph = AgentStatus::new(state).size(AgentStatusSize::XSmall);
            if is_failure {
                row.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .debug_selector(move || format!("{fail_id}-failed-indicator"))
                        .child(glyph),
                )
            } else {
                row.child(glyph)
            }
        })
        .child(caption(title, p))
        .when_some(detail, |row, detail| {
            row.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.tertiary)
                    .child(detail),
            )
        })
        .child(chevron(expanded, p))
        .on_click(move |_, window, cx| toggle(window, cx))
        .into_any_element()
}

fn chevron(expanded: bool, p: Palette) -> AnyElement {
    Icon::new(if expanded {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    })
    .size(IconSize::XSmall)
    .color(p.text.tertiary)
    .into_any_element()
}

/// The plan the agent reported, drawn by PlanView with its own id.
pub fn plan(id: &SharedString, plan: &Rc<Plan>) -> AnyElement {
    PlanView::new(format!("{id}-plan"), plan.clone())
        .status(PlanStatus::Ready)
        .into_any_element()
}

/// A file change as a read-only snippet of the diff; `truncated` says the patch was cut before the view.
pub fn diff(id: &SharedString, model: &Rc<DiffModel>, truncated: bool, p: Palette) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(
            div()
                .h(px(SNIPPET_HEIGHT))
                .child(DiffView::new(format!("{id}-diff"), model.clone()).read_only(true)),
        )
        .when(truncated, |col| col.child(caption("Diff truncated", p)))
        .into_any_element()
}

/// A notice from the service or the CLI, coloured by its level.
pub fn notice(level: NoticeLevel, text: &SharedString, p: Palette) -> AnyElement {
    let colour = match level {
        NoticeLevel::Info => p.text.secondary,
        NoticeLevel::Warning => p.status.warning_fg,
        NoticeLevel::Error => p.status.danger_fg,
    };
    div()
        .text_style(TYPE_BODY_SM)
        .text_color(colour)
        .child(text.clone())
        .into_any_element()
}

/// The footer of a turn that is running, was interrupted, or ended without a result, with its token counts under it
/// when the CLI reported them. A completed turn shows only the counts.
pub fn turn_footer(state: TurnState, usage: Option<&SharedString>, p: Palette) -> AnyElement {
    let status = match state {
        TurnState::Completed => None,
        TurnState::Running => Some((Some(AgentState::Running), "Working")),
        TurnState::Interrupted => Some((Some(AgentState::Idle), "Interrupted")),
        TurnState::Unverifiable => Some((None, "Status unknown")),
    };
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .when_some(status, |column, (agent, word)| {
            column.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .when_some(agent, |row, agent| {
                        row.child(AgentStatus::new(agent).size(AgentStatusSize::Small))
                    })
                    .child(caption(word, p)),
            )
        })
        .when_some(usage.cloned(), |column, usage| {
            column.child(
                div()
                    .debug_selector(|| "transcript-turn-usage".to_owned())
                    .child(caption(usage, p)),
            )
        })
        .into_any_element()
}

/// Text in a sunken well, with a note when it was cut.
pub(super) fn sunken_text(text: &SharedString, truncated: bool, p: Palette) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(
            div()
                .rounded(px(RADIUS_MD))
                .bg(p.surface.sunken)
                .px(px(SPACE_2))
                .py(px(SPACE_1))
                .text_style(TYPE_MONO_SM)
                .text_color(p.text.secondary)
                .child(text.clone()),
        )
        .when(truncated, |col| col.child(caption("Output truncated", p)))
        .into_any_element()
}

pub(super) fn caption(text: impl Into<SharedString>, p: Palette) -> AnyElement {
    div()
        .text_style(TYPE_CAPTION)
        .text_color(p.text.tertiary)
        .child(text.into())
        .into_any_element()
}

/// Outer overlay surface for the floating `Comments` popover: 16 px corners, `shadow.e2`,
/// and clipped overflow so its header and scroll body stay inside the rounded corners.
fn comments_popover_surface(theme: &Theme) -> Div {
    overlay_surface(theme, OVERLAY_PANEL_RADIUS, theme.shadows.e2)
        .w(px(360.0))
        .max_h(px(460.0))
        .flex()
        .flex_col()
        .overflow_hidden()
}

#[cfg(test)]
mod tests {
    use super::comments_popover_surface;
    use crate::theme::Theme;
    use crate::tokens::{Appearance, RADIUS_2XL};
    use gpui::{AbsoluteLength, Overflow, Styled, px};

    #[test]
    fn comments_popover_uses_16px_corners_and_clips_overflow() {
        let expected = Some(AbsoluteLength::Pixels(px(RADIUS_2XL)));
        for appearance in [Appearance::Dark, Appearance::Light] {
            let theme = Theme::new(appearance);
            let mut panel = comments_popover_surface(&theme);
            let style = panel.style();
            assert_eq!(style.corner_radii.top_left, expected);
            assert_eq!(style.corner_radii.top_right, expected);
            assert_eq!(style.corner_radii.bottom_right, expected);
            assert_eq!(style.corner_radii.bottom_left, expected);
            assert_eq!(style.overflow.x, Some(Overflow::Hidden));
            assert_eq!(style.overflow.y, Some(Overflow::Hidden));
        }
    }
}
