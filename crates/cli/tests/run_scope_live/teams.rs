//! Team cases of the run scope (decision 0191): a bot's run delegates inside its own team and is refused into another, may
//! not remove another team's project, and a coordinator's run manages its own team's Board task even when no run ever
//! started it.

use serde_json::Value;

use crate::harness::Sandbox;
use crate::support::*;

fn team_sandbox() -> Sandbox {
    let sandbox = sandbox();
    let root = sandbox.home().join("ws");
    sandbox.json_ok(
        "default",
        &["config", "set", "workspaces.default_root", path_text(&root)],
    );
    for team in ["alpha", "beta"] {
        sandbox.json_ok(
            "default",
            &["team", "create", team, "--purpose", "Ships the parser"],
        );
    }
    add_bot(&sandbox, "alpha", "mara");
    add_bot(&sandbox, "alpha", "bruno");
    add_bot(&sandbox, "beta", "gil");
    sandbox
}

fn add_bot(sandbox: &Sandbox, team: &str, name: &str) {
    sandbox.json_ok(
        "default",
        &[
            "team",
            "bot",
            "add",
            team,
            name,
            "--agent",
            KIND,
            "--job",
            "Writes the parser",
        ],
    );
}

/// Posts `text` to `team`'s room for `bot`, which starts the bot's task; returns the bot's run, as the run reads its own
/// identity, and the task.
fn bot_run(sandbox: &Sandbox, team: &str, bot: &str, text: &str) -> (Run, Value) {
    let posted = sandbox.json_ok(
        "default",
        &["team", "room", "post", team, text, "--to", bot],
    );
    let task = posted["messages"][1]["task"].clone();
    let session = task["session_id"]
        .as_str()
        .expect("the bot's task is linked to a session")
        .to_owned();
    let status = sandbox.json_ok("default", &["agent", "status", &session]);
    let terminal = status["terminal_id"]
        .as_str()
        .expect("the bot's run has a terminal")
        .to_owned();
    let run = read_identity(sandbox, &session, &terminal);
    // The fake agent asks once for a team's task; the owner's answer lets it finish.
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "status",
            &session,
            "--until",
            "waiting",
            "--timeout",
            UNTIL_SECS,
        ],
    );
    sandbox
        .run("default", &["terminal", "send", &terminal, "yes"])
        .success();
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "status",
            &session,
            "--until",
            "done",
            "--timeout",
            UNTIL_SECS,
        ],
    );
    (run, task)
}

#[test]
fn a_bot_run_delegates_within_its_team() {
    let sandbox = team_sandbox();
    let (bruno, task) = bot_run(&sandbox, "alpha", "bruno", "Parse the headers");
    let team = task["team_id"].clone();

    // From inside its run, `team delegate` files the work in the bot's own team, to a named teammate of that team.
    let delegated = run_ok(
        &sandbox,
        &bruno,
        &[
            "team",
            "delegate",
            "--text",
            "Check the footers",
            "--bot",
            "mara",
        ],
    );
    assert_eq!(delegated["task"]["team_id"], team, "{delegated}");
}

/// `team delegate --team beta` from a bot run is refused in the D5 shape: an "ask the owner" way out and `data` (G-j).
#[test]
fn a_bot_run_is_refused_into_another_team() {
    let sandbox = team_sandbox();
    let (bruno, _task) = bot_run(&sandbox, "alpha", "bruno", "Parse the headers");

    // Even with a teammate of that team named, the run may not file a child there, and nothing is filed there.
    let refused = run_refused(
        &sandbox,
        &bruno,
        &[
            "team",
            "delegate",
            "--text",
            "Write the guide",
            "--bot",
            "gil",
            "--team",
            "beta",
        ],
    );
    assert_scope_refusal(&refused, &bruno);
    let beta_board = sandbox.json_ok("default", &["team", "board", "beta"]);
    assert!(
        !beta_board.to_string().contains("Write the guide"),
        "{beta_board}"
    );
}

/// `team project rm` from a bot run on another team's project is refused with `permission.run_scope` through the real
/// service, so the handler passes the run, not the owner (decision 0191, D3); the project is still there.
#[test]
fn a_bot_run_cannot_remove_another_teams_project() {
    let sandbox = team_sandbox();
    sandbox.json_ok(
        "default",
        &[
            "team",
            "project",
            "add",
            "beta",
            "guide",
            "--goal",
            "The user guide",
        ],
    );
    let (bruno, _task) = bot_run(&sandbox, "alpha", "bruno", "Parse the headers");

    let refused = run_refused(
        &sandbox,
        &bruno,
        &["team", "project", "rm", "beta", "guide"],
    );
    assert_scope_refusal(&refused, &bruno);
    let kept = sandbox.json_ok("default", &["team", "project", "show", "beta", "guide"]);
    assert_eq!(kept["name"], "guide", "{kept}");
}

#[test]
fn a_coordinator_run_manages_its_own_teams_board_task_that_never_started() {
    let sandbox = team_sandbox();
    let (mara, _task) = bot_run(&sandbox, "alpha", "mara", "Coordinate the parser");

    // Two Board tasks that no run ever started: one of the coordinator's team, one of another team.
    let own = id_of(&sandbox.json_ok(
        "default",
        &[
            "task",
            "create",
            "alpha",
            "Write the changelog",
            "--bot",
            "bruno",
        ],
    ));
    let other = id_of(&sandbox.json_ok(
        "default",
        &[
            "task",
            "create",
            "beta",
            "Refresh the guide",
            "--bot",
            "gil",
        ],
    ));

    let renamed = run_ok(
        &sandbox,
        &mara,
        &[
            "task",
            "update",
            &own,
            "--title",
            "Write the changelog for 1.2",
        ],
    );
    assert_eq!(renamed["title"], "Write the changelog for 1.2", "{renamed}");
    let done = run_ok(&sandbox, &mara, &["task", "done", &own]);
    assert_eq!(done["column"], "done", "{done}");

    // The other team's task is outside the coordinator's scope, both to change and to finish.
    let refused = run_refused(
        &sandbox,
        &mara,
        &["task", "update", &other, "--title", "Taken over"],
    );
    assert_scope_refusal(&refused, &mara);
    let refused = run_refused(&sandbox, &mara, &["task", "done", &other]);
    assert_scope_refusal(&refused, &mara);

    // The owner finishes that task from the owner's own client.
    let owner = sandbox.json_ok("default", &["task", "done", &other]);
    assert_eq!(owner["column"], "done", "{owner}");
}
