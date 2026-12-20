//! Workspace Swarm Mode (`workspace-swarm/1`): persistent swarm missions, members, board messages,
//! multi-lab smart worker routing, internal wakeup delivery, and live `TOPIC_WORKSPACE_SWARM_CHANGED` events.

pub(super) mod commands {
    use serde_json::json;

    use crate::commands::{CommandDescriptor, command};
    use massorca_protocol::methods::workspace_swarm;

    pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
        vec![
            command(
                "swarm.get",
                "Show the active Workspace Swarm mission snapshot",
                workspace_swarm::GET,
                json!({
                    "type": "object",
                    "properties": {
                        "mission_id": { "type": "string" },
                        "session": { "type": "string" },
                        "workspace_id": { "type": "string" }
                    }
                }),
            ),
            command(
                "swarm.init",
                "Initialize or inspect the active Workspace Swarm mission for a coordinator session",
                workspace_swarm::INIT,
                json!({
                    "type": "object",
                    "required": ["coordinator_session_id"],
                    "properties": {
                        "coordinator_session_id": { "type": "string" },
                        "title": { "type": "string" },
                        "goal": { "type": "string" }
                    }
                }),
            ),
            command(
                "swarm.add",
                "Spawn an unlisted ephemeral Swarm worker or read-only verifier with smart quota routing",
                workspace_swarm::ADD,
                json!({
                    "type": "object",
                    "required": ["name", "brief"],
                    "properties": {
                        "mission_id": { "type": "string" },
                        "coordinator_session_id": { "type": "string" },
                        "name": { "type": "string" },
                        "role": { "type": "string" },
                        "brief": { "type": "string" },
                        "kind": { "type": "string" },
                        "model": { "type": "string" },
                        "effort": { "type": "string" },
                        "read_only": { "type": "boolean" },
                        "task_title": { "type": "string" },
                        "thread_id": { "type": "string" },
                        "wave_index": { "type": "integer" }
                    }
                }),
            ),
            command(
                "swarm.post",
                "Post a message or @mention handoff on the persisted Workspace Swarm Board",
                workspace_swarm::POST,
                json!({
                    "type": "object",
                    "required": ["text"],
                    "properties": {
                        "mission_id": { "type": "string" },
                        "coordinator_session_id": { "type": "string" },
                        "sender": { "type": "string" },
                        "text": { "type": "string" }
                    }
                }),
            ),
            command(
                "swarm.read",
                "Read messages from the persisted Workspace Swarm Board",
                workspace_swarm::READ,
                json!({
                    "type": "object",
                    "properties": {
                        "mission_id": { "type": "string" },
                        "coordinator_session_id": { "type": "string" },
                        "since": { "type": "integer" },
                        "limit": { "type": "integer" }
                    }
                }),
            ),
            command(
                "swarm.status",
                "Show the Workspace Swarm mission, members, and recent board messages",
                workspace_swarm::STATUS,
                json!({
                    "type": "object",
                    "properties": {
                        "mission_id": { "type": "string" },
                        "coordinator_session_id": { "type": "string" }
                    }
                }),
            ),
            command(
                "swarm.wait",
                "Wait until a new Swarm Board message arrives (mentions or all)",
                workspace_swarm::READ,
                json!({
                    "type": "object",
                    "properties": {
                        "mission_id": { "type": "string" },
                        "coordinator_session_id": { "type": "string" },
                        "since": { "type": "integer" },
                        "all": { "type": "boolean" }
                    }
                }),
            ),
            command(
                "swarm.model",
                "Switch a Workspace Swarm member's model and optional effort",
                workspace_swarm::MODEL,
                json!({
                    "type": "object",
                    "required": ["member", "model"],
                    "properties": {
                        "mission_id": { "type": "string" },
                        "coordinator_session_id": { "type": "string" },
                        "member": { "type": "string" },
                        "model": { "type": "string" },
                        "effort": { "type": "string" }
                    }
                }),
            ),
            command(
                "swarm.kill",
                "Stop and mark a Workspace Swarm worker or verifier as killed",
                workspace_swarm::KILL,
                json!({
                    "type": "object",
                    "required": ["member"],
                    "properties": {
                        "mission_id": { "type": "string" },
                        "coordinator_session_id": { "type": "string" },
                        "member": { "type": "string" }
                    }
                }),
            ),
            command(
                "swarm.close",
                "Close the active Workspace Swarm mission and put its Monitor to sleep",
                workspace_swarm::CLOSE,
                json!({
                    "type": "object",
                    "properties": {
                        "mission_id": { "type": "string" },
                        "coordinator_session_id": { "type": "string" },
                        "summary": { "type": "string" },
                        "force": { "type": "boolean" }
                    }
                }),
            ),
            command(
                "swarm.thread.create",
                "Create a Workspace Swarm execution thread (wave)",
                workspace_swarm::THREAD_CREATE,
                json!({
                    "type": "object",
                    "required": ["title"],
                    "properties": {
                        "mission_id": { "type": "string" },
                        "coordinator_session_id": { "type": "string" },
                        "title": { "type": "string" },
                        "wave_index": { "type": "integer" },
                        "status": { "type": "string" }
                    }
                }),
            ),
            command(
                "swarm.thread.update",
                "Update a Workspace Swarm execution thread (wave)",
                workspace_swarm::THREAD_UPDATE,
                json!({
                    "type": "object",
                    "required": ["id"],
                    "properties": {
                        "mission_id": { "type": "string" },
                        "coordinator_session_id": { "type": "string" },
                        "id": { "type": "string" },
                        "title": { "type": "string" },
                        "wave_index": { "type": "integer" },
                        "status": { "type": "string" }
                    }
                }),
            ),
            command(
                "swarm.thread.list",
                "List Workspace Swarm execution threads (waves) for a mission",
                workspace_swarm::THREAD_LIST,
                json!({
                    "type": "object",
                    "properties": {
                        "mission_id": { "type": "string" },
                        "coordinator_session_id": { "type": "string" }
                    }
                }),
            ),
            command(
                "swarm.task.create",
                "Create a Workspace Swarm task inside a mission or thread",
                workspace_swarm::TASK_CREATE,
                json!({
                    "type": "object",
                    "required": ["title"],
                    "properties": {
                        "mission_id": { "type": "string" },
                        "coordinator_session_id": { "type": "string" },
                        "thread_id": { "type": "string" },
                        "member_name": { "type": "string" },
                        "title": { "type": "string" },
                        "status": { "type": "string" },
                        "ordinal": { "type": "integer" }
                    }
                }),
            ),
            command(
                "swarm.task.update",
                "Update a Workspace Swarm task",
                workspace_swarm::TASK_UPDATE,
                json!({
                    "type": "object",
                    "required": ["id"],
                    "properties": {
                        "mission_id": { "type": "string" },
                        "coordinator_session_id": { "type": "string" },
                        "id": { "type": "string" },
                        "thread_id": { "type": "string" },
                        "member_name": { "type": "string" },
                        "title": { "type": "string" },
                        "status": { "type": "string" },
                        "ordinal": { "type": "integer" }
                    }
                }),
            ),
            command(
                "swarm.task.list",
                "List Workspace Swarm tasks for a mission",
                workspace_swarm::TASK_LIST,
                json!({
                    "type": "object",
                    "properties": {
                        "mission_id": { "type": "string" },
                        "coordinator_session_id": { "type": "string" },
                        "thread_id": { "type": "string" }
                    }
                }),
            ),
        ]
    }
}

use std::collections::{BTreeSet, HashMap};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Duration;

use massorca_core_agents::Agents;
use massorca_core_store::{
    Store, WorkspaceSwarmMemberRow, WorkspaceSwarmMessageRow, WorkspaceSwarmMissionRow,
    WorkspaceSwarmSnapshotRow, WorkspaceSwarmTaskRow, WorkspaceSwarmThreadRow, new_id, now_ms,
};
use massorca_protocol::methods::agents::{
    ActivityState, AgentDelegateParams, AgentSession, AgentSetOptionsParams, Outcome,
};
use massorca_protocol::methods::events::{
    ChangeEvent, TOPIC_WORKSPACE_SWARM_CHANGED, TOPIC_WORKSPACE_UPDATED,
};
use massorca_protocol::methods::terminals::TerminalState;
use massorca_protocol::methods::usage::UsageState;
use massorca_protocol::methods::workspace_swarm::{
    self, WorkspaceSwarmAddParams, WorkspaceSwarmCloseParams, WorkspaceSwarmGetParams,
    WorkspaceSwarmGetResult, WorkspaceSwarmInitParams, WorkspaceSwarmKillParams,
    WorkspaceSwarmMember, WorkspaceSwarmMemberRole, WorkspaceSwarmMemberState,
    WorkspaceSwarmMessage, WorkspaceSwarmMission, WorkspaceSwarmMissionStatus,
    WorkspaceSwarmModelParams, WorkspaceSwarmPostParams, WorkspaceSwarmReadParams,
    WorkspaceSwarmReadResult, WorkspaceSwarmSnapshot, WorkspaceSwarmStatusParams,
    WorkspaceSwarmTask, WorkspaceSwarmTaskCreateParams, WorkspaceSwarmTaskListParams,
    WorkspaceSwarmTaskListResult, WorkspaceSwarmTaskStatus, WorkspaceSwarmTaskUpdateParams,
    WorkspaceSwarmThread, WorkspaceSwarmThreadCreateParams, WorkspaceSwarmThreadListParams,
    WorkspaceSwarmThreadListResult, WorkspaceSwarmThreadStatus, WorkspaceSwarmThreadUpdateParams,
};
use massorca_protocol::{ErrorBody, capabilities, codes};

use super::agent_routing;
use super::agents::{agents_for, on_agents, require_admin_for_session, secret_grant};
use super::usage;
use super::workspace_commands::{self, WorkspaceCommandKind, workspace_swarm_registry};
use crate::context::{AppState, Registries, RequestCtx};
use crate::error::ServiceError;
use crate::owner::Owner;
use crate::permission::Permission;
use crate::registry::RegistrationHandle;
use crate::store_blocking;

/// Bounded wait when refreshing missing or stale usage telemetry before Swarm routing.
const SWARM_USAGE_REFRESH_TIMEOUT: Duration = Duration::from_millis(1_500);
/// Maximum length of an auto-derived mission title.
const MAX_TITLE_CHARS: usize = 72;

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    let methods = &registries.methods;
    Ok(vec![
        registries
            .capabilities
            .register(capabilities::WORKSPACE_SWARM, Owner::Core)?,
        methods.register(
            Owner::Core,
            workspace_swarm::GET,
            capabilities::WORKSPACE_SWARM,
            Permission::Read,
            get_handler,
        )?,
        methods.register(
            Owner::Core,
            workspace_swarm::INIT,
            capabilities::WORKSPACE_SWARM,
            Permission::Workspace,
            init_handler,
        )?,
        methods.register(
            Owner::Core,
            workspace_swarm::ADD,
            capabilities::WORKSPACE_SWARM,
            Permission::Workspace,
            add_handler,
        )?,
        methods.register(
            Owner::Core,
            workspace_swarm::POST,
            capabilities::WORKSPACE_SWARM,
            Permission::Workspace,
            post_handler,
        )?,
        methods.register(
            Owner::Core,
            workspace_swarm::READ,
            capabilities::WORKSPACE_SWARM,
            Permission::Read,
            read_handler,
        )?,
        methods.register(
            Owner::Core,
            workspace_swarm::STATUS,
            capabilities::WORKSPACE_SWARM,
            Permission::Read,
            status_handler,
        )?,
        methods.register(
            Owner::Core,
            workspace_swarm::MODEL,
            capabilities::WORKSPACE_SWARM,
            Permission::Workspace,
            model_handler,
        )?,
        methods.register(
            Owner::Core,
            workspace_swarm::KILL,
            capabilities::WORKSPACE_SWARM,
            Permission::Workspace,
            kill_handler,
        )?,
        methods.register(
            Owner::Core,
            workspace_swarm::CLOSE,
            capabilities::WORKSPACE_SWARM,
            Permission::Workspace,
            close_handler,
        )?,
        methods.register(
            Owner::Core,
            workspace_swarm::THREAD_CREATE,
            capabilities::WORKSPACE_SWARM,
            Permission::Workspace,
            thread_create_handler,
        )?,
        methods.register(
            Owner::Core,
            workspace_swarm::THREAD_UPDATE,
            capabilities::WORKSPACE_SWARM,
            Permission::Workspace,
            thread_update_handler,
        )?,
        methods.register(
            Owner::Core,
            workspace_swarm::THREAD_LIST,
            capabilities::WORKSPACE_SWARM,
            Permission::Read,
            thread_list_handler,
        )?,
        methods.register(
            Owner::Core,
            workspace_swarm::TASK_CREATE,
            capabilities::WORKSPACE_SWARM,
            Permission::Workspace,
            task_create_handler,
        )?,
        methods.register(
            Owner::Core,
            workspace_swarm::TASK_UPDATE,
            capabilities::WORKSPACE_SWARM,
            Permission::Workspace,
            task_update_handler,
        )?,
        methods.register(
            Owner::Core,
            workspace_swarm::TASK_LIST,
            capabilities::WORKSPACE_SWARM,
            Permission::Read,
            task_list_handler,
        )?,
    ])
}

/// Last coordinator session title observed for each coordinator session id so explicit `swarm init --title`
/// values are preserved until the coordinator session itself is actually renamed.
static LAST_SEEN_COORD_TITLES: LazyLock<Mutex<HashMap<String, Option<String>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Publishes `TOPIC_WORKSPACE_SWARM_CHANGED` keyed by `coordinator_session_id`.
pub(crate) fn publish_swarm_changed(state: &AppState, coordinator_session_id: &str) {
    state.events.publish(ChangeEvent {
        topic: TOPIC_WORKSPACE_SWARM_CHANGED.to_owned(),
        id: coordinator_session_id.to_owned(),
    });
}

/// Auto-initializes a persisted Workspace Swarm mission when `/massorca:swarm` starts, seeding
/// `Coordinator` and `Monitor` (`Awake`) and publishing `TOPIC_WORKSPACE_SWARM_CHANGED`.
pub(crate) fn auto_init_for_session(state: &AppState, session_id: &str, objective: &str) {
    let Ok(session) = state.agents.show(session_id) else {
        return;
    };
    let goal = if objective.trim().is_empty() {
        "Coordinate Workspace Swarm mission".to_owned()
    } else {
        objective.trim().to_owned()
    };
    let title = derive_title(None, &goal);
    match init_mission_rows(&state.store, &session, &title, &goal) {
        Ok((_mission, _created)) => {
            publish_swarm_changed(state, &session.id);
        }
        Err(error) => {
            tracing::warn!(
                session = %session_id,
                code = %error.code,
                "failed to auto-init workspace swarm mission: {}",
                error.message
            );
        }
    }
}

/// Syncs coordinator title and member/task state directly against `store` (shared with tests).
fn sync_member_row_with_store(
    store: &Store,
    member: &WorkspaceSwarmMemberRow,
    mission: &WorkspaceSwarmMissionRow,
    session: &AgentSession,
    now: i64,
) {
    if member.role == "coordinator"
        && let Some(title) = session
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
    {
        let mut seen = LAST_SEEN_COORD_TITLES
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let title_changed = match seen.get(&session.id) {
            Some(prev) => prev.as_deref() != Some(title),
            None => mission.title != title,
        };
        seen.insert(session.id.clone(), Some(title.to_owned()));
        drop(seen);
        if title_changed {
            let derived = truncate_chars(title, MAX_TITLE_CHARS);
            let _ = store.update_workspace_swarm_mission_title(&mission.id, &derived, now);
        }
    }
    let next_state = session_member_state(session, &member.state);
    if next_state != member.state {
        let _ =
            store.update_workspace_swarm_member_state(&mission.id, &member.name, next_state, now);
        if member.role != "coordinator" {
            let task_status = match next_state {
                "working" => Some("running"),
                "done" => Some("done"),
                "killed" => Some("failed"),
                "stopped" => Some(if session_has_failure(session) {
                    "failed"
                } else {
                    "cancelled"
                }),
                _ => None,
            };
            if let Some(task_status) = task_status {
                let _ = store.sync_workspace_swarm_member_task_status(
                    &mission.id,
                    &member.name,
                    task_status,
                    now,
                );
            }
        }
    }
    let missing_model = member.model.is_none() && session.meta.model.is_some();
    let missing_effort = member.effort.is_none() && session.meta.effort.is_some();
    if missing_model || missing_effort {
        let _ = store.update_workspace_swarm_member_options(
            &mission.id,
            &member.name,
            session.meta.model.as_deref().or(member.model.as_deref()),
            session.meta.effort.as_deref().or(member.effort.as_deref()),
            now,
        );
    }
}

/// Updates a Workspace Swarm member's persisted state (and mission title / task status) when its
/// underlying session reports a change.
pub(crate) fn sync_member_from_session(state: &AppState, session: &AgentSession) -> Option<String> {
    let member = state
        .store
        .get_workspace_swarm_member_by_session(&session.id)
        .ok()
        .flatten()?;
    if member.role == "monitor" || member.state == "killed" {
        return None;
    }
    let mission = state
        .store
        .get_workspace_swarm_mission(&member.mission_id)
        .ok()
        .flatten()?;
    if mission.status != "active" {
        return None;
    }
    sync_member_row_with_store(&state.store, &member, &mission, session, now_ms());
    Some(mission.coordinator_session_id)
}

fn session_member_state(session: &AgentSession, current: &str) -> &'static str {
    if current == "killed" {
        return "killed";
    }
    if session.execution.state == TerminalState::Exited {
        return if current == "done" { "done" } else { "stopped" };
    }
    match session.activity.as_ref().map(|a| (a.state, a.outcome)) {
        Some((ActivityState::Working, _)) => "working",
        Some((
            ActivityState::Done,
            Some(Outcome::Failure | Outcome::Cancelled | Outcome::Interrupted),
        )) => {
            if current == "done" {
                "done"
            } else {
                "stopped"
            }
        }
        Some((ActivityState::Done, _)) => "done",
        Some((ActivityState::Waiting | ActivityState::Idle, _)) => {
            if current == "done" {
                "done"
            } else {
                "waiting"
            }
        }
        None | Some((ActivityState::Unknown, _)) => match current {
            "working" => "working",
            "done" => "done",
            "stopped" => "stopped",
            _ => "waiting",
        },
    }
}

fn session_has_failure(session: &AgentSession) -> bool {
    matches!(
        session.activity.as_ref().and_then(|a| a.outcome),
        Some(Outcome::Failure)
    ) || session
        .execution
        .exit
        .as_ref()
        .and_then(|exit| exit.code)
        .is_some_and(|code| code != 0)
}

fn session_activity_done_ok(session: &AgentSession) -> bool {
    matches!(
        session.activity.as_ref(),
        Some(activity)
            if activity.state == ActivityState::Done
                && !matches!(
                    activity.outcome,
                    Some(Outcome::Failure | Outcome::Cancelled | Outcome::Interrupted)
                )
    ) && !session_has_failure(session)
}

fn is_synthetic_stop_notice(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    lower.ends_with("ended: stopped.") || lower.contains("stopped and removed from active swarm")
}

fn board_shows_member_done(
    member_name: &str,
    member_role: &str,
    messages: &[WorkspaceSwarmMessageRow],
    allow_plain_report: bool,
) -> bool {
    let is_verifier = member_role.eq_ignore_ascii_case("verifier");
    let mut explicitly_done = false;
    let mut posted_report = false;
    for msg in messages {
        if msg.sender.eq_ignore_ascii_case(member_name) {
            match msg.signal.as_deref() {
                Some("done") | Some("ready-for-review") => {
                    explicitly_done = true;
                    posted_report = true;
                }
                Some("changes-requested") if is_verifier => {
                    explicitly_done = true;
                    posted_report = true;
                }
                Some("blocked") if is_synthetic_stop_notice(&msg.text) => {}
                Some("blocked") => {
                    explicitly_done = false;
                    posted_report = false;
                }
                _ if !msg.text.trim().is_empty() && !is_synthetic_stop_notice(&msg.text) => {
                    posted_report = true;
                }
                _ => {}
            }
        } else if msg.signal.as_deref() == Some("changes-requested") {
            let mentions =
                serde_json::from_str::<Vec<String>>(&msg.mentions_json).unwrap_or_default();
            if mentions
                .iter()
                .any(|m| m.eq_ignore_ascii_case(member_name) || m.eq_ignore_ascii_case("all"))
            {
                explicitly_done = false;
                posted_report = false;
            }
        }
    }
    explicitly_done || (allow_plain_report && posted_report)
}

fn board_shows_member_blocked(
    member_name: &str,
    member_role: &str,
    messages: &[WorkspaceSwarmMessageRow],
) -> bool {
    let is_verifier = member_role.eq_ignore_ascii_case("verifier");
    let mut blocked = false;
    for msg in messages {
        if msg.sender.eq_ignore_ascii_case(member_name) {
            match msg.signal.as_deref() {
                Some("blocked") if !is_synthetic_stop_notice(&msg.text) => blocked = true,
                Some("done") | Some("ready-for-review") => blocked = false,
                Some("changes-requested") if is_verifier => blocked = false,
                _ => {}
            }
        }
    }
    blocked
}

fn member_completed_before_kill(
    member: &WorkspaceSwarmMemberRow,
    messages: &[WorkspaceSwarmMessageRow],
    session: Option<&AgentSession>,
) -> bool {
    let failed = session.is_some_and(session_has_failure);
    let blocked = board_shows_member_blocked(&member.name, &member.role, messages);
    member.state == "done"
        || (!failed
            && !blocked
            && board_shows_member_done(&member.name, &member.role, messages, true))
        || (!blocked && session.is_some_and(session_activity_done_ok))
}

fn finalize_member_state_on_close(
    member: &WorkspaceSwarmMemberRow,
    messages: &[WorkspaceSwarmMessageRow],
    session: Option<&AgentSession>,
) -> &'static str {
    if member.role == "monitor" {
        return "sleeping";
    }
    if member.role == "coordinator" {
        return "done";
    }
    if member.state == "done" {
        return "done";
    }
    let failed = session.is_some_and(session_has_failure);
    let blocked = board_shows_member_blocked(&member.name, &member.role, messages);
    if !failed
        && !blocked
        && (board_shows_member_done(&member.name, &member.role, messages, true)
            || session.is_some_and(session_activity_done_ok))
    {
        return "done";
    }
    if failed || blocked || member.state == "killed" {
        "killed"
    } else {
        "stopped"
    }
}

fn normalize_optional_selector(raw: Option<String>) -> Option<String> {
    raw.map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case("auto"))
}

fn strip_swarm_brief_boilerplate(brief: &str) -> String {
    let mut kept = Vec::new();
    let mut in_heredoc = false;
    for raw_line in brief.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.ends_with("@'") || trimmed.ends_with("@\"") {
            in_heredoc = true;
            continue;
        }
        if in_heredoc {
            if trimmed == "'@" || trimmed == "\"@" {
                in_heredoc = false;
            }
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("massorca swarm")
            || lower.contains("massorca agent")
            || lower.starts_with("reglas:")
            || lower.starts_with("rules:")
            || lower.starts_with("reporta en el swarm board")
            || lower.starts_with("report progress")
            || lower.starts_with("propiedad estricta")
            || lower.starts_with("strict ownership")
            || lower.contains("@coordinator")
            || lower.contains("@verifier")
            || lower.contains("[done]")
            || lower.contains("[ready-for-review]")
            || lower.contains("[blocked]")
            || lower.starts_with("no edites ")
            || lower.starts_with("do not edit ")
            || lower.starts_with("solo lectura")
            || lower.starts_with("read-only:")
        {
            continue;
        }
        kept.push(trimmed);
    }
    if kept.is_empty() {
        brief.lines().map(str::trim).collect::<Vec<_>>().join(" ")
    } else {
        kept.join(" ")
    }
}

/// Classifies a Workspace Swarm worker assignment into a [`TaskProfile`] based on its semantic
/// brief, task title, role, and read-only mode — without escalating clean multi-line exploration
/// briefs to `Heavy` (`opus`/`high`) merely because they contain formatted rules.
pub(super) fn assess_swarm_task_profile(
    brief: &str,
    task_title: Option<&str>,
    role: &str,
    read_only: bool,
) -> agent_routing::TaskProfile {
    use agent_routing::{TaskLevel, TaskProfile};

    let cleaned = strip_swarm_brief_boilerplate(brief);
    let cleaned_len = cleaned.len();
    let cleaned_lines = cleaned.lines().filter(|l| !l.trim().is_empty()).count();
    let combined = match task_title.map(str::trim).filter(|t| !t.is_empty()) {
        Some(title) => format!("{title} {cleaned}"),
        None => cleaned,
    };
    let lower = combined.to_ascii_lowercase();
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
        .filter(|t| !t.is_empty())
        .collect();
    let has_any = |needles: &[&str]| tokens.iter().any(|t| needles.contains(t));
    let contains_any = |phrases: &[&str]| phrases.iter().any(|p| lower.contains(p));

    let heavy_tokens = [
        "architecture",
        "arquitectura",
        "redesign",
        "rediseñar",
        "redisenar",
        "deadlock",
        "concurrency",
        "concurrencia",
        "mutex",
        "security",
        "seguridad",
        "vulnerability",
        "vulnerabilidad",
        "oauth",
        "encrypt",
        "encryption",
        "migration",
        "migracion",
        "migración",
        "schema",
        "protocol",
        "protocolo",
        "distributed",
        "distribuido",
        "systemic",
        "corruption",
        "corrupt",
    ];
    let heavy_phrases = [
        "race condition",
        "state machine",
        "root cause",
        "root-cause",
        "causa raiz",
        "causa raíz",
        "memory leak",
        "async ordering",
        "cross-crate",
        "multi-crate",
        "deep architecture",
        "complex debugging",
    ];
    let write_heavy_tokens = [
        "refactor",
        "refactorizar",
        "rewrite",
        "reescribir",
        "integrar",
        "integracion",
        "integración",
        "integration",
        "backend",
        "database",
        "prisma",
        "webhook",
        "biometria",
        "biometría",
        "kyc",
        "sdk",
    ];
    let write_heavy_phrases = [
        "implementa completamente",
        "implement completely",
        "implementa todo",
        "implement full",
        "full implementation",
        "implementación completa",
        "implementacion completa",
        "código funcional y tests",
        "codigo funcional y tests",
        "functional code and tests",
        "worktree independiente",
        "independent worktree",
        "end-to-end",
        "ficha de agente",
    ];
    let impl_action_tokens = [
        "implement",
        "implementa",
        "implementar",
        "build",
        "construye",
        "construir",
        "desarrolla",
        "desarrollar",
    ];
    let substantial_deliverable_tokens = [
        "test",
        "tests",
        "pruebas",
        "suite",
        "worktree",
        "endpoint",
        "endpoints",
        "service",
        "servicio",
        "servicios",
        "module",
        "modulo",
        "módulo",
        "api",
        "ui",
        "frontend",
    ];
    let is_orchestrator = {
        let trimmed = role.trim();
        trimmed.eq_ignore_ascii_case("coordinator")
            || trimmed.eq_ignore_ascii_case("orchestrator")
            || trimmed.eq_ignore_ascii_case("lead")
            || trimmed.eq_ignore_ascii_case("planner")
            || trimmed.eq_ignore_ascii_case("architect")
    } || has_any(&[
        "orchestrate",
        "orchestrator",
        "orquestador",
        "orquestar",
        "coordinator",
        "coordinador",
    ]) || contains_any(&["swarm coordinator", "coordinador del swarm"]);

    let is_substantial_write = !read_only
        && !role.eq_ignore_ascii_case("verifier")
        && has_any(&impl_action_tokens)
        && (has_any(&substantial_deliverable_tokens) || cleaned_len >= 280 || cleaned_lines >= 4);

    let is_heavy = is_orchestrator
        || has_any(&heavy_tokens)
        || contains_any(&heavy_phrases)
        || (!read_only && (has_any(&write_heavy_tokens) || contains_any(&write_heavy_phrases)))
        || is_substantial_write;

    if is_heavy {
        return TaskProfile {
            complexity: TaskLevel::High,
            error_impact: TaskLevel::Medium,
            verifiability: TaskLevel::High,
            ambiguity: TaskLevel::Low,
        };
    }

    let is_verifier = role.eq_ignore_ascii_case("verifier");
    if is_verifier {
        return TaskProfile {
            complexity: TaskLevel::Medium,
            error_impact: TaskLevel::Medium,
            verifiability: TaskLevel::High,
            ambiguity: TaskLevel::Low,
        };
    }

    let simple_explore_tokens = [
        "read",
        "lee",
        "leer",
        "inspect",
        "inspecciona",
        "inspeccionar",
        "explore",
        "explora",
        "explorar",
        "list",
        "lista",
        "listar",
        "summarize",
        "summary",
        "resume",
        "resumen",
        "resumir",
        "describe",
        "describir",
        "analyze",
        "analiza",
        "analizar",
        "extract",
        "extrae",
        "extraer",
        "count",
        "cuenta",
        "inventory",
        "inventario",
        "explain",
        "explica",
        "explicar",
        "search",
        "busca",
        "buscar",
        "docs",
        "readme",
        "typo",
        "typos",
        "comment",
        "comments",
        "status",
    ];
    let code_edit_tokens = [
        "implement",
        "implementa",
        "implementar",
        "fix",
        "corrige",
        "corregir",
        "bug",
        "bugfix",
        "feature",
        "add",
        "build",
        "create",
        "edit",
        "write",
        "patch",
        "endpoint",
        "handler",
        "component",
        "test",
        "tests",
        "regression",
    ];

    if read_only || (has_any(&simple_explore_tokens) && !has_any(&code_edit_tokens)) {
        return TaskProfile {
            complexity: TaskLevel::Low,
            error_impact: TaskLevel::Low,
            verifiability: TaskLevel::High,
            ambiguity: TaskLevel::Low,
        };
    }

    TaskProfile {
        complexity: TaskLevel::Medium,
        error_impact: TaskLevel::Medium,
        verifiability: TaskLevel::High,
        ambiguity: TaskLevel::Low,
    }
}

fn select_swarm_model_and_effort(
    agents: &Agents,
    kind: &str,
    account: Option<&str>,
    profile: agent_routing::TaskProfile,
    explicit_model: Option<&str>,
    explicit_effort: Option<&str>,
) -> (Option<String>, Option<String>) {
    if explicit_model.is_some() && explicit_effort.is_some() {
        return (
            explicit_model.map(str::to_owned),
            explicit_effort.map(str::to_owned),
        );
    }
    match agents.declared_kind(kind) {
        Ok(decl) => agent_routing::select_model_and_effort_for_agents(
            agents,
            &decl,
            account,
            profile,
            explicit_model,
            explicit_effort,
        ),
        Err(_) => (
            explicit_model.map(str::to_owned),
            explicit_effort.map(str::to_owned),
        ),
    }
}

async fn get_handler(
    ctx: RequestCtx,
    params: WorkspaceSwarmGetParams,
) -> Result<WorkspaceSwarmGetResult, ErrorBody> {
    let agents = agents_for(&ctx);
    let run_session = ctx.principal.run().map(|run| run.session.clone());
    let snapshot = run_store(&ctx.state, move |store| {
        let Some(mission) = resolve_mission_optional(
            store,
            &agents,
            params.mission_id.as_deref(),
            params.session.as_deref(),
            params.workspace_id.as_deref(),
            run_session.as_deref(),
        )?
        else {
            return Ok(None);
        };
        load_snapshot_for_mission(store, &agents, &mission).map(Some)
    })
    .await?;
    Ok(WorkspaceSwarmGetResult { swarm: snapshot })
}

async fn init_handler(
    ctx: RequestCtx,
    params: WorkspaceSwarmInitParams,
) -> Result<WorkspaceSwarmMission, ErrorBody> {
    let coord_selector = params.coordinator_session_id.trim().to_owned();
    if coord_selector.is_empty() {
        return Err(invalid("coordinator_session_id is required"));
    }
    require_admin_for_session(&ctx, coord_selector.clone()).await?;
    let coord = on_agents(&ctx, move |agents| agents.show(&coord_selector)).await?;
    let goal = if params.goal.trim().is_empty() {
        "Coordinate Workspace Swarm mission".to_owned()
    } else {
        params.goal.trim().to_owned()
    };
    let title = derive_title(Some(&params.title), &goal);
    let coord_id = coord.id.clone();
    if !params.title.trim().is_empty() {
        LAST_SEEN_COORD_TITLES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(coord.id.clone(), coord.title.clone());
    }
    let (mission, _created) = run_store(&ctx.state, move |store| {
        init_mission_rows(store, &coord, &title, &goal)
    })
    .await?;

    workspace_commands::register_monitored_command(
        &ctx.state,
        &coord_id,
        WorkspaceCommandKind::Swarm,
        &mission.goal,
    );
    publish_swarm_changed(&ctx.state, &coord_id);
    Ok(mission)
}

async fn add_handler(
    ctx: RequestCtx,
    params: WorkspaceSwarmAddParams,
) -> Result<WorkspaceSwarmMember, ErrorBody> {
    let member_name = normalize_member_name(&params.name)?;
    let brief = params.brief.trim().to_owned();
    if brief.is_empty() {
        return Err(invalid("worker brief must not be empty"));
    }
    let role_str = match params.role {
        WorkspaceSwarmMemberRole::Verifier => "verifier",
        WorkspaceSwarmMemberRole::Worker => "worker",
        WorkspaceSwarmMemberRole::Coordinator | WorkspaceSwarmMemberRole::Monitor => {
            return Err(invalid(
                "coordinator and monitor are fixed system roles and cannot be added manually",
            ));
        }
        WorkspaceSwarmMemberRole::Unknown => {
            return Err(invalid("role must be worker or verifier"));
        }
    };
    let read_only = params.read_only || params.role == WorkspaceSwarmMemberRole::Verifier;

    let agents = agents_for(&ctx);
    let run_session = ctx.principal.run().map(|run| run.session.clone());
    let mission = run_store(&ctx.state, {
        let agents = agents.clone();
        let mission_id = params.mission_id.clone();
        let coord = params.coordinator_session_id.clone();
        let member_name = member_name.clone();
        let run_session = run_session.clone();
        move |store| {
            let mission = resolve_mission_required(
                store,
                &agents,
                mission_id.as_deref(),
                coord.as_deref(),
                run_session.as_deref(),
            )?;
            if mission.status != "active" {
                return Err(ErrorBody::new(
                    codes::REQUEST_INVALID_PARAMS,
                    format!(
                        "swarm mission {} is {} and cannot add workers",
                        mission.id, mission.status
                    ),
                ));
            }
            if store
                .get_workspace_swarm_member(&mission.id, &member_name)
                .map_err(store_error)?
                .is_some()
            {
                return Err(ErrorBody::new(
                    codes::REQUEST_INVALID_PARAMS,
                    format!(
                        "swarm member `{member_name}` already exists in mission {}",
                        mission.id
                    ),
                ));
            }
            Ok(mission)
        }
    })
    .await?;

    require_admin_for_session(&ctx, mission.coordinator_session_id.clone()).await?;
    let grant = secret_grant(&ctx);

    let now = now_ms();
    let mut snapshots = ctx.state.usage.cached_snapshots(now);
    if params.kind.is_none() && usage_needs_refresh(&snapshots) {
        usage::refresh_missing_or_stale(&ctx.state, SWARM_USAGE_REFRESH_TIMEOUT).await;
        snapshots = ctx.state.usage.cached_snapshots(now_ms());
    }

    let worker_prompt = format_worker_prompt(&member_name, role_str, &mission.id, &brief);
    let task_title = params
        .task_title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .or_else(|| Some(first_line_title(&brief)));
    let session_title = Some(format!(
        "{member_name}: {}",
        task_title.as_deref().unwrap_or(&brief)
    ));

    let token = params.token.clone();
    let explicit_kind = normalize_optional_selector(params.kind.clone());
    let explicit_model = normalize_optional_selector(params.model.clone());
    let explicit_effort = normalize_optional_selector(params.effort.clone());
    let coord_id = mission.coordinator_session_id.clone();
    let mission_id = mission.id.clone();
    let routing_brief = brief.clone();
    let swarm_profile =
        assess_swarm_task_profile(&routing_brief, task_title.as_deref(), role_str, read_only);
    let routing_summary = strip_swarm_brief_boilerplate(&routing_brief);

    let (delegated, chosen_kind, chosen_model, chosen_effort) = tokio::task::spawn_blocking({
        let store = ctx.state.store.clone();
        let agents = agents.clone();
        move || -> Result<_, ErrorBody> {
            let base_params = AgentDelegateParams {
                parent: coord_id.clone(),
                prompt: worker_prompt,
                kind: explicit_kind.clone(),
                name: None,
                title: session_title,
                read_only,
                same_workspace: false,
                token,
                request_id: None,
                permission_mode: None,
                model: explicit_model.clone(),
                effort: explicit_effort.clone(),
                fast: None,
                auto: explicit_kind.is_none(),
                unlisted: true,
            };

            if let Some(kind) = explicit_kind.as_deref() {
                let mut params = base_params;
                if params.model.is_none() || params.effort.is_none() {
                    let (model, effort) = select_swarm_model_and_effort(
                        &agents,
                        kind,
                        None,
                        swarm_profile,
                        params.model.as_deref(),
                        params.effort.as_deref(),
                    );
                    if params.model.is_none() {
                        params.model = model;
                    }
                    if params.effort.is_none() {
                        params.effort = effort;
                    }
                }
                let fallback_model = params.model.clone();
                let fallback_effort = params.effort.clone();
                let delegated = agents.delegate(params, grant).map_err(ErrorBody::from)?;
                let kind_out = delegated.session.kind.clone();
                let model_out = delegated.session.meta.model.clone().or(fallback_model);
                let effort_out = delegated.session.meta.effort.clone().or(fallback_effort);
                return Ok((delegated, kind_out, model_out, effort_out));
            }

            let mut excluded: Vec<String> = Vec::new();
            let mut last_error: Option<ErrorBody> = None;
            for _ in 0..4 {
                let excluded_refs: Vec<&str> = excluded.iter().map(String::as_str).collect();
                let selection = agent_routing::route_agent_delegate_smart_with_profile(
                    &agents,
                    &store,
                    &base_params,
                    &routing_summary,
                    &snapshots,
                    now_ms(),
                    Some(role_str),
                    &excluded_refs,
                    Some(swarm_profile),
                )?;
                let mut attempt = base_params.clone();
                let picked_kind = selection.decision.chosen_kind.clone();
                attempt.kind = Some(picked_kind.clone());
                let (smart_model, smart_effort) = select_swarm_model_and_effort(
                    &agents,
                    &picked_kind,
                    None,
                    swarm_profile,
                    attempt.model.as_deref(),
                    attempt.effort.as_deref(),
                );
                if attempt.model.is_none() {
                    attempt.model = smart_model.or_else(|| selection.model.clone());
                }
                if attempt.effort.is_none() {
                    attempt.effort = smart_effort.or_else(|| selection.effort.clone());
                }
                let fallback_model = attempt.model.clone();
                let fallback_effort = attempt.effort.clone();
                match agents.delegate(attempt, grant) {
                    Ok(mut delegated) => {
                        let note = agent_routing::decision_note(&selection.decision);
                        agents.record_run_note(&delegated.session.id, &note);
                        delegated.session.notes.push(note);
                        let kind_out = delegated.session.kind.clone();
                        let model_out = delegated.session.meta.model.clone().or(fallback_model);
                        let effort_out = delegated.session.meta.effort.clone().or(fallback_effort);
                        return Ok((delegated, kind_out, model_out, effort_out));
                    }
                    Err(err) => {
                        let err_body = ErrorBody::from(err);
                        if should_failover_kind(&err_body) {
                            excluded.push(picked_kind);
                            last_error = Some(err_body);
                            continue;
                        }
                        return Err(err_body);
                    }
                }
            }
            Err(last_error.unwrap_or_else(|| {
                ErrorBody::new(
                    codes::AGENT_NO_ELIGIBLE_AGENT,
                    "no eligible agent kind succeeded for swarm worker spawn",
                )
            }))
        }
    })
    .await
    .map_err(|error| {
        ErrorBody::new(codes::INTERNAL, format!("the agents task failed: {error}"))
    })??;

    let now = now_ms();
    let task_title_for_row = task_title.clone();
    let member_row = WorkspaceSwarmMemberRow {
        id: new_id(),
        mission_id: mission_id.clone(),
        name: member_name.clone(),
        role: role_str.to_owned(),
        session_id: Some(delegated.session.id.clone()),
        kind: Some(chosen_kind),
        model: chosen_model,
        effort: chosen_effort,
        task_title,
        state: "working".to_owned(),
        created_at_ms: now,
        updated_at_ms: now,
    };

    let board_text = format!("@{member_name} {brief}");
    let mentions_json =
        serde_json::to_string(&vec![member_name.clone()]).unwrap_or_else(|_| "[]".to_owned());
    let requested_thread_id = params
        .thread_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let requested_wave_index = params.wave_index;
    let stored_member = run_store(&ctx.state, {
        let member_row = member_row.clone();
        let mission_id = mission_id.clone();
        let member_name = member_name.clone();
        move |store| {
            let thread_id = if let Some(tid) = requested_thread_id {
                let thread = store
                    .get_workspace_swarm_thread(&mission_id, &tid)
                    .map_err(store_error)?
                    .ok_or_else(|| {
                        ErrorBody::new(
                            codes::REQUEST_INVALID_PARAMS,
                            format!("unknown swarm thread `{tid}` in mission {mission_id}"),
                        )
                    })?;
                if thread.status == "pending" {
                    let _ = store.update_workspace_swarm_thread(
                        &mission_id,
                        &thread.id,
                        None,
                        None,
                        Some("running"),
                        now,
                    );
                }
                thread.id
            } else {
                let wave_index = requested_wave_index.unwrap_or(0);
                match store
                    .get_workspace_swarm_thread_by_wave(&mission_id, wave_index)
                    .map_err(store_error)?
                {
                    Some(existing) => {
                        if existing.status == "pending" {
                            let _ = store.update_workspace_swarm_thread(
                                &mission_id,
                                &existing.id,
                                None,
                                None,
                                Some("running"),
                                now,
                            );
                        }
                        existing.id
                    }
                    None => {
                        let new_thread = WorkspaceSwarmThreadRow {
                            id: new_id(),
                            mission_id: mission_id.clone(),
                            title: format!("Wave {}", wave_index + 1),
                            wave_index,
                            status: "running".to_owned(),
                            created_at_ms: now,
                            updated_at_ms: now,
                        };
                        store
                            .insert_workspace_swarm_thread(&new_thread)
                            .map_err(store_error)?;
                        new_thread.id
                    }
                }
            };

            store
                .insert_workspace_swarm_member(&member_row)
                .map_err(store_error)?;
            let promoted_existing = store
                .sync_workspace_swarm_member_task_status(&mission_id, &member_name, "running", now)
                .map_err(store_error)?;
            if !promoted_existing {
                let existing_tasks = store
                    .list_workspace_swarm_tasks(&mission_id)
                    .map_err(store_error)?;
                let ordinal = i64::try_from(existing_tasks.len()).unwrap_or(i64::MAX);
                let task_row = WorkspaceSwarmTaskRow {
                    id: new_id(),
                    mission_id: mission_id.clone(),
                    thread_id: Some(thread_id),
                    member_name: Some(member_name.clone()),
                    title: task_title_for_row.unwrap_or_else(|| member_name.clone()),
                    status: "running".to_owned(),
                    ordinal,
                    created_at_ms: now,
                    updated_at_ms: now,
                };
                store
                    .insert_workspace_swarm_task(&task_row)
                    .map_err(store_error)?;
            }
            store
                .insert_workspace_swarm_message(
                    &mission_id,
                    "coordinator",
                    &board_text,
                    None,
                    &mentions_json,
                    now,
                )
                .map_err(store_error)?;
            Ok(member_row)
        }
    })
    .await?;

    workspace_swarm_registry().register(
        &mission.coordinator_session_id,
        WorkspaceCommandKind::Swarm,
        mission.created_at_ms,
    );
    ctx.state.swarm_wakeup.notify_one();
    publish_swarm_changed(&ctx.state, &mission.coordinator_session_id);
    Ok(member_to_wire(stored_member))
}

async fn post_handler(
    ctx: RequestCtx,
    params: WorkspaceSwarmPostParams,
) -> Result<WorkspaceSwarmMessage, ErrorBody> {
    let text = params.text.trim().to_owned();
    if text.is_empty() {
        return Err(invalid("message text must not be empty"));
    }

    let agents = agents_for(&ctx);
    let run_session = ctx.principal.run().map(|run| run.session.clone());
    let caller_sender = params.sender.trim().to_owned();

    let (mission, posted, wake_targets) = run_store(&ctx.state, move |store| {
        let mission = resolve_mission_required(
            store,
            &agents,
            params.mission_id.as_deref(),
            params.coordinator_session_id.as_deref(),
            run_session.as_deref(),
        )?;
        let members = store
            .list_workspace_swarm_members(&mission.id)
            .map_err(store_error)?;
        let caller_session = run_session.clone().or_else(|| {
            params
                .coordinator_session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|sel| {
                    agents
                        .show(sel)
                        .map(|s| s.id)
                        .unwrap_or_else(|_| sel.to_owned())
                })
        });
        let sender = resolve_sender_name(&caller_sender, caller_session.as_deref(), &members);
        let mentions = parse_mentions(&text, &members);
        let signal = extract_signal(&text);
        let mentions_json = serde_json::to_string(&mentions).unwrap_or_else(|_| "[]".to_owned());
        let now = now_ms();
        let posted = store
            .insert_workspace_swarm_message(
                &mission.id,
                &sender,
                &text,
                signal.as_deref(),
                &mentions_json,
                now,
            )
            .map_err(store_error)?;

        let targets = apply_post_board_effects(
            store,
            &mission,
            &members,
            &sender,
            &text,
            signal.as_deref(),
            &mentions,
            now,
        );
        Ok((mission, posted, targets))
    })
    .await?;

    if mission.status == "active" && !wake_targets.is_empty() {
        let agents = ctx.state.agents.clone();
        let seq = posted.seq;
        let sender = posted.sender.clone();
        let body = posted.text.clone();
        let _ = tokio::task::spawn_blocking(move || {
            for target in wake_targets {
                let Some(session_id) = target.session_id else {
                    continue;
                };
                let wakeup = format!(
                    "[Swarm Board #{seq}] @{sender} posted: {body}\nReply via `massorca swarm post \"@{sender} ...\"`."
                );
                let req_id = format!("workspace-swarm-post:{seq}:{}", target.name);
                if let Err(error) = agents.queue_internal_prompt(&session_id, &wakeup, Some(&req_id))
                {
                    tracing::debug!(
                        session = %session_id,
                        member = %target.name,
                        code = %error.code,
                        "workspace swarm wakeup skipped: {}",
                        error.message
                    );
                }
            }
        })
        .await;
    }

    publish_swarm_changed(&ctx.state, &mission.coordinator_session_id);
    Ok(message_to_wire(posted))
}

async fn read_handler(
    ctx: RequestCtx,
    params: WorkspaceSwarmReadParams,
) -> Result<WorkspaceSwarmReadResult, ErrorBody> {
    let agents = agents_for(&ctx);
    let run_session = ctx.principal.run().map(|run| run.session.clone());
    run_store(&ctx.state, move |store| {
        let mission = resolve_mission_required(
            store,
            &agents,
            params.mission_id.as_deref(),
            params.coordinator_session_id.as_deref(),
            run_session.as_deref(),
        )?;
        let messages = store
            .list_workspace_swarm_messages(&mission.id, params.since, params.limit)
            .map_err(store_error)?;
        let head_seq = store
            .workspace_swarm_head_seq(&mission.id)
            .map_err(store_error)?;
        Ok(WorkspaceSwarmReadResult {
            mission_id: mission.id,
            head_seq,
            messages: messages.into_iter().map(message_to_wire).collect(),
        })
    })
    .await
}

async fn status_handler(
    ctx: RequestCtx,
    params: WorkspaceSwarmStatusParams,
) -> Result<WorkspaceSwarmSnapshot, ErrorBody> {
    let agents = agents_for(&ctx);
    let run_session = ctx.principal.run().map(|run| run.session.clone());
    run_store(&ctx.state, move |store| {
        let mission = resolve_mission_required(
            store,
            &agents,
            params.mission_id.as_deref(),
            params.coordinator_session_id.as_deref(),
            run_session.as_deref(),
        )?;
        load_snapshot_for_mission(store, &agents, &mission)
    })
    .await
}

async fn model_handler(
    ctx: RequestCtx,
    params: WorkspaceSwarmModelParams,
) -> Result<WorkspaceSwarmMember, ErrorBody> {
    let member_name = params.member.trim().to_owned();
    let model = params.model.trim().to_owned();
    if member_name.is_empty() || model.is_empty() {
        return Err(invalid("member and model are required"));
    }
    let agents = agents_for(&ctx);
    let run_session = ctx.principal.run().map(|run| run.session.clone());
    let (mission, target) = run_store(&ctx.state, {
        let agents = agents.clone();
        let mission_id = params.mission_id.clone();
        let coord = params.coordinator_session_id.clone();
        let member_name = member_name.clone();
        move |store| {
            let mission = resolve_mission_required(
                store,
                &agents,
                mission_id.as_deref(),
                coord.as_deref(),
                run_session.as_deref(),
            )?;
            let member = store
                .get_workspace_swarm_member(&mission.id, &member_name)
                .map_err(store_error)?
                .ok_or_else(|| {
                    ErrorBody::new(
                        codes::REQUEST_INVALID_PARAMS,
                        format!("unknown swarm member `{member_name}`"),
                    )
                })?;
            if member.role == "monitor" || member.state == "killed" {
                return Err(ErrorBody::new(
                    codes::REQUEST_INVALID_PARAMS,
                    format!(
                        "cannot switch model on {} member `{}`",
                        member.state, member.name
                    ),
                ));
            }
            Ok((mission, member))
        }
    })
    .await?;

    require_admin_for_session(&ctx, mission.coordinator_session_id.clone()).await?;
    if let Some(session_id) = target.session_id.clone() {
        let model_clone = model.clone();
        let effort_clone = params.effort.clone();
        on_agents(&ctx, move |agents| {
            agents.set_options(&AgentSetOptionsParams {
                session: session_id,
                model: Some(model_clone),
                effort: effort_clone,
                fast: None,
            })?;
            Ok(())
        })
        .await?;
    }

    let now = now_ms();
    let updated = run_store(&ctx.state, {
        let mission_id = mission.id.clone();
        let name = target.name.clone();
        let model = model.clone();
        let effort = params.effort.clone();
        move |store| {
            store
                .update_workspace_swarm_member_options(
                    &mission_id,
                    &name,
                    Some(&model),
                    effort.as_deref(),
                    now,
                )
                .map_err(store_error)?;
            let notice = format!("@{name} switched model to {model}.");
            let mentions_json =
                serde_json::to_string(&vec![name.clone()]).unwrap_or_else(|_| "[]".to_owned());
            let _ = store.insert_workspace_swarm_message(
                &mission_id,
                "coordinator",
                &notice,
                None,
                &mentions_json,
                now,
            );
            store
                .get_workspace_swarm_member(&mission_id, &name)
                .map_err(store_error)?
                .ok_or_else(|| ErrorBody::new(codes::INTERNAL, "updated member missing"))
        }
    })
    .await?;

    publish_swarm_changed(&ctx.state, &mission.coordinator_session_id);
    Ok(member_to_wire(updated))
}

async fn kill_handler(
    ctx: RequestCtx,
    params: WorkspaceSwarmKillParams,
) -> Result<WorkspaceSwarmMember, ErrorBody> {
    let member_name = params.member.trim().to_owned();
    if member_name.is_empty() {
        return Err(invalid("member is required"));
    }
    let agents = agents_for(&ctx);
    let run_session = ctx.principal.run().map(|run| run.session.clone());
    let (mission, target, board_messages) = run_store(&ctx.state, {
        let agents = agents.clone();
        let mission_id = params.mission_id.clone();
        let coord = params.coordinator_session_id.clone();
        let member_name = member_name.clone();
        move |store| {
            let mission = resolve_mission_required(
                store,
                &agents,
                mission_id.as_deref(),
                coord.as_deref(),
                run_session.as_deref(),
            )?;
            let member = store
                .get_workspace_swarm_member(&mission.id, &member_name)
                .map_err(store_error)?
                .ok_or_else(|| {
                    ErrorBody::new(
                        codes::REQUEST_INVALID_PARAMS,
                        format!("unknown swarm member `{member_name}`"),
                    )
                })?;
            if matches!(member.role.as_str(), "coordinator" | "monitor") {
                return Err(ErrorBody::new(
                    codes::REQUEST_INVALID_PARAMS,
                    format!("system role `{}` cannot be killed", member.name),
                ));
            }
            let messages = store
                .list_workspace_swarm_messages(&mission.id, None, None)
                .map_err(store_error)?;
            Ok((mission, member, messages))
        }
    })
    .await?;

    require_admin_for_session(&ctx, mission.coordinator_session_id.clone()).await?;
    let target_session = if let Some(session_id) = target.session_id.clone() {
        on_agents(&ctx, move |agents| Ok(agents.show(&session_id).ok()))
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    let already_done =
        member_completed_before_kill(&target, &board_messages, target_session.as_ref());
    let failed = target_session.as_ref().is_some_and(session_has_failure);
    let blocked = board_shows_member_blocked(&target.name, &target.role, &board_messages);
    let next_state = if already_done {
        "done"
    } else if failed || blocked {
        "killed"
    } else {
        "stopped"
    };

    // Persist the settled member state BEFORE stopping the child session so the session exit hook
    // never races to overwrite a completed/stopped worker or append a bogus `[blocked]` message.
    let now = now_ms();
    let updated = run_store(&ctx.state, {
        let mission_id = mission.id.clone();
        let name = target.name.clone();
        move |store| {
            store
                .update_workspace_swarm_member_state(&mission_id, &name, next_state, now)
                .map_err(store_error)?;
            let task_status = match next_state {
                "done" => "done",
                "killed" => "failed",
                _ => "cancelled",
            };
            let _ =
                store.sync_workspace_swarm_member_task_status(&mission_id, &name, task_status, now);
            let (notice, signal) = match next_state {
                "done" => (format!("@{name} finished and session stopped."), None),
                "killed" => (
                    format!("@{name} failed and removed from active swarm."),
                    Some("blocked"),
                ),
                _ => (
                    format!("@{name} stopped and removed from active swarm."),
                    None,
                ),
            };
            let _ = store.insert_workspace_swarm_message(
                &mission_id,
                "coordinator",
                &notice,
                signal,
                &serde_json::to_string(&vec![name.clone()]).unwrap_or_else(|_| "[]".to_owned()),
                now,
            );
            store
                .get_workspace_swarm_member(&mission_id, &name)
                .map_err(store_error)?
                .ok_or_else(|| ErrorBody::new(codes::INTERNAL, "killed member missing"))
        }
    })
    .await?;

    if let Some(session_id) = target.session_id.clone() {
        let _ = on_agents(&ctx, move |agents| match agents.stop(&session_id, true) {
            Ok(_) => Ok(()),
            Err(err) if err.code == codes::AGENT_NOT_LIVE => Ok(()),
            Err(err) => Err(err),
        })
        .await;
    }

    publish_swarm_changed(&ctx.state, &mission.coordinator_session_id);
    Ok(member_to_wire(updated))
}

async fn close_handler(
    ctx: RequestCtx,
    params: WorkspaceSwarmCloseParams,
) -> Result<WorkspaceSwarmMission, ErrorBody> {
    let agents = agents_for(&ctx);
    let run_session = ctx.principal.run().map(|run| run.session.clone());
    let summary = params
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let force = params.force;

    let mission = run_store(&ctx.state, {
        let agents = agents.clone();
        let mission_id = params.mission_id.clone();
        let coord = params.coordinator_session_id.clone();
        move |store| {
            resolve_mission_required(
                store,
                &agents,
                mission_id.as_deref(),
                coord.as_deref(),
                run_session.as_deref(),
            )
        }
    })
    .await?;

    require_admin_for_session(&ctx, mission.coordinator_session_id.clone()).await?;
    let now = now_ms();
    let (closed, sessions_to_retire, sessions_to_force_stop, worker_workspace_ids) =
        run_store(&ctx.state, {
            let mission_id = mission.id.clone();
            let agents = agents.clone();
            move |store| {
                let members = store
                    .list_workspace_swarm_members(&mission_id)
                    .map_err(store_error)?;
                let messages = store
                    .list_workspace_swarm_messages(&mission_id, None, None)
                    .map_err(store_error)?;
                let tasks = store
                    .list_workspace_swarm_tasks(&mission_id)
                    .map_err(store_error)?;

                if !force {
                    check_close_preconditions(&mission_id, &members, &messages, &tasks, &agents)?;
                }

                let mut sessions_to_retire = Vec::new();
                let mut sessions_to_force_stop = Vec::new();
                let mut worker_workspace_ids = Vec::new();
                for member in &members {
                    if matches!(member.role.as_str(), "coordinator" | "monitor") {
                        continue;
                    }
                    let session = member
                        .session_id
                        .as_deref()
                        .and_then(|sid| agents.show(sid).ok());
                    let final_state =
                        finalize_member_state_on_close(member, &messages, session.as_ref());
                    if let Some(ref sess) = session {
                        worker_workspace_ids.push(sess.workspace_id.clone());
                        if sess.execution.state != TerminalState::Exited {
                            let failed = session_has_failure(sess);
                            let blocked =
                                board_shows_member_blocked(&member.name, &member.role, &messages);
                            let is_idle_or_done = matches!(
                                sess.activity.as_ref().map(|a| a.state),
                                Some(
                                    ActivityState::Done
                                        | ActivityState::Idle
                                        | ActivityState::Waiting
                                )
                            );
                            if !failed && !blocked && (final_state == "done" || is_idle_or_done) {
                                sessions_to_retire.push(sess.id.clone());
                            } else {
                                sessions_to_force_stop.push(sess.id.clone());
                            }
                        }
                    }
                    if final_state != member.state {
                        let _ = store.update_workspace_swarm_member_state(
                            &mission_id,
                            &member.name,
                            final_state,
                            now,
                        );
                    }
                    if final_state == "done" {
                        let _ = store.sync_workspace_swarm_member_task_status(
                            &mission_id,
                            &member.name,
                            "done",
                            now,
                        );
                    }
                }
                if force {
                    let _ = store.cancel_open_workspace_swarm_work(&mission_id, now);
                }
                store
                    .update_workspace_swarm_mission_status(
                        &mission_id,
                        "closed",
                        None,
                        now,
                        Some(now),
                    )
                    .map_err(store_error)?;
                let _ = store.update_workspace_swarm_member_state(
                    &mission_id,
                    "monitor",
                    "sleeping",
                    now,
                );
                let _ = store.update_workspace_swarm_member_state(
                    &mission_id,
                    "coordinator",
                    "done",
                    now,
                );
                if let Some(summary) = summary {
                    let _ = store.insert_workspace_swarm_message(
                        &mission_id,
                        "coordinator",
                        &format!("@all [done] {summary}"),
                        Some("done"),
                        r#"["all"]"#,
                        now,
                    );
                }
                let closed = store
                    .get_workspace_swarm_mission(&mission_id)
                    .map_err(store_error)?
                    .ok_or_else(|| ErrorBody::new(codes::INTERNAL, "closed mission missing"))?;
                Ok((
                    closed,
                    sessions_to_retire,
                    sessions_to_force_stop,
                    worker_workspace_ids,
                ))
            }
        })
        .await?;

    let coord_id = mission.coordinator_session_id.clone();
    let coord_workspace_id = mission.workspace_id.clone();
    let archived_workspaces = on_agents(&ctx, move |agents| {
        for sid in sessions_to_retire {
            let _ = agents.retire_idle_session(&sid);
        }
        for sid in sessions_to_force_stop {
            let _ = agents.stop(&sid, true);
        }
        let archived =
            agents.archive_swarm_child_workspaces(&coord_workspace_id, &worker_workspace_ids);
        let _ = agents.purge_swarm_wakeups(&coord_id);
        Ok(archived)
    })
    .await
    .unwrap_or_default();

    for ws_id in archived_workspaces {
        ctx.state.events.publish(ChangeEvent {
            topic: TOPIC_WORKSPACE_UPDATED.to_owned(),
            id: ws_id,
        });
    }
    workspace_swarm_registry().sleep(&mission.coordinator_session_id);
    ctx.state.swarm_wakeup.notify_one();
    publish_swarm_changed(&ctx.state, &mission.coordinator_session_id);
    Ok(mission_to_wire(closed))
}

async fn thread_create_handler(
    ctx: RequestCtx,
    params: WorkspaceSwarmThreadCreateParams,
) -> Result<WorkspaceSwarmThread, ErrorBody> {
    let title = params.title.trim().to_owned();
    if title.is_empty() {
        return Err(invalid("thread title must not be empty"));
    }
    let status = parse_task_status(params.status.unwrap_or(WorkspaceSwarmThreadStatus::Pending))?;
    let wave_index = params.wave_index.unwrap_or(0);
    let agents = agents_for(&ctx);
    let run_session = ctx.principal.run().map(|run| run.session.clone());
    let mission = run_store(&ctx.state, {
        let agents = agents.clone();
        let mission_id = params.mission_id.clone();
        let coord = params.coordinator_session_id.clone();
        move |store| {
            resolve_mission_required(
                store,
                &agents,
                mission_id.as_deref(),
                coord.as_deref(),
                run_session.as_deref(),
            )
        }
    })
    .await?;
    require_admin_for_session(&ctx, mission.coordinator_session_id.clone()).await?;

    let now = now_ms();
    let row = WorkspaceSwarmThreadRow {
        id: new_id(),
        mission_id: mission.id.clone(),
        title,
        wave_index,
        status: status.to_owned(),
        created_at_ms: now,
        updated_at_ms: now,
    };
    let created = run_store(&ctx.state, {
        let row = row.clone();
        move |store| {
            store
                .insert_workspace_swarm_thread(&row)
                .map_err(store_error)?;
            Ok(row)
        }
    })
    .await?;
    publish_swarm_changed(&ctx.state, &mission.coordinator_session_id);
    Ok(thread_to_wire(created))
}

async fn thread_update_handler(
    ctx: RequestCtx,
    params: WorkspaceSwarmThreadUpdateParams,
) -> Result<WorkspaceSwarmThread, ErrorBody> {
    let id = params.id.trim().to_owned();
    if id.is_empty() {
        return Err(invalid("thread id is required"));
    }
    let title = params
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let status = params.status.map(parse_task_status).transpose()?;
    let agents = agents_for(&ctx);
    let run_session = ctx.principal.run().map(|run| run.session.clone());
    let mission = run_store(&ctx.state, {
        let agents = agents.clone();
        let mission_id = params.mission_id.clone();
        let coord = params.coordinator_session_id.clone();
        move |store| {
            resolve_mission_required(
                store,
                &agents,
                mission_id.as_deref(),
                coord.as_deref(),
                run_session.as_deref(),
            )
        }
    })
    .await?;
    require_admin_for_session(&ctx, mission.coordinator_session_id.clone()).await?;

    let now = now_ms();
    let updated = run_store(&ctx.state, {
        let mission_id = mission.id.clone();
        move |store| {
            let changed = store
                .update_workspace_swarm_thread(
                    &mission_id,
                    &id,
                    title.as_deref(),
                    params.wave_index,
                    status,
                    now,
                )
                .map_err(store_error)?;
            if !changed {
                return Err(ErrorBody::new(
                    codes::REQUEST_INVALID_PARAMS,
                    format!("unknown swarm thread `{id}`"),
                ));
            }
            store
                .get_workspace_swarm_thread(&mission_id, &id)
                .map_err(store_error)?
                .ok_or_else(|| ErrorBody::new(codes::INTERNAL, "updated thread missing"))
        }
    })
    .await?;
    publish_swarm_changed(&ctx.state, &mission.coordinator_session_id);
    Ok(thread_to_wire(updated))
}

async fn thread_list_handler(
    ctx: RequestCtx,
    params: WorkspaceSwarmThreadListParams,
) -> Result<WorkspaceSwarmThreadListResult, ErrorBody> {
    let agents = agents_for(&ctx);
    let run_session = ctx.principal.run().map(|run| run.session.clone());
    run_store(&ctx.state, move |store| {
        let mission = resolve_mission_required(
            store,
            &agents,
            params.mission_id.as_deref(),
            params.coordinator_session_id.as_deref(),
            run_session.as_deref(),
        )?;
        let threads = store
            .list_workspace_swarm_threads(&mission.id)
            .map_err(store_error)?;
        Ok(WorkspaceSwarmThreadListResult {
            mission_id: mission.id,
            threads: threads.into_iter().map(thread_to_wire).collect(),
        })
    })
    .await
}

async fn task_create_handler(
    ctx: RequestCtx,
    params: WorkspaceSwarmTaskCreateParams,
) -> Result<WorkspaceSwarmTask, ErrorBody> {
    let title = params.title.trim().to_owned();
    if title.is_empty() {
        return Err(invalid("task title must not be empty"));
    }
    let status = parse_task_status(params.status.unwrap_or(WorkspaceSwarmTaskStatus::Pending))?;
    let thread_id = params
        .thread_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let member_name = params
        .member_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let agents = agents_for(&ctx);
    let run_session = ctx.principal.run().map(|run| run.session.clone());
    let mission = run_store(&ctx.state, {
        let agents = agents.clone();
        let mission_id = params.mission_id.clone();
        let coord = params.coordinator_session_id.clone();
        move |store| {
            resolve_mission_required(
                store,
                &agents,
                mission_id.as_deref(),
                coord.as_deref(),
                run_session.as_deref(),
            )
        }
    })
    .await?;
    require_admin_for_session(&ctx, mission.coordinator_session_id.clone()).await?;

    let now = now_ms();
    let created = run_store(&ctx.state, {
        let mission_id = mission.id.clone();
        move |store| {
            if let Some(ref tid) = thread_id
                && store
                    .get_workspace_swarm_thread(&mission_id, tid)
                    .map_err(store_error)?
                    .is_none()
            {
                return Err(ErrorBody::new(
                    codes::REQUEST_INVALID_PARAMS,
                    format!("unknown swarm thread `{tid}` in mission {mission_id}"),
                ));
            }
            let ordinal = match params.ordinal {
                Some(ord) => ord,
                None => {
                    let existing = store
                        .list_workspace_swarm_tasks(&mission_id)
                        .map_err(store_error)?;
                    i64::try_from(existing.len()).unwrap_or(i64::MAX)
                }
            };
            let row = WorkspaceSwarmTaskRow {
                id: new_id(),
                mission_id: mission_id.clone(),
                thread_id,
                member_name,
                title,
                status: status.to_owned(),
                ordinal,
                created_at_ms: now,
                updated_at_ms: now,
            };
            store
                .insert_workspace_swarm_task(&row)
                .map_err(store_error)?;
            Ok(row)
        }
    })
    .await?;
    publish_swarm_changed(&ctx.state, &mission.coordinator_session_id);
    Ok(task_to_wire(created))
}

async fn task_update_handler(
    ctx: RequestCtx,
    params: WorkspaceSwarmTaskUpdateParams,
) -> Result<WorkspaceSwarmTask, ErrorBody> {
    let id = params.id.trim().to_owned();
    if id.is_empty() {
        return Err(invalid("task id is required"));
    }
    let thread_id = params
        .thread_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let member_name = params
        .member_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let title = params
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let status = params.status.map(parse_task_status).transpose()?;
    let agents = agents_for(&ctx);
    let run_session = ctx.principal.run().map(|run| run.session.clone());
    let mission = run_store(&ctx.state, {
        let agents = agents.clone();
        let mission_id = params.mission_id.clone();
        let coord = params.coordinator_session_id.clone();
        move |store| {
            resolve_mission_required(
                store,
                &agents,
                mission_id.as_deref(),
                coord.as_deref(),
                run_session.as_deref(),
            )
        }
    })
    .await?;
    require_admin_for_session(&ctx, mission.coordinator_session_id.clone()).await?;

    let now = now_ms();
    let updated = run_store(&ctx.state, {
        let mission_id = mission.id.clone();
        move |store| {
            if let Some(ref tid) = thread_id
                && store
                    .get_workspace_swarm_thread(&mission_id, tid)
                    .map_err(store_error)?
                    .is_none()
            {
                return Err(ErrorBody::new(
                    codes::REQUEST_INVALID_PARAMS,
                    format!("unknown swarm thread `{tid}` in mission {mission_id}"),
                ));
            }
            let changed = store
                .update_workspace_swarm_task(
                    &mission_id,
                    &id,
                    thread_id.as_deref(),
                    member_name.as_deref(),
                    title.as_deref(),
                    status,
                    params.ordinal,
                    now,
                )
                .map_err(store_error)?;
            if !changed {
                return Err(ErrorBody::new(
                    codes::REQUEST_INVALID_PARAMS,
                    format!("unknown swarm task `{id}`"),
                ));
            }
            store
                .get_workspace_swarm_task(&mission_id, &id)
                .map_err(store_error)?
                .ok_or_else(|| ErrorBody::new(codes::INTERNAL, "updated task missing"))
        }
    })
    .await?;
    publish_swarm_changed(&ctx.state, &mission.coordinator_session_id);
    Ok(task_to_wire(updated))
}

async fn task_list_handler(
    ctx: RequestCtx,
    params: WorkspaceSwarmTaskListParams,
) -> Result<WorkspaceSwarmTaskListResult, ErrorBody> {
    let thread_filter = params
        .thread_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let agents = agents_for(&ctx);
    let run_session = ctx.principal.run().map(|run| run.session.clone());
    run_store(&ctx.state, move |store| {
        let mission = resolve_mission_required(
            store,
            &agents,
            params.mission_id.as_deref(),
            params.coordinator_session_id.as_deref(),
            run_session.as_deref(),
        )?;
        let tasks = store
            .list_workspace_swarm_tasks(&mission.id)
            .map_err(store_error)?;
        let filtered: Vec<WorkspaceSwarmTask> = tasks
            .into_iter()
            .filter(|task| {
                thread_filter
                    .as_ref()
                    .is_none_or(|tid| task.thread_id.as_deref() == Some(tid.as_str()))
            })
            .map(task_to_wire)
            .collect();
        Ok(WorkspaceSwarmTaskListResult {
            mission_id: mission.id,
            tasks: filtered,
        })
    })
    .await
}

fn init_mission_rows(
    store: &Store,
    coord: &AgentSession,
    title: &str,
    goal: &str,
) -> Result<(WorkspaceSwarmMission, bool), ErrorBody> {
    let now = now_ms();
    let mission_id = new_id();
    let mission_row = WorkspaceSwarmMissionRow {
        id: mission_id.clone(),
        workspace_id: coord.workspace_id.clone(),
        coordinator_session_id: coord.id.clone(),
        title: title.to_owned(),
        goal: goal.to_owned(),
        status: "active".to_owned(),
        created_at_ms: now,
        updated_at_ms: now,
        closed_at_ms: None,
    };
    let coord_member = WorkspaceSwarmMemberRow {
        id: new_id(),
        mission_id: mission_id.clone(),
        name: "coordinator".to_owned(),
        role: "coordinator".to_owned(),
        session_id: Some(coord.id.clone()),
        kind: Some(coord.kind.clone()),
        model: coord.meta.model.clone(),
        effort: coord.meta.effort.clone(),
        task_title: None,
        state: "working".to_owned(),
        created_at_ms: now,
        updated_at_ms: now,
    };
    let monitor_member = WorkspaceSwarmMemberRow {
        id: new_id(),
        mission_id,
        name: "monitor".to_owned(),
        role: "monitor".to_owned(),
        session_id: None,
        kind: None,
        model: None,
        effort: None,
        task_title: None,
        state: "awake".to_owned(),
        created_at_ms: now + 1,
        updated_at_ms: now + 1,
    };
    let (row, created) = store
        .init_workspace_swarm_mission(&mission_row, &coord_member, &monitor_member)
        .map_err(store_error)?;
    Ok((mission_to_wire(row), created))
}

fn resolve_mission_optional(
    store: &Store,
    agents: &Agents,
    mission_id: Option<&str>,
    session_selector: Option<&str>,
    workspace_id: Option<&str>,
    caller_run_session: Option<&str>,
) -> Result<Option<WorkspaceSwarmMissionRow>, ErrorBody> {
    if let Some(id) = mission_id.map(str::trim).filter(|s| !s.is_empty()) {
        let found = store.get_workspace_swarm_mission(id).map_err(store_error)?;
        if let Some(ref mission) = found {
            ensure_mission_visible(agents, mission)?;
        }
        return Ok(found);
    }

    if let Some(sel) = session_selector.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(m) = store
            .get_workspace_swarm_mission_by_coordinator(sel)
            .map_err(store_error)?
            .or(store
                .get_workspace_swarm_mission_by_member_session(sel)
                .map_err(store_error)?)
        {
            ensure_mission_visible(agents, &m)?;
            return Ok(Some(m));
        }
        if let Ok(resolved) = agents.show(sel)
            && let Some(m) = store
                .get_workspace_swarm_mission_by_coordinator(&resolved.id)
                .map_err(store_error)?
                .or(store
                    .get_workspace_swarm_mission_by_member_session(&resolved.id)
                    .map_err(store_error)?)
        {
            ensure_mission_visible(agents, &m)?;
            return Ok(Some(m));
        }
    }

    if let Some(ws) = workspace_id.map(str::trim).filter(|s| !s.is_empty()) {
        let found = store
            .get_workspace_swarm_mission_by_workspace(ws)
            .map_err(store_error)?;
        if let Some(ref mission) = found {
            ensure_mission_visible(agents, mission)?;
        }
        return Ok(found);
    }

    if let Some(caller) = caller_run_session {
        let found = store
            .get_workspace_swarm_mission_by_coordinator(caller)
            .map_err(store_error)?
            .or(store
                .get_workspace_swarm_mission_by_member_session(caller)
                .map_err(store_error)?);
        if let Some(ref mission) = found {
            ensure_mission_visible(agents, mission)?;
        }
        return Ok(found);
    }

    Ok(None)
}

fn resolve_mission_required(
    store: &Store,
    agents: &Agents,
    mission_id: Option<&str>,
    coordinator_session_id: Option<&str>,
    caller_run_session: Option<&str>,
) -> Result<WorkspaceSwarmMissionRow, ErrorBody> {
    resolve_mission_optional(
        store,
        agents,
        mission_id,
        coordinator_session_id,
        None,
        caller_run_session,
    )?
    .ok_or_else(|| {
        ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "no active Workspace Swarm mission found; run `massorca swarm init` first",
        )
    })
}

fn ensure_mission_visible(
    agents: &Agents,
    mission: &WorkspaceSwarmMissionRow,
) -> Result<(), ErrorBody> {
    if agents.caller().is_some() {
        agents
            .show(&mission.coordinator_session_id)
            .map_err(ErrorBody::from)?;
    }
    Ok(())
}

fn load_snapshot_for_mission(
    store: &Store,
    agents: &Agents,
    mission: &WorkspaceSwarmMissionRow,
) -> Result<WorkspaceSwarmSnapshot, ErrorBody> {
    let mut snapshot = store
        .load_workspace_swarm_snapshot(&mission.id)
        .map_err(store_error)?
        .ok_or_else(|| ErrorBody::new(codes::INTERNAL, "swarm mission vanished during read"))?;
    if snapshot.mission.status == "active" {
        for member in &mut snapshot.members {
            if member.role == "monitor" || member.state == "killed" {
                continue;
            }
            if let Some(session_id) = member.session_id.as_deref()
                && let Ok(session) = agents.show(session_id)
            {
                let live_state = session_member_state(&session, &member.state);
                if live_state != member.state {
                    member.state = live_state.to_owned();
                    let _ = store.update_workspace_swarm_member_state(
                        &mission.id,
                        &member.name,
                        live_state,
                        now_ms(),
                    );
                }
            }
        }
    }
    Ok(snapshot_to_wire(snapshot))
}

fn normalize_member_name(raw: &str) -> Result<String, ErrorBody> {
    let normalized = raw.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return Err(invalid("member name must not be empty"));
    }
    if matches!(normalized.as_str(), "all" | "coordinator" | "monitor") {
        return Err(invalid(&format!("member name `{normalized}` is reserved")));
    }
    if normalized.len() > 48
        || !normalized
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '-' | '_'))
    {
        return Err(invalid(
            "member name must be 1..48 lowercase ASCII letters, digits, '-' or '_'",
        ));
    }
    Ok(normalized)
}

fn resolve_sender_name(
    requested: &str,
    caller_run_session: Option<&str>,
    members: &[WorkspaceSwarmMemberRow],
) -> String {
    if !requested.is_empty() {
        return requested.to_ascii_lowercase();
    }
    if let Some(session_id) = caller_run_session
        && let Some(member) = members
            .iter()
            .find(|m| m.session_id.as_deref() == Some(session_id))
    {
        return member.name.clone();
    }
    "coordinator".to_owned()
}

pub(crate) fn parse_mentions(text: &str, members: &[WorkspaceSwarmMemberRow]) -> Vec<String> {
    let mut found = BTreeSet::new();
    let bytes = text.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'@' {
            let lead_ok = idx == 0
                || text[..idx]
                    .chars()
                    .next_back()
                    .is_some_and(|ch| !ch.is_alphanumeric() && ch != '_' && ch != '-');
            if lead_ok {
                let rest = &text[idx + 1..];
                let token_end = rest
                    .find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-' && ch != '_')
                    .unwrap_or(rest.len());
                let token = rest[..token_end].to_ascii_lowercase();
                if token == "all" {
                    found.insert("all".to_owned());
                } else if members.iter().any(|m| m.name.eq_ignore_ascii_case(&token)) {
                    found.insert(token);
                }
            }
        }
        idx += 1;
    }
    found.into_iter().collect()
}

pub(crate) fn extract_signal(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    for signal in [
        "ready-for-review",
        "changes-requested",
        "blocked",
        "stall",
        "done",
    ] {
        let needle = format!("[{signal}]");
        if lower.contains(&needle) {
            return Some(signal.to_owned());
        }
    }
    None
}

fn collect_wake_targets(
    members: &[WorkspaceSwarmMemberRow],
    sender: &str,
    mentions: &[String],
) -> Vec<WorkspaceSwarmMemberRow> {
    if mentions.is_empty() {
        return Vec::new();
    }
    let mention_all = mentions.iter().any(|m| m == "all");
    members
        .iter()
        .filter(|member| {
            member.session_id.is_some()
                && !member.name.eq_ignore_ascii_case(sender)
                && !matches!(member.state.as_str(), "killed" | "stopped")
                && (mention_all
                    || mentions
                        .iter()
                        .any(|mentioned| mentioned.eq_ignore_ascii_case(&member.name)))
        })
        .cloned()
        .collect()
}

fn usage_needs_refresh(snapshots: &[massorca_protocol::methods::usage::AccountUsage]) -> bool {
    snapshots.is_empty()
        || snapshots
            .iter()
            .all(|s| !matches!(s.state, UsageState::Ok) || s.windows.is_empty())
}

fn should_failover_kind(error: &ErrorBody) -> bool {
    let msg = error.message.to_ascii_lowercase();
    error.code == codes::AGENT_NO_ELIGIBLE_AGENT
        || msg.contains("quota")
        || msg.contains("rate limit")
        || msg.contains("429")
        || msg.contains("capacity")
}

fn format_worker_prompt(name: &str, role: &str, mission_id: &str, brief: &str) -> String {
    let header = format!(
        "[Workspace Swarm Member: `{name}` | role: {role} | mission: {mission_id}]\n\
         Report progress, handoffs, or completion on the Swarm Board using:\n\
         - `massorca swarm post \"@coordinator [done] <summary>\"` (or `@verifier [ready-for-review] ...` / `@<peer> [changes-requested] ...` / `@coordinator [blocked] <reason>`)\n\
         - Read updates with `massorca swarm read`.\n\n"
    );
    let candidate = format!("{header}{brief}");
    if candidate.len() <= massorca_protocol::methods::agents::MAX_PROMPT_BYTES {
        candidate
    } else {
        brief.to_owned()
    }
}

fn derive_title(title: Option<&str>, goal: &str) -> String {
    if let Some(title) = title.map(str::trim).filter(|t| !t.is_empty()) {
        return truncate_chars(title, MAX_TITLE_CHARS);
    }
    first_line_title(goal)
}

fn first_line_title(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("Workspace Swarm");
    truncate_chars(line, MAX_TITLE_CHARS)
}

fn truncate_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        text.to_owned()
    } else {
        let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn mission_to_wire(row: WorkspaceSwarmMissionRow) -> WorkspaceSwarmMission {
    WorkspaceSwarmMission {
        id: row.id,
        workspace_id: row.workspace_id,
        coordinator_session_id: row.coordinator_session_id,
        title: row.title,
        goal: row.goal,
        status: match row.status.as_str() {
            "active" => WorkspaceSwarmMissionStatus::Active,
            "completed" => WorkspaceSwarmMissionStatus::Completed,
            "closed" => WorkspaceSwarmMissionStatus::Closed,
            _ => WorkspaceSwarmMissionStatus::Unknown,
        },
        created_at_ms: row.created_at_ms,
        updated_at_ms: row.updated_at_ms,
        closed_at_ms: row.closed_at_ms,
    }
}

fn member_to_wire(row: WorkspaceSwarmMemberRow) -> WorkspaceSwarmMember {
    WorkspaceSwarmMember {
        id: row.id,
        mission_id: row.mission_id,
        name: row.name,
        role: match row.role.as_str() {
            "coordinator" => WorkspaceSwarmMemberRole::Coordinator,
            "monitor" => WorkspaceSwarmMemberRole::Monitor,
            "worker" => WorkspaceSwarmMemberRole::Worker,
            "verifier" => WorkspaceSwarmMemberRole::Verifier,
            _ => WorkspaceSwarmMemberRole::Unknown,
        },
        session_id: row.session_id,
        kind: row.kind,
        model: row.model,
        effort: row.effort,
        task_title: row.task_title,
        state: match row.state.as_str() {
            "working" => WorkspaceSwarmMemberState::Working,
            "waiting" => WorkspaceSwarmMemberState::Waiting,
            "done" => WorkspaceSwarmMemberState::Done,
            "stopped" => WorkspaceSwarmMemberState::Stopped,
            "killed" => WorkspaceSwarmMemberState::Killed,
            "awake" => WorkspaceSwarmMemberState::Awake,
            "sleeping" => WorkspaceSwarmMemberState::Sleeping,
            _ => WorkspaceSwarmMemberState::Unknown,
        },
        created_at_ms: row.created_at_ms,
        updated_at_ms: row.updated_at_ms,
    }
}

fn message_to_wire(row: WorkspaceSwarmMessageRow) -> WorkspaceSwarmMessage {
    let mentions = serde_json::from_str::<Vec<String>>(&row.mentions_json).unwrap_or_default();
    WorkspaceSwarmMessage {
        seq: row.seq,
        mission_id: row.mission_id,
        sender: row.sender,
        text: row.text,
        signal: row.signal,
        mentions,
        created_at_ms: row.created_at_ms,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "applies state and task transitions for one board post"
)]
fn apply_post_board_effects(
    store: &Store,
    mission: &WorkspaceSwarmMissionRow,
    members: &[WorkspaceSwarmMemberRow],
    sender: &str,
    text: &str,
    signal: Option<&str>,
    mentions: &[String],
    now: i64,
) -> Vec<WorkspaceSwarmMemberRow> {
    let sender_is_coordinator = members
        .iter()
        .any(|m| m.name.eq_ignore_ascii_case(sender) && m.role == "coordinator")
        || sender.eq_ignore_ascii_case("coordinator");
    let sender_is_verifier = members
        .iter()
        .any(|m| m.name.eq_ignore_ascii_case(sender) && m.role == "verifier");
    let marks_done = !sender_is_coordinator
        && (signal == Some("done")
            || (sender_is_verifier
                && matches!(signal, Some("ready-for-review") | Some("changes-requested"))));
    if marks_done {
        let _ = store.update_workspace_swarm_member_state(&mission.id, sender, "done", now);
        let _ = store.sync_workspace_swarm_member_task_status(&mission.id, sender, "done", now);
    } else if !sender_is_coordinator && signal == Some("blocked") && !is_synthetic_stop_notice(text)
    {
        let _ = store.sync_workspace_swarm_member_task_status(&mission.id, sender, "failed", now);
    }

    let is_done_broadcast = signal == Some("done") && mentions.iter().any(|m| m == "all");
    if mission.status == "active" && !is_done_broadcast {
        let targets = collect_wake_targets(members, sender, mentions);
        for target in &targets {
            if matches!(target.state.as_str(), "waiting" | "done") {
                let _ = store.update_workspace_swarm_member_state(
                    &mission.id,
                    &target.name,
                    "working",
                    now,
                );
                let _ = store.sync_workspace_swarm_member_task_status(
                    &mission.id,
                    &target.name,
                    "running",
                    now,
                );
            }
        }
        targets
    } else {
        Vec::new()
    }
}

fn check_close_preconditions(
    mission_id: &str,
    members: &[WorkspaceSwarmMemberRow],
    messages: &[WorkspaceSwarmMessageRow],
    tasks: &[WorkspaceSwarmTaskRow],
    agents: &Agents,
) -> Result<(), ErrorBody> {
    if let Some(seq) = unresolved_verifier_changes_requested(members, messages) {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            format!(
                "cannot close swarm mission {mission_id}: unresolved verifier [changes-requested] at board #{seq}; resolve it or pass --force"
            ),
        ));
    }
    let open_tasks = tasks
        .iter()
        .filter(|t| matches!(t.status.as_str(), "pending" | "running"))
        .count();
    let mut working_workers = 0usize;
    for member in members {
        if matches!(member.role.as_str(), "coordinator" | "monitor") {
            continue;
        }
        let session = member
            .session_id
            .as_deref()
            .and_then(|sid| agents.show(sid).ok());
        let is_working = session.as_ref().is_some_and(|s| {
            s.execution.state != TerminalState::Exited
                && matches!(
                    s.activity.as_ref().map(|a| a.state),
                    Some(ActivityState::Working)
                )
        });
        if is_working
            && finalize_member_state_on_close(member, messages, session.as_ref()) != "done"
        {
            working_workers += 1;
        }
    }
    if open_tasks > 0 || working_workers > 0 {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            format!(
                "cannot close swarm mission {mission_id}: {open_tasks} pending/running task(s) and {working_workers} active worker(s) remain; finish/cancel them or pass --force"
            ),
        ));
    }
    Ok(())
}

fn unresolved_verifier_changes_requested(
    members: &[WorkspaceSwarmMemberRow],
    messages: &[WorkspaceSwarmMessageRow],
) -> Option<i64> {
    let mut pending_seq = None;
    for msg in messages {
        let sender_is_verifier = members
            .iter()
            .any(|m| m.name.eq_ignore_ascii_case(&msg.sender) && m.role == "verifier");
        if !sender_is_verifier {
            continue;
        }
        match msg.signal.as_deref() {
            Some("changes-requested") => pending_seq = Some(msg.seq),
            Some("done") | Some("ready-for-review") => pending_seq = None,
            _ if msg.text.to_ascii_lowercase().contains("[approved]") => pending_seq = None,
            _ => {}
        }
    }
    pending_seq
}

fn parse_task_status(status: WorkspaceSwarmTaskStatus) -> Result<&'static str, ErrorBody> {
    match status {
        WorkspaceSwarmTaskStatus::Pending => Ok("pending"),
        WorkspaceSwarmTaskStatus::Running => Ok("running"),
        WorkspaceSwarmTaskStatus::Done => Ok("done"),
        WorkspaceSwarmTaskStatus::Failed => Ok("failed"),
        WorkspaceSwarmTaskStatus::Cancelled => Ok("cancelled"),
        WorkspaceSwarmTaskStatus::Unknown => Err(invalid(
            "status must be one of pending, running, done, failed, or cancelled",
        )),
    }
}

fn task_status_to_wire(status: &str) -> WorkspaceSwarmTaskStatus {
    match status {
        "pending" => WorkspaceSwarmTaskStatus::Pending,
        "running" => WorkspaceSwarmTaskStatus::Running,
        "done" => WorkspaceSwarmTaskStatus::Done,
        "failed" => WorkspaceSwarmTaskStatus::Failed,
        "cancelled" => WorkspaceSwarmTaskStatus::Cancelled,
        _ => WorkspaceSwarmTaskStatus::Unknown,
    }
}

fn thread_to_wire(row: WorkspaceSwarmThreadRow) -> WorkspaceSwarmThread {
    WorkspaceSwarmThread {
        id: row.id,
        mission_id: row.mission_id,
        title: row.title,
        wave_index: row.wave_index,
        status: task_status_to_wire(&row.status),
        created_at_ms: row.created_at_ms,
        updated_at_ms: row.updated_at_ms,
    }
}

fn task_to_wire(row: WorkspaceSwarmTaskRow) -> WorkspaceSwarmTask {
    WorkspaceSwarmTask {
        id: row.id,
        mission_id: row.mission_id,
        thread_id: row.thread_id,
        member_name: row.member_name,
        title: row.title,
        status: task_status_to_wire(&row.status),
        ordinal: row.ordinal,
        created_at_ms: row.created_at_ms,
        updated_at_ms: row.updated_at_ms,
    }
}

fn snapshot_to_wire(row: WorkspaceSwarmSnapshotRow) -> WorkspaceSwarmSnapshot {
    WorkspaceSwarmSnapshot {
        mission: mission_to_wire(row.mission),
        members: row.members.into_iter().map(member_to_wire).collect(),
        messages: row.messages.into_iter().map(message_to_wire).collect(),
        head_seq: row.head_seq,
        threads: row.threads.into_iter().map(thread_to_wire).collect(),
        tasks: row.tasks.into_iter().map(task_to_wire).collect(),
    }
}

async fn run_store<T, F>(state: &AppState, call: F) -> Result<T, ErrorBody>
where
    T: Send + 'static,
    F: FnOnce(&Store) -> Result<T, ErrorBody> + Send + 'static,
{
    store_blocking::run(state, move |store| Ok(call(store))).await?
}

fn invalid(message: &str) -> ErrorBody {
    ErrorBody::new(codes::REQUEST_INVALID_PARAMS, message.to_owned())
}

fn store_error(error: massorca_core_store::StoreError) -> ErrorBody {
    ErrorBody::new(codes::INTERNAL, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(
        name: &str,
        role: &str,
        session_id: Option<&str>,
        state: &str,
    ) -> WorkspaceSwarmMemberRow {
        WorkspaceSwarmMemberRow {
            id: format!("id-{name}"),
            mission_id: "m1".to_owned(),
            name: name.to_owned(),
            role: role.to_owned(),
            session_id: session_id.map(str::to_owned),
            kind: Some("claude".to_owned()),
            model: None,
            effort: None,
            task_title: None,
            state: state.to_owned(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
        }
    }

    #[test]
    fn parses_mentions_signals_and_wake_targets() {
        let members = vec![
            member("coordinator", "coordinator", Some("s-coord"), "working"),
            member("monitor", "monitor", None, "awake"),
            member("backend", "worker", Some("s-back"), "working"),
            member("verifier", "verifier", Some("s-ver"), "waiting"),
            member("dead", "worker", Some("s-dead"), "killed"),
        ];

        let mentions = parse_mentions(
            "@Verifier [ready-for-review] please audit @backend",
            &members,
        );
        assert_eq!(mentions, vec!["backend".to_owned(), "verifier".to_owned()]);
        assert_eq!(
            extract_signal("@Verifier [ready-for-review] please audit").as_deref(),
            Some("ready-for-review")
        );

        let targets = collect_wake_targets(&members, "backend", &mentions);
        let names: Vec<&str> = targets.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, vec!["verifier"]);

        let all_mentions = parse_mentions("@all [done] shipping", &members);
        let all_targets = collect_wake_targets(&members, "coordinator", &all_mentions);
        let all_names: Vec<&str> = all_targets.iter().map(|m| m.name.as_str()).collect();
        // Excludes sender (`coordinator`), monitor (`session_id: None`), and `killed` worker (`dead`).
        assert_eq!(all_names, vec!["backend", "verifier"]);
    }

    #[test]
    fn normalizes_and_validates_member_names() {
        assert_eq!(normalize_member_name("  Lane-A_1 ").unwrap(), "lane-a_1");
        assert!(normalize_member_name("coordinator").is_err());
        assert!(normalize_member_name("Monitor").is_err());
        assert!(normalize_member_name("all").is_err());
        assert!(normalize_member_name("bad name!").is_err());
    }

    #[test]
    fn mission_init_resolution_and_snapshot_wire_mapping() {
        use std::sync::Arc;

        use massorca_core_agents::{
            AgentsConfig, BuiltInPackages, KindSettingsStore, SearchEnv, VendorSearch,
        };
        use massorca_core_git::Git;
        use massorca_core_store::{
            AgentSessionRow, ProjectKind, ProjectRow, RunMode, WorkspaceKind, WorkspaceRow,
            WorkspaceState,
        };
        use massorca_core_terminal::{
            ManagerConfig, TerminalBackend, TerminalManager, shell::EnvSnapshot,
        };
        use massorca_core_workspace::Workspaces;

        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("in-memory store");
        let agents = Agents::new(AgentsConfig {
            store: store.clone(),
            terminals: TerminalBackend::Embedded(TerminalManager::new(ManagerConfig::new(
                EnvSnapshot::current(),
                "test",
            ))),
            workspaces: Arc::new(Workspaces::new(
                store.clone(),
                Git::with_binary("git"),
                dir.path().join("workspaces"),
            )),
            profile_dir: dir.path().join("profile"),
            massorca_bin: std::path::PathBuf::from("massorca"),
            conversations_default: dir.path().join("conversations"),
            env_provider: None,
            kind_packages: Arc::new(BuiltInPackages),
            vendor_env: None,
            vendor_search: VendorSearch::fixed(SearchEnv::current()),
            kind_settings: Some(KindSettingsStore::in_memory()),
        });

        let now = 1_000_000;
        store
            .insert_project(&ProjectRow {
                id: "proj-1".to_owned(),
                kind: ProjectKind::Folder,
                path: dir.path().display().to_string(),
                path_key: dir.path().display().to_string(),
                name: "Proj".to_owned(),
                workspaces_root: dir.path().display().to_string(),
                added_at: now,
                base_ref: None,
                icon: None,
            })
            .expect("project");
        store
            .insert_workspace(&WorkspaceRow {
                in_place: false,
                id: "ws-1".to_owned(),
                project_id: "proj-1".to_owned(),
                kind: WorkspaceKind::Folder,
                name: "main".to_owned(),
                path: dir.path().display().to_string(),
                path_key: dir.path().display().to_string(),
                branch: Some("main".to_owned()),
                base_ref: None,
                created_branch: false,
                state: WorkspaceState::Ready,
                request_id: None,
                created_at: now,
                comment: None,
                name_generated: false,
            })
            .expect("workspace");
        store
            .insert_agent_session(&AgentSessionRow {
                id: "coord-1".to_owned(),
                kind: "claude".to_owned(),
                workspace_id: "ws-1".to_owned(),
                parent_id: None,
                title: Some("Swarm Coord".to_owned()),
                read_only: false,
                agent_ref: None,
                terminal_id: None,
                request_id: None,
                created_at: now,
                exit: None,
                activity: None,
                result: None,
                brought_back_at: None,
                holds_secrets: false,
                mode: RunMode::default(),
                pending_permission_mode: None,
                retained: false,
                released_at: None,
                unlisted: false,
                side_question_of: None,
            })
            .expect("coord session row");

        let coord = agents.show("coord-1").expect("coord session");
        let (mission, created) = init_mission_rows(&store, &coord, "Wave 11", "Ship swarm backend")
            .expect("init mission");
        assert!(created);
        assert_eq!(mission.status, WorkspaceSwarmMissionStatus::Active);

        let (again, created_again) =
            init_mission_rows(&store, &coord, "Ignored", "Ignored").expect("idempotent init");
        assert!(!created_again);
        assert_eq!(again.id, mission.id);

        store
            .insert_workspace_swarm_member(&WorkspaceSwarmMemberRow {
                id: "m-worker".to_owned(),
                mission_id: mission.id.clone(),
                name: "backend".to_owned(),
                role: "worker".to_owned(),
                session_id: Some("child-1".to_owned()),
                kind: Some("codex".to_owned()),
                model: Some("gpt-5".to_owned()),
                effort: Some("medium".to_owned()),
                task_title: Some("Implement routing".to_owned()),
                state: "working".to_owned(),
                created_at_ms: now + 10,
                updated_at_ms: now + 10,
            })
            .expect("worker member");
        store
            .insert_workspace_swarm_message(
                &mission.id,
                "coordinator",
                "@backend please implement routing",
                None,
                r#"["backend"]"#,
                now + 11,
            )
            .expect("board message");

        assert_eq!(
            resolve_mission_optional(&store, &agents, Some(&mission.id), None, None, None)
                .unwrap()
                .map(|m| m.id),
            Some(mission.id.clone())
        );
        assert_eq!(
            resolve_mission_optional(&store, &agents, None, Some("coord-1"), None, None)
                .unwrap()
                .map(|m| m.id),
            Some(mission.id.clone())
        );
        assert_eq!(
            resolve_mission_optional(&store, &agents, None, Some("child-1"), None, None)
                .unwrap()
                .map(|m| m.id),
            Some(mission.id.clone())
        );
        assert_eq!(
            resolve_mission_optional(&store, &agents, None, None, Some("ws-1"), None)
                .unwrap()
                .map(|m| m.id),
            Some(mission.id.clone())
        );

        let mission_row = resolve_mission_required(&store, &agents, Some(&mission.id), None, None)
            .expect("required mission");
        let snapshot = load_snapshot_for_mission(&store, &agents, &mission_row).expect("snapshot");
        assert_eq!(snapshot.members.len(), 3);
        assert_eq!(snapshot.head_seq, 1);
        assert_eq!(snapshot.messages[0].mentions, vec!["backend".to_owned()]);
    }

    #[test]
    fn usage_refresh_predicate_and_failover_detection() {
        use massorca_protocol::methods::usage::{AccountUsage, UsageWindow, WindowKind};

        assert!(usage_needs_refresh(&[]));
        let stale = AccountUsage {
            kind: "claude".to_owned(),
            account: "a1".to_owned(),
            state: UsageState::Error,
            windows: Vec::new(),
            ..AccountUsage::default()
        };
        assert!(usage_needs_refresh(&[stale]));

        let healthy = AccountUsage {
            kind: "codex".to_owned(),
            account: "a2".to_owned(),
            state: UsageState::Ok,
            windows: vec![UsageWindow::new(WindowKind::Session)],
            ..AccountUsage::default()
        };
        assert!(!usage_needs_refresh(&[healthy]));

        assert!(should_failover_kind(&ErrorBody::new(
            codes::AGENT_NO_ELIGIBLE_AGENT,
            "none"
        )));
        assert!(should_failover_kind(&ErrorBody::new(
            codes::INTERNAL,
            "HTTP 429 rate limit exceeded"
        )));
        assert!(should_failover_kind(&ErrorBody::new(
            codes::INTERNAL,
            "quota exhausted for claude"
        )));
        assert!(!should_failover_kind(&ErrorBody::new(
            codes::INTERNAL,
            "database locked"
        )));
    }

    #[test]
    fn session_state_mapping_and_prompt_formatting() {
        use massorca_protocol::methods::agents::{
            Activity, ActivitySource, Execution, SessionMeta,
        };
        use massorca_protocol::methods::chat::RunType;

        let mut session = AgentSession {
            id: "w-1".to_owned(),
            kind: "codex".to_owned(),
            workspace_id: "ws-1".to_owned(),
            title: None,
            read_only: false,
            parent_id: Some("coord-1".to_owned()),
            brought_back_at_ms: None,
            agent_ref: None,
            terminal_id: None,
            run: RunType::Chat,
            created_at_ms: 1_000,
            execution: Execution {
                state: TerminalState::Live,
                exit: None,
            },
            activity: Some(Activity {
                state: ActivityState::Working,
                at_ms: 1_000,
                source: ActivitySource::Hook,
                outcome: None,
                seen_at_ms: None,
            }),
            result: None,
            holds_secrets: false,
            secrets_withheld: None,
            permission_mode: None,
            mode_confirmed: false,
            mode_source: None,
            pending_permission_mode: None,
            retained: false,
            released: false,
            archived: false,
            unlisted: true,
            side_question_of: None,
            resume: None,
            delegation: None,
            notes: Vec::new(),
            fast: None,
            shared_folder_with: Vec::new(),
            live_input: false,
            meta: SessionMeta::default(),
        };

        assert_eq!(session_member_state(&session, "working"), "working");
        assert_eq!(session_member_state(&session, "killed"), "killed");
        session.activity.as_mut().unwrap().state = ActivityState::Done;
        assert_eq!(session_member_state(&session, "working"), "done");
        session.execution.state = TerminalState::Exited;
        assert_eq!(session_member_state(&session, "done"), "done");
        assert_eq!(session_member_state(&session, "working"), "stopped");

        let prompt = format_worker_prompt("verifier", "verifier", "m-1", "Audit the diff");
        assert!(prompt.contains("massorca swarm post"));
        assert!(prompt.contains("Audit the diff"));

        // Ensure assessment runs on the raw brief rather than the multi-line wrapped prompt.
        let brief = "Solo .atl/.gitignore: lee el archivo y explica la regla en una línea.";
        let wrapped = format_worker_prompt("gitignore", "worker", "m-1", brief);
        assert!(wrapped.lines().count() >= 5);
        assert_eq!(
            super::agent_routing::TaskProfile::assess(brief, Some("worker"), true).tier(),
            super::agent_routing::TaskTier::Lightweight
        );
        assert_eq!(
            super::agent_routing::TaskProfile::assess(&wrapped, Some("worker"), true).tier(),
            super::agent_routing::TaskTier::Heavy
        );
    }

    #[test]
    fn done_worker_status_is_preserved_across_idle_kill_and_close() {
        use massorca_protocol::methods::agents::{
            Activity, ActivitySource, Execution, SessionMeta,
        };
        use massorca_protocol::methods::chat::RunType;
        use massorca_protocol::methods::terminals::{ExitReason, TerminalExit};

        let make_session = |id: &str,
                            exec_state: TerminalState,
                            exit_code: Option<i64>,
                            act_state: ActivityState,
                            outcome: Option<Outcome>| {
            AgentSession {
                id: id.to_owned(),
                kind: "codex".to_owned(),
                workspace_id: "ws-1".to_owned(),
                title: None,
                read_only: true,
                parent_id: Some("coord-1".to_owned()),
                brought_back_at_ms: None,
                agent_ref: None,
                terminal_id: None,
                run: RunType::Chat,
                created_at_ms: 1_000,
                execution: Execution {
                    state: exec_state,
                    exit: exit_code.map(|code| TerminalExit {
                        code: Some(code),
                        signal: None,
                        reason: ExitReason::Exited,
                        at_ms: 2_000,
                    }),
                },
                activity: Some(Activity {
                    state: act_state,
                    at_ms: 1_500,
                    source: ActivitySource::Hook,
                    outcome,
                    seen_at_ms: None,
                }),
                result: None,
                holds_secrets: false,
                secrets_withheld: None,
                permission_mode: None,
                mode_confirmed: false,
                mode_source: None,
                pending_permission_mode: None,
                retained: false,
                released: false,
                archived: false,
                unlisted: true,
                side_question_of: None,
                resume: None,
                delegation: None,
                notes: Vec::new(),
                fast: None,
                shared_folder_with: Vec::new(),
                live_input: false,
                meta: SessionMeta::default(),
            }
        };

        // Live session going Idle or Waiting must NOT downgrade an already-done worker.
        let idle_session = make_session("s1", TerminalState::Live, None, ActivityState::Idle, None);
        let waiting_session = make_session(
            "s2",
            TerminalState::Live,
            None,
            ActivityState::Waiting,
            None,
        );
        assert_eq!(session_member_state(&idle_session, "done"), "done");
        assert_eq!(session_member_state(&waiting_session, "done"), "done");

        // A failed turn outcome must not be promoted to `done`.
        let failed_session = make_session(
            "s-fail",
            TerminalState::Live,
            None,
            ActivityState::Done,
            Some(Outcome::Failure),
        );
        assert_eq!(session_member_state(&failed_session, "working"), "stopped");

        let done_session = make_session(
            "s-ok",
            TerminalState::Live,
            None,
            ActivityState::Done,
            Some(Outcome::Success),
        );
        let crashed_session = make_session(
            "s-crash",
            TerminalState::Exited,
            Some(1),
            ActivityState::Done,
            Some(Outcome::Failure),
        );

        let messages = vec![
            WorkspaceSwarmMessageRow {
                seq: 1,
                mission_id: "m1".to_owned(),
                sender: "pdf-reader".to_owned(),
                text: "@coordinator [done] summarized 3 PDFs".to_owned(),
                signal: Some("done".to_owned()),
                mentions_json: r#"["coordinator"]"#.to_owned(),
                created_at_ms: 1_100,
            },
            WorkspaceSwarmMessageRow {
                seq: 2,
                mission_id: "m1".to_owned(),
                sender: "html-reader".to_owned(),
                text: "@coordinator summarized 2 HTML files".to_owned(),
                signal: None,
                mentions_json: r#"["coordinator"]"#.to_owned(),
                created_at_ms: 1_200,
            },
            WorkspaceSwarmMessageRow {
                seq: 3,
                mission_id: "m1".to_owned(),
                sender: "verifier".to_owned(),
                text: "@coordinator [ready-for-review] verified all outputs".to_owned(),
                signal: Some("ready-for-review".to_owned()),
                mentions_json: r#"["coordinator"]"#.to_owned(),
                created_at_ms: 1_300,
            },
            WorkspaceSwarmMessageRow {
                seq: 4,
                mission_id: "m1".to_owned(),
                sender: "broken-worker".to_owned(),
                text: "@coordinator [blocked] parser crashed".to_owned(),
                signal: Some("blocked".to_owned()),
                mentions_json: r#"["coordinator"]"#.to_owned(),
                created_at_ms: 1_400,
            },
        ];

        let pdf = member("pdf-reader", "worker", Some("s-pdf"), "waiting");
        let html = member("html-reader", "worker", Some("s-html"), "waiting");
        let config = member("config-reader", "worker", Some("s-cfg"), "working");
        let verifier = member("verifier", "verifier", Some("s-ver"), "waiting");
        let broken = member("broken-worker", "worker", Some("s-crash"), "working");
        let idle_unstarted = member("unused", "worker", Some("s-idle"), "waiting");

        // Cleanup kill on already-completed workers preserves done.
        assert!(member_completed_before_kill(
            &pdf,
            &messages,
            Some(&idle_session)
        ));
        assert!(member_completed_before_kill(
            &config,
            &messages,
            Some(&done_session)
        ));
        assert!(member_completed_before_kill(
            &verifier,
            &messages,
            Some(&idle_session)
        ));
        assert!(!member_completed_before_kill(
            &broken,
            &messages,
            Some(&crashed_session)
        ));

        // Mission close preserves all 4 completed workers as `done`, flags only failed/blocked as `killed`,
        // and leaves untouched non-failing workers `stopped`.
        assert_eq!(
            finalize_member_state_on_close(&pdf, &messages, Some(&idle_session)),
            "done"
        );
        assert_eq!(
            finalize_member_state_on_close(&html, &messages, Some(&idle_session)),
            "done"
        );
        assert_eq!(
            finalize_member_state_on_close(&config, &messages, Some(&done_session)),
            "done"
        );
        assert_eq!(
            finalize_member_state_on_close(&verifier, &messages, Some(&idle_session)),
            "done"
        );
        assert_eq!(
            finalize_member_state_on_close(&broken, &messages, Some(&crashed_session)),
            "killed"
        );
        assert_eq!(
            finalize_member_state_on_close(&idle_unstarted, &messages, Some(&idle_session)),
            "stopped"
        );
    }

    #[test]
    fn closed_mission_snapshot_preserves_done_worker_states_when_sessions_exit() {
        use std::sync::Arc;

        use massorca_core_agents::{
            AgentsConfig, BuiltInPackages, KindSettingsStore, SearchEnv, VendorSearch,
        };
        use massorca_core_git::Git;
        use massorca_core_store::{
            AgentSessionRow, ProjectKind, ProjectRow, RunMode, WorkspaceKind, WorkspaceRow,
            WorkspaceState,
        };
        use massorca_core_terminal::{
            ManagerConfig, TerminalBackend, TerminalManager, shell::EnvSnapshot,
        };
        use massorca_core_workspace::Workspaces;

        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("in-memory store");
        let agents = Agents::new(AgentsConfig {
            store: store.clone(),
            terminals: TerminalBackend::Embedded(TerminalManager::new(ManagerConfig::new(
                EnvSnapshot::current(),
                "test",
            ))),
            workspaces: Arc::new(Workspaces::new(
                store.clone(),
                Git::with_binary("git"),
                dir.path().join("workspaces"),
            )),
            profile_dir: dir.path().join("profile"),
            massorca_bin: std::path::PathBuf::from("massorca"),
            conversations_default: dir.path().join("conversations"),
            env_provider: None,
            kind_packages: Arc::new(BuiltInPackages),
            vendor_env: None,
            vendor_search: VendorSearch::fixed(SearchEnv::current()),
            kind_settings: Some(KindSettingsStore::in_memory()),
        });

        let now = 2_000_000;
        store
            .insert_project(&ProjectRow {
                id: "proj-c".to_owned(),
                kind: ProjectKind::Folder,
                path: dir.path().display().to_string(),
                path_key: dir.path().display().to_string(),
                name: "Proj".to_owned(),
                workspaces_root: dir.path().display().to_string(),
                added_at: now,
                base_ref: None,
                icon: None,
            })
            .unwrap();
        store
            .insert_workspace(&WorkspaceRow {
                in_place: false,
                id: "ws-c".to_owned(),
                project_id: "proj-c".to_owned(),
                kind: WorkspaceKind::Folder,
                name: "main".to_owned(),
                path: dir.path().display().to_string(),
                path_key: dir.path().display().to_string(),
                branch: Some("main".to_owned()),
                base_ref: None,
                created_branch: false,
                state: WorkspaceState::Ready,
                request_id: None,
                created_at: now,
                comment: None,
                name_generated: false,
            })
            .unwrap();
        for (sid, parent) in [
            ("coord-c", None),
            ("w-pdf", Some("coord-c")),
            ("w-html", Some("coord-c")),
        ] {
            store
                .insert_agent_session(&AgentSessionRow {
                    id: sid.to_owned(),
                    kind: "claude".to_owned(),
                    workspace_id: "ws-c".to_owned(),
                    parent_id: parent.map(str::to_owned),
                    title: Some(sid.to_owned()),
                    read_only: parent.is_some(),
                    agent_ref: None,
                    terminal_id: None,
                    request_id: None,
                    created_at: now,
                    exit: None,
                    activity: None,
                    result: None,
                    brought_back_at: None,
                    holds_secrets: false,
                    mode: RunMode::default(),
                    pending_permission_mode: None,
                    retained: false,
                    released_at: None,
                    unlisted: parent.is_some(),
                    side_question_of: None,
                })
                .unwrap();
        }

        let coord = agents.show("coord-c").unwrap();
        let (mission, _) =
            init_mission_rows(&store, &coord, "Close test", "Inspect files").unwrap();
        for (id, name, sid) in [
            ("m-pdf", "pdf-reader", "w-pdf"),
            ("m-html", "html-reader", "w-html"),
        ] {
            store
                .insert_workspace_swarm_member(&WorkspaceSwarmMemberRow {
                    id: id.to_owned(),
                    mission_id: mission.id.clone(),
                    name: name.to_owned(),
                    role: "worker".to_owned(),
                    session_id: Some(sid.to_owned()),
                    kind: Some("claude".to_owned()),
                    model: None,
                    effort: None,
                    task_title: Some(format!("Read {name}")),
                    state: "done".to_owned(),
                    created_at_ms: now + 10,
                    updated_at_ms: now + 10,
                })
                .unwrap();
        }

        store
            .update_workspace_swarm_mission_status(
                &mission.id,
                "closed",
                None,
                now + 20,
                Some(now + 20),
            )
            .unwrap();
        let mission_row = store
            .get_workspace_swarm_mission(&mission.id)
            .unwrap()
            .unwrap();
        let snapshot = load_snapshot_for_mission(&store, &agents, &mission_row).unwrap();
        assert_eq!(snapshot.mission.status, WorkspaceSwarmMissionStatus::Closed);
        for name in ["pdf-reader", "html-reader"] {
            let m = snapshot
                .members
                .iter()
                .find(|m| m.name == name)
                .expect("worker present");
            assert_eq!(
                m.state,
                WorkspaceSwarmMemberState::Done,
                "closed mission snapshot must keep {name} done"
            );
        }
    }

    #[test]
    fn swarm_smart_profile_picks_lightweight_for_multiline_exploration_and_heavy_for_architecture()
    {
        use massorca_core_agents::BuiltInPackages;
        use massorca_core_agents::Catalog;
        use massorca_protocol::methods::agents::{AgentModel, ModelSource};

        let dir = tempfile::tempdir().expect("tempdir");
        let catalog = Catalog::load(&BuiltInPackages, dir.path());
        let claude = catalog
            .find("claude")
            .and_then(|e| e.valid())
            .expect("claude decl");
        let gentle = catalog
            .find("gentle-shell")
            .and_then(|e| e.valid())
            .expect("gentle-shell decl");

        // Real multi-line Swarm brief shape for `txt-worker` (`Analyze .txt files`) with rules + post heredoc.
        let txt_brief = "\
Analiza SOLO los archivos .txt en el workspace.\n\
Reglas:\n\
1. Solo lectura: no edites ningún archivo.\n\
2. Extrae título, propósito y métricas clave de cada .txt.\n\
3. Reporta en el Swarm Board ejecutando:\n\
$msg = @'\n\
@coordinator [done] Resumen de archivos .txt\n\
'@\n\
massorca swarm post $msg";
        let txt_profile =
            assess_swarm_task_profile(txt_brief, Some("Analyze .txt files"), "worker", true);
        assert_eq!(txt_profile.tier(), agent_routing::TaskTier::Lightweight);
        assert_eq!(txt_profile.desired_effort(), "low");

        // Claude selects `haiku` (never `opus` + `high`) for simple exploration.
        let (claude_model, claude_effort) = agent_routing::select_model_and_effort_with_listed(
            claude,
            &[],
            txt_profile,
            None,
            None,
        );
        assert_eq!(claude_model.as_deref(), Some("haiku"));
        assert_eq!(claude_effort, None);

        // Gentle Shell selects `flash` + `low` (never `pro` + `high`) for simple exploration.
        let gentle_models = vec![
            AgentModel {
                id: "nan/deepseek-v4-pro".to_owned(),
                label: "DeepSeek V4 Pro".to_owned(),
                source: ModelSource::Discovered,
                default: true,
                efforts: None,
                default_effort: None,
                variants: Vec::new(),
            },
            AgentModel {
                id: "nan/deepseek-v4-flash".to_owned(),
                label: "DeepSeek V4 Flash".to_owned(),
                source: ModelSource::Discovered,
                default: false,
                efforts: None,
                default_effort: None,
                variants: Vec::new(),
            },
        ];
        let (gentle_model, gentle_effort) = agent_routing::select_model_and_effort_with_listed(
            gentle,
            &gentle_models,
            txt_profile,
            None,
            None,
        );
        assert_eq!(gentle_model.as_deref(), Some("nan/deepseek-v4-flash"));
        assert_eq!(gentle_effort.as_deref(), Some("low"));

        // Verifier / standard coding tasks pick Balanced + medium effort.
        let verifier_profile = assess_swarm_task_profile(
            "Verify worker summaries against actual files in the workspace.",
            Some("Verify summaries"),
            "verifier",
            true,
        );
        assert_eq!(verifier_profile.tier(), agent_routing::TaskTier::Balanced);
        let (ver_model, ver_effort) = agent_routing::select_model_and_effort_with_listed(
            claude,
            &[],
            verifier_profile,
            None,
            None,
        );
        assert_eq!(ver_model.as_deref(), Some("sonnet"));
        assert_eq!(ver_effort.as_deref(), Some("medium"));

        // Deep architecture / concurrency debugging tasks escalate to Heavy + high effort.
        let arch_profile = assess_swarm_task_profile(
            "Redesign the distributed lock architecture and fix the async race condition causing deadlocks.",
            Some("Fix deadlock architecture"),
            "worker",
            false,
        );
        assert_eq!(arch_profile.tier(), agent_routing::TaskTier::Heavy);
        let (arch_model, arch_effort) = agent_routing::select_model_and_effort_with_listed(
            claude,
            &[],
            arch_profile,
            None,
            None,
        );
        assert_eq!(arch_model.as_deref(), Some("opus"));
        assert_eq!(arch_effort.as_deref(), Some("high"));

        // Full SW-xx implementation briefs in clean swarm format MUST escalate to Heavy + high effort
        // (and choose codex/claude Frontier rather than gentle-shell + gemma4).
        let sw01_profile = assess_swarm_task_profile(
            "Implementa completamente SW-01 con código funcional y tests en tu worktree independiente. Lee docs/identia/PLAN-SWARM-IDENTIA.md, implementation/swarm/agents/SW-01*.md y file-ownership.md",
            Some("Implement SW-01"),
            "worker",
            false,
        );
        assert_eq!(sw01_profile.tier(), agent_routing::TaskTier::Heavy);
        assert_eq!(sw01_profile.desired_effort(), "high");

        // Orchestrators / Coordinators always escalate to Heavy + high effort.
        let coord_profile = assess_swarm_task_profile(
            "Coordinate workers and merge results safely.",
            Some("Coordinate swarm"),
            "coordinator",
            false,
        );
        assert_eq!(coord_profile.tier(), agent_routing::TaskTier::Heavy);
        assert_eq!(coord_profile.desired_effort(), "high");
        let orch_profile =
            assess_swarm_task_profile("Supervise tasks", Some("Lead"), "orchestrator", false);
        assert_eq!(orch_profile.tier(), agent_routing::TaskTier::Heavy);
        assert_eq!(orch_profile.desired_effort(), "high");

        // Explicit "auto" is normalized to omitted so smart selection runs.
        assert_eq!(normalize_optional_selector(Some("auto".to_owned())), None);
        assert_eq!(normalize_optional_selector(Some(" AUTO ".to_owned())), None);
        assert_eq!(
            normalize_optional_selector(Some("sonnet".to_owned())),
            Some("sonnet".to_owned())
        );
    }

    #[test]
    fn pdf_worker_and_verifier_complete_cleanly_without_false_killed_state() {
        let members = vec![
            member("coordinator", "coordinator", Some("s-coord"), "working"),
            member("txt-worker", "worker", Some("s-txt"), "done"),
            member("py-worker", "worker", Some("s-py"), "done"),
            member("html-worker", "worker", Some("s-html"), "done"),
            member("pdf-worker", "worker", Some("s-pdf"), "working"),
            member("verifier", "verifier", Some("s-ver"), "working"),
        ];

        // Worker posts with empty sender + its own session id must attribute to the worker, NOT coordinator.
        assert_eq!(
            resolve_sender_name("", Some("s-pdf"), &members),
            "pdf-worker"
        );
        assert_eq!(resolve_sender_name("", Some("s-ver"), &members), "verifier");
        assert_eq!(
            resolve_sender_name("", Some("s-coord"), &members),
            "coordinator"
        );

        let messages = vec![
            WorkspaceSwarmMessageRow {
                seq: 1,
                mission_id: "m1".to_owned(),
                sender: "pdf-worker".to_owned(),
                text: "@coordinator [done] Summarized 3 PDFs cleanly.".to_owned(),
                signal: Some("done".to_owned()),
                mentions_json: r#"["coordinator"]"#.to_owned(),
                created_at_ms: 1_100,
            },
            // Synthetic stop message that used to poison `pdf-worker` when `swarm kill` raced `agents.stop`.
            WorkspaceSwarmMessageRow {
                seq: 2,
                mission_id: "m1".to_owned(),
                sender: "pdf-worker".to_owned(),
                text: "@coordinator [blocked] pdf-worker (s-pdf) ended: stopped.".to_owned(),
                signal: Some("blocked".to_owned()),
                mentions_json: r#"["coordinator"]"#.to_owned(),
                created_at_ms: 1_150,
            },
            WorkspaceSwarmMessageRow {
                seq: 3,
                mission_id: "m1".to_owned(),
                sender: "verifier".to_owned(),
                text: "@coordinator [changes-requested] Found 1 minor PDF typo.".to_owned(),
                signal: Some("changes-requested".to_owned()),
                mentions_json: r#"["coordinator"]"#.to_owned(),
                created_at_ms: 1_200,
            },
            WorkspaceSwarmMessageRow {
                seq: 4,
                mission_id: "m1".to_owned(),
                sender: "verifier".to_owned(),
                text: "@coordinator [blocked] verifier (s-ver) ended: stopped.".to_owned(),
                signal: Some("blocked".to_owned()),
                mentions_json: r#"["coordinator"]"#.to_owned(),
                created_at_ms: 1_250,
            },
        ];

        let pdf_worker = &members[4];
        let verifier = &members[5];

        assert!(
            !board_shows_member_blocked(&pdf_worker.name, &pdf_worker.role, &messages),
            "synthetic ended: stopped notice must not mark pdf-worker blocked"
        );
        assert!(
            !board_shows_member_blocked(&verifier.name, &verifier.role, &messages),
            "synthetic ended: stopped notice must not mark verifier blocked"
        );
        assert!(member_completed_before_kill(pdf_worker, &messages, None));
        assert!(
            member_completed_before_kill(verifier, &messages, None),
            "verifier posting [changes-requested] completed its audit"
        );

        // Even if an earlier stale kill marked pdf-worker/verifier `killed`, close recovers them to `done`
        // when the board shows completion and no real failure/block occurred.
        let mut stale_killed_pdf = pdf_worker.clone();
        stale_killed_pdf.state = "killed".to_owned();
        let mut stale_killed_ver = verifier.clone();
        stale_killed_ver.state = "killed".to_owned();
        assert_eq!(
            finalize_member_state_on_close(&stale_killed_pdf, &messages, None),
            "done"
        );
        assert_eq!(
            finalize_member_state_on_close(&stale_killed_ver, &messages, None),
            "done"
        );
    }

    #[test]
    fn post_never_marks_coordinator_done_and_rename_syncs_mission_title() {
        use std::sync::Arc;

        use massorca_core_agents::{
            AgentsConfig, BuiltInPackages, KindSettingsStore, SearchEnv, VendorSearch,
        };
        use massorca_core_git::Git;
        use massorca_core_store::{
            AgentSessionRow, ProjectKind, ProjectRow, RunMode, WorkspaceKind, WorkspaceRow,
            WorkspaceState,
        };
        use massorca_core_terminal::{
            ManagerConfig, TerminalBackend, TerminalManager, shell::EnvSnapshot,
        };
        use massorca_core_workspace::Workspaces;

        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("in-memory store");
        let agents = Agents::new(AgentsConfig {
            store: store.clone(),
            terminals: TerminalBackend::Embedded(TerminalManager::new(ManagerConfig::new(
                EnvSnapshot::current(),
                "test",
            ))),
            workspaces: Arc::new(Workspaces::new(
                store.clone(),
                Git::with_binary("git"),
                dir.path().join("workspaces"),
            )),
            profile_dir: dir.path().join("profile"),
            massorca_bin: std::path::PathBuf::from("massorca"),
            conversations_default: dir.path().join("conversations"),
            env_provider: None,
            kind_packages: Arc::new(BuiltInPackages),
            vendor_env: None,
            vendor_search: VendorSearch::fixed(SearchEnv::current()),
            kind_settings: Some(KindSettingsStore::in_memory()),
        });

        let now = 3_000_000;
        store
            .insert_project(&ProjectRow {
                id: "proj-p".to_owned(),
                kind: ProjectKind::Folder,
                path: dir.path().display().to_string(),
                path_key: dir.path().display().to_string(),
                name: "Proj".to_owned(),
                workspaces_root: dir.path().display().to_string(),
                added_at: now,
                base_ref: None,
                icon: None,
            })
            .unwrap();
        store
            .insert_workspace(&WorkspaceRow {
                in_place: false,
                id: "ws-p".to_owned(),
                project_id: "proj-p".to_owned(),
                kind: WorkspaceKind::Folder,
                name: "main".to_owned(),
                path: dir.path().display().to_string(),
                path_key: dir.path().display().to_string(),
                branch: Some("main".to_owned()),
                base_ref: None,
                created_branch: false,
                state: WorkspaceState::Ready,
                request_id: None,
                created_at: now,
                comment: None,
                name_generated: false,
            })
            .unwrap();
        store
            .insert_agent_session(&AgentSessionRow {
                id: "coord-p".to_owned(),
                kind: "claude".to_owned(),
                workspace_id: "ws-p".to_owned(),
                parent_id: None,
                title: Some("Original Swarm".to_owned()),
                read_only: false,
                agent_ref: None,
                terminal_id: None,
                request_id: None,
                created_at: now,
                exit: None,
                activity: None,
                result: None,
                brought_back_at: None,
                holds_secrets: false,
                mode: RunMode::default(),
                pending_permission_mode: None,
                retained: false,
                released_at: None,
                unlisted: false,
                side_question_of: None,
            })
            .unwrap();

        let coord = agents.show("coord-p").unwrap();
        let (mission, _) =
            init_mission_rows(&store, &coord, "Initial Mission Title", "Ship Wave 16").unwrap();
        let mission_row = store
            .get_workspace_swarm_mission(&mission.id)
            .unwrap()
            .unwrap();
        let members = store.list_workspace_swarm_members(&mission.id).unwrap();

        // Posting `@all [done] Wave 1 complete` as coordinator must NOT mark coordinator "done".
        apply_post_board_effects(
            &store,
            &mission_row,
            &members,
            "coordinator",
            "@all [done] Wave 1 complete",
            Some("done"),
            &["all".to_owned()],
            now + 10,
        );
        let coord_member = store
            .get_workspace_swarm_member(&mission.id, "coordinator")
            .unwrap()
            .unwrap();
        assert_eq!(
            coord_member.state, "working",
            "coordinator must remain working mid-mission even when posting [done]"
        );

        // Renaming the coordinator session syncs `workspace_swarm_missions.title`.
        let renamed = agents.rename("coord-p", "Renamed Swarm Title").unwrap();
        sync_member_row_with_store(&store, &coord_member, &mission_row, &renamed, now + 20);
        let refreshed = store
            .get_workspace_swarm_mission(&mission.id)
            .unwrap()
            .unwrap();
        assert_eq!(refreshed.title, "Renamed Swarm Title");
    }

    #[test]
    fn close_preconditions_block_unresolved_verifier_and_open_tasks() {
        use std::sync::Arc;

        use massorca_core_agents::{
            AgentsConfig, BuiltInPackages, KindSettingsStore, SearchEnv, VendorSearch,
        };
        use massorca_core_git::Git;
        use massorca_core_store::WorkspaceSwarmTaskRow;
        use massorca_core_terminal::{
            ManagerConfig, TerminalBackend, TerminalManager, shell::EnvSnapshot,
        };
        use massorca_core_workspace::Workspaces;

        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("in-memory store");
        let agents = Agents::new(AgentsConfig {
            store: store.clone(),
            terminals: TerminalBackend::Embedded(TerminalManager::new(ManagerConfig::new(
                EnvSnapshot::current(),
                "test",
            ))),
            workspaces: Arc::new(Workspaces::new(
                store.clone(),
                Git::with_binary("git"),
                dir.path().join("workspaces"),
            )),
            profile_dir: dir.path().join("profile"),
            massorca_bin: std::path::PathBuf::from("massorca"),
            conversations_default: dir.path().join("conversations"),
            env_provider: None,
            kind_packages: Arc::new(BuiltInPackages),
            vendor_env: None,
            vendor_search: VendorSearch::fixed(SearchEnv::current()),
            kind_settings: Some(KindSettingsStore::in_memory()),
        });

        let members = vec![
            member("coordinator", "coordinator", Some("s-coord"), "working"),
            member("verifier", "verifier", Some("s-ver"), "done"),
            member("backend", "worker", Some("s-back"), "done"),
        ];
        let cr_messages = vec![WorkspaceSwarmMessageRow {
            seq: 7,
            mission_id: "m1".to_owned(),
            sender: "verifier".to_owned(),
            text: "@backend [changes-requested] missing unit test".to_owned(),
            signal: Some("changes-requested".to_owned()),
            mentions_json: r#"["backend"]"#.to_owned(),
            created_at_ms: 1_000,
        }];
        let err = check_close_preconditions("m1", &members, &cr_messages, &[], &agents)
            .expect_err("unresolved verifier [changes-requested] must block close");
        assert!(err.message.contains("#7"));

        // Non-verifier posting [done] does not resolve verifier's [changes-requested].
        let mut still_cr = cr_messages.clone();
        still_cr.push(WorkspaceSwarmMessageRow {
            seq: 8,
            mission_id: "m1".to_owned(),
            sender: "backend".to_owned(),
            text: "@verifier [done] added test".to_owned(),
            signal: Some("done".to_owned()),
            mentions_json: r#"["verifier"]"#.to_owned(),
            created_at_ms: 1_100,
        });
        assert!(check_close_preconditions("m1", &members, &still_cr, &[], &agents).is_err());

        // Verifier posting [ready-for-review] resolves it, unless an open task remains.
        let mut resolved = still_cr;
        resolved.push(WorkspaceSwarmMessageRow {
            seq: 9,
            mission_id: "m1".to_owned(),
            sender: "verifier".to_owned(),
            text: "@coordinator [ready-for-review] approved".to_owned(),
            signal: Some("ready-for-review".to_owned()),
            mentions_json: r#"["coordinator"]"#.to_owned(),
            created_at_ms: 1_200,
        });
        let open_task = WorkspaceSwarmTaskRow {
            id: "tk-open".to_owned(),
            mission_id: "m1".to_owned(),
            thread_id: None,
            member_name: Some("backend".to_owned()),
            title: "Pending step".to_owned(),
            status: "pending".to_owned(),
            ordinal: 0,
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
        };
        let task_err = check_close_preconditions("m1", &members, &resolved, &[open_task], &agents)
            .expect_err("pending/running task must block close");
        assert!(task_err.message.contains("1 pending/running task"));

        let done_task = WorkspaceSwarmTaskRow {
            id: "tk-done".to_owned(),
            mission_id: "m1".to_owned(),
            thread_id: None,
            member_name: Some("backend".to_owned()),
            title: "Finished step".to_owned(),
            status: "done".to_owned(),
            ordinal: 0,
            created_at_ms: 1_000,
            updated_at_ms: 1_200,
        };
        check_close_preconditions("m1", &members, &resolved, &[done_task], &agents)
            .expect("resolved verifier and no open tasks allow close");
    }
}
