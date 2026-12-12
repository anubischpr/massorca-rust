//! The rows a chat session's transcript draws, mapped from the items the desktop holds (decision 0101, D3-D6).

use std::collections::HashMap;
use std::rc::Rc;

use gpui::SharedString;
use massorca_protocol::methods::chat as wire;
use massorca_ui::components::diff_view::{DiffModel, FileStatus};
use massorca_ui::components::plan_view::{Plan, PlanStep, StepStatus};
use massorca_ui::components::transcript::{
    ApprovalRow, ApprovalState, NoticeLevel, StepRow, StepState, TranscriptReplyRef, TranscriptRow,
    TurnState,
};

use crate::model::chat_transcript::ChatTranscript;
use crate::model::source_control_diff::parse_patch;
use crate::model::transcript_secret_cards::SecretCard;

/// The rows of a transcript in timeline order, with the session's secret cards placed by their time: each comes before
/// the first item made after it. The session's newest turn is added last when the page does not hold it and it still
/// runs, so a long turn keeps its footer.
pub(super) fn transcript_rows(
    transcript: &ChatTranscript,
    secrets: &[SecretCard],
) -> Vec<TranscriptRow> {
    transcript_rows_for_activity(transcript, secrets, true)
}

/// Builds transcript rows taking whether the session is actively working into account so finished or
/// reopened sessions never keep stale step spinners alive.
pub(super) fn transcript_rows_for_activity(
    transcript: &ChatTranscript,
    secrets: &[SecretCard],
    session_working: bool,
) -> Vec<TranscriptRow> {
    let items = transcript.items();
    let mut turn_states: HashMap<&str, wire::TurnState> = HashMap::new();
    for item in items.iter().chain(transcript.latest_turn()) {
        if let wire::ChatItemBody::Turn(turn) = &item.body {
            turn_states.insert(item.id.as_str(), turn.state);
        }
    }
    let latest_turn_ended = transcript.latest_turn().is_some_and(|item| {
        matches!(
            &item.body,
            wire::ChatItemBody::Turn(turn) if turn.state != wire::TurnState::Running
        )
    });
    let mut historical = vec![false; items.len()];
    let mut later_prose_or_turn = false;
    let mut later_turn = false;
    for (index, item) in items.iter().enumerate().rev() {
        let turn_ended = item
            .turn
            .as_deref()
            .and_then(|turn_id| turn_states.get(turn_id))
            .is_some_and(|state| *state != wire::TurnState::Running);
        historical[index] = match &item.body {
            wire::ChatItemBody::Turn(_) => later_turn,
            _ => later_prose_or_turn || turn_ended || latest_turn_ended,
        };
        match &item.body {
            wire::ChatItemBody::AssistantMessage { .. }
            | wire::ChatItemBody::UserMessage { .. } => {
                later_prose_or_turn = true;
            }
            wire::ChatItemBody::Turn(_) => {
                later_prose_or_turn = true;
                later_turn = true;
            }
            _ => {}
        }
    }

    let mut cards = secrets.iter().peekable();
    let mut rows: Vec<TranscriptRow> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        while let Some(card) = cards.next_if(|card| card.at_ms < item.at_ms) {
            rows.push(card.row.clone());
        }
        let settle = !session_working || historical[index];
        rows.extend(item_row(item, settle));
    }
    rows.extend(cards.map(|card| card.row.clone()));
    if let Some(turn) = transcript.latest_turn()
        && !items.iter().any(|item| item.id == turn.id)
    {
        rows.extend(item_row(turn, !session_working));
    }
    rows
}

fn item_row(item: &wire::ChatItem, settle: bool) -> Option<TranscriptRow> {
    let id = SharedString::from(item.id.clone());
    Some(match &item.body {
        wire::ChatItemBody::UserMessage { text, reply_to } => TranscriptRow::UserMessage {
            id,
            text: text.clone().into(),
            reply_to: reply_to.as_ref().map(|reply| TranscriptReplyRef {
                item_id: reply.item_id.clone().into(),
                speaker: reply.speaker.clone().into(),
                preview: reply.preview.clone().into(),
                is_excerpt: reply.is_excerpt,
            }),
        },
        wire::ChatItemBody::AssistantMessage { text, .. } => TranscriptRow::Prose {
            id,
            text: text.clone().into(),
        },
        wire::ChatItemBody::Thinking { text, state } => TranscriptRow::Thinking {
            id,
            text: text.clone().into(),
            streaming: !settle && *state == wire::MessageState::Running,
        },
        wire::ChatItemBody::ToolUse(tool) => TranscriptRow::Step {
            id,
            step: StepRow {
                title: tool.name.clone().into(),
                detail: tool.input_summary.clone().into(),
                state: match tool_state(tool.status) {
                    StepState::Running if settle => StepState::Done,
                    other => other,
                },
                output: tool.output_summary.clone().map(Into::into),
                truncated: tool.truncated,
            },
        },
        wire::ChatItemBody::Subagent {
            description,
            agent_type,
            status,
            ..
        } => TranscriptRow::Step {
            id,
            step: StepRow {
                title: agent_type
                    .clone()
                    .unwrap_or_else(|| "Subagent".to_owned())
                    .into(),
                detail: description.clone().into(),
                state: match subagent_state(*status) {
                    StepState::Running if settle => StepState::Done,
                    other => other,
                },
                output: None,
                truncated: false,
            },
        },
        wire::ChatItemBody::Plan { entries, .. } => TranscriptRow::Plan {
            id,
            plan: Rc::new(Plan {
                steps: entries
                    .iter()
                    .map(|entry| PlanStep::new(entry.text.clone(), plan_status(entry.status)))
                    .collect(),
                document: None,
            }),
        },
        wire::ChatItemBody::Diff {
            path,
            patch,
            truncated,
            ..
        } => TranscriptRow::Diff {
            id,
            diff: Rc::new(DiffModel::new(parse_patch(
                path,
                FileStatus::Modified,
                patch,
            ))),
            truncated: *truncated,
        },
        wire::ChatItemBody::Approval(approval) => TranscriptRow::Approval {
            id,
            approval: ApprovalRow {
                request_id: approval.request_id.clone().into(),
                title: approval_title(&approval.tool).into(),
                input: approval.input_summary.clone().into(),
                truncated: approval.truncated,
                state: approval_state(approval.state),
                can_always: approval.can_always,
                suggestions: suggestion_lines(&approval.suggestions),
            },
        },
        wire::ChatItemBody::Notice { level, text } => TranscriptRow::Notice {
            id,
            level: notice_level(*level),
            text: text.clone().into(),
        },
        wire::ChatItemBody::Turn(turn) => {
            let usage = turn.usage.as_ref().map(|usage| usage_line(usage).into());
            let mut state =
                turn_state(turn.state).or(usage.is_some().then_some(TurnState::Completed))?;
            if settle && state == TurnState::Running {
                state = TurnState::Unverifiable;
            }
            TranscriptRow::Turn { id, state, usage }
        }
        wire::ChatItemBody::Unknown => return None,
    })
}

/// A status this build does not know is drawn as interrupted, so it never reads as done or still running.
fn tool_state(status: wire::ToolStatus) -> StepState {
    match status {
        wire::ToolStatus::Started | wire::ToolStatus::Updated => StepState::Running,
        wire::ToolStatus::Completed => StepState::Done,
        wire::ToolStatus::Failed => StepState::Failed,
        wire::ToolStatus::Interrupted | wire::ToolStatus::Unknown => StepState::Interrupted,
    }
}

/// A status this build does not know is drawn as interrupted, as a tool call's is.
fn subagent_state(status: wire::SubagentStatus) -> StepState {
    match status {
        wire::SubagentStatus::Running => StepState::Running,
        wire::SubagentStatus::Completed => StepState::Done,
        wire::SubagentStatus::Failed => StepState::Failed,
        wire::SubagentStatus::Interrupted | wire::SubagentStatus::Unknown => StepState::Interrupted,
    }
}

/// A status this build does not know is pending, so it is never shown as done.
fn plan_status(status: wire::PlanStatus) -> StepStatus {
    match status {
        wire::PlanStatus::Pending | wire::PlanStatus::Unknown => StepStatus::Pending,
        wire::PlanStatus::InProgress => StepStatus::InProgress,
        wire::PlanStatus::Completed => StepStatus::Done,
    }
}

/// A value this build does not know is drawn as cancelled: it never reads as pending, and never as allowed.
fn approval_state(state: wire::ApprovalState) -> ApprovalState {
    match state {
        wire::ApprovalState::Pending => ApprovalState::Pending,
        wire::ApprovalState::Allowed => ApprovalState::Allowed,
        wire::ApprovalState::Denied => ApprovalState::Denied,
        wire::ApprovalState::Cancelled | wire::ApprovalState::Unknown => ApprovalState::Cancelled,
    }
}

/// A level this build does not know is drawn as a warning, never as plain information.
fn notice_level(level: wire::NoticeLevel) -> NoticeLevel {
    match level {
        wire::NoticeLevel::Info => NoticeLevel::Info,
        wire::NoticeLevel::Warning | wire::NoticeLevel::Unknown => NoticeLevel::Warning,
        wire::NoticeLevel::Error => NoticeLevel::Error,
    }
}

/// The token counts a CLI reported (decision 0173). They are running totals for the conversation, so the line says
/// "so far"; a part that is zero is left out.
fn usage_line(usage: &wire::TokenUsage) -> String {
    let total = if usage.total_tokens > 0 {
        usage.total_tokens
    } else {
        usage.input_tokens.saturating_add(usage.output_tokens)
    };
    let part = |count: u64, of: u64, what: &str| {
        let mut text = format!("{} {what}", compact(count));
        if of > 0 {
            text.push_str(&format!(
                " ({} {})",
                compact(of),
                if what == "in" { "cached" } else { "reasoning" }
            ));
        }
        text
    };
    format!(
        "{} tokens so far · {} · {}",
        compact(total),
        part(usage.input_tokens, usage.cached_input_tokens, "in"),
        part(usage.output_tokens, usage.reasoning_output_tokens, "out"),
    )
}

/// 950, 12.4k, 1.2M: one decimal under ten units, none above.
fn compact(count: u64) -> String {
    let (value, unit) = match count {
        0..1_000 => return count.to_string(),
        1_000..1_000_000 => (count as f64 / 1_000.0, "k"),
        _ => (count as f64 / 1_000_000.0, "M"),
    };
    let text = if value < 10.0 {
        format!("{value:.1}")
    } else {
        format!("{value:.0}")
    };
    format!("{}{unit}", text.trim_end_matches(".0"))
}

/// A completed turn has no footer; the others say how they stand, and an unknown state is unverifiable.
fn turn_state(state: wire::TurnState) -> Option<TurnState> {
    match state {
        wire::TurnState::Running => Some(TurnState::Running),
        wire::TurnState::Completed => None,
        wire::TurnState::Interrupted => Some(TurnState::Interrupted),
        wire::TurnState::Unverifiable | wire::TurnState::Unknown => Some(TurnState::Unverifiable),
    }
}

/// What an Always answer writes, one line per rule and where it is written.
fn suggestion_lines(suggestions: &[wire::ApprovalSuggestion]) -> Vec<SharedString> {
    suggestions
        .iter()
        .flat_map(|suggestion| {
            let place = match suggestion.destination.as_str() {
                "session" => "for this session".to_owned(),
                "localSettings" => "in this project's local settings".to_owned(),
                other => format!("in {other}"),
            };
            suggestion
                .rules
                .iter()
                .map(move |rule| SharedString::from(format!("{rule} {place}")))
        })
        .collect()
}

/// "Run command?" for a shell command, otherwise the tool's own name.
fn approval_title(tool: &str) -> String {
    if tool == "Bash" {
        "Run command?".to_owned()
    } else {
        format!("Allow {tool}?")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use massorca_protocol::methods::chat::{ChatCursor, ChatEvent, ChatItem, ChatSnapshot};
    use massorca_ui::components::secret_request_card::SecretState;
    use massorca_ui::components::transcript::SecretRow;

    fn item(id: &str, position: u64, body: wire::ChatItemBody) -> ChatItem {
        ChatItem {
            id: id.to_owned(),
            position,
            seq: position,
            body,
            ..crate::service::fixtures::base_chat_item()
        }
    }

    fn transcript(items: Vec<ChatItem>, latest_turn: Option<ChatItem>) -> ChatTranscript {
        let mut transcript = ChatTranscript::default();
        transcript.apply(ChatEvent::Snapshot(Box::new(ChatSnapshot {
            cursor: ChatCursor {
                seq: 1,
                ..crate::service::fixtures::base_chat_cursor()
            },
            items,
            latest_turn,
            ..crate::service::fixtures::base_chat_snapshot()
        })));
        transcript
    }

    fn turn(id: &str, position: u64, state: wire::TurnState) -> ChatItem {
        item(
            id,
            position,
            wire::ChatItemBody::Turn(wire::Turn {
                state,
                user_item: None,
                completed_at_ms: None,
                outcome: None,
                usage: None,
            }),
        )
    }

    fn approval(tool: &str, state: wire::ApprovalState) -> wire::Approval {
        wire::Approval {
            request_id: "req-1".to_owned(),
            tool: tool.to_owned(),
            input_summary: "cargo test".to_owned(),
            truncated: false,
            tool_use_id: None,
            can_always: true,
            suggestions: Vec::new(),
            state,
            scope: None,
            settled_at_ms: None,
        }
    }

    fn ids(rows: &[TranscriptRow]) -> Vec<&str> {
        rows.iter().map(|row| row.id().as_str()).collect()
    }

    fn timed(mut item: ChatItem, at_ms: i64) -> ChatItem {
        item.at_ms = at_ms;
        item
    }

    fn secret_card(id: &str, at_ms: i64) -> SecretCard {
        SecretCard {
            at_ms,
            row: TranscriptRow::Secret {
                id: format!("secret-{id}").into(),
                secret: SecretRow {
                    request_id: id.into(),
                    name: "OPENAI_API_KEY".into(),
                    title: "Claude needs a secret".into(),
                    reason: None,
                    scope: "for project alpha".into(),
                    state: SecretState::Pending,
                    storable: true,
                    host: "this PC".into(),
                    focus: None,
                },
            },
        }
    }

    #[test]
    fn a_secret_card_sits_before_the_first_item_made_after_it() {
        let transcript = transcript(
            vec![
                timed(
                    item(
                        "ask",
                        1,
                        wire::ChatItemBody::UserMessage {
                            text: "set it up".to_owned(),
                            reply_to: None,
                        },
                    ),
                    100,
                ),
                timed(
                    item(
                        "answer",
                        2,
                        wire::ChatItemBody::AssistantMessage {
                            text: "Waiting.".to_owned(),
                            state: wire::MessageState::Completed,
                        },
                    ),
                    300,
                ),
            ],
            None,
        );

        let rows = transcript_rows(&transcript, &[secret_card("r1", 200)]);

        assert_eq!(ids(&rows), ["ask", "secret-r1", "answer"]);
    }

    #[test]
    fn a_card_made_after_every_item_follows_them_and_precedes_a_running_footer() {
        let transcript = transcript(
            vec![timed(
                item(
                    "ask",
                    1,
                    wire::ChatItemBody::UserMessage {
                        text: "later".to_owned(),
                        reply_to: None,
                    },
                ),
                100,
            )],
            Some(turn("t1", 2, wire::TurnState::Running)),
        );

        let rows = transcript_rows(&transcript, &[secret_card("r1", 500)]);

        assert_eq!(ids(&rows), ["ask", "secret-r1", "t1"]);
    }

    #[test]
    fn items_map_to_rows_in_timeline_order() {
        let transcript = transcript(
            vec![
                item(
                    "ask",
                    1,
                    wire::ChatItemBody::UserMessage {
                        text: "Fix it.".to_owned(),
                        reply_to: None,
                    },
                ),
                item(
                    "answer",
                    2,
                    wire::ChatItemBody::AssistantMessage {
                        text: "Done.".to_owned(),
                        state: wire::MessageState::Completed,
                    },
                ),
                item("gone", 3, wire::ChatItemBody::Unknown),
            ],
            None,
        );

        let rows = transcript_rows(&transcript, &[]);

        assert_eq!(ids(&rows), ["ask", "answer"]);
        assert!(matches!(rows[0], TranscriptRow::UserMessage { .. }));
        assert!(matches!(rows[1], TranscriptRow::Prose { .. }));
    }

    #[test]
    fn a_completed_turn_has_no_footer_and_a_running_one_has_its_own_row() {
        let completed = transcript(vec![turn("t1", 1, wire::TurnState::Completed)], None);
        assert!(transcript_rows(&completed, &[]).is_empty());

        let running = transcript(vec![turn("t2", 1, wire::TurnState::Running)], None);
        let rows = transcript_rows(&running, &[]);
        assert!(matches!(
            rows.as_slice(),
            [TranscriptRow::Turn {
                state: TurnState::Running,
                ..
            }]
        ));
    }

    #[test]
    fn a_running_turn_outside_the_page_gets_its_footer_after_the_rows() {
        let transcript = transcript(
            vec![item(
                "ask",
                9,
                wire::ChatItemBody::UserMessage {
                    text: "later".to_owned(),
                    reply_to: None,
                },
            )],
            Some(turn("t1", 2, wire::TurnState::Running)),
        );

        let rows = transcript_rows(&transcript, &[]);

        assert_eq!(ids(&rows), ["ask", "t1"]);
    }

    #[test]
    fn a_shell_command_is_asked_as_a_command_and_another_tool_by_name() {
        assert_eq!(approval_title("Bash"), "Run command?");
        assert_eq!(approval_title("WebFetch"), "Allow WebFetch?");
    }

    #[test]
    fn an_unknown_approval_state_is_drawn_as_cancelled_and_never_authorizes() {
        let transcript = transcript(
            vec![item(
                "req",
                1,
                wire::ChatItemBody::Approval(approval("Bash", wire::ApprovalState::Unknown)),
            )],
            None,
        );

        let rows = transcript_rows(&transcript, &[]);

        assert!(matches!(
            &rows[0],
            TranscriptRow::Approval { approval, .. } if approval.state == ApprovalState::Cancelled
        ));
    }

    #[test]
    fn a_pending_approval_keeps_its_request_and_whether_it_can_be_always_allowed() {
        let transcript = transcript(
            vec![item(
                "req",
                1,
                wire::ChatItemBody::Approval(approval("Bash", wire::ApprovalState::Pending)),
            )],
            None,
        );

        let rows = transcript_rows(&transcript, &[]);

        assert!(matches!(
            &rows[0],
            TranscriptRow::Approval { approval, .. }
                if approval.request_id == "req-1"
                    && approval.title == "Run command?"
                    && approval.state == ApprovalState::Pending
                    && approval.can_always
        ));
    }

    #[test]
    fn a_plan_keeps_its_steps_in_order_with_their_states() {
        let transcript = transcript(
            vec![item(
                "plan",
                1,
                wire::ChatItemBody::Plan {
                    entries: vec![
                        wire::PlanEntry {
                            text: "Read".to_owned(),
                            status: wire::PlanStatus::Completed,
                        },
                        wire::PlanEntry {
                            text: "Write".to_owned(),
                            status: wire::PlanStatus::InProgress,
                        },
                    ],
                    document: None,
                },
            )],
            None,
        );

        let rows = transcript_rows(&transcript, &[]);

        let TranscriptRow::Plan { plan, .. } = &rows[0] else {
            panic!("expected a plan row, found {rows:?}");
        };
        let states: Vec<StepStatus> = plan.steps.iter().map(|step| step.status).collect();
        assert_eq!(states, [StepStatus::Done, StepStatus::InProgress]);
    }

    #[test]
    fn a_subagent_is_named_by_its_agent_type_and_carries_its_task() {
        let transcript = transcript(
            vec![item(
                "sub",
                1,
                wire::ChatItemBody::Subagent {
                    tool_use_id: "tu-1".to_owned(),
                    description: "Check the parser".to_owned(),
                    agent_type: Some("Explore".to_owned()),
                    status: wire::SubagentStatus::Running,
                },
            )],
            None,
        );

        let rows = transcript_rows(&transcript, &[]);

        assert!(matches!(
            &rows[0],
            TranscriptRow::Step { step, .. }
                if step.title == "Explore"
                    && step.detail == "Check the parser"
                    && step.state == StepState::Running
        ));
    }

    #[test]
    fn a_status_this_build_does_not_know_is_drawn_as_interrupted_never_as_done() {
        let transcript = transcript(
            vec![
                item(
                    "tool",
                    1,
                    wire::ChatItemBody::ToolUse(wire::ToolUse {
                        status: wire::ToolStatus::Unknown,
                        ..crate::service::fixtures::base_tool_use()
                    }),
                ),
                item(
                    "sub",
                    2,
                    wire::ChatItemBody::Subagent {
                        tool_use_id: "tu-2".to_owned(),
                        description: "Check the parser".to_owned(),
                        agent_type: None,
                        status: wire::SubagentStatus::Unknown,
                    },
                ),
            ],
            None,
        );

        let rows = transcript_rows(&transcript, &[]);

        assert!(matches!(
            &rows[..],
            [
                TranscriptRow::Step { step: tool, .. },
                TranscriptRow::Step { step: subagent, .. },
            ] if tool.state == StepState::Interrupted && subagent.state == StepState::Interrupted
        ));
    }

    #[test]
    fn an_unknown_plan_status_is_drawn_as_pending() {
        let transcript = transcript(
            vec![item(
                "plan",
                1,
                wire::ChatItemBody::Plan {
                    entries: vec![wire::PlanEntry {
                        text: "Read".to_owned(),
                        status: wire::PlanStatus::Unknown,
                    }],
                    document: None,
                },
            )],
            None,
        );

        let rows = transcript_rows(&transcript, &[]);

        let TranscriptRow::Plan { plan, .. } = &rows[0] else {
            panic!("expected a plan row, found {rows:?}");
        };
        assert_eq!(plan.steps[0].status, StepStatus::Pending);
    }

    #[test]
    fn an_unknown_notice_level_is_drawn_as_a_warning() {
        let transcript = transcript(
            vec![item(
                "note",
                1,
                wire::ChatItemBody::Notice {
                    level: wire::NoticeLevel::Unknown,
                    text: "The CLI retried.".to_owned(),
                },
            )],
            None,
        );

        let rows = transcript_rows(&transcript, &[]);

        assert!(matches!(
            &rows[0],
            TranscriptRow::Notice { level, .. } if *level == NoticeLevel::Warning
        ));
    }

    fn with_usage(mut item: ChatItem, usage: wire::TokenUsage) -> ChatItem {
        if let wire::ChatItemBody::Turn(turn) = &mut item.body {
            turn.usage = Some(usage);
        }
        item
    }

    #[test]
    fn a_turn_with_token_counts_shows_them_in_its_footer_even_when_completed() {
        let usage = wire::TokenUsage {
            input_tokens: 16_940,
            cached_input_tokens: 12_000,
            output_tokens: 1_260,
            reasoning_output_tokens: 0,
            total_tokens: 18_200,
        };
        let completed = transcript(
            vec![with_usage(turn("t1", 1, wire::TurnState::Completed), usage)],
            None,
        );
        let rows = transcript_rows(&completed, &[]);
        let [
            TranscriptRow::Turn {
                state, usage: line, ..
            },
        ] = rows.as_slice()
        else {
            panic!("expected one turn row, found {rows:?}");
        };
        assert_eq!(*state, TurnState::Completed);
        assert_eq!(
            line.as_deref(),
            Some("18k tokens so far · 17k in (12k cached) · 1.3k out")
        );

        let running = transcript(
            vec![with_usage(
                turn("t2", 1, wire::TurnState::Running),
                wire::TokenUsage {
                    input_tokens: 900,
                    output_tokens: 40,
                    reasoning_output_tokens: 12,
                    ..wire::TokenUsage::default()
                },
            )],
            None,
        );
        let rows = transcript_rows(&running, &[]);
        let [
            TranscriptRow::Turn {
                state, usage: line, ..
            },
        ] = rows.as_slice()
        else {
            panic!("expected one turn row, found {rows:?}");
        };
        assert_eq!(*state, TurnState::Running);
        assert_eq!(
            line.as_deref(),
            Some("940 tokens so far · 900 in · 40 out (12 reasoning)"),
            "no total reported: in plus out"
        );
    }

    #[test]
    fn an_unknown_turn_state_keeps_a_footer_that_says_it_is_unverifiable() {
        let transcript = transcript(vec![turn("t3", 1, wire::TurnState::Unknown)], None);

        let rows = transcript_rows(&transcript, &[]);

        assert!(matches!(
            rows.as_slice(),
            [TranscriptRow::Turn {
                state: TurnState::Unverifiable,
                ..
            }]
        ));
    }

    #[test]
    fn an_unknown_message_state_is_read_as_completed_so_its_thinking_is_not_streaming() {
        let transcript = transcript(
            vec![item(
                "thought",
                1,
                wire::ChatItemBody::Thinking {
                    text: "Weighing the options".to_owned(),
                    state: wire::MessageState::Unknown,
                },
            )],
            None,
        );

        let rows = transcript_rows(&transcript, &[]);

        assert!(matches!(
            &rows[0],
            TranscriptRow::Thinking {
                streaming: false,
                ..
            }
        ));
    }

    #[test]
    fn an_approval_lists_each_rule_an_always_answer_writes_with_where() {
        let mut offered = approval("Bash", wire::ApprovalState::Pending);
        offered.suggestions = vec![
            wire::ApprovalSuggestion {
                rules: vec!["Bash(touch probe.txt)".to_owned()],
                destination: "session".to_owned(),
                ..crate::service::fixtures::base_approval_suggestion()
            },
            wire::ApprovalSuggestion {
                rules: vec!["Read".to_owned(), "Edit".to_owned()],
                ..crate::service::fixtures::base_approval_suggestion()
            },
        ];
        let transcript = transcript(
            vec![item("ask", 1, wire::ChatItemBody::Approval(offered))],
            None,
        );

        let rows = transcript_rows(&transcript, &[]);

        let TranscriptRow::Approval { approval, .. } = &rows[0] else {
            panic!("an approval row");
        };
        let lines: Vec<&str> = approval
            .suggestions
            .iter()
            .map(|line| line.as_ref())
            .collect();
        assert_eq!(
            lines,
            [
                "Bash(touch probe.txt) for this session",
                "Read in this project's local settings",
                "Edit in this project's local settings",
            ]
        );
    }

    #[test]
    fn user_message_preserves_referential_reply_to_metadata() {
        let transcript = transcript(
            vec![
                item(
                    "u1",
                    1,
                    wire::ChatItemBody::UserMessage {
                        text: "Check that detail".to_owned(),
                        reply_to: Some(wire::ChatReplyRef {
                            item_id: "a0".to_owned(),
                            speaker: "Claude Code".to_owned(),
                            preview: "Original paragraph".to_owned(),
                            is_excerpt: false,
                        }),
                    },
                ),
                item(
                    "u2",
                    2,
                    wire::ChatItemBody::UserMessage {
                        text: "Why this specific line?".to_owned(),
                        reply_to: Some(wire::ChatReplyRef {
                            item_id: "a1".to_owned(),
                            speaker: "Claude Code".to_owned(),
                            preview: "selected excerpt".to_owned(),
                            is_excerpt: true,
                        }),
                    },
                ),
            ],
            None,
        );

        let rows = transcript_rows(&transcript, &[]);
        assert!(matches!(
            &rows[0],
            TranscriptRow::UserMessage {
                id,
                text,
                reply_to: Some(reply),
            } if id == "u1"
                && text == "Check that detail"
                && reply.item_id == "a0"
                && reply.speaker == "Claude Code"
                && reply.preview == "Original paragraph"
                && !reply.is_excerpt
        ));
        assert!(matches!(
            &rows[1],
            TranscriptRow::UserMessage {
                id,
                text,
                reply_to: Some(reply),
            } if id == "u2"
                && text == "Why this specific line?"
                && reply.item_id == "a1"
                && reply.preview == "selected excerpt"
                && reply.is_excerpt
        ));
    }

    #[test]
    fn inactive_session_never_shows_running_or_streaming_steps() {
        let transcript = transcript(
            vec![
                item(
                    "think",
                    1,
                    wire::ChatItemBody::Thinking {
                        text: "Checking".to_owned(),
                        state: wire::MessageState::Running,
                    },
                ),
                item(
                    "ps",
                    2,
                    wire::ChatItemBody::ToolUse(wire::ToolUse {
                        name: "PowerShell".to_owned(),
                        status: wire::ToolStatus::Updated,
                        ..crate::service::fixtures::base_tool_use()
                    }),
                ),
                item(
                    "sub",
                    3,
                    wire::ChatItemBody::Subagent {
                        tool_use_id: "tu-sub".to_owned(),
                        description: "Explore".to_owned(),
                        agent_type: Some("Explore".to_owned()),
                        status: wire::SubagentStatus::Running,
                    },
                ),
            ],
            Some(turn("t1", 4, wire::TurnState::Running)),
        );

        let rows = transcript_rows_for_activity(&transcript, &[], false);
        assert!(matches!(
            &rows[0],
            TranscriptRow::Thinking {
                streaming: false,
                ..
            }
        ));
        assert!(matches!(
            &rows[1],
            TranscriptRow::Step { step, .. } if step.state == StepState::Done
        ));
        assert!(matches!(
            &rows[2],
            TranscriptRow::Step { step, .. } if step.state == StepState::Done
        ));
        assert!(matches!(
            &rows[3],
            TranscriptRow::Turn {
                state: TurnState::Unverifiable,
                ..
            }
        ));
    }

    #[test]
    fn historical_steps_before_later_prose_or_turns_stop_spinning_even_when_working() {
        let mut old_ps = item(
            "ps-old",
            3,
            wire::ChatItemBody::ToolUse(wire::ToolUse {
                name: "PowerShell".to_owned(),
                status: wire::ToolStatus::Started,
                ..crate::service::fixtures::base_tool_use()
            }),
        );
        old_ps.turn = Some("t1".to_owned());

        let mut live_ps = item(
            "ps-live",
            8,
            wire::ChatItemBody::ToolUse(wire::ToolUse {
                name: "PowerShell".to_owned(),
                status: wire::ToolStatus::Started,
                ..crate::service::fixtures::base_tool_use()
            }),
        );
        live_ps.turn = Some("t2".to_owned());

        let transcript = transcript(
            vec![
                turn("t1", 1, wire::TurnState::Completed),
                item(
                    "think-old",
                    2,
                    wire::ChatItemBody::Thinking {
                        text: "Old thought".to_owned(),
                        state: wire::MessageState::Running,
                    },
                ),
                old_ps,
                item(
                    "prose-old",
                    4,
                    wire::ChatItemBody::AssistantMessage {
                        text: "Done with first turn.".to_owned(),
                        state: wire::MessageState::Completed,
                    },
                ),
                turn("t2", 5, wire::TurnState::Running),
                item(
                    "ask-2",
                    6,
                    wire::ChatItemBody::UserMessage {
                        text: "Now run again".to_owned(),
                        reply_to: None,
                    },
                ),
                item(
                    "think-live",
                    7,
                    wire::ChatItemBody::Thinking {
                        text: "Live thought".to_owned(),
                        state: wire::MessageState::Running,
                    },
                ),
                live_ps,
            ],
            Some(turn("t2", 5, wire::TurnState::Running)),
        );

        let rows = transcript_rows_for_activity(&transcript, &[], true);
        assert_eq!(
            ids(&rows),
            [
                "think-old",
                "ps-old",
                "prose-old",
                "t2",
                "ask-2",
                "think-live",
                "ps-live"
            ]
        );
        assert!(matches!(
            &rows[0],
            TranscriptRow::Thinking {
                streaming: false,
                ..
            }
        ));
        assert!(matches!(
            &rows[1],
            TranscriptRow::Step { step, .. } if step.state == StepState::Done
        ));
        assert!(matches!(
            &rows[5],
            TranscriptRow::Thinking {
                streaming: true,
                ..
            }
        ));
        assert!(matches!(
            &rows[6],
            TranscriptRow::Step { step, .. } if step.state == StepState::Running
        ));
    }
}
