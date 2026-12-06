use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use rusqlite::{Row, params};

use crate::error::StoreError;
use crate::store::Store;

/// The request id prefix of a team task's own worktree, `task.worktree:<task>:<attempt>` (decision 0128).
pub const TASK_WORKTREE_REQUEST_PREFIX: &str = "task.worktree:";

/// The request id prefix of the session a team task's start spawns, `task.start:<task>:<attempt>` (decision 0128).
pub const TASK_START_REQUEST_PREFIX: &str = "task.start:";

/// Whether a workspace is a git worktree or a plain folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceKind {
    Worktree,
    Folder,
}

impl WorkspaceKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Worktree => "worktree",
            Self::Folder => "folder",
        }
    }
}

impl ToSql for WorkspaceKind {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(self.as_str().into())
    }
}

impl FromSql for WorkspaceKind {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value.as_str()? {
            "worktree" => Ok(Self::Worktree),
            "folder" => Ok(Self::Folder),
            other => Err(FromSqlError::Other(
                format!("unknown workspace kind {other:?}").into(),
            )),
        }
    }
}

/// Whether a workspace is usable or being removed. `Removing` is written before any file is deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceState {
    Ready,
    Removing,
}

impl WorkspaceState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Removing => "removing",
        }
    }
}

impl ToSql for WorkspaceState {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(self.as_str().into())
    }
}

impl FromSql for WorkspaceState {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value.as_str()? {
            "ready" => Ok(Self::Ready),
            "removing" => Ok(Self::Removing),
            other => Err(FromSqlError::Other(
                format!("unknown workspace state {other:?}").into(),
            )),
        }
    }
}

/// The archive and pin flags of one workspace (decision 0187). Both are off for a workspace that never set them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkspaceFlags {
    pub archived: bool,
    pub pinned: bool,
}

/// How a parent link was made (decision 0202). A value a newer build wrote reads as `Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceParentOrigin {
    Manual,
    Orchestration,
    Cli,
    Unknown,
}

impl WorkspaceParentOrigin {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Orchestration => "orchestration",
            Self::Cli => "cli",
            Self::Unknown => "unknown",
        }
    }
}

impl ToSql for WorkspaceParentOrigin {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(self.as_str().into())
    }
}

impl FromSql for WorkspaceParentOrigin {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        Ok(match value.as_str()? {
            "manual" => Self::Manual,
            "orchestration" => Self::Orchestration,
            "cli" => Self::Cli,
            _ => Self::Unknown,
        })
    }
}

/// The parent of a workspace: the parent's id and how the link was made (decision 0202).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceParentLink {
    pub parent_id: String,
    pub origin: WorkspaceParentOrigin,
}

/// One row of `workspaces`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceRow {
    pub id: String,
    pub project_id: String,
    pub kind: WorkspaceKind,
    pub name: String,
    pub path: String,
    pub path_key: String,
    pub branch: Option<String>,
    pub base_ref: Option<String>,
    pub created_branch: bool,
    pub state: WorkspaceState,
    pub request_id: Option<String>,
    pub created_at: i64,
    /// The owner's short comment, set by `workspace.update`; `None` until one is set.
    pub comment: Option<String>,
    /// The service chose the name (a creature name, or one derived for a unique create); only such a name is renamed.
    pub name_generated: bool,
    /// The project's own checkout (decision 0112): its branch is read from the checkout, and removal only forgets the row.
    pub in_place: bool,
}

const SELECT_WORKSPACES: &str = "SELECT id, project_id, kind, name, path, path_key, branch, base_ref, created_branch, state, request_id, created_at, comment, name_generated, in_place FROM workspaces";

fn workspace_from_row(row: &Row<'_>) -> rusqlite::Result<WorkspaceRow> {
    Ok(WorkspaceRow {
        id: row.get("id")?,
        project_id: row.get("project_id")?,
        kind: row.get("kind")?,
        name: row.get("name")?,
        path: row.get("path")?,
        path_key: row.get("path_key")?,
        branch: row.get("branch")?,
        base_ref: row.get("base_ref")?,
        created_branch: row.get("created_branch")?,
        state: row.get("state")?,
        request_id: row.get("request_id")?,
        created_at: row.get("created_at")?,
        comment: row.get("comment")?,
        name_generated: row.get("name_generated")?,
        in_place: row.get("in_place")?,
    })
}

fn flags_from_row(row: &Row<'_>) -> rusqlite::Result<WorkspaceFlags> {
    Ok(WorkspaceFlags {
        archived: row.get("archived")?,
        pinned: row.get("pinned")?,
    })
}

fn parent_link_from_row(row: &Row<'_>) -> rusqlite::Result<WorkspaceParentLink> {
    Ok(WorkspaceParentLink {
        parent_id: row.get("parent_workspace_id")?,
        origin: row
            .get::<_, Option<WorkspaceParentOrigin>>("parent_origin")?
            .unwrap_or(WorkspaceParentOrigin::Unknown),
    })
}

impl Store {
    /// Inserts a workspace. Conflicts on id, path key, request id or (project, name) are `StoreError::Conflict`.
    pub fn insert_workspace(&self, row: &WorkspaceRow) -> Result<(), StoreError> {
        self.lock().execute(
            "INSERT INTO workspaces (id, project_id, kind, name, path, path_key, branch, base_ref, created_branch, state, request_id, created_at, comment, name_generated, in_place) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                row.id,
                row.project_id,
                row.kind,
                row.name,
                row.path,
                row.path_key,
                row.branch,
                row.base_ref,
                row.created_branch,
                row.state,
                row.request_id,
                row.created_at,
                row.comment,
                row.name_generated,
                row.in_place
            ],
        )?;
        Ok(())
    }

    pub fn get_workspace(&self, id: &str) -> Result<Option<WorkspaceRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_WORKSPACES} WHERE id = ?1"),
            [id],
            workspace_from_row,
        )
    }

    pub fn find_workspace_by_name(
        &self,
        project_id: &str,
        name: &str,
    ) -> Result<Option<WorkspaceRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_WORKSPACES} WHERE project_id = ?1 AND name = ?2"),
            [project_id, name],
            workspace_from_row,
        )
    }

    pub fn find_workspace_by_path_key(
        &self,
        path_key: &str,
    ) -> Result<Option<WorkspaceRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_WORKSPACES} WHERE path_key = ?1"),
            [path_key],
            workspace_from_row,
        )
    }

    pub fn find_workspace_by_request_id(
        &self,
        request_id: &str,
    ) -> Result<Option<WorkspaceRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_WORKSPACES} WHERE request_id = ?1"),
            [request_id],
            workspace_from_row,
        )
    }

    /// Workspaces ordered by creation time, optionally limited to one project.
    pub fn list_workspaces(
        &self,
        project_id: Option<&str>,
    ) -> Result<Vec<WorkspaceRow>, StoreError> {
        self.query_all(
            &format!(
                "{SELECT_WORKSPACES} WHERE (?1 IS NULL OR project_id = ?1) ORDER BY created_at, id"
            ),
            [project_id],
            workspace_from_row,
        )
    }

    /// The workspaces delegated writers run in below `workspace_id`, a child's child included, deepest first: those of
    /// agent delegation (0055) and the worktrees made for delegated team tasks (0128), mixed at any depth. A child in
    /// its parent's workspace (a read-only one) or in a shared folder adds none; `workspace_id` itself is never listed.
    /// A workspace is a team task's parent only as the worktree made for one attempt of it, never as a place the task
    /// last ran in, and lists only the children delegated during that attempt.
    pub fn list_delegated_child_workspaces(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<WorkspaceRow>, StoreError> {
        // An attempt runs from its worktree's creation until a later start of the task: another worktree made for it, or
        // a session spawned for another attempt (one in a shared folder has no worktree). A child's worktrees are those
        // made for it, every attempt's. The depth bound ends a cycle of workspaces, which delegation never makes.
        self.query_all(
            &format!(
                "WITH RECURSIVE tree(child_id, depth) AS (
                    SELECT ?1, 0
                    UNION
                    SELECT child.workspace_id, tree.depth + 1 FROM tree
                    JOIN agent_sessions parent ON parent.workspace_id = tree.child_id
                    JOIN agent_sessions child ON child.parent_id = parent.id
                    WHERE child.workspace_id != parent.workspace_id AND tree.depth < 64
                    UNION
                    SELECT child_ws.id, tree.depth + 1 FROM tree
                    JOIN workspaces parent_ws ON parent_ws.id = tree.child_id AND parent_ws.kind = 'worktree'
                    JOIN tasks parent
                        ON substr(parent_ws.request_id, 1, length(?2 || parent.id || ':')) = ?2 || parent.id || ':'
                    JOIN task_delegations link ON link.parent_task_id = parent.id AND link.read_only = 0
                        AND link.created_at >= parent_ws.created_at
                        AND NOT EXISTS (
                            SELECT 1 FROM workspaces later
                            WHERE substr(later.request_id, 1, length(?2 || parent.id || ':')) = ?2 || parent.id || ':'
                                AND later.id != parent_ws.id
                                AND later.created_at > parent_ws.created_at AND later.created_at <= link.created_at
                        )
                        AND NOT EXISTS (
                            SELECT 1 FROM agent_sessions later
                            WHERE substr(later.request_id, 1, length(?3 || parent.id || ':')) = ?3 || parent.id || ':'
                                AND later.request_id
                                    != ?3 || parent.id || substr(parent_ws.request_id, length(?2 || parent.id) + 1)
                                AND later.created_at > parent_ws.created_at AND later.created_at <= link.created_at
                        )
                    JOIN workspaces child_ws
                        ON substr(child_ws.request_id, 1, length(?2 || link.child_task_id || ':'))
                            = ?2 || link.child_task_id || ':'
                    WHERE child_ws.id != parent_ws.id AND tree.depth < 64
                ), deepest(child_id, depth) AS (
                    SELECT child_id, MAX(depth) FROM tree WHERE child_id != ?1 GROUP BY child_id
                )
                {SELECT_WORKSPACES} JOIN deepest ON deepest.child_id = workspaces.id
                ORDER BY deepest.depth DESC, created_at, id"
            ),
            params![
                workspace_id,
                TASK_WORKTREE_REQUEST_PREFIX,
                TASK_START_REQUEST_PREFIX
            ],
            workspace_from_row,
        )
    }

    /// Returns whether a row changed.
    pub fn set_workspace_state(&self, id: &str, state: WorkspaceState) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE workspaces SET state = ?2 WHERE id = ?1",
            params![id, state],
        )?;
        Ok(changed > 0)
    }

    /// The archive and pin flags of workspace `id`; `None` when there is no such workspace.
    pub fn workspace_flags(&self, id: &str) -> Result<Option<WorkspaceFlags>, StoreError> {
        self.query_optional(
            "SELECT archived, pinned FROM workspaces WHERE id = ?1",
            [id],
            flags_from_row,
        )
    }

    /// Sets whether workspace `id` is archived. Returns whether a row was found.
    pub fn set_workspace_archived(&self, id: &str, archived: bool) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE workspaces SET archived = ?2 WHERE id = ?1",
            params![id, archived],
        )?;
        Ok(changed > 0)
    }

    /// Sets whether workspace `id` is pinned. Returns whether a row was found.
    pub fn set_workspace_pinned(&self, id: &str, pinned: bool) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE workspaces SET pinned = ?2 WHERE id = ?1",
            params![id, pinned],
        )?;
        Ok(changed > 0)
    }

    /// The parent link of workspace `id`; `None` when it has no parent or there is no such workspace.
    pub fn workspace_parent(&self, id: &str) -> Result<Option<WorkspaceParentLink>, StoreError> {
        self.query_optional(
            "SELECT parent_workspace_id, parent_origin FROM workspaces WHERE id = ?1 AND parent_workspace_id IS NOT NULL",
            [id],
            parent_link_from_row,
        )
    }

    /// Sets (`Some`) or clears (`None`) the parent link of workspace `id`. Returns whether a row was found. A parent
    /// that is not a stored workspace is `StoreError`, since the id must name a row.
    pub fn set_workspace_parent(
        &self,
        id: &str,
        link: Option<&WorkspaceParentLink>,
    ) -> Result<bool, StoreError> {
        let (parent_id, origin) = match link {
            Some(link) => (Some(link.parent_id.as_str()), Some(link.origin)),
            None => (None, None),
        };
        let changed = self.lock().execute(
            "UPDATE workspaces SET parent_workspace_id = ?2, parent_origin = ?3 WHERE id = ?1",
            params![id, parent_id, origin],
        )?;
        Ok(changed > 0)
    }

    /// The ids of the workspaces whose parent is `parent`, oldest first (decision 0202).
    pub fn workspace_child_ids(&self, parent: &str) -> Result<Vec<String>, StoreError> {
        self.query_all(
            "SELECT id FROM workspaces WHERE parent_workspace_id = ?1 ORDER BY created_at, id",
            [parent],
            |row| row.get::<_, String>("id"),
        )
    }

    /// The workspaces whose parent is `parent`, oldest first: only those of project `project` when one is given, and
    /// the archived ones only when `include_archived` asks (decision 0202). One query.
    pub fn list_child_workspaces(
        &self,
        parent: &str,
        project: Option<&str>,
        include_archived: bool,
    ) -> Result<Vec<WorkspaceRow>, StoreError> {
        self.query_all(
            &format!(
                "{SELECT_WORKSPACES} WHERE parent_workspace_id = ?1 AND (?2 IS NULL OR project_id = ?2) \
                 AND (?3 OR archived = 0) ORDER BY created_at, id"
            ),
            params![parent, project, include_archived],
            workspace_from_row,
        )
    }

    /// The ids of the workspaces of other projects whose parent is a workspace of project `project`, oldest first: the
    /// children that forgetting that project releases (decision 0202).
    pub fn child_ids_outside_project(&self, project: &str) -> Result<Vec<String>, StoreError> {
        self.query_all(
            "SELECT id FROM workspaces WHERE project_id <> ?1 AND parent_workspace_id IN \
             (SELECT id FROM workspaces WHERE project_id = ?1) ORDER BY created_at, id",
            [project],
            |row| row.get::<_, String>("id"),
        )
    }

    /// Sets a workspace's name, comment and generated-name flag in one write; a `None` comment clears it. Returns
    /// whether a row changed. A name another workspace of the project holds is `StoreError::Conflict`.
    pub fn update_workspace(
        &self,
        id: &str,
        name: &str,
        comment: Option<&str>,
        name_generated: bool,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE workspaces SET name = ?2, comment = ?3, name_generated = ?4 WHERE id = ?1",
            params![id, name, comment, name_generated],
        )?;
        Ok(changed > 0)
    }

    /// The manual one-line row name of workspace `id`; `None` when unset or there is no such workspace (decision 0230).
    pub fn workspace_row_name(&self, id: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .query_optional(
                "SELECT row_name FROM workspaces WHERE id = ?1",
                [id],
                |row| row.get::<_, Option<String>>("row_name"),
            )?
            .flatten())
    }

    /// Sets (`Some`) or clears (`None`) the manual one-line row name of workspace `id`. Returns whether a row was
    /// found (decision 0230).
    pub fn set_workspace_row_name(
        &self,
        id: &str,
        row_name: Option<&str>,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE workspaces SET row_name = ?2 WHERE id = ?1",
            params![id, row_name],
        )?;
        Ok(changed > 0)
    }

    /// Sets a workspace's name, branch and generated-name flag in one write; the path is kept. Returns whether a row
    /// changed. A name another workspace of the project holds is `StoreError::Conflict`.
    pub fn rename_workspace(
        &self,
        id: &str,
        name: &str,
        branch: Option<&str>,
        name_generated: bool,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE workspaces SET name = ?2, branch = ?3, name_generated = ?4 WHERE id = ?1",
            params![id, name, branch, name_generated],
        )?;
        Ok(changed > 0)
    }

    /// Lets several agents write in a folder workspace at once. Returns false for a worktree or an unknown id: a git
    /// index is never shared.
    pub fn share_workspace_writers(&self, id: &str) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE workspaces SET shared_writers = 1 WHERE id = ?1 AND kind = 'folder'",
            [id],
        )?;
        Ok(changed > 0)
    }

    /// Whether several agents may write in the workspace at once.
    pub fn workspace_shares_writers(&self, id: &str) -> Result<bool, StoreError> {
        Ok(self
            .query_optional(
                "SELECT shared_writers FROM workspaces WHERE id = ?1",
                [id],
                |row| row.get::<_, bool>("shared_writers"),
            )?
            .unwrap_or(false))
    }

    /// Returns whether a row was removed. The workspaces linked to it lose their link, and its origin with it, in the
    /// same transaction (decision 0202).
    pub fn delete_workspace(&self, id: &str) -> Result<bool, StoreError> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        transaction.execute(
            "UPDATE workspaces SET parent_origin = NULL WHERE parent_workspace_id = ?1",
            [id],
        )?;
        let removed = transaction.execute("DELETE FROM workspaces WHERE id = ?1", [id])?;
        transaction.commit()?;
        Ok(removed > 0)
    }

    pub fn count_workspaces(&self, project_id: &str) -> Result<u64, StoreError> {
        let count: i64 = self.lock().query_row(
            "SELECT COUNT(*) FROM workspaces WHERE project_id = ?1",
            [project_id],
            |row| row.get(0),
        )?;
        // COUNT(*) is never negative, so the fallback is unreachable.
        Ok(u64::try_from(count).unwrap_or(0))
    }
}
