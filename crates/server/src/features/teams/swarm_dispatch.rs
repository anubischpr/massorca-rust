//! Swarm mission execution (decision 0250): user-bot priority matching, ephemeral dynamic workers, lane queue
//! enforcement & auto-dispatch, git worktree isolation vs non-Git 1-writer serialization, and conflict-checked
//! `bring-back` via `massorca_core_git` (`massorca_process`).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use massorca_core_agents::{Agents, SecretGrant};
use massorca_core_git::MergeOutcome;
use massorca_core_store::{
    BotRow, Store, TaskOutcome, TaskRow, TeamMissionRow, TeamMissionTaskRow, TeamRow,
    TeamSwarmWorkerRow, TeamSystemRoleRow, new_id, now_ms,
};
use massorca_core_workspace::{DomainError, Workspaces};
use massorca_protocol::methods::agents::{AgentKind, PackageState};
use massorca_protocol::methods::events::TOPIC_TEAM_SWARM_CHANGED;
use massorca_protocol::methods::projects::ProjectKind;
use massorca_protocol::methods::tasks::{TaskCreateParams, TaskOrigin as ProtocolTaskOrigin};
use massorca_protocol::methods::teams::{
    self, MissionTask, SwarmSenderKind, TeamMission, TeamSwarmBringBackParams,
    TeamSwarmEscalateParams,
};
use massorca_protocol::methods::usage::AccountUsage;
use massorca_protocol::{ErrorBody, capabilities, codes};

use crate::context::{AppState, Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::agents::secret_grant;
use crate::features::workspace_domain::{for_mutation, publish};
use crate::owner::Owner;
use crate::permission::Permission;
use crate::registry::RegistrationHandle;

use super::room_reply_end::stop_run;
use super::swarm::{
    SwarmRoomLineMeta, build_mission_view, ensure_defaults, insert_swarm_board_line,
    insert_swarm_room_line_with_meta, mission_task_view, next_worker_character,
};
use super::swarm_route::{RoomLanguage, infer_subtask_role};
use super::task::new_task_row;
use super::task_outcome::{extract_task_outcome_detail, extract_task_outcome_summary};
use super::task_start::{Changes, TaskActor, publish_changes, start_reply_run, start_swarm_task};
use super::task_state::{self, Session};
use super::team_delegate::{bot_run, profile_words, words_of};
use super::{blocking, non_blank, selectors, store_error};

/// Maximum automatic retry/reassignment attempts per `(role, brief)` within a mission.
const MAX_SUBTASK_ATTEMPTS: usize = 2;
/// Maximum direct peer-to-peer handoff hops in a mission or recent room window to prevent loops.
const MAX_PEER_HANDOFFS: usize = 6;

/// Serializes git `bring-back` merges across concurrent worker completions.
static BRING_BACK_GATE: Mutex<()> = Mutex::new(());

fn bring_back_gate() -> MutexGuard<'static, ()> {
    BRING_BACK_GATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    let methods = &registries.methods;
    Ok(vec![
        methods.register(
            Owner::Core,
            teams::SWARM_ESCALATE,
            capabilities::TEAM_SWARM,
            Permission::Workspace,
            escalate_handler,
        )?,
        methods.register(
            Owner::Core,
            teams::SWARM_BRING_BACK,
            capabilities::TEAM_SWARM,
            Permission::Workspace,
            bring_back_handler,
        )?,
    ])
}

/// One subtask produced by Coordinator decomposition.
#[derive(Debug, Clone)]
pub(super) struct PlannedSubtask {
    pub(super) role: String,
    pub(super) brief: String,
    pub(super) read_only: bool,
}

/// Result of launching a Swarm mission, including room messages created and state change flags.
pub(super) struct LaunchedMission {
    pub(super) mission: TeamMissionRow,
    pub(super) room_messages: Vec<massorca_core_store::TeamRoomMessageRow>,
    pub(super) wake_monitor: bool,
}

async fn escalate_handler(
    ctx: RequestCtx,
    params: TeamSwarmEscalateParams,
) -> Result<TeamMission, ErrorBody> {
    let workspaces = for_mutation(&ctx).await?;
    let grant = secret_grant(&ctx);
    let now = now_ms();
    let usage = ctx.state.usage.cached_snapshots(now);
    let (mission, changes, wake_monitor) = blocking(&ctx, move |store, agents| {
        let mut changes = Changes::default();
        let result = escalate_from_bot(
            store,
            agents,
            &workspaces,
            params,
            grant,
            &usage,
            now,
            &mut changes,
        )?;
        Ok((result, changes, true))
    })
    .await?;
    publish_changes(&ctx.state, &changes);
    publish(&ctx, TOPIC_TEAM_SWARM_CHANGED, &mission.team_id);
    if wake_monitor {
        ctx.state.swarm_wakeup.notify_one();
    }
    Ok(mission)
}

async fn bring_back_handler(
    ctx: RequestCtx,
    params: TeamSwarmBringBackParams,
) -> Result<MissionTask, ErrorBody> {
    let workspaces = for_mutation(&ctx).await?;
    let principal = ctx.principal.clone();
    let (task, changes) = blocking(&ctx, move |store, _agents| {
        let mut changes = Changes::default();
        let mt = store
            .get_team_mission_task(&params.mission_task)
            .map_err(store_error)?
            .ok_or_else(|| {
                ErrorBody::new(
                    codes::TEAM_MISSION_TASK_NOT_FOUND,
                    format!("no mission task {:?}", params.mission_task),
                )
            })?;
        let team = selectors::team(store, &mt.team_id)?;
        super::require_team_in_scope(store, &principal, teams::SWARM_BRING_BACK, &team)?;
        let updated = manual_bring_back(store, &workspaces, &mt, &mut changes)?;
        let bots = store.list_bots(&team.id).map_err(store_error)?;
        let workers = store
            .list_team_swarm_workers(&team.id, Some(&mt.mission_id), true)
            .map_err(store_error)?;
        let task_sessions = super::swarm::task_session_map(store, &team.id)?;
        Ok((
            mission_task_view(&bots, &workers, &task_sessions, updated),
            changes,
        ))
    })
    .await?;
    publish_changes(&ctx.state, &changes);
    publish(&ctx, TOPIC_TEAM_SWARM_CHANGED, &task.team_id);
    Ok(task)
}

#[expect(
    clippy::too_many_arguments,
    reason = "escalates a bot task into a Swarm mission with cached usage snapshots"
)]
fn escalate_from_bot(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    params: TeamSwarmEscalateParams,
    _grant: SecretGrant,
    snapshots: &[AccountUsage],
    now: i64,
    changes: &mut Changes,
) -> Result<TeamMission, ErrorBody> {
    let text = non_blank(&params.text, "the escalation text")?;
    let (parent_task, caller_bot) = bot_run(
        store,
        agents,
        params.session.as_deref(),
        params.agent_token.as_deref(),
        || {
            ErrorBody::new(
                codes::TEAM_SWARM_ESCALATE_NOT_A_BOT,
                "only a bot's agent run can escalate to Coordinator, with its own session and run token",
            )
        },
    )?;
    let team = selectors::team(store, &parent_task.team_id)?;
    ensure_defaults(store, &team.id, now_ms())?;
    let bots = store.list_bots(&team.id).map_err(store_error)?;
    let mut escalation_row = super::room::new_line(
        &team,
        Some(&caller_bot),
        format!("@Coordinator Escalating to Swarm: {text}"),
        Some(parent_task.id.clone()),
    );
    escalation_row.channel = super::room::CHANNEL_SWARM_BOARD.to_owned();
    escalation_row.session_id = parent_task.session_id.clone();
    super::room::insert_row(store, &escalation_row)?;
    let escalation_msg = escalation_row;
    changes.add_room(team.id.clone());

    let subtasks = super::swarm_route::decompose_work_request(&text);
    let launched = launch_mission_with_usage(
        store,
        agents,
        workspaces,
        &team,
        Some(escalation_msg.id),
        parent_task.project_id.as_deref(),
        &text,
        subtasks,
        true,
        SecretGrant::Withhold("bot escalation runs without host-admin vault secrets"),
        snapshots,
        now,
        changes,
    )?;
    build_mission_view(store, &bots, launched.mission)
}

/// Launches a Swarm mission using cached `usage_snapshots` and subtask profiles for ephemeral worker routing.
#[expect(
    clippy::too_many_arguments,
    reason = "orchestrates mission creation across store, agents, workspaces, usage telemetry, team, and event deltas"
)]
pub(super) fn launch_mission(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    team: &TeamRow,
    room_message_id: Option<String>,
    project_id: Option<&str>,
    goal: &str,
    subtasks: Vec<PlannedSubtask>,
    at_once: bool,
    grant: SecretGrant,
    usage_snapshots: &[AccountUsage],
    changes: &mut Changes,
) -> Result<LaunchedMission, ErrorBody> {
    launch_mission_with_usage(
        store,
        agents,
        workspaces,
        team,
        room_message_id,
        project_id,
        goal,
        subtasks,
        at_once,
        grant,
        usage_snapshots,
        now_ms(),
        changes,
    )
}

/// Launches a Swarm mission using cached usage snapshots for smart ephemeral worker routing.
#[expect(
    clippy::too_many_arguments,
    reason = "orchestrates mission creation across store, agents, workspaces, team, usage, and event deltas"
)]
pub(super) fn launch_mission_with_usage(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    team: &TeamRow,
    room_message_id: Option<String>,
    project_id: Option<&str>,
    goal: &str,
    subtasks: Vec<PlannedSubtask>,
    at_once: bool,
    grant: SecretGrant,
    snapshots: &[AccountUsage],
    now: i64,
    changes: &mut Changes,
) -> Result<LaunchedMission, ErrorBody> {
    launch_mission_with_origin(
        store,
        agents,
        workspaces,
        team,
        room_message_id,
        project_id,
        goal,
        subtasks,
        at_once,
        grant,
        snapshots,
        now,
        None,
        None,
        changes,
    )
}

/// Launches a Swarm mission with optional cross-team origin traceability (`(origin_team_id, origin_room_message_id)`)
/// and optional `coordinator_session_id`.
#[expect(
    clippy::too_many_arguments,
    reason = "orchestrates mission creation across store, agents, workspaces, team, usage, cross-team origin, coordinator session, and event deltas"
)]
pub(super) fn launch_mission_with_origin(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    team: &TeamRow,
    room_message_id: Option<String>,
    project_id: Option<&str>,
    goal: &str,
    subtasks: Vec<PlannedSubtask>,
    at_once: bool,
    grant: SecretGrant,
    snapshots: &[AccountUsage],
    now: i64,
    origin: Option<(String, String)>,
    coordinator_session_id: Option<String>,
    changes: &mut Changes,
) -> Result<LaunchedMission, ErrorBody> {
    ensure_defaults(store, &team.id, now)?;
    let coordinator = store
        .get_team_system_role(&team.id, "coordinator")
        .map_err(store_error)?
        .ok_or_else(|| ErrorBody::new(codes::INTERNAL, "coordinator system role missing"))?;
    let monitor = store
        .get_team_system_role(&team.id, "monitor")
        .map_err(store_error)?;
    let wake_monitor = monitor.as_ref().is_none_or(|role| role.enabled);
    let (origin_team_id, origin_room_message_id) = match origin {
        Some((origin_team, origin_msg)) => (Some(origin_team), Some(origin_msg)),
        None => (None, None),
    };

    let title = mission_title(goal);
    let mission = TeamMissionRow {
        id: new_id(),
        team_id: team.id.clone(),
        room_message_id,
        title: title.clone(),
        goal: goal.to_owned(),
        status: "active".to_owned(),
        coordinator_session_id: coordinator_session_id.clone(),
        monitor_state: if wake_monitor { "awake" } else { "sleeping" }.to_owned(),
        monitor_last_check_at: None,
        origin_team_id: origin_team_id.clone(),
        origin_room_message_id,
        created_at: now,
        updated_at: now,
        closed_at: None,
    };
    store.insert_team_mission(&mission).map_err(store_error)?;

    let bots = store.list_bots(&team.id).map_err(store_error)?;
    let skills = store.team_bot_skills(&team.id).map_err(store_error)?;
    let mut busy_bots = busy_bot_ids(store, agents, &team.id)?;

    let bot_profiles: Vec<(BotRow, BTreeSet<String>)> = bots
        .iter()
        .cloned()
        .map(|bot| {
            let words = profile_words(&bot, &skills);
            (bot, words)
        })
        .collect();

    let mut used_worker_names: HashSet<String> = bots
        .iter()
        .map(|bot| bot.name.to_ascii_lowercase())
        .collect();
    for existing in store
        .list_team_swarm_workers(&team.id, Some(&mission.id), true)
        .map_err(store_error)?
    {
        used_worker_names.insert(existing.name.to_ascii_lowercase());
    }

    let lang = mission_language(
        store,
        &team.id,
        mission.room_message_id.as_deref(),
        Some(goal),
    );
    let team_projects = store.list_team_projects(&team.id).map_err(store_error)?;
    let mut created_assignments = Vec::new();
    let mut worker_idx = 0usize;
    let project_selector = match project_id {
        Some(id) => Some(id.to_owned()),
        None => {
            let mut linked = team_projects
                .iter()
                .filter(|p| p.source_project_id.is_some());
            match (linked.next(), linked.next()) {
                (Some(only), None) => Some(only.id.clone()),
                _ => None,
            }
        }
    };

    let mut batch_loads: HashMap<String, usize> = agents.live_kind_counts();

    for mut subtask in subtasks {
        let subtask_project = project_id_for_brief(&subtask.brief, &team_projects)
            .or_else(|| project_selector.clone());
        let matched_bot = pick_free_matching_bot(&bot_profiles, &busy_bots, &subtask);
        let assigned_bot_ref = matched_bot.map(|bot| bot.id.as_str());
        subtask.role = sanitize_subtask_role(
            &subtask.role,
            &subtask.brief,
            subtask.read_only,
            &bots,
            assigned_bot_ref,
        );
        let (assigned_bot_id, worker_row) = match matched_bot {
            Some(bot) => {
                busy_bots.insert(bot.id.clone());
                (Some(bot.id.clone()), None)
            }
            None => {
                let worker_name =
                    unique_worker_name(&subtask.role, worker_idx, &mut used_worker_names);
                let character = next_worker_character(worker_idx).to_owned();
                worker_idx += 1;
                let source_project_id = subtask_project.as_deref().and_then(|tp_id| {
                    team_projects
                        .iter()
                        .find(|tp| tp.id == tp_id)
                        .and_then(|tp| tp.source_project_id.as_deref())
                });
                let routed = crate::features::agent_routing::route_swarm_worker(
                    agents,
                    store,
                    source_project_id,
                    &subtask.role,
                    &subtask.brief,
                    subtask.read_only,
                    &coordinator.kind,
                    coordinator.model.as_deref(),
                    coordinator.effort.as_deref(),
                    snapshots,
                    now,
                    &batch_loads,
                    &[],
                )?;
                *batch_loads.entry(routed.kind.clone()).or_insert(0) += 1;
                let worker = TeamSwarmWorkerRow {
                    id: new_id(),
                    team_id: team.id.clone(),
                    mission_id: mission.id.clone(),
                    name: worker_name,
                    role: subtask.role.clone(),
                    brief: subtask.brief.clone(),
                    character,
                    kind: routed.kind,
                    model: routed.model,
                    effort: routed.effort,
                    read_only: subtask.read_only,
                    status: "queued".to_owned(),
                    task_id: None,
                    session_id: None,
                    workspace_id: None,
                    branch: None,
                    bring_back_status: None,
                    bring_back_commit: None,
                    bring_back_conflicts: None,
                    created_at: now,
                    updated_at: now,
                    closed_at: None,
                };
                (None, Some(worker))
            }
        };

        let task_title = task_title_from_subtask(&subtask.role, &subtask.brief);
        let task_row = new_task_row(
            store,
            TaskCreateParams {
                team: team.id.clone(),
                title: task_title,
                body: Some(subtask.brief.clone()),
                bot: assigned_bot_id.clone(),
                project: subtask_project,
                origin: Some(ProtocolTaskOrigin::Room),
            },
        )?;
        store.insert_task(&task_row).map_err(store_error)?;
        changes.add_task(task_row.id.clone());

        let worker_id = if let Some(mut worker) = worker_row {
            worker.task_id = Some(task_row.id.clone());
            store
                .insert_team_swarm_worker(&worker)
                .map_err(store_error)?;
            let id = worker.id.clone();
            let route_tag = format_route_tag(
                &worker.kind,
                worker.model.as_deref(),
                worker.effort.as_deref(),
            );
            let brief_excerpt = cut_brief(&subtask.brief, 120);
            let assignment = match lang {
                RoomLanguage::English => format!(
                    "@{} ({}, ephemeral{}): {}",
                    worker.name, subtask.role, route_tag, brief_excerpt
                ),
                RoomLanguage::Spanish => format!(
                    "@{} ({}, efímero{}): {}",
                    worker.name, subtask.role, route_tag, brief_excerpt
                ),
            };
            created_assignments.push(assignment);
            Some(id)
        } else {
            let bot_name = assigned_bot_id
                .as_deref()
                .and_then(|id| bots.iter().find(|b| b.id == id))
                .map_or("bot", |b| b.name.as_str());
            let brief_excerpt = cut_brief(&subtask.brief, 120);
            created_assignments.push(format!("@{bot_name} ({}): {brief_excerpt}", subtask.role));
            None
        };

        let queue_position = store
            .next_team_queue_position(&team.id)
            .map_err(store_error)?;
        let mt = TeamMissionTaskRow {
            id: new_id(),
            mission_id: mission.id.clone(),
            team_id: team.id.clone(),
            task_id: Some(task_row.id),
            bot_id: assigned_bot_id,
            worker_id,
            role: subtask.role,
            brief: subtask.brief,
            read_only: subtask.read_only,
            queue_state: "queued".to_owned(),
            queue_position,
            workspace_id: None,
            branch: None,
            bring_back_status: None,
            bring_back_commit: None,
            bring_back_conflicts: None,
            created_at: now,
            updated_at: now,
        };
        store.insert_team_mission_task(&mt).map_err(store_error)?;
    }

    let summary = format_mission_started(lang, &title, &created_assignments);
    let room_msg = insert_swarm_board_line(
        store,
        team,
        SwarmSenderKind::Coordinator,
        Some(coordinator.id),
        "Coordinator",
        &coordinator.character,
        summary,
        None,
        false,
        coordinator_session_id,
    )?;
    changes.add_room(team.id.clone());
    changes.add_swarm(team.id.clone());
    changes.add_team(team.id.clone());
    if let Some(origin_id) = origin_team_id {
        changes.add_room(origin_id.clone());
        changes.add_swarm(origin_id.clone());
        changes.add_team(origin_id);
    }

    if at_once {
        dispatch_team_lanes(
            store, agents, workspaces, &team.id, grant, snapshots, changes,
        )?;
    }

    let updated_mission = store
        .get_team_mission(&mission.id)
        .map_err(store_error)?
        .unwrap_or(mission);

    Ok(LaunchedMission {
        mission: updated_mission,
        room_messages: vec![room_msg],
        wake_monitor,
    })
}

/// Dispatches queued mission tasks into free worker lanes up to `max_concurrent_workers` (default 5),
/// respecting 1-writer serialization for non-Git folders and isolated git worktrees for parallel Git writers.
/// Dispatches queued mission tasks into free worker lanes up to `max_concurrent_workers` (default 5),
/// respecting 1-writer serialization for non-Git folders and isolated git worktrees for parallel Git writers.
pub(super) fn dispatch_team_lanes(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    team_id: &str,
    grant: SecretGrant,
    usage_snapshots: &[AccountUsage],
    changes: &mut Changes,
) -> Result<(), ErrorBody> {
    let team = selectors::team(store, team_id)?;
    let now = now_ms();
    ensure_defaults(store, &team.id, now)?;
    let cap = store
        .get_team_swarm_config(&team.id)
        .map_err(store_error)?
        .map_or(5, |cfg| cfg.max_concurrent_workers);

    for _pass in 0..MAX_SUBTASK_ATTEMPTS {
        let queue = store.list_team_queue_tasks(&team.id).map_err(store_error)?;
        let mut running_count: u32 = 0;
        let mut active_non_git_writer_folders: HashSet<String> = HashSet::new();
        let mut retry_queued = false;

        for mt in &queue {
            if mt.queue_state == "running" {
                running_count = running_count.saturating_add(1);
                if !mt.read_only
                    && let Some(task_id) = mt.task_id.as_deref()
                    && let Some(task) = store.get_task(task_id).map_err(store_error)?
                    && let Some(folder_key) =
                        non_git_writer_folder_key(store, workspaces, &team, &task)?
                {
                    active_non_git_writer_folders.insert(folder_key);
                }
            }
        }

        for mt in queue {
            if mt.queue_state != "queued" {
                continue;
            }
            if running_count >= cap {
                break;
            }
            let Some(task_id) = mt.task_id.as_deref() else {
                continue;
            };
            let Some(task) = store.get_task(task_id).map_err(store_error)? else {
                continue;
            };

            // In non-Git folders, serialize writers 1 at a time.
            let non_git_folder = if !mt.read_only {
                non_git_writer_folder_key(store, workspaces, &team, &task)?
            } else {
                None
            };
            if let Some(folder_key) = &non_git_folder
                && active_non_git_writer_folders.contains(folder_key)
            {
                continue;
            }

            let actor_bot = mt
                .bot_id
                .as_deref()
                .and_then(|id| store.get_bot(id).ok().flatten());
            let actor_worker = mt
                .worker_id
                .as_deref()
                .and_then(|id| store.get_team_swarm_worker(id).ok().flatten());

            let actor = match (&actor_bot, &actor_worker) {
                (Some(bot), _) => TaskActor::Bot(bot),
                (None, Some(worker)) => TaskActor::Worker(worker),
                (None, None) => {
                    store
                        .update_team_mission_task_queue(&mt.id, "failed", None, None, now)
                        .map_err(store_error)?;
                    continue;
                }
            };

            match start_swarm_task(
                store,
                agents,
                workspaces,
                &task.id,
                actor,
                mt.read_only,
                grant,
                changes,
            ) {
                Ok((started_task, latched_outcome)) => {
                    running_count = running_count.saturating_add(1);
                    if let Some(folder_key) = non_git_folder {
                        active_non_git_writer_folders.insert(folder_key);
                    }
                    let bring_back = if !mt.read_only && started_task.branch.is_some() {
                        Some("pending")
                    } else {
                        None
                    };
                    store
                        .update_team_mission_task_queue(
                            &mt.id,
                            "running",
                            started_task.workspace_id.as_deref(),
                            started_task.branch.as_deref(),
                            now_ms(),
                        )
                        .map_err(store_error)?;
                    if let Some(status) = bring_back {
                        store
                            .set_team_mission_task_bring_back(&mt.id, status, None, None, now_ms())
                            .map_err(store_error)?;
                    }
                    if let Some(worker) = &actor_worker {
                        store
                            .update_team_swarm_worker_state(
                                &worker.id,
                                "running",
                                started_task.session_id.as_deref(),
                                started_task.workspace_id.as_deref(),
                                started_task.branch.as_deref(),
                                now_ms(),
                                None,
                            )
                            .map_err(store_error)?;
                        if let Some(status) = bring_back {
                            store
                                .set_team_swarm_worker_bring_back(
                                    &worker.id,
                                    status,
                                    None,
                                    None,
                                    now_ms(),
                                )
                                .map_err(store_error)?;
                        }
                    }
                    if let Some(outcome) = latched_outcome {
                        on_task_settled(
                            store,
                            agents,
                            workspaces,
                            &task.id,
                            outcome,
                            usage_snapshots,
                            changes,
                        )?;
                    } else if let Some(sid) = started_task.session_id.as_deref()
                        && let Ok(Session::Known(started_session)) =
                            task_state::load_id(agents, sid)
                        && super::task_outcome::maybe_tell_waiting_approval(
                            store,
                            agents,
                            &started_session,
                        )?
                        .is_some()
                    {
                        changes.add_room(team.id.clone());
                        changes.add_swarm(team.id.clone());
                    }
                }
                Err(err) => {
                    // Failed to start (e.g. agent.not_installed): mark failed, attempt Coordinator retry onto a healthy alternative if available, and keep lane free so queue doesn't wedge.
                    let failed_at = now_ms();
                    store
                        .update_team_mission_task_queue(&mt.id, "failed", None, None, failed_at)
                        .map_err(store_error)?;
                    if let Some(worker) = &actor_worker {
                        store
                            .update_team_swarm_worker_state(
                                &worker.id,
                                "archived",
                                None,
                                None,
                                None,
                                failed_at,
                                Some(failed_at),
                            )
                            .map_err(store_error)?;
                    }
                    let lang =
                        mission_room_language(store, &team.id, &mt.mission_id, Some(&task.title));
                    let actor_label = actor_bot
                        .as_ref()
                        .map(|b| format!("@{}", b.name))
                        .or_else(|| actor_worker.as_ref().map(|w| format!("@{}", w.name)))
                        .unwrap_or_else(|| mt.role.clone());
                    let failed_kind = actor_bot
                        .as_ref()
                        .map(|b| b.kind.as_str())
                        .or_else(|| actor_worker.as_ref().map(|w| w.kind.as_str()));
                    let retried = maybe_retry_or_reassign_task(
                        store,
                        agents,
                        workspaces,
                        &team,
                        &mt,
                        &task,
                        &actor_label,
                        failed_kind,
                        &err.message,
                        usage_snapshots,
                        grant,
                        lang,
                        changes,
                    )?;
                    if retried {
                        retry_queued = true;
                    } else {
                        let note =
                            format_start_failure(lang, &actor_label, &task.title, &err.message);
                        post_bring_back_note(store, &team, note, Some(task.id.clone()), changes)?;
                        maybe_close_mission(store, agents, &team, &mt.mission_id, changes)?;
                    }
                }
            }
        }
        if !retry_queued {
            break;
        }
    }
    Ok(())
}

/// Handles a settled Board task (`task_outcome` or immediate latch): executes conflict-checked `bring-back` before
/// closing/archiving any ephemeral dynamic worker, retries/reassigns failures when healthy alternatives remain,
/// closes the mission with a localized Coordinator synthesis if all tasks finished, and auto-dispatches queued tasks.
pub(super) fn on_task_settled(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    task_id: &str,
    outcome: TaskOutcome,
    usage_snapshots: &[AccountUsage],
    changes: &mut Changes,
) -> Result<Option<String>, ErrorBody> {
    let Some(mt) = store
        .find_team_mission_task_by_task(task_id)
        .map_err(store_error)?
    else {
        return Ok(None);
    };
    if matches!(mt.queue_state.as_str(), "done" | "failed" | "cancelled") {
        return Ok(None);
    }

    let team = selectors::team(store, &mt.team_id)?;
    let now = now_ms();

    // Execute conflict-checked `bring-back` before closing/archiving any ephemeral worker.
    let (bb_status, bb_commit, bb_conflicts) = if outcome == TaskOutcome::Success
        && !mt.read_only
        && mt.branch.is_some()
        && mt.workspace_id.is_some()
    {
        execute_bring_back(store, workspaces, &team, &mt, changes)?
    } else {
        ("skipped".to_owned(), None, None)
    };

    store
        .set_team_mission_task_bring_back(
            &mt.id,
            &bb_status,
            bb_commit.as_deref(),
            bb_conflicts.as_deref(),
            now,
        )
        .map_err(store_error)?;

    let final_queue_state = if outcome == TaskOutcome::Success && bb_status != "conflict" {
        "done"
    } else {
        "failed"
    };
    store
        .update_team_mission_task_queue(&mt.id, final_queue_state, None, None, now)
        .map_err(store_error)?;

    let mut actor_label = mt.role.clone();
    let mut failed_kind: Option<String> = None;
    if let Some(bot_id) = mt.bot_id.as_deref()
        && let Ok(Some(bot)) = store.get_bot(bot_id)
    {
        actor_label = format!("@{}", bot.name);
        failed_kind = Some(bot.kind);
    }

    if let Some(worker_id) = mt.worker_id.as_deref() {
        let worker_row = store.get_team_swarm_worker(worker_id).ok().flatten();
        if let Some(w) = &worker_row {
            actor_label = format!("@{}", w.name);
            failed_kind = Some(w.kind.clone());
        }
        let task_session = store
            .get_task(task_id)
            .ok()
            .flatten()
            .and_then(|t| t.session_id);
        let worker_session = worker_row.and_then(|w| w.session_id);
        let session_ref = task_session.as_deref().or(worker_session.as_deref());
        stop_run(agents, session_ref);
        if let Some(sid) = session_ref {
            let _ = agents.release(sid);
        }
        store
            .set_team_swarm_worker_bring_back(
                worker_id,
                &bb_status,
                bb_commit.as_deref(),
                bb_conflicts.as_deref(),
                now,
            )
            .map_err(store_error)?;
        store
            .update_team_swarm_worker_state(worker_id, "archived", None, None, None, now, Some(now))
            .map_err(store_error)?;
    }

    let mut retried = false;
    if final_queue_state == "failed"
        && bb_status != "conflict"
        && outcome != TaskOutcome::Cancelled
        && let Some(task) = store.get_task(task_id).map_err(store_error)?
    {
        let lang = mission_room_language(store, &team.id, &mt.mission_id, Some(&task.title));
        let failure_detail = extract_task_outcome_detail(Some(agents), &task, None, outcome, lang)
            .or_else(|| task.error.clone())
            .unwrap_or_else(|| match lang {
                RoomLanguage::English => "worker exited without a final result".to_owned(),
                RoomLanguage::Spanish => "el worker terminó sin respuesta final".to_owned(),
            });
        retried = maybe_retry_or_reassign_task(
            store,
            agents,
            workspaces,
            &team,
            &mt,
            &task,
            &actor_label,
            failed_kind.as_deref(),
            &failure_detail,
            usage_snapshots,
            SecretGrant::Withhold("coordinator retry runs without caller secrets"),
            lang,
            changes,
        )?;
    }

    if !retried {
        maybe_close_mission(store, agents, &team, &mt.mission_id, changes)?;
    }
    dispatch_team_lanes(
        store,
        agents,
        workspaces,
        &team.id,
        SecretGrant::Withhold("auto-dispatched lane runs without caller secrets"),
        usage_snapshots,
        changes,
    )?;
    changes.add_task(task_id.to_owned());
    changes.add_team(team.id.clone());
    changes.add_swarm(team.id.clone());
    if let Ok(Some(mission)) = store.get_team_mission(&mt.mission_id)
        && let Some(origin_team_id) = mission.origin_team_id
    {
        changes.add_team(origin_team_id.clone());
        changes.add_swarm(origin_team_id.clone());
        changes.add_room(origin_team_id);
    }
    Ok(Some(team.id))
}

/// Async entry point called by `task_outcome` when a task session settles.
pub(crate) async fn handle_task_outcome_settled(
    state: &AppState,
    task_id: String,
    outcome: TaskOutcome,
) {
    let workspaces = match crate::features::workspace_domain::for_mutation_in(state).await {
        Ok(workspaces) => workspaces,
        Err(error) => {
            tracing::warn!(code = %error.code, "swarm lane dispatch skipped: {}", error.message);
            return;
        }
    };
    let usage = state.usage.cached_snapshots(now_ms());
    let result = super::blocking_state(state, move |store, agents| {
        let mut changes = Changes::default();
        let team_id = on_task_settled(
            store,
            agents,
            &workspaces,
            &task_id,
            outcome,
            &usage,
            &mut changes,
        )?;
        Ok((team_id, changes))
    })
    .await;
    match result {
        Ok((Some(team_id), changes)) => {
            publish_changes(state, &changes);
            if !changes.extra_swarms.iter().any(|id| id == &team_id) {
                state
                    .events
                    .publish(massorca_protocol::methods::events::ChangeEvent {
                        topic: TOPIC_TEAM_SWARM_CHANGED.to_owned(),
                        id: team_id,
                    });
            }
        }
        Ok((None, _)) => {}
        Err(error) => {
            tracing::warn!(code = %error.code, "swarm settle error: {}", error.message);
        }
    }
}

fn manual_bring_back(
    store: &Store,
    workspaces: &Workspaces,
    mt: &TeamMissionTaskRow,
    changes: &mut Changes,
) -> Result<TeamMissionTaskRow, ErrorBody> {
    let team = selectors::team(store, &mt.team_id)?;
    let (status, commit, conflicts) = execute_bring_back(store, workspaces, &team, mt, changes)?;
    let now = now_ms();
    store
        .set_team_mission_task_bring_back(
            &mt.id,
            &status,
            commit.as_deref(),
            conflicts.as_deref(),
            now,
        )
        .map_err(store_error)?;
    if let Some(worker_id) = mt.worker_id.as_deref() {
        store
            .set_team_swarm_worker_bring_back(
                worker_id,
                &status,
                commit.as_deref(),
                conflicts.as_deref(),
                now,
            )
            .map_err(store_error)?;
    }
    if status == "conflict" {
        let parsed: Vec<String> = conflicts
            .as_deref()
            .and_then(|json| serde_json::from_str(json).ok())
            .unwrap_or_default();
        let mut err = ErrorBody::new(
            codes::TEAM_SWARM_BRING_BACK_CONFLICT,
            format!(
                "bring-back merge of {} stopped on conflicts",
                mt.branch.as_deref().unwrap_or("branch")
            ),
        );
        err.data = Some(serde_json::json!({ "paths": parsed }));
        return Err(err);
    }
    store
        .get_team_mission_task(&mt.id)
        .map_err(store_error)?
        .ok_or_else(|| ErrorBody::new(codes::TEAM_MISSION_TASK_NOT_FOUND, "mission task removed"))
}

/// Runs a conflict-checked `--no-ff` merge of a mission task's isolated worktree branch into its linked Git project.
fn execute_bring_back(
    store: &Store,
    workspaces: &Workspaces,
    team: &TeamRow,
    mt: &TeamMissionTaskRow,
    changes: &mut Changes,
) -> Result<(String, Option<String>, Option<String>), ErrorBody> {
    let Some(branch) = mt.branch.as_deref() else {
        return Ok(("skipped".to_owned(), None, None));
    };
    let Some(task_id) = mt.task_id.as_deref() else {
        return Ok(("skipped".to_owned(), None, None));
    };
    let Some(task) = store.get_task(task_id).map_err(store_error)? else {
        return Ok(("skipped".to_owned(), None, None));
    };
    let Some(repo_path) = linked_git_repo_path(store, workspaces, &task)? else {
        return Ok(("skipped".to_owned(), None, None));
    };

    let _gate = bring_back_gate();
    let git = workspaces.git();
    let dir = Path::new(&repo_path);

    let lang = mission_room_language(store, &team.id, &mt.mission_id, Some(&task.title));
    if git
        .operation_in_progress(dir)
        .map_err(|e| ErrorBody::from(DomainError::from(e)))?
        .is_some()
        || git
            .status_dirty(dir)
            .map_err(|e| ErrorBody::from(DomainError::from(e)))?
    {
        let note = match lang {
            RoomLanguage::English => format!(
                "@Coordinator Bring-back deferred for branch `{branch}`: the target repository checkout has uncommitted changes or a git operation in progress."
            ),
            RoomLanguage::Spanish => format!(
                "@Coordinator Bring-back pospuesto para la rama `{branch}`: el repositorio de destino tiene cambios sin confirmar o una operación de git en curso."
            ),
        };
        post_bring_back_note(store, team, note, Some(task.id), changes)?;
        return Ok(("failed".to_owned(), None, None));
    }

    match git
        .merge_no_ff(dir, branch)
        .map_err(|e| ErrorBody::from(DomainError::from(e)))?
    {
        MergeOutcome::Merged { commit } => Ok(("merged".to_owned(), Some(commit), None)),
        MergeOutcome::Conflict { paths } => {
            let conflicts_json = serde_json::to_string(&paths)
                .map_err(|e| ErrorBody::new(codes::INTERNAL, e.to_string()))?;
            let joined = paths.join(", ");
            let note = match lang {
                RoomLanguage::English => format!(
                    "@Coordinator Bring-back conflict merging `{branch}` (merge aborted cleanly). Conflicting paths: {joined}"
                ),
                RoomLanguage::Spanish => format!(
                    "@Coordinator Conflicto de bring-back al fusionar `{branch}` (merge abortado limpiamente). Rutas en conflicto: {joined}"
                ),
            };
            post_bring_back_note(store, team, note, Some(task.id), changes)?;
            Ok(("conflict".to_owned(), None, Some(conflicts_json)))
        }
    }
}

fn post_bring_back_note(
    store: &Store,
    team: &TeamRow,
    text: String,
    task_id: Option<String>,
    changes: &mut Changes,
) -> Result<(), ErrorBody> {
    let coordinator = store
        .get_team_system_role(&team.id, "coordinator")
        .map_err(store_error)?;
    let (id, character) = coordinator
        .map(|role| (Some(role.id), role.character))
        .unwrap_or((None, "hexagon".to_owned()));
    let session_id = task_id
        .as_deref()
        .and_then(|tid| store.get_task(tid).ok().flatten())
        .and_then(|t| t.session_id);
    insert_swarm_board_line(
        store,
        team,
        SwarmSenderKind::Coordinator,
        id,
        "Coordinator",
        &character,
        text,
        task_id,
        false,
        session_id,
    )?;
    changes.add_room(team.id.clone());
    Ok(())
}

fn maybe_close_mission(
    store: &Store,
    agents: &Agents,
    team: &TeamRow,
    mission_id: &str,
    changes: &mut Changes,
) -> Result<(), ErrorBody> {
    let tasks = store
        .list_team_mission_tasks(mission_id)
        .map_err(store_error)?;
    if tasks.is_empty()
        || tasks
            .iter()
            .any(|mt| matches!(mt.queue_state.as_str(), "queued" | "running"))
    {
        return Ok(());
    }
    let any_failed = tasks.iter().any(|mt| {
        mt.queue_state == "failed"
            && !tasks.iter().any(|other| {
                other.id != mt.id && other.role == mt.role && other.queue_state == "done"
            })
    });
    let status = if any_failed { "failed" } else { "completed" };
    let now = now_ms();
    store
        .update_team_mission_status(mission_id, status, "sleeping", now, Some(now))
        .map_err(store_error)?;

    if let Some(mission) = store.get_team_mission(mission_id).map_err(store_error)? {
        let lang = mission_language(
            store,
            &team.id,
            mission.room_message_id.as_deref(),
            Some(&mission.goal),
        );
        let (summary, summary_truncated, summary_session) =
            synthesize_mission_closure(store, agents, lang, status, &mission.title, &tasks);
        let coordinator = store
            .get_team_system_role(&team.id, "coordinator")
            .map_err(store_error)?;
        let (id, character) = coordinator
            .map(|role| (Some(role.id), role.character))
            .unwrap_or((None, "hexagon".to_owned()));
        let closure_session = summary_session.or_else(|| mission.coordinator_session_id.clone());
        insert_swarm_room_line_with_meta(
            store,
            team,
            SwarmSenderKind::Coordinator,
            id.clone(),
            "Coordinator",
            &character,
            summary,
            None,
            SwarmRoomLineMeta {
                channel: super::room::CHANNEL_CONFERENCE,
                truncated: summary_truncated && closure_session.is_some(),
                session_id: closure_session,
                ..SwarmRoomLineMeta::default()
            },
        )?;
        changes.add_room(team.id.clone());
        changes.add_swarm(team.id.clone());
        changes.add_team(team.id.clone());
        for mt in &tasks {
            if let Some(tid) = mt.task_id.as_ref() {
                changes.add_task(tid.clone());
            }
        }

        if let Some(origin_team_id) = mission.origin_team_id.as_deref()
            && let Some(origin_team) = store.get_team(origin_team_id).map_err(store_error)?
        {
            let (return_text, return_truncated, return_session) = format_cross_team_return_summary(
                store,
                agents,
                lang,
                team,
                status,
                &mission.title,
                &tasks,
            );
            let return_sid = return_session.or(mission.coordinator_session_id);
            insert_swarm_room_line_with_meta(
                store,
                &origin_team,
                SwarmSenderKind::Coordinator,
                id,
                "Coordinator",
                &character,
                return_text,
                None,
                SwarmRoomLineMeta {
                    channel: super::room::CHANNEL_CONFERENCE,
                    truncated: return_truncated && return_sid.is_some(),
                    session_id: return_sid,
                    reply_to: mission.origin_room_message_id.clone(),
                    origin_team_id: Some(team.id.clone()),
                    source_team_name: Some(team.name.clone()),
                },
            )?;
            changes.add_room(origin_team.id.clone());
            changes.add_swarm(origin_team.id.clone());
            changes.add_team(origin_team.id);
        }
    }
    Ok(())
}

fn linked_git_repo_path(
    store: &Store,
    workspaces: &Workspaces,
    task: &TaskRow,
) -> Result<Option<String>, ErrorBody> {
    let Some(tp_id) = task.project_id.as_deref() else {
        return Ok(None);
    };
    let Some(tp) = store.get_team_project(tp_id).map_err(store_error)? else {
        return Ok(None);
    };
    let Some(source_id) = tp.source_project_id.as_deref() else {
        return Ok(None);
    };
    let Ok(project) = workspaces.show_project(source_id) else {
        return Ok(None);
    };
    if project.kind == ProjectKind::Git {
        Ok(Some(project.path))
    } else {
        Ok(None)
    }
}

/// Returns a folder key when a writer task targets a non-Git folder (which must serialize 1 writer at a time).
fn non_git_writer_folder_key(
    store: &Store,
    workspaces: &Workspaces,
    team: &TeamRow,
    task: &TaskRow,
) -> Result<Option<String>, ErrorBody> {
    if let Some(tp_id) = task.project_id.as_deref()
        && let Some(tp) = store.get_team_project(tp_id).map_err(store_error)?
        && let Some(source_id) = tp.source_project_id.as_deref()
        && let Ok(project) = workspaces.show_project(source_id)
    {
        return match project.kind {
            ProjectKind::Git => Ok(None),
            ProjectKind::Folder | ProjectKind::Unknown => {
                Ok(Some(format!("project:{}", project.id)))
            }
        };
    }
    Ok(Some(format!("team:{}", team.id)))
}

fn busy_bot_ids(
    store: &Store,
    agents: &Agents,
    team_id: &str,
) -> Result<HashSet<String>, ErrorBody> {
    let mut busy = HashSet::new();
    for mt in store.list_team_queue_tasks(team_id).map_err(store_error)? {
        if let Some(bot_id) = mt.bot_id {
            busy.insert(bot_id);
        }
    }
    for task in store.list_tasks(Some(team_id)).map_err(store_error)? {
        if task.outcome.is_none()
            && task.session_id.is_some()
            && let Some(ref bot_id) = task.bot_id
            && task_state::is_running(&task_state::load(agents, &task)?)
        {
            busy.insert(bot_id.clone());
        }
    }
    Ok(busy)
}

fn pick_free_matching_bot<'a>(
    profiles: &'a [(BotRow, BTreeSet<String>)],
    busy_bots: &HashSet<String>,
    subtask: &PlannedSubtask,
) -> Option<&'a BotRow> {
    let wanted = words_of(&format!("{} {}", subtask.role, subtask.brief));
    if wanted.is_empty() {
        return None;
    }
    profiles
        .iter()
        .filter(|(bot, _)| !busy_bots.contains(&bot.id))
        .map(|(bot, profile)| (wanted.intersection(profile).count(), bot))
        .filter(|(score, _)| *score > 0)
        .min_by(|(left, a), (right, b)| right.cmp(left).then_with(|| a.name.cmp(&b.name)))
        .map(|(_, bot)| bot)
}

fn unique_worker_name(role: &str, index: usize, used: &mut HashSet<String>) -> String {
    let base: String = role
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let base = if base.is_empty() {
        format!("worker-{}", index + 1)
    } else {
        base
    };
    let mut candidate = base.clone();
    let mut suffix = 2usize;
    while used.contains(&candidate.to_ascii_lowercase()) {
        candidate = format!("{base}-{suffix}");
        suffix += 1;
    }
    used.insert(candidate.to_ascii_lowercase());
    candidate
}

fn mission_title(goal: &str) -> String {
    let first = goal
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("Swarm mission")
        .trim();
    if first.chars().count() <= 80 {
        first.to_owned()
    } else {
        let cut: String = first.chars().take(79).collect();
        format!("{}…", cut.trim_end())
    }
}

fn task_title_from_subtask(role: &str, brief: &str) -> String {
    let first = brief
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or(role)
        .trim();
    let combined = format!("[{role}] {first}");
    if combined.chars().count() <= 80 {
        combined
    } else {
        let cut: String = combined.chars().take(79).collect();
        format!("{}…", cut.trim_end())
    }
}

fn mission_language(
    store: &Store,
    team_id: &str,
    room_message_id: Option<&str>,
    fallback_text: Option<&str>,
) -> RoomLanguage {
    if let Some(msg_id) = room_message_id
        && let Ok(Some(msg)) = store.get_team_room_message(msg_id)
    {
        return RoomLanguage::from_text(&msg.text);
    }
    if let Some(text) = fallback_text
        && !text.trim().is_empty()
    {
        let detected = RoomLanguage::from_text(text);
        if detected != RoomLanguage::English {
            return detected;
        }
    }
    RoomLanguage::from_team_room(store, team_id, None)
}

fn mission_room_language(
    store: &Store,
    team_id: &str,
    mission_id: &str,
    fallback_text: Option<&str>,
) -> RoomLanguage {
    let mission = store.get_team_mission(mission_id).ok().flatten();
    let msg_id = mission.as_ref().and_then(|m| m.room_message_id.as_deref());
    let goal = mission.as_ref().map(|m| m.goal.as_str()).or(fallback_text);
    mission_language(store, team_id, msg_id, goal)
}

fn format_mission_started(lang: RoomLanguage, title: &str, assignments: &[String]) -> String {
    let joined = assignments.join("\n- ");
    match lang {
        RoomLanguage::English => {
            format!("Swarm mission started: {title}\nAssignments:\n- {joined}")
        }
        RoomLanguage::Spanish => {
            format!("Misión Swarm iniciada: {title}\nAsignaciones:\n- {joined}")
        }
    }
}

fn format_route_tag(kind: &str, model: Option<&str>, effort: Option<&str>) -> String {
    let mut parts = vec![kind];
    if let Some(m) = model.filter(|s| !s.trim().is_empty()) {
        parts.push(m);
    }
    if let Some(e) = effort.filter(|s| !s.trim().is_empty()) {
        parts.push(e);
    }
    format!(", {}", parts.join("/"))
}

fn cut_brief(text: &str, max_chars: usize) -> String {
    let trimmed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.chars().count() <= max_chars {
        trimmed
    } else {
        let prefix: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{prefix}…")
    }
}

/// Resolves the display name for a mission task attempt's assigned bot or ephemeral worker.
fn resolve_actor_name(
    store: &Store,
    bot_id: Option<&str>,
    worker_id: Option<&str>,
) -> Option<String> {
    if let Some(id) = bot_id
        && let Ok(Some(bot)) = store.get_bot(id)
    {
        return Some(bot.name);
    }
    if let Some(id) = worker_id
        && let Ok(Some(worker)) = store.get_team_swarm_worker(id)
    {
        return Some(worker.name);
    }
    None
}

/// Returns the deduplicated chronological actor chain for attempts matching `(role, brief)` up to `until_mt_id`
/// (or across all matching attempts when `until_mt_id` is `None`).
fn subtask_actor_chain(
    store: &Store,
    mission_tasks: &[TeamMissionTaskRow],
    role: &str,
    brief: &str,
    until_mt_id: Option<&str>,
) -> Vec<String> {
    let mut actors: Vec<String> = Vec::new();
    for mt in mission_tasks {
        if mt.role != role || mt.brief != brief {
            continue;
        }
        if let Some(name) = resolve_actor_name(store, mt.bot_id.as_deref(), mt.worker_id.as_deref())
            && actors.last() != Some(&name)
        {
            actors.push(name);
        }
        if until_mt_id.is_some_and(|id| mt.id == id) {
            break;
        }
    }
    actors
}

/// Returns `Some((initial_actor, current_actor))` ONLY when a Board task belongs to a Swarm mission subtask
/// that was genuinely reassigned after a failed/cancelled attempt by a different initial bot/worker.
pub(super) fn task_reassignment_attribution(
    store: &Store,
    task_id: &str,
) -> Result<Option<(String, String)>, massorca_core_store::StoreError> {
    let Some(mt) = store.find_team_mission_task_by_task(task_id)? else {
        return Ok(None);
    };
    let mission_tasks = store.list_team_mission_tasks(&mt.mission_id)?;
    let has_prior_failure = mission_tasks.iter().any(|earlier| {
        earlier.id != mt.id
            && earlier.role == mt.role
            && earlier.brief == mt.brief
            && matches!(earlier.queue_state.as_str(), "failed" | "cancelled")
    });
    if !has_prior_failure {
        return Ok(None);
    }
    let actors = subtask_actor_chain(store, &mission_tasks, &mt.role, &mt.brief, Some(&mt.id));
    if actors.len() < 2 {
        return Ok(None);
    }
    let initial = actors[0].clone();
    let current = actors.last().cloned().unwrap_or_else(|| initial.clone());
    if initial == current {
        return Ok(None);
    }
    Ok(Some((initial, current)))
}

/// Ensures `subtask.role` is always a functional role (such as `Researcher`, `Implementer`, `Reviewer`) and never
/// leaks another bot's name or system role name onto the assigned bot or Board task title.
pub(super) fn sanitize_subtask_role(
    role: &str,
    brief: &str,
    read_only: bool,
    bots: &[BotRow],
    assigned_bot_id: Option<&str>,
) -> String {
    let mut stripped = role
        .trim()
        .trim_matches(|c| c == '[' || c == ']')
        .trim_start_matches('@')
        .trim();
    if let Some(after_bracket) = role
        .trim()
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .map(|(prefix, rest)| (prefix.trim(), rest.trim()))
        && !after_bracket.1.is_empty()
        && (after_bracket.0.eq_ignore_ascii_case("coordinator")
            || after_bracket.0.eq_ignore_ascii_case("monitor")
            || bots
                .iter()
                .any(|bot| bot.name.eq_ignore_ascii_case(after_bracket.0)))
    {
        stripped = after_bracket.1.trim_start_matches('@').trim();
    }
    if stripped.is_empty()
        || stripped.eq_ignore_ascii_case("coordinator")
        || stripped.eq_ignore_ascii_case("monitor")
    {
        return infer_subtask_role(brief, read_only);
    }
    let matched_bot = bots
        .iter()
        .find(|bot| bot.name.eq_ignore_ascii_case(stripped));
    if let Some(bot) = matched_bot
        && (Some(bot.id.as_str()) != assigned_bot_id || !is_canonical_functional_role(stripped))
    {
        return infer_subtask_role(brief, read_only);
    }
    stripped.to_owned()
}

fn is_canonical_functional_role(role: &str) -> bool {
    matches!(
        role.to_ascii_lowercase().as_str(),
        "researcher"
            | "implementer"
            | "reviewer"
            | "tester"
            | "investigator"
            | "writer"
            | "frontend"
            | "backend"
            | "architect"
            | "analyst"
            | "planner"
            | "verifier"
            | "investigador"
            | "implementador"
            | "revisor"
            | "arquitecto"
            | "analista"
    )
}

/// Builds a concise pass-by-reference final summary to post back into Team A's Conference Room when a delegated
/// mission completes inside Team B (never duplicating subtask walls).
fn format_cross_team_return_summary(
    store: &Store,
    agents: &Agents,
    lang: RoomLanguage,
    team_b: &TeamRow,
    status: &str,
    title: &str,
    tasks: &[TeamMissionTaskRow],
) -> (String, bool, Option<String>) {
    let representative = tasks
        .iter()
        .rev()
        .find(|mt| mt.queue_state == "done")
        .or_else(|| tasks.last())
        .and_then(|mt| mt.task_id.as_deref())
        .and_then(|tid| store.get_task(tid).ok().flatten());

    let mut detail_truncated = false;
    let detail = representative.as_ref().and_then(|task| {
        let outcome = task.outcome.unwrap_or(if status == "completed" {
            TaskOutcome::Success
        } else {
            TaskOutcome::Failure
        });
        if let Some((text, was_cut)) =
            extract_task_outcome_summary(Some(agents), task, None, outcome, lang)
        {
            detail_truncated |= was_cut;
            Some(text)
        } else {
            task.error.clone()
        }
    });

    let rep_session = representative.as_ref().and_then(|t| t.session_id.clone());
    let link_ref = rep_session
        .as_deref()
        .map(|sid| format!(" (session `{sid}`)"))
        .unwrap_or_default();

    let header = match (lang, status) {
        (RoomLanguage::Spanish, "completed") => {
            format!("Completado por {}: {title}{link_ref}", team_b.name)
        }
        (RoomLanguage::Spanish, _) => {
            format!("Falló en {}: {title}{link_ref}", team_b.name)
        }
        (RoomLanguage::English, "completed") => {
            format!("Completed by {}: {title}{link_ref}", team_b.name)
        }
        (RoomLanguage::English, _) => {
            format!("Failed in {}: {title}{link_ref}", team_b.name)
        }
    };

    match detail.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(excerpt) => {
            let (brief, was_cut) = cut_brief_with_flag(excerpt, 360);
            (
                format!("{header}\n\n{brief}"),
                detail_truncated || was_cut,
                rep_session,
            )
        }
        None => (header, false, rep_session),
    }
}

fn format_actor_chain(actors: &[String]) -> Option<String> {
    match actors {
        [] => None,
        [single] => Some(single.clone()),
        many => Some(many.join(" → ")),
    }
}

fn synthesize_mission_closure(
    store: &Store,
    agents: &Agents,
    lang: RoomLanguage,
    status: &str,
    title: &str,
    tasks: &[TeamMissionTaskRow],
) -> (String, bool, Option<String>) {
    // Group retries of the same logical `(role, brief)` subtask in chronological order so Coordinator reports
    // one concise entry per subtask with `initial → completing` attribution and its `session_id` reference.
    let mut groups: Vec<Vec<&TeamMissionTaskRow>> = Vec::new();
    for mt in tasks {
        if let Some(group) = groups
            .iter_mut()
            .find(|g| g[0].role == mt.role && g[0].brief == mt.brief)
        {
            group.push(mt);
        } else {
            groups.push(vec![mt]);
        }
    }

    let done_count = groups
        .iter()
        .filter(|group| group.last().is_some_and(|mt| mt.queue_state == "done"))
        .count();
    let mut lines = vec![format_mission_closed(
        lang,
        status,
        title,
        done_count,
        groups.len(),
    )];
    let mut any_truncated = false;
    let mut truncated_session: Option<String> = None;
    let mut fallback_session: Option<String> = None;

    for group in groups {
        let Some(&mt) = group.last() else {
            continue;
        };
        let Some(task_id) = mt.task_id.as_deref() else {
            continue;
        };
        let Ok(Some(task)) = store.get_task(task_id) else {
            continue;
        };
        if fallback_session.is_none() {
            fallback_session = task.session_id.clone();
        }
        let actors = subtask_actor_chain(store, tasks, &mt.role, &mt.brief, Some(&mt.id));
        let actor_part = format_actor_chain(&actors)
            .map(|a| format!("{a}, "))
            .unwrap_or_default();
        let outcome = task.outcome.unwrap_or(if mt.queue_state == "done" {
            TaskOutcome::Success
        } else {
            TaskOutcome::Failure
        });
        let mut detail_truncated = false;
        let detail = if let Some((text, was_cut)) =
            extract_task_outcome_summary(Some(agents), &task, None, outcome, lang)
        {
            detail_truncated |= was_cut;
            Some(text)
        } else {
            task.error.clone()
        };
        let status_label = match (lang, mt.queue_state.as_str()) {
            (RoomLanguage::Spanish, "done") => "completada",
            (RoomLanguage::Spanish, "failed") => "fallida",
            (RoomLanguage::Spanish, "cancelled") => "cancelada",
            (_, state) => state,
        };
        let session_ref = match task.session_id.as_deref() {
            Some(sid) => format!(", session `{sid}`"),
            None => match lang {
                RoomLanguage::Spanish => format!(", tarea `{}`", task.id),
                RoomLanguage::English => format!(", task `{}`", task.id),
            },
        };
        match detail.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(excerpt) => {
                let (brief, was_cut) = cut_brief_with_flag(excerpt, 180);
                let line_truncated = detail_truncated || was_cut;
                if line_truncated {
                    any_truncated = true;
                    if truncated_session.is_none() {
                        truncated_session = task.session_id.clone();
                    }
                }
                lines.push(format!(
                    "- [{}] ({actor_part}{status_label}{session_ref}): {brief}",
                    mt.role
                ));
            }
            None => lines.push(format!(
                "- [{}] ({actor_part}{status_label}{session_ref})",
                mt.role
            )),
        }
    }
    (
        lines.join("\n"),
        any_truncated,
        truncated_session.or(fallback_session),
    )
}

fn cut_brief_with_flag(text: &str, max_chars: usize) -> (String, bool) {
    let trimmed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.chars().count() <= max_chars {
        (trimmed, false)
    } else {
        let prefix: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        (format!("{prefix}…"), true)
    }
}

/// Complexity, error-impact, verifiability, and ambiguity profile used to route ephemeral Swarm workers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SubtaskTier {
    Simple,
    Balanced,
    Complex,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WorkerRouteChoice {
    pub(super) kind: String,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) tier: SubtaskTier,
}

/// Chooses `(kind, model, effort)` for an ephemeral worker using the shared `agent_routing` selector.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn choose_worker_route(
    available_kinds: &[AgentKind],
    coordinator: &TeamSystemRoleRow,
    usage_snapshots: &[AccountUsage],
    subtask: &PlannedSubtask,
    exclude_kinds: &[&str],
    now: i64,
) -> WorkerRouteChoice {
    let empty_loads = HashMap::new();
    let routed = crate::features::agent_routing::route_swarm_worker_views(
        available_kinds,
        Some(&subtask.role),
        &subtask.brief,
        subtask.read_only,
        &coordinator.kind,
        coordinator.model.as_deref(),
        coordinator.effort.as_deref(),
        usage_snapshots,
        now,
        &empty_loads,
        exclude_kinds,
    );
    let tier = match routed.tier {
        crate::features::agent_routing::TaskTier::Lightweight => SubtaskTier::Simple,
        crate::features::agent_routing::TaskTier::Balanced => SubtaskTier::Balanced,
        crate::features::agent_routing::TaskTier::Heavy => SubtaskTier::Complex,
    };
    WorkerRouteChoice {
        kind: routed.kind,
        model: routed.model,
        effort: routed.effort,
        tier,
    }
}

/// Attempts one Coordinator retry/reassignment onto an alternative healthy worker/bot when a task fails.
#[expect(
    clippy::too_many_arguments,
    reason = "re-enqueues replacement task across store, agents, workspaces, usage telemetry, and room"
)]
fn maybe_retry_or_reassign_task(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    team: &TeamRow,
    failed_mt: &TeamMissionTaskRow,
    failed_task: &TaskRow,
    failed_actor_label: &str,
    failed_kind: Option<&str>,
    failure_detail: &str,
    usage_snapshots: &[AccountUsage],
    grant: SecretGrant,
    lang: RoomLanguage,
    changes: &mut Changes,
) -> Result<bool, ErrorBody> {
    let mission_tasks = store
        .list_team_mission_tasks(&failed_mt.mission_id)
        .map_err(store_error)?;
    let prior_attempts = mission_tasks
        .iter()
        .filter(|mt| mt.role == failed_mt.role && mt.brief == failed_mt.brief)
        .count();
    if prior_attempts >= MAX_SUBTASK_ATTEMPTS {
        return Ok(false);
    }

    let available_kinds = agents.kinds().kinds;
    let installed_count = available_kinds
        .iter()
        .filter(|k| {
            k.installed && k.package.state == PackageState::Enabled && k.problems.is_empty()
        })
        .count();
    let bots = store.list_bots(&team.id).map_err(store_error)?;
    let busy_bots = busy_bot_ids(store, agents, &team.id)?;
    let skills = store.team_bot_skills(&team.id).map_err(store_error)?;
    let bot_profiles: Vec<(BotRow, BTreeSet<String>)> = bots
        .iter()
        .filter(|b| Some(b.id.as_str()) != failed_mt.bot_id.as_deref())
        .map(|b| {
            let words = profile_words(b, &skills);
            (b.clone(), words)
        })
        .collect();
    let subtask = PlannedSubtask {
        role: failed_mt.role.clone(),
        brief: failed_mt.brief.clone(),
        read_only: failed_mt.read_only,
    };
    let free_alt_bot = pick_free_matching_bot(&bot_profiles, &busy_bots, &subtask);
    let exclude: Vec<&str> = failed_kind.into_iter().collect();
    let has_alt_kind = available_kinds.iter().any(|k| {
        k.installed
            && k.package.state == PackageState::Enabled
            && k.problems.is_empty()
            && !exclude.iter().any(|ex| ex.eq_ignore_ascii_case(&k.id))
    });
    if free_alt_bot.is_none() && installed_count == 0 && !has_alt_kind {
        // No installed CLI or alternative bot exists in this environment to recover from failure.
        return Ok(false);
    }

    let coordinator = store
        .get_team_system_role(&team.id, "coordinator")
        .map_err(store_error)?
        .ok_or_else(|| ErrorBody::new(codes::INTERNAL, "coordinator missing"))?;
    let now = now_ms();
    let mut used_worker_names: HashSet<String> =
        bots.iter().map(|b| b.name.to_ascii_lowercase()).collect();
    let existing_workers = store
        .list_team_swarm_workers(&team.id, Some(&failed_mt.mission_id), true)
        .map_err(store_error)?;
    for w in &existing_workers {
        used_worker_names.insert(w.name.to_ascii_lowercase());
    }

    let (assigned_bot_id, worker_row, replacement_mention) = match free_alt_bot {
        Some(bot) => (Some(bot.id.clone()), None, format!("@{}", bot.name)),
        None => {
            let team_projects = store.list_team_projects(&team.id).map_err(store_error)?;
            let source_project_id = failed_task.project_id.as_deref().and_then(|tp_id| {
                team_projects
                    .iter()
                    .find(|tp| tp.id == tp_id)
                    .and_then(|tp| tp.source_project_id.as_deref())
            });
            let batch_loads = agents.live_kind_counts();
            let route = crate::features::agent_routing::route_swarm_worker(
                agents,
                store,
                source_project_id,
                &failed_mt.role,
                &failed_mt.brief,
                failed_mt.read_only,
                &coordinator.kind,
                coordinator.model.as_deref(),
                coordinator.effort.as_deref(),
                usage_snapshots,
                now,
                &batch_loads,
                &exclude,
            )?;
            let idx = existing_workers.len();
            let worker_name = unique_worker_name(&failed_mt.role, idx, &mut used_worker_names);
            let character = next_worker_character(idx).to_owned();
            let mention = format!("@{worker_name}");
            let worker = TeamSwarmWorkerRow {
                id: new_id(),
                team_id: team.id.clone(),
                mission_id: failed_mt.mission_id.clone(),
                name: worker_name,
                role: failed_mt.role.clone(),
                brief: failed_mt.brief.clone(),
                character,
                kind: route.kind,
                model: route.model,
                effort: route.effort,
                read_only: failed_mt.read_only,
                status: "queued".to_owned(),
                task_id: None,
                session_id: None,
                workspace_id: None,
                branch: None,
                bring_back_status: None,
                bring_back_commit: None,
                bring_back_conflicts: None,
                created_at: now,
                updated_at: now,
                closed_at: None,
            };
            (None, Some(worker), mention)
        }
    };

    let prior_actors = subtask_actor_chain(
        store,
        &mission_tasks,
        &failed_mt.role,
        &failed_mt.brief,
        Some(&failed_mt.id),
    );
    let initial_actor = prior_actors
        .first()
        .map(String::as_str)
        .unwrap_or_else(|| failed_actor_label.trim_start_matches('@'));
    let replacement_name = replacement_mention.trim_start_matches('@');
    let failed_ref = failed_task
        .session_id
        .as_deref()
        .map(|sid| format!("session `{sid}`"))
        .unwrap_or_else(|| format!("task `{}`", failed_task.id));
    let attribution_line = if initial_actor == replacement_name {
        String::new()
    } else {
        match lang {
            RoomLanguage::English => {
                format!("\nAssigned: {initial_actor} · Reassigned to: {replacement_name}")
            }
            RoomLanguage::Spanish => {
                format!("\nAsignado: {initial_actor} · Reasignado a: {replacement_name}")
            }
        }
    };
    let retry_body = match lang {
        RoomLanguage::English => format!(
            "{}\n\nPrevious attempt by {failed_actor_label} ({failed_ref}) failed: {}{attribution_line}",
            failed_mt.brief,
            cut_brief(failure_detail, 220)
        ),
        RoomLanguage::Spanish => format!(
            "{}\n\nEl intento anterior de {failed_actor_label} ({failed_ref}) falló: {}{attribution_line}",
            failed_mt.brief,
            cut_brief(failure_detail, 220)
        ),
    };

    let task_row = new_task_row(
        store,
        TaskCreateParams {
            team: team.id.clone(),
            title: task_title_from_subtask(&failed_mt.role, &failed_mt.brief),
            body: Some(retry_body),
            bot: assigned_bot_id.clone(),
            project: failed_task.project_id.clone(),
            origin: Some(ProtocolTaskOrigin::Room),
        },
    )?;
    store.insert_task(&task_row).map_err(store_error)?;
    changes.add_task(task_row.id.clone());

    let worker_id = if let Some(mut worker) = worker_row {
        worker.task_id = Some(task_row.id.clone());
        store
            .insert_team_swarm_worker(&worker)
            .map_err(store_error)?;
        Some(worker.id)
    } else {
        None
    };

    let queue_position = store
        .next_team_queue_position(&team.id)
        .map_err(store_error)?;
    let retry_mt = TeamMissionTaskRow {
        id: new_id(),
        mission_id: failed_mt.mission_id.clone(),
        team_id: team.id.clone(),
        task_id: Some(task_row.id),
        bot_id: assigned_bot_id,
        worker_id,
        role: failed_mt.role.clone(),
        brief: failed_mt.brief.clone(),
        read_only: failed_mt.read_only,
        queue_state: "queued".to_owned(),
        queue_position,
        workspace_id: None,
        branch: None,
        bring_back_status: None,
        bring_back_commit: None,
        bring_back_conflicts: None,
        created_at: now,
        updated_at: now,
    };
    store
        .insert_team_mission_task(&retry_mt)
        .map_err(store_error)?;

    let (brief, notice_truncated) = cut_brief_with_flag(failure_detail, 180);
    let notice = match lang {
        RoomLanguage::English => format!(
            "{replacement_mention} Reassigning `{}` after {failed_actor_label} failed ({brief}).",
            failed_mt.role
        ),
        RoomLanguage::Spanish => format!(
            "{replacement_mention} Reasignando `{}` tras el fallo de {failed_actor_label} ({brief}).",
            failed_mt.role
        ),
    };
    insert_swarm_board_line(
        store,
        team,
        SwarmSenderKind::Coordinator,
        Some(coordinator.id),
        "Coordinator",
        &coordinator.character,
        notice,
        None,
        notice_truncated && failed_task.session_id.is_some(),
        failed_task.session_id.clone(),
    )?;
    changes.add_room(team.id.clone());

    let _ = workspaces;
    let _ = grant;
    Ok(true)
}

/// Handles peer-to-peer `@<peer>` handoffs and `@Coordinator [blocked]` messages posted by an active agent
/// run in the Conference Room without routing every peer hop through Coordinator.
#[expect(
    clippy::too_many_arguments,
    reason = "dispatches Conference Room peer handoffs across store, agents, workspaces, team, and event deltas"
)]
pub(super) fn dispatch_peer_handoff(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    team: &TeamRow,
    sender_session: &str,
    posted_line: &massorca_core_store::TeamRoomMessageRow,
    grant: SecretGrant,
    changes: &mut Changes,
) -> Result<bool, ErrorBody> {
    let bots = store.list_bots(&team.id).map_err(store_error)?;
    let active_missions = store
        .list_team_missions(&team.id, false)
        .map_err(store_error)?;
    let active_mission = active_missions.first();
    let workers = match active_mission {
        Some(m) => store
            .list_team_swarm_workers(&team.id, Some(&m.id), false)
            .map_err(store_error)?,
        None => Vec::new(),
    };

    let sender_task = store
        .find_task_by_session(sender_session)
        .map_err(store_error)?
        .filter(|t| t.team_id == team.id);
    let sender_worker = store
        .find_team_swarm_worker_by_session(sender_session)
        .map_err(store_error)?
        .filter(|w| w.team_id == team.id);
    let sender_bot_id = sender_task.as_ref().and_then(|t| t.bot_id.as_deref());
    let sender_worker_id = sender_worker.as_ref().map(|w| w.id.as_str());
    let sender_label = sender_worker
        .as_ref()
        .map(|w| format!("@{}", w.name))
        .or_else(|| {
            sender_bot_id
                .and_then(|id| bots.iter().find(|b| b.id == id))
                .map(|b| format!("@{}", b.name))
        })
        .unwrap_or_else(|| "@peer".to_owned());

    let lower = posted_line.text.to_ascii_lowercase();
    let mut wake_monitor = false;

    // 1. Direct peer-to-peer @<peer> handoff (bypassing Coordinator).
    let mut handoff_count = 0usize;
    if let Some(m) = active_mission {
        let tasks = store.list_team_mission_tasks(&m.id).map_err(store_error)?;
        handoff_count = tasks
            .iter()
            .filter(|mt| mt.role.starts_with("Handoff:") || mt.brief.starts_with("[peer-handoff]"))
            .count();
    }
    if handoff_count < MAX_PEER_HANDOFFS {
        // Match bots first, then active/known workers in the active mission.
        for bot in &bots {
            if Some(bot.id.as_str()) == sender_bot_id {
                continue;
            }
            if !mentions_target(&posted_line.text, &bot.name) {
                continue;
            }
            let handoff_prompt =
                format_peer_handoff_prompt(&sender_label, sender_session, posted_line);
            if deliver_to_running_bot(store, agents, &team.id, &bot.id, &handoff_prompt)? {
                continue;
            }
            if let Some(mission) = active_mission {
                let task_row = new_task_row(
                    store,
                    TaskCreateParams {
                        team: team.id.clone(),
                        title: task_title_from_subtask(
                            &format!("Handoff:{}", bot.name),
                            &posted_line.text,
                        ),
                        body: Some(format!("[peer-handoff] {handoff_prompt}")),
                        bot: Some(bot.id.clone()),
                        project: sender_task.as_ref().and_then(|t| t.project_id.clone()),
                        origin: Some(ProtocolTaskOrigin::Room),
                    },
                )?;
                store.insert_task(&task_row).map_err(store_error)?;
                changes.add_task(task_row.id.clone());
                let queue_position = store
                    .next_team_queue_position(&team.id)
                    .map_err(store_error)?;
                let now = now_ms();
                let mt = TeamMissionTaskRow {
                    id: new_id(),
                    mission_id: mission.id.clone(),
                    team_id: team.id.clone(),
                    task_id: Some(task_row.id),
                    bot_id: Some(bot.id.clone()),
                    worker_id: None,
                    role: format!("Handoff:{}", bot.name),
                    brief: format!("[peer-handoff] {handoff_prompt}"),
                    read_only: false,
                    queue_state: "queued".to_owned(),
                    queue_position,
                    workspace_id: None,
                    branch: None,
                    bring_back_status: None,
                    bring_back_commit: None,
                    bring_back_conflicts: None,
                    created_at: now,
                    updated_at: now,
                };
                store.insert_team_mission_task(&mt).map_err(store_error)?;
                wake_monitor = true;
            } else {
                let req = format!("team.peer_handoff:{}:{}", posted_line.id, bot.id);
                let _ = start_reply_run(
                    store,
                    agents,
                    workspaces,
                    team,
                    bot,
                    handoff_prompt,
                    &req,
                    grant,
                    changes,
                );
            }
        }

        for worker in &workers {
            if Some(worker.id.as_str()) == sender_worker_id {
                continue;
            }
            if !mentions_target(&posted_line.text, &worker.name) {
                continue;
            }
            let handoff_prompt =
                format_peer_handoff_prompt(&sender_label, sender_session, posted_line);
            if let Some(ws_session) = worker.session_id.as_deref()
                && agents.show(ws_session).ok().is_some_and(|s| {
                    s.execution.state
                        != massorca_protocol::methods::terminals::TerminalState::Exited
                })
                && agents.prompt(ws_session, &handoff_prompt, false).is_ok()
            {
                continue;
            }
            if let Some(mission) = active_mission {
                let now = now_ms();
                let task_row = new_task_row(
                    store,
                    TaskCreateParams {
                        team: team.id.clone(),
                        title: task_title_from_subtask(
                            &format!("Handoff:{}", worker.name),
                            &posted_line.text,
                        ),
                        body: Some(format!("[peer-handoff] {handoff_prompt}")),
                        bot: None,
                        project: sender_task.as_ref().and_then(|t| t.project_id.clone()),
                        origin: Some(ProtocolTaskOrigin::Room),
                    },
                )?;
                store.insert_task(&task_row).map_err(store_error)?;
                changes.add_task(task_row.id.clone());
                let queue_position = store
                    .next_team_queue_position(&team.id)
                    .map_err(store_error)?;
                let mt = TeamMissionTaskRow {
                    id: new_id(),
                    mission_id: mission.id.clone(),
                    team_id: team.id.clone(),
                    task_id: Some(task_row.id),
                    bot_id: None,
                    worker_id: Some(worker.id.clone()),
                    role: format!("Handoff:{}", worker.name),
                    brief: format!("[peer-handoff] {handoff_prompt}"),
                    read_only: worker.read_only,
                    queue_state: "queued".to_owned(),
                    queue_position,
                    workspace_id: None,
                    branch: None,
                    bring_back_status: None,
                    bring_back_commit: None,
                    bring_back_conflicts: None,
                    created_at: now,
                    updated_at: now,
                };
                store.insert_team_mission_task(&mt).map_err(store_error)?;
                wake_monitor = true;
            }
        }
    }

    if wake_monitor {
        dispatch_team_lanes(store, agents, workspaces, &team.id, grant, &[], changes)?;
        changes.add_team(team.id.clone());
        changes.add_swarm(team.id.clone());
    }

    // 2. Escalation to @Coordinator on [blocked]: acknowledge cleanly in the room language.
    if super::swarm_route::mentions_coordinator(&posted_line.text) && lower.contains("[blocked]") {
        ensure_defaults(store, &team.id, now_ms())?;
        if let Some(coordinator) = store
            .get_team_system_role(&team.id, "coordinator")
            .map_err(store_error)?
        {
            let lang = RoomLanguage::from_text(&posted_line.text);
            let (brief, truncated) = cut_brief_with_flag(&posted_line.text, 180);
            let reply = match lang {
                RoomLanguage::English => format!(
                    "{sender_label} Blocker logged by Coordinator; reviewing escalation: {brief}"
                ),
                RoomLanguage::Spanish => format!(
                    "{sender_label} Bloqueo registrado por Coordinator; revisando escalación: {brief}"
                ),
            };
            insert_swarm_board_line(
                store,
                team,
                SwarmSenderKind::Coordinator,
                Some(coordinator.id),
                "Coordinator",
                &coordinator.character,
                reply,
                posted_line.task_id.clone(),
                truncated,
                Some(sender_session.to_owned()),
            )?;
            changes.add_room(team.id.clone());
        }
    }

    Ok(wake_monitor)
}

fn format_peer_handoff_prompt(
    sender_label: &str,
    sender_session: &str,
    posted_line: &massorca_core_store::TeamRoomMessageRow,
) -> String {
    let summary = cut_brief(&posted_line.text, 400);
    if posted_line.text.chars().count() <= 400 {
        format!("Peer handoff from {sender_label} (session `{sender_session}`): {summary}")
    } else {
        format!(
            "Peer handoff from {sender_label} (session `{sender_session}`, msg `{}`): {summary} [Full output in session `{sender_session}`]",
            posted_line.id
        )
    }
}

fn deliver_to_running_bot(
    store: &Store,
    agents: &Agents,
    team_id: &str,
    bot_id: &str,
    prompt: &str,
) -> Result<bool, ErrorBody> {
    for task in store.list_tasks(Some(team_id)).map_err(store_error)? {
        if task.outcome.is_none()
            && task.bot_id.as_deref() == Some(bot_id)
            && let Some(session_id) = task.session_id.as_deref()
            && task_state::is_running(&task_state::load(agents, &task)?)
            && agents.prompt(session_id, prompt, false).is_ok()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn mentions_target(text: &str, name: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let needle = format!("@{}", name.to_ascii_lowercase());
    lower.match_indices(&needle).any(|(at, _)| {
        let before = lower[..at].chars().next_back();
        let after = lower[at + needle.len()..].chars().next();
        before.is_none_or(|c| !c.is_alphanumeric())
            && after.is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '-')
    })
}

fn format_mission_closed(
    lang: RoomLanguage,
    status: &str,
    title: &str,
    done_count: usize,
    total_count: usize,
) -> String {
    match lang {
        RoomLanguage::English => {
            format!(
                "Swarm mission {status}: {title} ({done_count}/{total_count} subtasks completed)."
            )
        }
        RoomLanguage::Spanish => {
            let status_es = match status {
                "completed" => "completada",
                "failed" => "fallida",
                "cancelled" => "cancelada",
                other => other,
            };
            format!(
                "Misión Swarm {status_es}: {title} ({done_count}/{total_count} subtareas completadas)."
            )
        }
    }
}

fn format_start_failure(
    lang: RoomLanguage,
    actor_label: &str,
    title: &str,
    error_message: &str,
) -> String {
    match lang {
        RoomLanguage::English => {
            format!("Could not start {actor_label} on \"{title}\": {error_message}")
        }
        RoomLanguage::Spanish => {
            format!("No pude iniciar a {actor_label} en \"{title}\": {error_message}")
        }
    }
}

pub(super) fn project_id_for_brief(
    brief: &str,
    projects: &[massorca_core_store::TeamProjectRow],
) -> Option<String> {
    let lower = brief.to_ascii_lowercase();
    let mut best: Option<(usize, String)> = None;
    for tp in projects {
        let needle = format!("@project:{}", tp.name.to_ascii_lowercase());
        let mut search_from = 0usize;
        while let Some(offset) = lower[search_from..].find(&needle) {
            let end = search_from + offset + needle.len();
            let boundary_ok = lower[end..]
                .chars()
                .next()
                .is_none_or(|ch| !ch.is_alphanumeric() && ch != '_' && ch != '-');
            if boundary_ok && best.as_ref().is_none_or(|(len, _)| needle.len() > *len) {
                best = Some((needle.len(), tp.id.clone()));
            }
            search_from = end;
        }
    }
    best.map(|(_, id)| id)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use massorca_core_store::TeamProjectRow;

    use super::*;

    #[test]
    fn resolves_project_mention_from_subtask_brief_with_boundary_check() {
        let projects = vec![
            TeamProjectRow {
                id: "tp-du".to_owned(),
                team_id: "t1".to_owned(),
                name: "du".to_owned(),
                goal: String::new(),
                brief: String::new(),
                source_project_id: Some("p-du".to_owned()),
                code_source: None,
                archived_at: None,
                created_at: 1,
            },
            TeamProjectRow {
                id: "tp-duwest".to_owned(),
                team_id: "t1".to_owned(),
                name: "duwest".to_owned(),
                goal: String::new(),
                brief: String::new(),
                source_project_id: Some("p-duwest".to_owned()),
                code_source: None,
                archived_at: None,
                created_at: 2,
            },
        ];
        assert_eq!(
            project_id_for_brief("Inspect @project:duwest logs", &projects).as_deref(),
            Some("tp-duwest")
        );
        assert_eq!(
            project_id_for_brief("Inspect @project:DUWEST.", &projects).as_deref(),
            Some("tp-duwest")
        );
        assert_eq!(
            project_id_for_brief("Inspect @project:unknown", &projects),
            None
        );
    }

    #[test]
    fn localized_mission_messages_match_spanish_and_english() {
        let en = format_mission_started(
            RoomLanguage::English,
            "Fix bug",
            &["Reviewer (ephemeral: javier)".to_owned()],
        );
        assert!(en.starts_with("Swarm mission started: Fix bug"));

        let es = format_mission_started(
            RoomLanguage::Spanish,
            "Revisar repo",
            &["Reviewer (efímero: javier)".to_owned()],
        );
        assert!(es.starts_with("Misión Swarm iniciada: Revisar repo"));
        assert!(es.contains("Asignaciones:"));

        let err_es = format_start_failure(
            RoomLanguage::Spanish,
            "@Javier",
            "Revisar duwest",
            "missing binary",
        );
        assert!(err_es.contains("No pude iniciar a @Javier"));
        assert!(err_es.contains("missing binary"));
    }

    fn fake_kind(id: &str, models: &[(&str, &[&str])], installed: bool) -> AgentKind {
        use massorca_protocol::methods::agents::{
            KindCredentials, KindEffort, KindEffortLevel, KindModel, KindModelChoice, KindPackage,
            StatusMechanism,
        };
        AgentKind {
            id: id.to_owned(),
            name: id.to_owned(),
            icon: id.to_owned(),
            description: None,
            owner: "core".to_owned(),
            installed,
            detected: installed,
            program_path: installed.then(|| format!("/usr/bin/{id}")),
            package: KindPackage {
                state: PackageState::Enabled,
                id: None,
                version: None,
            },
            resumable: true,
            status_mechanism: StatusMechanism::None,
            credentials: KindCredentials {
                supported: false,
                imported: false,
                sign_in: None,
            },
            problems: Vec::new(),
            permission_modes: Vec::new(),
            default_permission_mode: None,
            chat: None,
            model: Some(KindModel {
                choices: models
                    .iter()
                    .enumerate()
                    .map(|(i, (m, efforts))| KindModelChoice {
                        id: (*m).to_owned(),
                        label: (*m).to_owned(),
                        default: i == 0,
                        efforts: Some(efforts.iter().map(|e| (*e).to_owned()).collect()),
                        fast: false,
                        variants: Vec::new(),
                        default_effort: None,
                    })
                    .collect(),
                listing: None,
            }),
            effort: Some(KindEffort {
                levels: ["low", "medium", "high"]
                    .iter()
                    .map(|id| KindEffortLevel {
                        id: (*id).to_owned(),
                        label: (*id).to_owned(),
                    })
                    .collect(),
                default: Some("medium".to_owned()),
            }),
            fast: None,
        }
    }

    fn fake_usage(kind: &str, pct: f64, limited: bool, resets_at_ms: i64) -> AccountUsage {
        use massorca_protocol::methods::usage::{
            HOST_ACCOUNT, UsageState, UsageWindow, WindowKind,
        };
        AccountUsage {
            kind: kind.to_owned(),
            account: HOST_ACCOUNT.to_owned(),
            label: "host".to_owned(),
            state: UsageState::Ok,
            windows: vec![UsageWindow {
                window: WindowKind::Session,
                name: None,
                window_minutes: Some(300),
                used_percent: Some(pct),
                started_at_ms: None,
                resets_at_ms: Some(resets_at_ms),
                tokens: None,
                limited,
            }],
            windows_read_at_ms: Some(1_000),
            ..AccountUsage::default()
        }
    }

    #[test]
    fn worker_routing_uses_live_usage_and_subtask_profile_instead_of_cloning_coordinator() {
        let coordinator = TeamSystemRoleRow {
            id: "coord-1".to_owned(),
            team_id: "t1".to_owned(),
            role: "coordinator".to_owned(),
            character: "hexagon".to_owned(),
            kind: "claude".to_owned(),
            model: Some("claude-opus-4-6".to_owned()),
            effort: Some("high".to_owned()),
            enabled: true,
            created_at: 1,
            updated_at: 1,
        };
        let kinds = vec![
            fake_kind(
                "claude",
                &[
                    ("claude-opus-4-6", &["low", "medium", "high"]),
                    ("claude-haiku-4-5", &["low", "medium"]),
                ],
                true,
            ),
            fake_kind(
                "codex",
                &[
                    ("gpt-6.2-astra", &["low", "medium", "high"]),
                    ("gpt-6-luna", &["low", "medium"]),
                ],
                true,
            ),
        ];

        // When claude is near-limit (95% limited), routing picks healthy codex,
        // and picks fast/low for read-only vs strong/high for complex architecture/security.
        let usage = vec![
            fake_usage("claude", 95.0, true, 50_000),
            fake_usage("codex", 15.0, false, 90_000),
        ];
        let simple = PlannedSubtask {
            role: "Reviewer".to_owned(),
            brief: "Check README docs and status quickly".to_owned(),
            read_only: true,
        };
        let simple_choice = choose_worker_route(&kinds, &coordinator, &usage, &simple, &[], 2_000);
        assert_eq!(simple_choice.kind, "codex");
        assert_eq!(simple_choice.model.as_deref(), Some("gpt-6-luna"));
        assert_eq!(simple_choice.effort.as_deref(), Some("low"));
        assert_eq!(simple_choice.tier, SubtaskTier::Simple);

        let complex = PlannedSubtask {
            role: "Security Architect".to_owned(),
            brief: "Investigate auth concurrency deadlock and design schema migration".to_owned(),
            read_only: false,
        };
        let complex_choice =
            choose_worker_route(&kinds, &coordinator, &usage, &complex, &[], 2_000);
        assert_eq!(complex_choice.kind, "codex");
        assert_eq!(complex_choice.model.as_deref(), Some("gpt-6.2-astra"));
        assert_eq!(complex_choice.effort.as_deref(), Some("high"));
        assert_eq!(complex_choice.tier, SubtaskTier::Complex);

        // When claude is healthy (20% used) and codex is exhausted (92%), simple vs complex choose distinct claude models/efforts.
        let flipped_usage = vec![
            fake_usage("claude", 20.0, false, 50_000),
            fake_usage("codex", 92.0, false, 90_000),
        ];
        let simple_claude =
            choose_worker_route(&kinds, &coordinator, &flipped_usage, &simple, &[], 2_000);
        assert_eq!(simple_claude.kind, "claude");
        assert_eq!(simple_claude.model.as_deref(), Some("claude-haiku-4-5"));
        assert_eq!(simple_claude.effort.as_deref(), Some("low"));
    }

    fn agents_with_fake_claude(store: &Store, workspaces: &Arc<Workspaces>, root: &Path) -> Agents {
        let bin_dir = root.join("bin");
        std::fs::create_dir_all(&bin_dir).expect("bin dir");
        #[cfg(windows)]
        {
            std::fs::write(
                bin_dir.join("claude.cmd"),
                "@echo off\r\npowershell -NoProfile -Command \"Start-Sleep -Seconds 2\"\r\n",
            )
            .expect("claude.cmd");
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let script = bin_dir.join("claude");
            std::fs::write(&script, "#!/bin/sh\nsleep 2\n").expect("claude.sh");
            let mut perms = std::fs::metadata(&script).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&script, perms).unwrap();
        }
        Agents::new(massorca_core_agents::AgentsConfig {
            store: store.clone(),
            terminals: massorca_core_terminal::TerminalBackend::Embedded(
                massorca_core_terminal::TerminalManager::new(
                    massorca_core_terminal::ManagerConfig::new(
                        massorca_core_terminal::shell::EnvSnapshot::current(),
                        "test",
                    ),
                ),
            ),
            workspaces: Arc::clone(workspaces),
            profile_dir: root.join("profile"),
            massorca_bin: std::path::PathBuf::from("massorca"),
            conversations_default: root.join("conversations"),
            env_provider: None,
            kind_packages: Arc::new(massorca_core_agents::BuiltInPackages),
            vendor_env: None,
            vendor_search: massorca_core_agents::VendorSearch::fixed(
                massorca_core_agents::SearchEnv {
                    path: Some(bin_dir.into_os_string()),
                    pathext: Some(".CMD;.BAT;.EXE;.COM".to_owned()),
                },
            ),
            kind_settings: Some(massorca_core_agents::KindSettingsStore::in_memory()),
        })
    }

    #[test]
    fn peer_handoff_wakes_mentioned_worker_directly_without_coordinator() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("store");
        let workspaces = Arc::new(Workspaces::new(
            store.clone(),
            massorca_core_git::Git::with_binary("git"),
            dir.path().join("ws"),
        ));
        let agents = agents_with_fake_claude(&store, &workspaces, dir.path());

        let team = TeamRow {
            id: new_id(),
            name: "p2p-team".to_owned(),
            purpose: String::new(),
            character: "hexagon".to_owned(),
            access: "full".to_owned(),
            workspaces: false,
            created_at: 1_000,
        };
        store.insert_team(&team).unwrap();
        ensure_defaults(&store, &team.id, 1_000).unwrap();

        let mission = TeamMissionRow {
            id: new_id(),
            team_id: team.id.clone(),
            room_message_id: None,
            title: "Peer handoff mission".to_owned(),
            goal: "Implement and verify".to_owned(),
            status: "active".to_owned(),
            coordinator_session_id: None,
            monitor_state: "awake".to_owned(),
            monitor_last_check_at: None,
            origin_team_id: None,
            origin_room_message_id: None,
            created_at: 1_000,
            updated_at: 1_000,
            closed_at: None,
        };
        store.insert_team_mission(&mission).unwrap();

        let impl_task = new_task_row(
            &store,
            TaskCreateParams {
                team: team.id.clone(),
                title: "Implement feature".to_owned(),
                body: None,
                bot: None,
                project: None,
                origin: Some(ProtocolTaskOrigin::Room),
            },
        )
        .unwrap();
        store.insert_task(&impl_task).unwrap();
        store
            .link_task_session(&impl_task.id, "sess-impl", 1_000)
            .unwrap();

        let worker_a = TeamSwarmWorkerRow {
            id: new_id(),
            team_id: team.id.clone(),
            mission_id: mission.id.clone(),
            name: "worker-a".to_owned(),
            role: "Implementer".to_owned(),
            brief: "Code".to_owned(),
            character: "square".to_owned(),
            kind: "claude".to_owned(),
            model: None,
            effort: None,
            read_only: false,
            status: "running".to_owned(),
            task_id: Some(impl_task.id.clone()),
            session_id: Some("sess-impl".to_owned()),
            workspace_id: None,
            branch: None,
            bring_back_status: None,
            bring_back_commit: None,
            bring_back_conflicts: None,
            created_at: 1_000,
            updated_at: 1_000,
            closed_at: None,
        };
        let worker_b = TeamSwarmWorkerRow {
            id: new_id(),
            team_id: team.id.clone(),
            mission_id: mission.id.clone(),
            name: "worker-b".to_owned(),
            role: "Verifier".to_owned(),
            brief: "Verify".to_owned(),
            character: "circle".to_owned(),
            kind: "claude".to_owned(),
            model: None,
            effort: None,
            read_only: true,
            status: "queued".to_owned(),
            task_id: None,
            session_id: None,
            workspace_id: None,
            branch: None,
            bring_back_status: None,
            bring_back_commit: None,
            bring_back_conflicts: None,
            created_at: 1_001,
            updated_at: 1_001,
            closed_at: None,
        };
        store.insert_team_swarm_worker(&worker_a).unwrap();
        store.insert_team_swarm_worker(&worker_b).unwrap();

        let posted_line = massorca_core_store::TeamRoomMessageRow {
            id: new_id(),
            team_id: team.id.clone(),
            author: "bot".to_owned(),
            bot_id: None,
            text: "@worker-b please verify the parser fix".to_owned(),
            task_id: Some(impl_task.id),
            routine_id: None,
            card: None,
            card_answer: None,
            reply_to: None,
            reply_bot_id: None,
            reply_session: None,
            reply_state: None,
            origin_team_id: None,
            source_team_name: None,
            channel: super::super::room::CHANNEL_SWARM_BOARD.to_owned(),
            truncated: false,
            session_id: Some("sess-impl".to_owned()),
            created_at: 2_000,
        };
        store.insert_team_room_message(&posted_line).unwrap();

        let mut changes = Changes::default();
        let woke = dispatch_peer_handoff(
            &store,
            &agents,
            &workspaces,
            &team,
            "sess-impl",
            &posted_line,
            SecretGrant::Withhold("test"),
            &mut changes,
        )
        .unwrap();
        assert!(woke, "peer @worker-b mention wakes direct handoff lane");

        let tasks = store.list_team_mission_tasks(&mission.id).unwrap();
        assert!(
            tasks.iter().any(|mt| mt.role == "Handoff:worker-b"
                && mt.worker_id.as_deref() == Some(worker_b.id.as_str())),
            "expected direct handoff mission task for worker-b: {tasks:?}"
        );
        let senders = store.list_team_room_swarm_senders(&team.id).unwrap();
        assert!(
            !senders.iter().any(|s| s.sender_kind == "coordinator"),
            "peer handoff must NOT route through Coordinator"
        );
    }

    #[test]
    fn dispatch_team_lanes_immediately_dispatches_start_error_retry_without_stranding_queued() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("store");
        let workspaces = Arc::new(Workspaces::new(
            store.clone(),
            massorca_core_git::Git::with_binary("git"),
            dir.path().join("workspaces"),
        ));
        let agents = agents_with_fake_claude(&store, &workspaces, dir.path());

        let team = TeamRow {
            id: new_id(),
            name: "retry-team".to_owned(),
            purpose: String::new(),
            character: "hexagon".to_owned(),
            access: "full".to_owned(),
            workspaces: false,
            created_at: 1_000,
        };
        store.insert_team(&team).unwrap();
        ensure_defaults(&store, &team.id, 1_000).unwrap();

        let broken_bot = BotRow {
            id: new_id(),
            team_id: team.id.clone(),
            name: "broken-codex".to_owned(),
            job: "Review changes".to_owned(),
            kind: "codex".to_owned(),
            model: None,
            effort: None,
            lead: false,
            created_at: 1_000,
        };
        let healthy_bot = BotRow {
            id: new_id(),
            team_id: team.id.clone(),
            name: "healthy-claude".to_owned(),
            job: "Review changes".to_owned(),
            kind: "claude".to_owned(),
            model: None,
            effort: None,
            lead: false,
            created_at: 1_001,
        };
        store.insert_bot(&broken_bot).unwrap();
        store.insert_bot(&healthy_bot).unwrap();

        let mission = TeamMissionRow {
            id: new_id(),
            team_id: team.id.clone(),
            room_message_id: None,
            title: "Retry on start error".to_owned(),
            goal: "Verify error retry dispatch".to_owned(),
            status: "active".to_owned(),
            coordinator_session_id: None,
            monitor_state: "awake".to_owned(),
            monitor_last_check_at: None,
            origin_team_id: None,
            origin_room_message_id: None,
            created_at: 1_000,
            updated_at: 1_000,
            closed_at: None,
        };
        store.insert_team_mission(&mission).unwrap();

        let initial_task = new_task_row(
            &store,
            TaskCreateParams {
                team: team.id.clone(),
                title: "Review PR".to_owned(),
                body: Some("Check status".to_owned()),
                bot: Some(broken_bot.id.clone()),
                project: None,
                origin: Some(ProtocolTaskOrigin::Room),
            },
        )
        .unwrap();
        store.insert_task(&initial_task).unwrap();

        let initial_mt = TeamMissionTaskRow {
            id: new_id(),
            mission_id: mission.id.clone(),
            team_id: team.id.clone(),
            task_id: Some(initial_task.id.clone()),
            bot_id: Some(broken_bot.id.clone()),
            worker_id: None,
            role: "Reviewer".to_owned(),
            brief: "Review PR diff".to_owned(),
            read_only: true,
            queue_state: "queued".to_owned(),
            queue_position: 1,
            workspace_id: None,
            branch: None,
            bring_back_status: None,
            bring_back_commit: None,
            bring_back_conflicts: None,
            created_at: 1_000,
            updated_at: 1_000,
        };
        store.insert_team_mission_task(&initial_mt).unwrap();

        let mut changes = Changes::default();
        dispatch_team_lanes(
            &store,
            &agents,
            &workspaces,
            &team.id,
            SecretGrant::Withhold("test"),
            &[],
            &mut changes,
        )
        .unwrap();

        let tasks = store.list_team_mission_tasks(&mission.id).unwrap();
        assert_eq!(
            tasks.len(),
            2,
            "expected initial failed + retry task: {tasks:?}"
        );
        let first = tasks.iter().find(|t| t.id == initial_mt.id).unwrap();
        assert_eq!(first.queue_state, "failed");
        let retry = tasks.iter().find(|t| t.id != initial_mt.id).unwrap();
        assert_eq!(retry.bot_id.as_deref(), Some(healthy_bot.id.as_str()));
        assert_ne!(
            retry.queue_state, "queued",
            "retry task must not remain stranded in queued after start-error retry: {retry:?}"
        );
        let retry_task = store
            .get_task(retry.task_id.as_deref().unwrap())
            .unwrap()
            .unwrap();
        let retry_session = retry_task
            .session_id
            .expect("retry task should have started a session");
        let _ = agents.stop(&retry_session, true);
    }

    #[test]
    fn launch_mission_with_usage_routes_ephemeral_workers_by_quota_and_complexity() {
        use std::sync::Arc;

        use massorca_core_agents::{
            Agents, AgentsConfig, BuiltInPackages, SearchEnv, VendorSearch,
        };
        use massorca_core_git::Git;
        use massorca_core_store::TeamRow;
        use massorca_core_terminal::shell::EnvSnapshot;
        use massorca_core_terminal::{ManagerConfig, TerminalBackend, TerminalManager};
        use massorca_core_workspace::Workspaces;
        use massorca_protocol::methods::usage::{
            HOST_ACCOUNT, UsageState, UsageWindow, WindowKind,
        };

        let profile = tempfile::tempdir().unwrap();
        let store = Store::open_in_memory().unwrap();
        let workspaces = Arc::new(Workspaces::new(
            store.clone(),
            Git::with_binary("git"),
            profile.path().join("workspaces"),
        ));

        #[cfg(windows)]
        let fake_prog = {
            let cmd = profile.path().join("noop-agent.cmd");
            std::fs::write(&cmd, "@echo off\r\nexit /b 0\r\n").unwrap();
            cmd
        };
        #[cfg(not(windows))]
        let fake_prog = {
            let sh = profile.path().join("noop-agent.sh");
            std::fs::write(&sh, "#!/bin/sh\nexit 0\n").unwrap();
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&sh).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&sh, perms).unwrap();
            sh
        };

        let kinds_dir = profile.path().join("agents").join("kinds");
        std::fs::create_dir_all(&kinds_dir).unwrap();
        for id in ["alpha-kind", "beta-kind"] {
            std::fs::write(
                kinds_dir.join(format!("{id}.json")),
                serde_json::json!({
                    "id": id,
                    "name": id,
                    "program": [fake_prog.to_string_lossy()],
                    "prompt": { "mode": "argv" },
                    "model": {
                        "flag": "--model",
                        "choices": [
                            { "id": "balanced-model", "label": "Balanced", "default": true },
                            { "id": "opus-pro", "label": "Opus Pro" },
                            { "id": "haiku-fast", "label": "Haiku Fast", "efforts": [] }
                        ]
                    },
                    "effort": {
                        "flag": "--effort",
                        "levels": [
                            { "id": "low", "label": "Low" },
                            { "id": "medium", "label": "Medium" },
                            { "id": "high", "label": "High" },
                            { "id": "xhigh", "label": "Extra high" }
                        ]
                    }
                })
                .to_string(),
            )
            .unwrap();
        }

        struct OnlyTwoKinds;
        impl massorca_core_agents::KindPackages for OnlyTwoKinds {
            fn kinds(&self) -> Vec<massorca_core_agents::PackageKind> {
                Vec::new()
            }
        }
        let _ = BuiltInPackages;

        let agents = Agents::new(AgentsConfig {
            store: store.clone(),
            terminals: TerminalBackend::Embedded(TerminalManager::new(ManagerConfig::new(
                EnvSnapshot::current(),
                "test",
            ))),
            workspaces: workspaces.clone(),
            profile_dir: profile.path().to_path_buf(),
            massorca_bin: std::path::PathBuf::from("massorca"),
            conversations_default: profile.path().join("conversations"),
            env_provider: None,
            kind_packages: Arc::new(OnlyTwoKinds),
            vendor_env: None,
            vendor_search: VendorSearch::fixed(SearchEnv::default()),
            kind_settings: None,
        });

        let now = 2_000_000_000;
        let team = TeamRow {
            id: "team-smart".to_owned(),
            name: "smart".to_owned(),
            purpose: String::new(),
            character: "orbit".to_owned(),
            access: "full".to_owned(),
            workspaces: false,
            created_at: now,
        };
        store.insert_team(&team).unwrap();
        ensure_defaults(&store, &team.id, now).unwrap();
        let mut coordinator = store
            .get_team_system_role(&team.id, "coordinator")
            .unwrap()
            .unwrap();
        coordinator.kind = "alpha-kind".to_owned();
        store.update_team_system_role(&coordinator).unwrap();

        let snap = |kind: &str, pct: f64| AccountUsage {
            kind: kind.to_owned(),
            account: HOST_ACCOUNT.to_owned(),
            state: UsageState::Ok,
            windows: vec![UsageWindow {
                used_percent: Some(pct),
                limited: false,
                ..UsageWindow::new(WindowKind::Session)
            }],
            windows_read_at_ms: Some(now - 500),
            fetched_at_ms: Some(now - 500),
            ..AccountUsage::default()
        };
        let snapshots = vec![snap("alpha-kind", 15.0), snap("beta-kind", 20.0)];

        let subtasks = vec![
            PlannedSubtask {
                role: "architect".to_owned(),
                brief: "Refactor auth protocol migration and security race condition".to_owned(),
                read_only: false,
            },
            PlannedSubtask {
                role: "helper".to_owned(),
                brief: "summarize crates/cli/README.md".to_owned(),
                read_only: true,
            },
        ];

        let mut changes = Changes::default();
        let launched = launch_mission_with_usage(
            &store,
            &agents,
            &workspaces,
            &team,
            None,
            None,
            "Split heavy security work and quick summary",
            subtasks,
            false,
            SecretGrant::Withhold("test"),
            &snapshots,
            now,
            &mut changes,
        )
        .expect("mission launches");

        let workers = store
            .list_team_swarm_workers(&team.id, Some(&launched.mission.id), true)
            .unwrap();
        assert_eq!(workers.len(), 2);

        let arch = workers.iter().find(|w| w.role == "architect").unwrap();
        assert_eq!(arch.kind, "alpha-kind");
        assert_eq!(arch.model.as_deref(), Some("opus-pro"));
        assert_eq!(arch.effort.as_deref(), Some("xhigh"));

        let helper = workers.iter().find(|w| w.role == "helper").unwrap();
        assert_eq!(
            helper.kind, "beta-kind",
            "second worker distributes load to beta-kind rather than exhausting alpha-kind"
        );
        assert_eq!(helper.model.as_deref(), Some("haiku-fast"));
        assert_eq!(helper.effort, None);
    }

    #[test]
    fn mission_closure_summary_preserves_session_ref_and_reassignment_attribution() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("store");
        let agents =
            crate::features::teams::task_start::run_scope_tests::agents_over(&store, dir.path());

        let team = TeamRow {
            id: new_id(),
            name: "attr-team".to_owned(),
            purpose: String::new(),
            character: "hexagon".to_owned(),
            access: "full".to_owned(),
            workspaces: false,
            created_at: 1,
        };
        store.insert_team(&team).unwrap();
        let javier = BotRow {
            id: "b-javier".to_owned(),
            team_id: team.id.clone(),
            name: "Javier".to_owned(),
            job: "Reviewer".to_owned(),
            kind: "codex".to_owned(),
            model: None,
            effort: None,
            lead: false,
            created_at: 1,
        };
        let estrellita = BotRow {
            id: "b-estrellita".to_owned(),
            team_id: team.id.clone(),
            name: "Estrellita".to_owned(),
            job: "Reviewer".to_owned(),
            kind: "claude".to_owned(),
            model: None,
            effort: None,
            lead: false,
            created_at: 2,
        };
        store.insert_bot(&javier).unwrap();
        store.insert_bot(&estrellita).unwrap();

        let mission = TeamMissionRow {
            id: "m-attr".to_owned(),
            team_id: team.id.clone(),
            room_message_id: None,
            title: "Review PR".to_owned(),
            goal: "Review PR".to_owned(),
            status: "completed".to_owned(),
            coordinator_session_id: None,
            monitor_state: "sleeping".to_owned(),
            monitor_last_check_at: None,
            origin_team_id: None,
            origin_room_message_id: None,
            created_at: 1,
            updated_at: 1,
            closed_at: Some(2),
        };
        store.insert_team_mission(&mission).unwrap();

        let t1 = TaskRow {
            id: "t-j".to_owned(),
            team_id: team.id.clone(),
            project_id: None,
            bot_id: Some(javier.id.clone()),
            title: "[Reviewer] Review PR".to_owned(),
            body: "Review PR".to_owned(),
            origin: massorca_core_store::TaskOrigin::Room,
            session_id: Some("sess-javier".to_owned()),
            outcome: Some(TaskOutcome::Failure),
            error: Some("failed".to_owned()),
            error_code: None,
            workspace_id: None,
            branch: None,
            created_at: 1,
            updated_at: 1,
        };
        let t2 = TaskRow {
            id: "t-e".to_owned(),
            team_id: team.id.clone(),
            project_id: None,
            bot_id: Some(estrellita.id.clone()),
            title: "[Reviewer] Review PR".to_owned(),
            body: "Review PR".to_owned(),
            origin: massorca_core_store::TaskOrigin::Room,
            session_id: Some("sess-estrellita".to_owned()),
            outcome: Some(TaskOutcome::Success),
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            created_at: 2,
            updated_at: 2,
        };
        store.insert_task(&t1).unwrap();
        store.insert_task(&t2).unwrap();

        let mt1 = TeamMissionTaskRow {
            id: "mt-1".to_owned(),
            mission_id: mission.id.clone(),
            team_id: team.id.clone(),
            task_id: Some(t1.id),
            bot_id: Some(javier.id),
            worker_id: None,
            role: "Reviewer".to_owned(),
            brief: "Review PR".to_owned(),
            read_only: true,
            queue_state: "failed".to_owned(),
            queue_position: 1,
            workspace_id: None,
            branch: None,
            bring_back_status: None,
            bring_back_commit: None,
            bring_back_conflicts: None,
            created_at: 1,
            updated_at: 1,
        };
        let mt2 = TeamMissionTaskRow {
            id: "mt-2".to_owned(),
            mission_id: mission.id,
            team_id: team.id,
            task_id: Some(t2.id),
            bot_id: Some(estrellita.id),
            worker_id: None,
            role: "Reviewer".to_owned(),
            brief: "Review PR".to_owned(),
            read_only: true,
            queue_state: "done".to_owned(),
            queue_position: 2,
            workspace_id: None,
            branch: None,
            bring_back_status: None,
            bring_back_commit: None,
            bring_back_conflicts: None,
            created_at: 2,
            updated_at: 2,
        };
        store.insert_team_mission_task(&mt1).unwrap();
        store.insert_team_mission_task(&mt2).unwrap();

        let (summary, _, _) = synthesize_mission_closure(
            &store,
            &agents,
            RoomLanguage::English,
            "completed",
            "Review PR",
            &[mt1, mt2],
        );
        assert!(summary.contains("1/1 subtasks completed"), "{summary}");
        assert!(summary.contains("Javier → Estrellita"), "{summary}");
        assert!(summary.contains("session `sess-estrellita`"), "{summary}");
        assert!(!summary.contains("sess-javier"), "{summary}");
    }

    #[test]
    fn peer_handoff_prompt_passes_session_reference_and_bounds_long_blobs() {
        let long_msg = massorca_core_store::TeamRoomMessageRow {
            id: "msg-99".to_owned(),
            team_id: "t1".to_owned(),
            author: "bot".to_owned(),
            bot_id: None,
            text: format!("@worker-b {}", "output chunk ".repeat(60)),
            task_id: None,
            routine_id: None,
            card: None,
            card_answer: None,
            reply_to: None,
            reply_bot_id: None,
            reply_session: None,
            reply_state: None,
            origin_team_id: None,
            source_team_name: None,
            channel: super::super::room::CHANNEL_SWARM_BOARD.to_owned(),
            truncated: false,
            session_id: None,
            created_at: 1,
        };
        let prompt = format_peer_handoff_prompt("@worker-a", "sess-a", &long_msg);
        assert!(prompt.contains("session `sess-a`"), "{prompt}");
        assert!(prompt.contains("msg `msg-99`"), "{prompt}");
        assert!(
            prompt.chars().count() < 560,
            "prompt too long: {}",
            prompt.len()
        );
    }

    #[test]
    fn sanitize_subtask_role_prevents_cross_bot_name_bleed() {
        let javier = BotRow {
            id: "b-jav".to_owned(),
            team_id: "t1".to_owned(),
            name: "Javier".to_owned(),
            job: "Research".to_owned(),
            kind: "claude".to_owned(),
            model: None,
            effort: None,
            lead: false,
            created_at: 1,
        };
        let estrellita = BotRow {
            id: "b-est".to_owned(),
            team_id: "t1".to_owned(),
            name: "Estrellita".to_owned(),
            job: "Implementation".to_owned(),
            kind: "codex".to_owned(),
            model: None,
            effort: None,
            lead: false,
            created_at: 2,
        };
        let bots = vec![javier.clone(), estrellita.clone()];

        // Cross-bot name bleed onto another assigned bot falls back to a functional role.
        assert_eq!(
            sanitize_subtask_role(
                "Javier",
                "Write API tests",
                false,
                &bots,
                Some(&estrellita.id)
            ),
            "Tester"
        );
        assert_eq!(
            sanitize_subtask_role(
                "[Javier]",
                "Review the PR",
                true,
                &bots,
                Some(&estrellita.id)
            ),
            "Reviewer"
        );
        assert_eq!(
            sanitize_subtask_role(
                "[Javier] Reviewer",
                "Review the PR",
                true,
                &bots,
                Some(&estrellita.id)
            ),
            "Reviewer"
        );
        // Same-bot name as role is also normalized to a functional role rather than repeating the bot name.
        assert_eq!(
            sanitize_subtask_role("Javier", "Explore logs", true, &bots, Some(&javier.id)),
            "Investigator"
        );
        // Valid functional role stays untouched.
        assert_eq!(
            sanitize_subtask_role(
                "Security Auditor",
                "Check auth guards",
                true,
                &bots,
                Some(&estrellita.id)
            ),
            "Security Auditor"
        );
    }

    #[test]
    fn cross_team_mission_keeps_coordinator_in_target_and_returns_with_source_team_name() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_in_memory().unwrap();
        let agents = super::super::task_start::run_scope_tests::agents_over(&store, dir.path());

        let team_a = TeamRow {
            id: "t-a".to_owned(),
            name: "Product".to_owned(),
            purpose: "Frontend".to_owned(),
            character: "circle".to_owned(),
            access: "default".to_owned(),
            workspaces: false,
            created_at: 1,
        };
        let team_b = TeamRow {
            id: "t-b".to_owned(),
            name: "Platform".to_owned(),
            purpose: "Infrastructure".to_owned(),
            character: "diamond".to_owned(),
            access: "default".to_owned(),
            workspaces: false,
            created_at: 2,
        };
        store.insert_team(&team_a).unwrap();
        store.insert_team(&team_b).unwrap();
        super::super::swarm::ensure_defaults(&store, &team_a.id, 1).unwrap();
        super::super::swarm::ensure_defaults(&store, &team_b.id, 2).unwrap();
        let mut coord_b = store
            .get_team_system_role(&team_b.id, "coordinator")
            .unwrap()
            .unwrap();
        coord_b.character = "blob".to_owned();
        coord_b.updated_at = 3;
        store.update_team_system_role(&coord_b).unwrap();

        let origin_msg = massorca_core_store::TeamRoomMessageRow {
            id: "msg-origin-a".to_owned(),
            team_id: team_a.id.clone(),
            author: "person".to_owned(),
            bot_id: None,
            text: "Please check Kubernetes ingress".to_owned(),
            task_id: None,
            routine_id: None,
            card: None,
            card_answer: None,
            reply_to: None,
            reply_bot_id: None,
            reply_session: None,
            reply_state: None,
            origin_team_id: None,
            source_team_name: None,
            channel: super::super::room::CHANNEL_CONFERENCE.to_owned(),
            truncated: false,
            session_id: None,
            created_at: 10,
        };
        store.insert_team_room_message(&origin_msg).unwrap();

        let mission = TeamMissionRow {
            id: "m-cross".to_owned(),
            team_id: team_b.id.clone(),
            room_message_id: None,
            title: "Check ingress".to_owned(),
            goal: "Check ingress".to_owned(),
            status: "active".to_owned(),
            coordinator_session_id: None,
            monitor_state: "sleeping".to_owned(),
            monitor_last_check_at: None,
            origin_team_id: Some(team_a.id.clone()),
            origin_room_message_id: Some(origin_msg.id.clone()),
            created_at: 20,
            updated_at: 20,
            closed_at: None,
        };
        store.insert_team_mission(&mission).unwrap();

        let task = TaskRow {
            id: "task-b1".to_owned(),
            team_id: team_b.id.clone(),
            project_id: None,
            bot_id: None,
            title: "[Researcher] Check ingress".to_owned(),
            body: "Check ingress".to_owned(),
            origin: massorca_core_store::TaskOrigin::Room,
            session_id: Some("sess-b1".to_owned()),
            outcome: Some(TaskOutcome::Success),
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            created_at: 21,
            updated_at: 25,
        };
        store.insert_task(&task).unwrap();
        let mt = TeamMissionTaskRow {
            id: "mt-b1".to_owned(),
            mission_id: mission.id.clone(),
            team_id: team_b.id.clone(),
            task_id: Some(task.id.clone()),
            bot_id: None,
            worker_id: None,
            role: "Researcher".to_owned(),
            brief: "Check ingress".to_owned(),
            read_only: true,
            queue_state: "done".to_owned(),
            queue_position: 1,
            workspace_id: None,
            branch: None,
            bring_back_status: None,
            bring_back_commit: None,
            bring_back_conflicts: None,
            created_at: 21,
            updated_at: 25,
        };
        store.insert_team_mission_task(&mt).unwrap();

        let mut changes = Changes::default();
        maybe_close_mission(&store, &agents, &team_b, &mission.id, &mut changes).unwrap();

        assert!(
            changes.extra_rooms.contains(&team_a.id),
            "{:?}",
            changes.extra_rooms
        );
        assert!(changes.extra_teams.contains(&team_a.id));
        assert!(changes.extra_teams.contains(&team_b.id));
        assert!(changes.extra_swarms.contains(&team_a.id));
        assert!(changes.extra_swarms.contains(&team_b.id));

        let room_b = store.list_team_room(&team_b.id, Some(20)).unwrap();
        assert_eq!(room_b.len(), 1);
        assert_eq!(room_b[0].channel, super::super::room::CHANNEL_CONFERENCE);
        assert_eq!(room_b[0].source_team_name, None);
        assert_eq!(room_b[0].origin_team_id, None);
        let senders_b = store.list_team_room_swarm_senders(&team_b.id).unwrap();
        let sender_b = senders_b
            .iter()
            .find(|s| s.message_id == room_b[0].id)
            .expect("sender row in Team B");
        assert_eq!(sender_b.sender_name, "Coordinator");

        let room_a = store.list_team_room(&team_a.id, Some(20)).unwrap();
        let ret = room_a
            .iter()
            .find(|m| m.source_team_name.as_deref() == Some("Platform"))
            .expect("return message posted in Team A with source_team_name");
        assert_eq!(ret.origin_team_id.as_deref(), Some(team_b.id.as_str()));
        assert_eq!(ret.reply_to.as_deref(), Some(origin_msg.id.as_str()));
        assert!(ret.text.contains("session `sess-b1`"), "{}", ret.text);
        let senders_a = store.list_team_room_swarm_senders(&team_a.id).unwrap();
        let sender_a = senders_a
            .iter()
            .find(|s| s.message_id == ret.id)
            .expect("sender row in Team A");
        assert_eq!(sender_a.sender_name, "Coordinator");
        assert_eq!(sender_a.character, "blob");
    }
}
