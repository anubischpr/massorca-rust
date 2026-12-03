//! Automatic resume after a service restart (decision 0054, amended): a session whose last run the service stopped starts
//! again once when the service starts. One the user stopped, one that exited on its own, and one without an agent ref
//! stay exited with their reason, and a resume that fails is not tried again. The fake agent plays the vendor CLI.

mod harness;

use std::fs;
use std::path::Path;
use std::process::Stdio;

use harness::{ChildGuard, Sandbox, eventually, massorca_in, stdout_text};
use serde_json::{Value, json};

const NOTE: &str = "Resumed automatically after the service restarted.";
const NO_REF: &str = "kind noref declares no way to learn or assign its agent ref (session_ref), so a run cannot be resumed";

/// Declares `kind` as the fake agent with a resume form; `extra` replaces fields of the declaration.
fn declare(sandbox: &Sandbox, kind: &str, extra: Value) {
    let dir = sandbox.profile_dir("default").join("agents").join("kinds");
    sandbox.prepare_profile("default");
    fs::create_dir_all(&dir).expect("create the kinds directory");
    let mut declared = json!({
        "id": kind,
        "name": "Fake agent",
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
        "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
        "resume": ["--resume", "{ref}"],
        "status": { "mechanism": "env-command", "events": { "start": "idle", "stop": "done" } }
    });
    for (key, value) in extra.as_object().expect("an object") {
        declared[key] = value.clone();
    }
    fs::write(dir.join(format!("{kind}.json")), declared.to_string()).expect("write a kind");
}

fn path_text(path: &Path) -> &str {
    path.to_str().expect("a UTF-8 path")
}

/// A project folder with workspace `main`.
fn add_workspace(sandbox: &Sandbox) {
    let notes = sandbox.home().join("notes");
    fs::create_dir_all(&notes).unwrap();
    sandbox.json_ok(
        "default",
        &["project", "add", path_text(&notes), "--folder"],
    );
    sandbox.json_ok("default", &["workspace", "create", "notes", "main"]);
}

/// Starts the service with `env` set on it, and waits until it serves.
fn start_service(sandbox: &Sandbox, env: &[(&str, &str)]) -> ChildGuard {
    sandbox.track("default");
    let mut command = massorca_in(sandbox.home());
    command
        .args(["--profile", "default", "service", "run"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (name, value) in env {
        command.env(name, value);
    }
    let guard = ChildGuard::new(command.spawn().expect("the service process starts"));
    sandbox.wait_for_running("default", true);
    guard
}

/// Stops the service the way `massorca service stop` does: its live runs end as `service_stopped`.
fn stop_service(sandbox: &Sandbox) {
    sandbox.run("default", &["service", "stop"]).success();
    sandbox.wait_for_running("default", false);
}

/// Starts `kind` in `main` and returns the session once its first report says it is idle.
fn start_idle(sandbox: &Sandbox, kind: &str) -> Value {
    let started = sandbox.json_ok("default", &["agent", "start", kind, "--workspace", "main"]);
    let id = started["id"].as_str().expect("a session id").to_owned();
    eventually("the first report", || {
        let shown = sandbox.json_ok("default", &["agent", "status", &id]);
        (shown["activity"]["state"] == "idle").then_some(shown)
    })
}

fn status(sandbox: &Sandbox, session: &str) -> Value {
    sandbox.json_ok("default", &["agent", "status", session])
}

fn id_of(session: &Value) -> String {
    session["id"].as_str().expect("a session id").to_owned()
}

fn exit_reason(session: &Value) -> &str {
    session["execution"]["exit"]["reason"]
        .as_str()
        .unwrap_or("")
}

fn notes_of(session: &Value) -> Vec<String> {
    session["notes"]
        .as_array()
        .map(|notes| {
            notes
                .iter()
                .filter_map(|note| note.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn a_session_whose_run_the_service_stopped_starts_again_when_the_service_starts() {
    let sandbox = Sandbox::new();
    declare(&sandbox, "fake", json!({}));
    let _service = start_service(&sandbox, &[]);
    add_workspace(&sandbox);
    let before = start_idle(&sandbox, "fake");
    let id = id_of(&before);
    assert!(before["agent_ref"].is_string(), "{before}");
    stop_service(&sandbox);

    let _service = start_service(&sandbox, &[]);
    let resumed = eventually("the session to start again", || {
        let shown = status(&sandbox, &id);
        (shown["execution"]["state"] == "live" && shown["terminal_id"] != before["terminal_id"])
            .then_some(shown)
    });
    assert_eq!(resumed["id"], before["id"], "the same session");
    assert_eq!(resumed["agent_ref"], before["agent_ref"], "the same ref");
    assert_eq!(resumed["permission_mode"], before["permission_mode"]);
    assert!(notes_of(&resumed).contains(&NOTE.to_owned()), "{resumed}");

    let text = stdout_text(&sandbox.run("default", &["agent", "status", &id]).success());
    assert!(text.contains(&format!("note: {NOTE}")), "{text}");
    sandbox.json_ok("default", &["agent", "stop", &id, "--force"]);
}

#[test]
fn a_session_the_user_stopped_or_that_exited_on_its_own_is_not_started_again() {
    let sandbox = Sandbox::new();
    declare(&sandbox, "fake", json!({}));
    // Its own program prints its version and exits, so its run ends by itself.
    declare(&sandbox, "quick", json!({ "args": ["--version"] }));
    let _service = start_service(&sandbox, &[]);
    add_workspace(&sandbox);

    let user_stopped = start_idle(&sandbox, "fake");
    let user_stopped_id = id_of(&user_stopped);
    sandbox.json_ok("default", &["agent", "stop", &user_stopped_id, "--force"]);
    let user_stopped = eventually("the stopped run to exit", || {
        let shown = status(&sandbox, &user_stopped_id);
        (shown["execution"]["state"] == "exited").then_some(shown)
    });
    assert_eq!(exit_reason(&user_stopped), "killed", "{user_stopped}");

    let quick = sandbox.json_ok(
        "default",
        &["agent", "start", "quick", "--workspace", "main"],
    );
    let quick_id = id_of(&quick);
    let quick = eventually("the run to exit on its own", || {
        let shown = status(&sandbox, &quick_id);
        (shown["execution"]["state"] == "exited").then_some(shown)
    });
    assert_eq!(exit_reason(&quick), "exited", "{quick}");

    // The control is live when the service stops, so it is the one the next start resumes.
    let control = start_idle(&sandbox, "fake");
    let control_id = id_of(&control);
    stop_service(&sandbox);
    let _service = start_service(&sandbox, &[]);
    eventually("the control session to start again", || {
        let shown = status(&sandbox, &control_id);
        (shown["execution"]["state"] == "live" && shown["terminal_id"] != control["terminal_id"])
            .then_some(())
    });

    // The control was judged in the same start as these two, so their runs are still the ones they ended with.
    for (before, id) in [(&user_stopped, &user_stopped_id), (&quick, &quick_id)] {
        let shown = status(&sandbox, id);
        assert_eq!(shown["execution"], before["execution"], "{shown}");
        assert_eq!(shown["terminal_id"], before["terminal_id"], "{shown}");
    }
    sandbox.json_ok("default", &["agent", "stop", &control_id, "--force"]);
}

#[test]
fn a_resume_that_fails_is_not_tried_again_at_the_next_start() {
    let sandbox = Sandbox::new();
    declare(&sandbox, "fake", json!({}));
    let _service = start_service(&sandbox, &[]);
    add_workspace(&sandbox);
    let first = start_idle(&sandbox, "fake");
    let id = id_of(&first);
    stop_service(&sandbox);

    // The vendor CLI finds no conversation for the ref, so the resumed run exits at once with an error.
    let _service = start_service(&sandbox, &[("FAKE_AGENT_RESUME_MISSING", "1")]);
    let failed = eventually("the failed resume to exit", || {
        let shown = status(&sandbox, &id);
        (shown["execution"]["state"] == "exited" && shown["terminal_id"] != first["terminal_id"])
            .then_some(shown)
    });
    assert_eq!(exit_reason(&failed), "exited", "{failed}");
    assert_eq!(failed["execution"]["exit"]["code"], 1, "{failed}");

    // A control that the next start does resume shows that it judged this session too, and it was left alone.
    let control = start_idle(&sandbox, "fake");
    let control_id = id_of(&control);
    stop_service(&sandbox);
    let _service = start_service(&sandbox, &[]);
    eventually("the control session to start again", || {
        let shown = status(&sandbox, &control_id);
        (shown["execution"]["state"] == "live" && shown["terminal_id"] != control["terminal_id"])
            .then_some(())
    });
    let shown = status(&sandbox, &id);
    assert_eq!(shown["execution"], failed["execution"], "{shown}");
    assert_eq!(shown["terminal_id"], failed["terminal_id"], "{shown}");
    sandbox.json_ok("default", &["agent", "stop", &control_id, "--force"]);
}

#[test]
fn a_session_without_an_agent_ref_stays_exited_with_the_plain_reason() {
    let sandbox = Sandbox::new();
    declare(&sandbox, "fake", json!({}));
    // A resume form with no session ref: nothing ever records the ref the resume names.
    declare(&sandbox, "noref", json!({ "session_ref": null }));
    let _service = start_service(&sandbox, &[]);
    add_workspace(&sandbox);
    let plain = start_idle(&sandbox, "noref");
    let plain_id = id_of(&plain);
    assert!(plain["agent_ref"].is_null(), "{plain}");

    let control = start_idle(&sandbox, "fake");
    let control_id = id_of(&control);
    stop_service(&sandbox);
    let _service = start_service(&sandbox, &[]);
    eventually("the control session to start again", || {
        let shown = status(&sandbox, &control_id);
        (shown["execution"]["state"] == "live" && shown["terminal_id"] != control["terminal_id"])
            .then_some(())
    });

    let shown = status(&sandbox, &plain_id);
    assert_eq!(shown["execution"]["state"], "exited", "{shown}");
    assert_eq!(exit_reason(&shown), "service_stopped", "{shown}");
    assert_eq!(
        shown["resume"],
        json!({ "available": false, "code": "agent.resume_unavailable", "reason": NO_REF }),
        "{shown}"
    );
    assert!(!notes_of(&shown).contains(&NOTE.to_owned()), "{shown}");
    sandbox.json_ok("default", &["agent", "stop", &control_id, "--force"]);
}
