//! Local conversation history: the Claude Code and Codex conversations this machine kept, read from their session logs
//! (capability `history/1`, decision 0157). Read-only; nothing is written to the logs.

use serde::{Deserialize, Serialize};

use crate::methods::agents::AgentSession;

/// Params: [`HistoryListParams`]. Result: [`HistoryList`].
pub const LIST: &str = "history.list";
/// Params: [`HistoryShowParams`]. Result: [`HistoryShow`].
pub const SHOW: &str = "history.show";
/// Params: [`HistoryImportParams`]. Result: [`HistoryImportResult`].
pub const IMPORT: &str = "history.import";

/// Selects the conversations of one agent kind, such as `claude`; every kind with a reader when absent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// Result of `history.list`: the conversations, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryList {
    pub conversations: Vec<Conversation>,
    /// Set when a bound left logs or messages out: the newest conversations within the bounds are listed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// One conversation an agent kept on this machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conversation {
    /// `<kind>/<home>/<session>`: the id `history.show` takes.
    pub id: String,
    /// The agent kind, such as `claude` or `codex`.
    pub kind: String,
    /// Where its logs are: `default` (the vendor's usual folder), `profile` (the kind's credential home) or an account id.
    pub home: String,
    /// The title the vendor wrote when it did, else the first prompt, cut to one line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The working folder the conversation ran in, as its log records it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at_ms: Option<i64>,
    /// The prompts and replies that have text.
    pub message_count: u64,
}

/// Params of `history.show`: one conversation and the page of its messages to read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryShowParams {
    pub id: String,
    /// The index of the first message of the page; 0 when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    /// Messages in the page, at most 200; 50 when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// Result of `history.show`: the conversation, one page of its messages and how far the read went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryShow {
    pub conversation: Conversation,
    /// The page, in conversation order.
    pub messages: Vec<Message>,
    /// The messages counted in the log. A lower bound when `complete` is false.
    pub total_messages: u64,
    /// The offset of the next page, when messages remain after this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u64>,
    /// False when a bound stopped the read before the end of the log.
    pub complete: bool,
}

/// One message of a conversation: a prompt or a reply with text. Tool calls and results are not messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<i64>,
    /// The text was cut to the per-message bound.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// Who wrote a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
    /// A role this client does not know.
    #[serde(other)]
    Unknown,
}

/// Params of `history.import`: import a discovered conversation into a MassOrca workspace (decision 0246).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryImportParams {
    /// `<kind>/<home>/<session>`, as `history.list` returns it.
    pub id: String,
    /// Target workspace selector (id, name or path).
    pub workspace: String,
    /// Optional title override for the imported session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// Result of `history.import` (decision 0246).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryImportResult {
    /// The imported (or already existing, when `already_imported` is true) MassOrca session.
    pub session: AgentSession,
    /// True when `(workspace_id, imported_from)` already existed and was returned without duplicating.
    #[serde(default)]
    pub already_imported: bool,
    /// Number of conversation turns copied into MassOrca's journal during this call.
    pub imported_messages: u64,
    /// False when a read bound stopped the log scan before the end of the file.
    pub complete: bool,
}
