//! A resume and a fork pass on the model their session started with (decision 0168, amended 2026-11-30), even when the kind's
//! declared choices do not list it: `agent start` accepts any model the kind's flag takes, so a model the vendor lists but
//! the declaration does not name starts, and must resume. The fake agent prints `model <id>` on its screen when it is
//! started with `--model`; the tests wait on the screen, never on sleeps.

mod harness;

use harness::{Sandbox, eventually};
use serde_json::{Value, json};

/// Generous upper bound for `--until`; the wait ends as soon as the state is observed.
const UNTIL_SECS: &str = "60";

/// Declares kind `fake-resume`: an argv prompt, a resume form, a fork form, and one declared model `big`.
fn declare(sandbox: &Sandbox) {
    let kind = json!({
        "id": "fake-resume",
        "name": "Fake agent with one declared model",
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
        "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
        "resume": ["--resume", "{ref}"],
        "fork": ["--fork", "{ref}"],
        "model": { "flag": "--model", "choices": [{ "id": "big", "label": "Big" }] },
        "status": {
            "mechanism": "env-command",
            "events": { "start": "idle", "prompt": "working", "stop": "done" },
            "result_field": "result"
        }
    });
    let dir = sandbox.profile_dir("default").join("agents").join("kinds");
    sandbox.prepare_profile("default");
    std::fs::create_dir_all(&dir).expect("create the kinds directory");
    std::fs::write(dir.join("fake-resume.json"), kind.to_string()).expect("write a kind file");
}

/// A sandbox with kind `fake-resume` and a folder workspace `main`.
fn sandbox() -> Sandbox {
    let sandbox = Sandbox::new();
    declare(&sandbox);
    let notes = sandbox.home().join("notes");
    std::fs::create_dir_all(&notes).expect("create folder");
    let notes_text = notes.to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &["project", "add", notes_text.as_str(), "--folder"],
    );
    sandbox.json_ok("default", &["workspace", "create", "notes", "main"]);
    sandbox
}

fn id_of(record: &Value) -> String {
    record["id"].as_str().expect("session id").to_owned()
}

fn terminal_of(record: &Value) -> String {
    record["terminal_id"]
        .as_str()
        .expect("terminal id")
        .to_owned()
}

/// `agent status <session> --until <state>`, which must succeed; returns the record it printed.
fn until(sandbox: &Sandbox, session: &str, state: &str) -> Value {
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "status",
            session,
            "--until",
            state,
            "--timeout",
            UNTIL_SECS,
        ],
    )
}

/// Starts `fake-resume` on model `small` (not declared) with a first prompt, waits until its turn is done, and stops its
/// run. Returns the session id.
fn start_then_stop(sandbox: &Sandbox) -> String {
    let started = sandbox.json_ok(
        "default",
        &[
            "agent",
            "start",
            "fake-resume",
            "--workspace",
            "main",
            "--model",
            "small",
            "--prompt",
            "finish up",
        ],
    );
    assert_eq!(started["model"], "small", "{started}");
    let session = id_of(&started);
    until(sandbox, &session, "done");
    sandbox.json_ok("default", &["agent", "stop", &session, "--force"]);
    session
}

/// The agent's screen, trimmed lines.
fn screen(sandbox: &Sandbox, terminal: &str) -> Vec<String> {
    let screen = sandbox.json_ok("default", &["terminal", "screen", terminal]);
    screen["lines"]
        .as_array()
        .map(|lines| {
            lines
                .iter()
                .filter_map(|line| line.as_str().map(|line| line.trim().to_owned()))
                .collect()
        })
        .unwrap_or_default()
}

/// Waits until the terminal's screen shows `line`; returns the screen then.
fn wait_for_line(sandbox: &Sandbox, terminal: &str, line: &str) -> Vec<String> {
    eventually(&format!("`{line}` on the agent's screen"), || {
        let shown = screen(sandbox, terminal);
        shown.iter().any(|shown| shown == line).then_some(shown)
    })
}

#[test]
fn a_resume_passes_the_model_the_session_started_with_though_the_kind_does_not_declare_it() {
    let sandbox = sandbox();
    let session = start_then_stop(&sandbox);

    let resumed = sandbox.json_ok("default", &["agent", "resume", &session]);
    assert_eq!(resumed["model"], "small", "{resumed}");
    wait_for_line(&sandbox, &terminal_of(&resumed), "fake-agent: model small");
}

#[test]
fn a_fork_passes_the_model_its_source_started_with_though_the_kind_does_not_declare_it() {
    let sandbox = sandbox();
    let session = start_then_stop(&sandbox);

    let forked = sandbox.json_ok("default", &["agent", "fork", &session]);
    assert_eq!(forked["model"], "small", "{forked}");
    wait_for_line(&sandbox, &terminal_of(&forked), "fake-agent: model small");
}
