use rusqlite::{OptionalExtension, Row, Transaction, params};

use crate::error::StoreError;
use crate::store::Store;

use super::runs::run_exists;
use super::{Applied, OrchestrationOutcome};

/// `status` is one of `pending`, `ready`, `dispatched`, `completed`, `failed`, `blocked`; a CHECK refuses others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestrationTaskRow {
    pub id: String,
    pub run_id: String,
    pub milestone_id: Option<String>,
    pub role: String,
    pub title: String,
    pub body: String,
    pub status: String,
    pub depends_on_json: String,
    pub owned_paths_json: String,
    pub attempt_count: i64,
    pub max_attempts: i64,
    pub circuit_broken: bool,
    pub priority: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

impl OrchestrationTaskRow {
    /// Constructs a legacy `worker` task row with default Teamwork columns.
    pub fn simple(
        id: impl Into<String>,
        run_id: impl Into<String>,
        title: impl Into<String>,
        body: impl Into<String>,
        status: impl Into<String>,
        created_at: i64,
        updated_at: i64,
    ) -> Self {
        Self {
            id: id.into(),
            run_id: run_id.into(),
            milestone_id: None,
            role: "worker".to_owned(),
            title: title.into(),
            body: body.into(),
            status: status.into(),
            depends_on_json: "[]".to_owned(),
            owned_paths_json: "[]".to_owned(),
            attempt_count: 0,
            max_attempts: 3,
            circuit_broken: false,
            priority: 0,
            created_at,
            updated_at,
        }
    }
}

const SELECT_TASK: &str = "SELECT id, run_id, milestone_id, role, title, body, status, depends_on_json, \
     owned_paths_json, attempt_count, max_attempts, circuit_broken, priority, created_at, updated_at \
     FROM orchestration_tasks";

fn task_from_row(row: &Row<'_>) -> rusqlite::Result<OrchestrationTaskRow> {
    let cb: i64 = row.get("circuit_broken")?;
    Ok(OrchestrationTaskRow {
        id: row.get("id")?,
        run_id: row.get("run_id")?,
        milestone_id: row.get("milestone_id")?,
        role: row.get("role")?,
        title: row.get("title")?,
        body: row.get("body")?,
        status: row.get("status")?,
        depends_on_json: row.get("depends_on_json")?,
        owned_paths_json: row.get("owned_paths_json")?,
        attempt_count: row.get("attempt_count")?,
        max_attempts: row.get("max_attempts")?,
        circuit_broken: cb != 0,
        priority: row.get("priority")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

impl Store {
    pub fn orchestration_task(&self, id: &str) -> Result<Option<OrchestrationTaskRow>, StoreError> {
        self.query_optional(&format!("{SELECT_TASK} WHERE id = ?1"), [id], task_from_row)
    }

    /// The tasks of `run`, oldest first, optionally filtered by `status` and `milestone_id`.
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

    /// The tasks of `run` filtered by optional `status` and optional `milestone_id`, ordered by priority DESC then created_at.
    pub fn orchestration_tasks_filtered(
        &self,
        run: &str,
        status: Option<&str>,
        milestone_id: Option<&str>,
    ) -> Result<Vec<OrchestrationTaskRow>, StoreError> {
        self.query_all(
            &format!(
                "{SELECT_TASK} WHERE run_id = ?1 \
                 AND (?2 IS NULL OR status = ?2) \
                 AND (?3 IS NULL OR milestone_id = ?3) \
                 ORDER BY priority DESC, created_at, id"
            ),
            params![run, status, milestone_id],
            task_from_row,
        )
    }
}

pub(super) fn create_task(
    transaction: &Transaction<'_>,
    task: OrchestrationTaskRow,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
    if !run_exists(transaction, &task.run_id)? {
        return Ok(Err(OrchestrationOutcome::RunNotFound(task.run_id)));
    }
    if let Some(milestone_id) = &task.milestone_id {
        let belongs = transaction
            .query_row(
                "SELECT 1 FROM orchestration_milestones WHERE id = ?1 AND run_id = ?2",
                params![milestone_id, task.run_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !belongs {
            return Ok(Err(OrchestrationOutcome::MilestoneNotFound(
                milestone_id.clone(),
            )));
        }
    }
    transaction.execute(
        "INSERT INTO orchestration_tasks \
         (id, run_id, milestone_id, role, title, body, status, depends_on_json, owned_paths_json, \
          attempt_count, max_attempts, circuit_broken, priority, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            task.id,
            task.run_id,
            task.milestone_id,
            task.role,
            task.title,
            task.body,
            task.status,
            task.depends_on_json,
            task.owned_paths_json,
            task.attempt_count,
            task.max_attempts,
            i64::from(task.circuit_broken),
            task.priority,
            task.created_at,
            task.updated_at
        ],
    )?;
    Ok(Ok((Some(task.run_id), Some(task.id), String::new())))
}

pub(super) fn update_task(
    transaction: &Transaction<'_>,
    task_id: String,
    status: Option<String>,
    attempt_count: Option<i64>,
    circuit_broken: Option<bool>,
    priority: Option<i64>,
    now: i64,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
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
    let cb = circuit_broken.map(i64::from);
    transaction.execute(
        "UPDATE orchestration_tasks \
         SET status = COALESCE(?2, status), \
             attempt_count = COALESCE(?3, attempt_count), \
             circuit_broken = COALESCE(?4, circuit_broken), \
             priority = COALESCE(?5, priority), \
             updated_at = ?6 \
         WHERE id = ?1",
        params![task_id, status, attempt_count, cb, priority, now],
    )?;
    Ok(Ok((Some(run), Some(task_id), String::new())))
}
