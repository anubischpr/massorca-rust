//! Automation case of the run scope (decision 0191): a run starts an automation of its own project, and is refused for one of
//! another project, while the owner starts either.

use crate::harness::Sandbox;
use crate::support::*;

/// A daily automation of [`KIND`] in `project`, with the given name. Returns its id.
fn automation(sandbox: &Sandbox, project: &str, name: &str) -> String {
    let created = sandbox.json_ok(
        "default",
        &[
            "automations",
            "create",
            name,
            "--project",
            project,
            "--agent",
            KIND,
            "--prompt",
            "Summarise the open pull requests",
            "--time",
            "09:00",
            "--zone",
            "UTC",
        ],
    );
    id_of(&created)
}

#[test]
fn a_run_runs_an_automation_of_its_own_project_and_is_refused_for_another() {
    let sandbox = sandbox();
    folder_project(&sandbox, "app");
    workspace(&sandbox, "app", "main");
    folder_project(&sandbox, "notes");
    workspace(&sandbox, "notes", "other");
    let own = automation(&sandbox, "app", "Morning PRs");
    let foreign = automation(&sandbox, "notes", "Notes digest");
    let run = start_run(&sandbox, KIND, "main");

    let started = run_ok(&sandbox, &run, &["automations", "run", &own, "--now"]);
    assert_eq!(started["trigger"], "manual", "{started}");
    assert!(started["session_id"].is_string(), "{started}");

    let refused = run_refused(&sandbox, &run, &["automations", "run", &foreign, "--now"]);
    assert_scope_refusal(&refused, &run);

    // The owner starts the other project's automation from the owner's own client.
    let owner = sandbox.json_ok("default", &["automations", "run", &foreign, "--now"]);
    assert_eq!(owner["trigger"], "manual", "{owner}");
}
