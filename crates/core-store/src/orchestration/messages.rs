use rusqlite::{Row, Transaction, params};

use crate::error::StoreError;
use crate::store::Store;

use super::runs::run_exists;
use super::{
    Applied, OrchestrationOutcome, check_dispatch_in_run, check_message_in_run, check_task_in_run,
    json_str,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestrationMessageRow {
    pub id: String,
    pub run_id: String,
    pub seq: i64,
    pub sender_dispatch_id: Option<String>,
    pub sender_role: String,
    pub recipient: String,
    pub kind: String,
    pub task_id: Option<String>,
    pub dispatch_id: Option<String>,
    pub reply_to_id: Option<String>,
    pub body: String,
    pub delivered_at: Option<i64>,
    pub read_at: Option<i64>,
    pub created_at: i64,
}

const SELECT_MESSAGE: &str = "SELECT id, run_id, seq, sender_dispatch_id, sender_role, recipient, kind, task_id, \
     dispatch_id, reply_to_id, body, delivered_at, read_at, created_at \
     FROM orchestration_messages";

fn message_from_row(row: &Row<'_>) -> rusqlite::Result<OrchestrationMessageRow> {
    Ok(OrchestrationMessageRow {
        id: row.get("id")?,
        run_id: row.get("run_id")?,
        seq: row.get("seq")?,
        sender_dispatch_id: row.get("sender_dispatch_id")?,
        sender_role: row.get("sender_role")?,
        recipient: row.get("recipient")?,
        kind: row.get("kind")?,
        task_id: row.get("task_id")?,
        dispatch_id: row.get("dispatch_id")?,
        reply_to_id: row.get("reply_to_id")?,
        body: row.get("body")?,
        delivered_at: row.get("delivered_at")?,
        read_at: row.get("read_at")?,
        created_at: row.get("created_at")?,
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

    /// Messages of `run` in `seq` order, optionally filtered by `recipient`, `since_seq`, `unread_only`, and `limit`.
    pub fn orchestration_messages(
        &self,
        run: &str,
        recipient: Option<&str>,
        since_seq: Option<i64>,
        unread_only: bool,
        limit: Option<u32>,
    ) -> Result<Vec<OrchestrationMessageRow>, StoreError> {
        let limit_val = limit.map(i64::from).unwrap_or(-1);
        self.query_all(
            &format!(
                "{SELECT_MESSAGE} WHERE run_id = ?1 \
                 AND (?2 IS NULL OR recipient = ?2) \
                 AND (?3 IS NULL OR seq > ?3) \
                 AND (?4 = 0 OR read_at IS NULL) \
                 ORDER BY seq, id \
                 LIMIT ?5"
            ),
            params![run, recipient, since_seq, i64::from(unread_only), limit_val],
            message_from_row,
        )
    }

    pub fn orchestration_unread_count(
        &self,
        run: &str,
        recipient: Option<&str>,
    ) -> Result<u64, StoreError> {
        let count: i64 = self.lock().query_row(
            "SELECT COUNT(*) FROM orchestration_messages \
             WHERE run_id = ?1 AND read_at IS NULL AND (?2 IS NULL OR recipient = ?2)",
            params![run, recipient],
            |row| row.get(0),
        )?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    /// Marks unread inbox messages in `run_id` targeting `recipient_dispatch_id` (or the `session_id`
    /// associated with that dispatch in `orchestration_dispatches`) as read. Returns how many rows were updated.
    pub fn orchestration_ack_recipient_messages(
        &self,
        run_id: &str,
        recipient_dispatch_id: &str,
    ) -> Result<usize, StoreError> {
        let now = crate::now_ms();
        let acked = self.lock().execute(
            "UPDATE orchestration_messages SET read_at = ?3 \
             WHERE run_id = ?1 AND read_at IS NULL \
               AND (recipient = ?2 OR recipient IN ( \
                   SELECT session_id FROM orchestration_dispatches \
                   WHERE run_id = ?1 AND id = ?2 AND session_id IS NOT NULL \
               ))",
            params![run_id, recipient_dispatch_id, now],
        )?;
        Ok(acked)
    }

    /// Marks every unread inbox message of `run_id` as read (for terminal Run cleanup).
    /// Returns how many rows were updated.
    pub fn orchestration_ack_all_run_messages(&self, run_id: &str) -> Result<usize, StoreError> {
        let now = crate::now_ms();
        let acked = self.lock().execute(
            "UPDATE orchestration_messages SET read_at = ?2 WHERE run_id = ?1 AND read_at IS NULL",
            params![run_id, now],
        )?;
        Ok(acked)
    }
}

/// Inserts one message with an atomically allocated per-run `seq = COALESCE(MAX(seq), 0) + 1`.
pub(super) fn insert_message(
    transaction: &Transaction<'_>,
    message: &OrchestrationMessageRow,
) -> Result<(String, i64), StoreError> {
    let seq: i64 = transaction.query_row(
        "SELECT COALESCE(MAX(seq), 0) + 1 FROM orchestration_messages WHERE run_id = ?1",
        [&message.run_id],
        |row| row.get(0),
    )?;
    transaction.execute(
        "INSERT INTO orchestration_messages \
         (id, run_id, seq, sender_dispatch_id, sender_role, recipient, kind, task_id, dispatch_id, \
          reply_to_id, body, delivered_at, read_at, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            message.id,
            message.run_id,
            seq,
            message.sender_dispatch_id,
            message.sender_role,
            message.recipient,
            message.kind,
            message.task_id,
            message.dispatch_id,
            message.reply_to_id,
            message.body,
            message.delivered_at,
            message.read_at,
            message.created_at
        ],
    )?;
    Ok((message.id.clone(), seq))
}

fn validate_message_refs(
    transaction: &Transaction<'_>,
    message: &OrchestrationMessageRow,
) -> Result<Option<OrchestrationOutcome>, StoreError> {
    if let Some(err) = check_dispatch_in_run(
        transaction,
        message.sender_dispatch_id.as_deref(),
        &message.run_id,
    )? {
        return Ok(Some(err));
    }
    if let Some(err) = check_task_in_run(transaction, message.task_id.as_deref(), &message.run_id)?
    {
        return Ok(Some(err));
    }
    if let Some(err) =
        check_dispatch_in_run(transaction, message.dispatch_id.as_deref(), &message.run_id)?
    {
        return Ok(Some(err));
    }
    check_message_in_run(transaction, message.reply_to_id.as_deref(), &message.run_id)
}

pub(super) fn send_message(
    transaction: &Transaction<'_>,
    message: OrchestrationMessageRow,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
    if !run_exists(transaction, &message.run_id)? {
        return Ok(Err(OrchestrationOutcome::RunNotFound(message.run_id)));
    }
    if let Some(err) = validate_message_refs(transaction, &message)? {
        return Ok(Err(err));
    }
    let (id, seq) = insert_message(transaction, &message)?;
    Ok(Ok((Some(message.run_id), Some(id), format!("[{seq}]"))))
}

pub(super) fn send_messages(
    transaction: &Transaction<'_>,
    run_id: String,
    messages: Vec<OrchestrationMessageRow>,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
    if !run_exists(transaction, &run_id)? {
        return Ok(Err(OrchestrationOutcome::RunNotFound(run_id)));
    }
    let mut ids = Vec::with_capacity(messages.len());
    for mut message in messages {
        message.run_id = run_id.clone();
        if let Some(err) = validate_message_refs(transaction, &message)? {
            return Ok(Err(err));
        }
        let (id, _seq) = insert_message(transaction, &message)?;
        ids.push(id);
    }
    let subject = ids.first().cloned();
    let encoded: Vec<String> = ids.iter().map(|id| json_str(id)).collect();
    let detail = format!("[{}]", encoded.join(","));
    Ok(Ok((Some(run_id), subject, detail)))
}

pub(super) fn ack_messages(
    transaction: &Transaction<'_>,
    run_id: String,
    recipient: Option<String>,
    message_ids: Vec<String>,
    up_to_seq: Option<i64>,
    now: i64,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
    if !run_exists(transaction, &run_id)? {
        return Ok(Err(OrchestrationOutcome::RunNotFound(run_id)));
    }
    let mut acked: usize = 0;
    if !message_ids.is_empty() {
        for id in &message_ids {
            acked += transaction.execute(
                "UPDATE orchestration_messages SET read_at = ?3 \
                 WHERE run_id = ?1 AND id = ?2 AND read_at IS NULL \
                 AND (?4 IS NULL OR recipient = ?4)",
                params![run_id, id, now, recipient],
            )?;
        }
    } else if let Some(seq) = up_to_seq {
        acked = transaction.execute(
            "UPDATE orchestration_messages SET read_at = ?3 \
             WHERE run_id = ?1 AND seq <= ?2 AND read_at IS NULL \
             AND (?4 IS NULL OR recipient = ?4)",
            params![run_id, seq, now, recipient],
        )?;
    } else if let Some(ref target) = recipient {
        acked = transaction.execute(
            "UPDATE orchestration_messages SET read_at = ?3 \
             WHERE run_id = ?1 AND recipient = ?2 AND read_at IS NULL",
            params![run_id, target, now],
        )?;
    }
    Ok(Ok((Some(run_id), recipient, acked.to_string())))
}
