//! Shared interactive Session Drawer used by the Board task detail panel, Conference Room
//! `View session`, and Swarm Panel `View session` (Fix #10).

use super::super::Shell;
use crate::model::teams::TeamId;
use crate::service::StoreState;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, MouseButton, ParentElement, SharedString, Styled, WeakEntity, Window,
    div, prelude::*, px,
};
use massorca_protocol::methods::agents::{ActivityState, AgentPromptParams, AgentSession, Outcome};
use massorca_protocol::methods::chat::{
    ApprovalDecision, ApprovalScope, ApprovalState, ChatApprovalAnswerParams, ChatItem,
    ChatItemBody, DiffStatus, MessageState, NoticeLevel, PlanStatus, SubagentStatus, ToolStatus,
};
use massorca_protocol::methods::team_room::TeamRoomPostParams;
use massorca_protocol::methods::terminals::{ExitReason, TerminalState};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::scroll_area::{ScrollArea, ScrollAxis};
use massorca_ui::components::text_field::TextField;
use massorca_ui::icon::IconName;
use massorca_ui::tokens::{
    RADIUS_LG, RADIUS_MD, SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_5, TYPE_BODY_SM,
    TYPE_BODY_STRONG, TYPE_CAPTION, TYPE_MONO, TYPE_TITLE_SM,
};
use massorca_ui::{ActiveTheme, TextStyled, Theme};
use std::rc::Rc;

/// Placeholder for the interactive instruction/reply field in the session drawer.
pub(super) const REPLY_PLACEHOLDER: &str = "Reply to worker or send instructions...";

/// Pending tool/action approval prompt inside the session drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PendingApprovalView {
    pub(super) request_id: String,
    pub(super) seq: u64,
    pub(super) tool: String,
    pub(super) input_summary: String,
    pub(super) can_always: bool,
}

/// Live or exited execution summary for the inspected session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DetailSessionState {
    pub(super) execution: &'static str,
    pub(super) live: bool,
    pub(super) activity: Option<String>,
    pub(super) kind: String,
    pub(super) model: Option<String>,
    pub(super) notes: Vec<String>,
}

/// One chronological entry rendered under `Session transcript`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DetailTranscriptEntry {
    pub(super) label: String,
    pub(super) body: String,
    pub(super) is_user: bool,
}

/// Recent Conference Room activity entry associated with a task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DetailRoomUpdate {
    pub(super) speaker: String,
    pub(super) text: String,
}

/// Loading/error/loaded state for the session transcript section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SessionTranscriptView {
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "Conference Room transcript loading state wired at integration"
        )
    )]
    Loading,
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "Conference Room transcript error state wired at integration"
        )
    )]
    Failed(String),
    Loaded(Vec<DetailTranscriptEntry>),
}

/// Header badge metadata with an optional debug selector wrapper.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DrawerBadge {
    pub(super) label: String,
    pub(super) tone: BadgeTone,
    pub(super) selector: Option<&'static str>,
}

/// Header title, optional subtitle, and badges for the session drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SessionDrawerHeader {
    pub(super) title: String,
    pub(super) title_selector: Option<&'static str>,
    pub(super) subtitle: Option<String>,
    pub(super) badges: Vec<DrawerBadge>,
}

/// All inputs needed to render the shared interactive session drawer.
pub(super) struct SessionDrawerData {
    pub(super) id_prefix: &'static str,
    pub(super) panel_selector: &'static str,
    pub(super) header_selector: &'static str,
    pub(super) body_selector: &'static str,
    pub(super) scroll_id: &'static str,
    pub(super) outer_margin_right: bool,
    pub(super) header: SessionDrawerHeader,
    pub(super) session_id: Option<String>,
    pub(super) session_live: bool,
    pub(super) team_key: Option<String>,
    pub(super) mention_handle: Option<String>,
    pub(super) error: Option<String>,
    pub(super) error_code: Option<String>,
    pub(super) exit_summary: Option<String>,
    pub(super) last_notice: Option<String>,
    pub(super) pending_approval: Option<PendingApprovalView>,
    pub(super) session_state: Option<DetailSessionState>,
    pub(super) last_bot_message: Option<String>,
    pub(super) transcript: SessionTranscriptView,
    pub(super) room_updates: Vec<DetailRoomUpdate>,
    pub(super) empty_fallback: &'static str,
    pub(super) allow_reply: bool,
    pub(super) deny_message: &'static str,
    pub(super) extra_actions: Vec<AnyElement>,
    pub(super) actions_selector: Option<&'static str>,
    pub(super) on_close: Rc<dyn Fn(&mut App)>,
}

/// Formats `AgentSession` execution and activity state for the `Session activity` section.
pub(super) fn format_session_state(session: &AgentSession) -> DetailSessionState {
    let live = session.execution.state != TerminalState::Exited;
    let execution = match session.execution.state {
        TerminalState::Live => "Live",
        TerminalState::Exited => "Exited",
        TerminalState::Unverifiable => "Unverifiable",
        TerminalState::Unknown => "Unknown",
    };
    let activity = session.activity.as_ref().map(|activity| {
        let state = match activity.state {
            ActivityState::Working => "Working",
            ActivityState::Waiting => "Waiting for input",
            ActivityState::Idle => "Idle",
            ActivityState::Done => match activity.outcome {
                Some(Outcome::Success) => "Done · Success",
                Some(Outcome::Failure) => "Done · Failure",
                Some(Outcome::Cancelled) => "Done · Cancelled",
                Some(Outcome::Interrupted) => "Done · Interrupted",
                Some(Outcome::Unknown) | None => "Done",
            },
            ActivityState::Unknown => "Unknown",
        };
        state.to_owned()
    });
    DetailSessionState {
        execution,
        live,
        activity,
        kind: session.kind.clone(),
        model: session.meta.model.clone(),
        notes: session.notes.clone(),
    }
}

/// Formats an abnormal exit summary when an exited session did not finish with `Outcome::Success`.
pub(super) fn format_session_exit(session: &AgentSession) -> Option<String> {
    if session.execution.state != TerminalState::Exited {
        return None;
    }
    let Some(exit) = &session.execution.exit else {
        return Some("Session exited without reporting a completion status.".to_owned());
    };
    let mut parts = Vec::new();
    match exit.reason {
        ExitReason::Exited => parts.push("Exited".to_owned()),
        ExitReason::Killed => parts.push("Killed".to_owned()),
        ExitReason::ServiceStopped => parts.push("Service stopped".to_owned()),
        ExitReason::HostLost => parts.push("Host lost".to_owned()),
        ExitReason::Unknown => parts.push("Stopped".to_owned()),
    }
    if let Some(code) = exit.code {
        parts.push(format!("code {code}"));
    }
    if let Some(signal) = &exit.signal {
        parts.push(format!("signal {signal}"));
    }
    if session
        .activity
        .as_ref()
        .is_some_and(|a| a.state == ActivityState::Done && a.outcome == Some(Outcome::Success))
    {
        return None;
    }
    Some(parts.join(" · "))
}

/// Finds the latest pending approval prompt inside `items`.
pub(super) fn pending_approval_from_items(items: &[ChatItem]) -> Option<PendingApprovalView> {
    items.iter().rev().find_map(|item| match &item.body {
        ChatItemBody::Approval(approval) if approval.state == ApprovalState::Pending => {
            Some(PendingApprovalView {
                request_id: approval.request_id.clone(),
                seq: item.seq,
                tool: approval.tool.clone(),
                input_summary: approval.input_summary.clone(),
                can_always: approval.can_always,
            })
        }
        _ => None,
    })
}

/// Finds the latest warning/error notice inside `items`.
pub(super) fn last_notice_from_items(items: &[ChatItem]) -> Option<String> {
    items.iter().rev().find_map(|item| match &item.body {
        ChatItemBody::Notice { level, text }
            if matches!(level, NoticeLevel::Error | NoticeLevel::Warning)
                && !text.trim().is_empty() =>
        {
            Some(text.trim().to_owned())
        }
        _ => None,
    })
}

/// Converts chronological `ChatItem` entries into displayable transcript entries.
pub(super) fn build_transcript_entries(
    items: &[ChatItem],
    assignee: Option<&str>,
) -> Vec<DetailTranscriptEntry> {
    let speaker = assignee.unwrap_or("Assistant");
    let mut entries = Vec::new();
    for item in items {
        match &item.body {
            ChatItemBody::UserMessage { text } if !text.trim().is_empty() => {
                entries.push(DetailTranscriptEntry {
                    label: "Prompt".to_owned(),
                    body: text.trim().to_owned(),
                    is_user: true,
                });
            }
            ChatItemBody::AssistantMessage { text, state } => {
                let trimmed = text.trim();
                let body = if trimmed.is_empty() && *state == MessageState::Running {
                    "Writing response...".to_owned()
                } else if trimmed.is_empty() {
                    continue;
                } else {
                    trimmed.to_owned()
                };
                entries.push(DetailTranscriptEntry {
                    label: speaker.to_owned(),
                    body,
                    is_user: false,
                });
            }
            ChatItemBody::Thinking { text, .. } if !text.trim().is_empty() => {
                entries.push(DetailTranscriptEntry {
                    label: "Thinking".to_owned(),
                    body: text.trim().to_owned(),
                    is_user: false,
                });
            }
            ChatItemBody::ToolUse(tool) => {
                let status = match tool.status {
                    ToolStatus::Started | ToolStatus::Updated => "running",
                    ToolStatus::Completed => "completed",
                    ToolStatus::Failed => "failed",
                    ToolStatus::Interrupted => "interrupted",
                    ToolStatus::Unknown => "tool",
                };
                let mut parts = Vec::new();
                if !tool.input_summary.trim().is_empty() {
                    parts.push(tool.input_summary.trim().to_owned());
                }
                if let Some(out) = tool
                    .output_summary
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    parts.push(out.to_owned());
                }
                entries.push(DetailTranscriptEntry {
                    label: format!("Tool · {} ({status})", tool.name),
                    body: parts.join("\n"),
                    is_user: false,
                });
            }
            ChatItemBody::Subagent {
                description,
                agent_type,
                status,
                ..
            } => {
                let status = match status {
                    SubagentStatus::Running => "running",
                    SubagentStatus::Completed => "completed",
                    SubagentStatus::Failed => "failed",
                    SubagentStatus::Interrupted => "interrupted",
                    SubagentStatus::Unknown => "unknown",
                };
                let kind = agent_type.as_deref().unwrap_or("Subagent");
                entries.push(DetailTranscriptEntry {
                    label: format!("{kind} ({status})"),
                    body: description.trim().to_owned(),
                    is_user: false,
                });
            }
            ChatItemBody::Plan { entries: steps, .. } if !steps.is_empty() => {
                let body = steps
                    .iter()
                    .map(|step| {
                        let mark = match step.status {
                            PlanStatus::Completed => "[x]",
                            PlanStatus::InProgress => "[~]",
                            PlanStatus::Pending | PlanStatus::Unknown => "[ ]",
                        };
                        format!("{mark} {}", step.text)
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                entries.push(DetailTranscriptEntry {
                    label: "Plan".to_owned(),
                    body,
                    is_user: false,
                });
            }
            ChatItemBody::Diff {
                path,
                status,
                patch,
                ..
            } => {
                let status = match status {
                    DiffStatus::Added => "added",
                    DiffStatus::Modified => "modified",
                    DiffStatus::Deleted => "deleted",
                    DiffStatus::Renamed => "renamed",
                    DiffStatus::Unknown => "changed",
                };
                entries.push(DetailTranscriptEntry {
                    label: format!("File · {path} ({status})"),
                    body: patch.trim().to_owned(),
                    is_user: false,
                });
            }
            ChatItemBody::Approval(approval) if approval.state != ApprovalState::Pending => {
                let state = match approval.state {
                    ApprovalState::Allowed => "allowed",
                    ApprovalState::Denied => "denied",
                    ApprovalState::Cancelled => "cancelled",
                    ApprovalState::Pending | ApprovalState::Unknown => "pending",
                };
                entries.push(DetailTranscriptEntry {
                    label: format!("Approval · {} ({state})", approval.tool),
                    body: approval.input_summary.trim().to_owned(),
                    is_user: false,
                });
            }
            ChatItemBody::Notice { level, text } if !text.trim().is_empty() => {
                let level_label = match level {
                    NoticeLevel::Info => "info",
                    NoticeLevel::Warning => "warning",
                    NoticeLevel::Error => "error",
                    NoticeLevel::Unknown => "notice",
                };
                entries.push(DetailTranscriptEntry {
                    label: format!("Notice ({level_label})"),
                    body: text.trim().to_owned(),
                    is_user: false,
                });
            }
            _ => {}
        }
    }
    entries
}

/// Resolves the fallback `Latest output` text when it differs from the last assistant entry.
pub(super) fn last_bot_message_for_session(
    session: Option<&AgentSession>,
    items: Option<&[ChatItem]>,
    transcript_entries: &[DetailTranscriptEntry],
) -> Option<String> {
    session
        .and_then(|s| s.result.as_deref().or(s.meta.preview.as_deref()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .filter(|msg| {
            transcript_entries
                .iter()
                .rev()
                .find(|entry| !entry.is_user)
                .is_none_or(|entry| entry.body != *msg)
        })
        .or_else(|| {
            transcript_entries.is_empty().then(|| {
                items.and_then(|list| {
                    list.iter().rev().find_map(|item| match &item.body {
                        ChatItemBody::AssistantMessage { text, .. } if !text.trim().is_empty() => {
                            Some(text.trim().to_owned())
                        }
                        _ => None,
                    })
                })
            })?
        })
}

/// Renders the shared interactive session drawer panel.
pub(super) fn session_drawer_panel(
    data: SessionDrawerData,
    shell: &WeakEntity<Shell>,
    connected: bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = *cx.theme();
    let p = theme.palette;
    let id_prefix = data.id_prefix;
    let header_selector = data.header_selector;
    let panel_selector = data.panel_selector;
    let body_selector = data.body_selector;
    let on_close = data.on_close.clone();

    let title_el = {
        let el = div()
            .text_style(TYPE_TITLE_SM)
            .text_color(p.text.primary)
            .child(data.header.title.clone());
        match data.header.title_selector {
            Some(sel) => el.debug_selector(move || sel.to_owned()),
            None => el,
        }
    };

    let mut badges_row = div().flex().flex_wrap().items_center().gap(px(SPACE_1));
    for badge in &data.header.badges {
        let chip = Badge::tag(badge.label.clone()).tone(badge.tone);
        badges_row = match badge.selector {
            Some(sel) => badges_row.child(div().debug_selector(move || sel.to_owned()).child(chip)),
            None => badges_row.child(chip),
        };
    }

    let header = div()
        .debug_selector(move || header_selector.to_owned())
        .flex()
        .flex_none()
        .items_start()
        .justify_between()
        .gap(px(SPACE_2))
        .pb(px(SPACE_3))
        .border_b_1()
        .border_color(p.border.subtle)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .min_w_0()
                .flex_1()
                .child(title_el)
                .when_some(data.header.subtitle.clone(), |col, subtitle| {
                    col.child(
                        div()
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.tertiary)
                            .child(subtitle),
                    )
                })
                .child(badges_row),
        )
        .child(
            Button::new(format!("{id_prefix}-close"), "Close")
                .leading_icon(IconName::X)
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .on_click(move |_, cx| (on_close)(cx)),
        );

    let (body_card, has_diagnostic) = build_body_card(&data, shell, connected, &theme);
    let _ = has_diagnostic;

    let reply_box =
        (connected && data.allow_reply && (data.session_live || data.team_key.is_some()))
            .then(|| render_reply_box(&data, shell, &theme, window, cx));

    let actions_selector = data.actions_selector;
    let extra_actions = data.extra_actions;
    let actions_row = (!extra_actions.is_empty()).then(|| {
        let mut row = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap(px(SPACE_2))
            .children(extra_actions);
        if let Some(selector) = actions_selector {
            row = row.debug_selector(move || selector.to_owned());
        }
        row
    });

    let body_scroll = div().flex_1().min_h_0().child(
        ScrollArea::new(data.scroll_id)
            .axis(ScrollAxis::Vertical)
            .child(
                div()
                    .debug_selector(move || body_selector.to_owned())
                    .child(body_card),
            ),
    );

    let mut panel = div()
        .debug_selector(move || panel_selector.to_owned())
        .flex()
        .flex_col()
        .flex_none()
        .w(px(360.))
        .h_full()
        .p(px(SPACE_4))
        .gap(px(SPACE_3))
        .rounded(px(RADIUS_LG))
        .border_1()
        .border_color(p.border.default)
        .bg(p.surface.raised)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(header)
        .children(actions_row)
        .child(body_scroll)
        .children(reply_box);

    if data.outer_margin_right {
        panel = panel.mr(px(SPACE_5));
    }

    panel.into_any_element()
}

fn build_body_card(
    data: &SessionDrawerData,
    shell: &WeakEntity<Shell>,
    connected: bool,
    theme: &Theme,
) -> (gpui::Div, bool) {
    let p = theme.palette;
    let id_prefix = data.id_prefix;
    let mut reason_card = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .p(px(SPACE_3))
        .rounded(px(RADIUS_MD))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.sunken);

    let mut has_diagnostic = false;
    if let Some(error) = &data.error {
        has_diagnostic = true;
        let label = match &data.error_code {
            Some(code) => format!("Error ({code})"),
            None => "Error".to_owned(),
        };
        reason_card = reason_card
            .child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.status.danger_fg)
                    .child(label),
            )
            .child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.primary)
                    .child(error.clone()),
            );
    }

    if let Some(exit_text) = &data.exit_summary {
        has_diagnostic = true;
        reason_card = reason_card.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.status.warning_fg)
                .child(exit_text.clone()),
        );
    }

    if let Some(notice) = &data.last_notice {
        has_diagnostic = true;
        reason_card = reason_card.child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.status.warning_fg)
                .child(notice.clone()),
        );
    }

    if let Some(approval) = &data.pending_approval {
        has_diagnostic = true;
        let approve_shell = shell.clone();
        let deny_shell = shell.clone();
        let session_allow = data.session_id.clone().unwrap_or_default();
        let session_deny = session_allow.clone();
        let req_allow = approval.request_id.clone();
        let req_deny = approval.request_id.clone();
        let seq = approval.seq;
        let allow_scope = approval.can_always.then_some(ApprovalScope::Once);
        let deny_msg = data.deny_message.to_owned();
        reason_card = reason_card
            .child(
                div()
                    .debug_selector(move || format!("{id_prefix}-approval-prompt"))
                    .text_style(TYPE_CAPTION)
                    .text_color(p.status.warning_fg)
                    .child(format!("Approval requested: {}", approval.tool)),
            )
            .when(!approval.input_summary.trim().is_empty(), |el| {
                el.child(
                    div()
                        .text_style(TYPE_MONO)
                        .text_color(p.text.secondary)
                        .child(approval.input_summary.clone()),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(
                        Button::new(format!("{id_prefix}-approve"), "Approve")
                            .variant(ButtonVariant::Primary)
                            .size(ButtonSize::Compact)
                            .disabled(!connected || session_allow.is_empty())
                            .on_click(move |_, cx| {
                                let _ = approve_shell.update(cx, |shell, cx| {
                                    shell.answer_session_approval(
                                        ChatApprovalAnswerParams {
                                            session: session_allow.clone(),
                                            request_id: req_allow.clone(),
                                            decision: ApprovalDecision::Allow,
                                            scope: allow_scope,
                                            message: None,
                                            seq: Some(seq),
                                        },
                                        cx,
                                    );
                                });
                            }),
                    )
                    .child(
                        Button::new(format!("{id_prefix}-deny"), "Deny")
                            .variant(ButtonVariant::Danger)
                            .size(ButtonSize::Compact)
                            .disabled(!connected || session_deny.is_empty())
                            .on_click(move |_, cx| {
                                let _ = deny_shell.update(cx, |shell, cx| {
                                    shell.answer_session_approval(
                                        ChatApprovalAnswerParams {
                                            session: session_deny.clone(),
                                            request_id: req_deny.clone(),
                                            decision: ApprovalDecision::Deny,
                                            scope: None,
                                            message: Some(deny_msg.clone()),
                                            seq: Some(seq),
                                        },
                                        cx,
                                    );
                                });
                            }),
                    ),
            );
    }

    if let Some(session_state) = &data.session_state {
        has_diagnostic = true;
        let mut session_badges = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(SPACE_1))
            .child(
                Badge::tag(session_state.execution).tone(if session_state.live {
                    BadgeTone::Accent
                } else {
                    BadgeTone::Neutral
                }),
            )
            .children(
                session_state
                    .activity
                    .as_ref()
                    .map(|activity| Badge::tag(activity.clone()).tone(BadgeTone::Info)),
            )
            .when(!session_state.kind.is_empty(), |row| {
                row.child(Badge::tag(session_state.kind.clone()).tone(BadgeTone::Neutral))
            })
            .children(
                session_state
                    .model
                    .as_ref()
                    .map(|model| Badge::tag(model.clone()).tone(BadgeTone::Neutral)),
            );
        for note in &session_state.notes {
            if !note.trim().is_empty() {
                session_badges = session_badges.child(
                    div()
                        .w_full()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.secondary)
                        .child(note.clone()),
                );
            }
        }
        reason_card = reason_card.child(
            div()
                .debug_selector(move || format!("{id_prefix}-session-activity"))
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.secondary)
                        .child("Session activity"),
                )
                .child(session_badges),
        );
    }

    if let Some(last_msg) = &data.last_bot_message {
        has_diagnostic = true;
        reason_card = reason_card
            .child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.secondary)
                    .child("Latest output"),
            )
            .child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.primary)
                    .child(last_msg.clone()),
            );
    }

    match &data.transcript {
        SessionTranscriptView::Loading => {
            has_diagnostic = true;
            reason_card = reason_card.child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child("Loading session transcript…"),
            );
        }
        SessionTranscriptView::Failed(err) => {
            has_diagnostic = true;
            reason_card = reason_card.child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.status.danger_fg)
                    .child(format!("Could not load session transcript: {err}")),
            );
        }
        SessionTranscriptView::Loaded(entries) if !entries.is_empty() => {
            has_diagnostic = true;
            let mut transcript_col = div()
                .debug_selector(move || format!("{id_prefix}-transcript"))
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.secondary)
                        .child("Session transcript"),
                );
            for entry in entries {
                transcript_col = transcript_col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_1))
                        .child(
                            div()
                                .text_style(TYPE_BODY_STRONG)
                                .text_color(if entry.is_user {
                                    p.accent.fg
                                } else {
                                    p.text.secondary
                                })
                                .child(entry.label.clone()),
                        )
                        .when(!entry.body.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_style(TYPE_BODY_SM)
                                    .text_color(p.text.primary)
                                    .child(entry.body.clone()),
                            )
                        }),
                );
            }
            reason_card = reason_card.child(transcript_col);
        }
        SessionTranscriptView::Loaded(_) => {}
    }

    if !data.room_updates.is_empty() {
        has_diagnostic = true;
        reason_card = reason_card.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.secondary)
                .child("Room activity"),
        );
        for update in &data.room_updates {
            reason_card = reason_card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .text_style(TYPE_BODY_STRONG)
                            .text_color(p.text.secondary)
                            .child(update.speaker.clone()),
                    )
                    .child(
                        div()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.primary)
                            .child(update.text.clone()),
                    ),
            );
        }
    }

    if !has_diagnostic {
        reason_card = reason_card.child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .child(data.empty_fallback),
        );
    }

    (reason_card, has_diagnostic)
}

fn render_reply_box(
    data: &SessionDrawerData,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Div {
    let p = theme.palette;
    let id_prefix = data.id_prefix;
    let reply_field = window.use_keyed_state(
        SharedString::from(format!("{id_prefix}-reply")),
        cx,
        |_, cx| TextField::new(cx).placeholder(REPLY_PLACEHOLDER),
    );
    let send_field = reply_field.clone();
    let send_shell = shell.clone();
    let send_session = data.session_live.then(|| data.session_id.clone()).flatten();
    let send_team = data.team_key.clone();
    let send_mention = data.mention_handle.clone();

    let enter_field = reply_field.clone();
    let enter_shell = shell.clone();
    let enter_session = send_session.clone();
    let enter_team = send_team.clone();
    let enter_mention = send_mention.clone();

    div()
        .debug_selector(move || format!("{id_prefix}-reply-box"))
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .pt(px(SPACE_2))
        .border_t_1()
        .border_color(p.border.subtle)
        .on_key_down(move |event, window, cx| {
            if event.keystroke.key.as_str() == "enter" {
                let text = enter_field.read(cx).text().trim().to_owned();
                if !text.is_empty() {
                    enter_field.update(cx, |field, cx| field.set_text("", window, cx));
                    let _ = enter_shell.update(cx, |shell, cx| {
                        shell.send_session_reply(
                            enter_session.clone(),
                            enter_team.clone(),
                            enter_mention.clone(),
                            text,
                            cx,
                        );
                    });
                    window.prevent_default();
                }
            }
        })
        .child(
            div()
                .debug_selector(move || format!("{id_prefix}-reply-field"))
                .child(reply_field.clone()),
        )
        .child(
            div().flex().justify_end().child(
                Button::new(format!("{id_prefix}-send"), "Send")
                    .variant(ButtonVariant::Primary)
                    .size(ButtonSize::Compact)
                    .on_click(move |window, cx| {
                        let text = send_field.read(cx).text().trim().to_owned();
                        if text.is_empty() {
                            return;
                        }
                        send_field.update(cx, |field, cx| field.set_text("", window, cx));
                        let _ = send_shell.update(cx, |shell, cx| {
                            shell.send_session_reply(
                                send_session.clone(),
                                send_team.clone(),
                                send_mention.clone(),
                                text,
                                cx,
                            );
                        });
                    }),
            ),
        )
}

/// Target inputs passed to [`build_session_drawer_for_target`].
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "Conference Room View session seam wired at integration"
    )
)]
pub(super) struct SessionDrawerTarget<'a> {
    pub(super) team: TeamId,
    pub(super) session_id: &'a str,
    pub(super) speaker: &'a str,
    pub(super) title: Option<&'a str>,
    pub(super) fetched_transcript: Option<Result<&'a [ChatItem], &'a str>>,
}

/// Resolves interactive session drawer inputs for a Conference Room / Swarm Panel `View session`
/// target, reading live store state and optional fetched transcript state.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "Conference Room View session seam wired at integration"
    )
)]
pub(super) fn build_session_drawer_for_target(
    store: Option<&StoreState>,
    chat_transcripts: &std::collections::HashMap<
        String,
        crate::model::chat_transcript::ChatTranscript,
    >,
    target: SessionDrawerTarget<'_>,
    on_close: Rc<dyn Fn(&mut App)>,
) -> SessionDrawerData {
    let SessionDrawerTarget {
        team,
        session_id,
        speaker,
        title,
        fetched_transcript,
    } = target;
    let session = store.and_then(|s| s.agents.iter().find(|agent| agent.id == session_id));
    let resolved_title = session
        .and_then(|s| s.title.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| title.map(str::to_owned))
        .unwrap_or_else(|| format!("{speaker} session"));

    let session_live = session.is_some_and(|s| s.execution.state != TerminalState::Exited);
    let session_state = session.map(format_session_state);
    let exit_summary = session.and_then(format_session_exit);
    let (status_label, status_tone) = match session_state.as_ref() {
        Some(state) if state.activity.as_deref() == Some("Waiting for input") => {
            ("Waiting", BadgeTone::Warning)
        }
        Some(state) if state.live => ("Live", BadgeTone::Accent),
        Some(state) if state.activity.as_deref() == Some("Done · Failure") => {
            ("Failed", BadgeTone::Danger)
        }
        Some(state) if state.activity.as_deref() == Some("Done · Success") => {
            ("Completed", BadgeTone::Success)
        }
        Some(_) => ("Exited", BadgeTone::Neutral),
        None => ("Recorded", BadgeTone::Neutral),
    };

    let live_items = chat_transcripts
        .get(session_id)
        .or_else(|| store.and_then(|s| s.chat.get(session_id)))
        .map(|transcript| transcript.items())
        .filter(|items| !items.is_empty());

    let effective_items: Option<&[ChatItem]> = live_items.or(match fetched_transcript {
        Some(Ok(items)) => Some(items),
        _ => None,
    });

    let pending_approval = effective_items.and_then(pending_approval_from_items);
    let last_notice = effective_items.and_then(last_notice_from_items);
    let transcript_entries = effective_items
        .map(|items| build_transcript_entries(items, Some(speaker)))
        .unwrap_or_default();
    let last_bot_message =
        last_bot_message_for_session(session, effective_items, &transcript_entries);

    let transcript = if effective_items.is_some() {
        SessionTranscriptView::Loaded(transcript_entries)
    } else {
        match fetched_transcript {
            Some(Err(err)) => SessionTranscriptView::Failed(err.to_owned()),
            Some(Ok(_)) => SessionTranscriptView::Loaded(Vec::new()),
            None => SessionTranscriptView::Loading,
        }
    };

    let team_key = store.and_then(|s| s.team_ids.key(team.0).map(str::to_owned));
    let mention_handle = (!speaker.trim().is_empty()).then(|| speaker.to_owned());

    SessionDrawerData {
        id_prefix: "room-session-detail",
        panel_selector: "room-session-detail",
        header_selector: "room-session-detail-header",
        body_selector: "room-session-detail-body",
        scroll_id: "room-session-detail-scroll",
        outer_margin_right: false,
        header: SessionDrawerHeader {
            title: resolved_title,
            title_selector: Some("room-session-detail-title"),
            subtitle: Some(format!("Session {session_id}")),
            badges: vec![
                DrawerBadge {
                    label: status_label.to_owned(),
                    tone: status_tone,
                    selector: Some("room-session-detail-status"),
                },
                DrawerBadge {
                    label: speaker.to_owned(),
                    tone: BadgeTone::Neutral,
                    selector: Some("room-session-detail-speaker"),
                },
            ],
        },
        session_id: Some(session_id.to_owned()),
        session_live,
        team_key,
        mention_handle,
        error: None,
        error_code: None,
        exit_summary,
        last_notice,
        pending_approval,
        session_state,
        last_bot_message,
        transcript,
        room_updates: Vec::new(),
        empty_fallback: "No transcript items recorded for this session yet.",
        allow_reply: true,
        deny_message: "Denied from Session Drawer.",
        extra_actions: Vec::new(),
        actions_selector: None,
        on_close,
    }
}

impl Shell {
    /// Starts watching a chat session's live transcript stream if not already exited.
    pub(super) fn watch_session_transcript(&self, session_id: &str, cx: &App) {
        let Some(service) = self.service.as_ref() else {
            return;
        };
        let state = self.store.read(cx).state();
        if let Some(session) = state.agents.iter().find(|s| s.id == session_id)
            && session.run == massorca_protocol::methods::chat::RunType::Chat
        {
            service.watch_chat(session_id);
        }
    }

    /// Approves or denies a pending chat permission request from the Session Drawer (Board or Room).
    pub(super) fn answer_session_approval(
        &mut self,
        params: ChatApprovalAnswerParams,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            if let Err(refusal) = service.agent_chat_answer(params).await {
                this.update(cx, |shell, cx| {
                    shell.model.teams_mut().set_notice(Some(refusal.message()));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Sends guidance or a reply directly to the live session, or to the Conference Room mentioning the assignee.
    pub(super) fn send_session_reply(
        &mut self,
        session_id: Option<String>,
        team_key: Option<String>,
        mention_handle: Option<String>,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let err = if let Some(session) = session_id {
                service
                    .agent_prompt(AgentPromptParams {
                        session,
                        text,
                        force: false,
                        attachments: Vec::new(),
                    })
                    .await
                    .err()
            } else if let Some(team) = team_key {
                let formatted = match mention_handle {
                    Some(name) if !text.trim_start().starts_with('@') => {
                        format!("@{name} {text}")
                    }
                    _ => text,
                };
                service
                    .post_to_team_room(TeamRoomPostParams {
                        team,
                        text: formatted,
                        bot: None,
                        to: None,
                        session: None,
                        agent_token: None,
                        start: None,
                        reply_to: None,
                        ask: None,
                        route: Some(true),
                    })
                    .await
                    .err()
            } else {
                None
            };
            if let Some(refusal) = err {
                this.update(cx, |shell, cx| {
                    shell.model.teams_mut().set_notice(Some(refusal.message()));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::teams::TeamPage;
    use crate::service::fixtures::{agent, team as wire_team};
    use crate::service::{Command, RoomCommand, StoreUpdate, TeamsRead};
    use crate::shell::service_tests::{click, draw, rig};
    use gpui::{Context, TestAppContext};
    use massorca_protocol::methods::agents::{Activity, ActivitySource, ActivityState, Execution};
    use massorca_protocol::methods::chat::{
        Approval, ApprovalDecision, ChatCursor, ChatEvent, ChatSnapshot, ToolUse,
    };
    use massorca_protocol::methods::team_room::TeamRoomPosted;

    fn chat_item(id: &str, seq: u64, body: ChatItemBody) -> ChatItem {
        ChatItem {
            id: id.into(),
            position: seq,
            seq,
            turn: None,
            parent: None,
            at_ms: 100 + seq as i64,
            body,
        }
    }

    #[gpui::test]
    fn shared_drawer_renders_approval_transcript_and_dispatches_live_or_room_replies(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        let record = wire_team("t1", "Platform");
        let mut live_session = agent("s-worker-live", "p1", 10);
        live_session.title = Some("Audit API".into());
        live_session.run = massorca_protocol::methods::chat::RunType::Chat;
        live_session.meta.model = Some("claude-sonnet-4".into());
        live_session.activity = Some(Activity {
            state: ActivityState::Waiting,
            outcome: None,
            source: ActivitySource::Hook,
            at_ms: 10,
            seen_at_ms: None,
        });

        let mut exited_session = agent("s-worker-done", "p1", 5);
        exited_session.title = Some("Exited task".into());
        exited_session.run = massorca_protocol::methods::chat::RunType::Chat;
        exited_session.execution = Execution {
            state: TerminalState::Exited,
            exit: Some(massorca_protocol::methods::terminals::TerminalExit {
                reason: ExitReason::Exited,
                code: Some(1),
                signal: None,
                at_ms: 9,
            }),
        };

        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![record]),
            }))
            .expect("teams");
        rig.updates
            .send(StoreUpdate::AgentsResync(vec![
                live_session,
                exited_session,
            ]))
            .expect("agents");
        rig.updates
            .send(StoreUpdate::Chat {
                session: "s-worker-live".into(),
                event: ChatEvent::Snapshot(Box::new(ChatSnapshot {
                    items: vec![
                        chat_item(
                            "i1",
                            1,
                            ChatItemBody::UserMessage {
                                text: "Check endpoints".into(),
                            },
                        ),
                        chat_item(
                            "i2",
                            2,
                            ChatItemBody::ToolUse(ToolUse {
                                tool_use_id: "tool-1".into(),
                                name: "Read".into(),
                                status: ToolStatus::Completed,
                                input_summary: "src/routes.rs".into(),
                                output_summary: Some("200 OK".into()),
                                truncated: false,
                            }),
                        ),
                        chat_item(
                            "i3",
                            3,
                            ChatItemBody::Approval(Approval {
                                request_id: "req-42".into(),
                                tool: "Bash".into(),
                                input_summary: "cargo test".into(),
                                truncated: false,
                                tool_use_id: None,
                                can_always: true,
                                suggestions: Vec::new(),
                                state: ApprovalState::Pending,
                                scope: None,
                                settled_at_ms: None,
                            }),
                        ),
                    ],
                    cursor: ChatCursor {
                        epoch: "e1".into(),
                        seq: 3,
                    },
                    has_older: false,
                    latest_turn: None,
                    activity: None,
                })),
            })
            .expect("chat");
        cx.run_until_parked();

        struct DrawerProbe {
            shell: WeakEntity<Shell>,
            target_session: String,
            closed: bool,
        }
        impl gpui::Render for DrawerProbe {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let probe = cx.entity().downgrade();
                let target_session = self.target_session.clone();
                let data = self
                    .shell
                    .read_with(cx, |shell, cx| {
                        let store = shell.store.read(cx).state();
                        build_session_drawer_for_target(
                            Some(store),
                            &shell.chat_transcripts,
                            SessionDrawerTarget {
                                team: TeamId(1),
                                session_id: &target_session,
                                speaker: "Javier",
                                title: None,
                                fetched_transcript: Some(Ok(&[])),
                            },
                            Rc::new(move |cx| {
                                let _ = probe.update(cx, |state, cx| {
                                    state.closed = true;
                                    cx.notify();
                                });
                            }),
                        )
                    })
                    .expect("shell alive");
                div()
                    .size_full()
                    .child(session_drawer_panel(data, &self.shell, true, window, cx))
            }
        }

        let shell_weak = rig.shell.downgrade();
        let (probe, probe_cx) = cx.add_window_view(|_, _| DrawerProbe {
            shell: shell_weak,
            target_session: "s-worker-live".into(),
            closed: false,
        });
        draw(probe_cx);

        assert!(probe_cx.debug_bounds("room-session-detail").is_some());
        assert!(
            probe_cx
                .debug_bounds("room-session-detail-approval-prompt")
                .is_some()
        );
        assert!(
            probe_cx
                .debug_bounds("button:room-session-detail-approve")
                .is_some()
        );
        assert!(
            probe_cx
                .debug_bounds("button:room-session-detail-deny")
                .is_some()
        );
        assert!(
            probe_cx
                .debug_bounds("room-session-detail-session-activity")
                .is_some()
        );
        assert!(
            probe_cx
                .debug_bounds("room-session-detail-transcript")
                .is_some()
        );
        assert!(
            probe_cx
                .debug_bounds("room-session-detail-reply-box")
                .is_some()
        );

        // Clicking Deny dispatches ChatCommand::Answer with ApprovalDecision::Deny.
        click(probe_cx, "button:room-session-detail-deny");
        let denied = std::iter::from_fn(|| rig.script.next()).find_map(|cmd| match cmd {
            Command::Chat(crate::service::ChatCommand::Answer { params, reply }) => {
                let decision = params.decision;
                let req = params.request_id;
                drop(reply);
                Some((decision, req))
            }
            _ => None,
        });
        assert_eq!(denied, Some((ApprovalDecision::Deny, "req-42".to_owned())));

        // Sending a reply on a live session prompts the session directly.
        click(probe_cx, "room-session-detail-reply-field");
        probe_cx.simulate_input("Please proceed with tests");
        draw(probe_cx);
        click(probe_cx, "button:room-session-detail-send");
        let prompted = std::iter::from_fn(|| rig.script.next()).find_map(|cmd| match cmd {
            Command::AgentPrompt { params, reply } => {
                drop(reply);
                Some((params.session, params.text))
            }
            _ => None,
        });
        assert_eq!(
            prompted,
            Some((
                "s-worker-live".to_owned(),
                "Please proceed with tests".to_owned()
            ))
        );

        // Switching to an exited session routes replies to the team room with `@Javier`.
        probe.update(probe_cx, |state, cx| {
            state.target_session = "s-worker-done".into();
            cx.notify();
        });
        draw(probe_cx);
        click(probe_cx, "room-session-detail-reply-field");
        probe_cx.simulate_input("Summarize findings");
        draw(probe_cx);
        click(probe_cx, "button:room-session-detail-send");
        let posted = std::iter::from_fn(|| rig.script.next()).find_map(|cmd| match cmd {
            Command::Room(RoomCommand::Post { params, reply }) => {
                let _ = reply.send(Ok(TeamRoomPosted {
                    messages: Vec::new(),
                }));
                Some((params.team, params.text, params.route))
            }
            _ => None,
        });
        assert_eq!(
            posted,
            Some((
                "t1".to_owned(),
                "@Javier Summarize findings".to_owned(),
                Some(true)
            ))
        );

        // Close button invokes the caller's close callback.
        click(probe_cx, "button:room-session-detail-close");
        probe.read_with(probe_cx, |state, _| assert!(state.closed));
        let _ = TeamPage::Conference(TeamId(1));
    }
}
