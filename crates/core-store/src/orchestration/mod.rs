//! Orchestration Runs, milestones, tasks, flat dispatches, messages, decision gates, and artifacts
//! (`orchestration/1`, `orchestration/2`, `teamwork/1`, decisions 0190 & 0259), apart from the Bot Teams Board
//! (`tasks`, decision 0072).
//!
//! Every change goes through [`Store::apply_orchestration_change`]: one `TransactionBehavior::Immediate` transaction
//! that looks the `request_id` up first and records it with the change, so a repeated id takes effect once. No reset
//! removes a receipt, so a retried mutation never applies twice.

pub mod artifacts;
pub mod dispatches;
pub mod gates;
pub mod messages;
pub mod milestones;
pub mod runs;
pub mod tasks;

pub use artifacts::OrchestrationArtifactRow;
pub use dispatches::OrchestrationDispatchRow;
pub use gates::OrchestrationGateRow;
pub use messages::OrchestrationMessageRow;
pub use milestones::OrchestrationMilestoneRow;
pub use runs::{OrchestrationBindingRow, OrchestrationRunRow};
pub use tasks::OrchestrationTaskRow;

use rusqlite::{OptionalExtension, Row, Transaction, TransactionBehavior, params};

use crate::error::StoreError;
use crate::store::Store;

use dispatches::{DispatchPatch, WorkerDoneInput};

pub(super) fn json_str(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(super) fn json_opt_str(value: Option<&str>) -> String {
    match value {
        Some(v) => json_str(v),
        None => "null".to_owned(),
    }
}

/// A mutation that took effect: its method, the Run and the record it touched, the hash of its parameters, and `detail`:
/// the terminal a run create bound, a reset's counts as JSON, or structured mutation details.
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
    /// Updates Run `phase`, `pause_reason`, and optional integration branch/workspace fields.
    UpdateRunPhase {
        run_id: String,
        phase: String,
        pause_reason: Option<String>,
        clear_pause_reason: bool,
        integration_branch: Option<String>,
        integration_workspace_id: Option<String>,
    },
    /// Updates Run `config_json` in place without altering phase or tasks.
    UpdateRunConfig {
        run_id: String,
        config_json: String,
    },
    CreateMilestone(OrchestrationMilestoneRow),
    UpdateMilestoneStatus {
        milestone_id: String,
        status: Option<String>,
        checkpoint_ref: Option<String>,
    },
    CreateTask(OrchestrationTaskRow),
    UpdateTaskStatus {
        task_id: String,
        status: String,
    },
    UpdateTask {
        task_id: String,
        status: Option<String>,
        attempt_count: Option<i64>,
        circuit_broken: Option<bool>,
        priority: Option<i64>,
    },
    CreateDispatch(OrchestrationDispatchRow),
    UpdateDispatch {
        dispatch_id: String,
        status: Option<String>,
        session_id: Option<String>,
        workspace_id: Option<String>,
        branch: Option<String>,
        prompt_path: Option<String>,
        summary: Option<String>,
        error: Option<String>,
        last_activity_at: Option<i64>,
        finished_at: Option<i64>,
    },
    SendMessage(OrchestrationMessageRow),
    SendMessages {
        run_id: String,
        messages: Vec<OrchestrationMessageRow>,
    },
    AckMessages {
        run_id: String,
        recipient: Option<String>,
        message_ids: Vec<String>,
        up_to_seq: Option<i64>,
    },
    WorkerDone {
        dispatch_id: String,
        expected_session_id: Option<String>,
        success: bool,
        summary: Option<String>,
        error: Option<String>,
        escalation_gate: Option<OrchestrationGateRow>,
        message: Option<OrchestrationMessageRow>,
    },
    CreateGate {
        gate: OrchestrationGateRow,
        pause_run: bool,
    },
    ResolveGate {
        gate_id: String,
        status: String,
        decision: Option<String>,
        resolved_by: Option<String>,
    },
    UpsertArtifact(OrchestrationArtifactRow),
    RotateOrchestrator {
        run_id: String,
        handoff: OrchestrationArtifactRow,
        old_dispatch_id: Option<String>,
        old_session_id: Option<String>,
        old_terminal_id: Option<String>,
        new_dispatch: OrchestrationDispatchRow,
        new_session_id: String,
        new_terminal_id: Option<String>,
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
    MilestoneNotFound(String),
    DispatchNotFound(String),
    DispatchStale(String),
    GateNotFound(String),
    GateAlreadyResolved(String),
    ArtifactNotFound(String),
    MessageNotFound(String),
    CircuitBroken(String),
    InvalidTransition(String),
}

pub(super) type Applied = (Option<String>, Option<String>, String);

const SELECT_REQUEST: &str = "SELECT request_id, method, run_id, subject_id, params_hash, detail, created_at FROM orchestration_requests";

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
}

fn apply(
    transaction: &Transaction<'_>,
    change: OrchestrationChange,
    now: i64,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
    match change {
        OrchestrationChange::CreateRun {
            run,
            terminal,
            session_id,
        } => runs::create_run(transaction, run, terminal, session_id, now),
        OrchestrationChange::UseRun {
            run_id,
            terminal,
            session_id,
        } => runs::use_run(transaction, run_id, terminal, session_id, now),
        OrchestrationChange::UpdateRunPhase {
            run_id,
            phase,
            pause_reason,
            clear_pause_reason,
            integration_branch,
            integration_workspace_id,
        } => runs::update_run_phase(
            transaction,
            run_id,
            phase,
            pause_reason,
            clear_pause_reason,
            integration_branch,
            integration_workspace_id,
        ),
        OrchestrationChange::UpdateRunConfig {
            run_id,
            config_json,
        } => runs::update_run_config(transaction, run_id, config_json),
        OrchestrationChange::CreateMilestone(milestone) => {
            milestones::create_milestone(transaction, milestone)
        }
        OrchestrationChange::UpdateMilestoneStatus {
            milestone_id,
            status,
            checkpoint_ref,
        } => milestones::update_milestone_status(
            transaction,
            milestone_id,
            status,
            checkpoint_ref,
            now,
        ),
        OrchestrationChange::CreateTask(task) => tasks::create_task(transaction, task),
        OrchestrationChange::UpdateTaskStatus { task_id, status } => {
            tasks::update_task(transaction, task_id, Some(status), None, None, None, now)
        }
        OrchestrationChange::UpdateTask {
            task_id,
            status,
            attempt_count,
            circuit_broken,
            priority,
        } => tasks::update_task(
            transaction,
            task_id,
            status,
            attempt_count,
            circuit_broken,
            priority,
            now,
        ),
        OrchestrationChange::CreateDispatch(dispatch) => {
            dispatches::create_dispatch(transaction, dispatch, now)
        }
        OrchestrationChange::UpdateDispatch {
            dispatch_id,
            status,
            session_id,
            workspace_id,
            branch,
            prompt_path,
            summary,
            error,
            last_activity_at,
            finished_at,
        } => dispatches::update_dispatch(
            transaction,
            DispatchPatch {
                dispatch_id,
                status,
                session_id,
                workspace_id,
                branch,
                prompt_path,
                summary,
                error,
                last_activity_at,
                finished_at,
            },
        ),
        OrchestrationChange::SendMessage(message) => messages::send_message(transaction, message),
        OrchestrationChange::SendMessages { run_id, messages } => {
            messages::send_messages(transaction, run_id, messages)
        }
        OrchestrationChange::AckMessages {
            run_id,
            recipient,
            message_ids,
            up_to_seq,
        } => messages::ack_messages(transaction, run_id, recipient, message_ids, up_to_seq, now),
        OrchestrationChange::WorkerDone {
            dispatch_id,
            expected_session_id,
            success,
            summary,
            error,
            escalation_gate,
            message,
        } => dispatches::worker_done(
            transaction,
            WorkerDoneInput {
                dispatch_id,
                expected_session_id,
                success,
                summary,
                error,
                escalation_gate,
                message,
            },
            now,
        ),
        OrchestrationChange::CreateGate { gate, pause_run } => {
            gates::create_gate(transaction, gate, pause_run)
        }
        OrchestrationChange::ResolveGate {
            gate_id,
            status,
            decision,
            resolved_by,
        } => gates::resolve_gate(transaction, gate_id, status, decision, resolved_by, now),
        OrchestrationChange::UpsertArtifact(artifact) => {
            artifacts::upsert_artifact(transaction, artifact)
        }
        OrchestrationChange::RotateOrchestrator {
            run_id,
            handoff,
            old_dispatch_id,
            old_session_id,
            old_terminal_id,
            new_dispatch,
            new_session_id,
            new_terminal_id,
        } => {
            if !runs::run_exists(transaction, &run_id)? {
                return Ok(Err(OrchestrationOutcome::RunNotFound(run_id)));
            }
            let handoff_id = artifacts::upsert_artifact_row(transaction, &handoff)?;
            let retired_session_id = match old_session_id {
                Some(sid) => Some(sid),
                None => match old_dispatch_id {
                    Some(ref old_id) => transaction
                        .query_row(
                            "SELECT session_id FROM orchestration_dispatches WHERE id = ?1",
                            [old_id],
                            |row| row.get::<_, Option<String>>(0),
                        )
                        .optional()?
                        .flatten(),
                    None => None,
                },
            };
            if let Some(ref old_id) = old_dispatch_id {
                transaction.execute(
                    "UPDATE orchestration_dispatches \
                     SET status = 'completed', finished_at = ?2, last_activity_at = ?2 \
                     WHERE id = ?1 AND status IN ('starting','running')",
                    params![old_id, now],
                )?;
            }
            if let Some(ref old_sid) = retired_session_id
                && old_sid != &new_session_id
            {
                transaction.execute(
                    "DELETE FROM orchestration_bindings WHERE run_id = ?1 AND session_id = ?2",
                    params![run_id, old_sid],
                )?;
            }
            if let Some(ref old_tid) = old_terminal_id
                && new_terminal_id.as_deref() != Some(old_tid.as_str())
            {
                transaction.execute(
                    "DELETE FROM orchestration_bindings WHERE run_id = ?1 AND terminal_id = ?2",
                    params![run_id, old_tid],
                )?;
            }
            dispatches::insert_dispatch(transaction, &new_dispatch)?;
            runs::bind_session(transaction, &new_session_id, &run_id, now)?;
            if let Some(ref terminal_id) = new_terminal_id {
                runs::bind_terminal(transaction, terminal_id, &run_id, now)?;
            }
            let detail = format!(
                r#"{{"handoff_id":{},"old_dispatch_id":{},"new_dispatch_id":{}}}"#,
                json_str(&handoff_id),
                json_opt_str(old_dispatch_id.as_deref()),
                json_str(&new_dispatch.id),
            );
            Ok(Ok((Some(run_id), Some(new_dispatch.id), detail)))
        }
        OrchestrationChange::Reset(scope) => Ok(Ok((None, None, reset(transaction, scope)?))),
    }
}

pub(super) fn check_milestone_in_run(
    transaction: &Transaction<'_>,
    milestone_id: Option<&str>,
    run_id: &str,
) -> Result<Option<OrchestrationOutcome>, StoreError> {
    let Some(id) = milestone_id else {
        return Ok(None);
    };
    let belongs = transaction
        .query_row(
            "SELECT 1 FROM orchestration_milestones WHERE id = ?1 AND run_id = ?2",
            params![id, run_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    Ok((!belongs).then(|| OrchestrationOutcome::MilestoneNotFound(id.to_owned())))
}

pub(super) fn check_task_in_run(
    transaction: &Transaction<'_>,
    task_id: Option<&str>,
    run_id: &str,
) -> Result<Option<OrchestrationOutcome>, StoreError> {
    let Some(id) = task_id else {
        return Ok(None);
    };
    let belongs = transaction
        .query_row(
            "SELECT 1 FROM orchestration_tasks WHERE id = ?1 AND run_id = ?2",
            params![id, run_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    Ok((!belongs).then(|| OrchestrationOutcome::TaskNotFound(id.to_owned())))
}

pub(super) fn check_dispatch_in_run(
    transaction: &Transaction<'_>,
    dispatch_id: Option<&str>,
    run_id: &str,
) -> Result<Option<OrchestrationOutcome>, StoreError> {
    let Some(id) = dispatch_id else {
        return Ok(None);
    };
    let belongs = transaction
        .query_row(
            "SELECT 1 FROM orchestration_dispatches WHERE id = ?1 AND run_id = ?2",
            params![id, run_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    Ok((!belongs).then(|| OrchestrationOutcome::DispatchNotFound(id.to_owned())))
}

pub(super) fn check_message_in_run(
    transaction: &Transaction<'_>,
    message_id: Option<&str>,
    run_id: &str,
) -> Result<Option<OrchestrationOutcome>, StoreError> {
    let Some(id) = message_id else {
        return Ok(None);
    };
    let belongs = transaction
        .query_row(
            "SELECT 1 FROM orchestration_messages WHERE id = ?1 AND run_id = ?2",
            params![id, run_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    Ok((!belongs).then(|| OrchestrationOutcome::MessageNotFound(id.to_owned())))
}

/// Clears `scope` and returns it with what it cleared as `{"scope":"tasks","runs":N,"tasks":N,"messages":N}`. Receipts
/// stay: a retry of a mutation whose record is gone still changes nothing.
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
            // Milestones, tasks, dispatches, messages, gates, artifacts, and bindings cascade from Runs (ON DELETE CASCADE).
            transaction.execute("DELETE FROM orchestration_runs", [])?;
            ("all", runs, tasks, messages)
        }
        OrchestrationResetScope::Tasks => {
            let tasks = count("SELECT COUNT(*) FROM orchestration_tasks")?;
            transaction.execute("DELETE FROM orchestration_tasks", [])?;
            ("tasks", 0, tasks, 0)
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

        let run_one = OrchestrationRunRow::manual(
            "run-1",
            "coord",
            Some("proj-a".to_owned()),
            Some("ws-a".to_owned()),
            100,
        );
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
            Some(OrchestrationRunRow {
                origin_session_id: Some("sess-1".to_owned()),
                ..run_one
            })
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

        let run_two = OrchestrationRunRow::manual(
            "run-2",
            "second",
            Some("proj-a".to_owned()),
            Some("ws-a".to_owned()),
            200,
        );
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
