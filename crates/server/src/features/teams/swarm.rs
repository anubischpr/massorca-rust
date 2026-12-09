//! Bot Teams Swarm Mode management (capability `team-swarm/1`, decision 0250): fixed non-deletable system roles
//! (`Coordinator` and `Monitor`), per-team concurrency cap, mission/work-group views, ephemeral dynamic workers,
//! and Conference Room sender attribution.

use std::collections::HashMap;

use massorca_core_agents::Agents;
use massorca_core_store::{
    BotRow, DEFAULT_MAX_CONCURRENT_WORKERS, MAX_CONCURRENT_WORKERS_LIMIT, Store, TeamMissionRow,
    TeamMissionTaskRow, TeamRoomMessageRow, TeamRoomSwarmSenderRow, TeamRow, TeamSwarmConfigRow,
    TeamSwarmWorkerRow, TeamSystemRoleRow, new_id, now_ms,
};
use massorca_protocol::methods::events::{TOPIC_TEAM_CHANGED, TOPIC_TEAM_SWARM_CHANGED};
use massorca_protocol::methods::teams::{
    self, BringBackReport, BringBackStatus, MissionStatus, MissionTask, MissionTaskQueueState,
    MonitorState, SwarmCharacter, SwarmSenderKind, SwarmWorker, SwarmWorkerStatus, SystemRoleKind,
    TeamLaneQueue, TeamMission, TeamMissionList, TeamMissionListParams, TeamMissionRef, TeamRef,
    TeamRoomSwarmSender, TeamSwarmConfig, TeamSwarmConfigUpdateParams, TeamSwarmState,
    TeamSwarmWorkerList, TeamSwarmWorkerListParams, TeamSystemRole, TeamSystemRoleList,
    TeamSystemRoleUpdateParams,
};
use massorca_protocol::{ErrorBody, capabilities, codes};

use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::agent_routing;
use crate::features::workspace_domain::publish;
use crate::owner::Owner;
use crate::permission::{Permission, Principal};
use crate::registry::RegistrationHandle;

use super::run_lists;
use super::{blocking, invalid, non_blank, optional_text, selectors, store_error};

/// Reserved names that user roster bots cannot take because they belong to fixed system roles.
const RESERVED_ROLE_NAMES: [&str; 2] = ["coordinator", "monitor"];

/// The 6 Electron character keys in canonical rotation order.
const SWARM_CHARACTERS: [(SwarmCharacter, &str); 6] = [
    (SwarmCharacter::Square, "square"),
    (SwarmCharacter::Circle, "circle"),
    (SwarmCharacter::Triangle, "triangle"),
    (SwarmCharacter::Hexagon, "hexagon"),
    (SwarmCharacter::Diamond, "diamond"),
    (SwarmCharacter::Blob, "blob"),
];

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    let methods = &registries.methods;
    Ok(vec![
        registries
            .capabilities
            .register(capabilities::TEAM_SWARM, Owner::Core)?,
        methods.register(
            Owner::Core,
            teams::SWARM_SHOW,
            capabilities::TEAM_SWARM,
            Permission::Read,
            swarm_show_handler,
        )?,
        methods.register(
            Owner::Core,
            teams::SWARM_CONFIG_UPDATE,
            capabilities::TEAM_SWARM,
            Permission::Workspace,
            swarm_config_update_handler,
        )?,
        methods.register(
            Owner::Core,
            teams::SYSTEM_ROLE_LIST,
            capabilities::TEAM_SWARM,
            Permission::Read,
            system_role_list_handler,
        )?,
        methods.register(
            Owner::Core,
            teams::SYSTEM_ROLE_UPDATE,
            capabilities::TEAM_SWARM,
            Permission::Workspace,
            system_role_update_handler,
        )?,
        methods.register(
            Owner::Core,
            teams::MISSION_LIST,
            capabilities::TEAM_SWARM,
            Permission::Read,
            mission_list_handler,
        )?,
        methods.register(
            Owner::Core,
            teams::MISSION_SHOW,
            capabilities::TEAM_SWARM,
            Permission::Read,
            mission_show_handler,
        )?,
        methods.register(
            Owner::Core,
            teams::MISSION_CANCEL,
            capabilities::TEAM_SWARM,
            Permission::Workspace,
            mission_cancel_handler,
        )?,
        methods.register(
            Owner::Core,
            teams::SWARM_WORKER_LIST,
            capabilities::TEAM_SWARM,
            Permission::Read,
            swarm_worker_list_handler,
        )?,
    ])
}

/// Fast/lightweight default model for the `Monitor` system role of `kind`.
pub(super) fn default_monitor_model(kind: &str) -> Option<&'static str> {
    match kind {
        "claude" => Some("haiku"),
        "codex" => Some("gpt-6-luna"),
        _ => None,
    }
}

/// Keeps the Coordinator system role character in sync with the team's character.
pub(super) fn sync_coordinator_character(
    store: &Store,
    team_id: &str,
    character: &str,
    now: i64,
) -> Result<(), ErrorBody> {
    if let Some(mut coord) = store
        .get_team_system_role(team_id, "coordinator")
        .map_err(store_error)?
        && coord.character != character
    {
        coord.character = character.to_owned();
        coord.updated_at = now;
        store.update_team_system_role(&coord).map_err(store_error)?;
    }
    Ok(())
}

/// Ensures `team_id` has deterministic `Coordinator`, `Monitor`, and concurrency config rows.
pub(super) fn ensure_defaults(store: &Store, team_id: &str, now: i64) -> Result<(), ErrorBody> {
    let had_coordinator = store
        .get_team_system_role(team_id, "coordinator")
        .map_err(store_error)?
        .is_some();
    let default_kind = agent_routing::default_kind(store)?;
    store
        .ensure_team_swarm_defaults(
            team_id,
            &default_kind,
            default_monitor_model(&default_kind),
            now,
        )
        .map_err(store_error)?;
    if !had_coordinator
        && let Some(team) = store.get_team(team_id).map_err(store_error)?
        && let Ok(character) = character_name(character_of(&team.character))
    {
        sync_coordinator_character(store, team_id, character, now)?;
    }
    Ok(())
}

/// True when `name` matches a reserved system role (`Coordinator` or `Monitor`), ignoring ASCII case and spaces.
pub(super) fn is_reserved_role_name(name: &str) -> bool {
    let key = name.trim().to_ascii_lowercase();
    RESERVED_ROLE_NAMES.contains(&key.as_str())
}

/// True when `selector` names a team's fixed system role by id or role name.
pub(super) fn is_system_role_selector(team_id: &str, selector: &str) -> bool {
    let trimmed = selector.trim();
    is_reserved_role_name(trimmed)
        || trimmed == format!("{team_id}:coordinator")
        || trimmed == format!("{team_id}:monitor")
}

pub(super) fn character_name(character: SwarmCharacter) -> Result<&'static str, ErrorBody> {
    SWARM_CHARACTERS
        .iter()
        .find(|(known, _)| *known == character)
        .map(|(_, name)| *name)
        .ok_or_else(|| {
            invalid("character must be one of: square, circle, triangle, hexagon, diamond, blob")
        })
}

pub(super) fn character_of(name: &str) -> SwarmCharacter {
    SWARM_CHARACTERS
        .iter()
        .find(|(_, known)| *known == name)
        .map_or(SwarmCharacter::Unknown, |(character, _)| *character)
}

/// Chooses the next Swarm character for a dynamically spawned worker, rotating across the 6 shapes.
pub(super) fn next_worker_character(index: usize) -> &'static str {
    SWARM_CHARACTERS[index % SWARM_CHARACTERS.len()].1
}

/// Metadata describing channel, truncation, session, and cross-team origin for a Swarm room line.
#[derive(Debug, Clone, Default)]
pub(super) struct SwarmRoomLineMeta {
    pub(super) channel: &'static str,
    pub(super) truncated: bool,
    pub(super) session_id: Option<String>,
    pub(super) reply_to: Option<String>,
    pub(super) origin_team_id: Option<String>,
    pub(super) source_team_name: Option<String>,
}

/// Inserts a Conference Room message attributed to a Swarm sender (Coordinator, Monitor, or ephemeral worker).
#[expect(
    clippy::too_many_arguments,
    reason = "records a complete swarm room message row across sender, character, and task links"
)]
pub(super) fn insert_swarm_room_line(
    store: &Store,
    team: &TeamRow,
    kind: SwarmSenderKind,
    sender_id: Option<String>,
    sender_name: &str,
    character: &str,
    text: String,
    task_id: Option<String>,
) -> Result<TeamRoomMessageRow, ErrorBody> {
    insert_swarm_room_line_with_meta(
        store,
        team,
        kind,
        sender_id,
        sender_name,
        character,
        text,
        task_id,
        SwarmRoomLineMeta {
            channel: super::room::CHANNEL_CONFERENCE,
            ..SwarmRoomLineMeta::default()
        },
    )
}

/// Inserts a Swarm Board (`RoomChannel::SwarmBoard`) message attributed to a Swarm sender.
#[expect(
    clippy::too_many_arguments,
    reason = "records a complete swarm board message row across sender, character, and task links"
)]
pub(super) fn insert_swarm_board_line(
    store: &Store,
    team: &TeamRow,
    kind: SwarmSenderKind,
    sender_id: Option<String>,
    sender_name: &str,
    character: &str,
    text: String,
    task_id: Option<String>,
    truncated: bool,
    session_id: Option<String>,
) -> Result<TeamRoomMessageRow, ErrorBody> {
    insert_swarm_room_line_with_meta(
        store,
        team,
        kind,
        sender_id,
        sender_name,
        character,
        text,
        task_id,
        SwarmRoomLineMeta {
            channel: super::room::CHANNEL_SWARM_BOARD,
            truncated,
            session_id,
            ..SwarmRoomLineMeta::default()
        },
    )
}

/// Inserts a Conference Room or Swarm Board message attributed to a Swarm sender with full metadata.
#[expect(
    clippy::too_many_arguments,
    reason = "records a complete swarm room message row across sender, character, task links, channel, truncation, and cross-team origin"
)]
pub(super) fn insert_swarm_room_line_with_meta(
    store: &Store,
    team: &TeamRow,
    kind: SwarmSenderKind,
    sender_id: Option<String>,
    sender_name: &str,
    character: &str,
    text: String,
    task_id: Option<String>,
    meta: SwarmRoomLineMeta,
) -> Result<TeamRoomMessageRow, ErrorBody> {
    let channel = if meta.channel.is_empty() {
        super::room::CHANNEL_CONFERENCE
    } else {
        meta.channel
    };
    let row = TeamRoomMessageRow {
        id: new_id(),
        team_id: team.id.clone(),
        author: "bot".to_owned(),
        bot_id: None,
        text,
        task_id,
        routine_id: None,
        card: None,
        card_answer: None,
        reply_to: meta.reply_to,
        reply_bot_id: None,
        reply_session: None,
        reply_state: None,
        origin_team_id: meta.origin_team_id,
        source_team_name: meta.source_team_name,
        channel: channel.to_owned(),
        truncated: meta.truncated,
        session_id: meta.session_id,
        created_at: now_ms(),
    };
    store.insert_team_room_message(&row).map_err(store_error)?;
    store
        .insert_team_room_swarm_sender(&TeamRoomSwarmSenderRow {
            message_id: row.id.clone(),
            sender_kind: sender_kind_str(kind).to_owned(),
            sender_id,
            sender_name: sender_name.to_owned(),
            character: character.to_owned(),
        })
        .map_err(store_error)?;
    Ok(row)
}

/// Maps `message_id -> sender_name` for Swarm messages in `team_id` so `team.room_list` displays speaker names.
pub(super) fn sender_names_for_room(
    store: &Store,
    team_id: &str,
) -> Result<HashMap<String, String>, ErrorBody> {
    let rows = store
        .list_team_room_swarm_senders(team_id)
        .map_err(store_error)?;
    Ok(rows
        .into_iter()
        .map(|row| (row.message_id, row.sender_name))
        .collect())
}

async fn swarm_show_handler(ctx: RequestCtx, params: TeamRef) -> Result<TeamSwarmState, ErrorBody> {
    blocking(&ctx, move |store, agents| {
        swarm_show(store, agents, &params.team)
    })
    .await
}

async fn swarm_config_update_handler(
    ctx: RequestCtx,
    params: TeamSwarmConfigUpdateParams,
) -> Result<TeamSwarmConfig, ErrorBody> {
    let principal = ctx.principal.clone();
    let (team_id, config) = blocking(&ctx, move |store, _agents| {
        update_swarm_config(store, &principal, params)
    })
    .await?;
    publish(&ctx, TOPIC_TEAM_SWARM_CHANGED, &team_id);
    Ok(config)
}

async fn system_role_list_handler(
    ctx: RequestCtx,
    params: TeamRef,
) -> Result<TeamSystemRoleList, ErrorBody> {
    blocking(&ctx, move |store, agents| {
        list_system_roles(store, agents, &params.team)
    })
    .await
}

async fn system_role_update_handler(
    ctx: RequestCtx,
    params: TeamSystemRoleUpdateParams,
) -> Result<TeamSystemRole, ErrorBody> {
    let is_coordinator = params.role == SystemRoleKind::Coordinator;
    let principal = ctx.principal.clone();
    let (role, team_synced) = blocking(&ctx, move |store, _agents| {
        update_system_role_with_sync(store, &principal, params)
    })
    .await?;
    publish(&ctx, TOPIC_TEAM_SWARM_CHANGED, &role.team_id);
    if is_coordinator && team_synced {
        publish(&ctx, TOPIC_TEAM_CHANGED, &role.team_id);
    }
    Ok(role)
}

async fn mission_list_handler(
    ctx: RequestCtx,
    params: TeamMissionListParams,
) -> Result<TeamMissionList, ErrorBody> {
    blocking(&ctx, move |store, agents| {
        list_missions(store, agents, &params)
    })
    .await
}

async fn mission_show_handler(
    ctx: RequestCtx,
    params: TeamMissionRef,
) -> Result<TeamMission, ErrorBody> {
    blocking(&ctx, move |store, agents| {
        show_mission(store, agents, &params.mission)
    })
    .await
}

async fn mission_cancel_handler(
    ctx: RequestCtx,
    params: TeamMissionRef,
) -> Result<TeamMission, ErrorBody> {
    let principal = ctx.principal.clone();
    let mission = blocking(&ctx, move |store, _agents| {
        cancel_mission(store, &principal, &params.mission)
    })
    .await?;
    publish(&ctx, TOPIC_TEAM_SWARM_CHANGED, &mission.team_id);
    Ok(mission)
}

async fn swarm_worker_list_handler(
    ctx: RequestCtx,
    params: TeamSwarmWorkerListParams,
) -> Result<TeamSwarmWorkerList, ErrorBody> {
    blocking(&ctx, move |store, agents| {
        list_swarm_workers(store, agents, &params)
    })
    .await
}

pub(super) fn swarm_show(
    store: &Store,
    agents: &Agents,
    team_selector: &str,
) -> Result<TeamSwarmState, ErrorBody> {
    let team = run_lists::visible_team(store, agents, teams::SWARM_SHOW, team_selector)?;
    ensure_defaults(store, &team.id, now_ms())?;
    let config = config_view(
        store
            .get_team_swarm_config(&team.id)
            .map_err(store_error)?
            .unwrap_or(TeamSwarmConfigRow {
                team_id: team.id.clone(),
                max_concurrent_workers: DEFAULT_MAX_CONCURRENT_WORKERS,
                updated_at: team.created_at,
            }),
    );
    let system_roles = store
        .list_team_system_roles(&team.id)
        .map_err(store_error)?
        .into_iter()
        .map(system_role_view)
        .collect();
    let bots = store.list_bots(&team.id).map_err(store_error)?;
    let mission_rows = store
        .list_team_missions(&team.id, true)
        .map_err(store_error)?;
    let monitor_state = if mission_rows.iter().any(|mission| {
        mission.monitor_state == "awake" && matches!(mission.status.as_str(), "planning" | "active")
    }) {
        MonitorState::Awake
    } else {
        MonitorState::Sleeping
    };
    let missions: Vec<TeamMission> = mission_rows
        .into_iter()
        .map(|row| build_mission_view(store, &bots, row))
        .collect::<Result<_, _>>()?;
    let active_workers = store
        .list_team_swarm_workers(&team.id, None, false)
        .map_err(store_error)?
        .into_iter()
        .map(worker_view)
        .collect();
    let workers_all = store
        .list_team_swarm_workers(&team.id, None, true)
        .map_err(store_error)?;
    let task_sessions = task_session_map(store, &team.id)?;
    let queue_rows = store.list_team_queue_tasks(&team.id).map_err(store_error)?;
    let mut running = Vec::new();
    let mut queued = Vec::new();
    for row in queue_rows {
        let view = mission_task_view(&bots, &workers_all, &task_sessions, row);
        match view.queue_state {
            MissionTaskQueueState::Running => running.push(view),
            MissionTaskQueueState::Queued => queued.push(view),
            _ => {}
        }
    }
    let queue = TeamLaneQueue {
        capacity: config.max_concurrent_workers,
        running_count: u32::try_from(running.len()).unwrap_or(u32::MAX),
        queued_count: u32::try_from(queued.len()).unwrap_or(u32::MAX),
        running,
        queued,
    };
    let room_senders = store
        .list_team_room_swarm_senders(&team.id)
        .map_err(store_error)?
        .into_iter()
        .map(sender_view)
        .collect();
    Ok(TeamSwarmState {
        team_id: team.id,
        config,
        system_roles,
        monitor_state,
        missions,
        active_workers,
        queue,
        room_senders,
    })
}

pub(super) fn update_swarm_config(
    store: &Store,
    principal: &Principal,
    params: TeamSwarmConfigUpdateParams,
) -> Result<(String, TeamSwarmConfig), ErrorBody> {
    let team = selectors::team(store, &params.team)?;
    super::require_team_in_scope(store, principal, teams::SWARM_CONFIG_UPDATE, &team)?;
    if params.max_concurrent_workers == 0
        || params.max_concurrent_workers > MAX_CONCURRENT_WORKERS_LIMIT
    {
        return Err(invalid(format!(
            "max_concurrent_workers must be between 1 and {MAX_CONCURRENT_WORKERS_LIMIT}"
        )));
    }
    ensure_defaults(store, &team.id, now_ms())?;
    let row = store
        .set_team_swarm_max_workers(&team.id, params.max_concurrent_workers, now_ms())
        .map_err(store_error)?;
    Ok((team.id, config_view(row)))
}

pub(super) fn list_system_roles(
    store: &Store,
    agents: &Agents,
    team_selector: &str,
) -> Result<TeamSystemRoleList, ErrorBody> {
    let team = run_lists::visible_team(store, agents, teams::SYSTEM_ROLE_LIST, team_selector)?;
    ensure_defaults(store, &team.id, now_ms())?;
    let roles = store
        .list_team_system_roles(&team.id)
        .map_err(store_error)?
        .into_iter()
        .map(system_role_view)
        .collect();
    Ok(TeamSystemRoleList { roles })
}

#[cfg(test)]
pub(super) fn update_system_role(
    store: &Store,
    principal: &Principal,
    params: TeamSystemRoleUpdateParams,
) -> Result<TeamSystemRole, ErrorBody> {
    update_system_role_with_sync(store, principal, params).map(|(role, _)| role)
}

fn update_system_role_with_sync(
    store: &Store,
    principal: &Principal,
    params: TeamSystemRoleUpdateParams,
) -> Result<(TeamSystemRole, bool), ErrorBody> {
    let team = selectors::team(store, &params.team)?;
    super::require_team_in_scope(store, principal, teams::SYSTEM_ROLE_UPDATE, &team)?;
    let role_key = match params.role {
        SystemRoleKind::Coordinator => "coordinator",
        SystemRoleKind::Monitor => "monitor",
        SystemRoleKind::Unknown => return Err(invalid("role must be coordinator or monitor")),
    };
    ensure_defaults(store, &team.id, now_ms())?;
    let mut row = store
        .get_team_system_role(&team.id, role_key)
        .map_err(store_error)?
        .ok_or_else(|| ErrorBody::new(codes::INTERNAL, "system role missing after ensure"))?;
    if let Some(character) = params.character {
        row.character = character_name(character)?.to_owned();
    }
    if let Some(kind) = params.kind {
        row.kind = non_blank(&kind, "the agent kind")?;
    }
    if let Some(model) = params.model {
        row.model = optional_text(Some(model));
    }
    if let Some(effort) = params.effort {
        row.effort = optional_text(Some(effort));
    }
    if let Some(enabled) = params.enabled {
        row.enabled = enabled;
    }
    row.updated_at = now_ms();
    store.update_team_system_role(&row).map_err(store_error)?;
    let team_synced = if params.role == SystemRoleKind::Coordinator {
        let mut team_row = team;
        if team_row.character != row.character {
            team_row.character = row.character.clone();
            store.update_team(&team_row).map_err(store_error)?;
            true
        } else {
            false
        }
    } else {
        false
    };
    Ok((system_role_view(row), team_synced))
}

fn list_missions(
    store: &Store,
    agents: &Agents,
    params: &TeamMissionListParams,
) -> Result<TeamMissionList, ErrorBody> {
    let team = run_lists::visible_team(store, agents, teams::MISSION_LIST, &params.team)?;
    let bots = store.list_bots(&team.id).map_err(store_error)?;
    let missions = store
        .list_team_missions(&team.id, params.include_closed)
        .map_err(store_error)?
        .into_iter()
        .map(|row| build_mission_view(store, &bots, row))
        .collect::<Result<_, _>>()?;
    Ok(TeamMissionList { missions })
}

fn show_mission(
    store: &Store,
    agents: &Agents,
    mission_id: &str,
) -> Result<TeamMission, ErrorBody> {
    let row = store
        .get_team_mission(mission_id)
        .map_err(store_error)?
        .ok_or_else(|| {
            ErrorBody::new(
                codes::TEAM_MISSION_NOT_FOUND,
                format!("no Swarm mission {mission_id:?}"),
            )
        })?;
    let _team = run_lists::visible_team(store, agents, teams::MISSION_SHOW, &row.team_id)?;
    let bots = store.list_bots(&row.team_id).map_err(store_error)?;
    build_mission_view(store, &bots, row)
}

pub(super) fn cancel_mission(
    store: &Store,
    principal: &Principal,
    mission_id: &str,
) -> Result<TeamMission, ErrorBody> {
    let row = store
        .get_team_mission(mission_id)
        .map_err(store_error)?
        .ok_or_else(|| {
            ErrorBody::new(
                codes::TEAM_MISSION_NOT_FOUND,
                format!("no Swarm mission {mission_id:?}"),
            )
        })?;
    let team = selectors::team(store, &row.team_id)?;
    super::require_team_in_scope(store, principal, teams::MISSION_CANCEL, &team)?;
    let now = now_ms();
    let tasks = store
        .list_team_mission_tasks(&row.id)
        .map_err(store_error)?;
    for task in &tasks {
        if matches!(task.queue_state.as_str(), "queued" | "running") {
            store
                .update_team_mission_task_queue(&task.id, "cancelled", None, None, now)
                .map_err(store_error)?;
        }
    }
    let workers = store
        .list_team_swarm_workers(&row.team_id, Some(&row.id), false)
        .map_err(store_error)?;
    for worker in &workers {
        if worker.status != "archived" {
            store
                .update_team_swarm_worker_state(
                    &worker.id,
                    "archived",
                    None,
                    None,
                    None,
                    now,
                    Some(now),
                )
                .map_err(store_error)?;
        }
    }
    store
        .update_team_mission_status(&row.id, "cancelled", "sleeping", now, Some(now))
        .map_err(store_error)?;
    let updated = store
        .get_team_mission(&row.id)
        .map_err(store_error)?
        .ok_or_else(|| ErrorBody::new(codes::TEAM_MISSION_NOT_FOUND, "mission removed"))?;
    let bots = store.list_bots(&row.team_id).map_err(store_error)?;
    build_mission_view(store, &bots, updated)
}

fn list_swarm_workers(
    store: &Store,
    agents: &Agents,
    params: &TeamSwarmWorkerListParams,
) -> Result<TeamSwarmWorkerList, ErrorBody> {
    let team = run_lists::visible_team(store, agents, teams::SWARM_WORKER_LIST, &params.team)?;
    let workers = store
        .list_team_swarm_workers(&team.id, params.mission.as_deref(), params.include_archived)
        .map_err(store_error)?
        .into_iter()
        .map(worker_view)
        .collect();
    Ok(TeamSwarmWorkerList { workers })
}

pub(super) fn build_mission_view(
    store: &Store,
    bots: &[BotRow],
    row: TeamMissionRow,
) -> Result<TeamMission, ErrorBody> {
    let workers_rows = store
        .list_team_swarm_workers(&row.team_id, Some(&row.id), true)
        .map_err(store_error)?;
    let task_rows = store
        .list_team_mission_tasks(&row.id)
        .map_err(store_error)?;
    let task_sessions = task_session_map(store, &row.team_id)?;
    let tasks = task_rows
        .into_iter()
        .map(|task| mission_task_view(bots, &workers_rows, &task_sessions, task))
        .collect();
    let workers = workers_rows.into_iter().map(worker_view).collect();
    Ok(TeamMission {
        id: row.id,
        team_id: row.team_id,
        room_message_id: row.room_message_id,
        title: row.title,
        goal: row.goal,
        status: mission_status_of(&row.status),
        coordinator_session_id: row.coordinator_session_id,
        monitor_state: monitor_state_of(&row.monitor_state),
        monitor_last_check_at_ms: row.monitor_last_check_at,
        tasks,
        workers,
        created_at_ms: row.created_at,
        updated_at_ms: row.updated_at,
        closed_at_ms: row.closed_at,
    })
}

fn config_view(row: TeamSwarmConfigRow) -> TeamSwarmConfig {
    TeamSwarmConfig {
        team_id: row.team_id,
        max_concurrent_workers: row.max_concurrent_workers,
        updated_at_ms: row.updated_at,
    }
}

fn system_role_view(row: TeamSystemRoleRow) -> TeamSystemRole {
    TeamSystemRole {
        id: row.id,
        team_id: row.team_id,
        role: match row.role.as_str() {
            "coordinator" => SystemRoleKind::Coordinator,
            "monitor" => SystemRoleKind::Monitor,
            _ => SystemRoleKind::Unknown,
        },
        character: character_of(&row.character),
        kind: row.kind,
        model: row.model,
        effort: row.effort,
        enabled: row.enabled,
        created_at_ms: row.created_at,
        updated_at_ms: row.updated_at,
    }
}

pub(super) fn worker_view(row: TeamSwarmWorkerRow) -> SwarmWorker {
    let bring_back = bring_back_report(
        row.bring_back_status.as_deref(),
        row.bring_back_commit,
        row.bring_back_conflicts.as_deref(),
    );
    SwarmWorker {
        id: row.id,
        team_id: row.team_id,
        mission_id: row.mission_id,
        name: row.name,
        role: row.role,
        brief: row.brief,
        character: character_of(&row.character),
        kind: row.kind,
        model: row.model,
        effort: row.effort,
        read_only: row.read_only,
        status: worker_status_of(&row.status),
        task_id: row.task_id,
        session_id: row.session_id,
        workspace_id: row.workspace_id,
        branch: row.branch,
        bring_back,
        created_at_ms: row.created_at,
        updated_at_ms: row.updated_at,
        closed_at_ms: row.closed_at,
    }
}

pub(super) fn task_session_map(
    store: &Store,
    team_id: &str,
) -> Result<HashMap<String, String>, ErrorBody> {
    let tasks = store.list_tasks(Some(team_id)).map_err(store_error)?;
    Ok(tasks
        .into_iter()
        .filter_map(|task| task.session_id.map(|sid| (task.id, sid)))
        .collect())
}

pub(super) fn mission_task_view(
    bots: &[BotRow],
    workers: &[TeamSwarmWorkerRow],
    task_sessions: &HashMap<String, String>,
    row: TeamMissionTaskRow,
) -> MissionTask {
    let bot_name = row
        .bot_id
        .as_deref()
        .and_then(|id| bots.iter().find(|bot| bot.id == id))
        .map(|bot| bot.name.clone());
    let worker = row
        .worker_id
        .as_deref()
        .and_then(|id| workers.iter().find(|worker| worker.id == id));
    let session_id = row
        .task_id
        .as_deref()
        .and_then(|id| task_sessions.get(id).cloned())
        .or_else(|| worker.and_then(|w| w.session_id.clone()));
    let bring_back = bring_back_report(
        row.bring_back_status.as_deref(),
        row.bring_back_commit,
        row.bring_back_conflicts.as_deref(),
    );
    MissionTask {
        id: row.id,
        mission_id: row.mission_id,
        team_id: row.team_id,
        task_id: row.task_id,
        bot_id: row.bot_id,
        bot_name,
        worker_id: row.worker_id,
        worker_name: worker.map(|w| w.name.clone()),
        worker_character: worker.map(|w| character_of(&w.character)),
        session_id,
        role: row.role,
        brief: row.brief,
        read_only: row.read_only,
        queue_state: queue_state_of(&row.queue_state),
        queue_position: row.queue_position,
        workspace_id: row.workspace_id,
        branch: row.branch,
        bring_back,
        created_at_ms: row.created_at,
        updated_at_ms: row.updated_at,
    }
}

fn sender_view(row: TeamRoomSwarmSenderRow) -> TeamRoomSwarmSender {
    TeamRoomSwarmSender {
        message_id: row.message_id,
        kind: match row.sender_kind.as_str() {
            "coordinator" => SwarmSenderKind::Coordinator,
            "monitor" => SwarmSenderKind::Monitor,
            "worker" => SwarmSenderKind::Worker,
            _ => SwarmSenderKind::Unknown,
        },
        sender_id: row.sender_id,
        name: row.sender_name,
        character: character_of(&row.character),
    }
}

fn bring_back_report(
    status: Option<&str>,
    commit: Option<String>,
    conflicts_json: Option<&str>,
) -> Option<BringBackReport> {
    let status = match status? {
        "pending" => BringBackStatus::Pending,
        "merged" => BringBackStatus::Merged,
        "conflict" => BringBackStatus::Conflict,
        "skipped" => BringBackStatus::Skipped,
        "failed" => BringBackStatus::Failed,
        _ => BringBackStatus::Unknown,
    };
    let conflicts = conflicts_json
        .and_then(|json| serde_json::from_str::<Vec<String>>(json).ok())
        .unwrap_or_default();
    Some(BringBackReport {
        status,
        commit,
        conflicts,
    })
}

fn sender_kind_str(kind: SwarmSenderKind) -> &'static str {
    match kind {
        SwarmSenderKind::Coordinator => "coordinator",
        SwarmSenderKind::Monitor => "monitor",
        SwarmSenderKind::Worker | SwarmSenderKind::Unknown => "worker",
    }
}

fn mission_status_of(status: &str) -> MissionStatus {
    match status {
        "planning" => MissionStatus::Planning,
        "active" => MissionStatus::Active,
        "completed" => MissionStatus::Completed,
        "failed" => MissionStatus::Failed,
        "cancelled" => MissionStatus::Cancelled,
        _ => MissionStatus::Unknown,
    }
}

fn monitor_state_of(state: &str) -> MonitorState {
    match state {
        "sleeping" => MonitorState::Sleeping,
        "awake" => MonitorState::Awake,
        _ => MonitorState::Unknown,
    }
}

fn worker_status_of(status: &str) -> SwarmWorkerStatus {
    match status {
        "queued" => SwarmWorkerStatus::Queued,
        "running" => SwarmWorkerStatus::Running,
        "completed" => SwarmWorkerStatus::Completed,
        "failed" => SwarmWorkerStatus::Failed,
        "archived" => SwarmWorkerStatus::Archived,
        _ => SwarmWorkerStatus::Unknown,
    }
}

fn queue_state_of(state: &str) -> MissionTaskQueueState {
    match state {
        "queued" => MissionTaskQueueState::Queued,
        "running" => MissionTaskQueueState::Running,
        "done" => MissionTaskQueueState::Done,
        "failed" => MissionTaskQueueState::Failed,
        "cancelled" => MissionTaskQueueState::Cancelled,
        _ => MissionTaskQueueState::Unknown,
    }
}

#[cfg(test)]
mod character_sync_tests {
    use super::*;
    use crate::features::teams::task_start::run_scope_tests::agents_over;
    use crate::features::teams::team::{create_team, show_team, update_team};
    use massorca_protocol::methods::teams::{TeamCharacter, TeamCreateParams, TeamUpdateParams};

    #[test]
    fn team_and_coordinator_character_stay_in_sync() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("in-memory store");
        let agents = agents_over(&store, dir.path());

        let created = create_team(
            &store,
            &Principal::Owner,
            TeamCreateParams {
                name: "SyncTeam".into(),
                purpose: None,
                character: None,
                access: None,
                workspaces: None,
            },
        )
        .expect("create team");
        let roles = list_system_roles(&store, &agents, &created.id).expect("roles");
        let coord = roles
            .roles
            .iter()
            .find(|r| r.role == SystemRoleKind::Coordinator)
            .expect("coordinator");
        assert_eq!(created.character, TeamCharacter::Hexagon);
        assert_eq!(coord.character, SwarmCharacter::Hexagon);

        // Editing Coordinator character updates team.character 1:1.
        let updated_coord = update_system_role(
            &store,
            &Principal::Owner,
            TeamSystemRoleUpdateParams {
                team: created.id.clone(),
                role: SystemRoleKind::Coordinator,
                character: Some(SwarmCharacter::Blob),
                kind: None,
                model: None,
                effort: None,
                enabled: None,
            },
        )
        .expect("update coordinator");
        assert_eq!(updated_coord.character, SwarmCharacter::Blob);
        let team_after_coord = show_team(
            &store,
            &agents,
            &TeamRef {
                team: created.id.clone(),
            },
        )
        .expect("show team");
        assert_eq!(team_after_coord.character, TeamCharacter::Blob);

        // Editing Monitor character leaves team.character and Coordinator untouched.
        update_system_role(
            &store,
            &Principal::Owner,
            TeamSystemRoleUpdateParams {
                team: created.id.clone(),
                role: SystemRoleKind::Monitor,
                character: Some(SwarmCharacter::Square),
                kind: None,
                model: None,
                effort: None,
                enabled: None,
            },
        )
        .expect("update monitor");
        let team_after_monitor = show_team(
            &store,
            &agents,
            &TeamRef {
                team: created.id.clone(),
            },
        )
        .expect("show team");
        assert_eq!(team_after_monitor.character, TeamCharacter::Blob);

        // Calling team.update with character also syncs Coordinator's character.
        update_team(
            &store,
            &Principal::Owner,
            TeamUpdateParams {
                team: created.id.clone(),
                name: None,
                purpose: None,
                character: Some(TeamCharacter::Diamond),
                access: None,
                workspaces: None,
            },
        )
        .expect("update team");
        let roles_after_team = list_system_roles(&store, &agents, &created.id).expect("roles");
        let coord_after_team = roles_after_team
            .roles
            .iter()
            .find(|r| r.role == SystemRoleKind::Coordinator)
            .expect("coordinator");
        assert_eq!(coord_after_team.character, SwarmCharacter::Diamond);
    }

    #[test]
    fn diverged_sqlite_team_character_resolves_and_syncs_to_coordinator_on_reads_and_updates() {
        use crate::features::teams::team::{create_team, list_teams, show_team, update_team};

        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("in-memory store");
        let agents = agents_over(&store, dir.path());

        let created = create_team(
            &store,
            &Principal::Owner,
            TeamCreateParams {
                name: "DivergedTeam".into(),
                purpose: None,
                character: Some(TeamCharacter::Circle),
                access: None,
                workspaces: None,
            },
        )
        .expect("create team");

        // Simulate legacy/diverged SQLite state: teams.character = 'blob' while Coordinator is 'circle'.
        let mut raw_team = store.get_team(&created.id).expect("read").expect("team");
        raw_team.character = "blob".into();
        assert!(store.update_team(&raw_team).expect("force diverged row"));

        // 1. team.list returns Coordinator's character ('circle') and heals SQLite row.
        let listed = list_teams(&store, &agents).expect("list_teams");
        assert_eq!(listed.teams[0].character, TeamCharacter::Circle);
        assert_eq!(
            store
                .get_team(&created.id)
                .expect("read")
                .expect("team")
                .character,
            "circle"
        );

        // Diverge again and verify team.show heals and returns 'circle'.
        raw_team.character = "blob".into();
        assert!(store.update_team(&raw_team).expect("force diverged row"));
        let shown = show_team(
            &store,
            &agents,
            &TeamRef {
                team: created.id.clone(),
            },
        )
        .expect("show_team");
        assert_eq!(shown.character, TeamCharacter::Circle);
        assert_eq!(
            store
                .get_team(&created.id)
                .expect("read")
                .expect("team")
                .character,
            "circle"
        );

        // Diverge again and verify team.update (without character param) syncs to 'circle'.
        raw_team.character = "blob".into();
        assert!(store.update_team(&raw_team).expect("force diverged row"));
        let updated = update_team(
            &store,
            &Principal::Owner,
            TeamUpdateParams {
                team: created.id.clone(),
                name: Some("DivergedTeamRenamed".into()),
                purpose: None,
                character: None,
                access: None,
                workspaces: None,
            },
        )
        .expect("update_team");
        assert_eq!(updated.character, TeamCharacter::Circle);

        // Diverge again and verify Coordinator update (even without character param) heals teams.character.
        raw_team.character = "blob".into();
        assert!(store.update_team(&raw_team).expect("force diverged row"));
        update_system_role(
            &store,
            &Principal::Owner,
            TeamSystemRoleUpdateParams {
                team: created.id.clone(),
                role: SystemRoleKind::Coordinator,
                character: None,
                kind: None,
                model: Some("sonnet".into()),
                effort: None,
                enabled: None,
            },
        )
        .expect("update_system_role");
        assert_eq!(
            store
                .get_team(&created.id)
                .expect("read")
                .expect("team")
                .character,
            "circle"
        );
    }

    #[test]
    fn mission_task_view_prefers_task_session_map_and_falls_back_to_worker_session() {
        let worker = TeamSwarmWorkerRow {
            id: "w1".into(),
            team_id: "t1".into(),
            mission_id: "m1".into(),
            name: "implementer".into(),
            role: "Implementer".into(),
            brief: "Fix".into(),
            character: "circle".into(),
            kind: "claude".into(),
            model: None,
            effort: None,
            read_only: false,
            status: "running".into(),
            task_id: Some("task-1".into()),
            session_id: Some("sess-worker".into()),
            workspace_id: None,
            branch: None,
            bring_back_status: None,
            bring_back_commit: None,
            bring_back_conflicts: None,
            created_at: 1,
            updated_at: 1,
            closed_at: None,
        };
        let row = TeamMissionTaskRow {
            id: "mt1".into(),
            mission_id: "m1".into(),
            team_id: "t1".into(),
            task_id: Some("task-1".into()),
            bot_id: None,
            worker_id: Some("w1".into()),
            role: "Implementer".into(),
            brief: "Fix".into(),
            read_only: false,
            queue_state: "running".into(),
            queue_position: 1,
            workspace_id: None,
            branch: None,
            bring_back_status: None,
            bring_back_commit: None,
            bring_back_conflicts: None,
            created_at: 1,
            updated_at: 1,
        };
        let mut task_sessions = HashMap::new();
        task_sessions.insert("task-1".to_owned(), "sess-task".to_owned());

        let from_task = mission_task_view(
            &[],
            std::slice::from_ref(&worker),
            &task_sessions,
            row.clone(),
        );
        assert_eq!(from_task.session_id.as_deref(), Some("sess-task"));

        let empty_sessions = HashMap::new();
        let fallback_worker = mission_task_view(&[], &[worker], &empty_sessions, row);
        assert_eq!(fallback_worker.session_id.as_deref(), Some("sess-worker"));
    }
}
