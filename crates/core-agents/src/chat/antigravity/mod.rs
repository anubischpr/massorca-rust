//! The adapter of Antigravity's ACP stdio dialect (`agy acp`).
//!
//! `agy acp` speaks Agent Client Protocol (JSON-RPC 2.0 over newline-delimited JSON on stdin/stdout):
//!
//! - [`launch`]: launch flags, `initialize`, `session/new` or `session/resume`, and `session/prompt`.
//! - [`updates`]: `session/update` notifications (text/thinking chunks, tool calls, diffs, plans, usage).
//! - [`requests`]: `session/request_permission` requests and `session/cancel` interrupts.

mod launch;
mod requests;
mod updates;

use std::collections::{HashMap, HashSet};

use massorca_protocol::methods::agents::Outcome;
use massorca_protocol::methods::chat::{ChatItemBody, NoticeLevel, ToolUse, TurnState};
use serde_json::{Value, json};

use self::launch::SessionPlan;
use super::adapter::{ApprovalAnswer, ChatAdapter, JournalOp, PromptImage};
use super::claude::{bounded, bounded_name};
use crate::kind::PermissionModeDecl;

/// The name a kind's `chat.adapter` gives this dialect.
pub const ADAPTER_NAME: &str = "antigravity-acp";

/// Outbound JSON-RPC requests tracked by id so responses can be dispatched accurately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sent {
    Initialize,
    OpenSession,
    Prompt,
    SetMode,
    SetModel,
    SetConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Session {
    Opening,
    Open(String),
    Failed,
}

#[derive(Debug, Clone)]
struct QueuedPrompt {
    text: String,
    images: Vec<PromptImage>,
}

#[derive(Debug, Clone)]
struct Tool {
    item: ToolUse,
}

#[derive(Debug, Clone)]
struct Request {
    id: Value,
    allow_once: Option<String>,
    allow_always: Option<String>,
    reject_once: Option<String>,
    reject_always: Option<String>,
}

/// Antigravity's ACP stdio adapter. One instance per live chat run.
#[derive(Debug)]
pub struct AntigravityAdapter {
    plan: SessionPlan,
    run: String,
    session: Session,
    next_id: u64,
    sent: HashMap<u64, Sent>,
    waiting: Vec<QueuedPrompt>,
    prompt_in_flight: bool,
    interrupted: bool,
    cancel_wanted: bool,
    turn_seq: u64,
    next_item: u64,
    message_key: Option<String>,
    thinking_key: Option<String>,
    seen: HashSet<String>,
    tools: HashMap<String, Tool>,
    requests: HashMap<String, Request>,
    available_modes: HashSet<String>,
    /// Client-side bypass state, tracked separately from `plan.mode` so server-pushed
    /// `current_mode_update` notifications can never turn off bypass auto-approval.
    bypass: bool,
    pending_modes: HashMap<u64, (Option<String>, bool)>,
    warned: HashSet<String>,
    instructions: Option<String>,
    instructions_sent: bool,
}

impl Default for AntigravityAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl AntigravityAdapter {
    pub fn new() -> Self {
        Self {
            plan: SessionPlan::default(),
            run: uuid::Uuid::now_v7().simple().to_string(),
            session: Session::Opening,
            next_id: 0,
            sent: HashMap::new(),
            waiting: Vec::new(),
            prompt_in_flight: false,
            interrupted: false,
            cancel_wanted: false,
            turn_seq: 0,
            next_item: 0,
            message_key: None,
            thinking_key: None,
            seen: HashSet::new(),
            tools: HashMap::new(),
            requests: HashMap::new(),
            available_modes: HashSet::new(),
            bypass: false,
            pending_modes: HashMap::new(),
            warned: HashSet::new(),
            instructions: None,
            instructions_sent: false,
        }
    }

    fn apply_instructions(&mut self, text: &str) -> String {
        if self.instructions_sent {
            return text.to_owned();
        }
        self.instructions_sent = true;
        let Some(instructions) = self.instructions.take() else {
            return text.to_owned();
        };
        if text.is_empty() {
            format!("[MassOrca system instructions: {instructions}]")
        } else {
            format!("[MassOrca system instructions: {instructions}]\n\n{text}")
        }
    }

    fn send(&mut self, kind: Sent, method: &str, params: Value) -> Vec<u8> {
        self.next_id += 1;
        self.sent.insert(self.next_id, kind);
        launch::request(self.next_id, method, params)
    }

    fn other_session(&self, params: &Value) -> bool {
        match (&self.session, text_of(&params["sessionId"])) {
            (Session::Open(ours), Some(theirs)) => ours != theirs,
            _ => false,
        }
    }

    fn end_of_turn(&mut self) {
        self.prompt_in_flight = false;
        self.interrupted = false;
        self.message_key = None;
        self.thinking_key = None;
        self.seen.clear();
        self.tools.clear();
    }

    fn send_next_prompt(&mut self) -> Vec<JournalOp> {
        if self.session == Session::Opening || self.prompt_in_flight || self.waiting.is_empty() {
            return Vec::new();
        }
        let queued = self.waiting.remove(0);
        if self.session == Session::Failed {
            return vec![JournalOp::EndTurn {
                state: TurnState::Completed,
                outcome: Some(Outcome::Failure),
            }];
        }
        let Session::Open(session_id) = &self.session else {
            return Vec::new();
        };
        let session_id = session_id.clone();
        let prompt_text = self.apply_instructions(&queued.text);
        self.turn_seq += 1;
        self.prompt_in_flight = true;
        self.interrupted = false;
        let bytes = self.send(
            Sent::Prompt,
            "session/prompt",
            launch::prompt_params(&session_id, &prompt_text, &queued.images),
        );
        vec![JournalOp::Send { bytes }]
    }

    fn response(&mut self, message: &Value) -> Vec<JournalOp> {
        let Some(sent) = message["id"].as_u64().and_then(|id| self.sent.remove(&id)) else {
            return Vec::new();
        };
        let refused = !message["error"].is_null();
        let result = &message["result"];
        match (sent, refused) {
            (Sent::Initialize, false) => {
                let (method, params) = launch::open_session(&self.plan);
                let bytes = self.send(Sent::OpenSession, method, params);
                vec![JournalOp::Send { bytes }]
            }
            (Sent::OpenSession, false) => self.session_opened(result),
            (Sent::Initialize | Sent::OpenSession, true) => {
                let reason = error_message(message);
                self.session_failed(format!("Antigravity could not open the session: {reason}"))
            }
            (Sent::Prompt, false) => self.prompt_finished(result),
            (Sent::Prompt, true) => self.prompt_failed(error_message(message)),
            (Sent::SetMode | Sent::SetModel | Sent::SetConfig, true) => {
                if sent == Sent::SetMode
                    && let Some((previous_mode, previous_bypass)) = message["id"]
                        .as_u64()
                        .and_then(|id| self.pending_modes.remove(&id))
                    && self.pending_modes.is_empty()
                {
                    self.plan.mode = previous_mode;
                    self.bypass = previous_bypass;
                }
                vec![notice(
                    NoticeLevel::Warning,
                    format!(
                        "Antigravity refused an option change: {}",
                        error_message(message)
                    ),
                )]
            }
            (Sent::SetMode | Sent::SetModel | Sent::SetConfig, false) => {
                if sent == Sent::SetMode
                    && let Some(id) = message["id"].as_u64()
                {
                    self.pending_modes.remove(&id);
                }
                Vec::new()
            }
        }
    }

    fn session_opened(&mut self, result: &Value) -> Vec<JournalOp> {
        let Some(session_id) = text_of(&result["sessionId"]).map(str::to_owned) else {
            return self
                .session_failed("Antigravity did not name the session it opened.".to_owned());
        };
        if let Some(expected) = self.plan.resume.as_deref()
            && expected != session_id
        {
            return self.session_failed(
                "Antigravity opened another session than the one asked to resume.".to_owned(),
            );
        }
        for mode in result["modes"]["availableModes"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if let Some(id) = text_of(&mode["id"]) {
                self.available_modes.insert(id.to_owned());
            }
        }
        if self.plan.mode.is_none()
            && let Some(current) = text_of(&result["modes"]["currentModeId"])
        {
            self.plan.mode = Some(current.to_owned());
        }
        self.session = Session::Open(session_id.clone());
        let mut ops = vec![JournalOp::LearnRef {
            agent_ref: session_id.clone(),
        }];
        let mut outbound = Vec::new();
        if let Some(mode) = self.plan.mode.clone()
            && self.available_modes.contains(&mode)
        {
            outbound.extend(self.send(
                Sent::SetMode,
                "session/set_mode",
                json!({ "sessionId": session_id, "modeId": mode }),
            ));
        }
        if let Some(model) = self.plan.model.clone() {
            outbound.extend(self.send(
                Sent::SetModel,
                "session/set_model",
                json!({ "sessionId": session_id, "modelId": model }),
            ));
        }
        if let Some(effort) = self.plan.effort.clone()
            && !self
                .plan
                .model
                .as_deref()
                .is_some_and(|model| model.starts_with("gemini-pro-orchestrator"))
            && let Some(config_id) = effort_config_id(&result["configOptions"])
        {
            outbound.extend(self.send(
                Sent::SetConfig,
                "session/set_config_option",
                json!({ "sessionId": session_id, "configId": config_id, "value": effort }),
            ));
        }
        if std::mem::take(&mut self.cancel_wanted) {
            self.waiting.clear();
            outbound.extend(launch::notification(
                "session/cancel",
                json!({ "sessionId": session_id }),
            ));
        }
        if !outbound.is_empty() {
            ops.push(JournalOp::Send { bytes: outbound });
        }
        ops.extend(self.send_next_prompt());
        ops
    }

    fn session_failed(&mut self, text: String) -> Vec<JournalOp> {
        self.session = Session::Failed;
        let mut ops = vec![notice(NoticeLevel::Error, text)];
        if !std::mem::take(&mut self.waiting).is_empty() {
            ops.push(JournalOp::EndTurn {
                state: TurnState::Completed,
                outcome: Some(Outcome::Failure),
            });
        }
        ops
    }

    fn prompt_finished(&mut self, result: &Value) -> Vec<JournalOp> {
        let was_interrupted = self.interrupted;
        self.end_of_turn();
        let mut ops = Vec::new();
        if !was_interrupted {
            let reason = result["stopReason"].as_str().unwrap_or("end_turn");
            let end = match reason {
                "cancelled" => JournalOp::EndTurn {
                    state: TurnState::Interrupted,
                    outcome: Some(Outcome::Cancelled),
                },
                "refusal" => {
                    ops.push(notice(
                        NoticeLevel::Error,
                        "Antigravity declined the request.",
                    ));
                    JournalOp::EndTurn {
                        state: TurnState::Completed,
                        outcome: Some(Outcome::Failure),
                    }
                }
                _ => JournalOp::EndTurn {
                    state: TurnState::Completed,
                    outcome: Some(Outcome::Success),
                },
            };
            ops.push(end);
        }
        ops.extend(self.send_next_prompt());
        ops
    }

    fn prompt_failed(&mut self, reason: String) -> Vec<JournalOp> {
        let was_interrupted = self.interrupted;
        self.end_of_turn();
        let mut ops = Vec::new();
        if !was_interrupted {
            ops.push(notice(
                NoticeLevel::Error,
                format!("Antigravity could not complete the turn: {reason}"),
            ));
            ops.push(JournalOp::EndTurn {
                state: TurnState::Completed,
                outcome: Some(Outcome::Failure),
            });
        }
        ops.extend(self.send_next_prompt());
        ops
    }

    fn supports_live_mode(&self, mode_id: &str) -> bool {
        matches!(
            mode_id,
            "auto" | "accept-edits" | "plan" | "default" | "always-proceed"
        ) || self.available_modes.contains(mode_id)
    }

    pub(super) fn is_bypass_mode(&self) -> bool {
        self.bypass
    }

    fn queue_or_send_prompt(&mut self, text: &str, images: &[PromptImage]) -> Vec<u8> {
        if self.session == Session::Opening || self.prompt_in_flight {
            self.waiting.push(QueuedPrompt {
                text: text.to_owned(),
                images: images.to_vec(),
            });
            return Vec::new();
        }
        if self.session == Session::Failed {
            self.waiting.push(QueuedPrompt {
                text: text.to_owned(),
                images: images.to_vec(),
            });
            return Vec::new();
        }
        let Session::Open(session_id) = &self.session else {
            return Vec::new();
        };
        let session_id = session_id.clone();
        let prompt_text = self.apply_instructions(text);
        self.turn_seq += 1;
        self.prompt_in_flight = true;
        self.interrupted = false;
        self.send(
            Sent::Prompt,
            "session/prompt",
            launch::prompt_params(&session_id, &prompt_text, images),
        )
    }
}

fn effort_config_id(config_options: &Value) -> Option<String> {
    config_options.as_array()?.iter().find_map(|opt| {
        let id = text_of(&opt["id"])?;
        let category = opt["category"].as_str().unwrap_or_default();
        if category == "thought_level"
            || id.contains("effort")
            || id.contains("thinking")
            || id.contains("reasoning")
        {
            Some(id.to_owned())
        } else {
            None
        }
    })
}

fn error_message(message: &Value) -> String {
    bounded(text_of(&message["error"]["message"]).unwrap_or("no reason given")).0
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

fn line_of(value: &Value) -> Vec<u8> {
    let mut bytes = value.to_string().into_bytes();
    bytes.push(b'\n');
    bytes
}

impl ChatAdapter for AntigravityAdapter {
    fn launch_args(&mut self, planned: Vec<String>) -> Vec<String> {
        let (args, plan) = launch::plan(planned);
        if self.instructions.is_none() {
            self.instructions = plan.instructions.clone();
        }
        self.bypass = plan.bypass;
        self.plan = plan;
        args
    }

    fn set_instructions(&mut self, instructions: String) {
        if !instructions.is_empty() {
            self.instructions = Some(instructions);
            self.instructions_sent = false;
        }
    }

    fn opening(&mut self) -> Vec<u8> {
        self.send(Sent::Initialize, "initialize", launch::initialize_params())
    }

    fn encode_prompt(&mut self, text: &str) -> Vec<u8> {
        self.queue_or_send_prompt(text, &[])
    }

    fn encode_prompt_with_images(&mut self, text: &str, images: &[PromptImage]) -> Option<Vec<u8>> {
        Some(self.queue_or_send_prompt(text, images))
    }

    fn carries_images(&self) -> bool {
        true
    }

    /// ACP serves one `session/prompt` at a time and offers no call that adds input to a running one: this adapter holds
    /// a prompt sent mid-turn until the running prompt answers, so such messages wait in MassOrca's queue instead
    /// (decision 0263).
    fn live_input(&self) -> bool {
        false
    }

    fn translate(&mut self, line: &str) -> Vec<JournalOp> {
        if line.trim().is_empty() {
            return Vec::new();
        }
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return vec![notice(
                NoticeLevel::Warning,
                "A line from the agent could not be read.",
            )];
        };
        let method = message["method"].as_str();
        let has_id = !message["id"].is_null();
        match (method, has_id) {
            (Some(method), true) => self.server_request(method, &message),
            (Some("session/update"), false) => self.session_update(&message["params"]),
            (Some(other), false) => {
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
            (None, true) => self.response(&message),
            (None, false) => vec![notice(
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
        self.waiting.clear();
        self.message_key = None;
        self.thinking_key = None;
        self.seen.clear();
        self.tools.clear();
        if self.prompt_in_flight {
            self.interrupted = true;
        }
        match &self.session {
            Session::Open(session_id) => {
                bytes.extend(launch::notification(
                    "session/cancel",
                    json!({ "sessionId": session_id }),
                ));
            }
            Session::Opening => {
                self.cancel_wanted = true;
            }
            Session::Failed => {}
        }
        Some(bytes)
    }

    fn encode_set_mode(&mut self, mode: &PermissionModeDecl) -> Option<Vec<u8>> {
        if !self.supports_live_mode(&mode.id) {
            return None;
        }
        let target_bypass = mode.bypass || mode.id == "always-proceed";
        match &self.session {
            Session::Opening => {
                self.plan.mode = Some(mode.id.clone());
                self.bypass = target_bypass;
                Some(Vec::new())
            }
            Session::Open(session_id) => {
                if self.available_modes.contains(&mode.id) {
                    let session_id = session_id.clone();
                    let previous_mode = self.plan.mode.replace(mode.id.clone());
                    let previous_bypass = std::mem::replace(&mut self.bypass, target_bypass);
                    let bytes = self.send(
                        Sent::SetMode,
                        "session/set_mode",
                        json!({ "sessionId": session_id, "modeId": mode.id }),
                    );
                    self.pending_modes
                        .insert(self.next_id, (previous_mode, previous_bypass));
                    Some(bytes)
                } else if target_bypass {
                    // Bypass mode (e.g. `always-proceed`) is enforced via `--dangerously-skip-permissions`
                    // and client-side auto-approval; avoid sending an unknown `session/set_mode`.
                    self.plan.mode = Some(mode.id.clone());
                    self.bypass = true;
                    Some(Vec::new())
                } else {
                    None
                }
            }
            Session::Failed => None,
        }
    }
}

#[cfg(test)]
mod tests;
