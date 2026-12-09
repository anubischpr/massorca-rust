//! Lightweight `swarm_monitor`-style observer (decision 0250):
//! - Asleep (0 cost) when no active missions exist across any team; wakes on mission start; sleeps when all tasks close.
//! - Periodically checks Board / room / session state; NEVER edits code and NEVER kills processes.
//! - On stall or blocker, posts an `@mention` in Conference Room calling the responsible bot/worker or `@Coordinator`.

use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use massorca_core_agents::Agents;
use massorca_core_store::{Store, TeamMissionTaskRow, now_ms};
use massorca_protocol::ErrorBody;
use massorca_protocol::methods::events::{
    ChangeEvent, TOPIC_TEAM_ROOM_CHANGED, TOPIC_TEAM_SWARM_CHANGED,
};
use massorca_protocol::methods::tasks::CardState;
use massorca_protocol::methods::teams::SwarmSenderKind;
use tokio::time::MissedTickBehavior;

use crate::context::AppState;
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

/// Background Monitor task: sleeps at 0 cost when no active missions exist, wakes on `swarm_wakeup`,
/// and sleeps again as soon as all mission tasks close.
pub(crate) async fn follow_swarm_monitor(state: Arc<AppState>, mut signal: ShutdownSignal) {
    loop {
        let has_active = blocking_state(&state, |store, _agents| {
            store.has_active_team_missions().map_err(store_error)
        })
        .await
        .unwrap_or(false);

        if !has_active {
            tokio::select! {
                biased;
                () = signal.wait() => return,
                () = state.swarm_wakeup.notified() => continue,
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
            _ = ticker.tick() => {}
        }
    }
}

async fn run_check(state: &Arc<AppState>) {
    let outcome = blocking_state(state, |store, agents| {
        check_active_missions(store, agents, now_ms(), DEFAULT_STALL_THRESHOLD_MS)
    })
    .await;
    match outcome {
        Ok(changed_teams) => {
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
}
