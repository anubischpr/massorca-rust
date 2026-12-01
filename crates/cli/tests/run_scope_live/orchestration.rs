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
