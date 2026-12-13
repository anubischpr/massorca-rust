use rusqlite::{OptionalExtension, Row, Transaction, params};

use crate::error::StoreError;
use crate::store::Store;

use super::runs::run_exists;
use super::{Applied, OrchestrationOutcome, check_milestone_in_run, check_task_in_run};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestrationGateRow {
    pub id: String,
    pub run_id: String,
    pub milestone_id: Option<String>,
    pub task_id: Option<String>,
    pub gate_type: String,
    pub title: String,
    pub body: String,
    pub options_json: String,
    pub status: String,
    pub decision: Option<String>,
    pub resolved_by: Option<String>,
    pub created_at: i64,
    pub resolved_at: Option<i64>,
}

const SELECT_GATE: &str = "SELECT id, run_id, milestone_id, task_id, gate_type, title, body, options_json, \
     status, decision, resolved_by, created_at, resolved_at FROM orchestration_gates";

fn gate_from_row(row: &Row<'_>) -> rusqlite::Result<OrchestrationGateRow> {
    Ok(OrchestrationGateRow {
        id: row.get("id")?,
        run_id: row.get("run_id")?,
        milestone_id: row.get("milestone_id")?,
        task_id: row.get("task_id")?,
        gate_type: row.get("gate_type")?,
        title: row.get("title")?,
        body: row.get("body")?,
        options_json: row.get("options_json")?,
        status: row.get("status")?,
        decision: row.get("decision")?,
        resolved_by: row.get("resolved_by")?,
        created_at: row.get("created_at")?,
        resolved_at: row.get("resolved_at")?,
    })
}

impl Store {
    pub fn orchestration_gate(&self, id: &str) -> Result<Option<OrchestrationGateRow>, StoreError> {
        self.query_optional(&format!("{SELECT_GATE} WHERE id = ?1"), [id], gate_from_row)
    }

    /// Gates of `run`, oldest first, optionally filtered by `status`.
    pub fn orchestration_gates(
        &self,
        run: &str,
        status: Option<&str>,
    ) -> Result<Vec<OrchestrationGateRow>, StoreError> {
        self.query_all(
            &format!(
                "{SELECT_GATE} WHERE run_id = ?1 AND (?2 IS NULL OR status = ?2) ORDER BY created_at, id"
            ),
            params![run, status],
            gate_from_row,
        )
    }
}

pub(super) fn insert_gate_row(
    transaction: &Transaction<'_>,
    gate: &OrchestrationGateRow,
) -> Result<(), StoreError> {
    transaction.execute(
        "INSERT INTO orchestration_gates \
         (id, run_id, milestone_id, task_id, gate_type, title, body, options_json, status, \
          decision, resolved_by, created_at, resolved_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            gate.id,
            gate.run_id,
            gate.milestone_id,
            gate.task_id,
            gate.gate_type,
            gate.title,
            gate.body,
            gate.options_json,
            gate.status,
            gate.decision,
            gate.resolved_by,
            gate.created_at,
            gate.resolved_at
        ],
    )?;
    Ok(())
}

pub(super) fn create_gate(
    transaction: &Transaction<'_>,
    gate: OrchestrationGateRow,
    pause_run: bool,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
    if !run_exists(transaction, &gate.run_id)? {
        return Ok(Err(OrchestrationOutcome::RunNotFound(gate.run_id)));
    }
    if let Some(err) =
        check_milestone_in_run(transaction, gate.milestone_id.as_deref(), &gate.run_id)?
    {
        return Ok(Err(err));
    }
    if let Some(err) = check_task_in_run(transaction, gate.task_id.as_deref(), &gate.run_id)? {
        return Ok(Err(err));
    }
    insert_gate_row(transaction, &gate)?;
    if pause_run {
        match gate.gate_type.as_str() {
            "plan_approval" => {
                transaction.execute(
                    "UPDATE orchestration_runs SET phase = 'awaiting_plan_approval', pause_reason = NULL WHERE id = ?1",
                    [&gate.run_id],
                )?;
            }
            "escalation" | "merge_conflict" => {
                transaction.execute(
                    "UPDATE orchestration_runs SET phase = 'paused', pause_reason = 'gate' WHERE id = ?1",
                    [&gate.run_id],
                )?;
            }
            _ => {}
        }
    }
    Ok(Ok((Some(gate.run_id), Some(gate.id), String::new())))
}

pub(super) fn resolve_gate(
    transaction: &Transaction<'_>,
    gate_id: String,
    status: String,
    decision: Option<String>,
    resolved_by: Option<String>,
    now: i64,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
    let row = transaction
        .query_row(
            "SELECT run_id, task_id, gate_type, status FROM orchestration_gates WHERE id = ?1",
            [&gate_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((run_id, task_id, gate_type, current_status)) = row else {
        return Ok(Err(OrchestrationOutcome::GateNotFound(gate_id)));
    };
    if current_status != "pending" {
        return Ok(Err(OrchestrationOutcome::GateAlreadyResolved(gate_id)));
    }
    transaction.execute(
        "UPDATE orchestration_gates \
         SET status = ?2, decision = ?3, resolved_by = ?4, resolved_at = ?5 \
         WHERE id = ?1",
        params![gate_id, status, decision, resolved_by, now],
    )?;

    if gate_type == "plan_approval" && status == "approved" {
        transaction.execute(
            "UPDATE orchestration_runs \
             SET phase = 'running', pause_reason = NULL \
             WHERE id = ?1 AND phase IN ('planning','awaiting_plan_approval','paused')",
            [&run_id],
        )?;
    } else if gate_type == "merge_conflict"
        && matches!(status.as_str(), "resolved" | "approved" | "rejected")
    {
        let decision_norm = decision.as_deref().map(|d| d.trim().to_ascii_lowercase());
        let is_skip = decision_norm.as_deref() == Some("skip");
        if (status == "rejected" || is_skip)
            && let Some(ref tid) = task_id
        {
            transaction.execute(
                "UPDATE orchestration_tasks \
                 SET status = 'blocked', updated_at = ?2 \
                 WHERE id = ?1",
                params![tid, now],
            )?;
        }
        if status != "rejected" {
            transaction.execute(
                "UPDATE orchestration_runs \
                 SET phase = 'running', pause_reason = NULL \
                 WHERE id = ?1 AND phase = 'paused' AND pause_reason IN ('gate','circuit_breaker')",
                [&run_id],
            )?;
        }
    } else if gate_type == "escalation" && matches!(status.as_str(), "resolved" | "approved") {
        let decision_norm = decision.as_deref().map(|d| d.trim().to_ascii_lowercase());
        let is_skip = decision_norm.as_deref() == Some("skip");
        let is_abort = decision_norm.as_deref() == Some("abort");
        if !is_skip
            && !is_abort
            && let Some(ref tid) = task_id
        {
            transaction.execute(
                "UPDATE orchestration_tasks \
                 SET circuit_broken = 0, attempt_count = 0, status = 'ready', updated_at = ?2 \
                 WHERE id = ?1",
                params![tid, now],
            )?;
        }
        if !is_abort {
            transaction.execute(
                "UPDATE orchestration_runs \
                 SET phase = 'running', pause_reason = NULL \
                 WHERE id = ?1 AND phase = 'paused' AND pause_reason IN ('gate','circuit_breaker')",
                [&run_id],
            )?;
        }
    }

    Ok(Ok((Some(run_id), Some(gate_id), status)))
}
