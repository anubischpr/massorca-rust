//! SQLite persistence for MassOrca's durable state (ADR 0005): projects, workspaces, settings, agent sessions, paired
//! devices and vault rows, with versioned migrations and a backup taken before each migration.

mod agent_accounts;
mod agent_chat;
mod agent_prompt_queue;
mod agent_sessions;
mod automation_owners;
mod automations;
mod automations_runs;
mod backup;
mod bot_skills;
mod bots;
mod devices;
mod error;
mod fresh_store;
mod migration_files;
#[cfg(test)]
mod migration_folder;
mod migrations;
mod orchestration;
mod project_components;
mod project_folders;
mod projects;
mod script_trust;
mod secret_key_check;
mod secrets;
mod settings;
mod ssh_targets;
mod store;
mod tasks;
mod team_memory;
mod team_messages;
mod team_projects;
mod team_room;
mod team_room_routes;
mod team_routines;
mod team_swarm;
mod teams;
mod terminal_refs;
mod workspace_swarm;
mod workspaces;

use std::time::{SystemTime, UNIX_EPOCH};

pub use agent_accounts::AgentAccountRow;
pub use agent_chat::{
    ChatAppend, ChatItemRow, ChatJournalHead, NewChatItem, SessionRun, SessionRunType,
};
pub use agent_prompt_queue::{NewQueuedPrompt, QueuedPromptRow, QueuedState};
pub use agent_sessions::{
    AgentSessionArchive, AgentSessionRow, PREVIEW_SOURCE_CHARS, RunExit, RunExitReason, RunMode,
    SessionDetails, SessionOrigin, StoredActivity,
};
pub use automation_owners::{
    AutomationOwnerRow, OwnerHost, SshTargetRow, automation_owner_reason, automation_owner_state,
};
pub use automations::{AutomationRow, destination};
pub use automations_runs::{AutomationRunRow, run_state};
pub use bots::BotRow;
pub use devices::DeviceRow;
pub use error::StoreError;
pub use migrations::{MIGRATIONS, Migration};
pub use orchestration::{
    OrchestrationArtifactRow, OrchestrationBindingRow, OrchestrationChange,
    OrchestrationDispatchRow, OrchestrationGateRow, OrchestrationMessageRow,
    OrchestrationMilestoneRow, OrchestrationOutcome, OrchestrationRequestRow,
    OrchestrationResetScope, OrchestrationRunRow, OrchestrationTaskRow,
};
pub use project_components::{ProjectComponentKind, ProjectComponentOverrideRow};
pub use project_folders::ProjectFolderRow;
pub use projects::{ProjectKind, ProjectRow};
pub use secret_key_check::SecretKeyCheck;
pub use secrets::{SecretLinkRow, SecretMeta, SecretRequestRow, SecretRow};
pub use store::Store;
pub use tasks::{TaskDetails, TaskOrigin, TaskOutcome, TaskRow};
pub use team_memory::TeamMemoryRow;
pub use team_messages::{TeamMessageRow, WorkerDoneStored};
pub use team_projects::TeamProjectRow;
pub use team_room::TeamRoomMessageRow;
pub use team_room_routes::TeamRoomRouteRow;
pub use team_routines::{TeamRoutineRow, TeamRoutineRunRow};
pub use team_swarm::{
    DEFAULT_MAX_CONCURRENT_WORKERS, MAX_CONCURRENT_WORKERS_LIMIT, TeamMissionRow,
    TeamMissionTaskRow, TeamRoomSwarmRouteRow, TeamRoomSwarmSenderRow, TeamSwarmConfigRow,
    TeamSwarmWorkerRow, TeamSystemRoleRow,
};
pub use teams::TeamRow;
pub use terminal_refs::TerminalReferenceRow;
pub use workspace_swarm::{
    WorkspaceSwarmMemberRow, WorkspaceSwarmMessageRow, WorkspaceSwarmMissionRow,
    WorkspaceSwarmSnapshotRow, WorkspaceSwarmTaskRow, WorkspaceSwarmThreadRow,
};
pub use workspaces::{
    TASK_START_REQUEST_PREFIX, TASK_WORKTREE_REQUEST_PREFIX, WorkspaceFlags, WorkspaceKind,
    WorkspaceParentLink, WorkspaceParentOrigin, WorkspaceRow, WorkspaceState,
};

/// A new UUID v7 string; ids sort by creation time.
pub fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}
