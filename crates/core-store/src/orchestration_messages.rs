//! Messages of an orchestration Run (CLI-13, decision 0194): one row per message, addressed to the coordinator, a task of
//! the Run, or the agent session that wrote to the coordinator and is answered back. Changes go through
//! [`Store::apply_orchestration_change`] with the request-id receipts of decision 0190; this module holds the row types
//! and the reads.

use rusqlite::{Row, params};

use crate::error::StoreError;
use crate::store::Store;

/// The sender of a message the Run's coordinator wrote, in the `sender` column and on the wire.
pub const COORDINATOR_SENDER: &str = "coordinator";

/// Who a message is for: the Run's coordinator, a task of the Run, or one agent session (a reply's target).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrchestrationRecipient {
    Coordinator,
    Task(String),
    Session(String),
}

impl OrchestrationRecipient {
    /// The `to_kind` column word.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Coordinator => "coordinator",
            Self::Task(_) => "task",
            Self::Session(_) => "session",
        }
    }

    /// The task or session id; empty for the coordinator.
    pub fn id(&self) -> &str {
        match self {
            Self::Coordinator => "",
            Self::Task(id) | Self::Session(id) => id,
        }
    }

    /// The recipient a sender word names: the coordinator, or the session that sent the message.
    pub fn of_sender(sender: &str) -> Self {
        if sender == COORDINATOR_SENDER {
            Self::Coordinator
        } else {
            Self::Session(sender.to_owned())
        }
    }

    fn from_columns(kind: &str, id: &str) -> Self {
        match kind {
            "task" => Self::Task(id.to_owned()),
            "session" => Self::Session(id.to_owned()),
            _ => Self::Coordinator,
        }
    }
}

/// One stored message. `kind` and `priority` are the words the table's CHECK accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestrationMessageRow {
    pub id: String,
    pub run_id: String,
    pub sender: String,
    pub to: OrchestrationRecipient,
    pub kind: String,
    pub priority: String,
    pub subject: String,
    pub body: String,
    pub thread_id: String,
    pub in_reply_to: Option<String>,
    /// JSON text, as the caller sent it.
    pub payload: Option<String>,
    pub created_at: i64,
    pub read_at: Option<i64>,
}

pub(crate) const SELECT_MESSAGE: &str = "SELECT id, run_id, sender, to_kind, to_task_id, to_session, kind, priority, subject, body, thread_id, in_reply_to, payload, created_at, read_at FROM orchestration_messages";

pub(crate) fn message_from_row(row: &Row<'_>) -> rusqlite::Result<OrchestrationMessageRow> {
    let to_kind: String = row.get("to_kind")?;
    let to_id: Option<String> = row.get("to_task_id")?;
    let to_session: Option<String> = row.get("to_session")?;
    let to_id = to_id.or(to_session).unwrap_or_default();
    Ok(OrchestrationMessageRow {
        id: row.get("id")?,
        run_id: row.get("run_id")?,
        sender: row.get("sender")?,
        to: OrchestrationRecipient::from_columns(&to_kind, &to_id),
        kind: row.get("kind")?,
        priority: row.get("priority")?,
        subject: row.get("subject")?,
        body: row.get("body")?,
        thread_id: row.get("thread_id")?,
        in_reply_to: row.get("in_reply_to")?,
        payload: row.get("payload")?,
        created_at: row.get("created_at")?,
        read_at: row.get("read_at")?,
    })
}

impl Store {
    pub fn orchestration_message(
        &self,
        id: &str,
    ) -> Result<Option<OrchestrationMessageRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_MESSAGE} WHERE id = ?1"),
            [id],
            message_from_row,
        )
    }

    /// The messages of `run`, oldest first, read or not; only those for `to` when a recipient is given.
    pub fn orchestration_messages(
        &self,
        run: &str,
        to: Option<&OrchestrationRecipient>,
    ) -> Result<Vec<OrchestrationMessageRow>, StoreError> {
        let (kind, id) = to.map_or((None, None), |to| {
            (Some(to.kind()), Some(to.id().to_owned()))
        });
        self.query_all(
            &format!(
                "{SELECT_MESSAGE} WHERE run_id = ?1 AND (?2 IS NULL OR (to_kind = ?2 AND IFNULL(to_task_id, IFNULL(to_session, '')) = ?3)) ORDER BY created_at, rowid"
            ),
            params![run, kind, id],
            message_from_row,
        )
    }

    /// Whether `thread` is the thread of a message of `run`.
    pub fn orchestration_thread_exists(&self, run: &str, thread: &str) -> Result<bool, StoreError> {
        Ok(self
            .query_optional(
                "SELECT 1 FROM orchestration_messages WHERE run_id = ?1 AND thread_id = ?2 LIMIT 1",
                [run, thread],
                |_| Ok(()),
            )?
            .is_some())
    }
}

#[cfg(test)]
#[path = "orchestration_messages_tests.rs"]
mod tests;
