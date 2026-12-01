//! Which Run a terminal may bind (decision 0194, B1): an agent run binds only its own terminal, and only to a Run it creates.
//! A run may not claim an owner's Run, join a Run whose terminals lie outside its scope, or rebind a terminal that is bound
//! to another Run. The owner binds any terminal it names. Every case runs the real CLI and service with fake agent runs.

mod harness;
mod orchestration_support;

#[path = "run_scope_live/support.rs"]
mod support;

use harness::{Sandbox, single_document};
use orchestration_support::{TERMINAL_ENV, run_in};
use serde_json::Value;
use support::{KIND, Run, as_run, folder_project, id_of, sandbox, start_run, workspace};

/// `massorca --json <args>` typed by `run`'s agent with `terminal` as the terminal its shell exports.
fn run_as_in(sandbox: &Sandbox, run: &Run, terminal: &str, args: &[&str]) -> Value {
    let mut command = as_run(sandbox, run, args);
    command.env(TERMINAL_ENV, terminal);
    single_document(&harness::execute(&mut command))
}

/// The owner's `massorca --json <args>`, inside `terminal` when one is given.
fn owner(sandbox: &Sandbox, terminal: Option<&str>, args: &[&str]) -> Value {
    single_document(&run_in(sandbox, terminal, args))
}

/// A coordinator run in project `notes`, bound to its own terminal by its own `run-create`, and a worker run in the same
/// project. Returns the coordinator, the worker and the Run's id.
fn coordinator_and_worker(sandbox: &Sandbox) -> (Run, Run, String) {
    folder_project(sandbox, "notes");
    workspace(sandbox, "notes", "main");
    let coordinator = start_run(sandbox, KIND, "main");
    let created = run_as_in(
        sandbox,
        &coordinator,
        &coordinator.terminal,
        &["orchestration", "run-create", "--title", "parser"],
    );
    assert_eq!(created["ok"], true, "{created}");
    let run = created["result"]["run"]["id"]
        .as_str()
        .expect("a run id")
        .to_owned();
    let worker = start_run(sandbox, KIND, "main");
    (coordinator, worker, run)
}

#[test]
fn a_worker_cannot_bind_its_terminal_to_another_runs_coordinator_run() {
    let sandbox = sandbox();
    let (_coordinator, worker, run) = coordinator_and_worker(&sandbox);

    let joined = run_as_in(
        &sandbox,
        &worker,
        &worker.terminal,
        &["orchestration", "run-use", &run],
    );
    assert_eq!(joined["ok"], false, "{joined}");
    assert_eq!(joined["error"]["code"], "permission.run_scope", "{joined}");

    // Not bound, so not the coordinator: the whole inbox stays closed to it.
    let inbox = run_as_in(
        &sandbox,
        &worker,
        &worker.terminal,
        &["orchestration", "inbox", "--run", &run],
    );
    assert_eq!(
        inbox["error"]["code"], "orchestration.not_coordinator",
        "{inbox}"
    );
}

#[test]
fn a_run_cannot_claim_an_owner_run_that_has_no_terminal() {
    let sandbox = sandbox();
    let (_coordinator, worker, _run) = coordinator_and_worker(&sandbox);
    let orphan = owner(
        &sandbox,
        None,
        &["orchestration", "run-create", "--title", "orphan"],
    );
    let orphan = orphan["result"]["run"]["id"]
        .as_str()
        .expect("a run id")
        .to_owned();

    let claimed = run_as_in(
        &sandbox,
        &worker,
        &worker.terminal,
        &["orchestration", "run-use", &orphan],
    );
    assert_eq!(
        claimed["error"]["code"], "permission.run_scope",
        "{claimed}"
    );
    assert!(
        claimed["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("bound to no terminal"),
        "{claimed}"
    );
}

#[test]
fn a_run_cannot_join_a_mixed_run_whose_terminal_lies_in_another_project() {
    let sandbox = sandbox();
    let (_coordinator, worker, run) = coordinator_and_worker(&sandbox);
    folder_project(&sandbox, "elsewhere");
    workspace(&sandbox, "elsewhere", "other");
    let outside = sandbox.json_ok("default", &["terminal", "create", "other"]);
    let outside = id_of(&outside);
    // The owner binds a terminal of another project to the same Run: now it has terminals in two projects.
    let bound = owner(
        &sandbox,
        Some(&outside),
        &["orchestration", "run-use", &run],
    );
    assert_eq!(bound["ok"], true, "{bound}");

    let joined = run_as_in(
        &sandbox,
        &worker,
        &worker.terminal,
        &["orchestration", "run-use", &run],
    );
    assert_eq!(joined["error"]["code"], "permission.run_scope", "{joined}");
    assert!(
        joined["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("orchestration.run_use"),
        "{joined}"
    );

    // The mixed Run's every-terminal check still refuses the worker's messages to it.
    let sent = run_as_in(
        &sandbox,
        &worker,
        &worker.terminal,
        &[
            "orchestration",
            "send",
            "--run",
            &run,
            "--to",
            "coordinator",
            "--subject",
            "s",
            "--body",
            "b",
        ],
    );
    assert_eq!(sent["error"]["code"], "permission.run_scope", "{sent}");
}

#[test]
fn a_run_cannot_rebind_a_terminal_bound_to_another_run() {
    let sandbox = sandbox();
    let (coordinator, _worker, first) = coordinator_and_worker(&sandbox);

    let second = run_as_in(
        &sandbox,
        &coordinator,
        &coordinator.terminal,
        &["orchestration", "run-create", "--title", "second"],
    );
    assert_eq!(second["error"]["code"], "permission.run_scope", "{second}");
    assert!(
        second["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains(&format!("already bound to Run {first}")),
        "{second}"
    );
}

#[test]
fn an_agent_run_binds_only_its_own_terminal() {
    let sandbox = sandbox();
    let (coordinator, worker, _run) = coordinator_and_worker(&sandbox);

    // The worker names the coordinator's terminal, which is in its scope but is not its own.
    let stolen = run_as_in(
        &sandbox,
        &worker,
        &coordinator.terminal,
        &["orchestration", "run-create", "--title", "stolen"],
    );
    assert_eq!(stolen["error"]["code"], "permission.run_scope", "{stolen}");
    assert!(
        stolen["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("bind only its own terminal"),
        "{stolen}"
    );
}
