use rusqlite::{OptionalExtension, Row, Transaction, params};

use crate::error::StoreError;
use crate::store::Store;

use super::runs::run_exists;
use super::{Applied, OrchestrationOutcome};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestrationMilestoneRow {
    pub id: String,
    pub run_id: String,
    pub seq: i64,
    pub title: String,
    pub goal: String,
    pub status: String,
    pub checkpoint_ref: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

const SELECT_MILESTONE: &str = "SELECT id, run_id, seq, title, goal, status, checkpoint_ref, created_at, updated_at \
     FROM orchestration_milestones";

fn milestone_from_row(row: &Row<'_>) -> rusqlite::Result<OrchestrationMilestoneRow> {
    Ok(OrchestrationMilestoneRow {
        id: row.get("id")?,
        run_id: row.get("run_id")?,
        seq: row.get("seq")?,
        title: row.get("title")?,
        goal: row.get("goal")?,
        status: row.get("status")?,
        checkpoint_ref: row.get("checkpoint_ref")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

impl Store {
    pub fn orchestration_milestone(
        &self,
        id: &str,
    ) -> Result<Option<OrchestrationMilestoneRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_MILESTONE} WHERE id = ?1"),
            [id],
            milestone_from_row,
        )
    }

    /// Milestones of `run` in `seq` order, optionally filtered by `status`.
    pub fn orchestration_milestones(
        &self,
        run: &str,
        status: Option<&str>,
    ) -> Result<Vec<OrchestrationMilestoneRow>, StoreError> {
        self.query_all(
            &format!(
                "{SELECT_MILESTONE} WHERE run_id = ?1 AND (?2 IS NULL OR status = ?2) ORDER BY seq, id"
            ),
            params![run, status],
            milestone_from_row,
        )
    }
}

pub(super) fn create_milestone(
    transaction: &Transaction<'_>,
    mut milestone: OrchestrationMilestoneRow,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
    if !run_exists(transaction, &milestone.run_id)? {
        return Ok(Err(OrchestrationOutcome::RunNotFound(milestone.run_id)));
    }
    if milestone.seq <= 0 {
        let next_seq: i64 = transaction.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM orchestration_milestones WHERE run_id = ?1",
            [&milestone.run_id],
            |row| row.get(0),
        )?;
        milestone.seq = next_seq;
    }
    transaction.execute(
        "INSERT INTO orchestration_milestones \
         (id, run_id, seq, title, goal, status, checkpoint_ref, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            milestone.id,
            milestone.run_id,
            milestone.seq,
            milestone.title,
            milestone.goal,
            milestone.status,
            milestone.checkpoint_ref,
            milestone.created_at,
            milestone.updated_at
        ],
    )?;
    Ok(Ok((
        Some(milestone.run_id),
        Some(milestone.id),
        milestone.seq.to_string(),
    )))
}

pub(super) fn update_milestone_status(
    transaction: &Transaction<'_>,
    milestone_id: String,
    status: Option<String>,
    checkpoint_ref: Option<String>,
    now: i64,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
    let run = transaction
        .query_row(
            "SELECT run_id FROM orchestration_milestones WHERE id = ?1",
            [&milestone_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    let Some(run_id) = run else {
        return Ok(Err(OrchestrationOutcome::MilestoneNotFound(milestone_id)));
    };
    transaction.execute(
        "UPDATE orchestration_milestones \
         SET status = COALESCE(?2, status), \
             checkpoint_ref = COALESCE(?3, checkpoint_ref), \
             updated_at = ?4 \
         WHERE id = ?1",
        params![milestone_id, status, checkpoint_ref, now],
    )?;
    Ok(Ok((Some(run_id), Some(milestone_id), String::new())))
}
