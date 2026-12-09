//! The Conference room's typing line (decision 0122): the bots, Coordinator, Monitor, and active Swarm workers
//! working on an open reply, routing turn, mission, or room task now.

use std::collections::HashSet;

use massorca_core_agents::Agents;
use massorca_core_store::{BotRow, Store, TaskOrigin, TaskRow, TeamRow};
use massorca_protocol::ErrorBody;
use massorca_protocol::methods::agents::ActivityState;
use massorca_protocol::methods::tasks::CardState;
use massorca_protocol::methods::team_room::RoomTyping;

use super::store_error;
use super::task_state::{self, Session};

/// Active speakers in the Conference room now: Coordinator (if routing/planning), Monitor (if awake),
/// user bots in team order, and active ephemeral Swarm workers in creation order, once each.
pub(super) fn typing(
    store: &Store,
    agents: &Agents,
    team: &TeamRow,
    bots: &[BotRow],
) -> Result<Vec<RoomTyping>, ErrorBody> {
    let mut entries = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push_unique = |bot_id: String, bot_name: String| {
        if seen.insert(bot_id.clone()) {
            entries.push(RoomTyping { bot_id, bot_name });
        }
    };

    let active_missions = store
        .list_team_missions(&team.id, false)
        .map_err(store_error)?;
    let open_routes = store.open_team_room_swarm_routes().map_err(store_error)?;

    let mut coordinator_active = false;
    for route in open_routes.into_iter().filter(|r| r.team_id == team.id) {
        let active = match route.session_id.as_deref() {
            Some(session) => is_session_working(agents, session)?,
            None => true,
        };
        if active {
            coordinator_active = true;
            break;
        }
    }
    if !coordinator_active {
        for mission in &active_missions {
            if mission.status == "planning" {
                coordinator_active = true;
                break;
            }
            if let Some(session) = mission.coordinator_session_id.as_deref()
                && is_session_working(agents, session)?
            {
                coordinator_active = true;
                break;
            }
        }
    }
    if coordinator_active {
        let coordinator_id = store
            .get_team_system_role(&team.id, "coordinator")
            .map_err(store_error)?
            .map_or_else(|| format!("{}:coordinator", team.id), |r| r.id);
        push_unique(coordinator_id, "Coordinator".to_owned());
    }

    let monitor_role = store
        .get_team_system_role(&team.id, "monitor")
        .map_err(store_error)?;
    let monitor_enabled = monitor_role.as_ref().is_none_or(|r| r.enabled);
    let monitor_active = monitor_enabled && super::swarm_monitor::is_typing(&team.id);
    if monitor_active {
        let monitor_id = monitor_role.map_or_else(|| format!("{}:monitor", team.id), |r| r.id);
        push_unique(monitor_id, "Monitor".to_owned());
    }

    let mut working_bots: Vec<String> = Vec::new();
    for line in store
        .open_team_room_replies(&team.id)
        .map_err(store_error)?
    {
        let (Some(bot), Some(session)) = (line.reply_bot_id, line.reply_session.as_deref()) else {
            continue;
        };
        if is_session_working(agents, session)? {
            working_bots.push(bot);
        }
    }
    let tasks = store.list_tasks(Some(&team.id)).map_err(store_error)?;
    for task in &tasks {
        if !is_room_task_working(agents, task)? {
            continue;
        }
        if let Some(bot) = &task.bot_id {
            working_bots.push(bot.clone());
        }
    }
    for bot in bots {
        if working_bots.contains(&bot.id) {
            push_unique(bot.id.clone(), bot.name.clone());
        }
    }

    for worker in store
        .list_team_swarm_workers(&team.id, None, false)
        .map_err(store_error)?
    {
        if worker.status != "running" {
            continue;
        }
        let worker_active = if let Some(task_id) = worker.task_id.as_deref()
            && let Some(task) = tasks.iter().find(|t| t.id == task_id)
        {
            is_task_working(agents, task)?
        } else if let Some(session) = worker.session_id.as_deref() {
            is_session_working(agents, session)?
        } else {
            false
        };
        if worker_active {
            push_unique(worker.id, worker.name);
        }
    }

    Ok(entries)
}

fn is_session_working(agents: &Agents, session_id: &str) -> Result<bool, ErrorBody> {
    let session = task_state::load_id(agents, session_id)?;
    Ok(task_state::is_running(&session)
        && matches!(
            &session,
            Session::Known(shown)
                if shown
                    .activity
                    .as_ref()
                    .is_none_or(|activity| activity.state != ActivityState::Done)
        ))
}

fn is_room_task_working(agents: &Agents, task: &TaskRow) -> Result<bool, ErrorBody> {
    if task.origin != TaskOrigin::Room {
        return Ok(false);
    }
    is_task_working(agents, task)
}

fn is_task_working(agents: &Agents, task: &TaskRow) -> Result<bool, ErrorBody> {
    if task.session_id.is_none() || task.outcome.is_some() {
        return Ok(false);
    }
    let shown = task_state::load(agents, task)?;
    Ok(task_state::standing(task, &shown).state == CardState::Working)
}

#[cfg(test)]
mod tests {
    use massorca_core_store::{
        TaskOrigin, TaskRow, TeamMissionRow, TeamMissionTaskRow, TeamRoomMessageRow,
        TeamRoomSwarmRouteRow, TeamRow, TeamSwarmWorkerRow, new_id, now_ms,
    };

    use super::*;
    use crate::features::teams::swarm::ensure_defaults;
    use crate::features::teams::task_start::run_scope_tests::agents_over;

    #[test]
    fn typing_reports_coordinator_monitor_user_bots_and_active_swarm_workers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("in-memory store");
        let agents = agents_over(&store, dir.path());
        let now = now_ms();

        let team = TeamRow {
            id: new_id(),
            name: "swarm-typing".to_owned(),
            purpose: String::new(),
            character: "triangle".to_owned(),
            access: "default".to_owned(),
            workspaces: false,
            created_at: now,
        };
        store.insert_team(&team).expect("insert team");
        ensure_defaults(&store, &team.id, now).expect("ensure swarm defaults");

        let mara = BotRow {
            id: new_id(),
            team_id: team.id.clone(),
            name: "Mara".to_owned(),
            job: "Backend".to_owned(),
            kind: "claude".to_owned(),
            model: None,
            effort: None,
            lead: false,
            created_at: now,
        };
        store.insert_bot(&mara).expect("insert bot");
        let bots = store.list_bots(&team.id).expect("list bots");

        assert!(typing(&store, &agents, &team, &bots).unwrap().is_empty());

        // 1. Open Swarm classification route (pending session) reports Coordinator.
        let person_msg = TeamRoomMessageRow {
            id: new_id(),
            team_id: team.id.clone(),
            author: "person".to_owned(),
            bot_id: None,
            text: "Plan the fix".to_owned(),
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
            channel: "conference".to_owned(),
            truncated: false,
            session_id: None,
            created_at: now,
        };
        store
            .insert_team_room_message(&person_msg)
            .expect("insert person line");
        store
            .insert_team_room_swarm_route(&TeamRoomSwarmRouteRow {
                message_id: person_msg.id.clone(),
                team_id: team.id.clone(),
                session_id: None,
                project_id: None,
                start: true,
                admin: false,
                state: "open".to_owned(),
                origin_team_id: None,
                origin_room_message_id: None,
                created_at: now,
            })
            .expect("insert open route");

        let with_coord = typing(&store, &agents, &team, &bots).unwrap();
        assert_eq!(
            with_coord,
            vec![RoomTyping {
                bot_id: format!("{}:coordinator", team.id),
                bot_name: "Coordinator".to_owned(),
            }]
        );

        // Settle the route -> Coordinator clears.
        store
            .claim_team_room_swarm_route(&person_msg.id)
            .expect("claim route");
        assert!(typing(&store, &agents, &team, &bots).unwrap().is_empty());

        // 2. Active mission with awake Monitor and planning status + running worker.
        let mission = TeamMissionRow {
            id: new_id(),
            team_id: team.id.clone(),
            room_message_id: Some(person_msg.id.clone()),
            title: "Build".to_owned(),
            goal: "Build".to_owned(),
            status: "planning".to_owned(),
            coordinator_session_id: None,
            monitor_state: "awake".to_owned(),
            monitor_last_check_at: None,
            origin_team_id: None,
            origin_room_message_id: None,
            created_at: now,
            updated_at: now,
            closed_at: None,
        };
        store.insert_team_mission(&mission).expect("insert mission");

        let running_worker = TeamSwarmWorkerRow {
            id: new_id(),
            team_id: team.id.clone(),
            mission_id: mission.id.clone(),
            name: "implementer".to_owned(),
            role: "Implementer".to_owned(),
            brief: "Implement feature".to_owned(),
            character: "square".to_owned(),
            kind: "claude".to_owned(),
            model: None,
            effort: None,
            read_only: false,
            status: "running".to_owned(),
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
        store
            .insert_team_swarm_worker(&running_worker)
            .expect("insert worker without session yet");
        // Worker without live session or working task is not reported as typing, and Monitor is
        // not reported until a mission task is actually running.
        let planning_typing = typing(&store, &agents, &team, &bots).unwrap();
        assert_eq!(
            planning_typing,
            vec![RoomTyping {
                bot_id: format!("{}:coordinator", team.id),
                bot_name: "Coordinator".to_owned(),
            }]
        );

        // Running mission task + awake Monitor must NOT stay permanently typing when idle.
        store
            .insert_team_mission_task(&TeamMissionTaskRow {
                id: new_id(),
                mission_id: mission.id.clone(),
                team_id: team.id.clone(),
                task_id: None,
                bot_id: None,
                worker_id: Some(running_worker.id.clone()),
                role: "Implementer".to_owned(),
                brief: "Implement feature".to_owned(),
                read_only: false,
                queue_state: "running".to_owned(),
                queue_position: 1,
                workspace_id: None,
                branch: None,
                bring_back_status: None,
                bring_back_commit: None,
                bring_back_conflicts: None,
                created_at: now,
                updated_at: now,
            })
            .expect("insert running mission task");
        let idle_with_awake_monitor = typing(&store, &agents, &team, &bots).unwrap();
        assert_eq!(
            idle_with_awake_monitor,
            vec![RoomTyping {
                bot_id: format!("{}:coordinator", team.id),
                bot_name: "Coordinator".to_owned(),
            }]
        );

        // Monitor is reported only while actively checking, and clears once check_active_missions finishes.
        crate::features::teams::swarm_monitor::set_typing(&team.id, true);
        let while_checking = typing(&store, &agents, &team, &bots).unwrap();
        assert_eq!(
            while_checking,
            vec![
                RoomTyping {
                    bot_id: format!("{}:coordinator", team.id),
                    bot_name: "Coordinator".to_owned(),
                },
                RoomTyping {
                    bot_id: format!("{}:monitor", team.id),
                    bot_name: "Monitor".to_owned(),
                },
            ]
        );
        crate::features::teams::swarm_monitor::check_active_missions(
            &store,
            &agents,
            now + 400_000,
            crate::features::teams::swarm_monitor::DEFAULT_STALL_THRESHOLD_MS,
        )
        .expect("check clears monitor typing");
        let after_notice = typing(&store, &agents, &team, &bots).unwrap();
        assert_eq!(
            after_notice,
            vec![RoomTyping {
                bot_id: format!("{}:coordinator", team.id),
                bot_name: "Coordinator".to_owned(),
            }]
        );

        // Link a running task with an unverifiable/active session? Let's test completed vs active task guard:
        let done_task = TaskRow {
            id: new_id(),
            team_id: team.id.clone(),
            project_id: None,
            bot_id: None,
            title: "Done task".to_owned(),
            body: "Done".to_owned(),
            origin: TaskOrigin::Room,
            session_id: Some("missing-session".to_owned()),
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            created_at: now,
            updated_at: now,
        };
        store.insert_task(&done_task).expect("insert task");
        // Forgotten session is Stopped, not Working, so not typing.
        assert!(!is_task_working(&agents, &done_task).unwrap());

        // Worker with settled outcome no longer shows as typing.
        store
            .update_team_swarm_worker_state(
                &running_worker.id,
                "archived",
                None,
                None,
                None,
                now + 5,
                Some(now + 5),
            )
            .unwrap();
        let after_archive = typing(&store, &agents, &team, &bots).unwrap();
        assert!(
            !after_archive.iter().any(|t| t.bot_name == "implementer"),
            "archived worker must not remain in typing list: {after_archive:?}"
        );
    }
}
