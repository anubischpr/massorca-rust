//! The transcript rows other than the approval card: messages, reasoning, tool and subagent steps, plan, diff, notices and
//! turn footers. Each draws in the tokens of ConversationMessageList.md, AgentStatus.md and DiffView.md.

use std::cell::RefCell;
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
            if let Some((display, kind)) = classify_at_token(trimmed) {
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

fn classify_at_token(body: &str) -> Option<(String, UserInlineTokenKind)> {
    if let Some(id) = strip_prefix_ascii_ci(body, "agent:").filter(|v| !v.is_empty()) {
        let kind = agent_kind_from_id(id);
        let display = if kind == AgentKind::Unknown {
            id.to_owned()
        } else {
            kind.label().to_owned()
        };
        return Some((display, UserInlineTokenKind::Agent(kind)));
    }
    if let Some(path) = strip_prefix_ascii_ci(body, "file:").filter(|v| !v.is_empty()) {
        return Some((path.to_owned(), UserInlineTokenKind::File));
    }
    if let Some(id) = strip_prefix_ascii_ci(body, "session:").filter(|v| !v.is_empty()) {
        return Some((id.to_owned(), UserInlineTokenKind::Session));
    }
    if let Some(name) = strip_prefix_ascii_ci(body, "bot:").filter(|v| !v.is_empty()) {
        return Some((name.to_owned(), UserInlineTokenKind::Bot));
    }
    if let Some(name) = strip_prefix_ascii_ci(body, "project:").filter(|v| !v.is_empty()) {
        return Some((name.to_owned(), UserInlineTokenKind::Project));
    }
    None
}

/// [`PillParser`] for Workspaces user messages (`@agent:`, `@file:`, `@session:`, `@bot:`, `@project:`, `/command`).
pub(super) struct UserTokenParser<'a> {
    pub(super) msg_id: &'a str,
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
        let msg_id = self.msg_id;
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
        let (icon, icon_sel, kind, tone) = match item.kind {
            UserInlineTokenKind::Agent(agent) => (
                InlinePillIcon::Agent(agent),
                Some(SharedString::from(format!(
                    "transcript-inline-pill-agent-{msg_id}-{pill_index}"
                ))),
                "Agent",
                InlinePillTone::Accent,
            ),
            UserInlineTokenKind::File => (
                InlinePillIcon::File(item.display.clone().into()),
                Some(SharedString::from(format!(
                    "transcript-inline-pill-file-icon-{msg_id}-{pill_index}"
                ))),
                "File",
                InlinePillTone::Neutral,
            ),
            UserInlineTokenKind::Session => (
                InlinePillIcon::Icon(IconName::MessageSquare),
                icon_selector(),
                "Session",
                InlinePillTone::Info,
            ),
            UserInlineTokenKind::Bot => (
                InlinePillIcon::Icon(IconName::Bot),
                icon_selector(),
                "Bot",
                InlinePillTone::Accent,
            ),
            UserInlineTokenKind::Project => (
                InlinePillIcon::Icon(IconName::Folder),
                icon_selector(),
                "Project",
                InlinePillTone::Neutral,
            ),
            UserInlineTokenKind::Command => (
                InlinePillIcon::Icon(IconName::Command),
                icon_selector(),
                "Command",
                InlinePillTone::Info,
            ),
        };
        InlinePillSpec {
            range,
            id: SharedString::from(format!("transcript-{msg_id}-{pill_index}")),
            icon,
            name: item.display.into(),
            kind: kind.into(),
            tone,
            pill_selector,
            icon_selector: icon_sel,
            kind_selector,
        }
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

/// A fold's header: "Thinking", a live glyph while a step runs, then the step count and the last step's name.
pub(super) fn fold_header(
    id: &SharedString,
    fold: &Fold,
    expanded: bool,
    toggle: ThinkingToggle,
    p: Palette,
) -> AnyElement {
    let summary = format!("{} · {}", fold.count_text(), fold.last_name());
    disclosure(
        id,
        fold.running(),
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

/// A one-line disclosure: a live glyph, a title, a detail and a chevron. A click calls `toggle`.
fn disclosure(
    id: &SharedString,
    live: bool,
    title: SharedString,
    detail: Option<SharedString>,
    expanded: bool,
    toggle: ThinkingToggle,
    p: Palette,
) -> AnyElement {
    let key = format!("{id}-toggle");
    div()
        .id(key.clone())
        .debug_selector(move || key)
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .cursor_pointer()
        .when(live, |row| {
            row.child(AgentStatus::new(AgentState::Running).size(AgentStatusSize::XSmall))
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
