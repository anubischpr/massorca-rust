//! Bot Teams Swarm Mode integration tests over the wire (`team-swarm/1`, decision 0250).

use massorca_protocol::codes;
use massorca_protocol::methods::events::{
    ChangeEvent, TOPIC_TASK_CHANGED, TOPIC_TEAM_CHANGED, TOPIC_TEAM_ROOM_CHANGED,
    TOPIC_TEAM_SWARM_CHANGED,
};
use massorca_protocol::methods::projects::{ProjectAddParams, ProjectKind};
use massorca_protocol::methods::tasks::{Column, TaskListParams};
use massorca_protocol::methods::team_room::{RoomChannel, TeamRoomListParams, TeamRoomPostParams};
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

fn write_fake_kind(
    profile_dir: &std::path::Path,
    id: &str,
    program: serde_json::Value,
    args: serde_json::Value,
    models: serde_json::Value,
    efforts: serde_json::Value,
) {
    let kinds_dir = profile_dir.join("agents").join("kinds");
    std::fs::create_dir_all(&kinds_dir).expect("kinds dir");
    let kind = serde_json::json!({
        "id": id,
        "name": id,
        "program": program,
        "args": args,
        "prompt": { "mode": "argv" },
        "permission_modes": [
            { "id": "read-only", "label": "Read-only", "args": [] },
            { "id": "full-access", "label": "Full", "args": ["--full-access"], "bypass": true }
        ],
        "default_permission_mode": "read-only",
        "model": { "flag": "--model", "choices": models },
        "effort": { "flag": "--effort", "levels": efforts }
    });
    std::fs::write(kinds_dir.join(format!("{id}.json")), kind.to_string()).expect("kind json");
}

#[tokio::test]
async fn ephemeral_workers_route_distinct_models_and_efforts_from_complexity() {
    let home = temp_home();
    let profile_dir = massorca_profile::Profile::resolve_with(
        Some(home.path().to_path_buf()),
        Some("default".to_owned()),
        |_| None,
    )
    .expect("profile")
    .dir()
    .to_path_buf();
    std::fs::create_dir_all(&profile_dir).expect("profile dir");

    let (program, args) = if cfg!(windows) {
        let script = profile_dir.join("swarm_routed.cmd");
        std::fs::write(&script, "@echo off\r\necho ok\r\n").expect("script");
        (
            serde_json::json!(["cmd"]),
            serde_json::json!(["/C", script.to_string_lossy()]),
        )
    } else {
        let script = profile_dir.join("swarm_routed.sh");
        std::fs::write(&script, "#!/bin/sh\necho ok\n").expect("script");
        (
            serde_json::json!(["sh"]),
            serde_json::json!([script.to_string_lossy()]),
        )
    };
    write_fake_kind(
        &profile_dir,
        "swarm-routed",
        program,
        args,
        serde_json::json!([
            { "id": "deep-opus", "label": "Deep", "efforts": ["low", "medium", "high"] },
            { "id": "fast-haiku", "label": "Fast", "efforts": ["low", "medium"] }
        ]),
        serde_json::json!([
            { "id": "low", "label": "Low" },
            { "id": "medium", "label": "Medium" },
            { "id": "high", "label": "High" }
        ]),
    );

    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let kinds = client.agent_kinds().await.expect("agent.kinds");
    let routed_kind = kinds
        .kinds
        .iter()
        .find(|k| k.id == "swarm-routed")
        .expect("swarm-routed kind");
    assert!(
        routed_kind.problems.is_empty() && routed_kind.installed,
        "swarm-routed invalid/uninstalled: {:?}",
        routed_kind
    );

    client
        .team_create(&TeamCreateParams {
            name: "routed-team".to_owned(),
            purpose: None,
            character: None,
            access: Some(massorca_protocol::methods::teams::TeamAccess::Full),
            workspaces: None,
        })
        .await
        .expect("team.create");
    client
        .team_system_role_update(&TeamSystemRoleUpdateParams {
            team: "routed-team".to_owned(),
            role: SystemRoleKind::Coordinator,
            character: None,
            kind: Some("swarm-routed".to_owned()),
            model: Some("deep-opus".to_owned()),
            effort: Some("high".to_owned()),
            enabled: Some(true),
        })
        .await
        .expect("update coordinator");

    // Launch two subtasks: one simple read-only docs check, one complex architecture/security refactor.
    client
        .team_room_post(&room_post(
            "routed-team",
            "1. Check README docs quickly\n2. Design security auth migration and concurrency refactor",
            Some(false),
        ))
        .await
        .expect("launch routed mission");

    let workers = client
        .team_swarm_worker_list(&TeamSwarmWorkerListParams {
            team: "routed-team".to_owned(),
            mission: None,
            include_archived: true,
        })
        .await
        .expect("workers");
    assert_eq!(workers.workers.len(), 2, "two ephemeral workers spawned");
    let models_and_efforts: Vec<(Option<&str>, Option<&str>)> = workers
        .workers
        .iter()
        .map(|w| (w.model.as_deref(), w.effort.as_deref()))
        .collect();
    assert!(
        models_and_efforts.contains(&(Some("fast-haiku"), Some("low"))),
        "simple subtask should route to fast model + low effort: {models_and_efforts:?}"
    );
    assert!(
        models_and_efforts.contains(&(Some("deep-opus"), Some("high"))),
        "complex subtask should route to strong model + high effort: {models_and_efforts:?}"
    );

    stop(running).await;
}

#[tokio::test]
async fn fast_exiting_worker_archives_stderr_and_surfaces_exit_code_in_room() {
    use massorca_protocol::methods::agents::{self, AgentArchive, AgentSessionRef};

    let home = temp_home();
    let repo_dir = home.path().join("duwest-fast");
    std::fs::create_dir_all(&repo_dir).expect("repo dir");
    let init = massorca_process::command("git")
        .args(["init"])
        .current_dir(&repo_dir)
        .output()
        .expect("git init");
    assert!(init.status.success());

    let profile_dir = massorca_profile::Profile::resolve_with(
        Some(home.path().to_path_buf()),
        Some("default".to_owned()),
        |_| None,
    )
    .expect("profile")
    .dir()
    .to_path_buf();
    std::fs::create_dir_all(&profile_dir).expect("profile dir");
    let (program, args) = if cfg!(windows) {
        let script = profile_dir.join("fast_fail.cmd");
        std::fs::write(
            &script,
            "@echo off\r\necho fast-exit-stderr-detail 1>&2\r\nexit /b 1\r\n",
        )
        .expect("script");
        (
            serde_json::json!(["cmd"]),
            serde_json::json!(["/C", script.to_string_lossy()]),
        )
    } else {
        let script = profile_dir.join("fast_fail.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\necho fast-exit-stderr-detail >&2\nexit 1\n",
        )
        .expect("script");
        (
            serde_json::json!(["sh"]),
            serde_json::json!([script.to_string_lossy()]),
        )
    };
    write_fake_kind(
        &profile_dir,
        "fast-fail-cli",
        program,
        args,
        serde_json::json!([{ "id": "fast-model", "label": "Fast", "efforts": ["low", "high"] }]),
        serde_json::json!([{ "id": "low", "label": "Low" }, { "id": "high", "label": "High" }]),
    );

    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let kinds = client.agent_kinds().await.expect("agent.kinds");
    let fail_kind = kinds
        .kinds
        .iter()
        .find(|k| k.id == "fast-fail-cli")
        .expect("fast-fail-cli kind");
    assert!(
        fail_kind.problems.is_empty() && fail_kind.installed,
        "fast-fail-cli invalid/uninstalled: {:?}",
        fail_kind
    );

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
            name: "fast-fail-team".to_owned(),
            purpose: None,
            character: None,
            access: Some(massorca_protocol::methods::teams::TeamAccess::Full),
            workspaces: Some(true),
        })
        .await
        .expect("team.create");
    client
        .team_project_add(&TeamProjectAddParams {
            team: "fast-fail-team".to_owned(),
            name: "duwest".to_owned(),
            goal: None,
            brief: None,
            source_project: Some(project.id),
            code_source: None,
        })
        .await
        .expect("team.project_add");
    client
        .team_system_role_update(&TeamSystemRoleUpdateParams {
            team: "fast-fail-team".to_owned(),
            role: SystemRoleKind::Coordinator,
            character: None,
            kind: Some("fast-fail-cli".to_owned()),
            model: Some("fast-model".to_owned()),
            effort: Some("high".to_owned()),
            enabled: Some(true),
        })
        .await
        .expect("set coordinator");

    // Disable live Coordinator turn so deterministic planning runs directly with fast-fail-cli worker.
    // Wait: Coordinator with enabled=true works too because fast-fail-cli exits 1 and deterministic fallback launches the mission!
    let mut events = client.subscribe_events().await.expect("events");
    client
        .team_room_post(&room_post(
            "fast-fail-team",
            "Revisa @project:duwest por favor",
            Some(true),
        ))
        .await
        .expect("post work");

    let mut settled_task_session: Option<String> = None;
    let deadline = tokio::time::Instant::now() + super::common::REPLY_WAIT;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(_))) = tokio::time::timeout(
            std::time::Duration::from_millis(250),
            events.next_as::<massorca_protocol::methods::events::ChangeEvent>(),
        )
        .await
        {
            let tasks = client
                .task_list(&TaskListParams {
                    team: Some("fast-fail-team".to_owned()),
                    project: None,
                    bot: None,
                    column: None,
                })
                .await
                .expect("tasks");
            if let Some(t) = tasks.tasks.iter().find(|t| t.outcome.is_some())
                && let Some(sid) = t.session_id.clone()
            {
                let room = client
                    .team_room_list(&TeamRoomListParams {
                        team: "fast-fail-team".to_owned(),
                        limit: None,
                    })
                    .await
                    .expect("room");
                if room
                    .messages
                    .iter()
                    .any(|m| m.text.contains("fast-exit-stderr-detail"))
                {
                    settled_task_session = Some(sid);
                    break;
                }
            }
        }
    }

    let session_id =
        settled_task_session.expect("expected settled fast-fail task reporting stderr");
    let archive: AgentArchive = client
        .call(
            agents::ARCHIVE,
            &AgentSessionRef {
                session: session_id,
            },
        )
        .await
        .expect("agent.archive");
    assert!(archive.released, "fast-exit session archived");
    assert!(
        archive
            .text
            .as_deref()
            .is_some_and(|t| t.contains("fast-exit-stderr-detail")),
        "agent_session_archives must capture <100ms exit stderr: {:?}",
        archive.text
    );

    let room = client
        .team_room_list(&TeamRoomListParams {
            team: "fast-fail-team".to_owned(),
            limit: None,
        })
        .await
        .expect("final room");
    assert!(
        !room.messages.iter().any(
            |m| m.text.contains("Waiting for you") || m.text.contains("Esperando tu respuesta")
        ),
        "swarm must never post Waiting-for-you user cards: {:?}",
        room.messages
    );
    assert!(
        room.messages
            .iter()
            .any(|m| m.text.contains("@Coordinator [blocked]")
                && m.text.contains("fast-exit-stderr-detail")),
        "expected @Coordinator [blocked] report with stderr: {:?}",
        room.messages
    );

    stop(running).await;
}

#[tokio::test]
async fn failed_bot_reassignment_preserves_attribution_and_session_ref_over_wire() {
    let home = temp_home();
    let profile_dir = massorca_profile::Profile::resolve_with(
        Some(home.path().to_path_buf()),
        Some("default".to_owned()),
        |_| None,
    )
    .expect("profile")
    .dir()
    .to_path_buf();
    std::fs::create_dir_all(&profile_dir).expect("profile dir");

    let (fail_prog, fail_args) = if cfg!(windows) {
        let script = profile_dir.join("javier_fail_wire.cmd");
        std::fs::write(
            &script,
            "@echo off\r\necho javier-wire-failure 1>&2\r\nexit /b 1\r\n",
        )
        .expect("fail script");
        (
            serde_json::json!(["cmd"]),
            serde_json::json!(["/C", script.to_string_lossy()]),
        )
    } else {
        let script = profile_dir.join("javier_fail_wire.sh");
        std::fs::write(&script, "#!/bin/sh\necho javier-wire-failure >&2\nexit 1\n")
            .expect("fail script");
        (
            serde_json::json!(["sh"]),
            serde_json::json!([script.to_string_lossy()]),
        )
    };
    write_fake_kind(
        &profile_dir,
        "javier-wire-fail",
        fail_prog,
        fail_args,
        serde_json::json!([{ "id": "fast-model", "label": "Fast", "efforts": ["low"] }]),
        serde_json::json!([{ "id": "low", "label": "Low" }]),
    );

    let (ok_prog, ok_args) = if cfg!(windows) {
        let script = profile_dir.join("estrellita_hold.cmd");
        std::fs::write(
            &script,
            "@echo off\r\npowershell -NoProfile -Command \"Start-Sleep -Seconds 2\"\r\n",
        )
        .expect("ok script");
        (
            serde_json::json!(["cmd"]),
            serde_json::json!(["/C", script.to_string_lossy()]),
        )
    } else {
        let script = profile_dir.join("estrellita_hold.sh");
        std::fs::write(&script, "#!/bin/sh\nsleep 2\n").expect("ok script");
        (
            serde_json::json!(["sh"]),
            serde_json::json!([script.to_string_lossy()]),
        )
    };
    write_fake_kind(
        &profile_dir,
        "estrellita-wire-ok",
        ok_prog,
        ok_args,
        serde_json::json!([{ "id": "fast-model", "label": "Fast", "efforts": ["low"] }]),
        serde_json::json!([{ "id": "low", "label": "Low" }]),
    );

    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let kinds = client.agent_kinds().await.expect("agent.kinds");
    assert!(
        kinds
            .kinds
            .iter()
            .any(|k| k.id == "javier-wire-fail" && k.installed)
    );
    assert!(
        kinds
            .kinds
            .iter()
            .any(|k| k.id == "estrellita-wire-ok" && k.installed)
    );

    client
        .team_create(&TeamCreateParams {
            name: "reassign-wire".to_owned(),
            purpose: None,
            character: None,
            access: Some(massorca_protocol::methods::teams::TeamAccess::Full),
            workspaces: None,
        })
        .await
        .expect("team.create");
    client
        .team_bot_add(&BotAddParams {
            team: "reassign-wire".to_owned(),
            name: "Estrellita".to_owned(),
            job: "Reviews logs".to_owned(),
            kind: "estrellita-wire-ok".to_owned(),
            model: None,
            effort: None,
            lead: false,
            skills: vec!["logs".to_owned()],
            character: None,
        })
        .await
        .expect("add Estrellita");
    client
        .team_bot_add(&BotAddParams {
            team: "reassign-wire".to_owned(),
            name: "Javier".to_owned(),
            job: "Reviews logs and builds audit reports".to_owned(),
            kind: "javier-wire-fail".to_owned(),
            model: None,
            effort: None,
            lead: true,
            skills: vec![
                "review".to_owned(),
                "logs".to_owned(),
                "builds".to_owned(),
                "audit".to_owned(),
            ],
            character: None,
        })
        .await
        .expect("add Javier");
    client
        .team_system_role_update(&TeamSystemRoleUpdateParams {
            team: "reassign-wire".to_owned(),
            role: SystemRoleKind::Coordinator,
            character: None,
            kind: Some("javier-wire-fail".to_owned()),
            model: None,
            effort: None,
            enabled: Some(false),
        })
        .await
        .expect("disable live coordinator turn");

    client
        .team_room_post(&room_post(
            "reassign-wire",
            "Review logs and builds audit",
            Some(true),
        ))
        .await
        .expect("launch mission");

    let deadline = tokio::time::Instant::now() + super::common::REPLY_WAIT;
    let mut last_tasks = Vec::new();
    let mut reassigned_found = false;
    while tokio::time::Instant::now() < deadline {
        let tasks = client
            .task_list(&TaskListParams {
                team: Some("reassign-wire".to_owned()),
                project: None,
                bot: None,
                column: None,
            })
            .await
            .expect("tasks");
        if tasks.tasks.len() >= 2
            && tasks.tasks.iter().any(|t| {
                t.body
                    .contains("Assigned: Javier · Reassigned to: Estrellita")
                    && t.body.contains("session `")
            })
        {
            reassigned_found = true;
            break;
        }
        last_tasks = tasks.tasks;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(
        reassigned_found,
        "expected reassigned task preserving initial/target attribution and session reference; tasks={last_tasks:?}"
    );

    let room = client
        .team_room_list(&TeamRoomListParams {
            team: "reassign-wire".to_owned(),
            limit: None,
        })
        .await
        .expect("room list");
    assert!(
        room.messages
            .iter()
            .any(|m| m.text.contains("@Estrellita") && m.text.contains("@Javier")),
        "expected Coordinator reassignment notice naming both bots: {:?}",
        room.messages
    );

    stop(running).await;
}

#[tokio::test]
async fn cross_team_delegation_publishes_live_events_for_both_teams_and_routes_channels() {
    let home = temp_home();
    let profile_dir = massorca_profile::Profile::resolve_with(
        Some(home.path().to_path_buf()),
        Some("default".to_owned()),
        |_| None,
    )
    .expect("profile")
    .dir()
    .to_path_buf();
    std::fs::create_dir_all(&profile_dir).expect("profile dir");

    let (program, args) = if cfg!(windows) {
        let script = profile_dir.join("mkt_worker.cmd");
        std::fs::write(&script, "@echo off\r\necho marketing-output-ok\r\n").expect("script");
        (
            serde_json::json!(["cmd"]),
            serde_json::json!(["/C", script.to_string_lossy()]),
        )
    } else {
        let script = profile_dir.join("mkt_worker.sh");
        std::fs::write(&script, "#!/bin/sh\necho marketing-output-ok\n").expect("script");
        (
            serde_json::json!(["sh"]),
            serde_json::json!([script.to_string_lossy()]),
        )
    };
    write_fake_kind(
        &profile_dir,
        "mkt-worker-cli",
        program,
        args,
        serde_json::json!([{ "id": "fast-model", "label": "Fast", "efforts": ["low"] }]),
        serde_json::json!([{ "id": "low", "label": "Low" }]),
    );

    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    let team_a = client
        .team_create(&TeamCreateParams {
            name: "Product".to_owned(),
            purpose: Some("Core app features".to_owned()),
            character: None,
            access: Some(massorca_protocol::methods::teams::TeamAccess::Full),
            workspaces: None,
        })
        .await
        .expect("create Product");
    let team_b = client
        .team_create(&TeamCreateParams {
            name: "Marketing".to_owned(),
            purpose: Some("Marketing campaigns, social copy, and launch messaging".to_owned()),
            character: None,
            access: Some(massorca_protocol::methods::teams::TeamAccess::Full),
            workspaces: None,
        })
        .await
        .expect("create Marketing");
    for team_name in ["Product", "Marketing"] {
        client
            .team_system_role_update(&TeamSystemRoleUpdateParams {
                team: team_name.to_owned(),
                role: SystemRoleKind::Coordinator,
                character: None,
                kind: Some("mkt-worker-cli".to_owned()),
                model: Some("fast-model".to_owned()),
                effort: Some("low".to_owned()),
                enabled: Some(false),
            })
            .await
            .expect("configure deterministic routing with mkt-worker-cli workers");
    }

    let mut events = client.subscribe_events().await.expect("subscribe events");
    client
        .team_room_post(&room_post(
            "Product",
            "Create Marketing campaign launch checklist",
            Some(true),
        ))
        .await
        .expect("cross-team delegation post");

    let mut seen: Vec<ChangeEvent> = Vec::new();
    let mut returned_to_product = false;
    let deadline = tokio::time::Instant::now() + super::common::REPLY_WAIT;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(ev))) =
            tokio::time::timeout(std::time::Duration::from_millis(200), events.next_as()).await
        {
            seen.push(ev);
        }
        let room_a = client
            .team_room_list(&TeamRoomListParams {
                team: "Product".to_owned(),
                limit: None,
            })
            .await
            .expect("Product room");
        if room_a
            .messages
            .iter()
            .any(|m| m.source_team_name.as_deref() == Some("Marketing"))
        {
            returned_to_product = true;
            // Drain any immediately queued completion events.
            while let Ok(Some(Ok(ev))) =
                tokio::time::timeout(std::time::Duration::from_millis(100), events.next_as()).await
            {
                seen.push(ev);
            }
            break;
        }
    }
    assert!(
        returned_to_product,
        "expected cross-team return message in Product room"
    );

    let has_event = |topic: &str, id: &str| seen.iter().any(|e| e.topic == topic && e.id == id);
    assert!(has_event(TOPIC_TEAM_CHANGED, &team_a.id), "seen={seen:?}");
    assert!(has_event(TOPIC_TEAM_CHANGED, &team_b.id), "seen={seen:?}");
    assert!(
        has_event(TOPIC_TEAM_SWARM_CHANGED, &team_a.id),
        "seen={seen:?}"
    );
    assert!(
        has_event(TOPIC_TEAM_SWARM_CHANGED, &team_b.id),
        "seen={seen:?}"
    );
    assert!(
        has_event(TOPIC_TEAM_ROOM_CHANGED, &team_a.id),
        "seen={seen:?}"
    );
    assert!(
        has_event(TOPIC_TEAM_ROOM_CHANGED, &team_b.id),
        "seen={seen:?}"
    );
    assert!(
        seen.iter().any(|e| e.topic == TOPIC_TASK_CHANGED),
        "expected TOPIC_TASK_CHANGED for Marketing task: {seen:?}"
    );

    let room_a = client
        .team_room_list(&TeamRoomListParams {
            team: "Product".to_owned(),
            limit: None,
        })
        .await
        .expect("final Product room");
    let ack = room_a
        .messages
        .iter()
        .find(|m| m.text.contains("Delegating to team Marketing"))
        .expect("delegation ack");
    assert_eq!(ack.channel, RoomChannel::Conference);
    let ret = room_a
        .messages
        .iter()
        .find(|m| m.source_team_name.as_deref() == Some("Marketing"))
        .expect("return message");
    assert_eq!(ret.channel, RoomChannel::Conference);
    assert!(!ret.truncated);

    let room_b = client
        .team_room_list(&TeamRoomListParams {
            team: "Marketing".to_owned(),
            limit: None,
        })
        .await
        .expect("final Marketing room");
    let started = room_b
        .messages
        .iter()
        .find(|m| m.text.contains("Swarm mission started"))
        .expect("mission started line");
    assert_eq!(started.channel, RoomChannel::SwarmBoard);
    let closed = room_b
        .messages
        .iter()
        .find(|m| {
            m.text.starts_with("Swarm mission completed:")
                || m.text.starts_with("Swarm mission failed:")
        })
        .unwrap_or_else(|| panic!("mission closure summary; room_b={:?}", room_b.messages));
    assert_eq!(closed.channel, RoomChannel::Conference);
    for msg in room_b
        .messages
        .iter()
        .filter(|m| m.text.contains("[blocked]") || m.text.contains("Reassigning"))
    {
        assert_eq!(msg.channel, RoomChannel::SwarmBoard);
    }

    stop(running).await;
}
