//! Messages of an orchestration Run (`orchestration.send`, `check`, `reply` and `inbox`, capability
//! `orchestration-messages/1`, CLI-13, decision 0194). A message goes to the Run's coordinator or to one of its tasks;
//! a reply goes back to the session that wrote the message it answers. A run's messages are sent as its own session,
//! so a request never names its sender; an owner's client sends as the coordinator.
//!
//! Every mutation takes the optional `request_id` of decision 0190. `dispatch` and `worker_done` are accepted by the wire
//! but refused until dispatch settlement exists (AUTO-16, AUTO-17).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Params: [`MessageSendParams`]. Result: [`MessageSent`].
pub const MESSAGE_SEND: &str = "orchestration.send";
/// Params: [`MessageCheckParams`]. Result: [`MessageCheck`]. Marks the messages it returns read.
pub const MESSAGE_CHECK: &str = "orchestration.check";
/// Params: [`MessageReplyParams`]. Result: [`MessageSent`].
pub const MESSAGE_REPLY: &str = "orchestration.reply";
/// Params: [`MessageInboxParams`]. Result: [`MessageInbox`]. Coordinator only; it marks nothing read.
pub const MESSAGE_INBOX: &str = "orchestration.inbox";

/// The sender and recipient word of a Run's coordinator.
pub const COORDINATOR: &str = "coordinator";

/// The longest `payload`, as JSON text, in bytes.
pub const MAX_PAYLOAD_BYTES: usize = 65_536;

/// The type of a message (AUTO-18). A value this build does not know decodes as `Unknown` and is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrchestrationMessageKind {
    Status,
    Dispatch,
    WorkerDone,
    MergeReady,
    Escalation,
    Handoff,
    DecisionGate,
    Question,
    Heartbeat,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

impl OrchestrationMessageKind {
    /// The nine types, in the order the docs list them.
    pub const ALL: [Self; 9] = [
        Self::Status,
        Self::Dispatch,
        Self::WorkerDone,
        Self::MergeReady,
        Self::Escalation,
        Self::Handoff,
        Self::DecisionGate,
        Self::Question,
        Self::Heartbeat,
    ];

    /// The stored and wire word.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Dispatch => "dispatch",
            Self::WorkerDone => "worker_done",
            Self::MergeReady => "merge_ready",
            Self::Escalation => "escalation",
            Self::Handoff => "handoff",
            Self::DecisionGate => "decision_gate",
            Self::Question => "question",
            Self::Heartbeat => "heartbeat",
            Self::Unknown => "unknown",
        }
    }
}

/// How urgent a message is. `normal` when the request names none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrchestrationPriority {
    #[default]
    Normal,
    High,
    Urgent,
    /// A value from a newer peer that this build does not know; refused as a new priority.
    #[serde(other)]
    Unknown,
}

impl OrchestrationPriority {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::High => "high",
            Self::Urgent => "urgent",
            Self::Unknown => "unknown",
        }
    }
}

/// Who a message is addressed to: the coordinator, a task of the Run, or the session a reply answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageAddressKind {
    Coordinator,
    Task,
    Session,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

/// Params of `orchestration.send`. `run` names the Run; without it the Run is the one the calling terminal is bound to.
/// `to` is `coordinator` or a task id of the Run. `from` is refused for a run and, for an owner, may only be `coordinator`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageSendParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    pub to: String,
    #[serde(rename = "type")]
    pub kind: OrchestrationMessageKind,
    pub subject: String,
    pub body: String,
    #[serde(default)]
    pub priority: OrchestrationPriority,
    /// The thread the message joins: a thread id of the Run, or new when none is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// Params of `orchestration.check`: the caller's unread messages, which it then marks read.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MessageCheckParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// Params of `orchestration.reply`: answers the message `message`, on its thread, to the session or coordinator that
/// wrote it. The caller must be the message's recipient.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageReplyParams {
    pub message: String,
    pub body: String,
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<OrchestrationMessageKind>,
    #[serde(default)]
    pub priority: OrchestrationPriority,
    /// Defaults to `Re:` and the answered subject.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// Params of `orchestration.inbox`: the coordinator's view of its Run. `to` shows the messages of one recipient only.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MessageInboxParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

/// One message. `from` is `coordinator` or the sending session; `to` is the coordinator, a task id or a session id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrchestrationMessage {
    pub id: String,
    pub run_id: String,
    pub from: String,
    pub to: String,
    pub to_kind: MessageAddressKind,
    #[serde(rename = "type")]
    pub kind: OrchestrationMessageKind,
    pub priority: OrchestrationPriority,
    pub subject: String,
    pub body: String,
    pub thread: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    pub read: bool,
    pub created_at_ms: i64,
}

/// Result of `orchestration.send` and `orchestration.reply`. `repeated` is true when the request id had taken effect
/// before; `message` is then the first call's message. It is absent, and `record_gone` true, when a reset has removed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageSent {
    pub request_id: String,
    pub repeated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<OrchestrationMessage>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub record_gone: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Result of `orchestration.check`: the messages this call marked read, oldest first. A repeated request id answers with
/// the same messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageCheck {
    pub request_id: String,
    pub repeated: bool,
    pub run_id: String,
    pub messages: Vec<OrchestrationMessage>,
}

/// Result of `orchestration.inbox`, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageInbox {
    pub run_id: String,
    pub messages: Vec<OrchestrationMessage>,
}
