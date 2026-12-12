use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use rusqlite::{Row, params};

use crate::error::StoreError;
use crate::store::Store;

/// Kind of Marketplace component that a per-project override may toggle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProjectComponentKind {
    Plugin,
    Mcp,
    Skill,
    Agent,
}

impl ProjectComponentKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plugin => "plugin",
            Self::Mcp => "mcp",
            Self::Skill => "skill",
            Self::Agent => "agent",
        }
    }

    #[must_use]
    pub fn from_stored(value: &str) -> Option<Self> {
        match value {
            "plugin" => Some(Self::Plugin),
            "mcp" => Some(Self::Mcp),
            "skill" => Some(Self::Skill),
            "agent" => Some(Self::Agent),
            _ => None,
        }
    }
}

impl ToSql for ProjectComponentKind {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(self.as_str().into())
    }
}

impl FromSql for ProjectComponentKind {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let raw = value.as_str()?;
        Self::from_stored(raw).ok_or_else(|| {
            FromSqlError::Other(format!("unknown project component kind {raw:?}").into())
        })
    }
}

/// One row of `project_component_overrides`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectComponentOverrideRow {
    pub project_id: String,
    pub kind: ProjectComponentKind,
    pub component_id: String,
    pub enabled: bool,
    pub updated_at: i64,
}

fn override_from_row(row: &Row<'_>) -> rusqlite::Result<ProjectComponentOverrideRow> {
    let enabled_int: i64 = row.get("enabled")?;
    Ok(ProjectComponentOverrideRow {
        project_id: row.get("project_id")?,
        kind: row.get("component_kind")?,
        component_id: row.get("component_id")?,
        enabled: enabled_int != 0,
        updated_at: row.get("updated_at")?,
    })
}

impl Store {
    /// Upserts a per-project enable/disable override for a Marketplace component.
    pub fn set_project_component_override(
        &self,
        row: &ProjectComponentOverrideRow,
    ) -> Result<(), StoreError> {
        let enabled = i64::from(row.enabled);
        self.lock().execute(
            "INSERT INTO project_component_overrides (project_id, component_kind, component_id, enabled, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT(project_id, component_kind, component_id) \
             DO UPDATE SET enabled = excluded.enabled, updated_at = excluded.updated_at",
            params![row.project_id, row.kind, row.component_id, enabled, row.updated_at],
        )?;
        Ok(())
    }

    /// Lists all Marketplace component overrides configured for `project_id`.
    pub fn list_project_component_overrides(
        &self,
        project_id: &str,
    ) -> Result<Vec<ProjectComponentOverrideRow>, StoreError> {
        self.query_all(
            "SELECT project_id, component_kind, component_id, enabled, updated_at \
             FROM project_component_overrides \
             WHERE project_id = ?1 \
             ORDER BY component_kind ASC, component_id ASC",
            [project_id],
            override_from_row,
        )
    }

    /// Returns the explicit per-project override for `(kind, component_id)`, or `None` if inherited.
    pub fn get_project_component_override(
        &self,
        project_id: &str,
        kind: ProjectComponentKind,
        component_id: &str,
    ) -> Result<Option<bool>, StoreError> {
        let enabled: Option<i64> = self.query_optional(
            "SELECT enabled FROM project_component_overrides \
             WHERE project_id = ?1 AND component_kind = ?2 AND component_id = ?3",
            params![project_id, kind, component_id],
            |row| row.get(0),
        )?;
        Ok(enabled.map(|value| value != 0))
    }

    /// Removes a per-project component override so it reverts to the global default.
    pub fn delete_project_component_override(
        &self,
        project_id: &str,
        kind: ProjectComponentKind,
        component_id: &str,
    ) -> Result<bool, StoreError> {
        let removed = self.lock().execute(
            "DELETE FROM project_component_overrides \
             WHERE project_id = ?1 AND component_kind = ?2 AND component_id = ?3",
            params![project_id, kind, component_id],
        )?;
        Ok(removed > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::{ProjectComponentKind, ProjectComponentOverrideRow};
    use crate::{ProjectKind, ProjectRow, Store};

    fn seed_project(store: &Store, id: &str) {
        store
            .insert_project(&ProjectRow {
                id: id.to_owned(),
                kind: ProjectKind::Folder,
                path: format!("/tmp/{id}"),
                path_key: format!("/tmp/{id}"),
                name: id.to_owned(),
                workspaces_root: format!("/tmp/{id}/.worktrees"),
                added_at: 100,
                base_ref: None,
                icon: None,
            })
            .expect("insert project");
    }

    #[test]
    fn component_overrides_upsert_get_list_and_delete() {
        let store = Store::open_in_memory().expect("open store");
        seed_project(&store, "p1");

        let plugin_off = ProjectComponentOverrideRow {
            project_id: "p1".to_owned(),
            kind: ProjectComponentKind::Plugin,
            component_id: "acme.demo".to_owned(),
            enabled: false,
            updated_at: 10,
        };
        store
            .set_project_component_override(&plugin_off)
            .expect("set plugin off");
        assert_eq!(
            store
                .get_project_component_override("p1", ProjectComponentKind::Plugin, "acme.demo")
                .expect("get"),
            Some(false)
        );

        let plugin_on = ProjectComponentOverrideRow {
            enabled: true,
            updated_at: 20,
            ..plugin_off
        };
        store
            .set_project_component_override(&plugin_on)
            .expect("upsert plugin on");

        let mcp_off = ProjectComponentOverrideRow {
            project_id: "p1".to_owned(),
            kind: ProjectComponentKind::Mcp,
            component_id: "acme.demo/srv".to_owned(),
            enabled: false,
            updated_at: 30,
        };
        store
            .set_project_component_override(&mcp_off)
            .expect("set mcp off");

        let list = store.list_project_component_overrides("p1").expect("list");
        assert_eq!(list, vec![mcp_off, plugin_on]);

        assert!(
            store
                .delete_project_component_override("p1", ProjectComponentKind::Plugin, "acme.demo")
                .expect("delete")
        );
        assert_eq!(
            store
                .get_project_component_override("p1", ProjectComponentKind::Plugin, "acme.demo")
                .expect("get after delete"),
            None
        );
    }
}
