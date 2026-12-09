//! Bot Teams Swarm Mode integration tests over the wire (`team-swarm/1`, decision 0250).

use massorca_protocol::codes;
use massorca_protocol::methods::events::TOPIC_TEAM_SWARM_CHANGED;
use massorca_protocol::methods::projects::{ProjectAddParams, ProjectKind};
use massorca_protocol::methods::tasks::{Column, TaskListParams};
use massorca_protocol::methods::team_room::{TeamRoomListParams, TeamRoomPostParams};
use massorca_protocol::methods::teams::{
    BotAddParams, BotRemoveParams, MissionStatus, MissionTaskQueueState, MonitorState,
    SwarmCharacter, SwarmSenderKind, SwarmWorkerStatus, SystemRoleKind, TeamCreateParams,
    TeamMissionListParams, TeamMissionRef, TeamProjectAddParams, TeamRef,
    TeamSwarmConfigUpdateParams, TeamSwarmWorkerListParams, TeamSystemRoleUpdateParams,
};

use super::common::{connect, remote_code, start, stop, temp_home};

fn room_post(team: &str, text: &str, start: Option<bool>) -> TeamRoomPostParams {
    TeamRoomPostParams {
        team: team.to_owned(),
        text: text.to_owned(),
        bot: None,
        to: None,
        session: None,
        agent_token: None,
        start,
        reply_to: None,
        ask: None,
        route: None,
    }
}

#[tokio::test]
async fn team_receives_fixed_coordinator_and_monitor_roles_separate_from_user_bots() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    let created = client
        .team_create(&TeamCreateParams {
            name: "swarm-alpha".to_owned(),
            purpose: Some("Swarm core tests".to_owned()),
            character: None,
            access: None,
            workspaces: None,
        })
        .await
        .expect("team.create");

    let roles = client
        .team_system_role_list(&TeamRef {
            team: created.id.clone(),
        })
        .await
        .expect("team.system_role_list");
    assert_eq!(roles.roles.len(), 2);
    let coord = roles
        .roles
        .iter()
        .find(|r| r.role == SystemRoleKind::Coordinator)
        .expect("Coordinator role");
    let monitor = roles
        .roles
        .iter()
        .find(|r| r.role == SystemRoleKind::Monitor)
        .expect("Monitor role");
    assert_eq!(coord.character, SwarmCharacter::Hexagon);
    assert_eq!(monitor.character, SwarmCharacter::Diamond);
    assert_eq!(monitor.model.as_deref(), Some("haiku"));

    let bots = client
        .team_bot_list(&TeamRef {
            team: "swarm-alpha".to_owned(),
        })
        .await
        .expect("team.bot_list");
    assert!(
        bots.bots.is_empty(),
        "system roles must stay separated from user bot roster"
    );

    // Non-deletable and reserved names cannot be hijacked via bot CRUD.
    let rm_coord = client
        .team_bot_remove(&BotRemoveParams {
            team: "swarm-alpha".to_owned(),
            bot: "Coordinator".to_owned(),
            unassign: false,
        })
        .await
        .expect_err("cannot remove Coordinator");
    assert_eq!(remote_code(&rm_coord), codes::TEAM_SYSTEM_ROLE_FIXED);

    let add_monitor = client
        .team_bot_add(&BotAddParams {
            team: "swarm-alpha".to_owned(),
            name: "Monitor".to_owned(),
            job: "Impostor".to_owned(),
            kind: "claude".to_owned(),
            model: None,
            effort: None,
            lead: false,
            skills: Vec::new(),
            character: None,
        })
        .await
        .expect_err("cannot add user bot named Monitor");
    assert_eq!(remote_code(&add_monitor), codes::TEAM_SYSTEM_ROLE_FIXED);

    // System role configuration is mutable (`character`, `model`).
    let updated_monitor = client
        .team_system_role_update(&TeamSystemRoleUpdateParams {
            team: "swarm-alpha".to_owned(),
            role: SystemRoleKind::Monitor,
            character: Some(SwarmCharacter::Blob),
            kind: Some("claude".to_owned()),
            model: Some("sonnet".to_owned()),
            effort: None,
            enabled: Some(true),
        })
        .await
        .expect("team.system_role_update");
    assert_eq!(updated_monitor.character, SwarmCharacter::Blob);
    assert_eq!(updated_monitor.model.as_deref(), Some("sonnet"));

    stop(running).await;
}

#[tokio::test]
async fn zero_bot_team_conversations_answer_without_tasks_and_work_requests_launch_missions() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    client
        .team_create(&TeamCreateParams {
            name: "minute-zero".to_owned(),
            purpose: None,
            character: None,
            access: None,
            workspaces: None,
        })
        .await
        .expect("team.create");

    // Conversation / quick query works with 0 user bots, creates 0 tasks, 0 workers, Monitor stays Sleeping.
    let chat = client
        .team_room_post(&room_post(
            "minute-zero",
            "Hello, what is the status?",
            None,
        ))
        .await
        .expect("conversation post");
    assert_eq!(chat.messages.len(), 2);
    assert_eq!(chat.messages[1].bot_name.as_deref(), Some("Coordinator"));
    assert!(chat.messages[1].task.is_none());

    let tasks_after_chat = client
        .task_list(&TaskListParams {
            team: Some("minute-zero".to_owned()),
            project: None,
            bot: None,
            column: None,
        })
        .await
        .expect("task.list");
    assert!(tasks_after_chat.tasks.is_empty());

    let swarm_before = client
        .team_swarm_show(&TeamRef {
            team: "minute-zero".to_owned(),
        })
        .await
        .expect("team.swarm_show");
    assert_eq!(swarm_before.config.max_concurrent_workers, 5);
    assert_eq!(swarm_before.monitor_state, MonitorState::Sleeping);
    assert!(swarm_before.missions.is_empty());
    assert!(swarm_before.active_workers.is_empty());
    assert!(
        swarm_before
            .room_senders
            .iter()
            .any(|s| s.kind == SwarmSenderKind::Coordinator && s.name == "Coordinator")
    );

    // Work request decomposes subtasks, spawns ephemeral dynamic workers, and wakes Monitor.
    let mut events = client.subscribe_events().await.expect("subscribe");
    let work = client
        .team_room_post(&room_post(
            "minute-zero",
            "1. Review auth flow\n2. Implement JWT refresh\n3. Write tests",
            Some(false),
        ))
        .await
        .expect("work post");
    assert_eq!(work.messages[1].bot_name.as_deref(), Some("Coordinator"));

    let swarm_after = client
        .team_swarm_show(&TeamRef {
            team: "minute-zero".to_owned(),
        })
        .await
        .expect("team.swarm_show after work");
    assert_eq!(swarm_after.monitor_state, MonitorState::Awake);
    assert_eq!(swarm_after.missions.len(), 1);
    let mission = &swarm_after.missions[0];
    assert_eq!(mission.status, MissionStatus::Active);
    assert_eq!(mission.tasks.len(), 3);
    assert_eq!(mission.workers.len(), 3);
    assert!(
        mission.tasks[0].read_only,
        "first subtask inferred read-only"
    );
    assert!(!mission.tasks[1].read_only);
    assert!(!mission.tasks[2].read_only);

    // Permanent user bot roster remains unpolluted by ephemeral workers.
    let user_bots = client
        .team_bot_list(&TeamRef {
            team: "minute-zero".to_owned(),
        })
        .await
        .expect("team.bot_list");
    assert!(user_bots.bots.is_empty());

    // Parallel conversational message while mission is active does not block.
    let followup = client
        .team_room_post(&room_post("minute-zero", "Quick status check?", None))
        .await
        .expect("non-blocking followup");
    assert!(
        followup.messages[1]
            .text
            .contains("1 active mission(s), 3 active ephemeral worker(s)"),
        "Coordinator reports live mission progress: {}",
        followup.messages[1].text
    );

    // Cancelling the mission closes queued/open tasks, archives ephemeral workers, and puts Monitor back to sleep.
    let cancelled = client
        .team_mission_cancel(&TeamMissionRef {
            mission: mission.id.clone(),
        })
        .await
        .expect("team.mission_cancel");
    assert_eq!(cancelled.status, MissionStatus::Cancelled);

    let workers_all = client
        .team_swarm_worker_list(&TeamSwarmWorkerListParams {
            team: "minute-zero".to_owned(),
            mission: Some(mission.id.clone()),
            include_archived: true,
        })
        .await
        .expect("team.swarm_worker_list");
    assert_eq!(workers_all.workers.len(), 3);
    assert!(
        workers_all
            .workers
            .iter()
            .all(|w| w.status == SwarmWorkerStatus::Archived)
    );

    let swarm_final = client
        .team_swarm_show(&TeamRef {
            team: "minute-zero".to_owned(),
        })
        .await
        .expect("team.swarm_show after cancel");
    assert_eq!(swarm_final.monitor_state, MonitorState::Sleeping);
    assert!(swarm_final.active_workers.is_empty());

    let mut saw_swarm_event = false;
    while let Ok(Some(Ok(ev))) = tokio::time::timeout(
        std::time::Duration::from_millis(200),
        events.next_as::<massorca_protocol::methods::events::ChangeEvent>(),
    )
    .await
    {
        if ev.topic == TOPIC_TEAM_SWARM_CHANGED {
            saw_swarm_event = true;
            break;
        }
    }
    assert!(saw_swarm_event, "expected team.swarm_changed event");

    stop(running).await;
}

#[tokio::test]
async fn mention_fast_path_skips_swarm_and_concurrency_cap_queues_overflow() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    client
        .team_create(&TeamCreateParams {
            name: "lanes".to_owned(),
            purpose: None,
            character: None,
            access: None,
            workspaces: None,
        })
        .await
        .expect("team.create");

    client
        .team_bot_add(&BotAddParams {
            team: "lanes".to_owned(),
            name: "Rusty".to_owned(),
            job: "Writes Rust backend and parser code".to_owned(),
            kind: "claude".to_owned(),
            model: None,
            effort: None,
            lead: false,
            skills: vec!["rust".to_owned(), "parser".to_owned()],
            character: None,
        })
        .await
        .expect("add Rusty");

    // 1. `@SpecificUserBot` takes direct fast path without creating missions, dynamic workers, or waking Monitor.
    let direct = client
        .team_room_post(&room_post(
            "lanes",
            "@Rusty format the module cleanly",
            Some(false),
        ))
        .await
        .expect("direct mention");
    assert_eq!(direct.messages[1].bot_name.as_deref(), Some("Rusty"));
    let swarm_direct = client
        .team_swarm_show(&TeamRef {
            team: "lanes".to_owned(),
        })
        .await
        .expect("team.swarm_show");
    assert_eq!(swarm_direct.monitor_state, MonitorState::Sleeping);
    assert!(swarm_direct.missions.is_empty());

    // 2. Configure concurrency cap to 2 (0 must be rejected) and submit 4 subtasks -> 2 assigned/prioritized, rest queued.
    let bad_cap = client
        .team_swarm_config_update(&TeamSwarmConfigUpdateParams {
            team: "lanes".to_owned(),
            max_concurrent_workers: 0,
        })
        .await
        .expect_err("cap=0 rejected");
    assert_eq!(remote_code(&bad_cap), codes::REQUEST_INVALID_PARAMS);

    let cfg = client
        .team_swarm_config_update(&TeamSwarmConfigUpdateParams {
            team: "lanes".to_owned(),
            max_concurrent_workers: 2,
        })
        .await
        .expect("cap=2");
    assert_eq!(cfg.max_concurrent_workers, 2);

    // Put Rusty's earlier task in Running/Open? Since it's Open (held) let's keep a clean team test: Rusty is free,
    // so Rusty scores high on "Rust backend parser" subtask while Frontend/Docs/Tests overflow or use ephemeral workers.
    client
        .team_room_post(&room_post(
            "lanes",
            "1. Implement rust parser fix\n2. Review parser tokens\n3. Update docs readme\n4. Write integration tests",
            Some(false),
        ))
        .await
        .expect("launch 4 subtasks");

    let swarm = client
        .team_swarm_show(&TeamRef {
            team: "lanes".to_owned(),
        })
        .await
        .expect("swarm state");
    assert_eq!(swarm.queue.capacity, 2);
    assert_eq!(swarm.missions.len(), 1);
    let m = &swarm.missions[0];
    assert_eq!(m.tasks.len(), 4);
    assert_eq!(
        m.tasks[0].bot_name.as_deref(),
        Some("Rusty"),
        "user roster bot matching skills/job is prioritized first"
    );
    assert_eq!(
        m.tasks
            .iter()
            .filter(|t| t.queue_state == MissionTaskQueueState::Queued)
            .count(),
        4,
        "held start keeps all tasks queued on the Board"
    );
    let room = client
        .team_room_list(&TeamRoomListParams {
            team: "lanes".to_owned(),
            limit: None,
        })
        .await
        .expect("room list");
    assert!(
        room.messages
            .iter()
            .any(|l| l.text.contains("Swarm mission started"))
    );
    assert!(
        room.typing.is_empty(),
        "held mission with only queued tasks does not report typing: {:?}",
        room.typing
    );
    assert_eq!(
        client
            .task_list(&TaskListParams {
                team: Some("lanes".to_owned()),
                project: None,
                bot: None,
                column: Some(Column::Open),
            })
            .await
            .expect("open tasks")
            .tasks
            .len(),
        5
    );
    let missions = client
        .team_mission_list(&TeamMissionListParams {
            team: "lanes".to_owned(),
            include_closed: false,
        })
        .await
        .expect("mission list");
    assert_eq!(missions.missions.len(), 1);
    let shown = client
        .team_mission_show(&TeamMissionRef {
            mission: m.id.clone(),
        })
        .await
        .expect("mission show");
    assert_eq!(shown.id, m.id);

    stop(running).await;
}

#[tokio::test]
async fn spanish_coordinator_replies_and_project_mention_readonly_mission() {
    let home = temp_home();
    let repo_dir = home.path().join("duwest-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let init = massorca_process::command("git")
        .args(["init"])
        .current_dir(&repo_dir)
        .output()
        .expect("git init");
    assert!(init.status.success(), "git init failed");

    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    let project = client
        .project_add(&ProjectAddParams {
            path: repo_dir.to_string_lossy().to_string(),
            name: Some("duwest".to_owned()),
            kind: Some(ProjectKind::Git),
            workspaces_root: None,
            icon: None,
        })
        .await
        .expect("project.add");

    client
        .team_create(&TeamCreateParams {
            name: "es-team".to_owned(),
            purpose: Some("Pruebas en español".to_owned()),
            character: None,
            access: None,
            workspaces: Some(true),
        })
        .await
        .expect("team.create");
    let team_proj = client
        .team_project_add(&TeamProjectAddParams {
            team: "es-team".to_owned(),
            name: "duwest".to_owned(),
            goal: Some("Mantener duwest".to_owned()),
            brief: None,
            source_project: Some(project.id),
            code_source: None,
        })
        .await
        .expect("team.project_add");

    // 1. Spanish conversational question gets Spanish reply and creates 0 tasks.
    let mut ask_post = room_post("es-team", "Hola Coordinator, ¿cómo está el equipo?", None);
    ask_post.ask = Some(true);
    let ask_res = client.team_room_post(&ask_post).await.expect("spanish ask");
    let reply = ask_res.messages.last().expect("coordinator reply");
    assert!(
        reply.text.contains("equipo") && !reply.text.contains("Coordinator here for team"),
        "expected Spanish reply, got: {}",
        reply.text
    );
    assert!(
        client
            .task_list(&TaskListParams {
                team: Some("es-team".to_owned()),
                project: None,
                bot: None,
                column: None,
            })
            .await
            .expect("tasks")
            .tasks
            .is_empty()
    );

    // 2. Spanish work request referencing @project:duwest launches Spanish mission and targets duwest.
    let work_res = client
        .team_room_post(&room_post(
            "es-team",
            "Revisá @project:duwest y explicá la arquitectura",
            Some(false),
        ))
        .await
        .expect("spanish mission");
    let mission_msg = work_res.messages.last().expect("mission notice");
    assert!(
        mission_msg.text.contains("Misión Swarm iniciada"),
        "expected Spanish mission announcement, got: {}",
        mission_msg.text
    );

    let swarm = client
        .team_swarm_show(&TeamRef {
            team: "es-team".to_owned(),
        })
        .await
        .expect("swarm show");
    assert_eq!(swarm.missions.len(), 1);
    assert_eq!(swarm.missions[0].tasks.len(), 2);
    assert!(swarm.missions[0].tasks.iter().all(|t| t.read_only));

    let tasks = client
        .task_list(&TaskListParams {
            team: Some("es-team".to_owned()),
            project: Some(team_proj.id),
            bot: None,
            column: Some(Column::Open),
        })
        .await
        .expect("project tasks");
    assert_eq!(tasks.tasks.len(), 2);

    stop(running).await;
}
