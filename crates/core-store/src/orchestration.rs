//! Orchestration Runs and their tasks (CLI-12, decision 0190), apart from the Bot Teams Board (`tasks`, decision 0072).
//!
//! Every change goes through [`Store::apply_orchestration_change`]: one transaction that first looks the request id up,
//! as `workspace.create` does, and records it with the change, so a repeated id takes effect once. No reset removes a
//! receipt, so a retried mutation never applies twice.

use rusqlite::{
    OptionalExtension, Row, Transaction, TransactionBehavior, params, params_from_iter,
};

use crate::error::StoreError;
use crate::orchestration_messages::{
    OrchestrationMessageRow, OrchestrationRecipient, recipient_predicate, recipient_values,
};
use crate::store::Store;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestrationRunRow {
    pub id: String,
    pub title: String,
    pub created_at: i64,
}

/// `status` is one of `pending`, `ready`, `dispatched`, `completed`, `failed`, `blocked`; a CHECK refuses others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestrationTaskRow {
    pub id: String,
    pub run_id: String,
    pub title: String,
    pub body: String,
    pub status: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// A mutation that took effect: its method, the Run and the record it touched, the hash of its parameters, and `detail`:
/// the terminal a run create bound, or a reset's counts as JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestrationRequestRow {
    pub request_id: String,
    pub method: String,
    pub run_id: Option<String>,
    pub subject_id: Option<String>,
    pub params_hash: String,
    pub detail: String,
    pub created_at: i64,
}

/// What `orchestration reset` clears. `Messages` clears nothing until messages exist (CLI-13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrchestrationResetScope {
    All,
    Tasks,
    Messages,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrchestrationChange {
    /// A new Run, bound to `terminal` when one is given.
    CreateRun {
        run: OrchestrationRunRow,
        terminal: Option<String>,
    },
    /// Binds `terminal` to the existing Run `run_id`, replacing its earlier binding.
    UseRun {
        run_id: String,
        terminal: String,
    },
    CreateTask(OrchestrationTaskRow),
    UpdateTaskStatus {
        task_id: String,
        status: String,
    },
    /// Stores a message. Its receipt's `subject_id` is the message.
    SendMessage(OrchestrationMessageRow),
    /// Marks the unread messages of `recipient` in `run_id` read. Its receipt's `detail` lists their ids, one per line.
    CheckInbox {
        run_id: String,
        recipient: OrchestrationRecipient,
    },
    Reset(OrchestrationResetScope),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrchestrationOutcome {
    /// This call made the change.
    Applied(OrchestrationRequestRow),
    /// The request id took effect before; nothing changed now.
    Repeated(OrchestrationRequestRow),
    RunNotFound(String),
    TaskNotFound(String),
    MessageNotFound(String),
}

const SELECT_RUN: &str = "SELECT id, title, created_at FROM orchestration_runs";
const SELECT_TASK: &str =
    "SELECT id, run_id, title, body, status, created_at, updated_at FROM orchestration_tasks";
const SELECT_REQUEST: &str = "SELECT request_id, method, run_id, subject_id, params_hash, detail, created_at FROM orchestration_requests";

fn run_from_row(row: &Row<'_>) -> rusqlite::Result<OrchestrationRunRow> {
    Ok(OrchestrationRunRow {
        id: row.get("id")?,
        title: row.get("title")?,
        created_at: row.get("created_at")?,
    })
}

fn task_from_row(row: &Row<'_>) -> rusqlite::Result<OrchestrationTaskRow> {
    Ok(OrchestrationTaskRow {
        id: row.get("id")?,
        run_id: row.get("run_id")?,
        title: row.get("title")?,
        body: row.get("body")?,
        status: row.get("status")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn request_from_row(row: &Row<'_>) -> rusqlite::Result<OrchestrationRequestRow> {
    Ok(OrchestrationRequestRow {
        request_id: row.get("request_id")?,
        method: row.get("method")?,
        run_id: row.get("run_id")?,
        subject_id: row.get("subject_id")?,
        params_hash: row.get("params_hash")?,
        detail: row.get("detail")?,
        created_at: row.get("created_at")?,
    })
}

impl Store {
    /// Applies `change` once per `request_id` under `method`, recording `params_hash`. A known id returns its first
    /// receipt and changes nothing, whatever its method or parameters, for the caller to compare; a refusal rolls back
    /// and records nothing, so the same id may be retried.
    pub fn apply_orchestration_change(
        &self,
        request_id: &str,
        method: &str,
        params_hash: &str,
        change: OrchestrationChange,
        now: i64,
    ) -> Result<OrchestrationOutcome, StoreError> {
        let mut connection = self.lock();
        // Immediate: the lookup and the write hold the write lock together, so a racing writer cannot slip between.
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let earlier = transaction
            .query_row(
                &format!("{SELECT_REQUEST} WHERE request_id = ?1"),
                [request_id],
                request_from_row,
            )
            .optional()?;
        if let Some(receipt) = earlier {
            return Ok(OrchestrationOutcome::Repeated(receipt));
        }
        let (run_id, subject_id, detail) = match apply(&transaction, change, now)? {
            Ok(applied) => applied,
            Err(refused) => return Ok(refused),
        };
        let receipt = OrchestrationRequestRow {
            request_id: request_id.to_owned(),
            method: method.to_owned(),
            run_id,
            subject_id,
            params_hash: params_hash.to_owned(),
            detail,
            created_at: now,
        };
        transaction.execute(
            "INSERT INTO orchestration_requests (request_id, method, run_id, subject_id, params_hash, detail, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                receipt.request_id,
                receipt.method,
                receipt.run_id,
                receipt.subject_id,
                receipt.params_hash,
                receipt.detail,
                receipt.created_at
            ],
        )?;
        transaction.commit()?;
        Ok(OrchestrationOutcome::Applied(receipt))
    }

    pub fn orchestration_request(
        &self,
        request_id: &str,
    ) -> Result<Option<OrchestrationRequestRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_REQUEST} WHERE request_id = ?1"),
            [request_id],
            request_from_row,
        )
    }

    pub fn orchestration_run(&self, id: &str) -> Result<Option<OrchestrationRunRow>, StoreError> {
        self.query_optional(&format!("{SELECT_RUN} WHERE id = ?1"), [id], run_from_row)
    }

    /// Every Run, oldest first.
    pub fn orchestration_runs(&self) -> Result<Vec<OrchestrationRunRow>, StoreError> {
        self.query_all(
            &format!("{SELECT_RUN} ORDER BY created_at, id"),
            params![],
            run_from_row,
        )
    }

    /// The Run `terminal` is bound to.
    pub fn orchestration_bound_run(
        &self,
        terminal: &str,
    ) -> Result<Option<OrchestrationRunRow>, StoreError> {
        self.query_optional(
            "SELECT r.id, r.title, r.created_at FROM orchestration_bindings b JOIN orchestration_runs r ON r.id = b.run_id WHERE b.terminal_id = ?1",
            [terminal],
            run_from_row,
        )
    }

    /// The terminals bound to `run`, in the order they were bound.
    pub fn orchestration_run_terminals(&self, run: &str) -> Result<Vec<String>, StoreError> {
        self.query_all(
            "SELECT terminal_id FROM orchestration_bindings WHERE run_id = ?1 ORDER BY bound_at, terminal_id",
            [run],
            |row| row.get("terminal_id"),
        )
    }

    pub fn orchestration_task(&self, id: &str) -> Result<Option<OrchestrationTaskRow>, StoreError> {
        self.query_optional(&format!("{SELECT_TASK} WHERE id = ?1"), [id], task_from_row)
    }

    /// The tasks of `run`, oldest first, only those in `status` when one is given.
    pub fn orchestration_tasks(
        &self,
        run: &str,
        status: Option<&str>,
    ) -> Result<Vec<OrchestrationTaskRow>, StoreError> {
        self.query_all(
            &format!(
                "{SELECT_TASK} WHERE run_id = ?1 AND (?2 IS NULL OR status = ?2) ORDER BY created_at, id"
            ),
            params![run, status],
            task_from_row,
        )
    }
}

type Applied = (Option<String>, Option<String>, String);

fn run_exists(transaction: &Transaction<'_>, run: &str) -> Result<bool, StoreError> {
    Ok(transaction
        .query_row(
            "SELECT 1 FROM orchestration_runs WHERE id = ?1",
            [run],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

fn task_in_run(transaction: &Transaction<'_>, task: &str, run: &str) -> Result<bool, StoreError> {
    Ok(transaction
        .query_row(
            "SELECT 1 FROM orchestration_tasks WHERE id = ?1 AND run_id = ?2",
            params![task, run],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

fn message_in_run(
    transaction: &Transaction<'_>,
    message: &str,
    run: &str,
) -> Result<bool, StoreError> {
    Ok(transaction
        .query_row(
            "SELECT 1 FROM orchestration_messages WHERE id = ?1 AND run_id = ?2",
            params![message, run],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

fn insert_message(
    transaction: &Transaction<'_>,
    message: &OrchestrationMessageRow,
) -> Result<(), StoreError> {
    let (to_task, to_session) = match &message.to {
        OrchestrationRecipient::Coordinator => (None, None),
        OrchestrationRecipient::Task(task) => (Some(task.as_str()), None),
        OrchestrationRecipient::Session(session) => (None, Some(session.as_str())),
    };
    transaction.execute(
        "INSERT INTO orchestration_messages (id, run_id, sender, to_kind, to_task_id, to_session, kind, priority, subject, body, thread_id, in_reply_to, payload, created_at, read_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, NULL)",
        params![
            message.id,
            message.run_id,
            message.sender,
            message.to.kind(),
            to_task,
            to_session,
            message.kind,
            message.priority,
            message.subject,
            message.body,
            message.thread_id,
            message.in_reply_to,
            message.payload,
            message.created_at
        ],
    )?;
    Ok(())
}

/// The ids of the unread messages of `recipient` in `run`, oldest first.
fn unread_ids(
    transaction: &Transaction<'_>,
    run: &str,
    recipient: &OrchestrationRecipient,
) -> Result<Vec<String>, StoreError> {
    let mut statement = transaction.prepare(&format!(
        "SELECT id FROM orchestration_messages WHERE run_id = ?1 AND read_at IS NULL AND {} ORDER BY created_at, rowid",
        recipient_predicate(recipient)
    ))?;
    let rows = statement.query_map(params_from_iter(recipient_values(run, recipient)), |row| {
        row.get::<_, String>(0)
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn bind(
    transaction: &Transaction<'_>,
    terminal: &str,
    run: &str,
    now: i64,
) -> Result<(), StoreError> {
    transaction.execute(
        "INSERT INTO orchestration_bindings (terminal_id, run_id, bound_at) VALUES (?1, ?2, ?3) ON CONFLICT(terminal_id) DO UPDATE SET run_id = excluded.run_id, bound_at = excluded.bound_at",
        params![terminal, run, now],
    )?;
    Ok(())
}

fn apply(
    transaction: &Transaction<'_>,
    change: OrchestrationChange,
    now: i64,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
    let applied = match change {
        OrchestrationChange::CreateRun { run, terminal } => {
            transaction.execute(
                "INSERT INTO orchestration_runs (id, title, created_at) VALUES (?1, ?2, ?3)",
                params![run.id, run.title, run.created_at],
            )?;
            if let Some(terminal) = &terminal {
                bind(transaction, terminal, &run.id, now)?;
            }
            (
                Some(run.id.clone()),
                Some(run.id),
                terminal.unwrap_or_default(),
            )
        }
        OrchestrationChange::UseRun { run_id, terminal } => {
            if !run_exists(transaction, &run_id)? {
                return Ok(Err(OrchestrationOutcome::RunNotFound(run_id)));
            }
            bind(transaction, &terminal, &run_id, now)?;
            (Some(run_id), Some(terminal), String::new())
        }
        OrchestrationChange::CreateTask(task) => {
            if !run_exists(transaction, &task.run_id)? {
                return Ok(Err(OrchestrationOutcome::RunNotFound(task.run_id)));
            }
            transaction.execute(
                "INSERT INTO orchestration_tasks (id, run_id, title, body, status, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![task.id, task.run_id, task.title, task.body, task.status, task.created_at, task.updated_at],
            )?;
            (Some(task.run_id), Some(task.id), String::new())
        }
        OrchestrationChange::UpdateTaskStatus { task_id, status } => {
            let run = transaction
                .query_row(
                    "SELECT run_id FROM orchestration_tasks WHERE id = ?1",
                    [&task_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?;
            let Some(run) = run else {
                return Ok(Err(OrchestrationOutcome::TaskNotFound(task_id)));
            };
            transaction.execute(
                "UPDATE orchestration_tasks SET status = ?2, updated_at = ?3 WHERE id = ?1",
                params![task_id, status, now],
            )?;
            (Some(run), Some(task_id), String::new())
        }
        OrchestrationChange::SendMessage(message) => {
            if !run_exists(transaction, &message.run_id)? {
                return Ok(Err(OrchestrationOutcome::RunNotFound(message.run_id)));
            }
            if let OrchestrationRecipient::Task(task) = &message.to
                && !task_in_run(transaction, task, &message.run_id)?
            {
                return Ok(Err(OrchestrationOutcome::TaskNotFound(task.clone())));
            }
            if let Some(answered) = &message.in_reply_to
                && !message_in_run(transaction, answered, &message.run_id)?
            {
                return Ok(Err(OrchestrationOutcome::MessageNotFound(answered.clone())));
            }
            insert_message(transaction, &message)?;
            (Some(message.run_id), Some(message.id), String::new())
        }
        OrchestrationChange::CheckInbox { run_id, recipient } => {
            if !run_exists(transaction, &run_id)? {
                return Ok(Err(OrchestrationOutcome::RunNotFound(run_id)));
            }
            let ids = unread_ids(transaction, &run_id, &recipient)?;
            for id in &ids {
                transaction.execute(
                    "UPDATE orchestration_messages SET read_at = ?2 WHERE id = ?1",
                    params![id, now],
                )?;
            }
            (
                Some(run_id),
                None,
                ids.join(
                    "
",
                ),
            )
        }
        OrchestrationChange::Reset(scope) => (None, None, reset(transaction, scope)?),
    };
    Ok(Ok(applied))
}

/// Clears `scope` and returns it with what it cleared as `{"scope":"tasks","runs":N,"tasks":N,"messages":N}`. Receipts
/// stay: a retry of a mutation whose record is gone still changes nothing. A task's messages go with the task.
fn reset(
    transaction: &Transaction<'_>,
    scope: OrchestrationResetScope,
) -> Result<String, StoreError> {
    let count = |sql: &str| transaction.query_row(sql, [], |row| row.get::<_, i64>(0));
    let (word, runs, tasks, messages) = match scope {
        OrchestrationResetScope::All => {
            let runs = count("SELECT COUNT(*) FROM orchestration_runs")?;
            let tasks = count("SELECT COUNT(*) FROM orchestration_tasks")?;
            let messages = count("SELECT COUNT(*) FROM orchestration_messages")?;
            // Tasks, bindings and messages go with their Run (ON DELETE CASCADE).
            transaction.execute("DELETE FROM orchestration_runs", [])?;
            ("all", runs, tasks, messages)
        }
        OrchestrationResetScope::Tasks => {
            let tasks = count("SELECT COUNT(*) FROM orchestration_tasks")?;
            let messages =
                count("SELECT COUNT(*) FROM orchestration_messages WHERE to_task_id IS NOT NULL")?;
            transaction.execute("DELETE FROM orchestration_tasks", [])?;
            ("tasks", 0, tasks, messages)
        }
        OrchestrationResetScope::Messages => {
            let messages = count("SELECT COUNT(*) FROM orchestration_messages")?;
            transaction.execute("DELETE FROM orchestration_messages", [])?;
            ("messages", 0, 0, messages)
        }
    };
    Ok(format!(
        r#"{{"scope":"{word}","runs":{runs},"tasks":{tasks},"messages":{messages}}}"#
    ))
}
