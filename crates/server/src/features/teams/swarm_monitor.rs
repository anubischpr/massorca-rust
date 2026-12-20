//! Lightweight `swarm_monitor`-style observer (decision 0250):
//! - Asleep (0 cost) when no active missions exist across any team; wakes on mission start; sleeps when all tasks close.
//! - Periodically checks Board / room / session state; NEVER edits code and NEVER kills processes.
//! - On stall or blocker, posts an `@mention` in Conference Room calling the responsible bot/worker or `@Coordinator`.

use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use massorca_core_agents::{Agents, Change};
use massorca_core_store::{
    Store, TeamMissionTaskRow, WorkspaceSwarmMemberRow, WorkspaceSwarmMessageRow,
    WorkspaceSwarmMissionRow, now_ms,
};
use massorca_protocol::methods::agents::{ActivityState, AgentSession};
use massorca_protocol::methods::events::{
    ChangeEvent, TOPIC_TEAM_ROOM_CHANGED, TOPIC_TEAM_SWARM_CHANGED, TOPIC_WORKSPACE_SWARM_CHANGED,
};
use massorca_protocol::methods::tasks::CardState;
use massorca_protocol::methods::teams::SwarmSenderKind;
use massorca_protocol::methods::terminals::TerminalState;
use massorca_protocol::{ErrorBody, codes};
use tokio::time::MissedTickBehavior;

use crate::context::AppState;
use crate::features::workspace_commands::{
    WorkspaceCommandKind, WorkspaceMonitorState, WorkspaceSwarmMission, WorkspaceSwarmRegistry,
    workspace_swarm_registry,
};
use crate::features::workspace_swarm;
use crate::shutdown::ShutdownSignal;

use super::swarm::{ensure_defaults, insert_swarm_board_line};
use super::swarm_route::RoomLanguage;
use super::task_outcome::maybe_tell_waiting_approval;
use super::task_state::{self, Session};
use super::{blocking_state, selectors, store_error};

/// Teams for which Monitor is currently composing/checking an alert (`room.typing` source).
static ACTIVE_MONITOR_TYPING: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

pub(super) fn set_typing(team_id: &str, active: bool) {
    let mut guard = ACTIVE_MONITOR_TYPING
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if active {
        guard.insert(team_id.to_owned());
    } else {
        guard.remove(team_id);
    }
}

pub(super) fn is_typing(team_id: &str) -> bool {
    ACTIVE_MONITOR_TYPING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains(team_id)
}

/// How often the monitor checks active missions when awake.
const MONITOR_INTERVAL: Duration = Duration::from_secs(20);
/// Default time a running task can sit Waiting/Idle before Monitor flags it as stalled.
pub(super) const DEFAULT_STALL_THRESHOLD_MS: i64 = 120_000;
/// Minimum interval before Monitor posts another nudge for the same stalled task.
const ALERT_COOLDOWN_MS: i64 = 300_000;

/// Background Monitor task: sleeps at 0 cost when no active team or workspace swarm/boost missions exist,
/// wakes on `swarm_wakeup`, and sleeps again only on mission close or Coordinator exit.
pub(crate) async fn follow_swarm_monitor(state: Arc<AppState>, mut signal: ShutdownSignal) {
    let mut agent_changes = state.agent_changes.subscribe();
    loop {
        let (has_active_team, has_active_ws_db) = blocking_state(&state, |store, _agents| {
            let team = store.has_active_team_missions().map_err(store_error)?;
            let ws = store
                .has_active_workspace_swarm_missions()
                .map_err(store_error)?;
            Ok((team, ws))
        })
        .await
        .unwrap_or((false, false));
        let has_active =
            has_active_team || has_active_ws_db || workspace_swarm_registry().has_active();

        if !has_active {
            tokio::select! {
                biased;
                () = signal.wait() => return,
                () = state.swarm_wakeup.notified() => continue,
                change = agent_changes.recv() => {
                    handle_agent_change_for_workspace_swarm(&state, change);
                    continue;
                }
            }
        }

        run_check(&state).await;

        let mut ticker = tokio::time::interval(MONITOR_INTERVAL);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        // Consume the immediate first tick so we wait `MONITOR_INTERVAL` before checking again.
        ticker.tick().await;
        tokio::select! {
            biased;
            () = signal.wait() => return,
            () = state.swarm_wakeup.notified() => {}
            change = agent_changes.recv() => {
                handle_agent_change_for_workspace_swarm(&state, change);
            }
            _ = ticker.tick() => {}
        }
    }
}

fn handle_agent_change_for_workspace_swarm(
    state: &Arc<AppState>,
    change: Result<Change, tokio::sync::broadcast::error::RecvError>,
) {
    if let Ok(Change::Updated(session)) = change {
        if let Some(coord_id) = workspace_swarm::sync_member_from_session(state, &session) {
            workspace_swarm::publish_swarm_changed(state, &coord_id);
        }
        if session.execution.state == TerminalState::Exited
            && workspace_swarm_registry().has_active()
        {
            state.swarm_wakeup.notify_one();
        }
    }
}

async fn run_check(state: &Arc<AppState>) {
    let outcome = blocking_state(state, |store, agents| {
        let now = now_ms();
        let changed_teams = check_active_missions(store, agents, now, DEFAULT_STALL_THRESHOLD_MS)?;
        if let Ok(active_ws) = store.list_active_workspace_swarm_missions() {
            for mission in active_ws {
                workspace_swarm_registry().register(
                    &mission.coordinator_session_id,
                    WorkspaceCommandKind::Swarm,
                    mission.created_at_ms,
                );
            }
        }
        let changed_ws = check_workspace_swarms(
            store,
            workspace_swarm_registry(),
            agents,
            now,
            DEFAULT_STALL_THRESHOLD_MS,
        )?;
        Ok((changed_teams, changed_ws))
    })
    .await;
    match outcome {
        Ok((changed_teams, changed_ws)) => {
            for team_id in changed_teams {
                state.events.publish(ChangeEvent {
                    topic: TOPIC_TEAM_ROOM_CHANGED.to_owned(),
                    id: team_id.clone(),
                });
                state.events.publish(ChangeEvent {
                    topic: TOPIC_TEAM_SWARM_CHANGED.to_owned(),
                    id: team_id,
                });
            }
            for coord_id in changed_ws {
                state.events.publish(ChangeEvent {
                    topic: TOPIC_WORKSPACE_SWARM_CHANGED.to_owned(),
                    id: coord_id,
                });
            }
        }
        Err(error) => {
            tracing::warn!(code = %error.code, "swarm monitor check error: {}", error.message);
        }
    }
}

/// Inspects active missions in read-only fashion, records check timestamp / sleep state, and posts concise `[stall]`
/// `@mention` nudges ONLY after a real silence threshold. Never assigns tasks, never interrupts on command failures,
/// never posts "Waiting for you" cards, never edits code, and never kills or stops any process.
pub(super) fn check_active_missions(
    store: &Store,
    agents: &Agents,
    now: i64,
    stall_threshold_ms: i64,
) -> Result<Vec<String>, ErrorBody> {
    let active = store.list_active_missions().map_err(store_error)?;
    let mut alerted_teams = Vec::new();
    let inspected_teams: Vec<String> = active.iter().map(|m| m.team_id.clone()).collect();
    for team_id in &inspected_teams {
        set_typing(team_id, true);
    }

    let result: Result<(), ErrorBody> = (|| {
        for mission in active {
            ensure_defaults(store, &mission.team_id, now)?;
            let monitor_role = store
                .get_team_system_role(&mission.team_id, "monitor")
                .map_err(store_error)?;
            let Some(monitor) = monitor_role else {
                continue;
            };
            if !monitor.enabled {
                if mission.monitor_state != "sleeping" {
                    let _ = store.set_team_mission_monitor_check(&mission.id, "sleeping", now);
                }
                continue;
            }

            let tasks = store
                .list_team_mission_tasks(&mission.id)
                .map_err(store_error)?;
            let has_open = tasks
                .iter()
                .any(|mt| matches!(mt.queue_state.as_str(), "queued" | "running"));
            if !has_open {
                let _ = store.set_team_mission_monitor_check(&mission.id, "sleeping", now);
                continue;
            }

            let _ = store.set_team_mission_monitor_check(&mission.id, "awake", now);

            let team = selectors::team(store, &mission.team_id)?;
            let lang = mission_room_language(
                store,
                &team.id,
                mission.room_message_id.as_deref(),
                &mission.goal,
            );
            let bots = store.list_bots(&team.id).map_err(store_error)?;
            let workers = store
                .list_team_swarm_workers(&team.id, Some(&mission.id), true)
                .map_err(store_error)?;
            let recent_room = store
                .list_team_room(&team.id, Some(30))
                .map_err(store_error)?;
            let monitor_message_ids: HashSet<String> = store
                .list_team_room_swarm_senders(&team.id)
                .map_err(store_error)?
                .into_iter()
                .filter(|s| s.sender_kind == "monitor")
                .map(|s| s.message_id)
                .collect();

            let model_note = monitor
                .model
                .as_deref()
                .map(|m| format!(" [monitor:{m}]"))
                .unwrap_or_default();

            for mt in &tasks {
                if mt.queue_state == "running"
                    && let Some(task_id) = mt.task_id.as_deref()
                    && let Ok(Some(task)) = store.get_task(task_id)
                    && let Ok(Session::Known(session)) = task_state::load(agents, &task)
                    && maybe_tell_waiting_approval(store, agents, &session)?.is_some()
                    && !alerted_teams.contains(&team.id)
                {
                    alerted_teams.push(team.id.clone());
                }
                let Some(reason) = detect_stall(store, agents, mt, now, stall_threshold_ms, lang)?
                else {
                    continue;
                };
                if already_alerted_recently(
                    &recent_room,
                    &monitor_message_ids,
                    mt.task_id.as_deref(),
                    now,
                ) {
                    continue;
                }
                let target = responsible_mention(&bots, &workers, mt);
                let text = format!("{target} [stall] {reason}{model_note}");
                insert_swarm_board_line(
                    store,
                    &team,
                    SwarmSenderKind::Monitor,
                    Some(monitor.id.clone()),
                    "Monitor",
                    &monitor.character,
                    text,
                    mt.task_id.clone(),
                    false,
                    None,
                )?;
                if !alerted_teams.contains(&team.id) {
                    alerted_teams.push(team.id.clone());
                }
            }

            if let Some((target, reason)) = detect_unanswered_mention_stall(
                &recent_room,
                &monitor_message_ids,
                &bots,
                &workers,
                now,
                stall_threshold_ms,
                lang,
            ) {
                let already_pinged = recent_room.iter().any(|line| {
                    monitor_message_ids.contains(&line.id)
                        && line.task_id.is_none()
                        && line.text.starts_with(&format!("{target} [stall]"))
                        && now.saturating_sub(line.created_at) < ALERT_COOLDOWN_MS
                });
                if !already_pinged {
                    let text = format!("{target} [stall] {reason}{model_note}");
                    insert_swarm_board_line(
                        store,
                        &team,
                        SwarmSenderKind::Monitor,
                        Some(monitor.id.clone()),
                        "Monitor",
                        &monitor.character,
                        text,
                        None,
                        false,
                        None,
                    )?;
                    if !alerted_teams.contains(&team.id) {
                        alerted_teams.push(team.id.clone());
                    }
                }
            }
        }
        Ok(())
    })();

    for team_id in &inspected_teams {
        set_typing(team_id, false);
    }
    result?;

    Ok(alerted_teams)
}

fn mission_room_language(
    store: &Store,
    team_id: &str,
    room_message_id: Option<&str>,
    goal: &str,
) -> RoomLanguage {
    if let Some(msg_id) = room_message_id
        && let Ok(Some(msg)) = store.get_team_room_message(msg_id)
    {
        return RoomLanguage::from_text(&msg.text);
    }
    let goal_lang = RoomLanguage::from_text(goal);
    if goal_lang != RoomLanguage::English {
        return goal_lang;
    }
    RoomLanguage::from_team_room(store, team_id, None)
}

fn detect_stall(
    store: &Store,
    agents: &Agents,
    mt: &TeamMissionTaskRow,
    now: i64,
    stall_threshold_ms: i64,
    lang: RoomLanguage,
) -> Result<Option<String>, ErrorBody> {
    // Only ping on real silence; command failures / exit errors belong to Coordinator via task_outcome.
    if mt.bring_back_status.as_deref() == Some("conflict")
        && now.saturating_sub(mt.updated_at) >= stall_threshold_ms
    {
        let secs = now.saturating_sub(mt.updated_at) / 1000;
        let target = mt.branch.as_deref().unwrap_or(&mt.role);
        return Ok(Some(match lang {
            RoomLanguage::English => {
                format!("Bring-back merge conflict on `{target}` unaddressed for {secs}s.")
            }
            RoomLanguage::Spanish => {
                format!("Conflicto de merge en `{target}` sin resolver desde hace {secs}s.")
            }
        }));
    }
    if mt.queue_state != "running" {
        return Ok(None);
    }
    let Some(task_id) = mt.task_id.as_deref() else {
        return Ok(None);
    };
    let Some(task) = store.get_task(task_id).map_err(store_error)? else {
        return Ok(None);
    };
    let session = task_state::load(agents, &task)?;
    let standing = task_state::standing(&task, &session);
    let age_ms = now.saturating_sub(task.updated_at);
    match standing.state {
        CardState::Waiting if age_ms >= stall_threshold_ms => {
            let secs = age_ms / 1000;
            Ok(Some(match lang {
                RoomLanguage::English => {
                    format!("\"{}\" waiting without progress for {secs}s.", task.title)
                }
                RoomLanguage::Spanish => {
                    format!("\"{}\" lleva {secs}s esperando sin avanzar.", task.title)
                }
            }))
        }
        CardState::Working | CardState::NotStarted if age_ms >= stall_threshold_ms * 3 => {
            let secs = age_ms / 1000;
            Ok(Some(match lang {
                RoomLanguage::English => {
                    format!("\"{}\" silent with no progress for {secs}s.", task.title)
                }
                RoomLanguage::Spanish => {
                    format!("\"{}\" sin novedades desde hace {secs}s.", task.title)
                }
            }))
        }
        _ => Ok(None),
    }
}

fn detect_unanswered_mention_stall(
    recent_room: &[massorca_core_store::TeamRoomMessageRow],
    monitor_message_ids: &HashSet<String>,
    bots: &[massorca_core_store::BotRow],
    workers: &[massorca_core_store::TeamSwarmWorkerRow],
    now: i64,
    stall_threshold_ms: i64,
    lang: RoomLanguage,
) -> Option<(String, String)> {
    let mut candidate_names: Vec<String> = bots.iter().map(|b| b.name.clone()).collect();
    for w in workers {
        if !matches!(w.status.as_str(), "archived" | "completed" | "failed")
            && !candidate_names
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&w.name))
        {
            candidate_names.push(w.name.clone());
        }
    }
    for (idx, line) in recent_room.iter().enumerate().rev() {
        if monitor_message_ids.contains(&line.id) {
            continue;
        }
        let age_ms = now.saturating_sub(line.created_at);
        if age_ms < stall_threshold_ms {
            return None;
        }
        for name in &candidate_names {
            let needle = format!("@{}", name.to_ascii_lowercase());
            let lower = line.text.to_ascii_lowercase();
            let Some(pos) = lower.find(&needle) else {
                continue;
            };
            let after = lower[pos + needle.len()..].chars().next();
            if after.is_some_and(|ch| ch.is_alphanumeric() || ch == '_' || ch == '-') {
                continue;
            }
            let answered = recent_room[idx + 1..].iter().any(|later| {
                !monitor_message_ids.contains(&later.id) && later.created_at >= line.created_at
            });
            if !answered {
                let secs = age_ms / 1000;
                let msg = match lang {
                    RoomLanguage::English => {
                        format!("@{name} mention unanswered for {secs}s.")
                    }
                    RoomLanguage::Spanish => {
                        format!("Mención a @{name} sin respuesta desde hace {secs}s.")
                    }
                };
                return Some((format!("@{name}"), msg));
            }
        }
    }
    None
}

fn already_alerted_recently(
    recent: &[massorca_core_store::TeamRoomMessageRow],
    monitor_message_ids: &HashSet<String>,
    task_id: Option<&str>,
    now: i64,
) -> bool {
    let Some(task_id) = task_id else {
        return false;
    };
    recent.iter().any(|line| {
        monitor_message_ids.contains(&line.id)
            && line.task_id.as_deref() == Some(task_id)
            && now.saturating_sub(line.created_at) < ALERT_COOLDOWN_MS
    })
}

fn responsible_mention(
    bots: &[massorca_core_store::BotRow],
    workers: &[massorca_core_store::TeamSwarmWorkerRow],
    mt: &TeamMissionTaskRow,
) -> String {
    if mt.bring_back_status.as_deref() == Some("conflict") {
        return "@Coordinator".to_owned();
    }
    if let Some(bot_id) = mt.bot_id.as_deref()
        && let Some(bot) = bots.iter().find(|b| b.id == bot_id)
    {
        return format!("@{}", bot.name);
    }
    if let Some(worker_id) = mt.worker_id.as_deref()
        && let Some(worker) = workers.iter().find(|w| w.id == worker_id)
    {
        return format!("@{}", worker.name);
    }
    "@Coordinator".to_owned()
}

/// Inspects active Workspace `/massorca:swarm` and `/massorca:boost` missions sharing the same
/// 20s / 120s stall / 300s cooldown discipline as Bot Teams. Posts `[stall]` with `#seq` to the persisted
/// Swarm Board and wakes the Coordinator via internal prompt (`internal = true`, never polluting main chat),
/// staying awake across multi-wave gaps and sleeping only on mission close or Coordinator exit.
pub(crate) fn check_workspace_swarms(
    store: &Store,
    registry: &WorkspaceSwarmRegistry,
    agents: &Agents,
    now: i64,
    stall_threshold_ms: i64,
) -> Result<Vec<String>, ErrorBody> {
    let active = registry.list_active();
    let mut changed_coordinators = Vec::new();

    for mut mission in active {
        let coordinator = match agents.show(&mission.coordinator_session_id) {
            Ok(session) => session,
            Err(error) if error.code == codes::AGENT_NOT_FOUND => {
                registry.remove(&mission.coordinator_session_id, mission.started_at_ms);
                continue;
            }
            Err(error) => {
                tracing::warn!(
                    session = %mission.coordinator_session_id,
                    code = %error.code,
                    "workspace swarm monitor failed to load coordinator: {}",
                    error.message
                );
                continue;
            }
        };

        let persisted = store
            .get_workspace_swarm_mission_by_coordinator(&mission.coordinator_session_id)
            .map_err(store_error)?;
        let (members, board_messages) = match persisted.as_ref() {
            Some(row) => (
                store
                    .list_workspace_swarm_members(&row.id)
                    .map_err(store_error)?,
                store
                    .list_workspace_swarm_messages(&row.id, None, None)
                    .map_err(store_error)?,
            ),
            None => (Vec::new(), Vec::new()),
        };

        let children: Vec<AgentSession> = match agents.tree(&mission.coordinator_session_id) {
            Ok(tree) => tree
                .children
                .into_iter()
                .filter(|child| {
                    child.id != coordinator.id && child.created_at_ms >= mission.started_at_ms
                })
                .collect(),
            Err(error) => {
                tracing::warn!(
                    session = %mission.coordinator_session_id,
                    code = %error.code,
                    "workspace swarm monitor failed to load delegation tree: {}",
                    error.message
                );
                continue;
            }
        };

        let pending_nudges = evaluate_workspace_mission(
            &mut mission,
            &coordinator,
            &children,
            persisted.as_ref(),
            &members,
            &board_messages,
            store,
            agents,
            now,
            stall_threshold_ms,
        );

        if mission.monitor_state == WorkspaceMonitorState::Sleeping {
            if let Some(ref persisted) = persisted {
                let _ = store.update_workspace_swarm_member_state(
                    &persisted.id,
                    "monitor",
                    "sleeping",
                    now,
                );
                if persisted.status == "active"
                    && coordinator.execution.state == TerminalState::Exited
                {
                    let _ = store.update_workspace_swarm_mission_status(
                        &persisted.id,
                        "completed",
                        None,
                        now,
                        Some(now),
                    );
                }
                if !changed_coordinators.contains(&mission.coordinator_session_id) {
                    changed_coordinators.push(mission.coordinator_session_id.clone());
                }
            }
            registry.commit(mission);
            continue;
        }

        if let Some(ref persisted) = persisted
            && members
                .iter()
                .find(|m| m.role == "monitor")
                .is_some_and(|m| m.state != "awake")
        {
            let _ =
                store.update_workspace_swarm_member_state(&persisted.id, "monitor", "awake", now);
            if !changed_coordinators.contains(&mission.coordinator_session_id) {
                changed_coordinators.push(mission.coordinator_session_id.clone());
            }
        }

        if mission.monitor_state == WorkspaceMonitorState::Awake
            && coordinator.execution.state != TerminalState::Exited
        {
            for (cooldown_key, target_member, nudge) in pending_nudges {
                let wakeup = if let Some(ref persisted) = persisted {
                    let board_text = format!("@{target_member} [stall] {nudge}");
                    let mentions_json = serde_json::to_string(&vec![target_member.clone()])
                        .unwrap_or_else(|_| "[]".to_owned());
                    match store.insert_workspace_swarm_message(
                        &persisted.id,
                        "monitor",
                        &board_text,
                        Some("stall"),
                        &mentions_json,
                        now,
                    ) {
                        Ok(posted) => {
                            format!("[Swarm Board #{}] {board_text}", posted.seq)
                        }
                        Err(_) => format!("[Monitor] {nudge}"),
                    }
                } else {
                    format!("[Monitor] {nudge}")
                };

                let req_id = format!(
                    "ws-monitor:{}:{}:{}",
                    mission.coordinator_session_id, cooldown_key, now
                );
                match agents.queue_internal_prompt(
                    &mission.coordinator_session_id,
                    &wakeup,
                    Some(&req_id),
                ) {
                    Ok(_) => {
                        mission.last_nudge_by_key.insert(cooldown_key, now);
                        if !changed_coordinators.contains(&mission.coordinator_session_id) {
                            changed_coordinators.push(mission.coordinator_session_id.clone());
                        }
                    }
                    Err(error) => {
                        tracing::debug!(
                            session = %mission.coordinator_session_id,
                            code = %error.code,
                            "workspace swarm monitor could not enqueue internal nudge: {}",
                            error.message
                        );
                    }
                }
            }
        }

        registry.commit(mission);
    }

    Ok(changed_coordinators)
}

fn is_workspace_session_finished(session: &AgentSession) -> bool {
    if session.execution.state == TerminalState::Exited {
        return true;
    }
    matches!(
        session.activity.as_ref().map(|a| a.state),
        Some(ActivityState::Done)
    )
}

fn workspace_session_label(session: &AgentSession) -> &str {
    session
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or(&session.id)
}

/// Evaluates one Workspace swarm/boost mission against its Coordinator, persisted mission state, and child
/// sessions. Keeps Monitor awake across multi-wave gaps while the mission is active and Coordinator is live,
/// sleeping only on mission close (`Completed`/`Closed`), Coordinator exit, or Boost turn completion with no active children.
#[expect(
    clippy::too_many_arguments,
    reason = "evaluates workspace mission lifecycle across registry state, coordinator, children, persisted rows, and agents"
)]
fn evaluate_workspace_mission(
    mission: &mut WorkspaceSwarmMission,
    coordinator: &AgentSession,
    children: &[AgentSession],
    persisted: Option<&WorkspaceSwarmMissionRow>,
    members: &[WorkspaceSwarmMemberRow],
    board_messages: &[WorkspaceSwarmMessageRow],
    store: &Store,
    agents: &Agents,
    now: i64,
    stall_threshold_ms: i64,
) -> Vec<(String, String, String)> {
    mission.last_check_at_ms = Some(now);
    if !children.is_empty() {
        mission.saw_children = true;
    }

    let active_children: Vec<&AgentSession> = children
        .iter()
        .filter(|child| !is_workspace_session_finished(child))
        .collect();

    if coordinator.execution.state == TerminalState::Exited {
        mission.monitor_state = WorkspaceMonitorState::Sleeping;
        return Vec::new();
    }

    if let Some(row) = persisted {
        if row.status != "active" {
            mission.monitor_state = WorkspaceMonitorState::Sleeping;
            return Vec::new();
        }
    } else if active_children.is_empty() {
        // Without a persisted swarm mission (e.g. Boost), sleep once the Coordinator has finished
        // its turn after command start with no active children or queued follow-ups.
        let coordinator_finished_after_start = matches!(
            coordinator.activity.as_ref().map(|a| a.state),
            Some(ActivityState::Done)
        ) && coordinator
            .activity
            .as_ref()
            .is_some_and(|a| a.at_ms > mission.started_at_ms);
        let has_queued = agents
            .queue_list(&coordinator.id)
            .is_ok_and(|q| !q.items.is_empty());
        if coordinator_finished_after_start && !has_queued {
            mission.monitor_state = WorkspaceMonitorState::Sleeping;
            return Vec::new();
        }
    }

    mission.monitor_state = WorkspaceMonitorState::Awake;
    let mut nudges = Vec::new();

    for child in active_children {
        let label = workspace_session_label(child);
        let target_member = members
            .iter()
            .find(|m| m.session_id.as_deref() == Some(child.id.as_str()))
            .map_or_else(|| "coordinator".to_owned(), |m| m.name.clone());

        if let Some(approval) = task_state::pending_approval(agents, child) {
            let key = format!("approval:{}:{}", child.id, approval.request_id);
            let in_cooldown = mission
                .last_nudge_by_key
                .get(&key)
                .is_some_and(|last| now.saturating_sub(*last) < ALERT_COOLDOWN_MS);
            if !in_cooldown {
                let summary = approval.input_summary.trim();
                let detail = if summary.is_empty() {
                    format!("tool `{}`", approval.tool)
                } else {
                    format!("tool `{}` ({summary})", approval.tool)
                };
                nudges.push((
                    key,
                    target_member,
                    format!(
                        "Child session `{}` ({label}) is waiting on approval for {detail}. Inspect via `massorca agent status {} --json` or ask the user to approve; do not kill active work.",
                        child.id, child.id
                    ),
                ));
            }
            continue;
        }

        let activity_at_ms = child
            .activity
            .as_ref()
            .map_or(child.created_at_ms, |activity| activity.at_ms);
        let latest_agent_chat_item_at_ms = store
            .chat_items_before(&child.id, None, 1)
            .ok()
            .and_then(|(items, _)| items.first().map(|item| item.at_ms))
            .unwrap_or(0);
        let latest_board_post_at_ms = board_messages
            .iter()
            .filter(|msg| {
                !msg.sender.eq_ignore_ascii_case("monitor")
                    && (msg.sender.eq_ignore_ascii_case(&target_member)
                        || serde_json::from_str::<Vec<String>>(&msg.mentions_json)
                            .unwrap_or_default()
                            .iter()
                            .any(|m| {
                                m.eq_ignore_ascii_case(&target_member)
                                    || m.eq_ignore_ascii_case("all")
                            }))
            })
            .map(|msg| msg.created_at_ms)
            .max()
            .unwrap_or(0);
        let last_activity_ms = activity_at_ms
            .max(latest_agent_chat_item_at_ms)
            .max(latest_board_post_at_ms);
        let age_ms = now.saturating_sub(last_activity_ms);
        let stall_reason = match child.activity.as_ref().map(|activity| activity.state) {
            Some(ActivityState::Waiting) if age_ms >= stall_threshold_ms => Some(format!(
                "has been waiting without progress for {}s",
                age_ms / 1000
            )),
            Some(ActivityState::Idle) | None if age_ms >= stall_threshold_ms => Some(format!(
                "has been idle without starting progress for {}s",
                age_ms / 1000
            )),
            Some(ActivityState::Working) if age_ms >= stall_threshold_ms * 3 => Some(format!(
                "has been silent while working for {}s",
                age_ms / 1000
            )),
            _ => None,
        };

        if let Some(reason) = stall_reason {
            let key = format!("stall:{}", child.id);
            let in_cooldown = mission
                .last_nudge_by_key
                .get(&key)
                .is_some_and(|last| now.saturating_sub(*last) < ALERT_COOLDOWN_MS);
            if !in_cooldown {
                nudges.push((
                    key,
                    target_member,
                    format!(
                        "Child session `{}` ({label}) {reason}. Inspect via `massorca agent status {} --json` and unblock if needed; never kill active work prematurely.",
                        child.id, child.id
                    ),
                ));
            }
        }
    }

    nudges
}

#[cfg(test)]
mod tests {
    use massorca_core_store::{
        TaskOrigin, TaskRow, TeamMissionRow, TeamMissionTaskRow, TeamRow, TeamSwarmWorkerRow,
        new_id,
    };

    use super::*;
    use crate::features::teams::task_start::run_scope_tests::agents_over;

    #[test]
    fn monitor_nudges_stalled_worker_without_killing_and_sleeps_when_done() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("in-memory store");
        let agents = agents_over(&store, dir.path());

        let team = TeamRow {
            id: new_id(),
            name: "alpha".to_owned(),
            purpose: String::new(),
            character: "triangle".to_owned(),
            access: "full".to_owned(),
            workspaces: false,
            created_at: 1_000,
        };
        store.insert_team(&team).expect("insert team");

        let mission = TeamMissionRow {
            id: new_id(),
            team_id: team.id.clone(),
            room_message_id: None,
            title: "Build feature".to_owned(),
            goal: "Build feature".to_owned(),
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
        store.insert_team_mission(&mission).expect("insert mission");

        let task = TaskRow {
            id: new_id(),
            team_id: team.id.clone(),
            project_id: None,
            bot_id: None,
            title: "Write parser".to_owned(),
            body: "Write parser".to_owned(),
            origin: TaskOrigin::Room,
            session_id: None,
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            created_at: 1_000,
            updated_at: 1_000,
        };
        store.insert_task(&task).expect("insert task");

        let worker = TeamSwarmWorkerRow {
            id: new_id(),
            team_id: team.id.clone(),
            mission_id: mission.id.clone(),
            name: "implementer".to_owned(),
            role: "Implementer".to_owned(),
            brief: "Write parser".to_owned(),
            character: "square".to_owned(),
            kind: "claude".to_owned(),
            model: None,
            effort: None,
            read_only: false,
            status: "running".to_owned(),
            task_id: Some(task.id.clone()),
            session_id: None,
            workspace_id: None,
            branch: None,
            bring_back_status: None,
            bring_back_commit: None,
            bring_back_conflicts: None,
            created_at: 1_000,
            updated_at: 1_000,
            closed_at: None,
        };
        store
            .insert_team_swarm_worker(&worker)
            .expect("insert worker");

        let mt = TeamMissionTaskRow {
            id: new_id(),
            mission_id: mission.id.clone(),
            team_id: team.id.clone(),
            task_id: Some(task.id.clone()),
            bot_id: None,
            worker_id: Some(worker.id.clone()),
            role: "Implementer".to_owned(),
            brief: "Write parser".to_owned(),
            read_only: false,
            queue_state: "running".to_owned(),
            queue_position: 1,
            workspace_id: None,
            branch: None,
            bring_back_status: None,
            bring_back_commit: None,
            bring_back_conflicts: None,
            created_at: 1_000,
            updated_at: 1_000,
        };
        store
            .insert_team_mission_task(&mt)
            .expect("insert mission task");

        // Running task with no activity update for > 3x stall threshold triggers @mention nudge,
        // without changing queue_state ("running") or killing anything.
        let now = 400_000;
        let alerted = check_active_missions(&store, &agents, now, DEFAULT_STALL_THRESHOLD_MS)
            .expect("check_active_missions");
        assert_eq!(alerted, vec![team.id.clone()]);

        let room = store.list_team_room(&team.id, Some(10)).expect("room");
        assert_eq!(room.len(), 1);
        assert_eq!(room[0].channel, super::super::room::CHANNEL_SWARM_BOARD);
        assert!(
            room[0].text.starts_with("@implementer [stall] "),
            "{}",
            room[0].text
        );
        assert!(room[0].text.contains("[monitor:haiku]"), "{}", room[0].text);

        let unchanged = store
            .get_team_mission_task(&mt.id)
            .expect("get mt")
            .expect("mt");
        assert_eq!(unchanged.queue_state, "running");

        // Second check inside cooldown window does not spam another room message.
        let repeat =
            check_active_missions(&store, &agents, now + 10_000, DEFAULT_STALL_THRESHOLD_MS)
                .expect("repeat check");
        assert!(repeat.is_empty());
        assert_eq!(
            store
                .list_team_room(&team.id, Some(10))
                .expect("room")
                .len(),
            1
        );

        // Once tasks settle, Monitor transitions back to sleeping.
        store
            .update_team_mission_task_queue(&mt.id, "done", None, None, now + 20_000)
            .expect("mark done");
        check_active_missions(&store, &agents, now + 20_000, DEFAULT_STALL_THRESHOLD_MS)
            .expect("sleep check");
        let after = store
            .get_team_mission(&mission.id)
            .expect("get mission")
            .expect("mission");
        assert_eq!(after.monitor_state, "sleeping");
    }

    #[test]
    fn monitor_is_silent_on_command_failure_and_pings_stall_only_after_silence_threshold() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("in-memory store");
        let agents = agents_over(&store, dir.path());

        let team = TeamRow {
            id: new_id(),
            name: "alpha-es".to_owned(),
            purpose: String::new(),
            character: "triangle".to_owned(),
            access: "full".to_owned(),
            workspaces: false,
            created_at: 1_000,
        };
        store.insert_team(&team).expect("insert team");

        let person_msg = massorca_core_store::TeamRoomMessageRow {
            id: new_id(),
            team_id: team.id.clone(),
            author: "person".to_owned(),
            bot_id: None,
            text: "Revisá el proyecto @project:duwest por favor".to_owned(),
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
            created_at: 1_000,
        };
        store.insert_team_room_message(&person_msg).expect("person");

        let mission = TeamMissionRow {
            id: new_id(),
            team_id: team.id.clone(),
            room_message_id: Some(person_msg.id),
            title: "Revisar duwest".to_owned(),
            goal: "Revisá el proyecto @project:duwest por favor".to_owned(),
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
        store.insert_team_mission(&mission).expect("mission");

        let task = TaskRow {
            id: new_id(),
            team_id: team.id.clone(),
            project_id: None,
            bot_id: None,
            title: "Revisar duwest".to_owned(),
            body: "Revisá el proyecto".to_owned(),
            origin: TaskOrigin::Room,
            session_id: Some("missing-session".to_owned()),
            outcome: None,
            error: Some("Claude CLI exited with permission error".to_owned()),
            error_code: None,
            workspace_id: None,
            branch: None,
            created_at: 1_000,
            updated_at: 1_000,
        };
        store.insert_task(&task).expect("task");

        let worker = TeamSwarmWorkerRow {
            id: new_id(),
            team_id: team.id.clone(),
            mission_id: mission.id.clone(),
            name: "Javier".to_owned(),
            role: "Reviewer".to_owned(),
            brief: "Revisar".to_owned(),
            character: "square".to_owned(),
            kind: "claude".to_owned(),
            model: None,
            effort: None,
            read_only: true,
            status: "running".to_owned(),
            task_id: Some(task.id.clone()),
            session_id: Some("missing-session".to_owned()),
            workspace_id: None,
            branch: None,
            bring_back_status: None,
            bring_back_commit: None,
            bring_back_conflicts: None,
            created_at: 1_000,
            updated_at: 1_000,
            closed_at: None,
        };
        store.insert_team_swarm_worker(&worker).expect("worker");

        let mt = TeamMissionTaskRow {
            id: new_id(),
            mission_id: mission.id,
            team_id: team.id.clone(),
            task_id: Some(task.id.clone()),
            bot_id: None,
            worker_id: Some(worker.id),
            role: "Reviewer".to_owned(),
            brief: "Revisar".to_owned(),
            read_only: true,
            queue_state: "running".to_owned(),
            queue_position: 1,
            workspace_id: None,
            branch: None,
            bring_back_status: None,
            bring_back_commit: None,
            bring_back_conflicts: None,
            created_at: 1_000,
            updated_at: 1_000,
        };
        store.insert_team_mission_task(&mt).expect("mt");

        // Monitor stays silent on command failures (task_outcome + Coordinator own error handling).
        let alerted_early =
            check_active_missions(&store, &agents, 5_000, DEFAULT_STALL_THRESHOLD_MS)
                .expect("check early");
        assert!(
            alerted_early.is_empty(),
            "monitor must not interrupt on command failure"
        );
        assert!(!is_typing(&team.id));
        assert_eq!(
            store
                .list_team_room(&team.id, Some(10))
                .expect("room")
                .len(),
            1
        );

        // Once the task is genuinely silent past the threshold (e.g. unstarted/waiting), Monitor posts a concise [stall] ping in Spanish.
        let silent_task = TaskRow {
            id: task.id,
            team_id: team.id.clone(),
            project_id: None,
            bot_id: None,
            title: "Revisar duwest".to_owned(),
            body: "Revisá el proyecto".to_owned(),
            origin: TaskOrigin::Room,
            session_id: None,
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            created_at: 1_000,
            updated_at: 1_000,
        };
        store.delete_task(&silent_task.id).ok();
        store.insert_task(&silent_task).expect("silent task");
        let silent_mt = TeamMissionTaskRow {
            id: new_id(),
            mission_id: mt.mission_id,
            team_id: team.id.clone(),
            task_id: Some(silent_task.id),
            bot_id: None,
            worker_id: mt.worker_id,
            role: mt.role,
            brief: mt.brief,
            read_only: mt.read_only,
            queue_state: "running".to_owned(),
            queue_position: 1,
            workspace_id: None,
            branch: None,
            bring_back_status: None,
            bring_back_commit: None,
            bring_back_conflicts: None,
            created_at: 1_000,
            updated_at: 1_000,
        };
        store
            .insert_team_mission_task(&silent_mt)
            .expect("silent mt");

        let alerted_stall = check_active_missions(
            &store,
            &agents,
            1_000 + DEFAULT_STALL_THRESHOLD_MS * 3,
            DEFAULT_STALL_THRESHOLD_MS,
        )
        .expect("check stall");
        assert_eq!(alerted_stall, vec![team.id.clone()]);
        assert!(
            !is_typing(&team.id),
            "Monitor typing must clear once notice posts"
        );

        let room = store.list_team_room(&team.id, Some(10)).expect("room");
        let monitor_line = room.last().expect("monitor notice");
        assert!(
            monitor_line.text.starts_with("@Javier [stall] "),
            "{}",
            monitor_line.text
        );
        assert!(
            monitor_line.text.contains("sin novedades"),
            "{}",
            monitor_line.text
        );
    }

    fn workspace_session_snapshot(
        id: &str,
        parent_id: Option<&str>,
        title: Option<&str>,
        state: TerminalState,
        activity: Option<(ActivityState, i64)>,
        created_at_ms: i64,
    ) -> AgentSession {
        use massorca_protocol::methods::agents::{
            Activity, ActivitySource, Execution, SessionMeta,
        };
        use massorca_protocol::methods::chat::RunType;

        AgentSession {
            id: id.to_owned(),
            kind: "claude".to_owned(),
            workspace_id: "ws-1".to_owned(),
            title: title.map(str::to_owned),
            read_only: false,
            parent_id: parent_id.map(str::to_owned),
            brought_back_at_ms: None,
            agent_ref: None,
            terminal_id: None,
            run: RunType::Chat,
            created_at_ms,
            execution: Execution { state, exit: None },
            activity: activity.map(|(state, at_ms)| Activity {
                state,
                at_ms,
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
            unlisted: false,
            side_question_of: None,
            resume: None,
            delegation: None,
            notes: Vec::new(),
            fast: None,
            shared_folder_with: Vec::new(),
            live_input: false,
            meta: SessionMeta::default(),
        }
    }

    #[test]
    fn workspace_monitor_wakes_nudges_stalled_and_approval_respects_cooldown_and_sleeps() {
        use massorca_core_store::{
            AgentSessionRow, NewChatItem, ProjectKind, ProjectRow, RunMode, SessionOrigin,
            WorkspaceKind, WorkspaceRow, WorkspaceState, WorkspaceSwarmMemberRow,
            WorkspaceSwarmMissionRow,
        };
        use massorca_protocol::methods::chat::{Approval, ApprovalState, ChatItemBody};

        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("in-memory store");
        let agents = agents_over(&store, dir.path());

        store
            .insert_project(&ProjectRow {
                id: "proj-1".to_owned(),
                kind: ProjectKind::Folder,
                path: dir.path().display().to_string(),
                path_key: dir.path().display().to_string(),
                name: "proj-1".to_owned(),
                workspaces_root: dir.path().display().to_string(),
                added_at: 1_000,
                base_ref: None,
                icon: None,
            })
            .expect("insert project");
        store
            .insert_workspace(&WorkspaceRow {
                in_place: false,
                id: "ws-1".to_owned(),
                project_id: "proj-1".to_owned(),
                kind: WorkspaceKind::Folder,
                name: "ws-1".to_owned(),
                path: dir.path().display().to_string(),
                path_key: dir.path().display().to_string(),
                branch: None,
                base_ref: None,
                created_branch: false,
                state: WorkspaceState::Ready,
                request_id: None,
                created_at: 1_000,
                comment: None,
                name_generated: false,
            })
            .expect("insert workspace");

        for (id, parent_id, title) in [
            ("coord-1", None, Some("Coordinator")),
            ("child-stall", Some("coord-1"), Some("Lane A")),
            ("child-appr", Some("coord-1"), Some("Lane B")),
        ] {
            store
                .insert_agent_session_with_origin(
                    &AgentSessionRow {
                        id: id.to_owned(),
                        kind: "claude".to_owned(),
                        workspace_id: "ws-1".to_owned(),
                        parent_id: parent_id.map(str::to_owned),
                        title: title.map(str::to_owned),
                        read_only: false,
                        agent_ref: None,
                        terminal_id: None,
                        request_id: None,
                        created_at: 1_000,
                        exit: None,
                        activity: None,
                        result: None,
                        brought_back_at: None,
                        holds_secrets: false,
                        mode: RunMode::default(),
                        pending_permission_mode: None,
                        retained: false,
                        released_at: None,
                        unlisted: parent_id.is_some(),
                        side_question_of: None,
                    },
                    &SessionOrigin::default(),
                    Some(&format!("run-{id}")),
                )
                .expect("insert session");
        }

        // Seed persisted Workspace Swarm mission + members (Coordinator, Monitor, Lane A, Lane B).
        let persisted = WorkspaceSwarmMissionRow {
            id: "ws-swarm-1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            coordinator_session_id: "coord-1".to_owned(),
            title: "Ship feature".to_owned(),
            goal: "Ship feature".to_owned(),
            status: "active".to_owned(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
            closed_at_ms: None,
        };
        store
            .init_workspace_swarm_mission(
                &persisted,
                &WorkspaceSwarmMemberRow {
                    id: "m-coord".to_owned(),
                    mission_id: persisted.id.clone(),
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
                },
                &WorkspaceSwarmMemberRow {
                    id: "m-mon".to_owned(),
                    mission_id: persisted.id.clone(),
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
                },
            )
            .expect("init persisted swarm");
        for (mid, name, sid) in [
            ("m-a", "lane-a", "child-stall"),
            ("m-b", "lane-b", "child-appr"),
        ] {
            store
                .insert_workspace_swarm_member(&WorkspaceSwarmMemberRow {
                    id: mid.to_owned(),
                    mission_id: persisted.id.clone(),
                    name: name.to_owned(),
                    role: "worker".to_owned(),
                    session_id: Some(sid.to_owned()),
                    kind: Some("claude".to_owned()),
                    model: None,
                    effort: None,
                    task_title: Some(name.to_owned()),
                    state: "working".to_owned(),
                    created_at_ms: 1_100,
                    updated_at_ms: 1_100,
                })
                .expect("insert worker member");
        }
        let members = store.list_workspace_swarm_members(&persisted.id).unwrap();

        // Mark coord-1 and child-appr as chat sessions by opening their chat journals.
        store
            .open_chat_journal("coord-1", "ep-coord")
            .expect("open coord journal");
        store
            .open_chat_journal("child-appr", "ep-appr")
            .expect("open child journal");
        let coord_msg = serde_json::to_string(&ChatItemBody::UserMessage {
            text: "/massorca:swarm ship feature".to_owned(),
            reply_to: None,
            annotations: Vec::new(),
        })
        .unwrap();
        store
            .add_chat_item(
                "coord-1",
                &NewChatItem {
                    id: "item-coord-1",
                    turn: None,
                    parent: None,
                    at_ms: 1_000,
                    item_type: "user_message",
                    body: &coord_msg,
                    text: Some("/massorca:swarm ship feature"),
                },
                10,
            )
            .expect("coord chat item");

        let approval_body = serde_json::to_string(&ChatItemBody::Approval(Approval {
            request_id: "req-ws-1".to_owned(),
            tool: "Bash".to_owned(),
            input_summary: "cargo test".to_owned(),
            truncated: false,
            tool_use_id: None,
            can_always: false,
            suggestions: Vec::new(),
            state: ApprovalState::Pending,
            scope: None,
            settled_at_ms: None,
        }))
        .unwrap();
        store
            .add_chat_item(
                "child-appr",
                &NewChatItem {
                    id: "item-appr-ws-1",
                    turn: None,
                    parent: None,
                    at_ms: 2_000,
                    item_type: "approval",
                    body: &approval_body,
                    text: None,
                },
                10,
            )
            .expect("child approval item");

        // 1. Registry starts idle (0 cost) and wakes when mission registers.
        let registry = WorkspaceSwarmRegistry::default();
        assert!(!registry.has_active());
        registry.register("coord-1", WorkspaceCommandKind::Swarm, 1_000);
        assert!(registry.has_active());

        let mut mission = registry.get("coord-1").expect("registered mission");
        let coord = workspace_session_snapshot(
            "coord-1",
            None,
            Some("Coordinator"),
            TerminalState::Live,
            Some((ActivityState::Working, 1_000)),
            1_000,
        );
        let child_stall = workspace_session_snapshot(
            "child-stall",
            Some("coord-1"),
            Some("Lane A"),
            TerminalState::Live,
            Some((ActivityState::Waiting, 5_000)),
            2_000,
        );
        let child_appr = workspace_session_snapshot(
            "child-appr",
            Some("coord-1"),
            Some("Lane B"),
            TerminalState::Live,
            Some((ActivityState::Waiting, 2_000)),
            2_000,
        );

        // 2. Before 120s threshold: stall child is NOT nudged, but pending approval child IS nudged.
        let early_now = 60_000;
        let early_nudges = evaluate_workspace_mission(
            &mut mission,
            &coord,
            &[child_stall.clone(), child_appr.clone()],
            Some(&persisted),
            &members,
            &[],
            &store,
            &agents,
            early_now,
            DEFAULT_STALL_THRESHOLD_MS,
        );
        assert_eq!(early_nudges.len(), 1);
        assert!(early_nudges[0].0.starts_with("approval:child-appr:"));
        assert_eq!(early_nudges[0].1, "lane-b");
        assert!(early_nudges[0].2.contains("Bash"));
        assert!(early_nudges[0].2.contains("cargo test"));
        mission
            .last_nudge_by_key
            .insert(early_nudges[0].0.clone(), early_now);

        // 3. Past 120s threshold: stalled child gets a concise nudge, while approval stays in 300s cooldown.
        let stall_now = 130_000;
        let stall_nudges = evaluate_workspace_mission(
            &mut mission,
            &coord,
            &[child_stall.clone(), child_appr.clone()],
            Some(&persisted),
            &members,
            &[],
            &store,
            &agents,
            stall_now,
            DEFAULT_STALL_THRESHOLD_MS,
        );
        assert_eq!(stall_nudges.len(), 1);
        assert_eq!(stall_nudges[0].0, "stall:child-stall");
        assert_eq!(stall_nudges[0].1, "lane-a");
        assert!(stall_nudges[0].2.contains("waiting without progress"));
        mission
            .last_nudge_by_key
            .insert(stall_nudges[0].0.clone(), stall_now);

        // 4. Inside 300s cooldown: no duplicate nudges.
        let cooldown_nudges = evaluate_workspace_mission(
            &mut mission,
            &coord,
            &[child_stall.clone(), child_appr.clone()],
            Some(&persisted),
            &members,
            &[],
            &store,
            &agents,
            stall_now + 60_000,
            DEFAULT_STALL_THRESHOLD_MS,
        );
        assert!(cooldown_nudges.is_empty());

        // 5. After 300s cooldown expires: both can re-nudge if still blocked/stalled.
        let after_cooldown = evaluate_workspace_mission(
            &mut mission,
            &coord,
            &[child_stall, child_appr],
            Some(&persisted),
            &members,
            &[],
            &store,
            &agents,
            stall_now + ALERT_COOLDOWN_MS + 1_000,
            DEFAULT_STALL_THRESHOLD_MS,
        );
        assert_eq!(after_cooldown.len(), 2);

        // 6. Multi-wave gap: when all wave-1 children finish (Done or Exited) while Coordinator is still Working
        // and mission is active, Monitor MUST stay Awake (not sleep between waves!).
        let done_a = workspace_session_snapshot(
            "child-stall",
            Some("coord-1"),
            Some("Lane A"),
            TerminalState::Live,
            Some((ActivityState::Done, 500_000)),
            2_000,
        );
        let done_b = workspace_session_snapshot(
            "child-appr",
            Some("coord-1"),
            Some("Lane B"),
            TerminalState::Exited,
            Some((ActivityState::Done, 500_000)),
            2_000,
        );
        let wave_gap = evaluate_workspace_mission(
            &mut mission,
            &coord,
            &[done_a.clone(), done_b.clone()],
            Some(&persisted),
            &members,
            &[],
            &store,
            &agents,
            510_000,
            DEFAULT_STALL_THRESHOLD_MS,
        );
        assert!(wave_gap.is_empty());
        assert_eq!(mission.monitor_state, WorkspaceMonitorState::Awake);
        registry.commit(mission.clone());
        assert!(registry.has_active());

        // 7. Monitor sleeps ONLY on mission close or Coordinator exit.
        let mut closed = persisted.clone();
        closed.status = "closed".to_owned();
        let after_close = evaluate_workspace_mission(
            &mut mission,
            &coord,
            &[done_a.clone(), done_b.clone()],
            Some(&closed),
            &members,
            &[],
            &store,
            &agents,
            520_000,
            DEFAULT_STALL_THRESHOLD_MS,
        );
        assert!(after_close.is_empty());
        assert_eq!(mission.monitor_state, WorkspaceMonitorState::Sleeping);

        // Also test Coordinator exit puts active mission to sleep.
        let mut coord_exited = coord.clone();
        coord_exited.execution.state = TerminalState::Exited;
        mission.monitor_state = WorkspaceMonitorState::Awake;
        let _ = evaluate_workspace_mission(
            &mut mission,
            &coord_exited,
            &[done_a, done_b],
            Some(&persisted),
            &members,
            &[],
            &store,
            &agents,
            530_000,
            DEFAULT_STALL_THRESHOLD_MS,
        );
        assert_eq!(mission.monitor_state, WorkspaceMonitorState::Sleeping);
        registry.commit(mission);
        assert!(!registry.has_active());
    }

    #[test]
    fn check_workspace_swarms_posts_stall_with_seq_and_enqueues_internal_prompt() {
        use std::collections::BTreeMap;
        use std::sync::Arc;

        use massorca_core_agents::{
            AgentsConfig, BuiltInPackages, KindSettingsStore, SearchEnv, VendorSearch,
        };
        use massorca_core_git::Git;
        use massorca_core_store::{
            AgentSessionRow, ProjectKind, ProjectRow, RunMode, StoredActivity, WorkspaceKind,
            WorkspaceRow, WorkspaceState, WorkspaceSwarmMemberRow, WorkspaceSwarmMissionRow,
        };
        use massorca_core_terminal::{
            CreateSpec, ManagerConfig, ShellChoice, TerminalBackend, TerminalManager, pty::PtySize,
            shell::EnvSnapshot,
        };
        use massorca_core_workspace::Workspaces;

        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("in-memory store");
        let term_mgr = TerminalManager::new(ManagerConfig::new(EnvSnapshot::current(), "test"));
        let agents = Agents::new(AgentsConfig {
            store: store.clone(),
            terminals: TerminalBackend::Embedded(term_mgr.clone()),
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

        store
            .insert_project(&ProjectRow {
                id: "proj-live".to_owned(),
                kind: ProjectKind::Folder,
                path: dir.path().display().to_string(),
                path_key: dir.path().display().to_string(),
                name: "proj-live".to_owned(),
                workspaces_root: dir.path().display().to_string(),
                added_at: 1_000,
                base_ref: None,
                icon: None,
            })
            .unwrap();
        store
            .insert_workspace(&WorkspaceRow {
                in_place: false,
                id: "ws-live".to_owned(),
                project_id: "proj-live".to_owned(),
                kind: WorkspaceKind::Folder,
                name: "ws-live".to_owned(),
                path: dir.path().display().to_string(),
                path_key: dir.path().display().to_string(),
                branch: None,
                base_ref: None,
                created_branch: false,
                state: WorkspaceState::Ready,
                request_id: None,
                created_at: 1_000,
                comment: None,
                name_generated: false,
            })
            .unwrap();

        #[cfg(windows)]
        let (program, args) = (
            "cmd.exe".to_owned(),
            vec!["/C".to_owned(), "ping -n 30 127.0.0.1 > nul".to_owned()],
        );
        #[cfg(not(windows))]
        let (program, args) = (
            "sh".to_owned(),
            vec!["-c".to_owned(), "sleep 30".to_owned()],
        );
        let spawn_live = |title: &str| {
            term_mgr
                .create(CreateSpec {
                    workspace_id: "ws-live".to_owned(),
                    cwd: dir.path().to_path_buf(),
                    shell: Some(ShellChoice {
                        program: program.clone(),
                        args: args.clone(),
                    }),
                    env: BTreeMap::new(),
                    size: PtySize { cols: 80, rows: 24 },
                    title: Some(title.to_owned()),
                    request_id: None,
                    holds_secrets: false,
                })
                .expect("live terminal")
        };
        let coord_term = spawn_live("coord-live");
        let child_term = spawn_live("child-live");

        for (id, parent_id, title, term_id, activity) in [
            (
                "coord-1",
                None,
                Some("Coordinator"),
                coord_term.id.clone(),
                Some(StoredActivity {
                    state: "working".to_owned(),
                    outcome: None,
                    source: "hook".to_owned(),
                    at: 1_000,
                    seen_at: None,
                }),
            ),
            (
                "child-stall",
                Some("coord-1"),
                Some("Lane A"),
                child_term.id.clone(),
                Some(StoredActivity {
                    state: "waiting".to_owned(),
                    outcome: None,
                    source: "hook".to_owned(),
                    at: 5_000,
                    seen_at: None,
                }),
            ),
        ] {
            store
                .insert_agent_session(&AgentSessionRow {
                    id: id.to_owned(),
                    kind: "claude".to_owned(),
                    workspace_id: "ws-live".to_owned(),
                    parent_id: parent_id.map(str::to_owned),
                    title: title.map(str::to_owned),
                    read_only: false,
                    agent_ref: None,
                    terminal_id: Some(term_id),
                    request_id: None,
                    created_at: 1_000,
                    exit: None,
                    activity,
                    result: None,
                    brought_back_at: None,
                    holds_secrets: false,
                    mode: RunMode::default(),
                    pending_permission_mode: None,
                    retained: false,
                    released_at: None,
                    unlisted: parent_id.is_some(),
                    side_question_of: None,
                })
                .unwrap();
        }

        let persisted = WorkspaceSwarmMissionRow {
            id: "ws-swarm-live".to_owned(),
            workspace_id: "ws-live".to_owned(),
            coordinator_session_id: "coord-1".to_owned(),
            title: "Ship live".to_owned(),
            goal: "Ship live".to_owned(),
            status: "active".to_owned(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
            closed_at_ms: None,
        };
        store
            .init_workspace_swarm_mission(
                &persisted,
                &WorkspaceSwarmMemberRow {
                    id: "m-coord".to_owned(),
                    mission_id: persisted.id.clone(),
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
                },
                &WorkspaceSwarmMemberRow {
                    id: "m-mon".to_owned(),
                    mission_id: persisted.id.clone(),
                    name: "monitor".to_owned(),
                    role: "monitor".to_owned(),
                    session_id: None,
                    kind: None,
                    model: None,
                    effort: None,
                    task_title: None,
                    state: "awake".to_owned(),
                    created_at_ms: 1_000,
                    updated_at_ms: 1_000,
                },
            )
            .unwrap();
        store
            .insert_workspace_swarm_member(&WorkspaceSwarmMemberRow {
                id: "m-lane-a".to_owned(),
                mission_id: persisted.id.clone(),
                name: "lane-a".to_owned(),
                role: "worker".to_owned(),
                session_id: Some("child-stall".to_owned()),
                kind: Some("claude".to_owned()),
                model: None,
                effort: None,
                task_title: Some("Lane A".to_owned()),
                state: "waiting".to_owned(),
                created_at_ms: 1_000,
                updated_at_ms: 1_000,
            })
            .unwrap();

        let registry = WorkspaceSwarmRegistry::default();
        registry.register("coord-1", WorkspaceCommandKind::Swarm, 1_000);
        let changed = check_workspace_swarms(
            &store,
            &registry,
            &agents,
            200_000,
            DEFAULT_STALL_THRESHOLD_MS,
        )
        .expect("check workspace swarms");
        assert_eq!(changed, vec!["coord-1".to_owned()]);

        let board_msgs = store
            .list_workspace_swarm_messages(&persisted.id, None, None)
            .unwrap();
        assert!(
            board_msgs.iter().any(|m| m.sender == "monitor"
                && m.signal.as_deref() == Some("stall")
                && m.text.contains("@lane-a [stall]")),
            "monitor must post [stall] to Swarm Board: {board_msgs:?}"
        );
        let queued = store.list_queued_prompts("coord-1").unwrap();
        assert!(!queued.is_empty());
        assert!(
            queued
                .iter()
                .all(|q| q.internal && q.text.contains("[Swarm Board #")),
            "monitor wakeups must be internal = true: {queued:?}"
        );

        let _ = term_mgr.close(&coord_term.id);
        let _ = term_mgr.close(&child_term.id);
    }

    #[test]
    fn check_workspace_swarms_puts_forgotten_coordinator_to_sleep() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("in-memory store");
        let agents = agents_over(&store, dir.path());

        let registry = WorkspaceSwarmRegistry::default();
        registry.register("missing-coord", WorkspaceCommandKind::Swarm, 1_000);
        assert!(registry.has_active());

        let nudged = check_workspace_swarms(
            &store,
            &registry,
            &agents,
            25_000,
            DEFAULT_STALL_THRESHOLD_MS,
        )
        .expect("check workspace swarms");
        assert!(nudged.is_empty());
        assert!(
            !registry.has_active(),
            "forgotten coordinator must put workspace monitor back to sleep"
        );
    }

    #[test]
    fn active_streaming_chat_item_and_board_post_prevent_false_stall_while_monitor_post_does_not() {
        use massorca_core_store::{
            NewChatItem, ProjectKind, ProjectRow, WorkspaceKind, WorkspaceRow, WorkspaceState,
        };

        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("in-memory store");
        let agents = agents_over(&store, dir.path());

        store
            .insert_project(&ProjectRow {
                id: "p-rec".to_owned(),
                kind: ProjectKind::Folder,
                path: dir.path().display().to_string(),
                path_key: dir.path().display().to_string(),
                name: "rec".to_owned(),
                workspaces_root: dir.path().display().to_string(),
                added_at: 1_000,
                base_ref: None,
                icon: None,
            })
            .unwrap();
        store
            .insert_workspace(&WorkspaceRow {
                in_place: false,
                id: "w-rec".to_owned(),
                project_id: "p-rec".to_owned(),
                kind: WorkspaceKind::Folder,
                name: "main".to_owned(),
                path: dir.path().display().to_string(),
                path_key: dir.path().display().to_string(),
                branch: Some("main".to_owned()),
                base_ref: None,
                created_branch: false,
                state: WorkspaceState::Ready,
                request_id: None,
                created_at: 1_000,
                comment: None,
                name_generated: false,
            })
            .unwrap();
        for (sid, parent) in [("coord-r", None), ("child-stream", Some("coord-r"))] {
            store
                .insert_agent_session(&massorca_core_store::AgentSessionRow {
                    id: sid.to_owned(),
                    kind: "claude".to_owned(),
                    workspace_id: "w-rec".to_owned(),
                    parent_id: parent.map(str::to_owned),
                    title: Some(sid.to_owned()),
                    read_only: false,
                    agent_ref: None,
                    terminal_id: None,
                    request_id: None,
                    created_at: 1_000,
                    exit: None,
                    activity: None,
                    result: None,
                    brought_back_at: None,
                    holds_secrets: false,
                    mode: massorca_core_store::RunMode::default(),
                    pending_permission_mode: None,
                    retained: false,
                    released_at: None,
                    unlisted: parent.is_some(),
                    side_question_of: None,
                })
                .unwrap();
        }
        store.open_chat_journal("child-stream", "e1").unwrap();
        store
            .add_chat_item(
                "child-stream",
                &NewChatItem {
                    id: "item-1",
                    turn: None,
                    parent: None,
                    at_ms: 480_000,
                    item_type: "assistant_message",
                    body: "{}",
                    text: Some("streaming..."),
                },
                500,
            )
            .unwrap();

        let coord = workspace_session_snapshot(
            "coord-r",
            None,
            Some("Coord"),
            TerminalState::Live,
            Some((ActivityState::Working, 1_000)),
            1_000,
        );
        // `child.activity.at_ms` is stale (1_000), well past 3x 120s at now=500_000,
        // but `agent_chat_items` has an item at 480_000 -> no stall!
        let child_stream = workspace_session_snapshot(
            "child-stream",
            Some("coord-r"),
            Some("Stream Worker"),
            TerminalState::Live,
            Some((ActivityState::Working, 1_000)),
            1_000,
        );
        let persisted = WorkspaceSwarmMissionRow {
            id: "m-rec".to_owned(),
            workspace_id: "w-rec".to_owned(),
            coordinator_session_id: "coord-r".to_owned(),
            title: "Recency".to_owned(),
            goal: "Prevent false stalls".to_owned(),
            status: "active".to_owned(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
            closed_at_ms: None,
        };
        let members = vec![WorkspaceSwarmMemberRow {
            id: "mw".to_owned(),
            mission_id: persisted.id.clone(),
            name: "stream-worker".to_owned(),
            role: "worker".to_owned(),
            session_id: Some("child-stream".to_owned()),
            kind: Some("claude".to_owned()),
            model: None,
            effort: None,
            task_title: None,
            state: "working".to_owned(),
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
        }];
        let mut mission = WorkspaceSwarmMission {
            coordinator_session_id: "coord-r".to_owned(),
            kind: WorkspaceCommandKind::Swarm,
            started_at_ms: 1_000,
            saw_children: true,
            monitor_state: WorkspaceMonitorState::Awake,
            last_check_at_ms: None,
            last_nudge_by_key: std::collections::HashMap::new(),
        };

        let nudges_streaming = evaluate_workspace_mission(
            &mut mission,
            &coord,
            std::slice::from_ref(&child_stream),
            Some(&persisted),
            &members,
            &[],
            &store,
            &agents,
            500_000,
            DEFAULT_STALL_THRESHOLD_MS,
        );
        assert!(
            nudges_streaming.is_empty(),
            "recent chat item at 480s must prevent false stall at 500s: {nudges_streaming:?}"
        );

        // Once both activity and chat item are >360s old, a recent worker board post still prevents stall,
        // whereas a monitor `[stall]` post does NOT mask the real stall.
        let board_worker_post = WorkspaceSwarmMessageRow {
            seq: 1,
            mission_id: persisted.id.clone(),
            sender: "stream-worker".to_owned(),
            text: "still crunching tests".to_owned(),
            signal: None,
            mentions_json: "[]".to_owned(),
            created_at_ms: 880_000,
        };
        let nudges_board = evaluate_workspace_mission(
            &mut mission,
            &coord,
            std::slice::from_ref(&child_stream),
            Some(&persisted),
            &members,
            &[board_worker_post],
            &store,
            &agents,
            900_000,
            DEFAULT_STALL_THRESHOLD_MS,
        );
        assert!(nudges_board.is_empty());

        let monitor_only_post = WorkspaceSwarmMessageRow {
            seq: 2,
            mission_id: persisted.id.clone(),
            sender: "monitor".to_owned(),
            text: "@stream-worker [stall] old alert".to_owned(),
            signal: Some("stall".to_owned()),
            mentions_json: r#"["stream-worker"]"#.to_owned(),
            created_at_ms: 890_000,
        };
        let nudges_real_stall = evaluate_workspace_mission(
            &mut mission,
            &coord,
            &[child_stream],
            Some(&persisted),
            &members,
            &[monitor_only_post],
            &store,
            &agents,
            900_000,
            DEFAULT_STALL_THRESHOLD_MS,
        );
        assert_eq!(nudges_real_stall.len(), 1);
        assert_eq!(nudges_real_stall[0].0, "stall:child-stream");
    }
}
