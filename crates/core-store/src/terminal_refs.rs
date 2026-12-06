use rusqlite::{Row, params};

use crate::error::StoreError;
use crate::now_ms;
use crate::store::Store;

/// One row of `terminal_references`: links a terminal owned by `source_workspace_id` into `workspace_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalReferenceRow {
    pub workspace_id: String,
    pub terminal_id: String,
    pub source_workspace_id: String,
    pub created_at: i64,
}

impl Store {
    /// Persists a reference from `workspace_id` to `terminal_id` (owned by `source_workspace_id`).
    /// Idempotent: if the reference already exists, returns the existing row unchanged.
    pub fn add_terminal_reference(
        &self,
        workspace_id: &str,
        terminal_id: &str,
        source_workspace_id: &str,
    ) -> Result<TerminalReferenceRow, StoreError> {
        let created_at = now_ms();
        self.lock().execute(
            "INSERT INTO terminal_references (workspace_id, terminal_id, source_workspace_id, created_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(workspace_id, terminal_id) DO NOTHING",
            params![workspace_id, terminal_id, source_workspace_id, created_at],
        )?;
        self.get_terminal_reference(workspace_id, terminal_id)?
            .ok_or_else(|| StoreError::Constraint {
                constraint: "terminal_references row missing after insert".to_owned(),
            })
    }

    /// Removes the reference from `workspace_id` to `terminal_id`. Returns whether a row was removed.
    pub fn remove_terminal_reference(
        &self,
        workspace_id: &str,
        terminal_id: &str,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "DELETE FROM terminal_references WHERE workspace_id = ?1 AND terminal_id = ?2",
            params![workspace_id, terminal_id],
        )?;
        Ok(changed > 0)
    }

    /// Removes every reference pointing to `terminal_id` across all workspaces.
    pub fn delete_terminal_references_by_terminal(
        &self,
        terminal_id: &str,
    ) -> Result<usize, StoreError> {
        let changed = self.lock().execute(
            "DELETE FROM terminal_references WHERE terminal_id = ?1",
            [terminal_id],
        )?;
        Ok(changed)
    }

    /// Returns one reference row for `workspace_id` and `terminal_id`, if present.
    pub fn get_terminal_reference(
        &self,
        workspace_id: &str,
        terminal_id: &str,
    ) -> Result<Option<TerminalReferenceRow>, StoreError> {
        self.query_optional(
            "SELECT workspace_id, terminal_id, source_workspace_id, created_at
             FROM terminal_references
             WHERE workspace_id = ?1 AND terminal_id = ?2",
            params![workspace_id, terminal_id],
            reference_from_row,
        )
    }

    /// Lists all terminal references for `workspace_id`, oldest first.
    pub fn list_terminal_references(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<TerminalReferenceRow>, StoreError> {
        self.query_all(
            "SELECT workspace_id, terminal_id, source_workspace_id, created_at
             FROM terminal_references
             WHERE workspace_id = ?1
             ORDER BY created_at, terminal_id",
            [workspace_id],
            reference_from_row,
        )
    }
}

fn reference_from_row(row: &Row<'_>) -> rusqlite::Result<TerminalReferenceRow> {
    Ok(TerminalReferenceRow {
        workspace_id: row.get("workspace_id")?,
        terminal_id: row.get("terminal_id")?,
        source_workspace_id: row.get("source_workspace_id")?,
        created_at: row.get("created_at")?,
    })
}
