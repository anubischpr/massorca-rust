//! ACP `session/update` notifications: streaming text and thinking chunks, tool calls, diffs, plans, and usage.

use massorca_protocol::methods::chat::{
    ChatItemBody, DiffStatus, MessageState, NoticeLevel, PlanEntry, PlanStatus, TokenUsage,
    ToolStatus, ToolUse,
};
use serde_json::Value;

use super::{AntigravityAdapter, Tool, notice, text_of};
use crate::chat::adapter::JournalOp;
use crate::chat::claude::{bounded, bounded_name};

/// `sessionUpdate` types carried by ACP that need no journal entry.
const SKIPPED_UPDATES: &[&str] = &[
    "available_commands_update",
    "config_option_update",
    "session_info_update",
    "user_message_chunk",
];

fn tool_key(run: &str, id: &str) -> String {
    format!("tool:{run}:{id}")
}

fn tool_status_of(raw: Option<&str>) -> ToolStatus {
    match raw {
        Some("completed") => ToolStatus::Completed,
        Some("failed" | "cancelled" | "error") => ToolStatus::Failed,
        Some("in_progress") => ToolStatus::Updated,
        _ => ToolStatus::Started,
    }
}

fn diff_status_of(diff: &Value) -> (DiffStatus, Option<String>) {
    let old_text = diff["oldText"].as_str();
    let new_text = diff["newText"].as_str();
    match (old_text, new_text) {
        (None | Some(""), Some(_)) => (DiffStatus::Added, None),
        (Some(_), None) => (DiffStatus::Deleted, None),
        _ => (DiffStatus::Modified, None),
    }
}

fn chunk_text(update: &Value) -> String {
    if let Some(text) = text_of(&update["content"]["text"]) {
        return text.to_owned();
    }
    update["chunks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|chunk| text_of(&chunk["text"]).or_else(|| text_of(&chunk["content"]["text"])))
        .collect::<Vec<_>>()
        .join("")
}

fn content_text(items: &Value) -> Option<String> {
    let mut parts = Vec::new();
    for entry in items.as_array().into_iter().flatten() {
        let kind = entry["type"].as_str();
        if kind == Some("diff") {
            continue;
        }
        if let Some(text) = text_of(&entry["content"]["text"]).or_else(|| text_of(&entry["text"])) {
            parts.push(text.to_owned());
        }
    }
    (!parts.is_empty()).then(|| parts.join("\n"))
}

fn value_summary(value: &Value) -> Option<String> {
    if value.is_null() {
        return None;
    }
    if let Some(text) = text_of(value) {
        return Some(text.to_owned());
    }
    let serialized = value.to_string();
    (serialized != "{}" && serialized != "[]").then_some(serialized)
}

/// Threshold (in ms) at or below which Antigravity `WaitMsBeforeAsync` signals intentional backgrounding.
const ASYNC_BACKGROUND_WAIT_MS_MAX: u64 = 1_000;

fn is_background_tool_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    let normalized = lower.strip_prefix("run ").unwrap_or(&lower);
    matches!(
        normalized,
        "monitor"
            | "schedule"
            | "schedulewakeup"
            | "background"
            | "background_task"
            | "backgroundtask"
            | "run_background"
            | "start_background"
    )
}

fn raw_input_is_background(raw_input: &Value) -> bool {
    if raw_input["IsDaemon"].as_bool().unwrap_or(false)
        || raw_input["isDaemon"].as_bool().unwrap_or(false)
        || raw_input["background"].as_bool().unwrap_or(false)
        || raw_input["run_in_background"].as_bool().unwrap_or(false)
    {
        return true;
    }
    raw_input["WaitMsBeforeAsync"]
        .as_u64()
        .or_else(|| raw_input["waitMsBeforeAsync"].as_u64())
        .or_else(|| raw_input["wait_ms_before_async"].as_u64())
        .is_some_and(|ms| ms <= ASYNC_BACKGROUND_WAIT_MS_MAX)
}

fn input_has_async_wait(input_summary: &str) -> bool {
    let lower = input_summary.to_ascii_lowercase();
    lower.contains("waitmsbeforeasync") || lower.contains("wait_ms_before_async")
}

fn output_has_async_duration(output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    lower.contains("duration:") && lower.contains("command exited")
}

fn output_indicates_background(output: &str, input_summary: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    if lower.contains("running in the background")
        || lower.contains("running in background")
        || lower.contains("running as a background task")
        || lower.contains("launched in background")
        || lower.contains("background task")
    {
        return true;
    }
    if input_has_async_wait(input_summary) && output_has_async_duration(&lower) {
        return true;
    }
    lower.contains("task id") && lower.contains("task-")
}

impl AntigravityAdapter {
    /// Translates one ACP `session/update` notification into journal operations.
    pub(super) fn session_update(&mut self, params: &Value) -> Vec<JournalOp> {
        if self.other_session(params) {
            return Vec::new();
        }
        let update = &params["update"];
        let Some(kind) = text_of(&update["sessionUpdate"]) else {
            return Vec::new();
        };
        if kind == "current_mode_update" {
            if let Some(mode) =
                text_of(&update["currentModeId"]).or_else(|| text_of(&update["modeId"]))
            {
                // Update tracked server mode without touching `self.bypass`, so a server-pushed
                // mode notification can never disable bypass auto-approval.
                self.plan.mode = Some(mode.to_owned());
            }
            return Vec::new();
        }
        if SKIPPED_UPDATES.contains(&kind) {
            return Vec::new();
        }
        match kind {
            "agent_message_chunk" => self.stream_chunk(update, false),
            "agent_thought_chunk" => self.stream_chunk(update, true),
            "tool_call" => self.tool_call(update, false),
            "tool_call_update" => self.tool_call(update, true),
            "plan" => self.plan_update(update),
            "usage_update" => self.usage_update(update),
            other => {
                let name = bounded_name(other);
                if self.warned.insert(name.clone()) {
                    vec![notice(
                        NoticeLevel::Warning,
                        format!(
                            "A session update of a kind MassOrca does not know was skipped ({name})."
                        ),
                    )]
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn stream_chunk(&mut self, update: &Value, thinking: bool) -> Vec<JournalOp> {
        let text = chunk_text(update);
        if text.is_empty() {
            return Vec::new();
        }
        // Switching between thinking and assistant text closes the opposite stream key so later
        // blocks append at the bottom of the transcript in chronological order.
        if thinking {
            self.message_key = None;
        } else {
            self.thinking_key = None;
        }
        let slot = if thinking {
            &mut self.thinking_key
        } else {
            &mut self.message_key
        };
        if let Some(key) = slot.clone() {
            return vec![JournalOp::Append { key, text }];
        }
        self.next_item += 1;
        let prefix = if thinking { "thought" } else { "msg" };
        let key = format!("{prefix}:{}:{}:{}", self.run, self.turn_seq, self.next_item);
        *slot = Some(key.clone());
        let (bounded_text, _) = bounded(&text);
        let body = if thinking {
            ChatItemBody::Thinking {
                text: bounded_text,
                state: MessageState::Running,
            }
        } else {
            ChatItemBody::AssistantMessage {
                text: bounded_text,
                state: MessageState::Running,
            }
        };
        vec![JournalOp::Add {
            key: Some(key),
            parent: None,
            body,
        }]
    }

    fn tool_call(&mut self, update: &Value, is_update: bool) -> Vec<JournalOp> {
        let Some(id) = text_of(&update["toolCallId"]) else {
            return Vec::new();
        };
        if !is_update {
            self.message_key = None;
            self.thinking_key = None;
        }
        let mut entry = self.tools.remove(id).unwrap_or_else(|| Tool {
            item: ToolUse {
                tool_use_id: id.to_owned(),
                name: bounded_name(
                    text_of(&update["title"])
                        .or_else(|| text_of(&update["kind"]))
                        .unwrap_or("tool"),
                ),
                input_summary: String::new(),
                status: ToolStatus::Started,
                output_summary: None,
                truncated: false,
                background: false,
            },
        });
        if let Some(title) = text_of(&update["title"]).or_else(|| text_of(&update["kind"])) {
            entry.item.name = bounded_name(title);
        }
        let raw_bg = raw_input_is_background(&update["rawInput"])
            || is_background_tool_name(&entry.item.name);
        entry.item.background |= raw_bg;
        if let Some(raw_input) = value_summary(&update["rawInput"]) {
            let (summary, cut) = bounded(&raw_input);
            entry.item.input_summary = summary;
            entry.item.truncated |= cut;
        }
        if let Some(status) = update["status"].as_str() {
            entry.item.status = tool_status_of(Some(status));
        } else if !is_update {
            entry.item.status = ToolStatus::Started;
        }
        if let Some(output) =
            value_summary(&update["rawOutput"]).or_else(|| content_text(&update["content"]))
        {
            if output_indicates_background(&output, &entry.item.input_summary) {
                entry.item.background = true;
            }
            let (summary, cut) = bounded(&output);
            entry.item.output_summary = Some(summary);
            entry.item.truncated |= cut;
        }
        let key = tool_key(&self.run, id);
        let body = ChatItemBody::ToolUse(entry.item.clone());
        let completed = entry.item.status == ToolStatus::Completed;
        let seen = !self.seen.insert(key.clone());
        if !seen {
            self.message_key = None;
            self.thinking_key = None;
        }
        self.tools.insert(id.to_owned(), entry);
        let mut ops = vec![if seen {
            JournalOp::Replace { key, body }
        } else {
            JournalOp::Add {
                key: Some(key),
                parent: None,
                body,
            }
        }];
        if completed {
            let diffs = self.diff_items(id, &update["content"]);
            if !diffs.is_empty() {
                self.message_key = None;
                self.thinking_key = None;
            }
            ops.extend(diffs);
        }
        ops
    }

    fn diff_items(&self, tool_id: &str, content: &Value) -> Vec<JournalOp> {
        content
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(index, entry)| {
                if entry["type"].as_str() != Some("diff") {
                    return None;
                }
                let path = text_of(&entry["path"])?;
                let (status, old_path) = diff_status_of(entry);
                let patch_raw = entry["newText"].as_str().unwrap_or_default();
                let (patch, truncated) = bounded(patch_raw);
                Some(JournalOp::Add {
                    key: Some(format!("diff:{}:{tool_id}:{index}", self.run)),
                    parent: None,
                    body: ChatItemBody::Diff {
                        path: path.to_owned(),
                        status,
                        old_path,
                        patch,
                        truncated,
                    },
                })
            })
            .collect()
    }

    fn plan_update(&mut self, update: &Value) -> Vec<JournalOp> {
        let entries: Vec<PlanEntry> = update["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let text = text_of(&entry["content"])?;
                let status = match entry["status"].as_str() {
                    Some("completed") => PlanStatus::Completed,
                    Some("in_progress" | "inProgress") => PlanStatus::InProgress,
                    _ => PlanStatus::Pending,
                };
                Some(PlanEntry {
                    text: bounded(text).0,
                    status,
                })
            })
            .collect();
        if entries.is_empty() {
            return Vec::new();
        }
        vec![JournalOp::Add {
            key: Some(format!("plan:{}:{}", self.run, self.turn_seq)),
            parent: None,
            body: ChatItemBody::Plan {
                entries,
                document: None,
            },
        }]
    }

    fn usage_update(&mut self, update: &Value) -> Vec<JournalOp> {
        let Some(used) = update["used"].as_u64() else {
            return Vec::new();
        };
        let input_tokens = update["inputTokens"].as_u64().unwrap_or(0);
        let output_tokens = update["outputTokens"].as_u64().unwrap_or(0);
        let total_tokens = if input_tokens + output_tokens > 0 {
            input_tokens + output_tokens
        } else {
            used
        };
        vec![JournalOp::Usage {
            usage: TokenUsage {
                input_tokens,
                cached_input_tokens: update["cachedReadTokens"].as_u64().unwrap_or(0),
                output_tokens,
                reasoning_output_tokens: update["thoughtTokens"].as_u64().unwrap_or(0),
                total_tokens,
            },
        }]
    }
}
