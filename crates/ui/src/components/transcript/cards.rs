//! The transcript rows other than the approval card: messages, reasoning, tool and subagent steps, plan, diff, notices and
//! turn footers. Each draws in the tokens of ConversationMessageList.md, AgentStatus.md and DiffView.md.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, Entity, MouseButton, Pixels, SharedString, WeakEntity, Window, div, px,
};

use crate::components::agent_icon::AgentKind;
use crate::components::agent_status::{AgentState, AgentStatus, AgentStatusSize};
use crate::components::diff_view::{DiffModel, DiffView};
use crate::components::plan_view::{Plan, PlanStatus, PlanView};
use crate::components::text_editing::layout::{InlinePillIcon, InlinePillSpec, InlinePillTone};
use crate::icon::{Icon, IconName, IconSize};
use crate::style::Surface;
use crate::theme::TextStyled;
use crate::tokens::{
    LAYOUT_CONVERSATION_READING, Palette, RADIUS_FULL, RADIUS_LG, RADIUS_MD, RADIUS_SM, SPACE_1,
    SPACE_2, SPACE_3, TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION, TYPE_CHAT, TYPE_MONO_SM,
};

use super::fold::Fold;
use super::selectable::{
    PillParser, SelectableMessage, SelectionExcerpt, attach_actions_bounds_probe, clamp_preview,
    message_copy_reply_actions,
};
use super::{NoticeLevel, StepRow, StepState, TranscriptReplyRef, TurnState};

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

        if ch == '@' && valid_mention_lead(text, pos) {
            let after = &text[pos + 1..];
            let raw_len = after.find(char::is_whitespace).unwrap_or(after.len());
            let trimmed = strip_trailing_token_punct(&after[..raw_len]);
            if let Some((display, kind, _)) = classify_at_token(trimmed) {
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

fn classify_at_token(body: &str) -> Option<(String, UserInlineTokenKind, Option<String>)> {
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
        ));
    }
    if let Some(path) = strip_prefix_ascii_ci(body, "file:").filter(|v| !v.is_empty()) {
        return Some((path.to_owned(), UserInlineTokenKind::File, None));
    }
    if let Some(path) = strip_prefix_ascii_ci(body, "folder:").filter(|v| !v.is_empty()) {
        return Some((path.to_owned(), UserInlineTokenKind::Folder, None));
    }
    if let Some(id) = strip_prefix_ascii_ci(body, "session:").filter(|v| !v.is_empty()) {
        return Some((id.to_owned(), UserInlineTokenKind::Session, None));
    }
    if let Some(name) = strip_prefix_ascii_ci(body, "bot:").filter(|v| !v.is_empty()) {
        return Some((name.to_owned(), UserInlineTokenKind::Bot, None));
    }
    if let Some(name) = strip_prefix_ascii_ci(body, "project:").filter(|v| !v.is_empty()) {
        return Some((name.to_owned(), UserInlineTokenKind::Project, None));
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

fn md_fence_open_line(line: &str) -> Option<char> {
    let trimmed = line.trim_start();
    let marker = trimmed.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let run = trimmed.chars().take_while(|c| *c == marker).count();
    (run >= 3).then_some(marker)
}

fn md_fence_close_line(line: &str, marker: char) -> bool {
    let trimmed = line.trim();
    trimmed.len() >= 3 && trimmed.chars().all(|c| c == marker)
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

/// Parses `@agent:`, `@file:`, `@session:`, `@bot:`, `@project:` and bare known `@<agent>`
/// handles from Markdown prose while skipping fenced code blocks and inline backticks, and never
/// turning `/path` tokens into command pills.
pub fn parse_prose_inline_mentions(text: &str) -> Vec<ParsedProseMention> {
    let mut out = Vec::new();
    let mut pos = 0usize;

    while pos < text.len() {
        if pos == 0 || text.as_bytes().get(pos - 1) == Some(&b'\n') {
            let line_end = text[pos..].find('\n').map_or(text.len(), |rel| pos + rel);
            let line = &text[pos..line_end];
            if let Some(marker) = md_fence_open_line(line) {
                pos = (line_end + 1).min(text.len());
                while pos < text.len() {
                    let next_end = text[pos..].find('\n').map_or(text.len(), |rel| pos + rel);
                    let fence_line = &text[pos..next_end];
                    pos = (next_end + 1).min(text.len());
                    if md_fence_close_line(fence_line, marker) {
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
                pos += ticks + close_rel + ticks;
                continue;
            }
            pos += ticks;
            continue;
        }

        if ch == '@' && valid_mention_lead(text, pos) {
            let after = &text[pos + 1..];
            let raw_len = after.find(char::is_whitespace).unwrap_or(after.len());
            let trimmed = strip_trailing_token_punct(&after[..raw_len]);
            if let Some((display, kind, raw_id)) = classify_at_token(trimmed) {
                let end = pos + 1 + trimmed.len();
                out.push(ParsedProseMention {
                    range: pos..end,
                    display,
                    kind,
                    raw_id,
                });
                pos = end;
                continue;
            }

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
                    });
                    pos = end;
                    continue;
                }
            }
        }

        pos += ch.len_utf8();
    }

    out
}

fn build_inline_token_pill(
    msg_id: &str,
    display: String,
    kind: UserInlineTokenKind,
    raw_id: Option<&str>,
    range: Range<usize>,
    pill_index: usize,
    descriptions: Option<&BTreeMap<String, SharedString>>,
) -> InlinePillSpec {
    let pill_selector = Some(SharedString::from(format!(
        "transcript-inline-pill-{msg_id}-{pill_index}"
    )));
    let kind_selector = Some(SharedString::from(format!(
        "transcript-inline-pill-kind-{msg_id}-{pill_index}"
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
        UserInlineTokenKind::File => (
            InlinePillIcon::File(display.clone().into()),
            Some(SharedString::from(format!(
                "transcript-inline-pill-file-icon-{msg_id}-{pill_index}"
            ))),
            "File",
            InlinePillTone::Neutral,
            None,
        ),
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
        build_inline_token_pill(
            self.msg_id,
            item.display,
            item.kind,
            None,
            range,
            pill_index,
            self.descriptions,
        )
    }
}

/// Markdown-safe [`PillParser`] for assistant prose (`@agent:`, `@file:`, `@session:`, `@bot:`,
/// `@project:`, and bare known agent handles such as `@claude`, `@codex`, `@gentle-shell`).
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

/// The person's selectable message with optional referential quote card, inline `@` / `/` pills,
/// and always-visible Copy & Reply icon buttons.
#[expect(
    clippy::too_many_arguments,
    reason = "renders user message bubble with optional quote card, highlight, selectable body, and shared actions"
)]
pub(super) fn user_message_bubble(
    id: &SharedString,
    text: &SharedString,
    reply_to: Option<&TranscriptReplyRef>,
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

/// A fold's header: "Thinking", a live or failed glyph when relevant, then the step count and the last step's name.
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
    let status = if fold.running() {
        Some((AgentState::Running, false))
    } else if failed > 0 {
        Some((AgentState::Error, true))
    } else {
        None
    };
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
