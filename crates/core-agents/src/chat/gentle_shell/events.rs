//! Pi RPC session events: streaming assistant/thinking updates, tool execution, usage, compaction, and turn end.

use massorca_protocol::methods::agents::Outcome;
use massorca_protocol::methods::chat::{
    ChatItemBody, DiffStatus, MessageState, NoticeLevel, TokenUsage, ToolStatus, ToolUse, TurnState,
};
use serde_json::Value;

use super::{GentleShellAdapter, ToolEntry, notice, text_of};
use crate::chat::adapter::JournalOp;
use crate::chat::claude::{bounded, bounded_name};
use crate::kind::valid_option_value;

/// Pi session events that carry no journal items.
const SKIPPED_EVENTS: &[&str] = &[
    "turn_start",
    "turn_end",
    "agent_end",
    "queue_update",
    "entry_appended",
    "session_info_changed",
    "bash_execution_update",
    "summarization_retry_scheduled",
    "summarization_retry_attempt_start",
    "summarization_retry_finished",
];

fn tool_key(run: &str, id: &str) -> String {
    format!("tool:{run}:{id}")
}

fn format_args(args: &Value) -> String {
    if args.is_null() {
        return String::new();
    }
    if let Some(cmd) = text_of(&args["command"]) {
        return cmd.to_owned();
    }
    if let Some(path) = text_of(&args["path"]) {
        return path.to_owned();
    }
    if let Some(text) = text_of(args) {
        return text.to_owned();
    }
    let raw = args.to_string();
    if raw == "{}" { String::new() } else { raw }
}

fn result_text(result: &Value) -> Option<String> {
    if result.is_null() {
        return None;
    }
    if let Some(text) = text_of(result) {
        return Some(text.to_owned());
    }
    let parts: Vec<&str> = result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| text_of(&part["text"]))
        .collect();
    if !parts.is_empty() {
        return Some(parts.join("\n"));
    }
    text_of(&result["error"]).map(str::to_owned)
}

impl GentleShellAdapter {
    /// Handles a Pi RPC session event record.
    pub(super) fn event(&mut self, event_type: &str, record: &Value) -> Vec<JournalOp> {
        if SKIPPED_EVENTS.contains(&event_type) {
            return Vec::new();
        }
        match event_type {
            "agent_start" => {
                self.turn_open = true;
                self.interrupted = false;
                self.turn_failed = false;
                self.turn_seq += 1;
                self.blocks.clear();
                self.tools.clear();
                Vec::new()
            }
            "message_start" => {
                let role = record["message"]["role"].as_str().unwrap_or_default();
                self.assistant_active = role == "assistant";
                if self.assistant_active {
                    self.message_seq += 1;
                    self.blocks.clear();
                }
                Vec::new()
            }
            "message_update" => self.message_update(record),
            "message_end" => self.message_end(record),
            "tool_execution_start" => self.tool_start(record),
            "tool_execution_update" => self.tool_update(record),
            "tool_execution_end" => self.tool_end(record),
            "agent_settled" => self.agent_settled(record),
            "thinking_level_changed" => {
                let effort = text_of(&record["thinkingLevel"])
                    .or_else(|| text_of(&record["thinking_level"]))
                    .or_else(|| text_of(&record["level"]))
                    .filter(|level| valid_option_value(level))
                    .map(str::to_owned);
                match effort {
                    Some(effort) => vec![JournalOp::LearnOptions {
                        model: None,
                        effort: Some(effort),
                        overwrite: true,
                    }],
                    None => Vec::new(),
                }
            }
            "compaction_start" => vec![notice(NoticeLevel::Info, "Compacting the conversation.")],
            "compaction_end" => {
                if record["aborted"].as_bool() == Some(true) {
                    Vec::new()
                } else if let Some(err) = text_of(&record["errorMessage"]) {
                    vec![notice(NoticeLevel::Warning, bounded(err).0)]
                } else {
                    vec![notice(NoticeLevel::Info, "The conversation was compacted.")]
                }
            }
            "auto_retry_start" => {
                let attempt = record["attempt"].as_u64();
                let max = record["maxAttempts"].as_u64();
                let text = match (attempt, max) {
                    (Some(a), Some(m)) => {
                        format!("The model request failed; retrying (attempt {a} of {m}).")
                    }
                    _ => "The model request failed; retrying.".to_owned(),
                };
                vec![notice(NoticeLevel::Warning, text)]
            }
            "auto_retry_end" => {
                if record["success"].as_bool() == Some(false) {
                    self.turn_failed = true;
                    let text = text_of(&record["finalError"])
                        .map(|msg| bounded(msg).0)
                        .unwrap_or_else(|| "The model request failed after retries.".to_owned());
                    vec![notice(NoticeLevel::Error, text)]
                } else {
                    Vec::new()
                }
            }
            "extension_error" => {
                let text = text_of(&record["error"])
                    .map(|msg| bounded(msg).0)
                    .unwrap_or_else(|| "An extension reported an error.".to_owned());
                vec![notice(NoticeLevel::Warning, text)]
            }
            other => {
                let name = bounded_name(other);
                if self.warned.insert(name.clone()) {
                    vec![notice(
                        NoticeLevel::Warning,
                        format!("A message of a kind MassOrca does not know was skipped ({name})."),
                    )]
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn block_key(&self, index: u64, thinking: bool) -> String {
        let prefix = if thinking { "thought" } else { "msg" };
        format!(
            "{prefix}:{}:{}:{}:{index}",
            self.run, self.turn_seq, self.message_seq
        )
    }

    fn message_update(&mut self, record: &Value) -> Vec<JournalOp> {
        let mut ops = Vec::new();
        let ev = &record["assistantMessageEvent"];
        let index = ev["contentIndex"].as_u64().unwrap_or(0);
        match ev["type"].as_str() {
            Some("text_start") => {
                let key = self.block_key(index, false);
                self.blocks.insert(key.clone(), false);
                ops.push(JournalOp::Add {
                    key: Some(key),
                    parent: None,
                    body: ChatItemBody::AssistantMessage {
                        text: String::new(),
                        state: MessageState::Running,
                    },
                });
            }
            Some("text_delta") => {
                if let Some(delta) = text_of(&ev["delta"]) {
                    let key = self.block_key(index, false);
                    if self.blocks.contains_key(&key) {
                        ops.push(JournalOp::Append {
                            key,
                            text: delta.to_owned(),
                        });
                    } else {
                        self.blocks.insert(key.clone(), false);
                        ops.push(JournalOp::Add {
                            key: Some(key),
                            parent: None,
                            body: ChatItemBody::AssistantMessage {
                                text: bounded(delta).0,
                                state: MessageState::Running,
                            },
                        });
                    }
                }
            }
            Some("text_end") => {
                if let Some(content) = ev["content"].as_str() {
                    let key = self.block_key(index, false);
                    let body = ChatItemBody::AssistantMessage {
                        text: bounded(content).0,
                        state: MessageState::Running,
                    };
                    if self.blocks.insert(key.clone(), false).is_some() {
                        ops.push(JournalOp::Replace { key, body });
                    } else if !content.is_empty() {
                        ops.push(JournalOp::Add {
                            key: Some(key),
                            parent: None,
                            body,
                        });
                    }
                }
            }
            Some("thinking_start") => {
                let key = self.block_key(index, true);
                self.blocks.insert(key.clone(), true);
                ops.push(JournalOp::Add {
                    key: Some(key),
                    parent: None,
                    body: ChatItemBody::Thinking {
                        text: String::new(),
                        state: MessageState::Running,
                    },
                });
            }
            Some("thinking_delta") => {
                if let Some(delta) = text_of(&ev["delta"]) {
                    let key = self.block_key(index, true);
                    if self.blocks.contains_key(&key) {
                        ops.push(JournalOp::Append {
                            key,
                            text: delta.to_owned(),
                        });
                    } else {
                        self.blocks.insert(key.clone(), true);
                        ops.push(JournalOp::Add {
                            key: Some(key),
                            parent: None,
                            body: ChatItemBody::Thinking {
                                text: bounded(delta).0,
                                state: MessageState::Running,
                            },
                        });
                    }
                }
            }
            Some("thinking_end") => {
                if let Some(content) = ev["content"].as_str() {
                    let key = self.block_key(index, true);
                    let body = ChatItemBody::Thinking {
                        text: bounded(content).0,
                        state: MessageState::Running,
                    };
                    if self.blocks.insert(key.clone(), true).is_some() {
                        ops.push(JournalOp::Replace { key, body });
                    } else if !content.is_empty() {
                        ops.push(JournalOp::Add {
                            key: Some(key),
                            parent: None,
                            body,
                        });
                    }
                }
            }
            _ => {}
        }
        ops
    }

    fn message_end(&mut self, record: &Value) -> Vec<JournalOp> {
        let message = &record["message"];
        if message["role"].as_str() != Some("assistant") {
            return Vec::new();
        }
        let mut ops = Vec::new();
        for (index, block) in message["content"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let index = index as u64;
            match block["type"].as_str() {
                Some("text") => {
                    let text = block["text"].as_str().unwrap_or_default();
                    let key = self.block_key(index, false);
                    let had = self.blocks.contains_key(&key);
                    if had || !text.is_empty() {
                        let body = ChatItemBody::AssistantMessage {
                            text: bounded(text).0,
                            state: MessageState::Completed,
                        };
                        ops.push(if had {
                            JournalOp::Replace { key, body }
                        } else {
                            JournalOp::Add {
                                key: Some(key),
                                parent: None,
                                body,
                            }
                        });
                    }
                }
                Some("thinking") => {
                    let text = block["thinking"].as_str().unwrap_or_default();
                    let key = self.block_key(index, true);
                    let had = self.blocks.contains_key(&key);
                    if had || !text.is_empty() {
                        let body = ChatItemBody::Thinking {
                            text: bounded(text).0,
                            state: MessageState::Completed,
                        };
                        ops.push(if had {
                            JournalOp::Replace { key, body }
                        } else {
                            JournalOp::Add {
                                key: Some(key),
                                parent: None,
                                body,
                            }
                        });
                    }
                }
                _ => {}
            }
        }
        if let Some(usage) = parse_usage(&message["usage"]) {
            ops.push(JournalOp::Usage { usage });
        }
        if message["stopReason"].as_str() == Some("error")
            && let Some(err) = text_of(&message["errorMessage"])
        {
            self.turn_failed = true;
            ops.push(notice(NoticeLevel::Error, bounded(err).0));
        }
        self.blocks.clear();
        self.assistant_active = false;
        ops
    }

    fn tool_start(&mut self, record: &Value) -> Vec<JournalOp> {
        let (Some(id), Some(name)) = (text_of(&record["toolCallId"]), text_of(&record["toolName"]))
        else {
            return Vec::new();
        };
        let (input_summary, truncated) = bounded(&format_args(&record["args"]));
        let background = tool_is_background(name, &record["args"]);
        let item = ToolUse {
            tool_use_id: id.to_owned(),
            name: bounded_name(name),
            input_summary,
            status: ToolStatus::Started,
            output_summary: None,
            truncated,
            background,
        };
        let key = tool_key(&self.run, id);
        self.tools.insert(
            id.to_owned(),
            ToolEntry {
                item: item.clone(),
                args: record["args"].clone(),
            },
        );
        vec![JournalOp::Add {
            key: Some(key),
            parent: None,
            body: ChatItemBody::ToolUse(item),
        }]
    }

    fn tool_update(&mut self, record: &Value) -> Vec<JournalOp> {
        let Some(id) = text_of(&record["toolCallId"]) else {
            return Vec::new();
        };
        let Some(entry) = self.tools.get_mut(id) else {
            return Vec::new();
        };
        entry.item.status = ToolStatus::Updated;
        if let Some(text) = result_text(&record["partialResult"]) {
            if output_indicates_background(&text) {
                entry.item.background = true;
            }
            let (summary, cut) = bounded(&text);
            entry.item.output_summary = Some(summary);
            entry.item.truncated |= cut;
        }
        vec![JournalOp::Replace {
            key: tool_key(&self.run, id),
            body: ChatItemBody::ToolUse(entry.item.clone()),
        }]
    }

    fn tool_end(&mut self, record: &Value) -> Vec<JournalOp> {
        let Some(id) = text_of(&record["toolCallId"]) else {
            return Vec::new();
        };
        let is_error = record["isError"].as_bool().unwrap_or(false);
        let mut entry = self.tools.remove(id).unwrap_or_else(|| ToolEntry {
            item: ToolUse {
                tool_use_id: id.to_owned(),
                name: bounded_name(text_of(&record["toolName"]).unwrap_or("tool")),
                input_summary: String::new(),
                status: ToolStatus::Started,
                output_summary: None,
                truncated: false,
                background: false,
            },
            args: Value::Null,
        });
        entry.item.status = if is_error {
            ToolStatus::Failed
        } else {
            ToolStatus::Completed
        };
        if let Some(text) = result_text(&record["result"]) {
            if output_indicates_background(&text) {
                entry.item.background = true;
            }
            let (summary, cut) = bounded(&text);
            entry.item.output_summary = Some(summary);
            entry.item.truncated |= cut;
        }
        let mut ops = vec![JournalOp::Replace {
            key: tool_key(&self.run, id),
            body: ChatItemBody::ToolUse(entry.item.clone()),
        }];
        if !is_error
            && matches!(entry.item.name.as_str(), "edit" | "write")
            && let Some(path) = text_of(&entry.args["path"])
        {
            let status = if entry.item.name == "write" {
                DiffStatus::Added
            } else {
                DiffStatus::Modified
            };
            let patch_raw = entry.args["newText"]
                .as_str()
                .or_else(|| entry.args["content"].as_str())
                .unwrap_or_default();
            let (patch, truncated) = bounded(patch_raw);
            ops.push(JournalOp::Add {
                key: Some(format!("diff:{}:{id}", self.run)),
                parent: None,
                body: ChatItemBody::Diff {
                    path: path.to_owned(),
                    status,
                    old_path: None,
                    patch,
                    truncated,
                },
            });
        }
        ops
    }

    fn agent_settled(&mut self, record: &Value) -> Vec<JournalOp> {
        let was_interrupted = self.interrupted;
        let failed = self.turn_failed;
        self.turn_open = false;
        self.interrupted = false;
        self.turn_failed = false;
        self.blocks.clear();
        self.tools.clear();
        if was_interrupted {
            return Vec::new();
        }
        let aborted = record["aborted"].as_bool().unwrap_or(false);
        vec![if aborted {
            JournalOp::EndTurn {
                state: TurnState::Interrupted,
                outcome: None,
            }
        } else {
            JournalOp::EndTurn {
                state: TurnState::Completed,
                outcome: Some(if failed {
                    Outcome::Failure
                } else {
                    Outcome::Success
                }),
            }
        }]
    }
}

fn parse_usage(usage: &Value) -> Option<TokenUsage> {
    if !usage.is_object() {
        return None;
    }
    let input = usage["input"].as_u64().unwrap_or(0);
    let output = usage["output"].as_u64().unwrap_or(0);
    let cached = usage["cacheRead"].as_u64().unwrap_or(0);
    let total = usage["totalTokens"]
        .as_u64()
        .unwrap_or(input + output + cached);
    if input == 0 && output == 0 && total == 0 {
        return None;
    }
    Some(TokenUsage {
        input_tokens: input,
        cached_input_tokens: cached,
        output_tokens: output,
        reasoning_output_tokens: 0,
        total_tokens: total,
    })
}

fn tool_is_background(name: &str, args: &Value) -> bool {
    let lower_name = name.trim().to_ascii_lowercase();
    let normalized = lower_name.strip_prefix("run ").unwrap_or(&lower_name);
    if matches!(
        normalized,
        "monitor"
            | "schedule"
            | "schedulewakeup"
            | "background"
            | "background_task"
            | "backgroundtask"
            | "run_background"
            | "start_background"
    ) {
        return true;
    }
    if args["background"].as_bool().unwrap_or(false)
        || args["run_in_background"].as_bool().unwrap_or(false)
        || args["isBackground"].as_bool().unwrap_or(false)
        || args["is_background"].as_bool().unwrap_or(false)
        || args["IsDaemon"].as_bool().unwrap_or(false)
        || args["isDaemon"].as_bool().unwrap_or(false)
        || args["WaitMsBeforeAsync"]
            .as_u64()
            .or_else(|| args["waitMsBeforeAsync"].as_u64())
            .or_else(|| args["wait_ms_before_async"].as_u64())
            .is_some_and(|ms| ms <= 1_000)
    {
        return true;
    }
    if matches!(normalized, "bash" | "shell" | "exec" | "run_command")
        && let Some(cmd) = args["command"]
            .as_str()
            .or_else(|| args["CommandLine"].as_str())
    {
        let trimmed = cmd.trim();
        let lower = trimmed.to_ascii_lowercase();
        return lower.contains("start-job")
            || lower.contains("start-process")
            || lower.starts_with("nohup ")
            || lower.contains(" nohup ")
            || (trimmed.ends_with('&') && !trimmed.ends_with("&&"));
    }
    false
}

fn output_indicates_background(output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    lower.contains("running in the background")
        || lower.contains("running in background")
        || lower.contains("running as a background task")
        || lower.contains("launched in background")
        || lower.contains("background task")
        || (lower.contains("task id") && lower.contains("task-"))
}
