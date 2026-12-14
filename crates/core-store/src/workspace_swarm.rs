//! SQLite persistence for Workspace `/massorca:swarm` missions, members, board messages,
//! execution threads (waves), and tasks (migrations 0248, 0251).

use rusqlite::{Row, params};

use crate::error::StoreError;
use crate::store::Store;

/// Persisted row in `workspace_swarm_missions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSwarmMissionRow {
    pub id: String,
    pub workspace_id: String,
    pub coordinator_session_id: String,
    pub title: String,
    pub goal: String,
    pub status: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub closed_at_ms: Option<i64>,
}

/// Persisted row in `workspace_swarm_members`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSwarmMemberRow {
    pub id: String,
    pub mission_id: String,
    pub name: String,
    pub role: String,
    pub session_id: Option<String>,
    pub kind: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub task_title: Option<String>,
    pub state: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Persisted row in `workspace_swarm_board_messages`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSwarmMessageRow {
    pub seq: i64,
    pub mission_id: String,
    pub sender: String,
    pub text: String,
    pub signal: Option<String>,
    pub mentions_json: String,
    pub created_at_ms: i64,
}

/// Persisted row in `workspace_swarm_threads`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSwarmThreadRow {
    pub id: String,
    pub mission_id: String,
    pub title: String,
    pub wave_index: i64,
    pub status: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Persisted row in `workspace_swarm_tasks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSwarmTaskRow {
    pub id: String,
    pub mission_id: String,
    pub thread_id: Option<String>,
    pub member_name: Option<String>,
    pub title: String,
    pub status: String,
    pub ordinal: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Full mission snapshot with members, board messages, threads, and tasks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSwarmSnapshotRow {
    pub mission: WorkspaceSwarmMissionRow,
    pub members: Vec<WorkspaceSwarmMemberRow>,
    pub messages: Vec<WorkspaceSwarmMessageRow>,
    pub head_seq: i64,
    pub threads: Vec<WorkspaceSwarmThreadRow>,
    pub tasks: Vec<WorkspaceSwarmTaskRow>,
}

const SELECT_MISSIONS: &str = "SELECT id, workspace_id, coordinator_session_id, title, goal, status, created_at_ms, updated_at_ms, closed_at_ms FROM workspace_swarm_missions";
const SELECT_MEMBERS: &str = "SELECT id, mission_id, name, role, session_id, kind, model, effort, task_title, state, created_at_ms, updated_at_ms FROM workspace_swarm_members";
const SELECT_MESSAGES: &str = "SELECT seq, mission_id, sender, text, signal, mentions_json, created_at_ms FROM workspace_swarm_board_messages";
const SELECT_THREADS: &str = "SELECT id, mission_id, title, wave_index, status, created_at_ms, updated_at_ms FROM workspace_swarm_threads";
const SELECT_TASKS: &str = "SELECT id, mission_id, thread_id, member_name, title, status, ordinal, created_at_ms, updated_at_ms FROM workspace_swarm_tasks";

fn mission_from_row(row: &Row<'_>) -> rusqlite::Result<WorkspaceSwarmMissionRow> {
    Ok(WorkspaceSwarmMissionRow {
        id: row.get("id")?,
        workspace_id: row.get("workspace_id")?,
        coordinator_session_id: row.get("coordinator_session_id")?,
        title: row.get("title")?,
        goal: row.get("goal")?,
        status: row.get("status")?,
        created_at_ms: row.get("created_at_ms")?,
        updated_at_ms: row.get("updated_at_ms")?,
        closed_at_ms: row.get("closed_at_ms")?,
    })
}

fn member_from_row(row: &Row<'_>) -> rusqlite::Result<WorkspaceSwarmMemberRow> {
    Ok(WorkspaceSwarmMemberRow {
        id: row.get("id")?,
        mission_id: row.get("mission_id")?,
        name: row.get("name")?,
        role: row.get("role")?,
        session_id: row.get("session_id")?,
        kind: row.get("kind")?,
        model: row.get("model")?,
        effort: row.get("effort")?,
        task_title: row.get("task_title")?,
        state: row.get("state")?,
        created_at_ms: row.get("created_at_ms")?,
        updated_at_ms: row.get("updated_at_ms")?,
    })
}

fn message_from_row(row: &Row<'_>) -> rusqlite::Result<WorkspaceSwarmMessageRow> {
    Ok(WorkspaceSwarmMessageRow {
        seq: row.get("seq")?,
        mission_id: row.get("mission_id")?,
        sender: row.get("sender")?,
        text: row.get("text")?,
        signal: row.get("signal")?,
        mentions_json: row.get("mentions_json")?,
        created_at_ms: row.get("created_at_ms")?,
    })
}

fn thread_from_row(row: &Row<'_>) -> rusqlite::Result<WorkspaceSwarmThreadRow> {
    Ok(WorkspaceSwarmThreadRow {
        id: row.get("id")?,
        mission_id: row.get("mission_id")?,
        title: row.get("title")?,
        wave_index: row.get("wave_index")?,
        status: row.get("status")?,
        created_at_ms: row.get("created_at_ms")?,
        updated_at_ms: row.get("updated_at_ms")?,
    })
}

fn task_from_row(row: &Row<'_>) -> rusqlite::Result<WorkspaceSwarmTaskRow> {
    Ok(WorkspaceSwarmTaskRow {
        id: row.get("id")?,
        mission_id: row.get("mission_id")?,
        thread_id: row.get("thread_id")?,
        member_name: row.get("member_name")?,
        title: row.get("title")?,
        status: row.get("status")?,
        ordinal: row.get("ordinal")?,
        created_at_ms: row.get("created_at_ms")?,
        updated_at_ms: row.get("updated_at_ms")?,
    })
}

impl Store {
    /// Atomically initializes (or returns the already-active) Workspace swarm mission for `coordinator_session_id`,
    /// seeding both `coordinator` and `monitor` (`awake`) member rows.
    pub fn init_workspace_swarm_mission(
        &self,
        mission: &WorkspaceSwarmMissionRow,
        coordinator_member: &WorkspaceSwarmMemberRow,
        monitor_member: &WorkspaceSwarmMemberRow,
    ) -> Result<(WorkspaceSwarmMissionRow, bool), StoreError> {
        let connection = self.lock();
        let transaction = connection.unchecked_transaction()?;
        let existing = {
            let mut stmt = transaction.prepare(&format!(
                "{SELECT_MISSIONS} WHERE coordinator_session_id = ?1 AND status = 'active' ORDER BY created_at_ms DESC, rowid DESC LIMIT 1"
            ))?;
            let mut rows = stmt.query_map([&mission.coordinator_session_id], mission_from_row)?;
            rows.next().transpose()?
        };
        if let Some(active) = existing {
            transaction.commit()?;
            return Ok((active, false));
        }

        transaction.execute(
            "INSERT INTO workspace_swarm_missions (id, workspace_id, coordinator_session_id, title, goal, status, created_at_ms, updated_at_ms, closed_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                mission.id,
                mission.workspace_id,
                mission.coordinator_session_id,
                mission.title,
                mission.goal,
                mission.status,
                mission.created_at_ms,
                mission.updated_at_ms,
                mission.closed_at_ms
            ],
        )?;
        for member in [coordinator_member, monitor_member] {
            insert_member_in(&transaction, member)?;
        }
        transaction.commit()?;
        Ok((mission.clone(), true))
    }

    pub fn get_workspace_swarm_mission(
        &self,
        id: &str,
    ) -> Result<Option<WorkspaceSwarmMissionRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_MISSIONS} WHERE id = ?1"),
            [id],
            mission_from_row,
        )
    }

    /// Returns the active mission for `coordinator_session_id`, or the most recent mission if none is active.
    pub fn get_workspace_swarm_mission_by_coordinator(
        &self,
        coordinator_session_id: &str,
    ) -> Result<Option<WorkspaceSwarmMissionRow>, StoreError> {
        self.query_optional(
            &format!(
                "{SELECT_MISSIONS} WHERE coordinator_session_id = ?1 ORDER BY CASE WHEN status = 'active' THEN 0 ELSE 1 END, created_at_ms DESC, rowid DESC LIMIT 1"
            ),
            [coordinator_session_id],
            mission_from_row,
        )
    }

    /// Returns the active mission for `workspace_id`, or the most recent mission if none is active.
    pub fn get_workspace_swarm_mission_by_workspace(
        &self,
        workspace_id: &str,
    ) -> Result<Option<WorkspaceSwarmMissionRow>, StoreError> {
        self.query_optional(
            &format!(
                "{SELECT_MISSIONS} WHERE workspace_id = ?1 ORDER BY CASE WHEN status = 'active' THEN 0 ELSE 1 END, created_at_ms DESC, rowid DESC LIMIT 1"
            ),
            [workspace_id],
            mission_from_row,
        )
    }

    /// Returns the mission containing a member bound to `session_id` (preferring active missions).
    pub fn get_workspace_swarm_mission_by_member_session(
        &self,
        session_id: &str,
    ) -> Result<Option<WorkspaceSwarmMissionRow>, StoreError> {
        self.query_optional(
            "SELECT m.id, m.workspace_id, m.coordinator_session_id, m.title, m.goal, m.status, m.created_at_ms, m.updated_at_ms, m.closed_at_ms FROM workspace_swarm_missions m INNER JOIN workspace_swarm_members mb ON mb.mission_id = m.id WHERE mb.session_id = ?1 ORDER BY CASE WHEN m.status = 'active' THEN 0 ELSE 1 END, mb.created_at_ms DESC, mb.rowid DESC LIMIT 1",
            [session_id],
            mission_from_row,
        )
    }

    pub fn list_active_workspace_swarm_missions(
        &self,
    ) -> Result<Vec<WorkspaceSwarmMissionRow>, StoreError> {
        self.query_all(
            &format!("{SELECT_MISSIONS} WHERE status = 'active' ORDER BY created_at_ms ASC"),
            [],
            mission_from_row,
        )
    }

    pub fn has_active_workspace_swarm_missions(&self) -> Result<bool, StoreError> {
        let found = self.query_optional(
            "SELECT 1 FROM workspace_swarm_missions WHERE status = 'active' LIMIT 1",
            [],
            |row| row.get::<_, i64>(0),
        )?;
        Ok(found.is_some())
    }

    pub fn update_workspace_swarm_mission_status(
        &self,
        id: &str,
        status: &str,
        goal: Option<&str>,
        updated_at_ms: i64,
        closed_at_ms: Option<i64>,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE workspace_swarm_missions SET status = ?2, goal = COALESCE(?3, goal), updated_at_ms = ?4, closed_at_ms = COALESCE(?5, closed_at_ms) WHERE id = ?1",
            params![id, status, goal, updated_at_ms, closed_at_ms],
        )?;
        Ok(changed > 0)
    }

    pub fn touch_workspace_swarm_mission(
        &self,
        id: &str,
        updated_at_ms: i64,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE workspace_swarm_missions SET updated_at_ms = ?2 WHERE id = ?1",
            params![id, updated_at_ms],
        )?;
        Ok(changed > 0)
    }

    pub fn update_workspace_swarm_mission_title(
        &self,
        id: &str,
        title: &str,
        updated_at_ms: i64,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE workspace_swarm_missions SET title = ?2, updated_at_ms = ?3 WHERE id = ?1 AND title != ?2",
            params![id, title, updated_at_ms],
        )?;
        Ok(changed > 0)
    }

    pub fn insert_workspace_swarm_member(
        &self,
        member: &WorkspaceSwarmMemberRow,
    ) -> Result<(), StoreError> {
        insert_member_in(&self.lock(), member)
    }

    pub fn list_workspace_swarm_members(
        &self,
        mission_id: &str,
    ) -> Result<Vec<WorkspaceSwarmMemberRow>, StoreError> {
        self.query_all(
            &format!(
                "{SELECT_MEMBERS} WHERE mission_id = ?1 ORDER BY created_at_ms ASC, rowid ASC"
            ),
            [mission_id],
            member_from_row,
        )
    }

    pub fn get_workspace_swarm_member(
        &self,
        mission_id: &str,
        name: &str,
    ) -> Result<Option<WorkspaceSwarmMemberRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_MEMBERS} WHERE mission_id = ?1 AND LOWER(name) = LOWER(?2) LIMIT 1"),
            params![mission_id, name],
            member_from_row,
        )
    }

    /// Finds the newest swarm member bound to `session_id` (across active or recent missions).
    pub fn get_workspace_swarm_member_by_session(
        &self,
        session_id: &str,
    ) -> Result<Option<WorkspaceSwarmMemberRow>, StoreError> {
        self.query_optional(
            &format!(
                "{SELECT_MEMBERS} WHERE session_id = ?1 ORDER BY created_at_ms DESC, rowid DESC LIMIT 1"
            ),
            [session_id],
            member_from_row,
        )
    }

    pub fn update_workspace_swarm_member_state(
        &self,
        mission_id: &str,
        name: &str,
        state: &str,
        updated_at_ms: i64,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE workspace_swarm_members \
             SET state = ?3, updated_at_ms = ?4 \
             WHERE mission_id = ?1 \
               AND LOWER(name) = LOWER(?2) \
               AND NOT ( \
                   role NOT IN ('coordinator', 'monitor') \
                   AND state = 'done' \
                   AND ( \
                       ?3 IN ('stopped', 'waiting', 'killed') \
                       OR ( \
                           ?3 = 'working' \
                           AND EXISTS ( \
                               SELECT 1 FROM workspace_swarm_missions m \
                               WHERE m.id = workspace_swarm_members.mission_id \
                                 AND m.status != 'active' \
                           ) \
                       ) \
                   ) \
               )",
            params![mission_id, name, state, updated_at_ms],
        )?;
        Ok(changed > 0)
    }

    pub fn update_workspace_swarm_member_options(
        &self,
        mission_id: &str,
        name: &str,
        model: Option<&str>,
        effort: Option<&str>,
        updated_at_ms: i64,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE workspace_swarm_members SET model = ?3, effort = COALESCE(?4, effort), updated_at_ms = ?5 WHERE mission_id = ?1 AND LOWER(name) = LOWER(?2)",
            params![mission_id, name, model, effort, updated_at_ms],
        )?;
        Ok(changed > 0)
    }

    pub fn insert_workspace_swarm_message(
        &self,
        mission_id: &str,
        sender: &str,
        text: &str,
        signal: Option<&str>,
        mentions_json: &str,
        created_at_ms: i64,
    ) -> Result<WorkspaceSwarmMessageRow, StoreError> {
        let connection = self.lock();
        let transaction = connection.unchecked_transaction()?;
        transaction.execute(
            "INSERT INTO workspace_swarm_board_messages (mission_id, sender, text, signal, mentions_json, created_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![mission_id, sender, text, signal, mentions_json, created_at_ms],
        )?;
        let seq = transaction.last_insert_rowid();
        transaction.execute(
            "UPDATE workspace_swarm_missions SET updated_at_ms = ?2 WHERE id = ?1",
            params![mission_id, created_at_ms],
        )?;
        let row = transaction.query_row(
            &format!("{SELECT_MESSAGES} WHERE seq = ?1"),
            [seq],
            message_from_row,
        )?;
        transaction.commit()?;
        Ok(row)
    }

    pub fn list_workspace_swarm_messages(
        &self,
        mission_id: &str,
        since_seq: Option<i64>,
        limit: Option<u32>,
    ) -> Result<Vec<WorkspaceSwarmMessageRow>, StoreError> {
        let since = since_seq.unwrap_or(0);
        match limit {
            Some(limit) => self.query_all(
                &format!(
                    "{SELECT_MESSAGES} WHERE mission_id = ?1 AND seq > ?2 ORDER BY seq ASC LIMIT ?3"
                ),
                params![mission_id, since, i64::from(limit)],
                message_from_row,
            ),
            None => self.query_all(
                &format!("{SELECT_MESSAGES} WHERE mission_id = ?1 AND seq > ?2 ORDER BY seq ASC"),
                params![mission_id, since],
                message_from_row,
            ),
        }
    }

    pub fn workspace_swarm_head_seq(&self, mission_id: &str) -> Result<i64, StoreError> {
        let head = self.query_optional(
            "SELECT COALESCE(MAX(seq), 0) FROM workspace_swarm_board_messages WHERE mission_id = ?1",
            [mission_id],
            |row| row.get::<_, i64>(0),
        )?;
        Ok(head.unwrap_or(0))
    }

    pub fn insert_workspace_swarm_thread(
        &self,
        thread: &WorkspaceSwarmThreadRow,
    ) -> Result<(), StoreError> {
        self.lock().execute(
            "INSERT INTO workspace_swarm_threads (id, mission_id, title, wave_index, status, created_at_ms, updated_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                thread.id,
                thread.mission_id,
                thread.title,
                thread.wave_index,
                thread.status,
                thread.created_at_ms,
                thread.updated_at_ms
            ],
        )?;
        Ok(())
    }

    pub fn get_workspace_swarm_thread(
        &self,
        mission_id: &str,
        id: &str,
    ) -> Result<Option<WorkspaceSwarmThreadRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_THREADS} WHERE mission_id = ?1 AND id = ?2"),
            params![mission_id, id],
            thread_from_row,
        )
    }

    pub fn get_workspace_swarm_thread_by_wave(
        &self,
        mission_id: &str,
        wave_index: i64,
    ) -> Result<Option<WorkspaceSwarmThreadRow>, StoreError> {
        self.query_optional(
            &format!(
                "{SELECT_THREADS} WHERE mission_id = ?1 AND wave_index = ?2 ORDER BY created_at_ms ASC, rowid ASC LIMIT 1"
            ),
            params![mission_id, wave_index],
            thread_from_row,
        )
    }

    pub fn list_workspace_swarm_threads(
        &self,
        mission_id: &str,
    ) -> Result<Vec<WorkspaceSwarmThreadRow>, StoreError> {
        self.query_all(
            &format!(
                "{SELECT_THREADS} WHERE mission_id = ?1 ORDER BY wave_index ASC, created_at_ms ASC, rowid ASC"
            ),
            [mission_id],
            thread_from_row,
        )
    }

    pub fn update_workspace_swarm_thread(
        &self,
        mission_id: &str,
        id: &str,
        title: Option<&str>,
        wave_index: Option<i64>,
        status: Option<&str>,
        updated_at_ms: i64,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE workspace_swarm_threads \
             SET title = COALESCE(?3, title), \
                 wave_index = COALESCE(?4, wave_index), \
                 status = COALESCE(?5, status), \
                 updated_at_ms = ?6 \
             WHERE mission_id = ?1 AND id = ?2",
            params![mission_id, id, title, wave_index, status, updated_at_ms],
        )?;
        Ok(changed > 0)
    }

    pub fn insert_workspace_swarm_task(
        &self,
        task: &WorkspaceSwarmTaskRow,
    ) -> Result<(), StoreError> {
        let connection = self.lock();
        let transaction = connection.unchecked_transaction()?;
        transaction.execute(
            "INSERT INTO workspace_swarm_tasks (id, mission_id, thread_id, member_name, title, status, ordinal, created_at_ms, updated_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                task.id,
                task.mission_id,
                task.thread_id,
                task.member_name,
                task.title,
                task.status,
                task.ordinal,
                task.created_at_ms,
                task.updated_at_ms
            ],
        )?;
        if let Some(thread_id) = task.thread_id.as_deref() {
            recompute_workspace_swarm_thread_status_in(
                &transaction,
                &task.mission_id,
                thread_id,
                task.updated_at_ms,
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn get_workspace_swarm_task(
        &self,
        mission_id: &str,
        id: &str,
    ) -> Result<Option<WorkspaceSwarmTaskRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_TASKS} WHERE mission_id = ?1 AND id = ?2"),
            params![mission_id, id],
            task_from_row,
        )
    }

    pub fn list_workspace_swarm_tasks(
        &self,
        mission_id: &str,
    ) -> Result<Vec<WorkspaceSwarmTaskRow>, StoreError> {
        self.query_all(
            &format!(
                "{SELECT_TASKS} WHERE mission_id = ?1 ORDER BY ordinal ASC, created_at_ms ASC, rowid ASC"
            ),
            [mission_id],
            task_from_row,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "updates all optional fields of a workspace swarm task atomically"
    )]
    pub fn update_workspace_swarm_task(
        &self,
        mission_id: &str,
        id: &str,
        thread_id: Option<&str>,
        member_name: Option<&str>,
        title: Option<&str>,
        status: Option<&str>,
        ordinal: Option<i64>,
        updated_at_ms: i64,
    ) -> Result<bool, StoreError> {
        let connection = self.lock();
        let transaction = connection.unchecked_transaction()?;
        let old_thread_id: Option<String> = {
            let mut stmt = transaction.prepare(
                "SELECT thread_id FROM workspace_swarm_tasks WHERE mission_id = ?1 AND id = ?2",
            )?;
            let mut rows = stmt.query_map(params![mission_id, id], |row| row.get(0))?;
            match rows.next().transpose()? {
                Some(found) => found,
                None => return Ok(false),
            }
        };
        let changed = transaction.execute(
            "UPDATE workspace_swarm_tasks \
             SET thread_id = COALESCE(?3, thread_id), \
                 member_name = COALESCE(?4, member_name), \
                 title = COALESCE(?5, title), \
                 status = COALESCE(?6, status), \
                 ordinal = COALESCE(?7, ordinal), \
                 updated_at_ms = ?8 \
             WHERE mission_id = ?1 AND id = ?2",
            params![
                mission_id,
                id,
                thread_id,
                member_name,
                title,
                status,
                ordinal,
                updated_at_ms
            ],
        )?;
        let effective_thread = thread_id.or(old_thread_id.as_deref());
        if let Some(tid) = effective_thread {
            recompute_workspace_swarm_thread_status_in(
                &transaction,
                mission_id,
                tid,
                updated_at_ms,
            )?;
        }
        if let Some(old_tid) = old_thread_id.as_deref()
            && Some(old_tid) != effective_thread
        {
            recompute_workspace_swarm_thread_status_in(
                &transaction,
                mission_id,
                old_tid,
                updated_at_ms,
            )?;
        }
        transaction.commit()?;
        Ok(changed > 0)
    }

    /// Syncs tasks assigned to `member_name` (from `pending`/`running` -> `next_status`, or
    /// reopening `done` -> `running` when the worker starts a new turn) and recomputes their
    /// parent threads' statuses.
    pub fn sync_workspace_swarm_member_task_status(
        &self,
        mission_id: &str,
        member_name: &str,
        next_status: &str,
        updated_at_ms: i64,
    ) -> Result<bool, StoreError> {
        let connection = self.lock();
        let transaction = connection.unchecked_transaction()?;
        let affected_threads: Vec<Option<String>> = {
            let sql = if next_status == "running" {
                "SELECT DISTINCT thread_id FROM workspace_swarm_tasks \
                 WHERE mission_id = ?1 AND LOWER(member_name) = LOWER(?2) \
                   AND status IN ('pending', 'done')"
            } else {
                "SELECT DISTINCT thread_id FROM workspace_swarm_tasks \
                 WHERE mission_id = ?1 AND LOWER(member_name) = LOWER(?2) \
                   AND status IN ('pending', 'running')"
            };
            let mut stmt = transaction.prepare(sql)?;
            let rows = stmt.query_map(params![mission_id, member_name], |row| row.get(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let update_sql = if next_status == "running" {
            "UPDATE workspace_swarm_tasks \
             SET status = ?3, updated_at_ms = ?4 \
             WHERE mission_id = ?1 AND LOWER(member_name) = LOWER(?2) \
               AND status IN ('pending', 'done')"
        } else {
            "UPDATE workspace_swarm_tasks \
             SET status = ?3, updated_at_ms = ?4 \
             WHERE mission_id = ?1 AND LOWER(member_name) = LOWER(?2) \
               AND status IN ('pending', 'running')"
        };
        let changed = transaction.execute(
            update_sql,
            params![mission_id, member_name, next_status, updated_at_ms],
        )?;
        for thread_id in affected_threads.into_iter().flatten() {
            recompute_workspace_swarm_thread_status_in(
                &transaction,
                mission_id,
                &thread_id,
                updated_at_ms,
            )?;
        }
        transaction.commit()?;
        Ok(changed > 0)
    }

    /// Cancels any remaining `pending` or `running` tasks and threads on forced mission close.
    pub fn cancel_open_workspace_swarm_work(
        &self,
        mission_id: &str,
        updated_at_ms: i64,
    ) -> Result<usize, StoreError> {
        let connection = self.lock();
        let transaction = connection.unchecked_transaction()?;
        let changed = transaction.execute(
            "UPDATE workspace_swarm_tasks \
             SET status = 'cancelled', updated_at_ms = ?2 \
             WHERE mission_id = ?1 AND status IN ('pending', 'running')",
            params![mission_id, updated_at_ms],
        )?;
        transaction.execute(
            "UPDATE workspace_swarm_threads \
             SET status = 'cancelled', updated_at_ms = ?2 \
             WHERE mission_id = ?1 AND status IN ('pending', 'running')",
            params![mission_id, updated_at_ms],
        )?;
        transaction.commit()?;
        Ok(changed)
    }

    pub fn load_workspace_swarm_snapshot(
        &self,
        mission_id: &str,
    ) -> Result<Option<WorkspaceSwarmSnapshotRow>, StoreError> {
        let Some(mission) = self.get_workspace_swarm_mission(mission_id)? else {
            return Ok(None);
        };
        let members = self.list_workspace_swarm_members(mission_id)?;
        let messages = self.list_workspace_swarm_messages(mission_id, None, None)?;
        let head_seq = messages.last().map_or(0, |msg| msg.seq);
        let threads = self.list_workspace_swarm_threads(mission_id)?;
        let tasks = self.list_workspace_swarm_tasks(mission_id)?;
        Ok(Some(WorkspaceSwarmSnapshotRow {
            mission,
            members,
            messages,
            head_seq,
            threads,
            tasks,
        }))
    }
}

fn recompute_workspace_swarm_thread_status_in(
    connection: &rusqlite::Connection,
    mission_id: &str,
    thread_id: &str,
    updated_at_ms: i64,
) -> Result<(), StoreError> {
    let statuses: Vec<String> = {
        let mut stmt = connection.prepare(
            "SELECT status FROM workspace_swarm_tasks WHERE mission_id = ?1 AND thread_id = ?2",
        )?;
        let rows = stmt.query_map(params![mission_id, thread_id], |row| row.get(0))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    if statuses.is_empty() {
        return Ok(());
    }
    let has_running = statuses.iter().any(|s| s == "running");
    let has_pending = statuses.iter().any(|s| s == "pending");
    let has_failed = statuses.iter().any(|s| s == "failed");
    let has_done = statuses.iter().any(|s| s == "done");
    let all_cancelled = statuses.iter().all(|s| s == "cancelled");
    let next_status = if has_running {
        "running"
    } else if has_pending {
        if has_done || has_failed {
            "running"
        } else {
            "pending"
        }
    } else if has_failed {
        "failed"
    } else if all_cancelled {
        "cancelled"
    } else {
        "done"
    };
    connection.execute(
        "UPDATE workspace_swarm_threads SET status = ?3, updated_at_ms = ?4 WHERE mission_id = ?1 AND id = ?2",
        params![mission_id, thread_id, next_status, updated_at_ms],
    )?;
    Ok(())
}

fn insert_member_in(
    connection: &rusqlite::Connection,
    member: &WorkspaceSwarmMemberRow,
) -> Result<(), StoreError> {
    connection.execute(
        "INSERT INTO workspace_swarm_members (id, mission_id, name, role, session_id, kind, model, effort, task_title, state, created_at_ms, updated_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            member.id,
            member.mission_id,
            member.name,
            member.role,
            member.session_id,
            member.kind,
            member.model,
            member.effort,
            member.task_title,
            member.state,
            member.created_at_ms,
            member.updated_at_ms
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_swarm_mission_members_and_board_messages_round_trip() {
        let store = Store::open_in_memory().expect("in-memory store");
        let mission = WorkspaceSwarmMissionRow {
            id: "mission-1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            coordinator_session_id: "coord-1".to_owned(),
            title: "Ship Wave 11".to_owned(),
            goal: "Build workspace swarm backend".to_owned(),
            status: "active".to_owned(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
            closed_at_ms: None,
        };
        let coord = WorkspaceSwarmMemberRow {
            id: "mem-coord".to_owned(),
            mission_id: "mission-1".to_owned(),
            name: "coordinator".to_owned(),
            role: "coordinator".to_owned(),
            session_id: Some("coord-1".to_owned()),
            kind: Some("claude".to_owned()),
            model: Some("opus".to_owned()),
            effort: Some("high".to_owned()),
            task_title: None,
            state: "working".to_owned(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
        };
        let monitor = WorkspaceSwarmMemberRow {
            id: "mem-monitor".to_owned(),
            mission_id: "mission-1".to_owned(),
            name: "monitor".to_owned(),
            role: "monitor".to_owned(),
            session_id: None,
            kind: None,
            model: None,
            effort: None,
            task_title: None,
            state: "awake".to_owned(),
            created_at_ms: 1_001,
            updated_at_ms: 1_001,
        };

        let (created, inserted) = store
            .init_workspace_swarm_mission(&mission, &coord, &monitor)
            .expect("init mission");
        assert!(inserted);
        assert_eq!(created.id, "mission-1");

        // Idempotent re-init while active returns the existing mission without duplicating members.
        let duplicate = WorkspaceSwarmMissionRow {
            id: "mission-2".to_owned(),
            ..mission.clone()
        };
        let (existing, inserted_again) = store
            .init_workspace_swarm_mission(&duplicate, &coord, &monitor)
            .expect("idempotent init");
        assert!(!inserted_again);
        assert_eq!(existing.id, "mission-1");
        assert!(store.has_active_workspace_swarm_missions().unwrap());

        let worker = WorkspaceSwarmMemberRow {
            id: "mem-worker".to_owned(),
            mission_id: "mission-1".to_owned(),
            name: "backend-worker".to_owned(),
            role: "worker".to_owned(),
            session_id: Some("child-1".to_owned()),
            kind: Some("codex".to_owned()),
            model: Some("gpt-6.3-astra".to_owned()),
            effort: Some("high".to_owned()),
            task_title: Some("Implement store".to_owned()),
            state: "working".to_owned(),
            created_at_ms: 1_100,
            updated_at_ms: 1_100,
        };
        store.insert_workspace_swarm_member(&worker).unwrap();
        assert_eq!(
            store
                .get_workspace_swarm_mission_by_member_session("child-1")
                .unwrap()
                .map(|m| m.id),
            Some("mission-1".to_owned())
        );
        assert_eq!(
            store
                .get_workspace_swarm_member("mission-1", "BACKEND-WORKER")
                .unwrap()
                .map(|m| m.id),
            Some("mem-worker".to_owned())
        );

        let m1 = store
            .insert_workspace_swarm_message(
                "mission-1",
                "coordinator",
                "@backend-worker implement store",
                None,
                r#"["backend-worker"]"#,
                1_200,
            )
            .unwrap();
        let m2 = store
            .insert_workspace_swarm_message(
                "mission-1",
                "backend-worker",
                "@coordinator [done] implemented store",
                Some("done"),
                r#"["coordinator"]"#,
                1_300,
            )
            .unwrap();
        assert!(m2.seq > m1.seq);
        assert_eq!(store.workspace_swarm_head_seq("mission-1").unwrap(), m2.seq);

        let since_m1 = store
            .list_workspace_swarm_messages("mission-1", Some(m1.seq), None)
            .unwrap();
        assert_eq!(since_m1.len(), 1);
        assert_eq!(since_m1[0].seq, m2.seq);

        store
            .update_workspace_swarm_member_options(
                "mission-1",
                "backend-worker",
                Some("gpt-6.2-sol"),
                Some("medium"),
                1_350,
            )
            .unwrap();
        store
            .update_workspace_swarm_member_state("mission-1", "backend-worker", "done", 1_400)
            .unwrap();
        store
            .update_workspace_swarm_mission_status(
                "mission-1",
                "closed",
                Some("Done"),
                1_500,
                Some(1_500),
            )
            .unwrap();
        assert!(!store.has_active_workspace_swarm_missions().unwrap());

        let snapshot = store
            .load_workspace_swarm_snapshot("mission-1")
            .unwrap()
            .expect("snapshot");
        assert_eq!(snapshot.mission.status, "closed");
        assert_eq!(snapshot.members.len(), 3);
        assert_eq!(snapshot.members[2].model.as_deref(), Some("gpt-6.2-sol"));
        assert_eq!(snapshot.members[2].state, "done");
        assert_eq!(snapshot.messages.len(), 2);
        assert_eq!(snapshot.head_seq, m2.seq);
    }

    #[test]
    fn done_worker_state_is_preserved_across_stop_wait_and_close() {
        let store = Store::open_in_memory().expect("in-memory store");
        let mission = WorkspaceSwarmMissionRow {
            id: "mission-done".to_owned(),
            workspace_id: "ws-1".to_owned(),
            coordinator_session_id: "coord-1".to_owned(),
            title: "Preserve done".to_owned(),
            goal: "Keep completed worker status".to_owned(),
            status: "active".to_owned(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
            closed_at_ms: None,
        };
        let coord = WorkspaceSwarmMemberRow {
            id: "mem-c".to_owned(),
            mission_id: mission.id.clone(),
            name: "coordinator".to_owned(),
            role: "coordinator".to_owned(),
            session_id: Some("coord-1".to_owned()),
            kind: Some("claude".to_owned()),
            model: None,
            effort: None,
            task_title: None,
            state: "working".to_owned(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
        };
        let monitor = WorkspaceSwarmMemberRow {
            id: "mem-m".to_owned(),
            mission_id: mission.id.clone(),
            name: "monitor".to_owned(),
            role: "monitor".to_owned(),
            session_id: None,
            kind: None,
            model: None,
            effort: None,
            task_title: None,
            state: "awake".to_owned(),
            created_at_ms: 1_001,
            updated_at_ms: 1_001,
        };
        store
            .init_workspace_swarm_mission(&mission, &coord, &monitor)
            .unwrap();
        store
            .insert_workspace_swarm_member(&WorkspaceSwarmMemberRow {
                id: "mem-w".to_owned(),
                mission_id: mission.id.clone(),
                name: "pdf-reader".to_owned(),
                role: "worker".to_owned(),
                session_id: Some("s-pdf".to_owned()),
                kind: Some("codex".to_owned()),
                model: None,
                effort: None,
                task_title: Some("Read PDFs".to_owned()),
                state: "done".to_owned(),
                created_at_ms: 1_002,
                updated_at_ms: 1_002,
            })
            .unwrap();

        // While active, an idle/exited/killed cleanup must not downgrade `done` to `waiting`, `stopped`, or `killed`.
        for forbidden in ["waiting", "stopped", "killed"] {
            assert!(
                !store
                    .update_workspace_swarm_member_state(
                        &mission.id,
                        "pdf-reader",
                        forbidden,
                        1_100
                    )
                    .unwrap(),
                "active mission must preserve done against {forbidden}"
            );
        }
        assert_eq!(
            store
                .get_workspace_swarm_member(&mission.id, "pdf-reader")
                .unwrap()
                .unwrap()
                .state,
            "done"
        );

        // Once the mission closes, `done` cannot be overwritten with `killed`, `stopped`, or `working`.
        store
            .update_workspace_swarm_mission_status(&mission.id, "closed", None, 1_300, Some(1_300))
            .unwrap();
        for forbidden in ["stopped", "waiting", "working", "killed"] {
            assert!(
                !store
                    .update_workspace_swarm_member_state(
                        &mission.id,
                        "pdf-reader",
                        forbidden,
                        1_400
                    )
                    .unwrap(),
                "closed mission must preserve done against {forbidden}"
            );
        }
        assert_eq!(
            store
                .get_workspace_swarm_member(&mission.id, "pdf-reader")
                .unwrap()
                .unwrap()
                .state,
            "done"
        );
    }

    #[test]
    fn workspace_swarm_threads_and_tasks_sync_and_load_in_snapshot() {
        let store = Store::open_in_memory().expect("in-memory store");
        let mission = WorkspaceSwarmMissionRow {
            id: "m-threads".to_owned(),
            workspace_id: "ws-1".to_owned(),
            coordinator_session_id: "coord-t".to_owned(),
            title: "Initial title".to_owned(),
            goal: "Test waves and tasks".to_owned(),
            status: "active".to_owned(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
            closed_at_ms: None,
        };
        let coord = WorkspaceSwarmMemberRow {
            id: "mc".to_owned(),
            mission_id: mission.id.clone(),
            name: "coordinator".to_owned(),
            role: "coordinator".to_owned(),
            session_id: Some("coord-t".to_owned()),
            kind: Some("claude".to_owned()),
            model: None,
            effort: None,
            task_title: None,
            state: "working".to_owned(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
        };
        let monitor = WorkspaceSwarmMemberRow {
            id: "mm".to_owned(),
            mission_id: mission.id.clone(),
            name: "monitor".to_owned(),
            role: "monitor".to_owned(),
            session_id: None,
            kind: None,
            model: None,
            effort: None,
            task_title: None,
            state: "awake".to_owned(),
            created_at_ms: 1_001,
            updated_at_ms: 1_001,
        };
        store
            .init_workspace_swarm_mission(&mission, &coord, &monitor)
            .unwrap();
        assert!(
            store
                .update_workspace_swarm_mission_title(&mission.id, "Renamed title", 1_050)
                .unwrap()
        );

        let wave1 = WorkspaceSwarmThreadRow {
            id: "th-1".to_owned(),
            mission_id: mission.id.clone(),
            title: "Wave 1".to_owned(),
            wave_index: 0,
            status: "pending".to_owned(),
            created_at_ms: 1_100,
            updated_at_ms: 1_100,
        };
        store.insert_workspace_swarm_thread(&wave1).unwrap();

        let t1 = WorkspaceSwarmTaskRow {
            id: "tk-1".to_owned(),
            mission_id: mission.id.clone(),
            thread_id: Some("th-1".to_owned()),
            member_name: Some("lane-a".to_owned()),
            title: "Build backend".to_owned(),
            status: "pending".to_owned(),
            ordinal: 0,
            created_at_ms: 1_200,
            updated_at_ms: 1_200,
        };
        let t2 = WorkspaceSwarmTaskRow {
            id: "tk-2".to_owned(),
            mission_id: mission.id.clone(),
            thread_id: Some("th-1".to_owned()),
            member_name: Some("lane-b".to_owned()),
            title: "Audit diff".to_owned(),
            status: "pending".to_owned(),
            ordinal: 1,
            created_at_ms: 1_201,
            updated_at_ms: 1_201,
        };
        store.insert_workspace_swarm_task(&t1).unwrap();
        store.insert_workspace_swarm_task(&t2).unwrap();

        // Starting lane-a transitions tk-1 and th-1 to `running`.
        assert!(
            store
                .sync_workspace_swarm_member_task_status(&mission.id, "lane-a", "running", 1_300)
                .unwrap()
        );
        assert_eq!(
            store
                .get_workspace_swarm_thread(&mission.id, "th-1")
                .unwrap()
                .unwrap()
                .status,
            "running"
        );

        // Finishing lane-a marks tk-1 done, while th-1 stays running until lane-b finishes.
        assert!(
            store
                .sync_workspace_swarm_member_task_status(&mission.id, "lane-a", "done", 1_400)
                .unwrap()
        );
        assert_eq!(
            store
                .get_workspace_swarm_task(&mission.id, "tk-1")
                .unwrap()
                .unwrap()
                .status,
            "done"
        );
        assert_eq!(
            store
                .get_workspace_swarm_thread(&mission.id, "th-1")
                .unwrap()
                .unwrap()
                .status,
            "running"
        );

        // Finishing lane-b completes th-1 automatically.
        store
            .sync_workspace_swarm_member_task_status(&mission.id, "lane-b", "running", 1_450)
            .unwrap();
        store
            .sync_workspace_swarm_member_task_status(&mission.id, "lane-b", "done", 1_500)
            .unwrap();
        assert_eq!(
            store
                .get_workspace_swarm_thread(&mission.id, "th-1")
                .unwrap()
                .unwrap()
                .status,
            "done"
        );

        // A failed task in Wave 2 marks Wave 2 `failed`, and forced close cancels open work.
        let wave2 = WorkspaceSwarmThreadRow {
            id: "th-2".to_owned(),
            mission_id: mission.id.clone(),
            title: "Wave 2".to_owned(),
            wave_index: 1,
            status: "pending".to_owned(),
            created_at_ms: 1_600,
            updated_at_ms: 1_600,
        };
        store.insert_workspace_swarm_thread(&wave2).unwrap();
        let t3 = WorkspaceSwarmTaskRow {
            id: "tk-3".to_owned(),
            mission_id: mission.id.clone(),
            thread_id: Some("th-2".to_owned()),
            member_name: Some("lane-c".to_owned()),
            title: "Run deploy".to_owned(),
            status: "running".to_owned(),
            ordinal: 2,
            created_at_ms: 1_610,
            updated_at_ms: 1_610,
        };
        let t4 = WorkspaceSwarmTaskRow {
            id: "tk-4".to_owned(),
            mission_id: mission.id.clone(),
            thread_id: Some("th-2".to_owned()),
            member_name: None,
            title: "Final cleanup".to_owned(),
            status: "pending".to_owned(),
            ordinal: 3,
            created_at_ms: 1_611,
            updated_at_ms: 1_611,
        };
        store.insert_workspace_swarm_task(&t3).unwrap();
        store.insert_workspace_swarm_task(&t4).unwrap();
        store
            .sync_workspace_swarm_member_task_status(&mission.id, "lane-c", "failed", 1_700)
            .unwrap();
        assert_eq!(
            store
                .get_workspace_swarm_task(&mission.id, "tk-3")
                .unwrap()
                .unwrap()
                .status,
            "failed"
        );
        assert_eq!(
            store
                .cancel_open_workspace_swarm_work(&mission.id, 1_800)
                .unwrap(),
            1
        );
        assert_eq!(
            store
                .get_workspace_swarm_task(&mission.id, "tk-4")
                .unwrap()
                .unwrap()
                .status,
            "cancelled"
        );

        let snap = store
            .load_workspace_swarm_snapshot(&mission.id)
            .unwrap()
            .expect("snapshot");
        assert_eq!(snap.mission.title, "Renamed title");
        assert_eq!(snap.threads.len(), 2);
        assert_eq!(snap.tasks.len(), 4);
    }
}
