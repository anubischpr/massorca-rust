//! The adapter of Gentle Shell's Pi RPC dialect (`gentle-shell -- --mode rpc`).
//!
//! Gentle Shell forwards `--mode rpc` to Pi (`@earendil-works/pi-coding-agent`), reading JSONL commands on stdin and
//! emitting responses, session events, and extension UI records on stdout:
//!
//! - [`launch`]: launcher passthrough arguments, `GENTLE_SHELL_INTERACTIVE_HOST=1`, `get_state`, `prompt`, `abort`, and
//!   `/gentle:mode <id>`.
//! - [`events`]: streaming messages (`message_update`, `message_end`), tool executions (`tool_execution_*`), usage, and
//!   turn completion (`agent_settled`).
//! - [`requests`]: `extension_ui_request` dialogs (`confirm`, `select`) and notifications (`notify`).

mod events;
mod launch;
mod requests;

use std::collections::{HashMap, HashSet};

use massorca_protocol::methods::agents::Outcome;
use massorca_protocol::methods::chat::{ChatItemBody, NoticeLevel, ToolUse, TurnState};
use serde_json::Value;

use super::adapter::{ApprovalAnswer, ChatAdapter, JournalOp, PromptImage};
use super::claude::bounded;
use crate::kind::{PermissionModeDecl, valid_option_value};

/// The name a kind's `chat.adapter` gives this dialect.
pub const ADAPTER_NAME: &str = "gentle-shell-rpc";

const INIT_STATE_ID: &str = "massorca-init-state";

#[derive(Debug, Clone)]
struct ToolEntry {
    item: ToolUse,
    args: Value,
}

#[derive(Debug, Clone)]
enum Dialog {
    Confirm,
    Select {
        allow_once: Option<String>,
        allow_always: Option<String>,
        deny: Option<String>,
    },
}

#[derive(Debug, Clone)]
struct Request {
    raw_id: String,
    dialog: Dialog,
}

/// Gentle Shell's Pi RPC adapter. One instance per live chat run.
#[derive(Debug)]
pub struct GentleShellAdapter {
    run: String,
    next_id: u64,
    turn_open: bool,
    interrupted: bool,
    turn_failed: bool,
    assistant_active: bool,
    turn_seq: u64,
    message_seq: u64,
    blocks: HashMap<String, bool>,
    tools: HashMap<String, ToolEntry>,
    requests: HashMap<String, Request>,
    warned: HashSet<String>,
    active_mode: Option<String>,
    pending_mode_requests: HashMap<String, Option<String>>,
}

impl Default for GentleShellAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl GentleShellAdapter {
    pub fn new() -> Self {
        Self {
            run: uuid::Uuid::now_v7().simple().to_string(),
            next_id: 0,
            turn_open: false,
            interrupted: false,
            turn_failed: false,
            assistant_active: false,
            turn_seq: 0,
            message_seq: 0,
            blocks: HashMap::new(),
            tools: HashMap::new(),
            requests: HashMap::new(),
            warned: HashSet::new(),
            active_mode: None,
            pending_mode_requests: HashMap::new(),
        }
    }

    pub(super) fn is_bypass_mode(&self) -> bool {
        matches!(self.active_mode.as_deref(), Some("super-yolo" | "yolo"))
    }

    fn next_command_id(&mut self, prefix: &str) -> String {
        self.next_id += 1;
        format!("massorca-{prefix}-{}", self.next_id)
    }

    fn response(&mut self, record: &Value) -> Vec<JournalOp> {
        let id = record["id"].as_str().unwrap_or_default();
        let command = record["command"].as_str().unwrap_or_default();
        let success = record["success"].as_bool().unwrap_or(false);
        if id == INIT_STATE_ID && command == "get_state" {
            if success {
                if self.active_mode.is_none()
                    && let Some(mode) = text_of(&record["data"]["permissionMode"])
                        .or_else(|| text_of(&record["data"]["mode"]))
                        .filter(|mode| matches!(*mode, "normal" | "auto" | "yolo" | "super-yolo"))
                {
                    self.active_mode = Some(mode.to_owned());
                }
                let mut ops = Vec::new();
                if let Some(agent_ref) = text_of(&record["data"]["sessionId"])
                    .or_else(|| text_of(&record["data"]["sessionFile"]))
                {
                    ops.push(JournalOp::LearnRef {
                        agent_ref: agent_ref.to_owned(),
                    });
                }
                let model = state_model(&record["data"]["model"]);
                let effort = text_of(&record["data"]["thinkingLevel"])
                    .or_else(|| text_of(&record["data"]["thinking_level"]))
                    .filter(|level| valid_option_value(level))
                    .map(str::to_owned);
                if model.is_some() || effort.is_some() {
                    ops.push(JournalOp::LearnOptions {
                        model,
                        effort,
                        overwrite: false,
                    });
                }
                return ops;
            }
            return Vec::new();
        }
        let prev_mode = self.pending_mode_requests.remove(id);
        if !success {
            if let Some(previous) = prev_mode
                && self.pending_mode_requests.is_empty()
            {
                self.active_mode = previous;
            }
            let reason = bounded(text_of(&record["error"]).unwrap_or("command failed")).0;
            if command == "prompt" && !id.starts_with("massorca-mode-") {
                let mut ops = vec![notice(
                    NoticeLevel::Error,
                    format!("Gentle Shell refused the prompt: {reason}"),
                )];
                if !self.turn_open {
                    ops.push(JournalOp::EndTurn {
                        state: TurnState::Completed,
                        outcome: Some(Outcome::Failure),
                    });
                }
                return ops;
            }
            return vec![notice(
                NoticeLevel::Warning,
                format!("Gentle Shell reported an error: {reason}"),
            )];
        }
        Vec::new()
    }
}

fn notice(level: NoticeLevel, text: impl Into<String>) -> JournalOp {
    JournalOp::Add {
        key: None,
        parent: None,
        body: ChatItemBody::Notice {
            level,
            text: text.into(),
        },
    }
}

fn text_of(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.is_empty())
}

fn state_model(value: &Value) -> Option<String> {
    if let Some(id) = text_of(value).filter(|id| valid_option_value(id)) {
        return Some(id.to_owned());
    }
    let id = text_of(&value["id"])?;
    let candidate = match text_of(&value["provider"]) {
        Some(provider) if !id.contains('/') => format!("{provider}/{id}"),
        _ => id.to_owned(),
    };
    valid_option_value(&candidate).then_some(candidate)
}

fn line_of(value: &Value) -> Vec<u8> {
    let mut bytes = value.to_string().into_bytes();
    bytes.push(b'\n');
    bytes
}

impl ChatAdapter for GentleShellAdapter {
    fn launch_args(&mut self, planned: Vec<String>) -> Vec<String> {
        let mut tokens = planned.iter();
        while let Some(token) = tokens.next() {
            match token.as_str() {
                "--super-yolo" | "--dangerously-skip-permissions" => {
                    self.active_mode = Some("super-yolo".to_owned());
                }
                "--yolo" => {
                    self.active_mode = Some("yolo".to_owned());
                }
                "--mode" | "--permission-mode" => {
                    if let Some(val) = tokens.next()
                        && matches!(val.as_str(), "normal" | "auto" | "yolo" | "super-yolo")
                    {
                        self.active_mode = Some(val.clone());
                    }
                }
                _ => {
                    if let Some(val) = token
                        .strip_prefix("--mode=")
                        .or_else(|| token.strip_prefix("--permission-mode="))
                        && matches!(val, "normal" | "auto" | "yolo" | "super-yolo")
                    {
                        self.active_mode = Some(val.to_owned());
                    }
                }
            }
        }
        launch::launch_args(planned)
    }

    fn launch_env(&self) -> Vec<(String, String)> {
        launch::launch_env()
    }

    fn opening(&mut self) -> Vec<u8> {
        launch::get_state_command(INIT_STATE_ID)
    }

    fn encode_prompt(&mut self, text: &str) -> Vec<u8> {
        let id = self.next_command_id("prompt");
        launch::prompt_command(&id, text, &[], self.turn_open)
    }

    fn encode_prompt_with_images(&mut self, text: &str, images: &[PromptImage]) -> Option<Vec<u8>> {
        let id = self.next_command_id("prompt");
        Some(launch::prompt_command(&id, text, images, self.turn_open))
    }

    fn carries_images(&self) -> bool {
        true
    }

    /// A prompt sent while the agent runs goes out at once with `streamingBehavior: followUp`, which Pi keeps for when
    /// the running work is done; the run is not stopped (decision 0263).
    fn live_input(&self) -> bool {
        true
    }

    fn translate(&mut self, line: &str) -> Vec<JournalOp> {
        if line.trim().is_empty() {
            return Vec::new();
        }
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            return vec![notice(
                NoticeLevel::Warning,
                "A line from the agent could not be read.",
            )];
        };
        match record["type"].as_str() {
            Some("response") => self.response(&record),
            Some("extension_ui_request") => self.extension_ui_request(&record),
            Some(event_type) => self.event(event_type, &record),
            None => vec![notice(
                NoticeLevel::Warning,
                "A line from the agent could not be read.",
            )],
        }
    }

    fn encode_approval(&mut self, request_id: &str, answer: &ApprovalAnswer) -> Option<Vec<u8>> {
        self.answer_line(request_id, answer)
    }

    fn forget_request(&mut self, request_id: &str) {
        self.requests.remove(request_id);
    }

    fn encode_interrupt(&mut self) -> Option<Vec<u8>> {
        let mut bytes = self.cancel_requests();
        if self.turn_open {
            self.interrupted = true;
        }
        self.blocks.clear();
        self.tools.clear();
        let id = self.next_command_id("abort");
        bytes.extend(launch::abort_command(&id));
        Some(bytes)
    }

    fn encode_set_mode(&mut self, mode: &PermissionModeDecl) -> Option<Vec<u8>> {
        if !matches!(mode.id.as_str(), "normal" | "auto" | "yolo" | "super-yolo") {
            return None;
        }
        let id = self.next_command_id("mode");
        let previous = self.active_mode.replace(mode.id.clone());
        self.pending_mode_requests.insert(id.clone(), previous);
        Some(launch::mode_command(&id, &mode.id))
    }
}

#[cfg(test)]
mod tests;
