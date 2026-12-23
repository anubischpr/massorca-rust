use rusqlite::{OptionalExtension, Row, Transaction, params};

use crate::error::StoreError;
use crate::store::Store;

use super::gates::{OrchestrationGateRow, insert_gate_row};
use super::messages::{OrchestrationMessageRow, insert_message};
use super::runs::run_exists;
use super::{Applied, OrchestrationOutcome, json_opt_str, json_str};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestrationDispatchRow {
    pub id: String,
    pub run_id: String,
    pub task_id: Option<String>,
    pub role: String,
    pub session_id: Option<String>,
    pub workspace_id: Option<String>,
    pub kind: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub branch: Option<String>,
    pub status: String,
    pub attempt: i64,
    pub prompt_path: String,
    pub summary: Option<String>,
    pub error: Option<String>,
    pub last_activity_at: Option<i64>,
    pub started_at: i64,
    pub finished_at: Option<i64>,
}

const SELECT_DISPATCH: &str = "SELECT id, run_id, task_id, role, session_id, workspace_id, kind, model, effort, \
     branch, status, attempt, prompt_path, summary, error, last_activity_at, started_at, finished_at \
     FROM orchestration_dispatches";

fn dispatch_from_row(row: &Row<'_>) -> rusqlite::Result<OrchestrationDispatchRow> {
    Ok(OrchestrationDispatchRow {
        id: row.get("id")?,
        run_id: row.get("run_id")?,
        task_id: row.get("task_id")?,
        role: row.get("role")?,
        session_id: row.get("session_id")?,
        workspace_id: row.get("workspace_id")?,
        kind: row.get("kind")?,
        model: row.get("model")?,
        effort: row.get("effort")?,
        branch: row.get("branch")?,
        status: row.get("status")?,
        attempt: row.get("attempt")?,
        prompt_path: row.get("prompt_path")?,
        summary: row.get("summary")?,
        error: row.get("error")?,
        last_activity_at: row.get("last_activity_at")?,
        started_at: row.get("started_at")?,
        finished_at: row.get("finished_at")?,
    })
}

impl Store {
    pub fn orchestration_dispatch(
        &self,
        id: &str,
    ) -> Result<Option<OrchestrationDispatchRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_DISPATCH} WHERE id = ?1"),
            [id],
            dispatch_from_row,
        )
    }

    pub fn orchestration_dispatch_by_session(
        &self,
        session_id: &str,
    ) -> Result<Option<OrchestrationDispatchRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_DISPATCH} WHERE session_id = ?1"),
            [session_id],
            dispatch_from_row,
        )
    }

    /// Dispatches of `run`, oldest first, optionally filtered by `task_id` and `status`.
    pub fn orchestration_dispatches(
        &self,
        run: &str,
        task_id: Option<&str>,
        status: Option<&str>,
    ) -> Result<Vec<OrchestrationDispatchRow>, StoreError> {
        self.query_all(
            &format!(
                "{SELECT_DISPATCH} WHERE run_id = ?1 \
                 AND (?2 IS NULL OR task_id = ?2) \
                 AND (?3 IS NULL OR status = ?3) \
                 ORDER BY started_at, id"
            ),
            params![run, task_id, status],
            dispatch_from_row,
        )
    }

    /// Dispatches in `starting` or `running` status for `run`.
    pub fn orchestration_live_dispatches(
        &self,
        run: &str,
    ) -> Result<Vec<OrchestrationDispatchRow>, StoreError> {
        self.query_all(
            &format!(
                "{SELECT_DISPATCH} WHERE run_id = ?1 AND status IN ('starting','running') ORDER BY started_at, id"
            ),
            [run],
            dispatch_from_row,
        )
    }

    /// Prior failed or lost dispatches for `task_id` in `run`, ordered by attempt then start time.
    pub fn orchestration_task_failed_dispatches(
        &self,
        run: &str,
        task_id: &str,
    ) -> Result<Vec<OrchestrationDispatchRow>, StoreError> {
        self.query_all(
            &format!(
                "{SELECT_DISPATCH} WHERE run_id = ?1 AND task_id = ?2 \
                 AND status IN ('failed','lost') \
                 ORDER BY attempt, started_at, id"
            ),
            params![run, task_id],
            dispatch_from_row,
        )
    }
}

pub(super) fn insert_dispatch(
    transaction: &Transaction<'_>,
    dispatch: &OrchestrationDispatchRow,
) -> Result<(), StoreError> {
    transaction.execute(
        "INSERT INTO orchestration_dispatches \
         (id, run_id, task_id, role, session_id, workspace_id, kind, model, effort, branch, \
          status, attempt, prompt_path, summary, error, last_activity_at, started_at, finished_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
        params![
            dispatch.id,
            dispatch.run_id,
            dispatch.task_id,
            dispatch.role,
            dispatch.session_id,
            dispatch.workspace_id,
            dispatch.kind,
            dispatch.model,
            dispatch.effort,
            dispatch.branch,
            dispatch.status,
            dispatch.attempt,
            dispatch.prompt_path,
            dispatch.summary,
            dispatch.error,
            dispatch.last_activity_at,
            dispatch.started_at,
            dispatch.finished_at
        ],
    )?;
    Ok(())
}

pub(super) fn create_dispatch(
    transaction: &Transaction<'_>,
    dispatch: OrchestrationDispatchRow,
    now: i64,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
    if !run_exists(transaction, &dispatch.run_id)? {
        return Ok(Err(OrchestrationOutcome::RunNotFound(dispatch.run_id)));
    }
    if let Some(task_id) = &dispatch.task_id {
        let task_state = transaction
            .query_row(
                "SELECT status, circuit_broken FROM orchestration_tasks WHERE id = ?1 AND run_id = ?2",
                params![task_id, dispatch.run_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? != 0)),
            )
            .optional()?;
        let Some((task_status, circuit_broken)) = task_state else {
            return Ok(Err(OrchestrationOutcome::TaskNotFound(task_id.clone())));
        };
        if dispatch.role != "orchestrator" {
            if circuit_broken {
                return Ok(Err(OrchestrationOutcome::CircuitBroken(task_id.clone())));
            }
            if task_status != "ready" && task_status != "pending" {
                return Ok(Err(OrchestrationOutcome::InvalidTransition(format!(
                    "cannot dispatch task `{task_id}` in status `{task_status}`"
                ))));
            }
            transaction.execute(
                "UPDATE orchestration_tasks SET status = 'dispatched', updated_at = ?2 WHERE id = ?1",
                params![task_id, now],
            )?;
        }
    }
    insert_dispatch(transaction, &dispatch)?;
    Ok(Ok((
        Some(dispatch.run_id),
        Some(dispatch.id),
        String::new(),
    )))
}

pub struct DispatchPatch {
    pub dispatch_id: String,
    pub status: Option<String>,
    pub session_id: Option<String>,
    pub workspace_id: Option<String>,
    pub branch: Option<String>,
    pub prompt_path: Option<String>,
    pub summary: Option<String>,
    pub error: Option<String>,
    pub last_activity_at: Option<i64>,
    pub finished_at: Option<i64>,
}

pub(super) fn update_dispatch(
    transaction: &Transaction<'_>,
    patch: DispatchPatch,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
    let run = transaction
        .query_row(
            "SELECT run_id FROM orchestration_dispatches WHERE id = ?1",
            [&patch.dispatch_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    let Some(run_id) = run else {
        return Ok(Err(OrchestrationOutcome::DispatchNotFound(
            patch.dispatch_id,
        )));
    };
    transaction.execute(
        "UPDATE orchestration_dispatches \
         SET status = COALESCE(?2, status), \
             session_id = COALESCE(?3, session_id), \
             workspace_id = COALESCE(?4, workspace_id), \
             branch = COALESCE(?5, branch), \
             prompt_path = COALESCE(?6, prompt_path), \
             summary = COALESCE(?7, summary), \
             error = COALESCE(?8, error), \
             last_activity_at = COALESCE(?9, last_activity_at), \
             finished_at = COALESCE(?10, finished_at) \
         WHERE id = ?1",
        params![
            patch.dispatch_id,
            patch.status,
            patch.session_id,
            patch.workspace_id,
            patch.branch,
            patch.prompt_path,
            patch.summary,
            patch.error,
            patch.last_activity_at,
            patch.finished_at
        ],
    )?;
    Ok(Ok((Some(run_id), Some(patch.dispatch_id), String::new())))
}

pub struct WorkerDoneInput {
    pub dispatch_id: String,
    pub expected_session_id: Option<String>,
    pub success: bool,
    pub summary: Option<String>,
    pub error: Option<String>,
    pub escalation_gate: Option<OrchestrationGateRow>,
    pub message: Option<OrchestrationMessageRow>,
}

pub(super) fn worker_done(
    transaction: &Transaction<'_>,
    input: WorkerDoneInput,
    now: i64,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
    let row = transaction
        .query_row(
            "SELECT run_id, task_id, session_id, status FROM orchestration_dispatches WHERE id = ?1",
            [&input.dispatch_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((run_id, task_id, session_id, status)) = row else {
        return Ok(Err(OrchestrationOutcome::DispatchNotFound(
            input.dispatch_id,
        )));
    };
    if status != "starting" && status != "running" {
        return Ok(Err(OrchestrationOutcome::DispatchStale(input.dispatch_id)));
    }
    if let Some(expected) = &input.expected_session_id
        && session_id.as_deref() != Some(expected.as_str())
    {
        return Ok(Err(OrchestrationOutcome::DispatchStale(input.dispatch_id)));
    }

    let next_dispatch_status = if input.success { "completed" } else { "failed" };
    transaction.execute(
        "UPDATE orchestration_dispatches \
         SET status = ?2, \
             summary = COALESCE(?3, summary), \
             error = COALESCE(?4, error), \
             last_activity_at = ?5, \
             finished_at = ?5 \
         WHERE id = ?1",
        params![
            input.dispatch_id,
            next_dispatch_status,
            input.summary,
            input.error,
            now
        ],
    )?;

    let mut escalation_gate_id: Option<String> = None;
    let mut final_attempt_count: Option<i64> = None;
    if let Some(ref tid) = task_id {
        let task_counts = transaction
            .query_row(
                "SELECT attempt_count, max_attempts FROM orchestration_tasks WHERE id = ?1",
                [tid],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?;
        if let Some((attempt_count, max_attempts)) = task_counts {
            if input.success {
                final_attempt_count = Some(attempt_count);
                transaction.execute(
                    "UPDATE orchestration_tasks SET status = 'completed', updated_at = ?2 WHERE id = ?1",
                    params![tid, now],
                )?;
            } else {
                let next_attempt = attempt_count + 1;
                final_attempt_count = Some(next_attempt);
                let tripped = next_attempt >= max_attempts.max(1);
                let next_status = if tripped { "blocked" } else { "ready" };
                transaction.execute(
                    "UPDATE orchestration_tasks \
                     SET attempt_count = ?2, circuit_broken = ?3, status = ?4, updated_at = ?5 \
                     WHERE id = ?1",
                    params![tid, next_attempt, i64::from(tripped), next_status, now],
                )?;
                if tripped {
                    if let Some(mut gate) = input.escalation_gate {
                        gate.run_id = run_id.clone();
                        gate.task_id = Some(tid.clone());
                        if gate.title.is_empty() {
                            gate.title = format!("Task failed {next_attempt} consecutive attempts");
                        }
                        escalation_gate_id = Some(gate.id.clone());
                        insert_gate_row(transaction, &gate)?;
                    }
                    let (integrity_mode, run_phase) = transaction.query_row(
                        "SELECT integrity_mode, phase FROM orchestration_runs WHERE id = ?1",
                        [&run_id],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                    )?;
                    if run_phase == "running" {
                        let has_other_ready_task = transaction
                            .query_row(
                                "SELECT 1 FROM orchestration_tasks \
                                 WHERE run_id = ?1 AND id != ?2 AND circuit_broken = 0 \
                                   AND status IN ('ready','dispatched') \
                                 LIMIT 1",
                                params![run_id, tid],
                                |_| Ok(()),
                            )
                            .optional()?
                            .is_some();
                        let has_other_live_worker = transaction
                            .query_row(
                                "SELECT 1 FROM orchestration_dispatches \
                                 WHERE run_id = ?1 AND id != ?2 AND role != 'orchestrator' \
                                   AND status IN ('starting','running') \
                                 LIMIT 1",
                                params![run_id, input.dispatch_id],
                                |_| Ok(()),
                            )
                            .optional()?
                            .is_some();
                        if integrity_mode == "strict"
                            || (!has_other_ready_task && !has_other_live_worker)
                        {
                            transaction.execute(
                                "UPDATE orchestration_runs \
                                 SET phase = 'paused', pause_reason = 'circuit_breaker' \
                                 WHERE id = ?1",
                                [&run_id],
                            )?;
                        }
                    }
                }
            }
        }
    }

    let mut message_id: Option<String> = None;
    if let Some(mut msg) = input.message {
        msg.run_id = run_id.clone();
        if msg.dispatch_id.is_none() {
            msg.dispatch_id = Some(input.dispatch_id.clone());
        }
        if msg.task_id.is_none() {
            msg.task_id = task_id.clone();
        }
        if msg.delivered_at.is_none() {
            msg.delivered_at = Some(now);
        }
        let (id, _seq) = insert_message(transaction, &msg)?;
        message_id = Some(id);
    }

    let attempt_json = match final_attempt_count {
        Some(count) => count.to_string(),
        None => "null".to_owned(),
    };
    let detail = format!(
        r#"{{"dispatch_id":{},"task_id":{},"gate_id":{},"message_id":{},"attempt_count":{attempt_json}}}"#,
        json_str(&input.dispatch_id),
        json_opt_str(task_id.as_deref()),
        json_opt_str(escalation_gate_id.as_deref()),
        json_opt_str(message_id.as_deref()),
    );
    Ok(Ok((Some(run_id), Some(input.dispatch_id), detail)))
}
