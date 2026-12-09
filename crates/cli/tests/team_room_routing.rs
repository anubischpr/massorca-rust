//! `massorca team room post --route` end to end (AUTO-13): one routing query, run with the agent Settings names as
//! default, sends a line that names no bot to a bot, another team or a conversation, and an unclear answer gets a choice
//! card. The fake agent's answer is its whole prompt, so the request's own last `route=` decides here.

mod harness;

use harness::{Sandbox, eventually};
use serde_json::{Value, json};

/// Declares kind `fake`, which runs the fake agent with an argv prompt and reports its activity and result.
fn declare_fake(sandbox: &Sandbox) {
    sandbox.prepare_profile("default");
    let kind = json!({
        "id": "fake",
        "name": "Fake agent",
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
        // The routing query runs only in a read-only mode; the fake agent reads `--mode`.
        "permission_modes": [
            { "id": "default", "label": "Default", "args": ["--mode", "default"] },
            { "id": "plan", "label": "Plan", "args": ["--mode", "plan"] }
        ],
        "default_permission_mode": "default",
        "status": {
            "mechanism": "env-command",
            "events": {
                "start": "idle", "prompt": "working", "ask": "waiting",
                "stop": "done", "fail": "done:failure"
            },
            "result_field": "result"
        }
    });
    let dir = sandbox.profile_dir("default").join("agents").join("kinds");
    std::fs::create_dir_all(&dir).expect("create the kinds directory");
    std::fs::write(dir.join("fake.json"), kind.to_string()).expect("write a kind file");
}

/// Team alpha (fake bots mara and bruno, no lead) and team beta (its fake bot iris), with `fake` as the default agent.
fn sandbox() -> Sandbox {
    let sandbox = Sandbox::new();
    declare_fake(&sandbox);
    let root = sandbox.home().join("ws");
    let root_text = root.to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &[
            "config",
            "set",
            "workspaces.default_root",
            root_text.as_str(),
        ],
    );
    sandbox.json_ok("default", &["config", "set", "agents.default_kind", "fake"]);
    for (team, bots) in [("alpha", &["mara", "bruno"][..]), ("beta", &["iris"][..])] {
        sandbox.json_ok("default", &["team", "create", team]);
        for bot in bots {
            sandbox.json_ok(
                "default",
                &[
                    "team",
                    "bot",
                    "add",
                    team,
                    bot,
                    "--agent",
                    "fake",
                    "--job",
                    "Writes the parser",
                ],
            );
        }
    }
    sandbox
}

fn room(sandbox: &Sandbox, team: &str) -> Vec<Value> {
    sandbox.json_ok("default", &["team", "room", "list", team])["messages"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// Posts `text` with `--route` and `--no-start`, and returns the person's line id.
fn routed(sandbox: &Sandbox, text: &str) -> String {
    let posted = sandbox.json_ok(
        "default",
        &[
            "team",
            "room",
            "post",
            "alpha",
            text,
            "--route",
            "--no-start",
        ],
    );
    let lines = posted["messages"].as_array().expect("lines");
    assert_eq!(lines[0]["author"], "person", "{posted}");
    lines[0]["id"].as_str().expect("id").to_owned()
}

/// The room's lines after the person's line `id`, once there are some.
fn after(sandbox: &Sandbox, id: &str) -> Vec<Value> {
    eventually("the routed line to be placed", || {
        let lines = room(sandbox, "alpha");
        let at = lines.iter().position(|line| line["id"] == id)?;
        let rest: Vec<Value> = lines[at + 1..].to_vec();
        (!rest.is_empty()).then_some(rest)
    })
}

#[test]
fn direct_bot_mention_and_team_mention_route_without_coordinator() {
    let sandbox = sandbox();
    let posted = sandbox.json_ok(
        "default",
        &[
            "team",
            "room",
            "post",
            "alpha",
            "@bruno Tidy the parser please",
            "--no-start",
        ],
    );
    let placed = &posted["messages"][1];
    assert_eq!(
        placed["bot_name"],
        "bruno",
        "{posted}\n{}",
        sandbox.service_log_tail("default")
    );
    assert_eq!(
        placed["text"],
        "Added to the Board, not started: Tidy the parser please"
    );
    assert_eq!(placed["task"]["column"], "open", "{posted}");

    let to_beta = sandbox.json_ok(
        "default",
        &[
            "team",
            "room",
            "post",
            "alpha",
            "@team:beta Redraw the diagram",
            "--no-start",
        ],
    );
    assert_eq!(
        to_beta["messages"][1]["text"],
        "Sent to team beta, in its Todo: @team:beta Redraw the diagram"
    );
    let beta = sandbox.json_ok("default", &["task", "list", "--team", "beta"]);
    assert_eq!(beta["tasks"].as_array().map(Vec::len), Some(1), "{beta}");
}

#[test]
fn coordinator_answers_conversation_directly_without_creating_board_tasks() {
    let sandbox = sandbox();
    let id = routed(&sandbox, "Hello, what is the status?");
    let placed = after(&sandbox, &id);
    assert_eq!(placed[0]["bot_name"], "Coordinator", "{placed:?}");
    let board = sandbox.json_ok("default", &["task", "list", "--team", "alpha"]);
    assert_eq!(board["tasks"].as_array().map(Vec::len), Some(0), "{board}");
    let swarm = sandbox.json_ok("default", &["team", "swarm", "show", "alpha"]);
    assert_eq!(swarm["monitor_state"], "sleeping", "{swarm}");
    assert_eq!(
        swarm
            .get("missions")
            .and_then(Value::as_array)
            .map_or(0, Vec::len),
        0,
        "{swarm}"
    );
}

#[test]
fn coordinator_launches_work_request_without_choice_cards() {
    let sandbox = sandbox();
    let id = routed(&sandbox, "Implement auth endpoint and write unit tests");
    let placed = after(&sandbox, &id);
    assert_eq!(placed[0]["bot_name"], "Coordinator", "{placed:?}");
    assert!(placed[0].get("card").is_none(), "{placed:?}");
    assert!(
        placed[0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("Swarm mission started")),
        "{placed:?}"
    );
    let board = sandbox.json_ok("default", &["task", "list", "--team", "alpha"]);
    assert_eq!(board["tasks"].as_array().map(Vec::len), Some(2), "{board}");
}

#[test]
fn a_coordinator_agent_without_a_read_only_mode_falls_back_deterministically_with_no_card() {
    let sandbox = sandbox();
    let bare = json!({
        "id": "bare",
        "name": "Bare agent",
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" }
    });
    let dir = sandbox.profile_dir("default").join("agents").join("kinds");
    std::fs::write(dir.join("bare.json"), bare.to_string()).expect("write a kind file");
    sandbox.json_ok(
        "default",
        &[
            "team",
            "swarm",
            "role-update",
            "alpha",
            "coordinator",
            "--agent",
            "bare",
        ],
    );
    let posted = sandbox.json_ok(
        "default",
        &["team", "room", "post", "alpha", "What is the status?"],
    );
    let lines = posted["messages"].as_array().expect("lines");
    assert_eq!(lines.len(), 2, "{posted}");
    assert_eq!(lines[1]["bot_name"], "Coordinator", "{posted}");
    assert!(lines[1].get("card").is_none(), "{posted}");
    let board = sandbox.json_ok("default", &["task", "list", "--team", "alpha"]);
    assert_eq!(board["tasks"].as_array().map(Vec::len), Some(0), "{board}");
}
