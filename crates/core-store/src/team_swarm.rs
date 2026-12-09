use rusqlite::{OptionalExtension, Row, params};

use crate::error::StoreError;
use crate::store::Store;

/// Default concurrent worker lane cap per team.
pub const DEFAULT_MAX_CONCURRENT_WORKERS: u32 = 5;
/// Hard upper bound on per-team concurrent worker lanes.
pub const MAX_CONCURRENT_WORKERS_LIMIT: u32 = 64;

/// Per-team Swarm Mode configuration row (`team_swarm_configs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamSwarmConfigRow {
    pub team_id: String,
    pub max_concurrent_workers: u32,
    pub updated_at: i64,
}

/// Fixed system role row (`team_system_roles`): `coordinator` or `monitor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamSystemRoleRow {
    pub id: String,
    pub team_id: String,
    pub role: String,
    pub character: String,
    pub kind: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Swarm mission / work-group row (`team_missions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamMissionRow {
    pub id: String,
    pub team_id: String,
    pub room_message_id: Option<String>,
    pub title: String,
    pub goal: String,
    pub status: String,
    pub coordinator_session_id: Option<String>,
    pub monitor_state: String,
    pub monitor_last_check_at: Option<i64>,
    pub origin_team_id: Option<String>,
    pub origin_room_message_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub closed_at: Option<i64>,
}

/// Ephemeral dynamic worker row (`team_swarm_workers`), scoped to one mission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamSwarmWorkerRow {
    pub id: String,
    pub team_id: String,
    pub mission_id: String,
    pub name: String,
    pub role: String,
    pub brief: String,
    pub character: String,
    pub kind: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub read_only: bool,
    pub status: String,
    pub task_id: Option<String>,
    pub session_id: Option<String>,
    pub workspace_id: Option<String>,
    pub branch: Option<String>,
    pub bring_back_status: Option<String>,
    pub bring_back_commit: Option<String>,
    pub bring_back_conflicts: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub closed_at: Option<i64>,
}

/// Mission subtask & lane queue row (`team_mission_tasks`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamMissionTaskRow {
    pub id: String,
    pub mission_id: String,
    pub team_id: String,
    pub task_id: Option<String>,
    pub bot_id: Option<String>,
    pub worker_id: Option<String>,
    pub role: String,
    pub brief: String,
    pub read_only: bool,
    pub queue_state: String,
    pub queue_position: i64,
    pub workspace_id: Option<String>,
    pub branch: Option<String>,
    pub bring_back_status: Option<String>,
    pub bring_back_commit: Option<String>,
    pub bring_back_conflicts: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Metadata linking a Conference Room message to a Swarm sender (Coordinator, Monitor, or ephemeral worker).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamRoomSwarmSenderRow {
    pub message_id: String,
    pub sender_kind: String,
    pub sender_id: Option<String>,
    pub sender_name: String,
    pub character: String,
}

/// Pending or settled non-blocking Coordinator classification turn (`team_room_swarm_routes`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamRoomSwarmRouteRow {
    pub message_id: String,
    pub team_id: String,
    pub session_id: Option<String>,
    pub project_id: Option<String>,
    pub start: bool,
    pub admin: bool,
    pub state: String,
    pub origin_team_id: Option<String>,
    pub origin_room_message_id: Option<String>,
    pub created_at: i64,
}

const SELECT_CONFIG: &str =
    "SELECT team_id, max_concurrent_workers, updated_at FROM team_swarm_configs";
const SELECT_ROLES: &str = "SELECT id, team_id, role, character, kind, model, effort, enabled, created_at, updated_at FROM team_system_roles";
const SELECT_MISSIONS: &str = "SELECT id, team_id, room_message_id, title, goal, status, coordinator_session_id, monitor_state, monitor_last_check_at, origin_team_id, origin_room_message_id, created_at, updated_at, closed_at FROM team_missions";
const SELECT_WORKERS: &str = "SELECT id, team_id, mission_id, name, role, brief, character, kind, model, effort, read_only, status, task_id, session_id, workspace_id, branch, bring_back_status, bring_back_commit, bring_back_conflicts, created_at, updated_at, closed_at FROM team_swarm_workers";
const SELECT_MISSION_TASKS: &str = "SELECT id, mission_id, team_id, task_id, bot_id, worker_id, role, brief, read_only, queue_state, queue_position, workspace_id, branch, bring_back_status, bring_back_commit, bring_back_conflicts, created_at, updated_at FROM team_mission_tasks";
const SELECT_SENDERS: &str = "SELECT message_id, sender_kind, sender_id, sender_name, character FROM team_room_swarm_senders";
const SELECT_SWARM_ROUTES: &str = "SELECT message_id, team_id, session_id, project_id, start, admin, state, origin_team_id, origin_room_message_id, created_at FROM team_room_swarm_routes";

fn config_from_row(row: &Row<'_>) -> rusqlite::Result<TeamSwarmConfigRow> {
    let cap: i64 = row.get("max_concurrent_workers")?;
    Ok(TeamSwarmConfigRow {
        team_id: row.get("team_id")?,
        max_concurrent_workers: u32::try_from(cap.max(1)).unwrap_or(DEFAULT_MAX_CONCURRENT_WORKERS),
        updated_at: row.get("updated_at")?,
    })
}

fn role_from_row(row: &Row<'_>) -> rusqlite::Result<TeamSystemRoleRow> {
    Ok(TeamSystemRoleRow {
        id: row.get("id")?,
        team_id: row.get("team_id")?,
        role: row.get("role")?,
        character: row.get("character")?,
        kind: row.get("kind")?,
        model: row.get("model")?,
        effort: row.get("effort")?,
        enabled: row.get::<_, i64>("enabled")? != 0,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn mission_from_row(row: &Row<'_>) -> rusqlite::Result<TeamMissionRow> {
    Ok(TeamMissionRow {
        id: row.get("id")?,
        team_id: row.get("team_id")?,
        room_message_id: row.get("room_message_id")?,
        title: row.get("title")?,
        goal: row.get("goal")?,
        status: row.get("status")?,
        coordinator_session_id: row.get("coordinator_session_id")?,
        monitor_state: row.get("monitor_state")?,
        monitor_last_check_at: row.get("monitor_last_check_at")?,
        origin_team_id: row.get("origin_team_id")?,
        origin_room_message_id: row.get("origin_room_message_id")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
        closed_at: row.get("closed_at")?,
    })
}

fn worker_from_row(row: &Row<'_>) -> rusqlite::Result<TeamSwarmWorkerRow> {
    Ok(TeamSwarmWorkerRow {
        id: row.get("id")?,
        team_id: row.get("team_id")?,
        mission_id: row.get("mission_id")?,
        name: row.get("name")?,
        role: row.get("role")?,
        brief: row.get("brief")?,
        character: row.get("character")?,
        kind: row.get("kind")?,
        model: row.get("model")?,
        effort: row.get("effort")?,
        read_only: row.get::<_, i64>("read_only")? != 0,
        status: row.get("status")?,
        task_id: row.get("task_id")?,
        session_id: row.get("session_id")?,
        workspace_id: row.get("workspace_id")?,
        branch: row.get("branch")?,
        bring_back_status: row.get("bring_back_status")?,
        bring_back_commit: row.get("bring_back_commit")?,
        bring_back_conflicts: row.get("bring_back_conflicts")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
        closed_at: row.get("closed_at")?,
    })
}

fn mission_task_from_row(row: &Row<'_>) -> rusqlite::Result<TeamMissionTaskRow> {
    Ok(TeamMissionTaskRow {
        id: row.get("id")?,
        mission_id: row.get("mission_id")?,
        team_id: row.get("team_id")?,
        task_id: row.get("task_id")?,
        bot_id: row.get("bot_id")?,
        worker_id: row.get("worker_id")?,
        role: row.get("role")?,
        brief: row.get("brief")?,
        read_only: row.get::<_, i64>("read_only")? != 0,
        queue_state: row.get("queue_state")?,
        queue_position: row.get("queue_position")?,
        workspace_id: row.get("workspace_id")?,
        branch: row.get("branch")?,
        bring_back_status: row.get("bring_back_status")?,
        bring_back_commit: row.get("bring_back_commit")?,
        bring_back_conflicts: row.get("bring_back_conflicts")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn sender_from_row(row: &Row<'_>) -> rusqlite::Result<TeamRoomSwarmSenderRow> {
    Ok(TeamRoomSwarmSenderRow {
        message_id: row.get("message_id")?,
        sender_kind: row.get("sender_kind")?,
        sender_id: row.get("sender_id")?,
        sender_name: row.get("sender_name")?,
        character: row.get("character")?,
    })
}

fn swarm_route_from_row(row: &Row<'_>) -> rusqlite::Result<TeamRoomSwarmRouteRow> {
    Ok(TeamRoomSwarmRouteRow {
        message_id: row.get("message_id")?,
        team_id: row.get("team_id")?,
        session_id: row.get("session_id")?,
        project_id: row.get("project_id")?,
        start: row.get::<_, i64>("start")? != 0,
        admin: row.get::<_, i64>("admin")? != 0,
        state: row.get("state")?,
        origin_team_id: row.get("origin_team_id")?,
        origin_room_message_id: row.get("origin_room_message_id")?,
        created_at: row.get("created_at")?,
    })
}

impl Store {
    /// Deterministically provisions `team_swarm_configs` and both fixed system roles (`coordinator`, `monitor`) for
    /// `team_id` if any are missing. Safe to call repeatedly.
    pub fn ensure_team_swarm_defaults(
        &self,
        team_id: &str,
        default_kind: &str,
        monitor_model: Option<&str>,
        now: i64,
    ) -> Result<(), StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO team_swarm_configs (team_id, max_concurrent_workers, updated_at) VALUES (?1, ?2, ?3)",
            params![team_id, i64::from(DEFAULT_MAX_CONCURRENT_WORKERS), now],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO team_system_roles (id, team_id, role, character, kind, model, effort, enabled, created_at, updated_at) VALUES (?1, ?2, 'coordinator', 'hexagon', ?3, NULL, NULL, 1, ?4, ?4)",
            params![format!("{team_id}:coordinator"), team_id, default_kind, now],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO team_system_roles (id, team_id, role, character, kind, model, effort, enabled, created_at, updated_at) VALUES (?1, ?2, 'monitor', 'diamond', ?3, ?4, NULL, 1, ?5, ?5)",
            params![format!("{team_id}:monitor"), team_id, default_kind, monitor_model, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_team_swarm_config(
        &self,
        team_id: &str,
    ) -> Result<Option<TeamSwarmConfigRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_CONFIG} WHERE team_id = ?1"),
            [team_id],
            config_from_row,
        )
    }

    pub fn set_team_swarm_max_workers(
        &self,
        team_id: &str,
        max_concurrent_workers: u32,
        updated_at: i64,
    ) -> Result<TeamSwarmConfigRow, StoreError> {
        let cap = max_concurrent_workers.clamp(1, MAX_CONCURRENT_WORKERS_LIMIT);
        self.lock().execute(
            "INSERT INTO team_swarm_configs (team_id, max_concurrent_workers, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(team_id) DO UPDATE SET max_concurrent_workers = excluded.max_concurrent_workers, updated_at = excluded.updated_at",
            params![team_id, i64::from(cap), updated_at],
        )?;
        Ok(TeamSwarmConfigRow {
            team_id: team_id.to_owned(),
            max_concurrent_workers: cap,
            updated_at,
        })
    }

    /// Lists fixed system roles for `team_id`, ordered coordinator then monitor.
    pub fn list_team_system_roles(
        &self,
        team_id: &str,
    ) -> Result<Vec<TeamSystemRoleRow>, StoreError> {
        self.query_all(
            &format!("{SELECT_ROLES} WHERE team_id = ?1 ORDER BY CASE role WHEN 'coordinator' THEN 0 ELSE 1 END"),
            [team_id],
            role_from_row,
        )
    }

    pub fn get_team_system_role(
        &self,
        team_id: &str,
        role: &str,
    ) -> Result<Option<TeamSystemRoleRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_ROLES} WHERE team_id = ?1 AND role = ?2"),
            [team_id, role],
            role_from_row,
        )
    }

    pub fn update_team_system_role(&self, row: &TeamSystemRoleRow) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE team_system_roles SET character = ?3, kind = ?4, model = ?5, effort = ?6, enabled = ?7, updated_at = ?8 WHERE team_id = ?1 AND role = ?2",
            params![
                row.team_id,
                row.role,
                row.character,
                row.kind,
                row.model,
                row.effort,
                i64::from(row.enabled),
                row.updated_at,
            ],
        )?;
        Ok(changed > 0)
    }

    pub fn insert_team_mission(&self, row: &TeamMissionRow) -> Result<(), StoreError> {
        self.lock().execute(
            "INSERT INTO team_missions (id, team_id, room_message_id, title, goal, status, coordinator_session_id, monitor_state, monitor_last_check_at, origin_team_id, origin_room_message_id, created_at, updated_at, closed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                row.id,
                row.team_id,
                row.room_message_id,
                row.title,
                row.goal,
                row.status,
                row.coordinator_session_id,
                row.monitor_state,
                row.monitor_last_check_at,
                row.origin_team_id,
                row.origin_room_message_id,
                row.created_at,
                row.updated_at,
                row.closed_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_team_mission(&self, id: &str) -> Result<Option<TeamMissionRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_MISSIONS} WHERE id = ?1"),
            [id],
            mission_from_row,
        )
    }

    pub fn list_team_missions(
        &self,
        team_id: &str,
        include_closed: bool,
    ) -> Result<Vec<TeamMissionRow>, StoreError> {
        let filter = if include_closed {
            ""
        } else {
            " AND status IN ('planning','active')"
        };
        self.query_all(
            &format!(
                "{SELECT_MISSIONS} WHERE team_id = ?1{filter} ORDER BY created_at DESC, id DESC"
            ),
            [team_id],
            mission_from_row,
        )
    }

    pub fn list_active_missions(&self) -> Result<Vec<TeamMissionRow>, StoreError> {
        self.query_all(
            &format!("{SELECT_MISSIONS} WHERE status IN ('planning','active') ORDER BY created_at ASC, id ASC"),
            [],
            mission_from_row,
        )
    }

    pub fn has_active_team_missions(&self) -> Result<bool, StoreError> {
        let found: bool = self.lock().query_row(
            "SELECT EXISTS (SELECT 1 FROM team_missions WHERE status IN ('planning','active'))",
            [],
            |row| row.get(0),
        )?;
        Ok(found)
    }

    pub fn update_team_mission_status(
        &self,
        id: &str,
        status: &str,
        monitor_state: &str,
        updated_at: i64,
        closed_at: Option<i64>,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE team_missions SET status = ?2, monitor_state = ?3, updated_at = ?4, closed_at = ?5 WHERE id = ?1",
            params![id, status, monitor_state, updated_at, closed_at],
        )?;
        Ok(changed > 0)
    }

    pub fn set_team_mission_monitor_check(
        &self,
        id: &str,
        monitor_state: &str,
        checked_at: i64,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE team_missions SET monitor_state = ?2, monitor_last_check_at = ?3, updated_at = ?3 WHERE id = ?1",
            params![id, monitor_state, checked_at],
        )?;
        Ok(changed > 0)
    }

    pub fn set_team_mission_coordinator_session(
        &self,
        id: &str,
        session_id: &str,
        updated_at: i64,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE team_missions SET coordinator_session_id = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, session_id, updated_at],
        )?;
        Ok(changed > 0)
    }

    pub fn insert_team_swarm_worker(&self, row: &TeamSwarmWorkerRow) -> Result<(), StoreError> {
        self.lock().execute(
            "INSERT INTO team_swarm_workers (id, team_id, mission_id, name, role, brief, character, kind, model, effort, read_only, status, task_id, session_id, workspace_id, branch, bring_back_status, bring_back_commit, bring_back_conflicts, created_at, updated_at, closed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)",
            params![
                row.id,
                row.team_id,
                row.mission_id,
                row.name,
                row.role,
                row.brief,
                row.character,
                row.kind,
                row.model,
                row.effort,
                i64::from(row.read_only),
                row.status,
                row.task_id,
                row.session_id,
                row.workspace_id,
                row.branch,
                row.bring_back_status,
                row.bring_back_commit,
                row.bring_back_conflicts,
                row.created_at,
                row.updated_at,
                row.closed_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_team_swarm_worker(
        &self,
        id: &str,
    ) -> Result<Option<TeamSwarmWorkerRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_WORKERS} WHERE id = ?1"),
            [id],
            worker_from_row,
        )
    }

    pub fn list_team_swarm_workers(
        &self,
        team_id: &str,
        mission_id: Option<&str>,
        include_archived: bool,
    ) -> Result<Vec<TeamSwarmWorkerRow>, StoreError> {
        let status_clause = if include_archived {
            ""
        } else {
            " AND status != 'archived'"
        };
        match mission_id {
            Some(mission_id) => self.query_all(
                &format!("{SELECT_WORKERS} WHERE team_id = ?1 AND mission_id = ?2{status_clause} ORDER BY created_at ASC, id ASC"),
                [team_id, mission_id],
                worker_from_row,
            ),
            None => self.query_all(
                &format!("{SELECT_WORKERS} WHERE team_id = ?1{status_clause} ORDER BY created_at ASC, id ASC"),
                [team_id],
                worker_from_row,
            ),
        }
    }

    pub fn find_team_swarm_worker_by_session(
        &self,
        session_id: &str,
    ) -> Result<Option<TeamSwarmWorkerRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_WORKERS} WHERE session_id = ?1"),
            [session_id],
            worker_from_row,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "updates all mutable worker lifecycle columns in a single SQL statement"
    )]
    pub fn update_team_swarm_worker_state(
        &self,
        id: &str,
        status: &str,
        session_id: Option<&str>,
        workspace_id: Option<&str>,
        branch: Option<&str>,
        updated_at: i64,
        closed_at: Option<i64>,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE team_swarm_workers SET status = ?2, session_id = COALESCE(?3, session_id), workspace_id = COALESCE(?4, workspace_id), branch = COALESCE(?5, branch), updated_at = ?6, closed_at = COALESCE(?7, closed_at) WHERE id = ?1",
            params![id, status, session_id, workspace_id, branch, updated_at, closed_at],
        )?;
        Ok(changed > 0)
    }

    pub fn set_team_swarm_worker_bring_back(
        &self,
        id: &str,
        status: &str,
        commit: Option<&str>,
        conflicts_json: Option<&str>,
        updated_at: i64,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE team_swarm_workers SET bring_back_status = ?2, bring_back_commit = ?3, bring_back_conflicts = ?4, updated_at = ?5 WHERE id = ?1",
            params![id, status, commit, conflicts_json, updated_at],
        )?;
        Ok(changed > 0)
    }

    pub fn insert_team_mission_task(&self, row: &TeamMissionTaskRow) -> Result<(), StoreError> {
        self.lock().execute(
            "INSERT INTO team_mission_tasks (id, mission_id, team_id, task_id, bot_id, worker_id, role, brief, read_only, queue_state, queue_position, workspace_id, branch, bring_back_status, bring_back_commit, bring_back_conflicts, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            params![
                row.id,
                row.mission_id,
                row.team_id,
                row.task_id,
                row.bot_id,
                row.worker_id,
                row.role,
                row.brief,
                i64::from(row.read_only),
                row.queue_state,
                row.queue_position,
                row.workspace_id,
                row.branch,
                row.bring_back_status,
                row.bring_back_commit,
                row.bring_back_conflicts,
                row.created_at,
                row.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_team_mission_task(
        &self,
        id: &str,
    ) -> Result<Option<TeamMissionTaskRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_MISSION_TASKS} WHERE id = ?1"),
            [id],
            mission_task_from_row,
        )
    }

    pub fn find_team_mission_task_by_task(
        &self,
        task_id: &str,
    ) -> Result<Option<TeamMissionTaskRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_MISSION_TASKS} WHERE task_id = ?1"),
            [task_id],
            mission_task_from_row,
        )
    }

    pub fn list_team_mission_tasks(
        &self,
        mission_id: &str,
    ) -> Result<Vec<TeamMissionTaskRow>, StoreError> {
        self.query_all(
            &format!("{SELECT_MISSION_TASKS} WHERE mission_id = ?1 ORDER BY queue_position ASC, created_at ASC, id ASC"),
            [mission_id],
            mission_task_from_row,
        )
    }

    pub fn list_team_queue_tasks(
        &self,
        team_id: &str,
    ) -> Result<Vec<TeamMissionTaskRow>, StoreError> {
        self.query_all(
            &format!("{SELECT_MISSION_TASKS} WHERE team_id = ?1 AND queue_state IN ('queued','running') ORDER BY queue_position ASC, created_at ASC, id ASC"),
            [team_id],
            mission_task_from_row,
        )
    }

    pub fn update_team_mission_task_queue(
        &self,
        id: &str,
        queue_state: &str,
        workspace_id: Option<&str>,
        branch: Option<&str>,
        updated_at: i64,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE team_mission_tasks SET queue_state = ?2, workspace_id = COALESCE(?3, workspace_id), branch = COALESCE(?4, branch), updated_at = ?5 WHERE id = ?1",
            params![id, queue_state, workspace_id, branch, updated_at],
        )?;
        Ok(changed > 0)
    }

    pub fn set_team_mission_task_bring_back(
        &self,
        id: &str,
        status: &str,
        commit: Option<&str>,
        conflicts_json: Option<&str>,
        updated_at: i64,
    ) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE team_mission_tasks SET bring_back_status = ?2, bring_back_commit = ?3, bring_back_conflicts = ?4, updated_at = ?5 WHERE id = ?1",
            params![id, status, commit, conflicts_json, updated_at],
        )?;
        Ok(changed > 0)
    }

    pub fn next_team_queue_position(&self, team_id: &str) -> Result<i64, StoreError> {
        let max_pos: Option<i64> = self.lock().query_row(
            "SELECT MAX(queue_position) FROM team_mission_tasks WHERE team_id = ?1",
            [team_id],
            |row| row.get(0),
        )?;
        Ok(max_pos.unwrap_or(0) + 1)
    }

    pub fn insert_team_room_swarm_sender(
        &self,
        row: &TeamRoomSwarmSenderRow,
    ) -> Result<(), StoreError> {
        self.lock().execute(
            "INSERT OR REPLACE INTO team_room_swarm_senders (message_id, sender_kind, sender_id, sender_name, character)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                row.message_id,
                row.sender_kind,
                row.sender_id,
                row.sender_name,
                row.character,
            ],
        )?;
        Ok(())
    }

    pub fn list_team_room_swarm_senders(
        &self,
        team_id: &str,
    ) -> Result<Vec<TeamRoomSwarmSenderRow>, StoreError> {
        self.query_all(
            &format!(
                "{SELECT_SENDERS} WHERE message_id IN (SELECT id FROM team_room_messages WHERE team_id = ?1)"
            ),
            [team_id],
            sender_from_row,
        )
    }

    pub fn insert_team_room_swarm_route(
        &self,
        row: &TeamRoomSwarmRouteRow,
    ) -> Result<(), StoreError> {
        self.lock().execute(
            "INSERT INTO team_room_swarm_routes (message_id, team_id, session_id, project_id, start, admin, state, origin_team_id, origin_room_message_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                row.message_id,
                row.team_id,
                row.session_id,
                row.project_id,
                i64::from(row.start),
                i64::from(row.admin),
                row.state,
                row.origin_team_id,
                row.origin_room_message_id,
                row.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn set_team_room_swarm_route_session(
        &self,
        message_id: &str,
        session_id: &str,
    ) -> Result<(), StoreError> {
        self.lock().execute(
            "UPDATE team_room_swarm_routes SET session_id = ?2 WHERE message_id = ?1",
            params![message_id, session_id],
        )?;
        Ok(())
    }

    pub fn find_team_room_swarm_route_by_session(
        &self,
        session_id: &str,
    ) -> Result<Option<TeamRoomSwarmRouteRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_SWARM_ROUTES} WHERE session_id = ?1"),
            [session_id],
            swarm_route_from_row,
        )
    }

    pub fn claim_team_room_swarm_route(
        &self,
        message_id: &str,
    ) -> Result<Option<TeamRoomSwarmRouteRow>, StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let changed = tx.execute(
            "UPDATE team_room_swarm_routes SET state = 'settled' WHERE message_id = ?1 AND state = 'open'",
            [message_id],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        let row = tx
            .query_row(
                &format!("{SELECT_SWARM_ROUTES} WHERE message_id = ?1"),
                [message_id],
                swarm_route_from_row,
            )
            .optional()?;
        tx.commit()?;
        Ok(row)
    }

    pub fn open_team_room_swarm_routes(&self) -> Result<Vec<TeamRoomSwarmRouteRow>, StoreError> {
        self.query_all(
            &format!("{SELECT_SWARM_ROUTES} WHERE state = 'open' ORDER BY created_at ASC"),
            [],
            swarm_route_from_row,
        )
    }
}
