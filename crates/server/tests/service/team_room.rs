//! The Conference room over the wire: a person's line that names a day and a time becomes a one-time routine of its
//! bot, with the bot's answer about it (decision 0121), and a line with start off waits in Todo. None of these lines
//! starts an agent; a refused routine, which becomes a task, is covered by the CLI tests with the fake agent. A line
//! no bot can be picked for gets a choice card, answered once. A reply to a person's line stays a task that keeps the
//! quoted line (decision 0122); a conversation, which starts a bot's reply run, is covered by the CLI tests.

use massorca_protocol::codes;
use massorca_protocol::methods::events::{TOPIC_TEAM_CHANGED, TOPIC_TEAM_ROOM_CHANGED};
use massorca_protocol::methods::tasks::{Column, Task, TaskListParams};
use massorca_protocol::methods::team_room::{
    RoomAuthor, RoomChannel, RoomTyping, TeamRoomAnswerParams, TeamRoomListParams,
    TeamRoomPostParams,
};
use massorca_protocol::methods::teams::{
    BotAddParams, RoutineCadence, SystemRoleKind, TeamCreateParams, TeamRef,
    TeamSystemRoleUpdateParams,
};

use super::common::{connect, remote_code, start, stop, temp_home};

fn post(text: &str, bot: Option<&str>) -> TeamRoomPostParams {
    TeamRoomPostParams {
        team: "alpha".to_owned(),
        text: text.to_owned(),
        bot: bot.map(str::to_owned),
        to: None,
        session: None,
        agent_token: None,
        start: None,
        reply_to: None,
        ask: None,
        route: None,
    }
}

async fn team_with_bots(client: &massorca_client::Client) {
    team_with(client, "alpha", &[("Mara", false), ("Bruno", true)]).await;
}

async fn team_with(client: &massorca_client::Client, team: &str, bots: &[(&str, bool)]) {
    client
        .team_create(&TeamCreateParams {
            name: team.to_owned(),
            purpose: None,
            character: None,
            access: None,
            workspaces: None,
        })
        .await
        .expect("team.create");
    for &(name, lead) in bots {
        client
            .team_bot_add(&BotAddParams {
                team: team.to_owned(),
                name: name.to_owned(),
                job: "Keeps the docs".to_owned(),
                kind: "claude".to_owned(),
                model: None,
                effort: None,
                lead,
                skills: Vec::new(),
                character: None,
            })
            .await
            .expect("team.bot_add");
    }
}

#[tokio::test]
async fn a_line_with_a_day_and_a_time_becomes_a_one_time_routine_of_its_bot() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    team_with_bots(&client).await;
    let mut events = client.subscribe_events().await.expect("events");

    let posted = client
        .team_room_post(&post(
            "@Mara back up the docs on 2099-01-02 at 9:30pm",
            None,
        ))
        .await
        .expect("team.room_post");
    let [person, answer] = posted.messages.as_slice() else {
        panic!("a line and its answer: {posted:?}");
    };
    assert_eq!(person.author, RoomAuthor::Person);
    assert_eq!(answer.bot_name.as_deref(), Some("Mara"));
    assert!(answer.task.is_none(), "no task is made");
    let routine = answer
        .routine
        .as_ref()
        .expect("the answer carries its routine");
    assert_eq!(routine.cadence, RoutineCadence::Once);
    assert_eq!(routine.run_date.as_deref(), Some("2099-01-02"));
    assert_eq!(routine.time, "21:30");
    assert_eq!(
        routine.prompt,
        "@Mara back up the docs on 2099-01-02 at 9:30pm"
    );
    assert_eq!(
        answer.text,
        format!(
            "Routine created: {}. It runs once on 2099-01-02 at 21:30.",
            routine.name
        )
    );

    let listed = client
        .team_routine_list(&TeamRef {
            team: "alpha".to_owned(),
        })
        .await
        .expect("team.routine_list");
    assert_eq!(listed.routines, vec![routine.clone()]);
    let room = client
        .team_room_list(&TeamRoomListParams {
            team: "alpha".to_owned(),
            limit: None,
        })
        .await
        .expect("team.room_list");
    assert_eq!(room.messages, posted.messages);

    let mut topics = Vec::new();
    while topics.len() < 2 {
        let event = tokio::time::timeout(
            super::common::REPLY_WAIT,
            events.next_as::<massorca_protocol::methods::events::ChangeEvent>(),
        )
        .await
        .expect("an event arrives")
        .expect("stream open")
        .expect("event decodes");
        topics.push(event.topic);
    }
    assert!(topics.iter().any(|topic| topic == TOPIC_TEAM_CHANGED));
    stop(running).await;
}

#[tokio::test]
async fn a_bot_line_is_never_scheduled() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    team_with_bots(&client).await;

    let as_bot = client
        .team_room_post(&post(
            "I will back up the docs tomorrow at 09:00",
            Some("Mara"),
        ))
        .await
        .expect("a person posts as a bot");
    assert_eq!(as_bot.messages.len(), 1, "a bot's line is only stored");
    assert!(as_bot.messages[0].routine.is_none());
    let routines = client
        .team_routine_list(&TeamRef {
            team: "alpha".to_owned(),
        })
        .await
        .expect("team.routine_list");
    assert!(routines.routines.is_empty());
    stop(running).await;
}

#[tokio::test]
async fn a_line_with_start_off_waits_in_todo_with_its_mention_left_out_of_the_title() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    team_with_bots(&client).await;

    let mut params = post("@Mara, parse the headers\nthen stop.", None);
    params.start = Some(false);
    let posted = client
        .team_room_post(&params)
        .await
        .expect("team.room_post");
    let [person, answer] = posted.messages.as_slice() else {
        panic!("a line and its answer: {posted:?}");
    };
    assert_eq!(person.text, "@Mara, parse the headers\nthen stop.");
    assert_eq!(answer.bot_name.as_deref(), Some("Mara"));
    assert_eq!(
        answer.text,
        "Added to the Board, not started: parse the headers"
    );
    let task = answer.task.as_ref().expect("the answer carries its task");
    assert_eq!(task.title, "parse the headers");
    assert_eq!(task.body, "@Mara, parse the headers\nthen stop.");
    assert_eq!(task.column, Column::Open, "it waits in Todo");
    assert_eq!(task.session_id, None, "no agent started");
    stop(running).await;
}

fn held(text: &str) -> TeamRoomPostParams {
    let mut params = post(text, None);
    params.start = Some(false);
    params
}

fn answer(message: &str, choice: &str) -> TeamRoomAnswerParams {
    TeamRoomAnswerParams {
        team: "alpha".to_owned(),
        message: message.to_owned(),
        choice: choice.to_owned(),
    }
}

async fn tasks_of(client: &massorca_client::Client, team: &str) -> Vec<Task> {
    client
        .task_list(&TaskListParams {
            team: Some(team.to_owned()),
            project: None,
            bot: None,
            column: None,
        })
        .await
        .expect("task.list")
        .tasks
}

#[tokio::test]
async fn an_unmentioned_work_request_routes_to_coordinator_with_no_card_and_non_card_answers_fail()
{
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    team_with(&client, "alpha", &[("Mara", false), ("Bruno", false)]).await;
    team_with(&client, "beta", &[]).await;

    let posted = client
        .team_room_post(&held("Add magic link sign-in"))
        .await
        .expect("team.room_post");
    let [person, answer_line] = posted.messages.as_slice() else {
        panic!("a line and Coordinator's answer: {posted:?}");
    };
    assert_eq!(person.author, RoomAuthor::Person);
    assert_eq!(
        (answer_line.author, answer_line.bot_name.as_deref()),
        (RoomAuthor::Bot, Some("Coordinator"))
    );
    assert!(
        answer_line.card.is_none(),
        "Swarm mode launches via Coordinator without a choice card"
    );

    let tasks = tasks_of(&client, "alpha").await;
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].column, Column::Open);
    assert_eq!(tasks[0].body, "Add magic link sign-in");

    let not_a_card = client
        .team_room_answer(&answer(&person.id, "todo"))
        .await
        .expect_err("a person's line is no card");
    assert_eq!(remote_code(&not_a_card), codes::TEAM_ROOM_CARD_NOT_FOUND);

    let room = client
        .team_room_list(&TeamRoomListParams {
            team: "alpha".to_owned(),
            limit: None,
        })
        .await
        .expect("team.room_list");
    assert_eq!(room.messages.len(), 2);
    stop(running).await;
}

#[tokio::test]
async fn explicit_bot_selector_and_team_mention_route_held_tasks_directly() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    team_with(&client, "alpha", &[("Mara", false), ("Bruno", false)]).await;
    team_with(&client, "beta", &[("Iris", true), ("Nora", false)]).await;

    let mut to_bruno = held("Parse the headers");
    to_bruno.to = Some("Bruno".to_owned());
    let first = client
        .team_room_post(&to_bruno)
        .await
        .expect("team.room_post");
    let [_, line] = first.messages.as_slice() else {
        panic!("the bot's answer: {first:?}");
    };
    assert_eq!(line.bot_name.as_deref(), Some("Bruno"));
    assert_eq!(
        line.text,
        "Added to the Board, not started: Parse the headers"
    );
    let task = line.task.as_ref().expect("its task");
    assert_eq!(
        (task.column, task.session_id.as_deref()),
        (Column::Open, None)
    );

    let second = client
        .team_room_post(&held("@team:beta Review the copy"))
        .await
        .expect("team.room_post");
    assert!(
        second.messages[1].text.contains("Sent to team beta"),
        "{second:?}"
    );
    let sent = tasks_of(&client, "beta").await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].title, "@team:beta Review the copy");
    assert_eq!(sent[0].column, Column::Open);
    assert_eq!(sent[0].session_id, None, "it waits for that team");
    assert_eq!(tasks_of(&client, "alpha").await.len(), 1);
    stop(running).await;
}

#[tokio::test]
async fn unmentioned_lines_route_to_coordinator_while_bot_mentions_take_fast_path() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    team_with_bots(&client).await;
    team_with(&client, "solo", &[("Iris", false)]).await;

    let to_coordinator = client
        .team_room_post(&held("Check the logs"))
        .await
        .expect("team.room_post");
    assert_eq!(
        to_coordinator.messages[1].bot_name.as_deref(),
        Some("Coordinator")
    );
    assert!(
        to_coordinator
            .messages
            .iter()
            .all(|line| line.card.is_none())
    );
    let mentioned = client
        .team_room_post(&held("@Mara check the docs"))
        .await
        .expect("team.room_post");
    assert_eq!(mentioned.messages[1].bot_name.as_deref(), Some("Mara"));
    let mut solo = held("Check the build");
    solo.team = "solo".to_owned();
    let only = client.team_room_post(&solo).await.expect("team.room_post");
    assert_eq!(only.messages[1].bot_name.as_deref(), Some("Coordinator"));
    assert!(only.messages[1].card.is_none());
    stop(running).await;
}

#[tokio::test]
async fn a_reply_to_a_persons_line_stays_a_task_and_keeps_the_quoted_line() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    team_with_bots(&client).await;

    let first = client
        .team_room_post(&held("The login page is slow"))
        .await
        .expect("team.room_post");
    let quoted = first.messages[0].id.clone();
    let mut reply = held("@Mara profile it");
    reply.reply_to = Some(quoted.clone());
    let posted = client.team_room_post(&reply).await.expect("team.room_post");
    let [person, answer] = posted.messages.as_slice() else {
        panic!("a line and its answer: {posted:?}");
    };
    assert_eq!(person.reply_to.as_deref(), Some(quoted.as_str()));
    let quote = person.quoted.as_ref().expect("the line shows its quote");
    assert_eq!(
        (quote.author, quote.text.as_str()),
        (RoomAuthor::Person, "The login page is slow")
    );
    assert_eq!(answer.bot_name.as_deref(), Some("Mara"));
    let task = answer.task.as_ref().expect("a reply to a person is a task");
    assert_eq!(task.title, "profile it");
    assert_eq!(
        task.body,
        "@Mara profile it

In reply to Person: The login page is slow"
    );

    let unknown = client
        .team_room_post(&{
            let mut params = held("And this?");
            params.reply_to = Some("no-line".to_owned());
            params
        })
        .await
        .expect_err("a reply to no line of the room");
    assert_eq!(remote_code(&unknown), codes::TEAM_ROOM_LINE_NOT_FOUND);
    let room = client
        .team_room_list(&TeamRoomListParams {
            team: "alpha".to_owned(),
            limit: None,
        })
        .await
        .expect("team.room_list");
    assert_eq!(room.messages.len(), 4, "the refused line is not stored");
    assert!(room.typing.is_empty(), "no bot works on a held task");
    stop(running).await;
}

#[tokio::test]
async fn explicit_coordinator_and_monitor_targets_route_without_cards_and_emit_room_changed() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    team_with(&client, "alpha", &[("Mara", false), ("Bruno", false)]).await;
    let mut events = client.subscribe_events().await.expect("events");

    let mut to_coord = held("Add audit logging");
    to_coord.to = Some("Coordinator".to_owned());
    let coord_post = client
        .team_room_post(&to_coord)
        .await
        .expect("Coordinator target");
    assert_eq!(
        coord_post.messages[1].bot_name.as_deref(),
        Some("Coordinator")
    );
    assert!(coord_post.messages.iter().all(|m| m.card.is_none()));

    let mut to_monitor = held("Status?");
    to_monitor.to = Some("Monitor".to_owned());
    let monitor_post = client
        .team_room_post(&to_monitor)
        .await
        .expect("Monitor target");
    assert_eq!(
        monitor_post.messages[1].bot_name.as_deref(),
        Some("Coordinator")
    );
    assert!(monitor_post.messages.iter().all(|m| m.card.is_none()));

    let mut saw_room_changed = false;
    while let Ok(Some(Ok(ev))) = tokio::time::timeout(
        std::time::Duration::from_millis(200),
        events.next_as::<massorca_protocol::methods::events::ChangeEvent>(),
    )
    .await
    {
        if ev.topic == TOPIC_TEAM_ROOM_CHANGED {
            saw_room_changed = true;
            break;
        }
    }
    assert!(saw_room_changed, "expected team.room_changed event");
    stop(running).await;
}

#[tokio::test]
async fn live_coordinator_turn_reports_typing_and_emits_room_changed_on_start_and_end() {
    let home = temp_home();
    let gate_dir = tempfile::tempdir().expect("gate tempdir");
    let gate_file = gate_dir.path().join("release.txt");

    // Register a custom read-only fake agent kind that holds until `gate_file` appears.
    let profile_dir = massorca_profile::Profile::resolve_with(
        Some(home.path().to_path_buf()),
        Some("default".to_owned()),
        |_| None,
    )
    .expect("profile")
    .dir()
    .to_path_buf();
    let kinds_dir = profile_dir.join("agents").join("kinds");
    std::fs::create_dir_all(&kinds_dir).expect("kinds dir");
    let (program, args) = if cfg!(windows) {
        let script = profile_dir.join("coord.cmd");
        let gate_str = gate_file.to_string_lossy().replace('/', "\\");
        std::fs::write(
            &script,
            format!(
                "@echo off\r\n:wait\r\nif exist \"{gate_str}\" goto done\r\nping -n 1 127.0.0.1 >nul\r\ngoto wait\r\n:done\r\necho SWARM_DECISION:{{\"intent\":\"conversation\",\"reply\":\"All clear from live Coordinator.\"}}\r\n"
            ),
        )
        .expect("coord.cmd");
        (
            serde_json::json!(["cmd"]),
            serde_json::json!(["/C", script.to_string_lossy()]),
        )
    } else {
        let script = profile_dir.join("coord.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nwhile [ ! -f \"{}\" ]; do sleep 0.05; done\necho 'SWARM_DECISION:{{\"intent\":\"conversation\",\"reply\":\"All clear from live Coordinator.\"}}'\n",
                gate_file.to_string_lossy()
            ),
        )
        .expect("coord.sh");
        (
            serde_json::json!(["sh"]),
            serde_json::json!([script.to_string_lossy()]),
        )
    };
    let kind = serde_json::json!({
        "id": "coord-fake",
        "name": "Coord Fake",
        "program": program,
        "args": args,
        "prompt": { "mode": "argv" },
        "permission_modes": [
            { "id": "plan", "label": "Plan", "args": [] }
        ],
        "default_permission_mode": "plan"
    });
    std::fs::write(kinds_dir.join("coord-fake.json"), kind.to_string()).expect("kind json");

    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let kinds = client.agent_kinds().await.expect("agent.kinds");
    let coord_kind = kinds
        .kinds
        .iter()
        .find(|k| k.id == "coord-fake")
        .expect("coord-fake registered");
    assert!(coord_kind.installed, "coord-fake installed: {coord_kind:?}");
    let team = client
        .team_create(&TeamCreateParams {
            name: "live-coord".to_owned(),
            purpose: None,
            character: None,
            access: None,
            workspaces: None,
        })
        .await
        .expect("team.create");
    client
        .team_system_role_update(&TeamSystemRoleUpdateParams {
            team: "live-coord".to_owned(),
            role: SystemRoleKind::Coordinator,
            character: None,
            kind: Some("coord-fake".to_owned()),
            model: None,
            effort: None,
            enabled: Some(true),
        })
        .await
        .expect("set coordinator kind");

    let mut events = client.subscribe_events().await.expect("events");
    let posted = client
        .team_room_post(&TeamRoomPostParams {
            team: "live-coord".to_owned(),
            text: "How are things going?".to_owned(),
            bot: None,
            to: None,
            session: None,
            agent_token: None,
            start: Some(true),
            reply_to: None,
            ask: None,
            route: None,
        })
        .await
        .expect("non-blocking coordinator post");
    assert_eq!(posted.messages.len(), 1, "person line stored immediately");

    // Start event must arrive with Coordinator in `typing`.
    let mut saw_start_event = false;
    while let Ok(Some(Ok(ev))) = tokio::time::timeout(
        super::common::REPLY_WAIT,
        events.next_as::<massorca_protocol::methods::events::ChangeEvent>(),
    )
    .await
    {
        if ev.topic == TOPIC_TEAM_ROOM_CHANGED && ev.id == team.id {
            saw_start_event = true;
            break;
        }
    }
    assert!(saw_start_event, "expected team.room_changed on turn start");

    let while_running = client
        .team_room_list(&TeamRoomListParams {
            team: "live-coord".to_owned(),
            limit: None,
        })
        .await
        .expect("room_list while running");
    assert_eq!(
        while_running.typing,
        vec![RoomTyping {
            bot_id: format!("{}:coordinator", team.id),
            bot_name: "Coordinator".to_owned(),
        }]
    );

    // Release the fake coordinator agent and confirm completion event + typing cleared.
    std::fs::write(&gate_file, "go").expect("release gate");
    let mut saw_end_event = false;
    let deadline = tokio::time::Instant::now() + super::common::REPLY_WAIT;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(ev))) = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            events.next_as::<massorca_protocol::methods::events::ChangeEvent>(),
        )
        .await
            && ev.topic == TOPIC_TEAM_ROOM_CHANGED
            && ev.id == team.id
        {
            let room = client
                .team_room_list(&TeamRoomListParams {
                    team: "live-coord".to_owned(),
                    limit: None,
                })
                .await
                .expect("room_list after settle");
            if room.messages.len() >= 2 {
                assert!(room.typing.is_empty(), "Coordinator cleared after settle");
                assert_eq!(room.messages[1].bot_name.as_deref(), Some("Coordinator"));
                assert!(!room.messages[1].text.is_empty());
                saw_end_event = true;
                break;
            }
        }
    }
    assert!(
        saw_end_event,
        "expected team.room_changed and reply on turn end"
    );

    stop(running).await;
}

#[tokio::test]
async fn live_coordinator_delegates_spanish_ask_conversation_to_model_and_clears_typing() {
    let home = temp_home();
    let gate_dir = tempfile::tempdir().expect("gate tempdir");
    let gate_file = gate_dir.path().join("release_es.txt");

    let profile_dir = massorca_profile::Profile::resolve_with(
        Some(home.path().to_path_buf()),
        Some("default".to_owned()),
        |_| None,
    )
    .expect("profile")
    .dir()
    .to_path_buf();
    let kinds_dir = profile_dir.join("agents").join("kinds");
    std::fs::create_dir_all(&kinds_dir).expect("kinds dir");
    let (program, args) = if cfg!(windows) {
        let script = profile_dir.join("coord_es.cmd");
        let gate_str = gate_file.to_string_lossy().replace('/', "\\");
        std::fs::write(
            &script,
            format!(
                "@echo off\r\n:wait\r\nif exist \"{gate_str}\" goto done\r\nping -n 1 127.0.0.1 >nul\r\ngoto wait\r\n:done\r\necho SWARM_DECISION:{{\"intent\":\"conversation\",\"reply\":\"Hola, todo listo en espanol.\"}}\r\n"
            ),
        )
        .expect("coord_es.cmd");
        (
            serde_json::json!(["cmd"]),
            serde_json::json!(["/C", script.to_string_lossy()]),
        )
    } else {
        let script = profile_dir.join("coord_es.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nwhile [ ! -f \"{}\" ]; do sleep 0.05; done\necho 'SWARM_DECISION:{{\"intent\":\"conversation\",\"reply\":\"Hola, todo listo en espanol.\"}}'\n",
                gate_file.to_string_lossy()
            ),
        )
        .expect("coord_es.sh");
        (
            serde_json::json!(["sh"]),
            serde_json::json!([script.to_string_lossy()]),
        )
    };
    let kind = serde_json::json!({
        "id": "coord-es-fake",
        "name": "Coord ES Fake",
        "program": program,
        "args": args,
        "prompt": { "mode": "argv" },
        "permission_modes": [
            { "id": "plan", "label": "Plan", "args": [] }
        ],
        "default_permission_mode": "plan"
    });
    std::fs::write(kinds_dir.join("coord-es-fake.json"), kind.to_string()).expect("kind json");

    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let kinds = client.agent_kinds().await.expect("agent.kinds");
    assert!(
        kinds
            .kinds
            .iter()
            .any(|k| k.id == "coord-es-fake" && k.installed)
    );
    let team = client
        .team_create(&TeamCreateParams {
            name: "es-live-coord".to_owned(),
            purpose: None,
            character: None,
            access: None,
            workspaces: None,
        })
        .await
        .expect("team.create");
    client
        .team_system_role_update(&TeamSystemRoleUpdateParams {
            team: "es-live-coord".to_owned(),
            role: SystemRoleKind::Coordinator,
            character: None,
            kind: Some("coord-es-fake".to_owned()),
            model: None,
            effort: None,
            enabled: Some(true),
        })
        .await
        .expect("set coordinator kind");

    let mut events = client.subscribe_events().await.expect("events");
    let posted = client
        .team_room_post(&TeamRoomPostParams {
            team: "es-live-coord".to_owned(),
            text: "@Coordinator hola, ¿cómo estás?".to_owned(),
            bot: None,
            to: None,
            session: None,
            agent_token: None,
            start: Some(true),
            reply_to: None,
            ask: Some(true),
            route: None,
        })
        .await
        .expect("non-blocking spanish ask post");
    assert_eq!(posted.messages.len(), 1);

    // Forced conversation (`ask: true`) still delegates to the Coordinator model (`typing` includes Coordinator).
    let mut saw_start_typing = false;
    while let Ok(Some(Ok(ev))) = tokio::time::timeout(
        super::common::REPLY_WAIT,
        events.next_as::<massorca_protocol::methods::events::ChangeEvent>(),
    )
    .await
    {
        if ev.topic == TOPIC_TEAM_ROOM_CHANGED && ev.id == team.id {
            saw_start_typing = true;
            break;
        }
    }
    assert!(saw_start_typing, "expected team.room_changed on turn start");

    let while_running = client
        .team_room_list(&TeamRoomListParams {
            team: "es-live-coord".to_owned(),
            limit: None,
        })
        .await
        .expect("room_list while running");
    assert_eq!(
        while_running.typing,
        vec![RoomTyping {
            bot_id: format!("{}:coordinator", team.id),
            bot_name: "Coordinator".to_owned(),
        }]
    );

    std::fs::write(&gate_file, "go").expect("release gate");
    let mut got_spanish_reply = false;
    let deadline = tokio::time::Instant::now() + super::common::REPLY_WAIT;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(ev))) = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            events.next_as::<massorca_protocol::methods::events::ChangeEvent>(),
        )
        .await
            && ev.topic == TOPIC_TEAM_ROOM_CHANGED
            && ev.id == team.id
        {
            let room = client
                .team_room_list(&TeamRoomListParams {
                    team: "es-live-coord".to_owned(),
                    limit: None,
                })
                .await
                .expect("room_list");
            if room.messages.len() >= 2 {
                assert!(room.typing.is_empty(), "typing cleared: {:?}", room.typing);
                assert_eq!(room.messages[1].bot_name.as_deref(), Some("Coordinator"));
                assert!(
                    !room.messages[1].text.contains("Coordinator here for team")
                        && (room.messages[1].text.contains("equipo")
                            || room.messages[1].text.contains("espanol")),
                    "expected Spanish reply, got: {}",
                    room.messages[1].text
                );
                got_spanish_reply = true;
                break;
            }
        }
    }
    assert!(
        got_spanish_reply,
        "expected Spanish reply for forced ask conversation"
    );

    stop(running).await;
}

#[tokio::test]
async fn direct_project_mention_bot_fast_exit_captures_stderr_and_cwd() {
    use massorca_protocol::methods::agents::{self, AgentArchive, AgentSessionRef};
    use massorca_protocol::methods::projects::{ProjectAddParams, ProjectKind};
    use massorca_protocol::methods::teams::{TeamAccess, TeamProjectAddParams};

    let home = temp_home();
    let repo_dir = home.path().join("duwest-direct");
    std::fs::create_dir_all(&repo_dir).expect("repo dir");

    let profile_dir = massorca_profile::Profile::resolve_with(
        Some(home.path().to_path_buf()),
        Some("default".to_owned()),
        |_| None,
    )
    .expect("profile")
    .dir()
    .to_path_buf();
    let kinds_dir = profile_dir.join("agents").join("kinds");
    std::fs::create_dir_all(&kinds_dir).expect("kinds dir");
    let (program, args) = if cfg!(windows) {
        let script = profile_dir.join("javier_fast_fail.cmd");
        std::fs::write(
            &script,
            "@echo off\r\ncd\r\necho javier-stderr-diag 1>&2\r\nexit /b 1\r\n",
        )
        .expect("script");
        (
            serde_json::json!(["cmd"]),
            serde_json::json!(["/C", script.to_string_lossy()]),
        )
    } else {
        let script = profile_dir.join("javier_fast_fail.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\npwd\necho javier-stderr-diag >&2\nexit 1\n",
        )
        .expect("script");
        (
            serde_json::json!(["sh"]),
            serde_json::json!([script.to_string_lossy()]),
        )
    };
    let kind = serde_json::json!({
        "id": "javier-fast-fail",
        "name": "Javier Fast Fail",
        "program": program,
        "args": args,
        "prompt": { "mode": "argv" },
        "permission_modes": [
            { "id": "read-only", "label": "Read-only", "args": [] },
            { "id": "full-access", "label": "Full", "args": ["--full-access"], "bypass": true }
        ],
        "default_permission_mode": "read-only"
    });
    std::fs::write(kinds_dir.join("javier-fast-fail.json"), kind.to_string()).expect("kind json");

    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let kinds = client.agent_kinds().await.expect("agent.kinds");
    let javier_kind = kinds
        .kinds
        .iter()
        .find(|k| k.id == "javier-fast-fail")
        .expect("javier-fast-fail kind");
    assert!(
        javier_kind.problems.is_empty() && javier_kind.installed,
        "javier-fast-fail invalid/uninstalled: {:?}",
        javier_kind
    );

    let project = client
        .project_add(&ProjectAddParams {
            path: repo_dir.to_string_lossy().to_string(),
            name: Some("duwest".to_owned()),
            kind: Some(ProjectKind::Folder),
            workspaces_root: None,
            icon: None,
        })
        .await
        .expect("project.add");

    client
        .team_create(&TeamCreateParams {
            name: "direct-es".to_owned(),
            purpose: None,
            character: None,
            access: Some(TeamAccess::Full),
            workspaces: Some(true),
        })
        .await
        .expect("team.create");
    client
        .team_project_add(&TeamProjectAddParams {
            team: "direct-es".to_owned(),
            name: "duwest".to_owned(),
            goal: None,
            brief: None,
            source_project: Some(project.id),
            code_source: None,
        })
        .await
        .expect("team.project_add");
    client
        .team_bot_add(&BotAddParams {
            team: "direct-es".to_owned(),
            name: "Javier".to_owned(),
            job: "Revisor".to_owned(),
            kind: "javier-fast-fail".to_owned(),
            model: None,
            effort: None,
            lead: false,
            skills: Vec::new(),
            character: None,
        })
        .await
        .expect("bot add");

    let mut events = client.subscribe_events().await.expect("events");
    client
        .team_room_post(&TeamRoomPostParams {
            team: "direct-es".to_owned(),
            text: "@Javier revisa @project:duwest por favor".to_owned(),
            bot: None,
            to: None,
            session: None,
            agent_token: None,
            start: Some(true),
            reply_to: None,
            ask: None,
            route: None,
        })
        .await
        .expect("post to Javier");

    let mut settled_session: Option<String> = None;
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
                    team: Some("direct-es".to_owned()),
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
                        team: "direct-es".to_owned(),
                        limit: None,
                    })
                    .await
                    .expect("room");
                if room
                    .messages
                    .iter()
                    .any(|m| m.text.contains("Bloqueada:") && m.text.contains("javier-stderr-diag"))
                {
                    settled_session = Some(sid);
                    break;
                }
            }
        }
    }

    let session_id = settled_session.expect("expected Spanish fast-exit report from @Javier");
    let archive: AgentArchive = client
        .call(
            agents::ARCHIVE,
            &AgentSessionRef {
                session: session_id,
            },
        )
        .await
        .expect("agent.archive");
    assert!(archive.released);
    let archived_text = archive.text.unwrap_or_default();
    assert!(
        archived_text.contains("javier-stderr-diag") && archived_text.contains("duwest-direct"),
        "expected stderr + duwest cwd in agent_session_archives, got: {archived_text:?}"
    );

    stop(running).await;
}

#[tokio::test]
async fn reply_to_coordinator_and_long_messages_preserves_id_and_bounds_quote() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    team_with_bots(&client).await;

    // 1. Reply to a Coordinator message resolves `RoomQuote.bot_name` to "Coordinator".
    let coord_ask = client
        .team_room_post(&TeamRoomPostParams {
            team: "alpha".to_owned(),
            text: "@Coordinator status?".to_owned(),
            bot: None,
            to: Some("Coordinator".to_owned()),
            session: None,
            agent_token: None,
            start: Some(false),
            reply_to: None,
            ask: Some(true),
            route: None,
        })
        .await
        .expect("coordinator ask");
    let coord_msg_id = coord_ask.messages[1].id.clone();

    let mut reply_to_coord = held("@Coordinator tell me more");
    reply_to_coord.reply_to = Some(coord_msg_id.clone());
    reply_to_coord.ask = Some(true);
    let replied_coord = client
        .team_room_post(&reply_to_coord)
        .await
        .expect("reply to coordinator");
    let coord_quote = replied_coord.messages[0]
        .quoted
        .as_ref()
        .expect("quoted coordinator message");
    assert_eq!(coord_quote.id, coord_msg_id);
    assert_eq!(coord_quote.bot_name.as_deref(), Some("Coordinator"));

    // 2. Reply to a very long person message keeps `reply_to` ID and bounds `RoomQuote.text` <= 200 chars.
    let long_parent = format!("Parent header: {}", "long context word ".repeat(40));
    let long_post = client
        .team_room_post(&held(&long_parent))
        .await
        .expect("long post");
    let long_id = long_post.messages[0].id.clone();

    let mut reply_to_long = held("@Mara handle this");
    reply_to_long.reply_to = Some(long_id.clone());
    let posted = client
        .team_room_post(&reply_to_long)
        .await
        .expect("reply to long post");
    let person_reply = &posted.messages[0];
    assert_eq!(person_reply.reply_to.as_deref(), Some(long_id.as_str()));
    let quote = person_reply.quoted.as_ref().expect("bounded quote");
    assert_eq!(quote.id, long_id);
    assert!(
        quote.text.chars().count() <= 200,
        "RoomQuote.text must stay bounded <= 200 chars: {}",
        quote.text.chars().count()
    );
    assert!(quote.text.ends_with('…'));

    let room = client
        .team_room_list(&TeamRoomListParams {
            team: "alpha".to_owned(),
            limit: None,
        })
        .await
        .expect("team.room_list");
    assert!(
        room.messages
            .iter()
            .any(|m| m.id == person_reply.id && m.reply_to.as_deref() == Some(long_id.as_str()))
    );

    stop(running).await;
}

#[tokio::test]
async fn truncated_coordinator_reply_sets_truncated_flag_with_session_id_and_archive_fallback() {
    use massorca_protocol::methods::agents::{
        self, AgentArchive, AgentHookParams, AgentSessionRef,
    };

    let home = temp_home();
    let profile_dir = massorca_profile::Profile::resolve_with(
        Some(home.path().to_path_buf()),
        Some("default".to_owned()),
        |_| None,
    )
    .expect("profile")
    .dir()
    .to_path_buf();
    let kinds_dir = profile_dir.join("agents").join("kinds");
    std::fs::create_dir_all(&kinds_dir).expect("kinds dir");

    let long_reply = format!(
        "Full coordinator analysis start:\n{}",
        "Detail segment line with useful findings for the team.\n".repeat(30)
    );
    let decision_json = serde_json::json!({
        "intent": "conversation",
        "reply": long_reply,
    })
    .to_string();
    let payload_file = profile_dir.join("long_coord_reply.txt");
    std::fs::write(&payload_file, &long_reply).expect("payload file");
    let token_file = profile_dir.join("coord_hook_token.txt");
    let gate_file = profile_dir.join("coord_hook_gate.txt");
    let (program, args) = if cfg!(windows) {
        let ps_payload = payload_file.to_string_lossy().replace('\'', "''");
        let ps_token = token_file.to_string_lossy().replace('\'', "''");
        let ps_gate = gate_file.to_string_lossy().replace('\'', "''");
        let script = profile_dir.join("long_coord.ps1");
        std::fs::write(
            &script,
            format!(
                "Get-Content -Raw -LiteralPath '{ps_payload}'\r\n\
                 Set-Content -NoNewline -LiteralPath '{ps_token}' ($env:MASSORCA_AGENT_SESSION + '|' + $env:MASSORCA_AGENT_TOKEN)\r\n\
                 while (-not (Test-Path -LiteralPath '{ps_gate}')) {{ Start-Sleep -Milliseconds 25 }}\r\n"
            ),
        )
        .expect("ps1 script");
        (
            serde_json::json!(["powershell"]),
            serde_json::json!(["-NoProfile", "-File", script.to_string_lossy()]),
        )
    } else {
        let script = profile_dir.join("long_coord.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\ncat \"{}\"\nprintf '%s|%s' \"$MASSORCA_AGENT_SESSION\" \"$MASSORCA_AGENT_TOKEN\" > \"{}\"\nwhile [ ! -f \"{}\" ]; do sleep 0.025; done\n",
                payload_file.to_string_lossy(),
                token_file.to_string_lossy(),
                gate_file.to_string_lossy()
            ),
        )
        .expect("script");
        (
            serde_json::json!(["sh"]),
            serde_json::json!([script.to_string_lossy()]),
        )
    };
    let kind = serde_json::json!({
        "id": "coord-long-fake",
        "name": "Coord Long Fake",
        "program": program,
        "args": args,
        "prompt": { "mode": "argv" },
        "status": {
            "mechanism": "env-command",
            "events": { "stop": "done" },
            "result_field": "result"
        },
        "permission_modes": [
            { "id": "plan", "label": "Plan", "args": [] }
        ],
        "default_permission_mode": "plan"
    });
    std::fs::write(kinds_dir.join("coord-long-fake.json"), kind.to_string()).expect("kind json");

    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let kinds = client.agent_kinds().await.expect("agent.kinds");
    let coord_kind = kinds
        .kinds
        .iter()
        .find(|k| k.id == "coord-long-fake")
        .expect("coord-long-fake kind registered");
    assert!(
        coord_kind.installed,
        "coord-long-fake problems: {coord_kind:?}"
    );
    let team = client
        .team_create(&TeamCreateParams {
            name: "coord-long".to_owned(),
            purpose: None,
            character: None,
            access: None,
            workspaces: None,
        })
        .await
        .expect("team.create");
    client
        .team_system_role_update(&TeamSystemRoleUpdateParams {
            team: team.id.clone(),
            role: SystemRoleKind::Coordinator,
            character: None,
            kind: Some("coord-long-fake".to_owned()),
            model: None,
            effort: None,
            enabled: Some(true),
        })
        .await
        .expect("set coordinator kind");

    let mut events = client.subscribe_events().await.expect("events");
    let mut ask = post("Please share the full coordinator analysis?", None);
    ask.team = team.id.clone();
    ask.ask = Some(true);
    ask.start = Some(true);
    client.team_room_post(&ask).await.expect("post ask");

    let deadline = tokio::time::Instant::now() + super::common::REPLY_WAIT;
    let (hook_session, hook_token) = loop {
        if let Ok(raw) = std::fs::read_to_string(&token_file)
            && let Some((sid, tok)) = raw.split_once('|')
            && !sid.is_empty()
            && !tok.is_empty()
        {
            break (sid.to_owned(), tok.to_owned());
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for coord-long-fake session token"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    };

    let _: serde_json::Value = client
        .call(
            agents::HOOK,
            &AgentHookParams {
                session: hook_session,
                token: hook_token,
                event: "stop".to_owned(),
                payload: Some(
                    serde_json::json!({
                        "result": format!("SWARM_DECISION:{decision_json}")
                    })
                    .to_string(),
                ),
            },
        )
        .await
        .expect("agent.hook stop");
    std::fs::write(&gate_file, "go").expect("release gate");

    let mut coord_msg = None;
    while tokio::time::Instant::now() < deadline {
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            events.next_as::<massorca_protocol::methods::events::ChangeEvent>(),
        )
        .await;
        let room = client
            .team_room_list(&TeamRoomListParams {
                team: team.id.clone(),
                limit: None,
            })
            .await
            .expect("room list");
        if let Some(found) = room
            .messages
            .into_iter()
            .find(|m| m.bot_name.as_deref() == Some("Coordinator"))
        {
            coord_msg = Some(found);
            break;
        }
    }

    let coord_msg = coord_msg.expect("expected Coordinator reply");
    assert_eq!(coord_msg.channel, RoomChannel::Conference);
    let sid = coord_msg
        .session_id
        .clone()
        .expect("truncated Coordinator message must carry session_id");

    let archive: AgentArchive = client
        .call(agents::ARCHIVE, &AgentSessionRef { session: sid })
        .await
        .expect("agent.archive");
    assert!(
        coord_msg.truncated,
        "expected truncated=true on >1200-char reply, got coord_msg={coord_msg:?}, archive={archive:?}"
    );
    assert!(coord_msg.text.ends_with('…'), "{}", coord_msg.text);
    assert!(
        archive.released,
        "Coordinator terminal session must be archived"
    );
    assert!(
        archive
            .text
            .as_deref()
            .is_some_and(|t| t.contains("Full coordinator analysis start")),
        "expected full text in agent.archive: {:?}",
        archive.text
    );

    stop(running).await;
}
