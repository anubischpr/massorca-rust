use rusqlite::{OptionalExtension, Row, Transaction, params};

use crate::error::StoreError;
use crate::store::Store;

use super::{Applied, OrchestrationOutcome};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestrationRunRow {
    pub id: String,
    pub title: String,
    pub project_id: Option<String>,
    pub base_workspace_id: Option<String>,
    pub origin_session_id: Option<String>,
    pub mode: String,
    pub phase: String,
    pub pause_reason: Option<String>,
    pub integrity_mode: String,
    pub integration_branch: Option<String>,
    pub integration_workspace_id: Option<String>,
    pub config_json: String,
    pub created_at: i64,
}

impl OrchestrationRunRow {
    /// Constructs a legacy `manual` mode row with default Teamwork columns.
    pub fn manual(
        id: impl Into<String>,
        title: impl Into<String>,
        project_id: Option<String>,
        base_workspace_id: Option<String>,
        created_at: i64,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            project_id,
            base_workspace_id,
            origin_session_id: None,
            mode: "manual".to_owned(),
            phase: "running".to_owned(),
            pause_reason: None,
            integrity_mode: "balanced".to_owned(),
            integration_branch: None,
            integration_workspace_id: None,
            config_json: "{}".to_owned(),
            created_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestrationBindingRow {
    pub id: String,
    pub run_id: String,
    pub terminal_id: Option<String>,
    pub session_id: Option<String>,
    pub bound_at: i64,
}

const SELECT_RUN: &str = "SELECT id, title, project_id, base_workspace_id, mode, phase, pause_reason, \
     integrity_mode, integration_branch, integration_workspace_id, config_json, created_at, origin_session_id \
     FROM orchestration_runs";

const SELECT_RUN_ALIAS_R: &str = "SELECT r.id, r.title, r.project_id, r.base_workspace_id, r.mode, r.phase, \
     r.pause_reason, r.integrity_mode, r.integration_branch, r.integration_workspace_id, r.config_json, r.created_at, \
     r.origin_session_id";

pub(super) fn run_from_row(row: &Row<'_>) -> rusqlite::Result<OrchestrationRunRow> {
    Ok(OrchestrationRunRow {
        id: row.get("id")?,
        title: row.get("title")?,
        project_id: row.get("project_id")?,
        base_workspace_id: row.get("base_workspace_id")?,
        origin_session_id: row.get("origin_session_id")?,
        mode: row.get("mode")?,
        phase: row.get("phase")?,
        pause_reason: row.get("pause_reason")?,
        integrity_mode: row.get("integrity_mode")?,
        integration_branch: row.get("integration_branch")?,
        integration_workspace_id: row.get("integration_workspace_id")?,
        config_json: row.get("config_json")?,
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

impl Store {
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

    /// Runs matching `mode` and optional `phase`, oldest first.
    pub fn orchestration_runs_by_mode_and_phase(
        &self,
        mode: &str,
        phase: Option<&str>,
    ) -> Result<Vec<OrchestrationRunRow>, StoreError> {
        self.query_all(
            &format!(
                "{SELECT_RUN} WHERE mode = ?1 AND (?2 IS NULL OR phase = ?2) ORDER BY created_at, id"
            ),
            params![mode, phase],
            run_from_row,
        )
    }

    /// The Run `terminal` is bound to.
    pub fn orchestration_bound_run(
        &self,
        terminal: &str,
    ) -> Result<Option<OrchestrationRunRow>, StoreError> {
        self.query_optional(
            &format!(
                "{SELECT_RUN_ALIAS_R} FROM orchestration_bindings b \
                 JOIN orchestration_runs r ON r.id = b.run_id \
                 WHERE b.terminal_id = ?1"
            ),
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
            &format!(
                "{SELECT_RUN_ALIAS_R} FROM orchestration_bindings b \
                 JOIN orchestration_runs r ON r.id = b.run_id \
                 WHERE b.session_id = ?1"
            ),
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
}

pub(super) fn run_exists(transaction: &Transaction<'_>, run: &str) -> Result<bool, StoreError> {
    Ok(transaction
        .query_row(
            "SELECT 1 FROM orchestration_runs WHERE id = ?1",
            [run],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

pub(super) fn bind_terminal(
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

pub(super) fn bind_session(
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

pub(super) fn create_run(
    transaction: &Transaction<'_>,
    run: OrchestrationRunRow,
    terminal: Option<String>,
    session_id: Option<String>,
    now: i64,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
    // Resolve the caller once, without turning a terminal binding into a session binding.
    let origin_session_id = match (&session_id, &terminal) {
        (None, Some(id)) => Store::agent_session_id_for_terminal_in(transaction, id)?,
        _ => session_id.clone(),
    };
    transaction.execute(
        "INSERT INTO orchestration_runs \
         (id, title, project_id, base_workspace_id, mode, phase, pause_reason, integrity_mode, \
          integration_branch, integration_workspace_id, config_json, created_at, origin_session_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            run.id,
            run.title,
            run.project_id,
            run.base_workspace_id,
            run.mode,
            run.phase,
            run.pause_reason,
            run.integrity_mode,
            run.integration_branch,
            run.integration_workspace_id,
            run.config_json,
            run.created_at,
            origin_session_id,
        ],
    )?;
    if let Some(terminal) = &terminal {
        bind_terminal(transaction, terminal, &run.id, now)?;
    }
    if let Some(session_id) = &session_id {
        bind_session(transaction, session_id, &run.id, now)?;
    }
    Ok(Ok((
        Some(run.id.clone()),
        Some(run.id),
        terminal.unwrap_or_default(),
    )))
}

pub(super) fn use_run(
    transaction: &Transaction<'_>,
    run_id: String,
    terminal: Option<String>,
    session_id: Option<String>,
    now: i64,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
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
    Ok(Ok((Some(run_id), subject, detail)))
}

pub(super) fn update_run_phase(
    transaction: &Transaction<'_>,
    run_id: String,
    phase: String,
    pause_reason: Option<String>,
    clear_pause_reason: bool,
    integration_branch: Option<String>,
    integration_workspace_id: Option<String>,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
    if !run_exists(transaction, &run_id)? {
        return Ok(Err(OrchestrationOutcome::RunNotFound(run_id)));
    }
    let next_pause = if clear_pause_reason {
        None
    } else if pause_reason.is_some() {
        pause_reason
    } else if phase == "paused" {
        transaction.query_row(
            "SELECT pause_reason FROM orchestration_runs WHERE id = ?1",
            [&run_id],
            |row| row.get::<_, Option<String>>(0),
        )?
    } else {
        None
    };
    transaction.execute(
        "UPDATE orchestration_runs \
         SET phase = ?2, \
             pause_reason = ?3, \
             integration_branch = COALESCE(?4, integration_branch), \
             integration_workspace_id = COALESCE(?5, integration_workspace_id) \
         WHERE id = ?1",
        params![
            run_id,
            phase,
            next_pause,
            integration_branch,
            integration_workspace_id
        ],
    )?;
    Ok(Ok((Some(run_id.clone()), Some(run_id), phase)))
}

pub(super) fn update_run_config(
    transaction: &Transaction<'_>,
    run_id: String,
    config_json: String,
) -> Result<Result<Applied, OrchestrationOutcome>, StoreError> {
    if !run_exists(transaction, &run_id)? {
        return Ok(Err(OrchestrationOutcome::RunNotFound(run_id)));
    }
    transaction.execute(
        "UPDATE orchestration_runs SET config_json = ?2 WHERE id = ?1",
        params![run_id, config_json],
    )?;
    Ok(Ok((Some(run_id.clone()), Some(run_id), String::new())))
}
