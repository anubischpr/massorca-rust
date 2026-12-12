use rusqlite::{Row, params};

use crate::error::StoreError;
use crate::store::Store;

/// One row of `project_folders`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectFolderRow {
    pub id: String,
    pub project_id: String,
    pub path: String,
    pub host_id: Option<String>,
    pub label: Option<String>,
    pub added_at: i64,
}

const SELECT_FOLDERS: &str =
    "SELECT id, project_id, path, host_id, label, added_at FROM project_folders";

fn folder_from_row(row: &Row<'_>) -> rusqlite::Result<ProjectFolderRow> {
    Ok(ProjectFolderRow {
        id: row.get("id")?,
        project_id: row.get("project_id")?,
        path: row.get("path")?,
        host_id: row.get("host_id")?,
        label: row.get("label")?,
        added_at: row.get("added_at")?,
    })
}

impl Store {
    /// Inserts an associated folder for a project. A duplicate `(project_id, host_id, path)` is `StoreError::Conflict`.
    pub fn insert_project_folder(&self, row: &ProjectFolderRow) -> Result<(), StoreError> {
        self.lock().execute(
            "INSERT INTO project_folders (id, project_id, path, host_id, label, added_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                row.id,
                row.project_id,
                row.path,
                row.host_id,
                row.label,
                row.added_at,
            ],
        )?;
        Ok(())
    }

    /// Lists all additional folders associated with `project_id`, ordered by creation time.
    pub fn list_project_folders(
        &self,
        project_id: &str,
    ) -> Result<Vec<ProjectFolderRow>, StoreError> {
        self.query_all(
            &format!("{SELECT_FOLDERS} WHERE project_id = ?1 ORDER BY added_at ASC, id ASC"),
            [project_id],
            folder_from_row,
        )
    }

    /// Lists all local (`host_id IS NULL`) project folders across all projects.
    pub fn list_all_local_project_folders(&self) -> Result<Vec<ProjectFolderRow>, StoreError> {
        self.query_all(
            &format!("{SELECT_FOLDERS} WHERE host_id IS NULL ORDER BY added_at ASC, id ASC"),
            [],
            folder_from_row,
        )
    }

    /// Deletes a project folder by `project_id` and `folder_id`. Returns whether a row was deleted.
    pub fn delete_project_folder(
        &self,
        project_id: &str,
        folder_id: &str,
    ) -> Result<bool, StoreError> {
        let removed = self.lock().execute(
            "DELETE FROM project_folders WHERE project_id = ?1 AND id = ?2",
            params![project_id, folder_id],
        )?;
        Ok(removed > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::ProjectFolderRow;
    use crate::{ProjectKind, ProjectRow, Store, StoreError};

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
    fn folders_crud_and_uniqueness_work() {
        let store = Store::open_in_memory().expect("open store");
        seed_project(&store, "p1");

        let local = ProjectFolderRow {
            id: "f1".to_owned(),
            project_id: "p1".to_owned(),
            path: "/tmp/extra".to_owned(),
            host_id: None,
            label: Some("Extra".to_owned()),
            added_at: 200,
        };
        store.insert_project_folder(&local).expect("insert local");

        let remote = ProjectFolderRow {
            id: "f2".to_owned(),
            project_id: "p1".to_owned(),
            path: "/tmp/extra".to_owned(),
            host_id: Some("host-1".to_owned()),
            label: None,
            added_at: 300,
        };
        store.insert_project_folder(&remote).expect("insert remote");

        let dup = store.insert_project_folder(&ProjectFolderRow {
            id: "f3".to_owned(),
            ..local.clone()
        });
        assert!(matches!(dup, Err(StoreError::Conflict { .. })), "{dup:?}");

        let all = store.list_project_folders("p1").expect("list");
        assert_eq!(all, vec![local.clone(), remote.clone()]);

        let locals = store.list_all_local_project_folders().expect("list local");
        assert_eq!(locals, vec![local]);

        assert!(store.delete_project_folder("p1", "f1").expect("delete"));
        assert!(
            !store
                .delete_project_folder("p1", "f1")
                .expect("delete again")
        );
        assert_eq!(
            store.list_project_folders("p1").expect("list"),
            vec![remote]
        );
    }
}
