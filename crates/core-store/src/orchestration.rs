//! Orchestration Runs and their tasks (CLI-12, decision 0190), apart from the Bot Teams Board (`tasks`, decision 0072).
//!
//! Every change goes through [`Store::apply_orchestration_change`]: one transaction that first looks the request id up,
//! as `workspace.create` does, and records it with the change, so a repeated id takes effect once. No reset removes a
//! receipt, so a retried mutation never applies twice.

use rusqlite::{OptionalExtension, Row, Transaction, TransactionBehavior, params};

use crate::error::StoreError;
use crate::store::Store;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestrationRunRow {
    pub id: String,
    pub title: String,
    pub project_id: Option<String>,
    pub base_workspace_id: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestrationBindingRow {
    pub id: String,
    pub run_id: String,
    pub terminal_id: Option<String>,
    pub session_id: Option<String>,
    pub bound_at: i64,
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
    /// A new Run, bound to `terminal` and/or `session_id` when given.
    CreateRun {
        run: OrchestrationRunRow,
        terminal: Option<String>,
        session_id: Option<String>,
    },
    /// Binds `terminal` and/or `session_id` to the existing Run `run_id`, replacing earlier bindings.
    UseRun {
        run_id: String,
        terminal: Option<String>,
        session_id: Option<String>,
    },
    CreateTask(OrchestrationTaskRow),
    UpdateTaskStatus {
        task_id: String,
        status: String,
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
}

const SELECT_RUN: &str =
    "SELECT id, title, project_id, base_workspace_id, created_at FROM orchestration_runs";
const SELECT_TASK: &str =
    "SELECT id, run_id, title, body, status, created_at, updated_at FROM orchestration_tasks";
const SELECT_REQUEST: &str = "SELECT request_id, method, run_id, subject_id, params_hash, detail, created_at FROM orchestration_requests";

fn run_from_row(row: &Row<'_>) -> rusqlite::Result<OrchestrationRunRow> {
    Ok(OrchestrationRunRow {
        id: row.get("id")?,
        title: row.get("title")?,
        project_id: row.get("project_id")?,
        base_workspace_id: row.get("base_workspace_id")?,
        created_at: row.get("created_at")?,
    })
}

fn binding_from_row(row: &Row<'_>) -> rusqlite::Result<OrchestrationBindingRow> {
    Ok(OrchestrationBindingRow {
        id: row.get("id")?,
        run_id: row.get("run_id")?,
        terminal_id: row.get("terminal_id")?,
        session_id: row.get("session_id")?,
        bound_at: row.get("bound_at")?,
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
            "SELECT r.id, r.title, r.project_id, r.base_workspace_id, r.created_at \
             FROM orchestration_bindings b \
             JOIN orchestration_runs r ON r.id = b.run_id \
             WHERE b.terminal_id = ?1",
            [terminal],
            run_from_row,
        )
    }

    /// The Run `session_id` is bound to.
    pub fn orchestration_bound_run_by_session(
        &self,
        session_id: &str,
    ) -> Result<Option<OrchestrationRunRow>, StoreError> {
        self.query_optional(
            "SELECT r.id, r.title, r.project_id, r.base_workspace_id, r.created_at \
             FROM orchestration_bindings b \
             JOIN orchestration_runs r ON r.id = b.run_id \
             WHERE b.session_id = ?1",
            [session_id],
            run_from_row,
        )
    }

    /// The terminals bound to `run`, in the order they were bound.
    pub fn orchestration_run_terminals(&self, run: &str) -> Result<Vec<String>, StoreError> {
        self.query_all(
            "SELECT terminal_id FROM orchestration_bindings \
             WHERE run_id = ?1 AND terminal_id IS NOT NULL \
             ORDER BY bound_at, terminal_id",
            [run],
            |row| row.get("terminal_id"),
        )
    }

    /// Every binding (terminal and/or session) on `run`, in the order they were bound.
    pub fn orchestration_run_bindings(
        &self,
        run: &str,
    ) -> Result<Vec<OrchestrationBindingRow>, StoreError> {
        self.query_all(
            "SELECT id, run_id, terminal_id, session_id, bound_at \
             FROM orchestration_bindings \
             WHERE run_id = ?1 \
             ORDER BY bound_at, id",
            [run],
            binding_from_row,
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

fn bind_terminal(
    transaction: &Transaction<'_>,
    terminal: &str,
    run: &str,
    now: i64,
) -> Result<(), StoreError> {
    let id = format!("term:{terminal}");
    transaction.execute(
        "INSERT INTO orchestration_bindings (id, run_id, terminal_id, session_id, bound_at) \
         VALUES (?1, ?2, ?3, NULL, ?4) \
         ON CONFLICT(terminal_id) DO UPDATE SET run_id = excluded.run_id, bound_at = excluded.bound_at",
        params![id, run, terminal, now],
    )?;
    Ok(())
}

fn bind_session(
    transaction: &Transaction<'_>,
    session_id: &str,
    run: &str,
    now: i64,
) -> Result<(), StoreError> {
    let id = format!("sess:{session_id}");
    transaction.execute(
        "INSERT INTO orchestration_bindings (id, run_id, terminal_id, session_id, bound_at) \
         VALUES (?1, ?2, NULL, ?3, ?4) \
         ON CONFLICT(session_id) DO UPDATE SET run_id = excluded.run_id, bound_at = excluded.bound_at",
        params![id, run, session_id, now],
    )?;
    Ok(())
}

fn apply(
    transaction: &Transaction<'_>,
    change: OrchestrationChange,
    now: i64,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
    let applied = match change {
        OrchestrationChange::CreateRun {
            run,
            terminal,
            session_id,
        } => {
            transaction.execute(
                "INSERT INTO orchestration_runs (id, title, project_id, base_workspace_id, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    run.id,
                    run.title,
                    run.project_id,
                    run.base_workspace_id,
                    run.created_at
                ],
            )?;
            if let Some(terminal) = &terminal {
                bind_terminal(transaction, terminal, &run.id, now)?;
            }
            if let Some(session_id) = &session_id {
                bind_session(transaction, session_id, &run.id, now)?;
            }
            (
                Some(run.id.clone()),
                Some(run.id),
                terminal.unwrap_or_default(),
            )
        }
        OrchestrationChange::UseRun {
            run_id,
            terminal,
            session_id,
        } => {
            if !run_exists(transaction, &run_id)? {
                return Ok(Err(OrchestrationOutcome::RunNotFound(run_id)));
            }
            if let Some(terminal) = &terminal {
                bind_terminal(transaction, terminal, &run_id, now)?;
            }
            if let Some(session_id) = &session_id {
                bind_session(transaction, session_id, &run_id, now)?;
            }
            let subject = terminal.clone().or(session_id);
            let detail = terminal.unwrap_or_default();
            (Some(run_id), subject, detail)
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
        OrchestrationChange::Reset(scope) => (None, None, reset(transaction, scope)?),
    };
    Ok(Ok(applied))
}

/// Clears `scope` and returns it with what it cleared as `{"scope":"tasks","runs":N,"tasks":N,"messages":N}`. Receipts
/// stay: a retry of a mutation whose record is gone still changes nothing.
fn reset(
    transaction: &Transaction<'_>,
    scope: OrchestrationResetScope,
) -> Result<String, StoreError> {
    let count = |sql: &str| transaction.query_row(sql, [], |row| row.get::<_, i64>(0));
    let (word, runs, tasks) = match scope {
        OrchestrationResetScope::All => {
            let runs = count("SELECT COUNT(*) FROM orchestration_runs")?;
            let tasks = count("SELECT COUNT(*) FROM orchestration_tasks")?;
            // Tasks and bindings go with their Run (ON DELETE CASCADE).
            transaction.execute("DELETE FROM orchestration_runs", [])?;
            ("all", runs, tasks)
        }
        OrchestrationResetScope::Tasks => {
            let tasks = count("SELECT COUNT(*) FROM orchestration_tasks")?;
            transaction.execute("DELETE FROM orchestration_tasks", [])?;
            ("tasks", 0, tasks)
        }
        OrchestrationResetScope::Messages => ("messages", 0, 0),
    };
    Ok(format!(
        r#"{{"scope":"{word}","runs":{runs},"tasks":{tasks},"messages":0}}"#
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::{ProjectKind, ProjectRow};
    use crate::workspaces::{WorkspaceKind, WorkspaceRow, WorkspaceState};

    #[test]
    fn session_bindings_and_scope_columns_persist_and_rebind() {
        let store = Store::open_in_memory().expect("store");
        store
            .insert_project(&ProjectRow {
                id: "proj-a".to_owned(),
                kind: ProjectKind::Folder,
                path: "/tmp/a".to_owned(),
                path_key: "/tmp/a".to_owned(),
                name: "Proj A".to_owned(),
                workspaces_root: "/tmp/a".to_owned(),
                added_at: 1,
                base_ref: None,
                icon: None,
            })
            .expect("project");
        store
            .insert_workspace(&WorkspaceRow {
                id: "ws-a".to_owned(),
                project_id: "proj-a".to_owned(),
                kind: WorkspaceKind::Folder,
                name: "main".to_owned(),
                path: "/tmp/a".to_owned(),
                path_key: "/tmp/a".to_owned(),
                branch: None,
                base_ref: None,
                created_branch: false,
                state: WorkspaceState::Ready,
                request_id: None,
                created_at: 1,
                comment: None,
                name_generated: false,
                in_place: false,
            })
            .expect("workspace");

        let run_one = OrchestrationRunRow {
            id: "run-1".to_owned(),
            title: "coord".to_owned(),
            project_id: Some("proj-a".to_owned()),
            base_workspace_id: Some("ws-a".to_owned()),
            created_at: 100,
        };
        let outcome = store
            .apply_orchestration_change(
                "req-1",
                "orchestration.run_create",
                "",
                OrchestrationChange::CreateRun {
                    run: run_one.clone(),
                    terminal: None,
                    session_id: Some("sess-1".to_owned()),
                },
                100,
            )
            .expect("create run");
        assert!(matches!(outcome, OrchestrationOutcome::Applied(_)));
        assert_eq!(
            store
                .orchestration_bound_run_by_session("sess-1")
                .expect("by session"),
            Some(run_one.clone())
        );
        assert_eq!(
            store
                .orchestration_run_terminals("run-1")
                .expect("terminals"),
            Vec::<String>::new()
        );
        let bindings = store.orchestration_run_bindings("run-1").expect("bindings");
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].session_id.as_deref(), Some("sess-1"));
        assert_eq!(bindings[0].terminal_id, None);

        let run_two = OrchestrationRunRow {
            id: "run-2".to_owned(),
            title: "second".to_owned(),
            project_id: Some("proj-a".to_owned()),
            base_workspace_id: Some("ws-a".to_owned()),
            created_at: 200,
        };
        store
            .apply_orchestration_change(
                "req-2",
                "orchestration.run_create",
                "",
                OrchestrationChange::CreateRun {
                    run: run_two.clone(),
                    terminal: Some("term-1".to_owned()),
                    session_id: None,
                },
                200,
            )
            .expect("create run 2");

        // Rebind sess-1 to run-2; term-1 stays bound to run-2 too.
        store
            .apply_orchestration_change(
                "req-3",
                "orchestration.run_use",
                "",
                OrchestrationChange::UseRun {
                    run_id: "run-2".to_owned(),
                    terminal: None,
                    session_id: Some("sess-1".to_owned()),
                },
                300,
            )
            .expect("use run");
        assert_eq!(
            store
                .orchestration_bound_run_by_session("sess-1")
                .expect("by session"),
            Some(run_two)
        );
        assert_eq!(
            store
                .orchestration_run_bindings("run-1")
                .expect("run 1 bindings"),
            Vec::<OrchestrationBindingRow>::new()
        );
        assert_eq!(
            store
                .orchestration_run_bindings("run-2")
                .expect("run 2 bindings")
                .len(),
            2
        );
    }
}
