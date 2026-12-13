use rusqlite::{Row, Transaction, params};

use crate::error::StoreError;
use crate::store::Store;

use super::runs::run_exists;
use super::{
    Applied, OrchestrationOutcome, check_dispatch_in_run, check_milestone_in_run, check_task_in_run,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestrationArtifactRow {
    pub id: String,
    pub run_id: String,
    pub milestone_id: Option<String>,
    pub task_id: Option<String>,
    pub dispatch_id: Option<String>,
    pub kind: String,
    pub name: String,
    pub content: String,
    pub created_at: i64,
    pub updated_at: i64,
}

const SELECT_ARTIFACT: &str = "SELECT id, run_id, milestone_id, task_id, dispatch_id, kind, name, content, created_at, updated_at \
     FROM orchestration_artifacts";

fn artifact_from_row(row: &Row<'_>) -> rusqlite::Result<OrchestrationArtifactRow> {
    Ok(OrchestrationArtifactRow {
        id: row.get("id")?,
        run_id: row.get("run_id")?,
        milestone_id: row.get("milestone_id")?,
        task_id: row.get("task_id")?,
        dispatch_id: row.get("dispatch_id")?,
        kind: row.get("kind")?,
        name: row.get("name")?,
        content: row.get("content")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

impl Store {
    pub fn orchestration_artifact(
        &self,
        id: &str,
    ) -> Result<Option<OrchestrationArtifactRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_ARTIFACT} WHERE id = ?1"),
            [id],
            artifact_from_row,
        )
    }

    pub fn orchestration_artifact_by_name(
        &self,
        run: &str,
        kind: &str,
        name: &str,
    ) -> Result<Option<OrchestrationArtifactRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_ARTIFACT} WHERE run_id = ?1 AND kind = ?2 AND name = ?3"),
            params![run, kind, name],
            artifact_from_row,
        )
    }

    /// Artifacts of `run`, oldest first, optionally filtered by `kind` and `milestone_id`.
    pub fn orchestration_artifacts(
        &self,
        run: &str,
        kind: Option<&str>,
        milestone_id: Option<&str>,
    ) -> Result<Vec<OrchestrationArtifactRow>, StoreError> {
        self.query_all(
            &format!(
                "{SELECT_ARTIFACT} WHERE run_id = ?1 \
                 AND (?2 IS NULL OR kind = ?2) \
                 AND (?3 IS NULL OR milestone_id = ?3) \
                 ORDER BY created_at, id"
            ),
            params![run, kind, milestone_id],
            artifact_from_row,
        )
    }
}

pub(super) fn upsert_artifact_row(
    transaction: &Transaction<'_>,
    artifact: &OrchestrationArtifactRow,
) -> Result<String, StoreError> {
    transaction.execute(
        "INSERT INTO orchestration_artifacts \
         (id, run_id, milestone_id, task_id, dispatch_id, kind, name, content, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
         ON CONFLICT(run_id, kind, name) DO UPDATE SET \
             milestone_id = COALESCE(excluded.milestone_id, orchestration_artifacts.milestone_id), \
             task_id = COALESCE(excluded.task_id, orchestration_artifacts.task_id), \
             dispatch_id = COALESCE(excluded.dispatch_id, orchestration_artifacts.dispatch_id), \
             content = excluded.content, \
             updated_at = excluded.updated_at",
        params![
            artifact.id,
            artifact.run_id,
            artifact.milestone_id,
            artifact.task_id,
            artifact.dispatch_id,
            artifact.kind,
            artifact.name,
            artifact.content,
            artifact.created_at,
            artifact.updated_at
        ],
    )?;
    let stored_id: String = transaction.query_row(
        "SELECT id FROM orchestration_artifacts WHERE run_id = ?1 AND kind = ?2 AND name = ?3",
        params![artifact.run_id, artifact.kind, artifact.name],
        |row| row.get(0),
    )?;
    Ok(stored_id)
}

pub(super) fn upsert_artifact(
    transaction: &Transaction<'_>,
    artifact: OrchestrationArtifactRow,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
    if !run_exists(transaction, &artifact.run_id)? {
        return Ok(Err(OrchestrationOutcome::RunNotFound(artifact.run_id)));
    }
    if let Some(err) = check_milestone_in_run(
        transaction,
        artifact.milestone_id.as_deref(),
        &artifact.run_id,
    )? {
        return Ok(Err(err));
    }
    if let Some(err) =
        check_task_in_run(transaction, artifact.task_id.as_deref(), &artifact.run_id)?
    {
        return Ok(Err(err));
    }
    if let Some(err) = check_dispatch_in_run(
        transaction,
        artifact.dispatch_id.as_deref(),
        &artifact.run_id,
    )? {
        return Ok(Err(err));
    }
    let stored_id = upsert_artifact_row(transaction, &artifact)?;
    Ok(Ok((Some(artifact.run_id), Some(stored_id), String::new())))
}
