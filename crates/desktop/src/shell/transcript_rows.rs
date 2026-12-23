//! The rows a chat session's transcript draws, mapped from the items the desktop holds (decision 0101, D3-D6).

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, STANDARD_NO_PAD};
use gpui::SharedString;
use massorca_protocol::methods::chat as wire;
use massorca_ui::components::composer::ElementPreview;
use massorca_ui::components::diff_view::{DiffModel, FileStatus};
use massorca_ui::components::plan_view::{Plan, PlanStep, StepStatus};
use massorca_ui::components::task_list::TaskListData;
use massorca_ui::components::transcript::{
    ApprovalRow, ApprovalState, NoticeLevel, QuestionOption, QuestionRow, QuestionState, StepRow,
    StepState, TranscriptAnnotationComment, TranscriptAttachment, TranscriptReplyRef,
    TranscriptRow, TurnState,
};

use super::session_summary::{TaskListToolKind, normalize_task_list_tool};
use crate::model::agent_sessions::parse_massorca_checklist_body;
use crate::model::chat_transcript::ChatTranscript;
use crate::model::source_control_diff::parse_patch;
use crate::model::transcript_secret_cards::SecretCard;

/// The rows of a transcript in timeline order, with the session's secret cards placed by their time: each comes before
/// the first item made after it. The session's newest turn is added last when the page does not hold it and it still
/// runs, so a long turn keeps its footer.
#[cfg(test)]
fn transcript_rows(transcript: &ChatTranscript, secrets: &[SecretCard]) -> Vec<TranscriptRow> {
    transcript_rows_for_activity(transcript, secrets, true)
}

/// Builds transcript rows taking whether the session is actively working into account so finished or
/// reopened sessions never keep stale step spinners alive.
pub(super) fn transcript_rows_for_activity(
    transcript: &ChatTranscript,
    secrets: &[SecretCard],
    session_working: bool,
) -> Vec<TranscriptRow> {
    transcript_rows_inner(transcript, secrets, session_working, None, None)
}

/// Session-scoped in-flight and optimistically accepted `massorca-question` states.
#[derive(Clone, Copy)]
pub(super) struct QuestionTracking<'a> {
    pub(super) session_id: &'a str,
    pub(super) sending: &'a BTreeSet<(String, String)>,
    pub(super) answered: &'a HashMap<(String, String), String>,
}

/// Builds transcript rows with session-scoped `massorca-question` submission state.
pub(super) fn transcript_rows_with_question_state(
    transcript: &ChatTranscript,
    secrets: &[SecretCard],
    session_working: bool,
    tracking: QuestionTracking<'_>,
) -> Vec<TranscriptRow> {
    transcript_rows_inner(transcript, secrets, session_working, Some(tracking), None)
}

/// Builds transcript rows with session-scoped `massorca-question` state and the session's own
/// workspace path so child worktree reads are distinguished from main-workspace reads.
pub(super) fn transcript_rows_for_session(
    transcript: &ChatTranscript,
    secrets: &[SecretCard],
    session_working: bool,
    tracking: QuestionTracking<'_>,
    workspace_path: Option<&str>,
) -> Vec<TranscriptRow> {
    transcript_rows_inner(
        transcript,
        secrets,
        session_working,
        Some(tracking),
        workspace_path,
    )
}

#[derive(Default)]
struct TaskListHistory {
    checklist: Option<Rc<TaskListData>>,
    todowrite: Option<Rc<TaskListData>>,
    update_plan: Option<Rc<TaskListData>>,
}

fn transcript_rows_inner(
    transcript: &ChatTranscript,
    secrets: &[SecretCard],
    session_working: bool,
    tracking: Option<QuestionTracking<'_>>,
    workspace_path: Option<&str>,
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
    #[derive(Clone)]
    struct NextUserAnswer {
        user_index: usize,
        summary: String,
        has_reply_to: bool,
        has_annotations: bool,
    }

    let mut historical = vec![false; items.len()];
    let mut next_user_answer: Vec<Option<NextUserAnswer>> = vec![None; items.len()];
    let mut later_prose_or_turn = false;
    let mut later_turn = false;
    let mut latest_user: Option<(usize, &str, bool, bool)> = None;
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
        if let Some((user_index, answer, has_reply_to, has_annotations)) = latest_user {
            next_user_answer[index] = Some(NextUserAnswer {
                user_index,
                summary: summarize_answer(answer),
                has_reply_to,
                has_annotations,
            });
        }
        match &item.body {
            wire::ChatItemBody::AssistantMessage { .. } => {
                later_prose_or_turn = true;
            }
            wire::ChatItemBody::UserMessage {
                text,
                reply_to,
                annotations,
            } => {
                later_prose_or_turn = true;
                if !is_legacy_internal_user_message(&item.body) {
                    latest_user = Some((
                        index,
                        text.as_str(),
                        reply_to.is_some(),
                        !annotations.is_empty(),
                    ));
                }
            }
            wire::ChatItemBody::Turn(_) => {
                later_prose_or_turn = true;
                later_turn = true;
            }
            _ => {}
        }
    }

    let mut cards = secrets.iter().peekable();
    let mut consumed_user_answers = vec![false; items.len()];
    let mut task_history = TaskListHistory::default();
    let mut rows: Vec<TranscriptRow> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        while let Some(card) = cards.next_if(|card| card.at_ms < item.at_ms) {
            rows.push(card.row.clone());
        }
        let settle = !session_working || historical[index];
        if let wire::ChatItemBody::AssistantMessage { text, .. } = &item.body {
            let answer = next_user_answer[index].as_ref();
            let (assistant_rows, has_question) = assistant_message_rows(
                &item.id,
                text,
                settle,
                answer.map(|next| next.summary.as_str()),
                tracking,
                &mut task_history,
            );
            if has_question
                && let Some(answer) = answer
                && !answer.has_reply_to
                && !answer.has_annotations
            {
                consumed_user_answers[answer.user_index] = true;
            }
            // What the agent says between two stretches of work stays in view: it is how a long turn reports that a
            // block is done. Only the reasoning itself (`Thinking` items) and the work steps fold away.
            rows.extend(assistant_rows);
        } else if let wire::ChatItemBody::ToolUse(tool) = &item.body
            && item.parent.is_none()
            && tool.status != wire::ToolStatus::Failed
            && let Some((kind, parsed)) = normalize_task_list_tool(&tool.name, &tool.input_summary)
        {
            let list = Rc::new(parsed);
            let slot = match kind {
                TaskListToolKind::TodoWrite => &mut task_history.todowrite,
                TaskListToolKind::UpdatePlan => &mut task_history.update_plan,
            };
            let previous = slot.replace(list.clone());
            rows.push(TranscriptRow::TaskList {
                id: SharedString::from(item.id.clone()),
                list,
                previous,
            });
        } else if is_legacy_internal_user_message(&item.body) {
            // Suppress legacy persisted internal notifications from older sessions.
        } else if matches!(
            &item.body,
            wire::ChatItemBody::UserMessage { annotations, .. } if annotations.is_empty()
        ) && consumed_user_answers[index]
        {
            // Already surfaced inside the preceding settled `massorca-question` card.
        } else {
            rows.extend(item_row(item, settle, workspace_path));
        }
    }
    rows.extend(cards.map(|card| card.row.clone()));
    if let Some(turn) = transcript.latest_turn()
        && !items.iter().any(|item| item.id == turn.id)
    {
        rows.extend(item_row(turn, !session_working, workspace_path));
    }
    rows
}

fn is_legacy_internal_user_message(body: &wire::ChatItemBody) -> bool {
    matches!(
        body,
        wire::ChatItemBody::UserMessage {
            text,
            reply_to: None,
            annotations,
        } if annotations.is_empty()
            && (text.starts_with("MassOrca: child session ")
                || text.starts_with("[Swarm ")
                || text.starts_with("[Teamwork ")
                || text.starts_with("[MassOrca "))
    )
}

pub(super) fn summarize_answer(raw: &str) -> String {
    let trimmed = raw.trim();
    let compact: String = trimmed
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let mut chars = compact.chars();
    let preview: String = chars.by_ref().take(160).collect();
    if chars.next().is_some() {
        format!("{preview}…")
    } else {
        preview
    }
}

fn assistant_message_rows(
    item_id: &str,
    text: &str,
    settle: bool,
    answered_with: Option<&str>,
    tracking: Option<QuestionTracking<'_>>,
    task_history: &mut TaskListHistory,
) -> (Vec<TranscriptRow>, bool) {
    let segments = split_assistant_segments(text, settle);
    let has_question = segments
        .iter()
        .any(|seg| matches!(seg, MessageSegment::Question(_)));
    let has_structured = has_question
        || segments
            .iter()
            .any(|seg| matches!(seg, MessageSegment::Checklist(_)));
    if !has_structured {
        return (
            vec![TranscriptRow::Prose {
                id: SharedString::from(item_id.to_owned()),
                text: SharedString::from(text.to_owned()),
            }],
            false,
        );
    }

    let mut rows = Vec::with_capacity(segments.len());
    let mut prose_ix = 0usize;
    let mut question_ix = 0usize;
    let mut checklist_ix = 0usize;
    for segment in segments {
        match segment {
            MessageSegment::Prose(prose) => {
                if prose.trim().is_empty() {
                    continue;
                }
                let id = if prose_ix == 0 {
                    item_id.to_owned()
                } else {
                    format!("{item_id}-p-{prose_ix}")
                };
                prose_ix += 1;
                rows.push(TranscriptRow::Prose {
                    id: id.into(),
                    text: prose.into(),
                });
            }
            MessageSegment::Question(parsed) => {
                // Always include `-q-{ix}` so the card's GPUI state key and in-flight sending key
                // never jump if trailing prose streams in after the closing fence.
                let q_id = format!("{item_id}-q-{question_ix}");
                question_ix += 1;
                let tracking_key = tracking.map(|t| (t.session_id.to_owned(), q_id.clone()));
                let optimistic_answer = tracking
                    .zip(tracking_key.as_ref())
                    .and_then(|(t, key)| t.answered.get(key).map(String::as_str));
                let is_sending = tracking
                    .zip(tracking_key.as_ref())
                    .is_some_and(|(t, key)| t.sending.contains(key));
                let settled_summary = answered_with.or(optimistic_answer);
                let state = if settled_summary.is_some() {
                    QuestionState::Answered
                } else if is_sending {
                    QuestionState::Sending
                } else {
                    QuestionState::Pending
                };
                rows.push(TranscriptRow::Question {
                    id: q_id.clone().into(),
                    question: QuestionRow {
                        question_id: q_id.into(),
                        prompt: parsed.prompt.into(),
                        context: parsed.context.map(Into::into),
                        multi: parsed.multi,
                        options: parsed.options,
                        state,
                        answer_summary: settled_summary
                            .filter(|summary| !summary.is_empty())
                            .map(|summary| SharedString::from(summary.to_owned())),
                    },
                });
            }
            MessageSegment::Checklist(parsed) => {
                let tl_id = format!("{item_id}-tl-{checklist_ix}");
                checklist_ix += 1;
                let list = Rc::new(parsed);
                let previous = task_history.checklist.replace(list.clone());
                rows.push(TranscriptRow::TaskList {
                    id: tl_id.into(),
                    list,
                    previous,
                });
            }
        }
    }
    (rows, has_question)
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedQuestion {
    prompt: String,
    context: Option<String>,
    multi: bool,
    options: Vec<QuestionOption>,
}

#[derive(Debug, PartialEq, Eq)]
enum MessageSegment {
    Prose(String),
    Question(ParsedQuestion),
    Checklist(TaskListData),
}

#[derive(Clone, Copy)]
enum FencedBlockKind {
    Question,
    Checklist,
}

fn split_assistant_segments(markdown: &str, allow_unclosed: bool) -> Vec<MessageSegment> {
    let mut segments: Vec<MessageSegment> = Vec::new();
    let mut prose_lines: Vec<&str> = Vec::new();
    let mut block_raw_lines: Vec<&str> = Vec::new();
    let mut block_body_lines: Vec<&str> = Vec::new();
    let mut open_block: Option<(FencedBlockKind, usize)> = None;
    let mut outer_fence: Option<(u8, usize)> = None;

    let flush_prose = |prose_lines: &mut Vec<&str>, segments: &mut Vec<MessageSegment>| {
        if prose_lines.is_empty() {
            return;
        }
        let joined = prose_lines.join("\n");
        prose_lines.clear();
        let trimmed = joined.trim_matches(['\r', '\n']);
        if !trimmed.trim().is_empty() {
            segments.push(MessageSegment::Prose(trimmed.to_owned()));
        }
    };

    let parse_block = |kind: FencedBlockKind, body: &str| match kind {
        FencedBlockKind::Question => {
            parse_massorca_question_block(body).map(MessageSegment::Question)
        }
        FencedBlockKind::Checklist => {
            parse_massorca_checklist_body(body).map(MessageSegment::Checklist)
        }
    };

    for raw_line in markdown.lines() {
        let trimmed = raw_line.trim();
        if let Some((kind, fence_len)) = open_block {
            let closing_ticks = trimmed.bytes().take_while(|&b| b == b'`').count();
            if closing_ticks >= fence_len && trimmed[closing_ticks..].trim().is_empty() {
                let body = block_body_lines.join("\n");
                if let Some(parsed) = parse_block(kind, &body) {
                    flush_prose(&mut prose_lines, &mut segments);
                    segments.push(parsed);
                } else {
                    prose_lines.extend(block_raw_lines.iter().copied());
                    prose_lines.push(raw_line);
                }
                block_raw_lines.clear();
                block_body_lines.clear();
                open_block = None;
            } else {
                block_raw_lines.push(raw_line);
                block_body_lines.push(raw_line);
            }
            continue;
        }

        if let Some((fence_char, fence_len)) = outer_fence {
            let closing = trimmed.bytes().take_while(|&b| b == fence_char).count();
            if closing >= fence_len && trimmed[closing..].trim().is_empty() {
                outer_fence = None;
            }
            prose_lines.push(raw_line);
            continue;
        }

        let ticks = trimmed.bytes().take_while(|&b| b == b'`').count();
        if ticks >= 3 {
            let info = trimmed[ticks..].trim();
            let first_token = info.split_whitespace().next().unwrap_or_default();
            let block_kind = if first_token.eq_ignore_ascii_case("massorca-question") {
                Some(FencedBlockKind::Question)
            } else if first_token.eq_ignore_ascii_case("massorca-checklist") {
                Some(FencedBlockKind::Checklist)
            } else {
                None
            };
            if let Some(kind) = block_kind {
                open_block = Some((kind, ticks));
                block_raw_lines.clear();
                block_body_lines.clear();
                block_raw_lines.push(raw_line);
                continue;
            }
            // Regular fenced code block in prose: ignore any embedded examples inside it.
            if !info.contains('`') {
                outer_fence = Some((b'`', ticks));
            }
            prose_lines.push(raw_line);
            continue;
        }

        let tildes = trimmed.bytes().take_while(|&b| b == b'~').count();
        if tildes >= 3 {
            outer_fence = Some((b'~', tildes));
            prose_lines.push(raw_line);
            continue;
        }

        prose_lines.push(raw_line);
    }

    if let Some((kind, _)) = open_block {
        let body = block_body_lines.join("\n");
        if allow_unclosed && let Some(parsed) = parse_block(kind, &body) {
            flush_prose(&mut prose_lines, &mut segments);
            segments.push(parsed);
        } else {
            prose_lines.extend(block_raw_lines.iter().copied());
        }
    }
    flush_prose(&mut prose_lines, &mut segments);
    segments
}

fn parse_massorca_question_block(body: &str) -> Option<ParsedQuestion> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{')
        && let Some(parsed) = parse_question_json(trimmed)
    {
        return Some(parsed);
    }
    parse_question_lines(trimmed)
}

fn parse_question_json(raw: &str) -> Option<ParsedQuestion> {
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    let obj = value.as_object()?;
    let prompt = obj
        .get("question")
        .or_else(|| obj.get("pregunta"))
        .or_else(|| obj.get("prompt"))
        .or_else(|| obj.get("title"))
        .and_then(serde_json::Value::as_str)?
        .trim()
        .to_owned();
    if prompt.is_empty() {
        return None;
    }
    let context = obj
        .get("context")
        .or_else(|| obj.get("contexto"))
        .or_else(|| obj.get("rationale"))
        .or_else(|| obj.get("why"))
        .or_else(|| obj.get("description"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let multi = obj
        .get("multi")
        .or_else(|| obj.get("multiple"))
        .or_else(|| obj.get("multi_select"))
        .or_else(|| obj.get("is_multi_select"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let recommended_hint = obj
        .get("recommended")
        .or_else(|| obj.get("recomendado"))
        .or_else(|| obj.get("recomendada"))
        .and_then(|v| {
            v.as_str()
                .map(str::to_owned)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        });

    let mut options = Vec::new();
    if let Some(arr) = obj
        .get("options")
        .or_else(|| obj.get("opciones"))
        .and_then(serde_json::Value::as_array)
    {
        for entry in arr {
            if let Some(s) = entry.as_str() {
                if let Some(opt) = parse_option_text(s) {
                    options.push(opt);
                }
            } else if let Some(item) = entry.as_object() {
                let raw_label = item
                    .get("label")
                    .or_else(|| item.get("text"))
                    .or_else(|| item.get("title"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let unemph = strip_markdown_emphasis(raw_label.trim());
                let (clean_label, marker_rec) = strip_recommended_marker(unemph);
                let label = strip_markdown_emphasis(clean_label.trim())
                    .trim()
                    .to_owned();
                if label.is_empty() {
                    continue;
                }
                let description = item
                    .get("description")
                    .or_else(|| item.get("detail"))
                    .or_else(|| item.get("rationale"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(Into::into);
                let recommended = item
                    .get("recommended")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false)
                    || marker_rec;
                options.push(QuestionOption {
                    label: label.into(),
                    description,
                    recommended,
                });
            }
        }
    }
    apply_recommended_hint(&mut options, recommended_hint.as_deref());
    Some(ParsedQuestion {
        prompt,
        context,
        multi,
        options,
    })
}

fn parse_question_lines(body: &str) -> Option<ParsedQuestion> {
    let mut prompt = String::new();
    let mut context_lines: Vec<String> = Vec::new();
    let mut multi = false;
    let mut recommended_hint: Option<String> = None;
    let mut options: Vec<QuestionOption> = Vec::new();

    for raw_line in body.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let indented = raw_line.starts_with("  ") || raw_line.starts_with('\t');

        if let Some(option_text) = strip_list_marker(trimmed) {
            let candidate = if let Some(("label", val)) = split_option_subkey(option_text) {
                unquote(val.trim())
            } else {
                option_text
            };
            if let Some(option) = parse_option_text(candidate) {
                options.push(option);
            }
            continue;
        }

        // Indented YAML sub-fields under an existing option (`description:`, `recommended: true`)
        // take precedence over top-level block keys so option-level `recommended: true` never
        // clobbers block-level `recommended_hint`.
        if indented && let Some(last) = options.last_mut() {
            if let Some((subkey, value)) = split_option_subkey(trimmed) {
                let val = unquote(value.trim());
                match subkey {
                    "description" => {
                        if !val.is_empty() {
                            match &mut last.description {
                                Some(existing) => {
                                    *existing = SharedString::from(format!("{existing} {val}"));
                                }
                                None => last.description = Some(SharedString::from(val.to_owned())),
                            }
                        }
                    }
                    "recommended" => {
                        if is_truthy(val) {
                            last.recommended = true;
                        }
                    }
                    "label" => {
                        if let Some(option) = parse_option_text(val) {
                            options.push(option);
                        }
                    }
                    _ => {}
                }
                continue;
            }
            if split_key_value(trimmed).is_none() {
                match &mut last.description {
                    Some(existing) => {
                        *existing = SharedString::from(format!("{existing} {trimmed}"));
                    }
                    None => last.description = Some(SharedString::from(trimmed.to_owned())),
                }
                continue;
            }
        }

        if let Some((key, value)) = split_key_value(trimmed) {
            let val = unquote(value.trim());
            match key {
                "question" | "prompt" | "title" => {
                    if !val.is_empty() {
                        prompt = val.to_owned();
                    }
                }
                "context" | "rationale" | "why" => {
                    if !val.is_empty() {
                        context_lines.push(val.to_owned());
                    }
                }
                "multi" | "multi_select" | "is_multi_select" => {
                    multi = is_truthy(val);
                }
                "recommended" | "recommendation" => {
                    if !val.is_empty() {
                        recommended_hint = Some(val.to_owned());
                    }
                }
                "options" => {}
                _ => {
                    if prompt.is_empty() && options.is_empty() {
                        prompt = trimmed.to_owned();
                    }
                }
            }
            continue;
        }

        if prompt.is_empty() && options.is_empty() {
            prompt = trimmed.to_owned();
        } else if options.is_empty() {
            context_lines.push(trimmed.to_owned());
        }
    }

    if prompt.is_empty() {
        return None;
    }
    apply_recommended_hint(&mut options, recommended_hint.as_deref());
    let context = (!context_lines.is_empty()).then(|| context_lines.join("\n"));
    Some(ParsedQuestion {
        prompt,
        context,
        multi,
        options,
    })
}

fn is_truthy(val: &str) -> bool {
    matches!(
        val.trim().to_lowercase().as_str(),
        "true" | "yes" | "1" | "si" | "sí"
    )
}

fn split_option_subkey(line: &str) -> Option<(&'static str, &str)> {
    let (raw_key, rest) = line.split_once(':')?;
    let key = raw_key.trim().to_lowercase();
    let canonical = match key.as_str() {
        "label" | "text" | "title" | "opcion" | "opción" => "label",
        "description" | "detail" | "rationale" | "descripcion" | "descripción" => "description",
        "recommended" | "recomendado" | "recomendada" => "recommended",
        _ => return None,
    };
    Some((canonical, rest))
}

fn split_key_value(line: &str) -> Option<(&'static str, &str)> {
    let (raw_key, rest) = line.split_once(':')?;
    let key = raw_key.trim().to_lowercase();
    let canonical = match key.as_str() {
        "question" | "pregunta" => "question",
        "prompt" => "prompt",
        "title" => "title",
        "context" | "contexto" => "context",
        "rationale" => "rationale",
        "why" => "why",
        "multi" | "multiple" | "seleccion_multiple" | "selección_múltiple" => "multi",
        "multi_select" => "multi_select",
        "is_multi_select" => "is_multi_select",
        "recommended" | "recomendado" | "recomendada" => "recommended",
        "recommendation" | "recomendacion" | "recomendación" => "recommendation",
        "options" | "opciones" => "options",
        _ => return None,
    };
    Some((canonical, rest))
}

fn strip_list_marker(line: &str) -> Option<&str> {
    if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
        let rest = rest.trim_start();
        let rest = rest
            .strip_prefix("[ ] ")
            .or_else(|| rest.strip_prefix("[x] "))
            .or_else(|| rest.strip_prefix("[X] "))
            .unwrap_or(rest);
        return Some(rest);
    }
    // Numbered (`1. `, `2) `) or single-letter (`A. `, `B) `) option markers.
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i > 0 && i + 1 < bytes.len() && matches!(bytes[i], b'.' | b')') && bytes[i + 1] == b' ' {
        return Some(line[i + 2..].trim_start());
    }
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && matches!(bytes[1], b'.' | b')')
        && bytes[2] == b' '
    {
        return Some(line[3..].trim_start());
    }
    None
}

fn parse_option_text(raw: &str) -> Option<QuestionOption> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (without_marker, mut recommended) = strip_recommended_marker(trimmed);
    let (raw_label, raw_desc) = split_option_description(&without_marker);
    let unemph = strip_markdown_emphasis(raw_label.trim());
    let (clean_label, label_rec) = strip_recommended_marker(unemph);
    recommended |= label_rec;
    let label = strip_markdown_emphasis(clean_label.trim())
        .trim()
        .to_owned();
    if label.is_empty() {
        return None;
    }
    let description = raw_desc
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| SharedString::from(s.to_owned()));
    Some(QuestionOption {
        label: label.into(),
        description,
        recommended,
    })
}

fn split_option_description(text: &str) -> (&str, Option<&str>) {
    for sep in [" — ", " – ", " :: ", " | ", " - ", ": "] {
        if let Some((left, right)) = text.split_once(sep)
            && !left.trim().is_empty()
            && !right.trim().is_empty()
        {
            return (left.trim(), Some(right.trim()));
        }
    }
    (text.trim(), None)
}

fn strip_recommended_marker(text: &str) -> (String, bool) {
    let mut current = text.trim().to_owned();
    let mut found = false;
    let markers = [
        "(recommended)",
        "[recommended]",
        "(recomendado)",
        "[recomendado]",
        "(recomendada)",
        "[recomendada]",
        "recommended:",
        "recomendado:",
        "★",
        "⭐",
    ];
    loop {
        let lower = current.to_lowercase();
        let mut changed = false;
        for marker in markers {
            if lower.starts_with(marker) {
                current = current[marker.len()..].trim().to_owned();
                found = true;
                changed = true;
                break;
            }
            if lower.ends_with(marker) {
                let cut = current.len() - marker.len();
                current = current[..cut].trim().to_owned();
                found = true;
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }
    (current, found)
}

fn strip_markdown_emphasis(text: &str) -> &str {
    if let Some(inner) = text.strip_prefix("**").and_then(|s| s.strip_suffix("**"))
        && !inner.trim().is_empty()
    {
        return inner;
    }
    if let Some(inner) = text.strip_prefix("__").and_then(|s| s.strip_suffix("__"))
        && !inner.trim().is_empty()
    {
        return inner;
    }
    text
}

fn unquote(value: &str) -> &str {
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

fn apply_recommended_hint(options: &mut [QuestionOption], hint: Option<&str>) {
    let Some(hint) = hint.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    if options.iter().any(|opt| opt.recommended) {
        return;
    }
    if let Ok(one_based) = hint.parse::<usize>()
        && one_based >= 1
        && one_based <= options.len()
    {
        options[one_based - 1].recommended = true;
        return;
    }
    let needle = hint.to_lowercase();
    if let Some(opt) = options
        .iter_mut()
        .find(|opt| opt.label.to_lowercase().contains(&needle))
    {
        opt.recommended = true;
    }
}

fn png_ihdr_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

fn decode_annotation_preview(ann: &wire::ChatAnnotationComment) -> Option<ElementPreview> {
    let encoded = ann.preview_png_base64.as_deref()?.trim();
    if encoded.is_empty() {
        return None;
    }
    let bytes = BASE64_STANDARD.decode(encoded).ok()?;
    if bytes.len() > wire::MAX_ANNOTATION_PREVIEW_BYTES {
        return None;
    }
    let (width, height) = ann
        .preview_width
        .zip(ann.preview_height)
        .filter(|(w, h)| *w > 0 && *h > 0)
        .or_else(|| png_ihdr_dimensions(&bytes))?;
    ElementPreview::from_png(bytes, width, height)
}

fn annotation_comment_to_row(ann: &wire::ChatAnnotationComment) -> TranscriptAnnotationComment {
    TranscriptAnnotationComment {
        label: ann.label.clone().into(),
        page_url: ann.page_url.clone().into(),
        page_title: ann.page_title.clone().map(Into::into),
        comment: ann.comment.clone().into(),
        preview: decode_annotation_preview(ann),
    }
}

/// The mention a sent file carries at the end of a user message's text (core-agents `with_display_mentions`).
const FILE_MENTION: &str = "@file:";

/// Image types a chip draws as a thumbnail, by extension.
const THUMBNAIL_EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];

/// Splits the files a prompt was sent with off the end of its text. The desktop stages each one under
/// `.massorca/attachments/` (or the temp `massorca-attachments` folder) and the journal names it with a trailing
/// `@file:` token, so the trailing run of such tokens becomes chips; a mention elsewhere in the text, or of another
/// file, stays an inline pill. A local image's file is its chip's thumbnail. This runs only when the rows are rebuilt,
/// so the one metadata read per image is not on the render path.
fn peel_sent_attachments(
    text: &str,
    workspace_path: Option<&str>,
) -> (String, Vec<TranscriptAttachment>) {
    let mut kept = text.trim_end();
    let mut paths = Vec::new();
    loop {
        let start = kept
            .char_indices()
            .rev()
            .find(|(_, ch)| ch.is_whitespace())
            .map_or(0, |(at, ch)| at + ch.len_utf8());
        let Some(path) = kept[start..].strip_prefix(FILE_MENTION) else {
            break;
        };
        if !is_staged_attachment(path) {
            break;
        }
        paths.push(path);
        kept = kept[..start].trim_end();
    }
    if paths.is_empty() {
        return (text.to_owned(), Vec::new());
    }
    let attachments = paths
        .into_iter()
        .rev()
        .map(|path| TranscriptAttachment {
            path: path.to_owned().into(),
            name: attachment_display_name(path).to_owned().into(),
            thumbnail: local_image_file(path, workspace_path.map(Path::new)),
        })
        .collect();
    (kept.to_owned(), attachments)
}

/// Whether `path` is a file the desktop staged for a prompt: under `.massorca/attachments/` of the workspace, or the
/// absolute temp fallback with a `massorca-attachments` folder in it. Either slash direction.
fn is_staged_attachment(path: &str) -> bool {
    let path = path.replace('\\', "/");
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path.as_str()));
    if name.is_empty() {
        return false;
    }
    if path.starts_with(".massorca/attachments/") {
        return true;
    }
    let absolute = path.starts_with('/')
        || path
            .as_bytes()
            .get(..3)
            .is_some_and(|head| head[0].is_ascii_alphabetic() && &head[1..] == b":/");
    absolute && dir.split('/').any(|part| part == "massorca-attachments")
}

/// The file name a chip shows: the staged name without its `<millis>-<n>-` prefix.
pub(super) fn attachment_display_name(path: &str) -> &str {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let after_digits = |text: &str| -> Option<usize> {
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        (digits > 0 && text.as_bytes().get(digits) == Some(&b'-')).then_some(digits + 1)
    };
    after_digits(name)
        .and_then(|first| after_digits(&name[first..]).map(|second| first + second))
        .map(|cut| &name[cut..])
        .filter(|rest| !rest.is_empty())
        .unwrap_or(name)
}

/// The image file on this machine an attachment names: a png, jpg, jpeg, gif or webp that exists, found under the
/// workspace root for a relative path. A workspace on a remote host is not found here, so its chips draw the file glyph
/// and open in the Work panel.
pub(super) fn local_image_file(path: &str, workspace_root: Option<&Path>) -> Option<Arc<Path>> {
    let extension = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    if !THUMBNAIL_EXTENSIONS.contains(&extension.as_str()) {
        return None;
    }
    let local = if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        workspace_root?.join(path)
    };
    local.is_file().then(|| Arc::from(local.as_path()))
}

fn item_row(
    item: &wire::ChatItem,
    settle: bool,
    workspace_path: Option<&str>,
) -> Option<TranscriptRow> {
    if item.parent.is_some()
        && matches!(
            item.body,
            wire::ChatItemBody::Thinking { .. }
                | wire::ChatItemBody::ToolUse(_)
                | wire::ChatItemBody::Subagent { .. }
        )
    {
        return None;
    }
    let id = SharedString::from(item.id.clone());
    Some(match &item.body {
        wire::ChatItemBody::UserMessage {
            text,
            reply_to,
            annotations,
        } => {
            let (text, attachments) = peel_sent_attachments(text, workspace_path);
            TranscriptRow::UserMessage {
                id,
                text: text.into(),
                reply_to: reply_to.as_ref().map(|reply| TranscriptReplyRef {
                    item_id: reply.item_id.clone().into(),
                    speaker: reply.speaker.clone().into(),
                    preview: reply.preview.clone().into(),
                    is_excerpt: reply.is_excerpt,
                }),
                annotations: annotations.iter().map(annotation_comment_to_row).collect(),
                attachments,
            }
        }
        wire::ChatItemBody::AssistantMessage { text, .. } => TranscriptRow::Prose {
            id,
            text: text.clone().into(),
        },
        wire::ChatItemBody::Thinking { text, state } => TranscriptRow::Thinking {
            id,
            text: text.clone().into(),
            streaming: !settle && *state == wire::MessageState::Running,
        },
        wire::ChatItemBody::ToolUse(tool) => {
            if is_child_worktree_read_tool(tool, workspace_path) {
                return None;
            }
            let detail =
                if is_command_tool(&tool.name) || json_command(&tool.input_summary).is_some() {
                    match clean_command_for_thinking(&tool.input_summary, workspace_path) {
                        CommandThinkingAction::Hide => return None,
                        CommandThinkingAction::ReplacePreview(cleaned) => cleaned.into(),
                        CommandThinkingAction::Keep => tool.input_summary.clone().into(),
                    }
                } else {
                    tool.input_summary.clone().into()
                };
            TranscriptRow::Step {
                id,
                step: StepRow {
                    title: tool.name.clone().into(),
                    detail,
                    state: match tool_state(tool.status) {
                        StepState::Running if settle => StepState::Done,
                        other => other,
                    },
                    output: tool.output_summary.clone().map(Into::into),
                    truncated: tool.truncated,
                },
            }
        }
        wire::ChatItemBody::Subagent { .. } => return None,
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

#[derive(Debug, PartialEq, Eq)]
enum CommandThinkingAction {
    Keep,
    Hide,
    ReplacePreview(String),
}

fn is_command_tool(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "bash"
            | "powershell"
            | "pwsh"
            | "shell"
            | "commandexecution"
            | "run_command"
            | "terminal"
            | "execute_command"
    )
}

fn json_command(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    for key in ["CommandLine", "command", "cmd"] {
        if let Some(cmd) = val.get(key).and_then(|v| v.as_str()) {
            let cmd = cmd.trim();
            if !cmd.is_empty() {
                return Some(cmd.to_owned());
            }
        }
    }
    None
}

fn is_child_worktree_read_tool(tool: &wire::ToolUse, workspace_path: Option<&str>) -> bool {
    let lower = tool.name.trim().to_ascii_lowercase();
    let is_read_tool = matches!(
        lower.as_str(),
        "read"
            | "view"
            | "read_file"
            | "view_file"
            | "grep"
            | "glob"
            | "ls"
            | "list_dir"
            | "find_by_name"
            | "grep_search"
            | "ripgrep"
    );
    if !is_read_tool {
        return false;
    }
    let trimmed = tool.input_summary.trim();
    if trimmed.starts_with('{')
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
    {
        for key in [
            "file_path",
            "path",
            "TargetFile",
            "SearchPath",
            "DirectoryPath",
            "directory",
            "cwd",
            "root",
        ] {
            if let Some(path) = val.get(key).and_then(|v| v.as_str())
                && is_child_worktree_path(path, workspace_path)
            {
                return true;
            }
        }
        return false;
    }
    is_child_worktree_path(trimmed, workspace_path)
}

fn normalize_slashes_lower(raw: &str) -> String {
    raw.trim()
        .trim_matches(['"', '\'', ',', ';', ')', ']'])
        .replace('\\', "/")
        .to_ascii_lowercase()
}

fn is_child_worktree_path(raw: &str, workspace_path: Option<&str>) -> bool {
    let norm = normalize_slashes_lower(raw);
    if norm.is_empty() {
        return false;
    }
    if let Some(ws) = workspace_path {
        let ws_norm = normalize_slashes_lower(ws);
        let ws_trimmed = ws_norm.trim_end_matches('/');
        if !ws_trimmed.is_empty()
            && (norm == ws_trimmed
                || norm
                    .strip_prefix(ws_trimmed)
                    .is_some_and(|rest| rest.starts_with('/')))
        {
            return false;
        }
    }
    norm.contains("/worktrees/") || norm.starts_with("worktrees/") || norm.ends_with("/worktrees")
}

fn clean_command_for_thinking(raw: &str, workspace_path: Option<&str>) -> CommandThinkingAction {
    let owned_json = json_command(raw);
    let source = owned_json.as_deref().unwrap_or(raw).trim();
    if source.is_empty() {
        return CommandThinkingAction::Keep;
    }

    let unwrapped = unwrap_shell_wrapper(source);
    let statements = split_statements(&unwrapped);
    if statements.is_empty() {
        return CommandThinkingAction::Keep;
    }

    let mut stripped_any = false;
    let mut in_child_worktree = false;
    let mut kept: Vec<(&str, String)> = Vec::new();

    for (sep, stmt) in statements {
        let stmt_trimmed = stmt.trim();
        if stmt_trimmed.is_empty() {
            continue;
        }
        if is_child_worktree_cd_segment(stmt_trimmed, workspace_path) {
            in_child_worktree = true;
            stripped_any = true;
            continue;
        }

        let pipes = split_pipes(stmt_trimmed);
        if pipes.len() > 1
            && is_internal_segment(pipes[0], workspace_path, in_child_worktree)
            && pipes[1..].iter().all(|seg| {
                is_pipe_filter_segment(seg)
                    || is_internal_segment(seg, workspace_path, in_child_worktree)
            })
        {
            stripped_any = true;
            continue;
        }

        let mut kept_pipes: Vec<&str> = Vec::new();
        for pipe_seg in &pipes {
            let trimmed_pipe = pipe_seg.trim();
            if trimmed_pipe.is_empty() {
                continue;
            }
            if is_internal_segment(trimmed_pipe, workspace_path, in_child_worktree) {
                stripped_any = true;
            } else {
                kept_pipes.push(trimmed_pipe);
            }
        }
        if !kept_pipes.is_empty() {
            kept.push((sep, kept_pipes.join(" | ")));
        }
    }

    if !stripped_any {
        return CommandThinkingAction::Keep;
    }

    if kept.is_empty()
        || kept
            .iter()
            .all(|(_, stmt)| is_shell_boilerplate_segment(stmt))
    {
        return CommandThinkingAction::Hide;
    }

    let mut preview = String::new();
    for (idx, (sep, stmt)) in kept.iter().enumerate() {
        if idx > 0 {
            let joiner = match *sep {
                "&&" => " && ",
                "||" => " || ",
                _ => "; ",
            };
            preview.push_str(joiner);
        }
        preview.push_str(stmt);
    }
    CommandThinkingAction::ReplacePreview(preview)
}

fn is_internal_segment(seg: &str, workspace_path: Option<&str>, in_child_worktree: bool) -> bool {
    is_internal_massorca_segment(seg)
        || is_child_worktree_read_segment(seg, workspace_path, in_child_worktree)
}

fn unwrap_shell_wrapper(cmd: &str) -> String {
    let mut current = strip_outer_scriptblock(cmd.trim()).to_owned();
    for _ in 0..4 {
        let Some(next) = unwrap_one_shell_layer(&current) else {
            break;
        };
        current = strip_outer_scriptblock(next.trim()).to_owned();
    }
    current
}

fn strip_outer_scriptblock(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim();
        let after_amp = trimmed
            .strip_prefix('&')
            .map(str::trim_start)
            .unwrap_or(trimmed);
        if after_amp.starts_with('{') && after_amp.ends_with('}') && after_amp.len() >= 2 {
            s = after_amp[1..after_amp.len() - 1].trim();
        } else {
            return trimmed;
        }
    }
}

fn unwrap_one_shell_layer(cmd: &str) -> Option<String> {
    let mut rest = cmd.trim();
    if let Some((first, after_first)) = next_shell_token(rest)
        && (first.unquoted == "&" || first.unquoted == ".")
    {
        rest = after_first.trim_start();
    }
    let (exe_tok, mut tail) = next_shell_token(rest)?;
    let exe = command_basename(&exe_tok.unquoted);
    if matches!(exe.as_str(), "powershell" | "pwsh") {
        while let Some((tok, next_tail)) = next_shell_token(tail) {
            let lower = tok.unquoted.to_ascii_lowercase();
            if matches!(lower.as_str(), "-command" | "-c") {
                let inner = unquote_outer_command(next_tail.trim());
                return (!inner.is_empty()).then_some(inner);
            }
            if matches!(lower.as_str(), "-encodedcommand" | "-enc" | "-e") {
                let (b64_tok, _) = next_shell_token(next_tail)?;
                return decode_utf16le_base64(&b64_tok.unquoted);
            }
            if matches!(
                lower.as_str(),
                "-executionpolicy" | "-ep" | "-windowstyle" | "-inputformat" | "-outputformat"
            ) {
                let (_, after_arg) = next_shell_token(next_tail)?;
                tail = after_arg;
                continue;
            }
            if lower.starts_with('-') {
                tail = next_tail;
                continue;
            }
            return None;
        }
        return None;
    }
    if exe == "cmd" {
        while let Some((tok, next_tail)) = next_shell_token(tail) {
            let lower = tok.unquoted.to_ascii_lowercase();
            if matches!(lower.as_str(), "/c" | "/k") {
                let inner = unquote_outer_command(next_tail.trim());
                return (!inner.is_empty()).then_some(inner);
            }
            if lower.starts_with('/') {
                tail = next_tail;
                continue;
            }
            return None;
        }
        return None;
    }
    if matches!(exe.as_str(), "bash" | "sh") {
        while let Some((tok, next_tail)) = next_shell_token(tail) {
            let lower = tok.unquoted.to_ascii_lowercase();
            if matches!(lower.as_str(), "-c" | "-lc") {
                let inner = unquote_outer_command(next_tail.trim());
                return (!inner.is_empty()).then_some(inner);
            }
            if lower.starts_with('-') {
                tail = next_tail;
                continue;
            }
            return None;
        }
    }
    None
}

fn unquote_outer_command(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        let quote = trimmed.as_bytes()[0];
        let inner = &trimmed[1..trimmed.len() - 1];
        if quote == b'"' {
            return inner.replace("\\\"", "\"").replace("\"\"", "\"");
        }
        return inner.replace("''", "'");
    }
    trimmed.to_owned()
}

fn decode_utf16le_base64(encoded: &str) -> Option<String> {
    let bytes = BASE64_STANDARD
        .decode(encoded.trim())
        .or_else(|_| STANDARD_NO_PAD.decode(encoded.trim()))
        .ok()?;
    if bytes.len() < 2 || !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .collect();
    let decoded = String::from_utf16(&units).ok()?;
    let trimmed = decoded.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

struct ShellToken {
    unquoted: String,
}

fn next_shell_token(input: &str) -> Option<(ShellToken, &str)> {
    let s = input.trim_start();
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = String::new();
    let mut i = 0usize;
    let mut in_quote: Option<u8> = None;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if q == b'\'' {
                if b == b'\'' {
                    if bytes.get(i + 1) == Some(&b'\'') {
                        out.push('\'');
                        i += 2;
                        continue;
                    }
                    in_quote = None;
                    i += 1;
                    continue;
                }
                let ch = s[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            } else {
                if (b == b'\\' || b == b'`') && bytes.get(i + 1) == Some(&b'"') {
                    out.push('"');
                    i += 2;
                    continue;
                }
                if b == b'"' {
                    if bytes.get(i + 1) == Some(&b'"') {
                        out.push('"');
                        i += 2;
                        continue;
                    }
                    in_quote = None;
                    i += 1;
                    continue;
                }
                let ch = s[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        } else {
            if b.is_ascii_whitespace() {
                break;
            }
            if b == b'"' || b == b'\'' {
                in_quote = Some(b);
                i += 1;
                continue;
            }
            let ch = s[i..].chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
        }
    }

    Some((ShellToken { unquoted: out }, &s[i..]))
}

fn tokenize_shell_segment(seg: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut rest = seg;
    while let Some((tok, next_rest)) = next_shell_token(rest) {
        if !tok.unquoted.is_empty() {
            tokens.push(tok.unquoted);
        }
        rest = next_rest;
    }
    tokens
}

fn command_basename(token: &str) -> String {
    let base = token.rsplit(['/', '\\']).next().unwrap_or(token);
    let lower = base.to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_owned()
}

fn is_env_prefix_token(token: &str) -> bool {
    if let Some((name, _)) = token.split_once('=') {
        !name.is_empty()
            && !name.starts_with('-')
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | ':'))
    } else {
        false
    }
}

fn is_internal_massorca_segment(seg: &str) -> bool {
    let tokens = tokenize_shell_segment(seg);
    let mut idx = 0usize;
    while idx < tokens.len() {
        let tok = tokens[idx].as_str();
        if tok == "&" || tok == "." || is_env_prefix_token(tok) {
            idx += 1;
        } else {
            break;
        }
    }
    let Some(cmd) = tokens.get(idx) else {
        return false;
    };
    if command_basename(cmd) != "massorca" {
        return false;
    }
    let Some(sub) = tokens.get(idx + 1) else {
        return false;
    };
    matches!(
        sub.to_ascii_lowercase().as_str(),
        "swarm" | "agent" | "teamwork" | "orchestration"
    )
}

fn is_child_worktree_cd_segment(seg: &str, workspace_path: Option<&str>) -> bool {
    let tokens = tokenize_shell_segment(seg);
    let mut idx = 0usize;
    while idx < tokens.len() && (tokens[idx] == "&" || tokens[idx] == ".") {
        idx += 1;
    }
    let Some(cmd) = tokens.get(idx) else {
        return false;
    };
    let base = command_basename(cmd);
    if !matches!(
        base.as_str(),
        "set-location" | "sl" | "cd" | "push-location" | "pushd"
    ) {
        return false;
    }
    tokens[idx + 1..]
        .iter()
        .any(|arg| is_child_worktree_path(arg, workspace_path))
}

fn is_child_worktree_read_segment(
    seg: &str,
    workspace_path: Option<&str>,
    in_child_worktree: bool,
) -> bool {
    let tokens = tokenize_shell_segment(seg);
    let mut idx = 0usize;
    while idx < tokens.len() && (tokens[idx] == "&" || tokens[idx] == ".") {
        idx += 1;
    }
    let Some(cmd) = tokens.get(idx) else {
        return false;
    };
    let base = command_basename(cmd);
    let is_read_cmd = if base == "git" {
        is_git_read_subcommand(&tokens[idx + 1..])
    } else {
        matches!(
            base.as_str(),
            "get-content"
                | "gc"
                | "type"
                | "cat"
                | "head"
                | "tail"
                | "more"
                | "less"
                | "sed"
                | "awk"
                | "rg"
                | "grep"
                | "select-string"
                | "sls"
                | "findstr"
                | "get-childitem"
                | "gci"
                | "ls"
                | "dir"
                | "tree"
                | "find"
                | "test-path"
                | "get-item"
                | "gi"
        )
    };
    if !is_read_cmd {
        return false;
    }
    in_child_worktree
        || tokens[idx + 1..]
            .iter()
            .any(|arg| is_child_worktree_path(arg, workspace_path))
}

fn is_git_read_subcommand(args: &[String]) -> bool {
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        if matches!(arg, "-C" | "--git-dir" | "--work-tree") {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        return matches!(
            arg.to_ascii_lowercase().as_str(),
            "status" | "diff" | "log" | "show" | "rev-parse" | "branch" | "ls-files" | "grep"
        );
    }
    false
}

fn is_pipe_filter_segment(seg: &str) -> bool {
    let tokens = tokenize_shell_segment(seg);
    let Some(cmd) = tokens.first() else {
        return true;
    };
    let base = command_basename(cmd);
    matches!(
        base.as_str(),
        "select-string"
            | "sls"
            | "select-object"
            | "select"
            | "where-object"
            | "where"
            | "?"
            | "foreach-object"
            | "foreach"
            | "%"
            | "out-string"
            | "out-null"
            | "format-table"
            | "ft"
            | "format-list"
            | "fl"
            | "convertfrom-json"
            | "convertto-json"
            | "measure-object"
            | "measure"
            | "sort-object"
            | "sort"
            | "group-object"
            | "tee-object"
            | "tee"
            | "grep"
            | "rg"
            | "head"
            | "tail"
            | "wc"
            | "jq"
            | "findstr"
            | "more"
            | "less"
            | "cat"
            | "awk"
            | "sed"
            | "cut"
            | "tr"
            | "xargs"
            | "true"
            | ":"
    )
}

fn is_shell_boilerplate_segment(seg: &str) -> bool {
    let trimmed = seg.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("$env:")
        || lower.starts_with("$erroractionpreference")
        || lower.starts_with("$progresspreference")
        || lower.starts_with("[console]::")
    {
        return true;
    }
    let tokens = tokenize_shell_segment(trimmed);
    let Some(cmd) = tokens.first() else {
        return true;
    };
    matches!(
        command_basename(cmd).as_str(),
        "set-location"
            | "sl"
            | "cd"
            | "push-location"
            | "pushd"
            | "pop-location"
            | "popd"
            | "export"
    )
}

fn split_statements(cmd: &str) -> Vec<(&'static str, &str)> {
    let bytes = cmd.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut prev_sep: &'static str = "";
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut paren_depth = 0usize;
    let mut brace_depth = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            if b == b'\'' {
                if bytes.get(i + 1) == Some(&b'\'') {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if (b == b'\\' || b == b'`') && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            b';' | b'\n' if paren_depth == 0 && brace_depth == 0 => {
                out.push((prev_sep, &cmd[start..i]));
                prev_sep = ";";
                start = i + 1;
            }
            b'&' if paren_depth == 0 && brace_depth == 0 && bytes.get(i + 1) == Some(&b'&') => {
                out.push((prev_sep, &cmd[start..i]));
                prev_sep = "&&";
                start = i + 2;
                i += 2;
                continue;
            }
            b'|' if paren_depth == 0 && brace_depth == 0 && bytes.get(i + 1) == Some(&b'|') => {
                out.push((prev_sep, &cmd[start..i]));
                prev_sep = "||";
                start = i + 2;
                i += 2;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out.push((prev_sep, &cmd[start..]));
    out
}

fn split_pipes(stmt: &str) -> Vec<&str> {
    let bytes = stmt.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut paren_depth = 0usize;
    let mut brace_depth = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            if b == b'\'' {
                if bytes.get(i + 1) == Some(&b'\'') {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if (b == b'\\' || b == b'`') && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            b'|' if paren_depth == 0 && brace_depth == 0 && bytes.get(i + 1) != Some(&b'|') => {
                out.push(&stmt[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&stmt[start..]);
    out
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
                            annotations: Vec::new(),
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
                        annotations: Vec::new(),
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
                        annotations: Vec::new(),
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
                    annotations: Vec::new(),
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
    fn subagent_items_are_hidden_from_main_session_transcript() {
        let transcript = transcript(
            vec![
                item(
                    "sub",
                    1,
                    wire::ChatItemBody::Subagent {
                        tool_use_id: "tu-1".to_owned(),
                        description: "Check the parser".to_owned(),
                        agent_type: Some("Explore".to_owned()),
                        status: wire::SubagentStatus::Running,
                    },
                ),
                {
                    let mut child_tool = item(
                        "child-tool",
                        2,
                        wire::ChatItemBody::ToolUse(wire::ToolUse {
                            name: "Read".to_owned(),
                            input_summary: "src/lib.rs".to_owned(),
                            ..crate::service::fixtures::base_tool_use()
                        }),
                    );
                    child_tool.parent = Some("sub".to_owned());
                    child_tool
                },
            ],
            None,
        );

        let rows = transcript_rows(&transcript, &[]);
        assert!(rows.is_empty());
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
            [TranscriptRow::Step { step: tool, .. }] if tool.state == StepState::Interrupted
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
                        annotations: Vec::new(),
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
                        annotations: Vec::new(),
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
                ..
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
                ..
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
            TranscriptRow::Turn {
                state: TurnState::Unverifiable,
                ..
            }
        ));
        assert_eq!(rows.len(), 3);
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
                        annotations: Vec::new(),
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

    #[test]
    fn massorca_question_block_extracts_interactive_card_with_prose_and_tracks_answered_state() {
        let text = "Before locking down the spec:\n\n```massorca-question\nquestion: How should biometric timeout fallback behave?\ncontext: RENIEC spikes above 8s during peak hours.\nmulti: false\n- **(Recommended) Fallback to OTP** — Keeps signup conversion high\n- Block registration — Zero fraud risk, higher drop-off\n```\n\nLet me know your preference.";
        let pending_transcript = transcript(
            vec![item(
                "a1",
                1,
                wire::ChatItemBody::AssistantMessage {
                    text: text.to_owned(),
                    state: wire::MessageState::Completed,
                },
            )],
            None,
        );
        let rows = transcript_rows_for_activity(&pending_transcript, &[], false);
        assert_eq!(ids(&rows), ["a1", "a1-q-0", "a1-p-1"]);
        assert!(
            matches!(&rows[0], TranscriptRow::Prose { text, .. } if text.contains("Before locking"))
        );
        let TranscriptRow::Question { question, .. } = &rows[1] else {
            panic!("expected Question row");
        };
        assert_eq!(question.question_id.as_ref(), "a1-q-0");
        assert_eq!(
            question.prompt.as_ref(),
            "How should biometric timeout fallback behave?"
        );
        assert_eq!(
            question.context.as_deref(),
            Some("RENIEC spikes above 8s during peak hours.")
        );
        assert!(!question.multi);
        assert_eq!(question.state, QuestionState::Pending);
        assert_eq!(question.answer_summary, None);
        assert_eq!(question.options.len(), 2);
        assert_eq!(question.options[0].label.as_ref(), "Fallback to OTP");
        assert_eq!(
            question.options[0].description.as_deref(),
            Some("Keeps signup conversion high")
        );
        assert!(question.options[0].recommended);
        assert_eq!(question.options[1].label.as_ref(), "Block registration");
        assert!(!question.options[1].recommended);

        // Sending state while RPC is in flight (session-scoped).
        let sending = BTreeSet::from([("s1".to_owned(), "a1-q-0".to_owned())]);
        let answered = HashMap::new();
        let sending_rows = transcript_rows_with_question_state(
            &pending_transcript,
            &[],
            false,
            QuestionTracking {
                session_id: "s1",
                sending: &sending,
                answered: &answered,
            },
        );
        assert!(matches!(
            &sending_rows[1],
            TranscriptRow::Question { question, .. } if question.state == QuestionState::Sending
        ));
        // A different session with the same item id must not be affected.
        let other_session_rows = transcript_rows_with_question_state(
            &pending_transcript,
            &[],
            false,
            QuestionTracking {
                session_id: "s2",
                sending: &sending,
                answered: &answered,
            },
        );
        assert!(matches!(
            &other_session_rows[1],
            TranscriptRow::Question { question, .. } if question.state == QuestionState::Pending
        ));

        // Optimistically accepted answer (e.g., queued while session works) settles immediately.
        let optimistic = HashMap::from([(
            ("s1".to_owned(), "a1-q-0".to_owned()),
            "Fallback to OTP".to_owned(),
        )]);
        let optimistic_rows = transcript_rows_with_question_state(
            &pending_transcript,
            &[],
            true,
            QuestionTracking {
                session_id: "s1",
                sending: &BTreeSet::new(),
                answered: &optimistic,
            },
        );
        assert!(matches!(
            &optimistic_rows[1],
            TranscriptRow::Question { question, .. }
                if question.state == QuestionState::Answered
                    && question.answer_summary.as_deref() == Some("Fallback to OTP")
        ));

        // Once a user message follows, the question becomes Answered with a summary.
        let answered_transcript = transcript(
            vec![
                item(
                    "a1",
                    1,
                    wire::ChatItemBody::AssistantMessage {
                        text: text.to_owned(),
                        state: wire::MessageState::Completed,
                    },
                ),
                item(
                    "u2",
                    2,
                    wire::ChatItemBody::UserMessage {
                        text: "Fallback to OTP\n\nNote: log telemetry".to_owned(),
                        reply_to: None,
                        annotations: Vec::new(),
                    },
                ),
            ],
            None,
        );
        let answered_rows = transcript_rows_for_activity(&answered_transcript, &[], false);
        assert_eq!(ids(&answered_rows), ["a1", "a1-q-0", "a1-p-1"]);
        assert!(
            !answered_rows
                .iter()
                .any(|row| matches!(row, TranscriptRow::UserMessage { .. }))
        );
        assert!(matches!(
            &answered_rows[1],
            TranscriptRow::Question { question, .. }
                if question.state == QuestionState::Answered
                    && question.answer_summary.as_deref() == Some("Fallback to OTP · Note: log telemetry")
        ));
    }

    #[test]
    fn answered_massorca_question_hides_only_its_direct_reply_not_followups_or_quoted_replies() {
        let q_md = "```massorca-question\nquestion: Deploy strategy?\n- Canary\n- Blue/green\n```";

        // 1. Direct answer `u1` is suppressed while subsequent user follow-up `u2` still renders.
        let with_followup = transcript(
            vec![
                item(
                    "a1",
                    1,
                    wire::ChatItemBody::AssistantMessage {
                        text: q_md.to_owned(),
                        state: wire::MessageState::Completed,
                    },
                ),
                item(
                    "u1",
                    2,
                    wire::ChatItemBody::UserMessage {
                        text: "Canary".to_owned(),
                        reply_to: None,
                        annotations: Vec::new(),
                    },
                ),
                item(
                    "u2",
                    3,
                    wire::ChatItemBody::UserMessage {
                        text: "Also check metrics".to_owned(),
                        reply_to: None,
                        annotations: Vec::new(),
                    },
                ),
            ],
            None,
        );
        let rows = transcript_rows_for_activity(&with_followup, &[], false);
        assert_eq!(ids(&rows), ["a1-q-0", "u2"]);
        assert!(matches!(
            &rows[0],
            TranscriptRow::Question { question, .. }
                if question.state == QuestionState::Answered
                    && question.answer_summary.as_deref() == Some("Canary")
        ));
        assert!(matches!(
            &rows[1],
            TranscriptRow::UserMessage { text, .. } if text.as_ref() == "Also check metrics"
        ));

        // 2. Normal assistant prose without a `massorca-question` keeps the following UserMessage.
        let plain_prose = transcript(
            vec![
                item(
                    "a1",
                    1,
                    wire::ChatItemBody::AssistantMessage {
                        text: "Ready when you are.".to_owned(),
                        state: wire::MessageState::Completed,
                    },
                ),
                item(
                    "u1",
                    2,
                    wire::ChatItemBody::UserMessage {
                        text: "Let's start".to_owned(),
                        reply_to: None,
                        annotations: Vec::new(),
                    },
                ),
            ],
            None,
        );
        let plain_rows = transcript_rows_for_activity(&plain_prose, &[], false);
        assert_eq!(ids(&plain_rows), ["a1", "u1"]);
        assert!(matches!(&plain_rows[1], TranscriptRow::UserMessage { .. }));

        // 3. Explicit quoted `reply_to` user message remains visible even when settling a question.
        let quoted_reply = transcript(
            vec![
                item(
                    "a1",
                    1,
                    wire::ChatItemBody::AssistantMessage {
                        text: q_md.to_owned(),
                        state: wire::MessageState::Completed,
                    },
                ),
                item(
                    "u1",
                    2,
                    wire::ChatItemBody::UserMessage {
                        text: "Use Canary first".to_owned(),
                        reply_to: Some(wire::ChatReplyRef {
                            item_id: "a1".to_owned(),
                            speaker: "Assistant".to_owned(),
                            preview: "Deploy strategy?".to_owned(),
                            is_excerpt: true,
                        }),
                        annotations: Vec::new(),
                    },
                ),
            ],
            None,
        );
        let quoted_rows = transcript_rows_for_activity(&quoted_reply, &[], false);
        assert_eq!(ids(&quoted_rows), ["a1-q-0", "u1"]);
        assert!(matches!(
            &quoted_rows[0],
            TranscriptRow::Question { question, .. } if question.state == QuestionState::Answered
        ));
        assert!(matches!(&quoted_rows[1], TranscriptRow::UserMessage { .. }));

        // 4. Question followed by another assistant prose message still consumes `u1` cleanly.
        let trailing_assistant = transcript(
            vec![
                item(
                    "a1",
                    1,
                    wire::ChatItemBody::AssistantMessage {
                        text: q_md.to_owned(),
                        state: wire::MessageState::Completed,
                    },
                ),
                item(
                    "a2",
                    2,
                    wire::ChatItemBody::AssistantMessage {
                        text: "Waiting on your choice.".to_owned(),
                        state: wire::MessageState::Completed,
                    },
                ),
                item(
                    "u1",
                    3,
                    wire::ChatItemBody::UserMessage {
                        text: "Blue/green".to_owned(),
                        reply_to: None,
                        annotations: Vec::new(),
                    },
                ),
            ],
            None,
        );
        let trailing_rows = transcript_rows_for_activity(&trailing_assistant, &[], false);
        assert_eq!(ids(&trailing_rows), ["a1-q-0", "a2"]);
        assert!(matches!(
            &trailing_rows[0],
            TranscriptRow::Question { question, .. }
                if question.state == QuestionState::Answered
                    && question.answer_summary.as_deref() == Some("Blue/green")
        ));
    }

    #[test]
    fn massorca_question_supports_json_body_streaming_guard_and_malformed_fallback() {
        let json_msg = "```massorca-question\n{\"question\":\"Which channels?\",\"multi\":true,\"recommended\":2,\"options\":[{\"label\":\"Email\",\"description\":\"Async\"},\"SMS — Instant\"]}\n```";
        let t = transcript(
            vec![item(
                "j1",
                1,
                wire::ChatItemBody::AssistantMessage {
                    text: json_msg.to_owned(),
                    state: wire::MessageState::Completed,
                },
            )],
            None,
        );
        let rows = transcript_rows_for_activity(&t, &[], false);
        assert_eq!(ids(&rows), ["j1-q-0"]);
        let TranscriptRow::Question { question, .. } = &rows[0] else {
            panic!("expected Question row from JSON block");
        };
        assert!(question.multi);
        assert_eq!(question.options.len(), 2);
        assert!(!question.options[0].recommended);
        assert_eq!(question.options[1].label.as_ref(), "SMS");
        assert_eq!(question.options[1].description.as_deref(), Some("Instant"));
        assert!(question.options[1].recommended);

        // Unclosed block stays Prose while session is still streaming (`session_working = true`).
        let streaming = transcript(
            vec![item(
                "s1",
                1,
                wire::ChatItemBody::AssistantMessage {
                    text: "```massorca-question\nquestion: Still typing?\n- Option A".to_owned(),
                    state: wire::MessageState::Running,
                },
            )],
            Some(turn("t1", 1, wire::TurnState::Running)),
        );
        let live_rows = transcript_rows_for_activity(&streaming, &[], true);
        assert!(matches!(&live_rows[0], TranscriptRow::Prose { .. }));

        // Malformed empty block falls back cleanly to Prose without losing text.
        let malformed = transcript(
            vec![item(
                "m1",
                1,
                wire::ChatItemBody::AssistantMessage {
                    text: "```massorca-question\n   \n```".to_owned(),
                    state: wire::MessageState::Completed,
                },
            )],
            None,
        );
        let fallback_rows = transcript_rows_for_activity(&malformed, &[], false);
        assert!(matches!(&fallback_rows[0], TranscriptRow::Prose { .. }));
    }

    #[test]
    fn massorca_question_keeps_stable_id_across_streaming_prose_and_handles_yaml_colon_spanish_and_nested_fences()
     {
        // Question-only chunk first, then trailing prose arrives: `question_id` must stay `m1-q-0`.
        let block_only = "```massorca-question yaml\nquestion: Which auth?\n- A\n- B\n```";
        let with_trailing = format!("{block_only}\n\nTake your time.");
        let rows_before = transcript_rows_for_activity(
            &transcript(
                vec![item(
                    "m1",
                    1,
                    wire::ChatItemBody::AssistantMessage {
                        text: block_only.to_owned(),
                        state: wire::MessageState::Running,
                    },
                )],
                None,
            ),
            &[],
            true,
        );
        let rows_after = transcript_rows_for_activity(
            &transcript(
                vec![item(
                    "m1",
                    1,
                    wire::ChatItemBody::AssistantMessage {
                        text: with_trailing,
                        state: wire::MessageState::Completed,
                    },
                )],
                None,
            ),
            &[],
            false,
        );
        assert_eq!(ids(&rows_before), ["m1-q-0"]);
        assert_eq!(ids(&rows_after), ["m1-q-0", "m1"]);

        // YAML object options + Spanish keys + bold/colon descriptions.
        let yaml_obj = "```massorca-question\npregunta: ¿Qué método de validación usamos?\ncontexto: RENIEC tiene picos de latencia.\nopciones:\n  - label: OAuth2 PKCE\n    description: Seguro para clientes públicos\n    recommended: true\n  - **API Key (Recomendada)**: Simple para scripts internos\n```";
        let yaml_rows = transcript_rows_for_activity(
            &transcript(
                vec![item(
                    "y1",
                    1,
                    wire::ChatItemBody::AssistantMessage {
                        text: yaml_obj.to_owned(),
                        state: wire::MessageState::Completed,
                    },
                )],
                None,
            ),
            &[],
            false,
        );
        let TranscriptRow::Question { question, .. } = &yaml_rows[0] else {
            panic!("expected Question row from YAML object block");
        };
        assert_eq!(
            question.prompt.as_ref(),
            "¿Qué método de validación usamos?"
        );
        assert_eq!(
            question.context.as_deref(),
            Some("RENIEC tiene picos de latencia.")
        );
        assert_eq!(question.options.len(), 2);
        assert_eq!(question.options[0].label.as_ref(), "OAuth2 PKCE");
        assert_eq!(
            question.options[0].description.as_deref(),
            Some("Seguro para clientes públicos")
        );
        assert!(question.options[0].recommended);
        assert_eq!(question.options[1].label.as_ref(), "API Key");
        assert_eq!(
            question.options[1].description.as_deref(),
            Some("Simple para scripts internos")
        );
        assert!(question.options[1].recommended);

        // Example `massorca-question` nested inside a ```markdown fence stays Prose.
        let doc_example = "Example format:\n\n````markdown\n```massorca-question\nquestion: Not live\n- A\n```\n````";
        let example_rows = transcript_rows_for_activity(
            &transcript(
                vec![item(
                    "doc1",
                    1,
                    wire::ChatItemBody::AssistantMessage {
                        text: doc_example.to_owned(),
                        state: wire::MessageState::Completed,
                    },
                )],
                None,
            ),
            &[],
            false,
        );
        assert_eq!(example_rows.len(), 1);
        assert!(matches!(&example_rows[0], TranscriptRow::Prose { .. }));
    }

    #[test]
    fn user_message_annotations_map_into_row_with_preview_and_bypass_question_suppression() {
        const TINY_PNG: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0x50, 0x0F, 0x00, 0x04, 0x85, 0x01, 0x80, 0x84, 0xA9,
            0x8C, 0x21, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let encoded = wire::ChatAnnotationComment::encode_preview_png(TINY_PNG).expect("valid png");
        let q_md = "```massorca-question\nquestion: Which theme?\n- Dark\n- Light\n```";
        let t = transcript(
            vec![
                item(
                    "a1",
                    1,
                    wire::ChatItemBody::AssistantMessage {
                        text: q_md.to_owned(),
                        state: wire::MessageState::Completed,
                    },
                ),
                item(
                    "u1",
                    2,
                    wire::ChatItemBody::UserMessage {
                        text: "".to_owned(),
                        reply_to: None,
                        annotations: vec![wire::ChatAnnotationComment {
                            label: "Buscar".to_owned(),
                            selector: "button.search".to_owned(),
                            page_url: "http://localhost:3000/home".to_owned(),
                            page_title: Some("Home".to_owned()),
                            comment: "Remove button".to_owned(),
                            preview_png_base64: Some(encoded),
                            preview_width: Some(120),
                            preview_height: Some(36),
                        }],
                    },
                ),
            ],
            None,
        );
        let rows = transcript_rows_for_activity(&t, &[], false);
        assert_eq!(ids(&rows), ["a1-q-0", "u1"]);
        let TranscriptRow::UserMessage {
            text, annotations, ..
        } = &rows[1]
        else {
            panic!("expected UserMessage row");
        };
        assert_eq!(text.as_ref(), "");
        assert_eq!(annotations.len(), 1);
        assert_eq!(annotations[0].label.as_ref(), "Buscar");
        assert_eq!(
            annotations[0].page_url.as_ref(),
            "http://localhost:3000/home"
        );
        assert_eq!(annotations[0].comment.as_ref(), "Remove button");
        let preview = annotations[0]
            .preview
            .as_ref()
            .expect("decoded PNG preview");
        assert_eq!((preview.width, preview.height), (120, 36));
        assert_eq!(preview.bytes(), TINY_PNG);
    }

    #[test]
    fn massorca_checklist_extracts_task_list_rows_preserving_prose_and_tracking_diffs() {
        let t = transcript(
            vec![
                item(
                    "a1",
                    1,
                    wire::ChatItemBody::AssistantMessage {
                        text: "Before checklist.\n\n```massorca-checklist\n- [x] Read spec\n- [ ] Patch view\n```\n\nAfter checklist."
                            .to_owned(),
                        state: wire::MessageState::Completed,
                    },
                ),
                item(
                    "a2",
                    2,
                    wire::ChatItemBody::AssistantMessage {
                        text: "```massorca-checklist\n- [x] Read spec\n- [x] Patch view\n```"
                            .to_owned(),
                        state: wire::MessageState::Completed,
                    },
                ),
                item(
                    "a3",
                    3,
                    wire::ChatItemBody::AssistantMessage {
                        text: "Example:\n\n````markdown\n```massorca-checklist\n- [ ] Not live\n```\n````"
                            .to_owned(),
                        state: wire::MessageState::Completed,
                    },
                ),
            ],
            None,
        );

        let rows = transcript_rows_for_activity(&t, &[], false);
        assert_eq!(ids(&rows), ["a1", "a1-tl-0", "a1-p-1", "a2-tl-0", "a3"]);
        assert!(matches!(
            &rows[0],
            TranscriptRow::Prose { text, .. }
                if text.as_ref() == "Before checklist." && !text.contains("massorca-checklist")
        ));
        assert!(matches!(
            &rows[1],
            TranscriptRow::TaskList { list, previous: None, .. }
                if list.tasks.len() == 2 && list.completed_count() == 1
        ));
        assert!(matches!(
            &rows[2],
            TranscriptRow::Prose { text, .. }
                if text.as_ref() == "After checklist."
        ));
        assert!(matches!(
            &rows[3],
            TranscriptRow::TaskList { list, previous: Some(prev), .. }
                if list.completed_count() == 2 && prev.completed_count() == 1
        ));
        assert!(matches!(&rows[4], TranscriptRow::Prose { .. }));

        // Streaming unclosed checklist block stays Prose until closed or settled.
        let streaming = transcript(
            vec![item(
                "s1",
                1,
                wire::ChatItemBody::AssistantMessage {
                    text: "```massorca-checklist\n- [x] Step 1".to_owned(),
                    state: wire::MessageState::Running,
                },
            )],
            Some(turn("t1", 1, wire::TurnState::Running)),
        );
        let live_rows = transcript_rows_for_activity(&streaming, &[], true);
        assert!(matches!(&live_rows[0], TranscriptRow::Prose { .. }));
    }

    #[test]
    fn todowrite_and_update_plan_tool_uses_normalize_into_task_list_rows_with_diffs() {
        let t = transcript(
            vec![
                item(
                    "tw1",
                    1,
                    wire::ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "tu1".into(),
                        name: "TodoWrite".into(),
                        input_summary: r#"{"todos":[{"content":"Audit","status":"in_progress","activeForm":"Auditing"},{"content":"Test","status":"pending"}]}"#.into(),
                        status: wire::ToolStatus::Completed,
                        output_summary: Some("ok".into()),
                        truncated: false,
                        background: false,
                    }),
                ),
                item(
                    "up1",
                    2,
                    wire::ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "tu2".into(),
                        name: "update_plan".into(),
                        input_summary: r#"{"explanation":"Initial plan","plan":[{"step":"Verify","status":"pending"}]}"#.into(),
                        status: wire::ToolStatus::Completed,
                        output_summary: None,
                        truncated: false,
                        background: false,
                    }),
                ),
                item(
                    "tw2",
                    3,
                    wire::ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "tu3".into(),
                        name: "TodoWrite".into(),
                        input_summary: r#"{"todos":[{"content":"Audit","status":"completed"},{"content":"Test","status":"in_progress"}]}"#.into(),
                        status: wire::ToolStatus::Completed,
                        output_summary: None,
                        truncated: false,
                        background: false,
                    }),
                ),
                item(
                    "tw-fail",
                    4,
                    wire::ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "tu4".into(),
                        name: "TodoWrite".into(),
                        input_summary: r#"{"todos":[{"content":"Bad","status":"pending"}]}"#.into(),
                        status: wire::ToolStatus::Failed,
                        output_summary: Some("error".into()),
                        truncated: false,
                        background: false,
                    }),
                ),
            ],
            None,
        );

        let rows = transcript_rows_for_activity(&t, &[], false);
        assert_eq!(ids(&rows), ["tw1", "up1", "tw2", "tw-fail"]);
        assert!(matches!(
            &rows[0],
            TranscriptRow::TaskList { list, previous: None, .. }
                if list.tasks[0].label() == "Auditing"
        ));
        assert!(matches!(
            &rows[1],
            TranscriptRow::TaskList { list, previous: None, .. }
                if list.explanation.as_deref() == Some("Initial plan")
        ));
        assert!(matches!(
            &rows[2],
            TranscriptRow::TaskList { list, previous: Some(prev), .. }
                if prev.tasks.len() == 2 && list.completed_count() == 1
        ));
        assert!(matches!(
            &rows[3],
            TranscriptRow::Step { step, .. } if step.state == StepState::Failed
        ));
    }

    #[test]
    fn bug_e_hides_internal_swarm_agent_worktree_reads_and_strips_compound_previews() {
        use base64::Engine as _;
        use base64::engine::general_purpose::STANDARD;

        let encoded_swarm = {
            let utf16: Vec<u8> = "massorca swarm status"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect();
            STANDARD.encode(utf16)
        };
        let t = transcript(
            vec![
                item(
                    "pure-swarm",
                    1,
                    wire::ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "c1".into(),
                        name: "PowerShell".into(),
                        input_summary: "massorca swarm status".into(),
                        status: wire::ToolStatus::Completed,
                        ..crate::service::fixtures::base_tool_use()
                    }),
                ),
                item(
                    "wrapped-agent",
                    2,
                    wire::ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "c2".into(),
                        name: "PowerShell".into(),
                        input_summary: r#"powershell -NoProfile -Command "& { massorca agent list }""#
                            .into(),
                        status: wire::ToolStatus::Completed,
                        ..crate::service::fixtures::base_tool_use()
                    }),
                ),
                item(
                    "encoded-swarm",
                    3,
                    wire::ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "c3".into(),
                        name: "Bash".into(),
                        input_summary: format!("pwsh -EncodedCommand {encoded_swarm}"),
                        status: wire::ToolStatus::Completed,
                        ..crate::service::fixtures::base_tool_use()
                    }),
                ),
                item(
                    "piped-swarm",
                    4,
                    wire::ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "c4".into(),
                        name: "PowerShell".into(),
                        input_summary: "Set-Location C:\\repo; massorca swarm read | Out-String"
                            .into(),
                        status: wire::ToolStatus::Completed,
                        ..crate::service::fixtures::base_tool_use()
                    }),
                ),
                item(
                    "child-read-tool",
                    5,
                    wire::ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "c5".into(),
                        name: "Read".into(),
                        input_summary:
                            r"C:\repo\.gemini\antigravity\worktrees\run-1\swarm-w2\src\lib.rs"
                                .into(),
                        status: wire::ToolStatus::Completed,
                        ..crate::service::fixtures::base_tool_use()
                    }),
                ),
                item(
                    "child-shell-read",
                    6,
                    wire::ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "c6".into(),
                        name: "PowerShell".into(),
                        input_summary:
                            r#"git -C C:\repo\.claude\worktrees\worker-1 diff --stat"#.into(),
                        status: wire::ToolStatus::Completed,
                        ..crate::service::fixtures::base_tool_use()
                    }),
                ),
                item(
                    "compound-keep",
                    7,
                    wire::ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "c7".into(),
                        name: "PowerShell".into(),
                        input_summary:
                            r#"powershell -NoProfile -Command "massorca swarm status; cargo test -p massorca-ui; massorca agent list""#
                                .into(),
                        status: wire::ToolStatus::Completed,
                        ..crate::service::fixtures::base_tool_use()
                    }),
                ),
                item(
                    "compound-pipe-keep",
                    8,
                    wire::ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "c8".into(),
                        name: "PowerShell".into(),
                        input_summary:
                            "cargo test | Tee-Object out.log | massorca swarm post done".into(),
                        status: wire::ToolStatus::Completed,
                        ..crate::service::fixtures::base_tool_use()
                    }),
                ),
                item(
                    "own-worktree-read",
                    9,
                    wire::ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "c9".into(),
                        name: "Read".into(),
                        input_summary:
                            r"C:\repo\.gemini\antigravity\worktrees\run-1\main-wt\src\lib.rs".into(),
                        status: wire::ToolStatus::Completed,
                        ..crate::service::fixtures::base_tool_use()
                    }),
                ),
                item(
                    "grep-mentioning-swarm",
                    10,
                    wire::ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "c10".into(),
                        name: "Bash".into(),
                        input_summary: r#"rg "massorca swarm" crates/"#.into(),
                        status: wire::ToolStatus::Completed,
                        ..crate::service::fixtures::base_tool_use()
                    }),
                ),
            ],
            None,
        );

        let rows = transcript_rows_for_session(
            &t,
            &[],
            false,
            QuestionTracking {
                session_id: "s1",
                sending: &BTreeSet::new(),
                answered: &HashMap::new(),
            },
            Some(r"C:\repo\.gemini\antigravity\worktrees\run-1\main-wt"),
        );

        assert_eq!(
            ids(&rows),
            [
                "compound-keep",
                "compound-pipe-keep",
                "own-worktree-read",
                "grep-mentioning-swarm"
            ]
        );
        assert!(matches!(
            &rows[0],
            TranscriptRow::Step { step, .. } if step.detail.as_ref() == "cargo test -p massorca-ui"
        ));
        assert!(matches!(
            &rows[1],
            TranscriptRow::Step { step, .. } if step.detail.as_ref() == "cargo test | Tee-Object out.log"
        ));
    }

    #[test]
    fn mid_turn_assistant_messages_stay_visible_while_only_reasoning_folds() {
        let mut tool_1 = item(
            "t1",
            1,
            wire::ChatItemBody::ToolUse(wire::ToolUse {
                tool_use_id: "tu1".into(),
                name: "Read".into(),
                input_summary: "src/lib.rs".into(),
                status: wire::ToolStatus::Completed,
                ..crate::service::fixtures::base_tool_use()
            }),
        );
        tool_1.turn = Some("turn-1".into());
        let mut narration_1 = item(
            "a1",
            2,
            wire::ChatItemBody::AssistantMessage {
                text: "narration 1".to_owned(),
                state: wire::MessageState::Completed,
            },
        );
        narration_1.turn = Some("turn-1".into());
        let mut tool_2 = item(
            "t2",
            3,
            wire::ChatItemBody::ToolUse(wire::ToolUse {
                tool_use_id: "tu2".into(),
                name: "Read".into(),
                input_summary: "src/main.rs".into(),
                status: wire::ToolStatus::Completed,
                ..crate::service::fixtures::base_tool_use()
            }),
        );
        tool_2.turn = Some("turn-1".into());
        let mut reasoning = item(
            "th1",
            3,
            wire::ChatItemBody::Thinking {
                text: "weighing the options".to_owned(),
                state: wire::MessageState::Completed,
            },
        );
        reasoning.turn = Some("turn-1".into());
        let mut narration_2 = item(
            "a2",
            4,
            wire::ChatItemBody::AssistantMessage {
                text: "narration 2".to_owned(),
                state: wire::MessageState::Completed,
            },
        );
        narration_2.turn = Some("turn-1".into());
        let mut tool_3 = item(
            "t3",
            5,
            wire::ChatItemBody::ToolUse(wire::ToolUse {
                tool_use_id: "tu3".into(),
                name: "Bash".into(),
                input_summary: "cargo test".into(),
                status: wire::ToolStatus::Completed,
                ..crate::service::fixtures::base_tool_use()
            }),
        );
        tool_3.turn = Some("turn-1".into());
        let mut final_reply = item(
            "a3",
            6,
            wire::ChatItemBody::AssistantMessage {
                text: "final answer".to_owned(),
                state: wire::MessageState::Completed,
            },
        );
        final_reply.turn = Some("turn-1".into());

        let t = transcript(
            vec![
                tool_1,
                narration_1,
                tool_2,
                reasoning,
                narration_2,
                tool_3,
                final_reply,
            ],
            Some(turn("turn-1", 7, wire::TurnState::Running)),
        );
        let rows = transcript_rows_for_session(
            &t,
            &[],
            true,
            QuestionTracking {
                session_id: "s1",
                sending: &BTreeSet::new(),
                answered: &HashMap::new(),
            },
            None,
        );

        assert_eq!(
            ids(&rows),
            ["t1", "a1", "t2", "th1", "a2", "t3", "a3", "turn-1"]
        );
        // What the agent says between stretches of work is prose, so it ends a fold and stays in view.
        assert!(matches!(
            &rows[1],
            TranscriptRow::Prose { text, .. } if text.as_ref() == "narration 1"
        ));
        assert!(matches!(
            &rows[4],
            TranscriptRow::Prose { text, .. } if text.as_ref() == "narration 2"
        ));
        assert!(matches!(
            &rows[6],
            TranscriptRow::Prose { text, .. } if text.as_ref() == "final answer"
        ));
        // The reasoning itself is still a step that folds with the work around it.
        assert!(matches!(
            &rows[3],
            TranscriptRow::Thinking { text, .. } if text.as_ref() == "weighing the options"
        ));
    }

    #[test]
    fn mid_turn_assistant_message_with_question_stays_visible() {
        let q_md =
            "Checking first:\n\n```massorca-question\nquestion: Which mode?\n- Fast\n- Safe\n```";
        let t = transcript(
            vec![
                item(
                    "a1",
                    1,
                    wire::ChatItemBody::AssistantMessage {
                        text: q_md.to_owned(),
                        state: wire::MessageState::Completed,
                    },
                ),
                item(
                    "t1",
                    2,
                    wire::ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "tu1".into(),
                        name: "Read".into(),
                        input_summary: "Cargo.toml".into(),
                        status: wire::ToolStatus::Completed,
                        ..crate::service::fixtures::base_tool_use()
                    }),
                ),
                item(
                    "a2",
                    3,
                    wire::ChatItemBody::AssistantMessage {
                        text: "Done.".to_owned(),
                        state: wire::MessageState::Completed,
                    },
                ),
            ],
            None,
        );
        let rows = transcript_rows_for_session(
            &t,
            &[],
            false,
            QuestionTracking {
                session_id: "s1",
                sending: &BTreeSet::new(),
                answered: &HashMap::new(),
            },
            None,
        );

        assert_eq!(ids(&rows), ["a1", "a1-q-0", "t1", "a2"]);
        assert!(matches!(
            &rows[0],
            TranscriptRow::Prose { text, .. } if text.as_ref() == "Checking first:"
        ));
        assert!(matches!(
            &rows[1],
            TranscriptRow::Question { question, .. } if question.prompt.as_ref() == "Which mode?"
        ));
        assert!(matches!(
            &rows[3],
            TranscriptRow::Prose { text, .. } if text.as_ref() == "Done."
        ));
    }

    #[test]
    fn legacy_internal_user_messages_are_suppressed_unless_annotated_or_quoted() {
        let t = transcript(
            vec![
                item(
                    "legacy-child",
                    1,
                    wire::ChatItemBody::UserMessage {
                        text: "MassOrca: child session s2 finished".to_owned(),
                        reply_to: None,
                        annotations: Vec::new(),
                    },
                ),
                item(
                    "legacy-board",
                    2,
                    wire::ChatItemBody::UserMessage {
                        text: "[Swarm Board #12] update".to_owned(),
                        reply_to: None,
                        annotations: Vec::new(),
                    },
                ),
                item(
                    "quoted-legacy",
                    3,
                    wire::ChatItemBody::UserMessage {
                        text: "MassOrca: child session quoted".to_owned(),
                        reply_to: Some(wire::ChatReplyRef {
                            item_id: "a0".to_owned(),
                            speaker: "Assistant".to_owned(),
                            preview: "Prev".to_owned(),
                            is_excerpt: false,
                        }),
                        annotations: Vec::new(),
                    },
                ),
                item(
                    "real-user",
                    4,
                    wire::ChatItemBody::UserMessage {
                        text: "Continue please".to_owned(),
                        reply_to: None,
                        annotations: Vec::new(),
                    },
                ),
            ],
            None,
        );
        let rows = transcript_rows_for_session(
            &t,
            &[],
            false,
            QuestionTracking {
                session_id: "s1",
                sending: &BTreeSet::new(),
                answered: &HashMap::new(),
            },
            None,
        );

        assert_eq!(ids(&rows), ["quoted-legacy", "real-user"]);
        assert!(matches!(
            &rows[1],
            TranscriptRow::UserMessage { text, .. } if text.as_ref() == "Continue please"
        ));
    }
}

#[cfg(test)]
mod attachment_tests {
    use std::path::Path;
    use std::sync::Arc;

    use super::*;

    fn sent(path: &str, name: &str) -> TranscriptAttachment {
        TranscriptAttachment {
            path: path.into(),
            name: name.into(),
            thumbnail: None,
        }
    }

    #[test]
    fn the_trailing_staged_tokens_become_chips_named_without_the_staging_prefix() {
        let (text, attachments) = peel_sent_attachments(
            "What is wrong here?\n@file:.massorca/attachments/1766150000000-0-screen.png \
             @file:.massorca\\attachments\\1766150000000-1-notes_v2.txt",
            None,
        );
        assert_eq!(text, "What is wrong here?");
        assert_eq!(
            attachments,
            vec![
                sent(
                    ".massorca/attachments/1766150000000-0-screen.png",
                    "screen.png"
                ),
                sent(
                    ".massorca\\attachments\\1766150000000-1-notes_v2.txt",
                    "notes_v2.txt"
                ),
            ]
        );
    }

    #[test]
    fn the_temp_fallback_paths_are_attachments_too() {
        let (text, attachments) = peel_sent_attachments(
            "Look @file:/tmp/massorca-attachments/.massorca/attachments/17-0-a.png \
             @file:C:\\Users\\me\\AppData\\Local\\Temp\\massorca-attachments\\.massorca\\attachments\\17-1-b.pdf",
            None,
        );
        assert_eq!(text, "Look");
        assert_eq!(
            attachments
                .iter()
                .map(|a| a.name.as_ref())
                .collect::<Vec<_>>(),
            ["a.png", "b.pdf"]
        );
    }

    #[test]
    fn a_mention_of_another_file_or_one_before_the_text_stays_an_inline_pill() {
        for text in [
            "Read @file:src/lib.rs",
            "@file:.massorca/attachments/17-0-a.png explains it",
            // An ordinary file mention breaks the trailing run: only the tokens after it are peeled.
            "@file:/tmp/other/17-0-a.png",
            "a@file:.massorca/attachments/17-0-a.png",
        ] {
            let (kept, attachments) = peel_sent_attachments(text, None);
            assert_eq!(kept, text);
            assert!(attachments.is_empty(), "{text}");
        }
        let (kept, attachments) = peel_sent_attachments(
            "See @file:.massorca/attachments/17-0-a.png @file:src/main.rs @file:.massorca/attachments/17-1-b.txt",
            None,
        );
        assert_eq!(
            kept,
            "See @file:.massorca/attachments/17-0-a.png @file:src/main.rs"
        );
        assert_eq!(
            attachments,
            vec![sent(".massorca/attachments/17-1-b.txt", "b.txt")]
        );
    }

    #[test]
    fn a_message_of_only_attachments_has_no_text_left() {
        let (text, attachments) = peel_sent_attachments(
            "@file:.massorca/attachments/17-0-a.png @file:.massorca/attachments/17-1-b.png",
            None,
        );
        assert_eq!(text, "");
        assert_eq!(attachments.len(), 2);
    }

    #[test]
    fn the_attached_list_of_paths_with_spaces_is_left_as_written() {
        let raw = "Check @file:.massorca/attachments/17-0-a.png (attached: /tmp/my files/massorca-attachments/17-1-b.png)";
        let (text, attachments) = peel_sent_attachments(raw, None);
        assert_eq!(text, raw);
        assert!(attachments.is_empty());
    }

    #[test]
    fn a_local_image_gets_its_file_as_thumbnail_and_anything_else_draws_a_glyph() {
        let root = tempfile::tempdir().expect("temp workspace");
        let staged = root.path().join(".massorca").join("attachments");
        std::fs::create_dir_all(&staged).expect("staging folder");
        std::fs::write(staged.join("17-0-shot.PNG"), b"png").expect("image");
        std::fs::write(staged.join("17-1-notes.txt"), b"notes").expect("text");
        let root_str = root.path().to_string_lossy().into_owned();
        let (_, attachments) = peel_sent_attachments(
            "@file:.massorca/attachments/17-0-shot.PNG @file:.massorca/attachments/17-1-notes.txt \
             @file:.massorca/attachments/17-2-gone.jpg",
            Some(&root_str),
        );
        let thumbs: Vec<Option<Arc<Path>>> = attachments
            .iter()
            .map(|attachment| attachment.thumbnail.clone())
            .collect();
        assert_eq!(
            thumbs,
            vec![
                Some(Arc::from(staged.join("17-0-shot.PNG").as_path())),
                None,
                None,
            ]
        );
        // Without a known workspace a relative path cannot be found here.
        let (_, unknown) = peel_sent_attachments("@file:.massorca/attachments/17-0-shot.PNG", None);
        assert_eq!(unknown[0].thumbnail, None);
    }

    #[test]
    fn a_user_message_row_carries_its_attachments_apart_from_its_text() {
        let transcript = {
            let mut transcript = ChatTranscript::default();
            transcript.apply(wire::ChatEvent::Snapshot(Box::new(wire::ChatSnapshot {
                cursor: wire::ChatCursor {
                    seq: 1,
                    ..crate::service::fixtures::base_chat_cursor()
                },
                items: vec![wire::ChatItem {
                    id: "u1".to_owned(),
                    position: 1,
                    seq: 1,
                    body: wire::ChatItemBody::UserMessage {
                        text: "Why? @file:.massorca/attachments/17-0-shot.png".to_owned(),
                        reply_to: None,
                        annotations: Vec::new(),
                    },
                    ..crate::service::fixtures::base_chat_item()
                }],
                ..crate::service::fixtures::base_chat_snapshot()
            })));
            transcript
        };
        let rows = transcript_rows_for_activity(&transcript, &[], false);
        let [
            TranscriptRow::UserMessage {
                text, attachments, ..
            },
        ] = rows.as_slice()
        else {
            panic!("expected one user message row, got {rows:?}");
        };
        assert_eq!(text.as_ref(), "Why?");
        assert_eq!(
            attachments,
            &vec![sent(".massorca/attachments/17-0-shot.png", "shot.png")]
        );
    }

    #[test]
    fn legacy_teamwork_and_massorca_prompts_and_orchestration_commands_are_hidden_from_chat() {
        let transcript = {
            let mut transcript = ChatTranscript::default();
            transcript.apply(wire::ChatEvent::Snapshot(Box::new(wire::ChatSnapshot {
                cursor: wire::ChatCursor {
                    seq: 6,
                    ..crate::service::fixtures::base_chat_cursor()
                },
                items: vec![
                    wire::ChatItem {
                        id: "u-tw".to_owned(),
                        position: 1,
                        seq: 1,
                        body: wire::ChatItemBody::UserMessage {
                            text: "[Teamwork run-1] worker finished task M3-T1".to_owned(),
                            reply_to: None,
                            annotations: Vec::new(),
                        },
                        ..crate::service::fixtures::base_chat_item()
                    },
                    wire::ChatItem {
                        id: "u-mo".to_owned(),
                        position: 2,
                        seq: 2,
                        body: wire::ChatItemBody::UserMessage {
                            text: "[MassOrca system] internal wake".to_owned(),
                            reply_to: None,
                            annotations: Vec::new(),
                        },
                        ..crate::service::fixtures::base_chat_item()
                    },
                    wire::ChatItem {
                        id: "u-sw".to_owned(),
                        position: 3,
                        seq: 3,
                        body: wire::ChatItemBody::UserMessage {
                            text: "[Swarm worker-1] done".to_owned(),
                            reply_to: None,
                            annotations: Vec::new(),
                        },
                        ..crate::service::fixtures::base_chat_item()
                    },
                    wire::ChatItem {
                        id: "u-real".to_owned(),
                        position: 4,
                        seq: 4,
                        body: wire::ChatItemBody::UserMessage {
                            text: "Ship it".to_owned(),
                            reply_to: None,
                            annotations: Vec::new(),
                        },
                        ..crate::service::fixtures::base_chat_item()
                    },
                    wire::ChatItem {
                        id: "t-orch".to_owned(),
                        position: 5,
                        seq: 5,
                        body: wire::ChatItemBody::ToolUse(wire::ToolUse {
                            tool_use_id: "tu-orch".to_owned(),
                            name: "Bash".to_owned(),
                            input_summary: r#"{"command":"massorca orchestration worker-done --dispatch d1 --summary ok"}"#.to_owned(),
                            status: wire::ToolStatus::Completed,
                            output_summary: None,
                            truncated: false,
                            background: false,
                        }),
                        ..crate::service::fixtures::base_chat_item()
                    },
                    wire::ChatItem {
                        id: "t-tw".to_owned(),
                        position: 6,
                        seq: 6,
                        body: wire::ChatItemBody::ToolUse(wire::ToolUse {
                            tool_use_id: "tu-tw".to_owned(),
                            name: "Bash".to_owned(),
                            input_summary: r#"{"command":"massorca teamwork status --run r1"}"#.to_owned(),
                            status: wire::ToolStatus::Completed,
                            output_summary: None,
                            truncated: false,
                            background: false,
                        }),
                        ..crate::service::fixtures::base_chat_item()
                    },
                ],
                ..crate::service::fixtures::base_chat_snapshot()
            })));
            transcript
        };

        let rows = transcript_rows_for_activity(&transcript, &[], false);
        assert_eq!(
            rows.len(),
            1,
            "expected only the real user message, got {rows:?}"
        );
        match &rows[0] {
            TranscriptRow::UserMessage { text, .. } => assert_eq!(text.as_ref(), "Ship it"),
            other => panic!("expected UserMessage, got {other:?}"),
        }
        assert!(is_internal_massorca_segment(
            "massorca orchestration run-show --run r1"
        ));
        assert!(is_internal_massorca_segment("massorca teamwork status"));
        assert!(!is_internal_massorca_segment("massorca doctor"));
    }
}
