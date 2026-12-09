use rusqlite::{Row, params};

use crate::error::StoreError;
use crate::store::Store;

/// One row of `team_projects`: a project of a team, with its own Board and Brief.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamProjectRow {
    pub id: String,
    pub team_id: String,
    pub name: String,
    pub goal: String,
    pub brief: String,
    pub created_at: i64,
    /// The Workspaces project the code comes from; cleared when that project is removed.
    pub source_project_id: Option<String>,
    /// Where the owner said the code is (`existing_repository` or `new_folder_with_git`); recorded only.
    pub code_source: Option<String>,
    /// When the project was archived (`None` when active).
    pub archived_at: Option<i64>,
}

const SELECT_TEAM_PROJECTS: &str = "SELECT id, team_id, name, goal, brief, created_at, source_project_id, code_source, archived_at FROM team_projects";

fn team_project_from_row(row: &Row<'_>) -> rusqlite::Result<TeamProjectRow> {
    Ok(TeamProjectRow {
        id: row.get("id")?,
        team_id: row.get("team_id")?,
        name: row.get("name")?,
        goal: row.get("goal")?,
        brief: row.get("brief")?,
        created_at: row.get("created_at")?,
        source_project_id: row.get("source_project_id")?,
        code_source: row.get("code_source")?,
        archived_at: row.get("archived_at")?,
    })
}

impl Store {
    /// Inserts a team project. A duplicate id, or a name taken in its team, is `StoreError::Conflict`.
    pub fn insert_team_project(&self, row: &TeamProjectRow) -> Result<(), StoreError> {
        self.lock().execute(
            "INSERT INTO team_projects (id, team_id, name, goal, brief, created_at, source_project_id, code_source, archived_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                row.id,
                row.team_id,
                row.name,
                row.goal,
                row.brief,
                row.created_at,
                row.source_project_id,
                row.code_source,
                row.archived_at
            ],
        )?;
        Ok(())
    }

    pub fn get_team_project(&self, id: &str) -> Result<Option<TeamProjectRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_TEAM_PROJECTS} WHERE id = ?1"),
            [id],
            team_project_from_row,
        )
    }

    /// Finds a project by exact `name` within `team_id`: owned projects take priority, then linked projects.
    pub fn find_team_project_by_name(
        &self,
        team_id: &str,
        name: &str,
    ) -> Result<Option<TeamProjectRow>, StoreError> {
        if let Some(owned) = self.query_optional(
            &format!("{SELECT_TEAM_PROJECTS} WHERE team_id = ?1 AND name = ?2"),
            [team_id, name],
            team_project_from_row,
        )? {
            return Ok(Some(owned));
        }
        self.query_optional(
            "SELECT tp.id, tp.team_id, tp.name, tp.goal, tp.brief, tp.created_at, tp.source_project_id, tp.code_source, tp.archived_at
             FROM team_projects tp
             JOIN team_project_links l ON l.project_id = tp.id
             WHERE l.team_id = ?1 AND tp.name = ?2
             ORDER BY tp.created_at, tp.id
             LIMIT 1",
            [team_id, name],
            team_project_from_row,
        )
    }

    /// Every project owned by or linked to `team_id`, in creation order.
    pub fn list_team_projects(&self, team_id: &str) -> Result<Vec<TeamProjectRow>, StoreError> {
        self.query_all(
            &format!(
                "{SELECT_TEAM_PROJECTS}
                 WHERE team_id = ?1
                    OR EXISTS (SELECT 1 FROM team_project_links l WHERE l.project_id = team_projects.id AND l.team_id = ?1)
                 ORDER BY created_at, id"
            ),
            [team_id],
            team_project_from_row,
        )
    }

    /// Links `team_id` to `project_id` (`INSERT OR IGNORE` so repeat links are idempotent).
    pub fn link_team_to_project(
        &self,
        project_id: &str,
        team_id: &str,
        created_at: i64,
    ) -> Result<(), StoreError> {
        self.lock().execute(
            "INSERT OR IGNORE INTO team_project_links (project_id, team_id, created_at) VALUES (?1, ?2, ?3)",
            params![project_id, team_id, created_at],
        )?;
        Ok(())
    }

    /// Unlinks `team_id` from `project_id`; returns whether a link row was removed.
    pub fn unlink_team_from_project(
        &self,
        project_id: &str,
        team_id: &str,
    ) -> Result<bool, StoreError> {
        let removed = self.lock().execute(
            "DELETE FROM team_project_links WHERE project_id = ?1 AND team_id = ?2",
            params![project_id, team_id],
        )?;
        Ok(removed > 0)
    }

    /// Additional team ids linked to `project_id`, in link order.
    pub fn list_project_linked_team_ids(
        &self,
        project_id: &str,
    ) -> Result<Vec<String>, StoreError> {
        self.query_all(
            "SELECT team_id FROM team_project_links WHERE project_id = ?1 ORDER BY created_at, team_id",
            [project_id],
            |row| row.get(0),
        )
    }

    /// Whether `team_id` is linked to `project_id` via `team_project_links`.
    pub fn is_team_linked_to_project(
        &self,
        project_id: &str,
        team_id: &str,
    ) -> Result<bool, StoreError> {
        let found: bool = self.lock().query_row(
            "SELECT EXISTS (SELECT 1 FROM team_project_links WHERE project_id = ?1 AND team_id = ?2)",
            params![project_id, team_id],
            |row| row.get(0),
        )?;
        Ok(found)
    }

    /// Changes a project's name, goal, brief, source project, code source, and archive timestamp. Returns whether a row changed.
    pub fn update_team_project(&self, row: &TeamProjectRow) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE team_projects SET name = ?2, goal = ?3, brief = ?4, source_project_id = ?5, code_source = ?6, archived_at = ?7 WHERE id = ?1",
            params![
                row.id,
                row.name,
                row.goal,
                row.brief,
                row.source_project_id,
                row.code_source,
                row.archived_at
            ],
        )?;
        Ok(changed > 0)
    }

    /// Deletes a project. Returns whether a row was removed. Its tasks keep no project.
    pub fn delete_team_project(&self, id: &str) -> Result<bool, StoreError> {
        let removed = self
            .lock()
            .execute("DELETE FROM team_projects WHERE id = ?1", [id])?;
        Ok(removed > 0)
    }
}
