//! Swarm mission execution (decision 0250): user-bot priority matching, ephemeral dynamic workers, lane queue
//! enforcement & auto-dispatch, git worktree isolation vs non-Git 1-writer serialization, and conflict-checked
//! `bring-back` via `massorca_core_git` (`massorca_process`).

use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use massorca_core_agents::{Agents, SecretGrant};
use massorca_core_git::MergeOutcome;
use massorca_core_store::{
    BotRow, Store, TaskOutcome, TaskRow, TeamMissionRow, TeamMissionTaskRow, TeamRow,
    TeamSwarmWorkerRow, new_id, now_ms,
};
use massorca_core_workspace::{DomainError, Workspaces};
use massorca_protocol::methods::events::TOPIC_TEAM_SWARM_CHANGED;
use massorca_protocol::methods::projects::ProjectKind;
use massorca_protocol::methods::tasks::{TaskCreateParams, TaskOrigin as ProtocolTaskOrigin};
use massorca_protocol::methods::teams::{
    self, MissionTask, SwarmSenderKind, TeamMission, TeamSwarmBringBackParams,
    TeamSwarmEscalateParams,
};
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
    build_mission_view, ensure_defaults, insert_swarm_room_line, mission_task_view,
    next_worker_character,
};
use super::swarm_route::RoomLanguage;
use super::task::new_task_row;
use super::task_start::{Changes, TaskActor, publish_changes, start_swarm_task};
use super::task_state;
use super::team_delegate::{bot_run, profile_words, words_of};
use super::{blocking, non_blank, selectors, store_error};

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
    let (mission, changes, wake_monitor) = blocking(&ctx, move |store, agents| {
        let mut changes = Changes::default();
        let result = escalate_from_bot(store, agents, &workspaces, params, grant, &mut changes)?;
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
        Ok((mission_task_view(&bots, &workers, updated), changes))
    })
    .await?;
    publish_changes(&ctx.state, &changes);
    publish(&ctx, TOPIC_TEAM_SWARM_CHANGED, &task.team_id);
    Ok(task)
}

fn escalate_from_bot(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    params: TeamSwarmEscalateParams,
    _grant: SecretGrant,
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
    let escalation_msg = super::room::insert_line(
        store,
        &team,
        Some(&caller_bot),
        format!("@Coordinator Escalating to Swarm: {text}"),
        Some(parent_task.id.clone()),
    )?;
    changes.room = Some(team.id.clone());

    let subtasks = super::swarm_route::decompose_work_request(&text);
    let launched = launch_mission(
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
        changes,
    )?;
    build_mission_view(store, &bots, launched.mission)
}

/// Launches a Swarm mission for `goal`: prioritizes free matching user roster bots, spawns ephemeral dynamic workers
/// for remaining/parallel subtasks, enqueues overflow above the team's concurrency cap, and starts eligible lanes.
#[expect(
    clippy::too_many_arguments,
    reason = "orchestrates mission creation across store, agents, workspaces, team, and event deltas"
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
    changes: &mut Changes,
) -> Result<LaunchedMission, ErrorBody> {
    let now = now_ms();
    ensure_defaults(store, &team.id, now)?;
    let coordinator = store
        .get_team_system_role(&team.id, "coordinator")
        .map_err(store_error)?
        .ok_or_else(|| ErrorBody::new(codes::INTERNAL, "coordinator system role missing"))?;
    let monitor = store
        .get_team_system_role(&team.id, "monitor")
        .map_err(store_error)?;
    let wake_monitor = monitor.as_ref().is_none_or(|role| role.enabled);

    let title = mission_title(goal);
    let mission = TeamMissionRow {
        id: new_id(),
        team_id: team.id.clone(),
        room_message_id,
        title: title.clone(),
        goal: goal.to_owned(),
        status: "active".to_owned(),
        coordinator_session_id: None,
        monitor_state: if wake_monitor { "awake" } else { "sleeping" }.to_owned(),
        monitor_last_check_at: None,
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

    for subtask in subtasks {
        let matched_bot = pick_free_matching_bot(&bot_profiles, &busy_bots, &subtask);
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
                let worker = TeamSwarmWorkerRow {
                    id: new_id(),
                    team_id: team.id.clone(),
                    mission_id: mission.id.clone(),
                    name: worker_name,
                    role: subtask.role.clone(),
                    brief: subtask.brief.clone(),
                    character,
                    kind: coordinator.kind.clone(),
                    model: coordinator.model.clone(),
                    effort: coordinator.effort.clone(),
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

        let subtask_project = project_id_for_brief(&subtask.brief, &team_projects)
            .or_else(|| project_selector.clone());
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
        changes.task = Some(task_row.id.clone());

        let worker_id = if let Some(mut worker) = worker_row {
            worker.task_id = Some(task_row.id.clone());
            store
                .insert_team_swarm_worker(&worker)
                .map_err(store_error)?;
            let id = worker.id.clone();
            let assignment = match lang {
                RoomLanguage::English => format!("{} (ephemeral: {})", subtask.role, worker.name),
                RoomLanguage::Spanish => format!("{} (efímero: {})", subtask.role, worker.name),
            };
            created_assignments.push(assignment);
            Some(id)
        } else {
            let bot_name = assigned_bot_id
                .as_deref()
                .and_then(|id| bots.iter().find(|b| b.id == id))
                .map_or("bot", |b| b.name.as_str());
            created_assignments.push(format!("{} (@{bot_name})", subtask.role));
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
    let room_msg = insert_swarm_room_line(
        store,
        team,
        SwarmSenderKind::Coordinator,
        Some(coordinator.id),
        "Coordinator",
        &coordinator.character,
        summary,
        None,
    )?;
    changes.room = Some(team.id.clone());

    if at_once {
        dispatch_team_lanes(store, agents, workspaces, &team.id, grant, changes)?;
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
pub(super) fn dispatch_team_lanes(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    team_id: &str,
    grant: SecretGrant,
    changes: &mut Changes,
) -> Result<(), ErrorBody> {
    let team = selectors::team(store, team_id)?;
    let now = now_ms();
    ensure_defaults(store, &team.id, now)?;
    let cap = store
        .get_team_swarm_config(&team.id)
        .map_err(store_error)?
        .map_or(5, |cfg| cfg.max_concurrent_workers);

    let queue = store.list_team_queue_tasks(&team.id).map_err(store_error)?;
    let mut running_count: u32 = 0;
    let mut active_non_git_writer_folders: HashSet<String> = HashSet::new();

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
                    on_task_settled(store, agents, workspaces, &task.id, outcome, changes)?;
                }
            }
            Err(err) => {
                // Failed to start (e.g. agent.not_installed): mark failed, report the reason, and keep lane free so queue doesn't wedge.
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
                    .or_else(|| actor_worker.as_ref().map(|w| w.name.clone()))
                    .unwrap_or_else(|| mt.role.clone());
                let note = format_start_failure(lang, &actor_label, &task.title, &err.message);
                post_bring_back_note(store, &team, note, Some(task.id.clone()), changes)?;
                maybe_close_mission(store, &team, &mt.mission_id, changes)?;
            }
        }
    }
    Ok(())
}

/// Handles a settled Board task (`task_outcome` or immediate latch): executes conflict-checked `bring-back` before
/// closing/archiving any ephemeral dynamic worker, closes the mission if all tasks finished, and auto-dispatches
/// queued overflow tasks when lanes free.
pub(super) fn on_task_settled(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    task_id: &str,
    outcome: TaskOutcome,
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
    } else if outcome == TaskOutcome::Success {
        // Conflict preserves worktree/branch so Coordinator or user can resolve; lane itself is freed.
        "failed"
    } else {
        "failed"
    };
    store
        .update_team_mission_task_queue(&mt.id, final_queue_state, None, None, now)
        .map_err(store_error)?;

    if let Some(worker_id) = mt.worker_id.as_deref() {
        let task_session = store
            .get_task(task_id)
            .ok()
            .flatten()
            .and_then(|t| t.session_id);
        let worker_session = store
            .get_team_swarm_worker(worker_id)
            .ok()
            .flatten()
            .and_then(|w| w.session_id);
        stop_run(
            agents,
            task_session.as_deref().or(worker_session.as_deref()),
        );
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

    maybe_close_mission(store, &team, &mt.mission_id, changes)?;
    dispatch_team_lanes(
        store,
        agents,
        workspaces,
        &team.id,
        SecretGrant::Withhold("auto-dispatched lane runs without caller secrets"),
        changes,
    )?;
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
    let result = super::blocking_state(state, move |store, agents| {
        let mut changes = Changes::default();
        let team_id = on_task_settled(store, agents, &workspaces, &task_id, outcome, &mut changes)?;
        Ok((team_id, changes))
    })
    .await;
    match result {
        Ok((Some(team_id), changes)) => {
            publish_changes(state, &changes);
            state
                .events
                .publish(massorca_protocol::methods::events::ChangeEvent {
                    topic: TOPIC_TEAM_SWARM_CHANGED.to_owned(),
                    id: team_id,
                });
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
    insert_swarm_room_line(
        store,
        team,
        SwarmSenderKind::Coordinator,
        id,
        "Coordinator",
        &character,
        text,
        task_id,
    )?;
    changes.room = Some(team.id.clone());
    Ok(())
}

fn maybe_close_mission(
    store: &Store,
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
    let any_failed = tasks.iter().any(|mt| mt.queue_state == "failed");
    let status = if any_failed { "failed" } else { "completed" };
    let now = now_ms();
    store
        .update_team_mission_status(mission_id, status, "sleeping", now, Some(now))
        .map_err(store_error)?;

    if let Some(mission) = store.get_team_mission(mission_id).map_err(store_error)? {
        let done_count = tasks.iter().filter(|mt| mt.queue_state == "done").count();
        let lang = mission_language(
            store,
            &team.id,
            mission.room_message_id.as_deref(),
            Some(&mission.goal),
        );
        let summary = format_mission_closed(lang, status, &mission.title, done_count, tasks.len());
        let coordinator = store
            .get_team_system_role(&team.id, "coordinator")
            .map_err(store_error)?;
        let (id, character) = coordinator
            .map(|role| (Some(role.id), role.character))
            .unwrap_or((None, "hexagon".to_owned()));
        insert_swarm_room_line(
            store,
            team,
            SwarmSenderKind::Coordinator,
            id,
            "Coordinator",
            &character,
            summary,
            None,
        )?;
        changes.room = Some(team.id.clone());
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
    let joined = assignments.join(", ");
    match lang {
        RoomLanguage::English => format!("Swarm mission started: {title}\nAssignments: {joined}"),
        RoomLanguage::Spanish => {
            format!("Misión Swarm iniciada: {title}\nAsignaciones: {joined}")
        }
    }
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

fn project_id_for_brief(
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
}
