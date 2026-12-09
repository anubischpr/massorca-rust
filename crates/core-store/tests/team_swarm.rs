//! Swarm Mode store tables (migration 0244): system roles, concurrency cap, missions, ephemeral workers, lane queue,
//! and room swarm senders/routes.

use massorca_core_store::{
    DEFAULT_MAX_CONCURRENT_WORKERS, Store, TeamMissionRow, TeamMissionTaskRow, TeamRoomMessageRow,
    TeamRoomSwarmRouteRow, TeamRoomSwarmSenderRow, TeamRow, TeamSwarmWorkerRow, new_id, now_ms,
};

fn team(store: &Store, name: &str) -> TeamRow {
    let row = TeamRow {
        id: new_id(),
        name: name.to_owned(),
        purpose: String::new(),
        character: "triangle".to_owned(),
        access: "full".to_owned(),
        workspaces: false,
        created_at: now_ms(),
    };
    store.insert_team(&row).unwrap();
    row
}

#[test]
fn system_roles_and_config_provision_deterministically_and_idempotently() {
    let store = Store::open_in_memory().unwrap();
    let row = team(&store, "alpha");

    store
        .ensure_team_swarm_defaults(&row.id, "claude", Some("haiku"), row.created_at)
        .unwrap();
    store
        .ensure_team_swarm_defaults(&row.id, "codex", Some("gpt-6-luna"), row.created_at + 100)
        .unwrap();

    let cfg = store.get_team_swarm_config(&row.id).unwrap().unwrap();
    assert_eq!(cfg.max_concurrent_workers, DEFAULT_MAX_CONCURRENT_WORKERS);

    let roles = store.list_team_system_roles(&row.id).unwrap();
    assert_eq!(roles.len(), 2);
    assert_eq!(roles[0].role, "coordinator");
    assert_eq!(roles[0].character, "hexagon");
    assert_eq!(roles[0].kind, "claude");
    assert_eq!(roles[0].model, None);
    assert_eq!(roles[1].role, "monitor");
    assert_eq!(roles[1].character, "diamond");
    assert_eq!(roles[1].kind, "claude");
    assert_eq!(roles[1].model.as_deref(), Some("haiku"));
}

#[test]
fn missions_workers_queue_and_senders_round_trip_and_cascade_on_team_delete() {
    let store = Store::open_in_memory().unwrap();
    let t = team(&store, "alpha");
    let now = now_ms();
    store
        .ensure_team_swarm_defaults(&t.id, "claude", Some("haiku"), now)
        .unwrap();

    let msg = TeamRoomMessageRow {
        id: new_id(),
        team_id: t.id.clone(),
        author: "person".to_owned(),
        bot_id: None,
        text: "Build auth".to_owned(),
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
    store.insert_team_room_message(&msg).unwrap();

    let mission = TeamMissionRow {
        id: new_id(),
        team_id: t.id.clone(),
        room_message_id: Some(msg.id.clone()),
        title: "Build auth".to_owned(),
        goal: "Build auth".to_owned(),
        status: "active".to_owned(),
        coordinator_session_id: None,
        monitor_state: "awake".to_owned(),
        monitor_last_check_at: None,
        origin_team_id: None,
        origin_room_message_id: None,
        created_at: now,
        updated_at: now,
        closed_at: None,
    };
    store.insert_team_mission(&mission).unwrap();
    assert!(store.has_active_team_missions().unwrap());

    let worker = TeamSwarmWorkerRow {
        id: new_id(),
        team_id: t.id.clone(),
        mission_id: mission.id.clone(),
        name: "auth-builder".to_owned(),
        role: "Backend Engineer".to_owned(),
        brief: "Implement login".to_owned(),
        character: "blob".to_owned(),
        kind: "claude".to_owned(),
        model: None,
        effort: None,
        read_only: false,
        status: "running".to_owned(),
        task_id: None,
        session_id: Some("sess-1".to_owned()),
        workspace_id: Some("ws-1".to_owned()),
        branch: Some("feat-auth".to_owned()),
        bring_back_status: Some("pending".to_owned()),
        bring_back_commit: None,
        bring_back_conflicts: None,
        created_at: now,
        updated_at: now,
        closed_at: None,
    };
    store.insert_team_swarm_worker(&worker).unwrap();
    assert_eq!(
        store
            .find_team_swarm_worker_by_session("sess-1")
            .unwrap()
            .as_ref()
            .map(|w| w.name.as_str()),
        Some("auth-builder")
    );

    let mt = TeamMissionTaskRow {
        id: new_id(),
        mission_id: mission.id.clone(),
        team_id: t.id.clone(),
        task_id: None,
        bot_id: None,
        worker_id: Some(worker.id.clone()),
        role: "Backend Engineer".to_owned(),
        brief: "Implement login".to_owned(),
        read_only: false,
        queue_state: "queued".to_owned(),
        queue_position: store.next_team_queue_position(&t.id).unwrap(),
        workspace_id: None,
        branch: None,
        bring_back_status: None,
        bring_back_commit: None,
        bring_back_conflicts: None,
        created_at: now,
        updated_at: now,
    };
    store.insert_team_mission_task(&mt).unwrap();
    assert_eq!(store.list_team_queue_tasks(&t.id).unwrap().len(), 1);

    store
        .insert_team_room_swarm_sender(&TeamRoomSwarmSenderRow {
            message_id: msg.id.clone(),
            sender_kind: "coordinator".to_owned(),
            sender_id: Some(format!("{}:coordinator", t.id)),
            sender_name: "Coordinator".to_owned(),
            character: "hexagon".to_owned(),
        })
        .unwrap();
    assert_eq!(store.list_team_room_swarm_senders(&t.id).unwrap().len(), 1);

    store
        .insert_team_room_swarm_route(&TeamRoomSwarmRouteRow {
            message_id: msg.id.clone(),
            team_id: t.id.clone(),
            session_id: None,
            project_id: None,
            start: true,
            admin: false,
            state: "open".to_owned(),
            origin_team_id: None,
            origin_room_message_id: None,
            created_at: now,
        })
        .unwrap();
    assert!(
        store
            .claim_team_room_swarm_route(&msg.id)
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .claim_team_room_swarm_route(&msg.id)
            .unwrap()
            .is_none()
    );

    assert!(store.delete_team(&t.id).unwrap());
    assert!(!store.has_active_team_missions().unwrap());
    assert!(store.list_team_system_roles(&t.id).unwrap().is_empty());
}
