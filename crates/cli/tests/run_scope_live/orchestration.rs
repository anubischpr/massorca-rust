//! Orchestration case of the run scope (decision 0191): a coordinator run binds its own terminal to a Run, and cannot bind a
//! terminal of another project. The owner binds either.

use serde_json::Value;

use crate::harness::{Sandbox, execute, single_document};
use crate::support::*;

/// The variable the service sets to a terminal's id in every terminal it starts.
const TERMINAL_ENV: &str = "MASSORCA_TERMINAL_ID";

/// `massorca --json <args>` typed by `run`'s agent inside `terminal`, which the run's shell would export.
fn run_in_terminal(sandbox: &Sandbox, run: &Run, terminal: &str, args: &[&str]) -> Value {
    let mut command = as_run(sandbox, run, args);
    command.env(TERMINAL_ENV, terminal);
    let document = single_document(&execute(&mut command));
    assert_eq!(document["ok"], true, "{document}");
    document["result"].clone()
}

#[test]
fn a_coordinator_run_binds_its_own_terminal_to_a_run_and_not_another_projects() {
    let sandbox = sandbox();
    folder_project(&sandbox, "notes");
    workspace(&sandbox, "notes", "main");
    folder_project(&sandbox, "elsewhere");
    workspace(&sandbox, "elsewhere", "other");
    let run = start_run(&sandbox, KIND, "main");
    let other = sandbox.json_ok("default", &["terminal", "create", "other"]);
    let other = id_of(&other);

    // In scope: the run's own terminal, in its own project.
    let created = run_in_terminal(
        &sandbox,
        &run,
        &run.terminal,
        &["orchestration", "run-create", "--title", "parser"],
    );
    assert_eq!(created["terminal"], run.terminal.as_str(), "{created}");

    // Out of scope: a terminal of another project, which the run may not bind.
    let mut command = as_run(
        &sandbox,
        &run,
        &["orchestration", "run-create", "--title", "stolen"],
    );
    command.env(TERMINAL_ENV, &other);
    let refused = single_document(&execute(&mut command).failure());
    assert_eq!(refused["ok"], false, "{refused}");
    assert_scope_refusal(&refused["error"], &run);

    // The owner binds that terminal from the owner's own client, with no run identity.
    // A terminal exports its profile too, which the service checks before it trusts the terminal id.
    let mut owner = sandbox.command("default");
    owner
        .env(TERMINAL_ENV, &other)
        .env("MASSORCA_PROFILE", "default")
        .args(["--json", "orchestration", "run-create", "--title", "owner"]);
    let bound = single_document(&execute(&mut owner));
    assert_eq!(bound["ok"], true, "{bound}");
    assert_eq!(bound["result"]["terminal"], other.as_str(), "{bound}");
}

#[test]
fn g4_run_scope_blocks_cross_project_wipe_read_mutation_and_allows_session_fallback() {
    let sandbox = sandbox();
    folder_project(&sandbox, "alpha");
    workspace(&sandbox, "alpha", "ws-alpha");
    folder_project(&sandbox, "beta");
    workspace(&sandbox, "beta", "ws-beta");

    let run_alpha = start_run(&sandbox, KIND, "ws-alpha");

    // Owner creates a run, task, and host-wide reset receipt in Project Beta.
    let beta_term = id_of(&sandbox.json_ok("default", &["terminal", "create", "ws-beta"]));
    let mut beta_create = sandbox.command("default");
    beta_create
        .env(TERMINAL_ENV, &beta_term)
        .env("MASSORCA_PROFILE", "default")
        .args([
            "--json",
            "orchestration",
            "run-create",
            "--title",
            "beta-run",
            "--request-id",
            "req-beta-run",
        ]);
    let beta_run_id = id_of(&single_document(&execute(&mut beta_create))["result"]["run"]);
    let beta_task = sandbox.json_ok(
        "default",
        &[
            "orchestration",
            "task-create",
            "beta-secret-task",
            "--run",
            &beta_run_id,
        ],
    );
    let beta_task_id = id_of(&beta_task["task"]);
    sandbox.json_ok(
        "default",
        &[
            "orchestration",
            "reset",
            "--scope",
            "messages",
            "--request-id",
            "req-host-reset",
        ],
    );

    // Project Alpha run operating WITHOUT MASSORCA_TERMINAL_ID falls back to MASSORCA_AGENT_SESSION.
    let created = run_ok(
        &sandbox,
        &run_alpha,
        &[
            "orchestration",
            "run-create",
            "--title",
            "alpha-session-run",
        ],
    );
    assert!(
        created.get("terminal").is_none(),
        "no terminal bound on session fallback: {created}"
    );
    let alpha_run_id = id_of(&created["run"]);

    let current = run_ok(&sandbox, &run_alpha, &["orchestration", "run-current"]);
    assert_eq!(current["id"], alpha_run_id.as_str(), "{current}");

    let alpha_task = run_ok(
        &sandbox,
        &run_alpha,
        &["orchestration", "task-create", "alpha-task"],
    );
    assert_eq!(alpha_task["task"]["run_id"], alpha_run_id.as_str());
    let listed_tasks = run_ok(&sandbox, &run_alpha, &["orchestration", "task-list"]);
    assert_eq!(listed_tasks["tasks"].as_array().map(Vec::len), Some(1));

    // run-list only surfaces Project Alpha runs.
    let listed_runs = run_ok(&sandbox, &run_alpha, &["orchestration", "run-list"]);
    let run_ids: Vec<&str> = listed_runs["runs"]
        .as_array()
        .expect("runs")
        .iter()
        .filter_map(|r| r["id"].as_str())
        .collect();
    assert_eq!(run_ids, vec![alpha_run_id.as_str()], "{listed_runs}");

    // Project Alpha run cannot wipe, show, bind, or mutate Project Beta runs/tasks/receipts.
    let reset_err = run_refused(
        &sandbox,
        &run_alpha,
        &["orchestration", "reset", "--scope", "all"],
    );
    assert_eq!(reset_err["code"], "permission.run_scope", "{reset_err}");
    assert!(
        message_of(&reset_err).contains(&run_alpha.session),
        "{reset_err}"
    );
    assert!(message_of(&reset_err).contains("whole host"), "{reset_err}");
    assert_scope_refusal(
        &run_refused(
            &sandbox,
            &run_alpha,
            &["orchestration", "run-show", &beta_run_id],
        ),
        &run_alpha,
    );
    assert_scope_refusal(
        &run_refused(
            &sandbox,
            &run_alpha,
            &["orchestration", "run-use", &beta_run_id],
        ),
        &run_alpha,
    );
    assert_scope_refusal(
        &run_refused(
            &sandbox,
            &run_alpha,
            &[
                "orchestration",
                "task-create",
                "hijack",
                "--run",
                &beta_run_id,
            ],
        ),
        &run_alpha,
    );
    assert_scope_refusal(
        &run_refused(
            &sandbox,
            &run_alpha,
            &["orchestration", "task-list", "--run", &beta_run_id],
        ),
        &run_alpha,
    );
    assert_scope_refusal(
        &run_refused(
            &sandbox,
            &run_alpha,
            &[
                "orchestration",
                "task-update",
                &beta_task_id,
                "--status",
                "failed",
            ],
        ),
        &run_alpha,
    );
    assert_scope_refusal(
        &run_refused(
            &sandbox,
            &run_alpha,
            &["orchestration", "request-show", "req-beta-run"],
        ),
        &run_alpha,
    );
    assert_scope_refusal(
        &run_refused(
            &sandbox,
            &run_alpha,
            &["orchestration", "request-show", "req-host-reset"],
        ),
        &run_alpha,
    );

    // Owner still sees Project Beta run and task intact.
    let beta_shown = sandbox.json_ok("default", &["orchestration", "run-show", &beta_run_id]);
    assert_eq!(beta_shown["tasks"].as_array().map(Vec::len), Some(1));
    assert_eq!(beta_shown["tasks"][0]["status"], "pending");
}

#[test]
fn teamwork_run_scope_refuses_cross_project_dispatch_rotate_and_phase() {
    let sandbox = sandbox();
    git_project(&sandbox, "proj-a");
    let ws_a = sandbox.json_ok("default", &["workspace", "create", "proj-a", "ws-a"]);
    let ws_a_id = id_of(&ws_a);
    folder_project(&sandbox, "proj-b");
    workspace(&sandbox, "proj-b", "ws-b");

    // Owner sets up a running Teamwork Run and task in Project A.
    let created_a = sandbox.json_ok(
        "default",
        &[
            "orchestration",
            "run-create",
            "--title",
            "proj-a-run",
            "--mode",
            "teamwork",
            "--workspace",
            &ws_a_id,
            "--no-auto-dispatch",
        ],
    );
    let run_a_id = id_of(&created_a["run"]);
    sandbox.json_ok(
        "default",
        &[
            "orchestration",
            "run-phase",
            "--run",
            &run_a_id,
            "--phase",
            "running",
        ],
    );
    let task_a = sandbox.json_ok(
        "default",
        &[
            "orchestration",
            "task-create",
            "proj-a task",
            "--run",
            &run_a_id,
            "--role",
            "worker",
            "--owned-path",
            "src/a.rs",
        ],
    );
    let task_a_id = id_of(&task_a["task"]);

    // Principal::Run from Project B cannot dispatch, list dispatches, rotate, or change phase on Project A's run.
    let run_b = start_run(&sandbox, KIND, "ws-b");

    for args in [
        vec![
            "orchestration",
            "dispatch",
            "--run",
            &run_a_id,
            "--task",
            &task_a_id,
            "--kind",
            KIND,
        ],
        vec!["orchestration", "dispatch-list", "--run", &run_a_id],
        vec![
            "orchestration",
            "rotate",
            "--run",
            &run_a_id,
            "--summary",
            "hijack",
            "--kind",
            KIND,
        ],
        vec![
            "orchestration",
            "run-phase",
            "--run",
            &run_a_id,
            "--phase",
            "paused",
            "--pause-reason",
            "user",
        ],
    ] {
        let err = run_refused(&sandbox, &run_b, &args);
        assert_scope_refusal(&err, &run_b);
    }

    // Project A's run remains untouched.
    let a_shown = sandbox.json_ok("default", &["orchestration", "run-show", &run_a_id]);
    assert_eq!(a_shown["run"]["phase"], "running", "{a_shown}");
    assert_eq!(
        a_shown["dispatches"].as_array().map_or(0, Vec::len),
        0,
        "{a_shown}"
    );
    assert_eq!(
        a_shown["artifacts"].as_array().map_or(0, Vec::len),
        0,
        "{a_shown}"
    );
}
