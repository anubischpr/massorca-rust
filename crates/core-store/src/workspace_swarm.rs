//! SQLite persistence for Workspace `/massorca:swarm` missions, members, and board messages
//! (migration 0248).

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

/// Full mission snapshot with members and board messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSwarmSnapshotRow {
    pub mission: WorkspaceSwarmMissionRow,
    pub members: Vec<WorkspaceSwarmMemberRow>,
    pub messages: Vec<WorkspaceSwarmMessageRow>,
    pub head_seq: i64,
}

const SELECT_MISSIONS: &str = "SELECT id, workspace_id, coordinator_session_id, title, goal, status, created_at_ms, updated_at_ms, closed_at_ms FROM workspace_swarm_missions";
const SELECT_MEMBERS: &str = "SELECT id, mission_id, name, role, session_id, kind, model, effort, task_title, state, created_at_ms, updated_at_ms FROM workspace_swarm_members";
const SELECT_MESSAGES: &str = "SELECT seq, mission_id, sender, text, signal, mentions_json, created_at_ms FROM workspace_swarm_board_messages";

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
        Ok(Some(WorkspaceSwarmSnapshotRow {
            mission,
            members,
            messages,
            head_seq,
        }))
    }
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
}
