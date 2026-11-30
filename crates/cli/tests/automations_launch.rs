//! `massorca automations create|edit` launch options end to end (AUTO-06): extra arguments are kept for the safe subset
//! and refused outside it, session reuse needs an existing workspace and no extra arguments, and `show` names both.

mod harness;

use harness::{Sandbox, eventually, single_document, stdout_text, with_json};
use serde_json::Value;

/// A folder project named `app`, which the automations run in.
fn project(sandbox: &Sandbox) {
    let folder = sandbox.home().join("app");
    std::fs::create_dir_all(&folder).expect("create the folder");
    sandbox.json_ok(
        "default",
        &[
            "project",
            "add",
            folder.to_str().expect("utf-8 path"),
            "--name",
            "app",
            "--folder",
        ],
    );
}

/// A folder workspace named `feature`, at a folder of its own inside the sandbox home.
fn feature_workspace(sandbox: &Sandbox) -> Value {
    let folder = sandbox.home().join("feature");
    std::fs::create_dir_all(&folder).expect("create the workspace folder");
    sandbox.json_ok(
        "default",
        &[
            "workspace",
            "create",
            "app",
            "feature",
            "--path",
            folder.to_str().expect("utf-8 path"),
        ],
    )
}

/// Runs `--json <args>`, which must fail with exit code 1; returns the error body.
fn error_of(sandbox: &Sandbox, args: &[&str]) -> Value {
    let outcome = sandbox.run("default", &with_json(args)).failure().code(1);
    let document = single_document(&outcome);
    assert_eq!(document["ok"], false, "{document}");
    document["error"].clone()
}

#[test]
fn extra_arguments_are_kept_shown_and_refused_outside_the_safe_subset() {
    let sandbox = Sandbox::new();
    project(&sandbox);

    let created = sandbox.json_ok(
        "default",
        &[
            "automations",
            "create",
            "Tuned",
            "--project",
            "app",
            "--prompt",
            "Summarise",
            "--zone",
            "UTC",
            "--extra-arg",
            "--model",
            "--extra-arg",
            "sonnet",
        ],
    );
    assert_eq!(
        created["extra_args"],
        serde_json::json!(["--model", "sonnet"]),
        "{created}"
    );
    let shown = sandbox
        .run("default", &["automations", "show", "Tuned"])
        .success();
    assert!(
        stdout_text(&shown).contains("extra arguments --model sonnet"),
        "{}",
        stdout_text(&shown)
    );

    let error = error_of(
        &sandbox,
        &[
            "automations",
            "create",
            "Unsafe",
            "--project",
            "app",
            "--prompt",
            "Summarise",
            "--zone",
            "UTC",
            "--extra-arg",
            "--dangerously-skip-permissions",
        ],
    );
    assert_eq!(error["code"], "automation.extra_args_invalid", "{error}");
    assert!(
        !error["message"]
            .as_str()
            .unwrap_or_default()
            .contains("dangerously"),
        "{error}"
    );

    let missing_value = error_of(
        &sandbox,
        &[
            "automations",
            "create",
            "Missing",
            "--project",
            "app",
            "--prompt",
            "Summarise",
            "--zone",
            "UTC",
            "--extra-arg",
            "--model",
        ],
    );
    assert_eq!(
        missing_value["code"], "automation.extra_args_invalid",
        "{missing_value}"
    );
}

#[test]
fn reuse_is_refused_on_the_default_place_and_beside_extra_arguments() {
    let sandbox = Sandbox::new();
    project(&sandbox);
    let workspace = feature_workspace(&sandbox);
    let id = workspace["id"]
        .as_str()
        .expect("the workspace id")
        .to_owned();

    let on_default = error_of(
        &sandbox,
        &[
            "automations",
            "create",
            "Default place",
            "--project",
            "app",
            "--prompt",
            "Summarise",
            "--zone",
            "UTC",
            "--reuse-session",
        ],
    );
    assert_eq!(
        on_default["code"], "automation.reuse_invalid",
        "{on_default}"
    );
    assert_eq!(
        on_default["message"],
        "Session reuse requires an existing workspace target."
    );

    let combined = error_of(
        &sandbox,
        &[
            "automations",
            "create",
            "Combined",
            "--project",
            "app",
            "--prompt",
            "Summarise",
            "--zone",
            "UTC",
            "--workspace",
            id.as_str(),
            "--reuse-session",
            "--extra-arg",
            "--effort",
            "--extra-arg",
            "high",
        ],
    );
    assert_eq!(combined["code"], "automation.reuse_invalid", "{combined}");
}

#[test]
fn reuse_is_kept_in_a_workspace_and_fresh_session_turns_it_off() {
    let sandbox = Sandbox::new();
    project(&sandbox);
    let workspace = feature_workspace(&sandbox);
    let id = workspace["id"]
        .as_str()
        .expect("the workspace id")
        .to_owned();

    let created = sandbox.json_ok(
        "default",
        &[
            "automations",
            "create",
            "Reusing",
            "--project",
            "app",
            "--prompt",
            "Summarise",
            "--zone",
            "UTC",
            "--workspace",
            id.as_str(),
            "--reuse-session",
        ],
    );
    assert_eq!(created["reuse_session"], true, "{created}");
    let listed = sandbox.run("default", &["automations", "list"]).success();
    assert!(
        stdout_text(&listed).contains("reuse the previous session"),
        "{}",
        stdout_text(&listed)
    );

    let fresh = sandbox.json_ok(
        "default",
        &["automations", "edit", "Reusing", "--fresh-session"],
    );
    // An automation that does not reuse omits the field from its view.
    assert!(fresh.get("reuse_session").is_none(), "{fresh}");
}

/// Declares kind `fake`, which runs the fake agent with an argv prompt and reports its activity and result.
fn declare_fake(sandbox: &Sandbox) {
    sandbox.prepare_profile("default");
    let kind = serde_json::json!({
        "id": "fake",
        "name": "Fake agent",
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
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

/// A folder workspace `feature` for an automation of the fake agent that reuses its session.
fn reusing_automation(sandbox: &Sandbox) -> String {
    declare_fake(sandbox);
    let folder = sandbox.home().join("app");
    std::fs::create_dir_all(&folder).expect("create the folder");
    sandbox.json_ok(
        "default",
        &[
            "project",
            "add",
            folder.to_str().expect("utf-8 path"),
            "--name",
            "app",
            "--folder",
        ],
    );
    let workspace = feature_workspace(sandbox);
    let id = workspace["id"]
        .as_str()
        .expect("the workspace id")
        .to_owned();
    let created = sandbox.json_ok(
        "default",
        &[
            "automations",
            "create",
            "Reusing",
            "--project",
            "app",
            "--agent",
            "fake",
            "--prompt",
            "Summarise the open pull requests",
            "--time",
            "09:00",
            "--zone",
            "UTC",
            "--workspace",
            id.as_str(),
            "--reuse-session",
        ],
    );
    created["id"].as_str().expect("an id").to_owned()
}

fn newest_run(sandbox: &Sandbox, automation: &str) -> Value {
    sandbox.json_ok("default", &["automations", "runs", automation])["runs"][0].clone()
}

#[test]
fn a_later_run_of_a_reusing_automation_goes_to_the_same_live_session() {
    let sandbox = Sandbox::new();
    let id = reusing_automation(&sandbox);

    let first = sandbox.json_ok("default", &["automations", "run", &id, "--now"]);
    let session = first["session_id"]
        .as_str()
        .expect("the first run started a session")
        .to_owned();
    eventually("the first run completes", || {
        (newest_run(&sandbox, &id)["state"] == "completed").then_some(())
    });

    let second = sandbox.json_ok("default", &["automations", "run", &id, "--now"]);
    assert_eq!(second["session_id"], session.as_str(), "{second}");
    let completed = eventually("the reused run completes", || {
        let run = newest_run(&sandbox, &id);
        (run["state"] == "completed").then_some(run)
    });
    assert_eq!(
        completed["result"], "done: Summarise the open pull requests",
        "{completed}"
    );
}

#[test]
fn a_run_starts_a_fresh_session_and_records_the_one_that_ended() {
    let sandbox = Sandbox::new();
    let id = reusing_automation(&sandbox);

    let first = sandbox.json_ok("default", &["automations", "run", &id, "--now"]);
    let previous = first["session_id"]
        .as_str()
        .expect("the first run started a session")
        .to_owned();
    eventually("the first run completes", || {
        (newest_run(&sandbox, &id)["state"] == "completed").then_some(())
    });
    sandbox.json_ok("default", &["agent", "stop", &previous, "--force"]);

    let fallback = sandbox.json_ok("default", &["automations", "run", &id, "--now"]);
    assert_ne!(fallback["session_id"], previous.as_str(), "{fallback}");
    assert_eq!(
        fallback["fallback_from_session"],
        previous.as_str(),
        "{fallback}"
    );
    let completed = eventually("the fallback run completes", || {
        let run = newest_run(&sandbox, &id);
        (run["state"] == "completed").then_some(run)
    });
    assert_eq!(
        completed["fallback_from_session"],
        previous.as_str(),
        "{completed}"
    );
    assert_eq!(
        completed["result"], "done: Summarise the open pull requests",
        "{completed}"
    );
}

/// Declares kind `id`, which runs the fake agent, with `effort` as its declared effort when one is given.
fn declare_kind(sandbox: &Sandbox, id: &str, effort: Option<serde_json::Value>) {
    sandbox.prepare_profile("default");
    let mut kind = serde_json::json!({
        "id": id,
        "name": id,
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
        "status": {
            "mechanism": "env-command",
            "events": {
                "start": "idle", "prompt": "working", "ask": "waiting",
                "stop": "done", "fail": "done:failure"
            },
            "result_field": "result"
        }
    });
    if let Some(effort) = effort {
        kind["effort"] = effort;
    }
    let dir = sandbox.profile_dir("default").join("agents").join("kinds");
    std::fs::create_dir_all(&dir).expect("create the kinds directory");
    std::fs::write(dir.join(format!("{id}.json")), kind.to_string()).expect("write a kind file");
}

/// Codex's effort declaration: the `-c` setting `model_reasoning_effort=<level>`, with two levels for these tests.
fn codex_effort() -> serde_json::Value {
    serde_json::json!({
        "args": ["-c", "model_reasoning_effort={value}"],
        "levels": [
            { "id": "low", "label": "Low" },
            { "id": "high", "label": "High" }
        ]
    })
}

#[test]
fn an_effort_is_refused_for_a_kind_that_declares_none_and_when_given_twice() {
    let sandbox = Sandbox::new();
    project(&sandbox);
    declare_kind(&sandbox, "omp", None);

    let refused = error_of(
        &sandbox,
        &[
            "automations",
            "create",
            "No effort",
            "--project",
            "app",
            "--prompt",
            "Summarise",
            "--zone",
            "UTC",
            "--agent",
            "omp",
            "--extra-arg",
            "--effort",
            "--extra-arg",
            "high",
        ],
    );
    assert_eq!(refused["code"], "agent.option_unsupported", "{refused}");
    assert!(
        !refused["message"]
            .as_str()
            .unwrap_or_default()
            .contains("high"),
        "{refused}"
    );

    let repeated = error_of(
        &sandbox,
        &[
            "automations",
            "create",
            "Twice",
            "--project",
            "app",
            "--prompt",
            "Summarise",
            "--zone",
            "UTC",
            "--agent",
            "omp",
            "--extra-arg",
            "--effort",
            "--extra-arg",
            "high",
            "--extra-arg",
            "--effort",
            "--extra-arg",
            "low",
        ],
    );
    assert_eq!(
        repeated["code"], "automation.extra_args_invalid",
        "{repeated}"
    );
}

#[test]
fn an_effort_reaches_the_start_as_the_level_the_kind_declares() {
    let sandbox = Sandbox::new();
    project(&sandbox);
    declare_kind(&sandbox, "grok", Some(codex_effort()));
    let workspace = feature_workspace(&sandbox);
    let folder_id = workspace["id"]
        .as_str()
        .expect("the workspace id")
        .to_owned();

    let created = sandbox.json_ok(
        "default",
        &[
            "automations",
            "create",
            "Tuned effort",
            "--project",
            "app",
            "--agent",
            "grok",
            "--prompt",
            "Summarise the open pull requests",
            "--time",
            "09:00",
            "--zone",
            "UTC",
            "--workspace",
            folder_id.as_str(),
            "--extra-arg",
            "--effort",
            "--extra-arg",
            "high",
        ],
    );
    assert_eq!(
        created["extra_args"],
        serde_json::json!(["--effort", "high"]),
        "{created}"
    );
    let automation = created["id"].as_str().expect("an id").to_owned();

    let run = sandbox.json_ok("default", &["automations", "run", &automation, "--now"]);
    let session = run["session_id"]
        .as_str()
        .expect("the run started a session")
        .to_owned();
    eventually("the session runs at the level the kind declares", || {
        let listed = sandbox.json_ok("default", &["agent", "list"]);
        listed["sessions"]
            .as_array()
            .and_then(|sessions| sessions.iter().find(|row| row["id"] == session.as_str()))
            .filter(|row| row["effort"] == "high")
            .map(|_| ())
    });
}
