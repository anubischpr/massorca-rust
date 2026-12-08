//! The rows a chat session's transcript draws, mapped from the items the desktop holds (decision 0101, D3-D6).

use std::collections::HashMap;
use std::rc::Rc;

use gpui::SharedString;
use massorca_protocol::methods::chat as wire;
use massorca_ui::components::diff_view::{DiffModel, FileStatus};
use massorca_ui::components::plan_view::{Plan, PlanStep, StepStatus};
use massorca_ui::components::session_summary_card::{ResultItem, SessionSummary};
use massorca_ui::components::transcript::{
    ApprovalRow, ApprovalState, ChecklistEntryRow, ChecklistRow, NoticeLevel, QuestionOptionRow,
    QuestionRow, QuestionRowState, StepRow, StepState, TranscriptRow, TurnState,
};

use super::session_view::composer_mentions::strip_hidden_prototype_instruction;
use crate::model::chat_cards::{
    CapturedPrototypeArtifact, ExtractedResult, SharedChecklistState,
    extract_session_results_with_prototypes, latest_checklist_in_items,
};
use crate::model::chat_transcript::ChatTranscript;
use crate::model::source_control_diff::parse_patch;
use crate::model::transcript_secret_cards::SecretCard;

/// The rows of a transcript in timeline order, with the session's secret cards placed by their time: each comes before
/// the first item made after it. The session's newest turn is added last when the page does not hold it and it still
/// runs, so a long turn keeps its footer.
#[cfg(test)]
pub(super) fn transcript_rows(
    transcript: &ChatTranscript,
    secrets: &[SecretCard],
) -> Vec<TranscriptRow> {
    transcript_rows_with_cards(transcript, secrets, None, None)
}

/// Maps a transcript into [`TranscriptRow`]s while merging host-side shared checklist edits,
/// locally answered questions, and live Results items.
#[cfg(test)]
pub(super) fn transcript_rows_with_cards(
    transcript: &ChatTranscript,
    secrets: &[SecretCard],
    checklist: Option<&SharedChecklistState>,
    answered_questions: Option<&HashMap<String, String>>,
) -> Vec<TranscriptRow> {
    transcript_rows_with_session_cards(transcript, secrets, checklist, answered_questions, &[])
}

/// Maps a transcript into [`TranscriptRow`]s while merging host-side shared checklist edits,
/// locally answered questions, and captured prototype artifacts in the live Results card.
pub(super) fn transcript_rows_with_session_cards(
    transcript: &ChatTranscript,
    secrets: &[SecretCard],
    checklist: Option<&SharedChecklistState>,
    answered_questions: Option<&HashMap<String, String>>,
    captured_prototypes: &[CapturedPrototypeArtifact],
) -> Vec<TranscriptRow> {
    let mut cards = secrets.iter().peekable();
    let checklist_anchor = latest_checklist_in_items(transcript.items());
    let mut rows: Vec<TranscriptRow> = Vec::new();
    for item in transcript.items() {
        while let Some(card) = cards.next_if(|card| card.at_ms < item.at_ms) {
            rows.push(card.row.clone());
        }
        rows.extend(item_row(item, answered_questions));
        if let Some((anchor_id, parsed)) = checklist_anchor.as_ref()
            && item.id == *anchor_id
        {
            let fallback;
            let state = match checklist {
                Some(host_state) => host_state,
                None => {
                    let mut tmp = SharedChecklistState::default();
                    tmp.sync_from_source(anchor_id, parsed);
                    fallback = tmp;
                    &fallback
                }
            };
            rows.push(checklist_row(anchor_id, state));
        }
    }
    rows.extend(cards.map(|card| card.row.clone()));
    if let Some(turn) = transcript.latest_turn()
        && !transcript.items().iter().any(|item| item.id == turn.id)
    {
        rows.extend(item_row(turn, answered_questions));
    }

    let results = extract_session_results_with_prototypes(transcript.items(), captured_prototypes);
    if !results.is_empty() {
        let summary_row = results_row(results);
        if matches!(rows.last(), Some(TranscriptRow::Turn { .. })) {
            rows.insert(rows.len() - 1, summary_row);
        } else {
            rows.push(summary_row);
        }
    }

    rows
}

fn checklist_row(anchor_id: &str, state: &SharedChecklistState) -> TranscriptRow {
    TranscriptRow::Checklist {
        id: format!("{anchor_id}-checklist").into(),
        checklist: ChecklistRow {
            title: state.title.clone().map(SharedString::from),
            entries: state
                .entries
                .iter()
                .map(|entry| ChecklistEntryRow {
                    id: entry.id.clone().into(),
                    text: entry.text.clone().into(),
                    done: entry.done,
                    note: entry.note.clone().map(SharedString::from),
                    updated_by: entry.updated_by.clone().map(SharedString::from),
                    updated_at: entry.updated_at.clone().map(SharedString::from),
                })
                .collect(),
            unseen_updates: state.unseen_update_count(),
        },
    }
}

fn results_row(results: Vec<ExtractedResult>) -> TranscriptRow {
    let items = results
        .into_iter()
        .map(|entry| match entry {
            ExtractedResult::Url { url, remote } => ResultItem::Url {
                url: url.into(),
                remote,
            },
            ExtractedResult::File { path } => ResultItem::File { path: path.into() },
            ExtractedResult::Artifact { name, kind } => ResultItem::Artifact {
                name: name.into(),
                kind: kind.into(),
            },
        })
        .collect();
    TranscriptRow::Results {
        id: "session-results".into(),
        summary: Rc::new(SessionSummary {
            results: items,
            ..SessionSummary::default()
        }),
    }
}

fn item_row(
    item: &wire::ChatItem,
    answered_questions: Option<&HashMap<String, String>>,
) -> Option<TranscriptRow> {
    let id = SharedString::from(item.id.clone());
    Some(match &item.body {
        wire::ChatItemBody::UserMessage { text } => TranscriptRow::UserMessage {
            id,
            text: strip_hidden_prototype_instruction(text).into(),
        },
        wire::ChatItemBody::AssistantMessage { text, .. } => TranscriptRow::Prose {
            id,
            text: text.clone().into(),
        },
        wire::ChatItemBody::Thinking { text, state } => TranscriptRow::Thinking {
            id,
            text: text.clone().into(),
            streaming: *state == wire::MessageState::Running,
        },
        wire::ChatItemBody::ToolUse(tool) => TranscriptRow::Step {
            id,
            step: StepRow {
                title: tool.name.clone().into(),
                detail: tool.input_summary.clone().into(),
                state: tool_state(tool.status),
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
                state: subagent_state(*status),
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
        wire::ChatItemBody::QuestionCard(question) => {
            let local_summary = answered_questions.and_then(|map| map.get(&question.request_id));
            let state = match question.state {
                wire::QuestionState::Pending if local_summary.is_some() => {
                    QuestionRowState::Answered
                }
                wire::QuestionState::Pending => QuestionRowState::Pending,
                wire::QuestionState::Answered => QuestionRowState::Answered,
                wire::QuestionState::Cancelled | wire::QuestionState::Unknown => {
                    QuestionRowState::Cancelled
                }
            };
            let answer_summary = question
                .answer_summary
                .as_ref()
                .map(|summary| SharedString::from(summary.clone()))
                .or_else(|| local_summary.cloned().map(SharedString::from));
            TranscriptRow::Question {
                id,
                question: QuestionRow {
                    request_id: question.request_id.clone().into(),
                    question: question.question.clone().into(),
                    options: question
                        .options
                        .iter()
                        .map(|opt| QuestionOptionRow {
                            label: opt.label.clone().into(),
                            description: opt.description.clone().map(SharedString::from),
                        })
                        .collect(),
                    multi_select: question.multi_select,
                    allow_free_text: question.allow_free_text,
                    state,
                    answer_summary,
                },
            }
        }
        wire::ChatItemBody::Notice { level, text } => TranscriptRow::Notice {
            id,
            level: notice_level(*level),
            text: text.clone().into(),
        },
        wire::ChatItemBody::Turn(turn) => {
            let usage = turn.usage.as_ref().map(|usage| usage_line(usage).into());
            let state =
                turn_state(turn.state).or(usage.is_some().then_some(TurnState::Completed))?;
            TranscriptRow::Turn { id, state, usage }
        }
        wire::ChatItemBody::Checklist { .. }
        | wire::ChatItemBody::Results { .. }
        | wire::ChatItemBody::Unknown => return None,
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
    fn renders_results_card_before_trailing_turn_when_urls_or_diffs_exist() {
        let transcript = transcript(
            vec![
                item(
                    "d-1",
                    1,
                    wire::ChatItemBody::Diff {
                        path: "src/app.rs".to_owned(),
                        status: wire::DiffStatus::Modified,
                        old_path: None,
                        patch: String::new(),
                        truncated: false,
                    },
                ),
                item(
                    "m-1",
                    2,
                    wire::ChatItemBody::AssistantMessage {
                        text: "Preview at https://preview.example.test/app".to_owned(),
                        state: wire::MessageState::Completed,
                    },
                ),
            ],
            Some(turn("t-1", 3, wire::TurnState::Running)),
        );

        let rows = transcript_rows(&transcript, &[]);
        assert_eq!(ids(&rows), ["d-1", "m-1", "session-results", "t-1"]);
        let TranscriptRow::Results { summary, .. } = &rows[2] else {
            panic!("expected results row");
        };
        assert_eq!(summary.results.len(), 2);
    }

    #[test]
    fn renders_interactive_checklist_and_merges_host_edits() {
        let transcript = transcript(
            vec![item(
                "m-1",
                1,
                wire::ChatItemBody::AssistantMessage {
                    text: "Checklist:\n```orca-checklist\ntitle: Release\n- [ ] Verify lint\n```"
                        .to_owned(),
                    state: wire::MessageState::Completed,
                },
            )],
            None,
        );
        let parsed = crate::model::chat_cards::parse_orca_checklist(
            "```orca-checklist\ntitle: Release\n- [ ] Verify lint\n```",
        )
        .expect("parses");
        let mut host_state = crate::model::chat_cards::SharedChecklistState::default();
        host_state.sync_from_source("m-1", &parsed);
        host_state.toggle("item-1", true);
        host_state.set_note("item-1", "Green".to_owned());

        let rows = transcript_rows_with_cards(&transcript, &[], Some(&host_state), None);
        assert_eq!(ids(&rows), ["m-1", "m-1-checklist"]);
        let TranscriptRow::Checklist { checklist, .. } = &rows[1] else {
            panic!("expected checklist row");
        };
        assert_eq!(checklist.title.as_deref(), Some("Release"));
        assert!(checklist.entries[0].done);
        assert_eq!(checklist.entries[0].note.as_deref(), Some("Green"));
        assert_eq!(checklist.unseen_updates, 2);
    }

    #[test]
    fn renders_question_card_and_reflects_local_answered_summary() {
        let transcript = transcript(
            vec![item(
                "q-item",
                1,
                wire::ChatItemBody::QuestionCard(wire::Question {
                    request_id: "q-1".to_owned(),
                    question: "Pick target".to_owned(),
                    options: vec![wire::QuestionOption {
                        label: "Staging".to_owned(),
                        description: Some("Preview".to_owned()),
                    }],
                    multi_select: false,
                    allow_free_text: true,
                    state: wire::QuestionState::Pending,
                    answer_summary: None,
                    settled_at_ms: None,
                }),
            )],
            None,
        );

        let rows = transcript_rows(&transcript, &[]);
        let TranscriptRow::Question { question, .. } = &rows[0] else {
            panic!("expected question row");
        };
        assert_eq!(question.state, QuestionRowState::Pending);

        let mut answered = HashMap::new();
        answered.insert("q-1".to_owned(), "Staging".to_owned());
        let settled_rows = transcript_rows_with_cards(&transcript, &[], None, Some(&answered));
        let TranscriptRow::Question { question, .. } = &settled_rows[0] else {
            panic!("expected settled question row");
        };
        assert_eq!(question.state, QuestionRowState::Answered);
        assert_eq!(question.answer_summary.as_deref(), Some("Staging"));
    }

    #[test]
    fn strips_hidden_prototype_instructions_from_user_bubbles_and_attaches_captured_artifacts() {
        let transcript = transcript(
            vec![
                item(
                    "u-1",
                    1,
                    wire::ChatItemBody::UserMessage {
                        text: "Build a login prototype\n\n[massorca-prototype-request]\nProduce 2 distinct design directions."
                            .to_owned(),
                    },
                ),
                item(
                    "d-1",
                    2,
                    wire::ChatItemBody::Diff {
                        path: "prototypes/20261208-031619-k3f9q2/A.html".to_owned(),
                        status: wire::DiffStatus::Added,
                        old_path: None,
                        patch: String::new(),
                        truncated: false,
                    },
                ),
            ],
            Some(turn("t-1", 3, wire::TurnState::Running)),
        );
        let captured = vec![CapturedPrototypeArtifact {
            set_id: "20261208-031619-k3f9q2".to_owned(),
            set_title: "Build a login prototype".to_owned(),
            direction: "A".to_owned(),
            version: 1,
            name: Some("Minimal".to_owned()),
            tradeoff: Some("Clean layout".to_owned()),
            workspace_path: "prototypes/20261208-031619-k3f9q2/A.html".to_owned(),
        }];

        let rows = transcript_rows_with_session_cards(&transcript, &[], None, None, &captured);
        assert_eq!(ids(&rows), ["u-1", "d-1", "session-results", "t-1"]);
        let TranscriptRow::UserMessage { text, .. } = &rows[0] else {
            panic!("expected user message row");
        };
        assert_eq!(text.as_ref(), "Build a login prototype");
        let TranscriptRow::Results { summary, .. } = &rows[2] else {
            panic!("expected results row");
        };
        assert_eq!(summary.results.len(), 1);
        assert!(matches!(
            &summary.results[0],
            ResultItem::Artifact { name, kind }
                if name.as_ref() == "prototypes/20261208-031619-k3f9q2/A.html"
                    && kind.as_ref() == "Prototype · Direction A · Minimal (v1) — Clean layout"
        ));
    }
}
