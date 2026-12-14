//! Workspace Swarm protocol types and RPC methods (`workspace-swarm/1`):
//! persistent swarm missions, members, board messages, and live change notifications
//! for `/massorca:swarm` sessions in Workspaces.

use serde::{Deserialize, Serialize};

pub const GET: &str = "workspace.swarm.get";
pub const INIT: &str = "workspace.swarm.init";
pub const ADD: &str = "workspace.swarm.add";
pub const POST: &str = "workspace.swarm.post";
pub const READ: &str = "workspace.swarm.read";
pub const STATUS: &str = "workspace.swarm.status";
pub const MODEL: &str = "workspace.swarm.model";
pub const KILL: &str = "workspace.swarm.kill";
pub const CLOSE: &str = "workspace.swarm.close";
pub const THREAD_CREATE: &str = "workspace.swarm.thread.create";
pub const THREAD_UPDATE: &str = "workspace.swarm.thread.update";
pub const THREAD_LIST: &str = "workspace.swarm.thread.list";
pub const TASK_CREATE: &str = "workspace.swarm.task.create";
pub const TASK_UPDATE: &str = "workspace.swarm.task.update";
pub const TASK_LIST: &str = "workspace.swarm.task.list";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceSwarmMissionStatus {
    #[default]
    Active,
    Completed,
    Closed,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceSwarmMemberRole {
    Coordinator,
    Monitor,
    #[default]
    Worker,
    Verifier,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceSwarmMemberState {
    Working,
    #[default]
    Waiting,
    Done,
    Stopped,
    Killed,
    Awake,
    Sleeping,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceSwarmTaskStatus {
    #[default]
    Pending,
    Running,
    Done,
    Failed,
    Cancelled,
    #[serde(other)]
    Unknown,
}

pub type WorkspaceSwarmThreadStatus = WorkspaceSwarmTaskStatus;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmMission {
    pub id: String,
    pub workspace_id: String,
    pub coordinator_session_id: String,
    pub title: String,
    pub goal: String,
    pub status: WorkspaceSwarmMissionStatus,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmMember {
    pub id: String,
    pub mission_id: String,
    pub name: String,
    pub role: WorkspaceSwarmMemberRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_title: Option<String>,
    pub state: WorkspaceSwarmMemberState,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmMessage {
    pub seq: i64,
    pub mission_id: String,
    pub sender: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmThread {
    pub id: String,
    pub mission_id: String,
    pub title: String,
    pub wave_index: i64,
    pub status: WorkspaceSwarmThreadStatus,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmTask {
    pub id: String,
    pub mission_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_name: Option<String>,
    pub title: String,
    pub status: WorkspaceSwarmTaskStatus,
    pub ordinal: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmSnapshot {
    pub mission: WorkspaceSwarmMission,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<WorkspaceSwarmMember>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<WorkspaceSwarmMessage>,
    pub head_seq: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub threads: Vec<WorkspaceSwarmThread>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<WorkspaceSwarmTask>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmGetParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmGetResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swarm: Option<WorkspaceSwarmSnapshot>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmInitParams {
    pub coordinator_session_id: String,
    pub title: String,
    pub goal: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmAddParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_session_id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub role: WorkspaceSwarmMemberRole,
    pub brief: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave_index: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmPostParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_session_id: Option<String>,
    pub sender: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmReadParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmReadResult {
    pub mission_id: String,
    pub head_seq: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<WorkspaceSwarmMessage>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmStatusParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_session_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmModelParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_session_id: Option<String>,
    pub member: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmKillParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_session_id: Option<String>,
    pub member: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmCloseParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmThreadCreateParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_session_id: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave_index: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<WorkspaceSwarmThreadStatus>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmThreadUpdateParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_session_id: Option<String>,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave_index: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<WorkspaceSwarmThreadStatus>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmThreadListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_session_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmThreadListResult {
    pub mission_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub threads: Vec<WorkspaceSwarmThread>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmTaskCreateParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_name: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<WorkspaceSwarmTaskStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ordinal: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmTaskUpdateParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_session_id: Option<String>,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<WorkspaceSwarmTaskStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ordinal: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmTaskListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSwarmTaskListResult {
    pub mission_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<WorkspaceSwarmTask>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_and_thread_task_wire_types_round_trip() {
        let legacy_json = serde_json::json!({
            "mission": {
                "id": "m1",
                "workspace_id": "w1",
                "coordinator_session_id": "s1",
                "title": "Ship",
                "goal": "Goal",
                "status": "active",
                "created_at_ms": 1,
                "updated_at_ms": 2
            },
            "head_seq": 0
        });
        let legacy: WorkspaceSwarmSnapshot =
            serde_json::from_value(legacy_json).expect("deserialize legacy snapshot");
        assert!(legacy.threads.is_empty());
        assert!(legacy.tasks.is_empty());

        let snapshot = WorkspaceSwarmSnapshot {
            threads: vec![WorkspaceSwarmThread {
                id: "th-1".to_owned(),
                mission_id: "m1".to_owned(),
                title: "Wave 1".to_owned(),
                wave_index: 0,
                status: WorkspaceSwarmThreadStatus::Running,
                created_at_ms: 10,
                updated_at_ms: 20,
            }],
            tasks: vec![WorkspaceSwarmTask {
                id: "tk-1".to_owned(),
                mission_id: "m1".to_owned(),
                thread_id: Some("th-1".to_owned()),
                member_name: Some("backend".to_owned()),
                title: "Implement RPCs".to_owned(),
                status: WorkspaceSwarmTaskStatus::Done,
                ordinal: 0,
                created_at_ms: 11,
                updated_at_ms: 22,
            }],
            ..legacy
        };
        let encoded = serde_json::to_string(&snapshot).expect("serialize snapshot");
        let decoded: WorkspaceSwarmSnapshot =
            serde_json::from_str(&encoded).expect("deserialize snapshot");
        assert_eq!(decoded, snapshot);

        let close_default: WorkspaceSwarmCloseParams =
            serde_json::from_str("{}").expect("deserialize default close");
        assert!(!close_default.force);
        let close_force = WorkspaceSwarmCloseParams {
            force: true,
            ..Default::default()
        };
        let encoded_close = serde_json::to_string(&close_force).unwrap();
        let decoded_close: WorkspaceSwarmCloseParams =
            serde_json::from_str(&encoded_close).unwrap();
        assert!(decoded_close.force);
    }
}
