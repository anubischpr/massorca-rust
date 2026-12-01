//! The model, effort and fast mode of a delegated child (decision 0055, amended 2026-11-30). The child runs the kind its
//! `--kind` names, not the parent's, and that kind validates the options as `agent start` does, before any child exists.
//! The fake agent prints `model <id>`, `effort <id>` and `fast mode on` on its screen when it is started with them; the
//! tests wait on the screen, never on sleeps.

mod harness;

use harness::{Sandbox, eventually, single_document, with_json};
use serde_json::{Value, json};

/// Generous upper bound for `--until`; the wait ends as soon as the state is observed.
const UNTIL_SECS: &str = "60";

/// The status table of every fake kind: start is ready, a turn that finishes reports `done`.
fn status() -> Value {
    json!({
        "mechanism": "env-command",
        "events": { "start": "idle", "prompt": "working", "stop": "done" },
        "result_field": "result"
    })
}

/// Declares kind `id` as the fake agent, with an argv prompt, a resume form and `extra` fields over the base declaration.
fn declare(sandbox: &Sandbox, id: &str, extra: Value) {
    let mut kind = json!({
        "id": id,
        "name": format!("Fake agent {id}"),
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
        "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
        "resume": ["--resume", "{ref}"],
        "status": status(),
    });
    for (key, value) in extra.as_object().expect("an object") {
        kind[key] = value.clone();
    }
    let dir = sandbox.profile_dir("default").join("agents").join("kinds");
    sandbox.prepare_profile("default");
    std::fs::create_dir_all(&dir).expect("create the kinds directory");
    std::fs::write(dir.join(format!("{id}.json")), kind.to_string()).expect("write a kind file");
}

/// A sandbox with a folder workspace `main`, the parent kind `fake` (no options), the child kind `fake-tuned` (a model
/// `big` that offers fast mode and a model `small` that does not, effort levels `low` and `high`) and `fake-plain` (no
/// options at all).
fn sandbox() -> Sandbox {
    let sandbox = Sandbox::new();
    declare(&sandbox, "fake", json!({}));
    declare(
        &sandbox,
        "fake-tuned",
        json!({
            "model": { "flag": "--model", "choices": [
                { "id": "big", "label": "Big", "fast": true },
                { "id": "small", "label": "Small" }
            ] },
            "effort": { "flag": "--effort", "levels": [
                { "id": "low", "label": "Low" },
                { "id": "high", "label": "High" }
            ], "default": "high" },
            "fast": { "settings": { "fastMode": true } }
        }),
    );
    declare(&sandbox, "fake-plain", json!({}));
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

/// Starts the parent `fake` in workspace `main` and waits until it is idle; returns its session id.
fn start_parent(sandbox: &Sandbox) -> String {
    let started = sandbox.json_ok(
        "default",
        &["agent", "start", "fake", "--workspace", "main"],
    );
    let session = id_of(&started);
    until(sandbox, &session, "idle");
    session
}

/// `agent delegate --from <parent> --prompt <text> <extra>`, which must succeed; returns the child record.
fn delegate(sandbox: &Sandbox, parent: &str, extra: &[&str]) -> Value {
    let mut args = vec![
        "agent",
        "delegate",
        "--from",
        parent,
        "--prompt",
        "check the options",
    ];
    args.extend_from_slice(extra);
    sandbox.json_ok("default", &args)
}

/// Runs `--json <args>`, which must fail; returns the error body.
fn error_of(sandbox: &Sandbox, args: &[&str]) -> Value {
    let outcome = sandbox.run("default", &with_json(args)).failure();
    let document = single_document(&outcome);
    assert_eq!(document["ok"], false, "{document}");
    document["error"].clone()
}

/// The number of sessions `agent list` shows, the parent and every child.
fn sessions_of(sandbox: &Sandbox) -> usize {
    sandbox.json_ok("default", &["agent", "list"])["sessions"]
        .as_array()
        .expect("a sessions array")
        .len()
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
fn a_delegate_starts_the_child_with_the_model_effort_and_fast_mode_of_its_own_kind() {
    let sandbox = sandbox();
    let parent = start_parent(&sandbox);
    let child = delegate(
        &sandbox,
        &parent,
        &[
            "--kind",
            "fake-tuned",
            "--model",
            "big",
            "--effort",
            "low",
            "--fast",
        ],
    );
    assert_eq!(child["model"], "big", "{child}");
    assert_eq!(child["effort"], "low", "{child}");
    let terminal = terminal_of(&child);
    let shown = wait_for_line(&sandbox, &terminal, "fake-agent: model big");
    assert!(
        shown.iter().any(|line| line == "fake-agent: effort low"),
        "{shown:?}"
    );
    assert!(
        shown.iter().any(|line| line == "fake-agent: fast mode on"),
        "{shown:?}"
    );
}

#[test]
fn a_delegate_without_options_starts_the_child_with_no_model_effort_or_fast_mode() {
    let sandbox = sandbox();
    let parent = start_parent(&sandbox);
    let child = delegate(&sandbox, &parent, &["--kind", "fake-tuned"]);
    let terminal = terminal_of(&child);
    // The prompt ends the child's first turn with its `done` line, after the startup lines it must not show.
    wait_for_line(&sandbox, &terminal, "fake-agent: done check the options");
    let shown = screen(&sandbox, &terminal);
    assert!(
        !shown
            .iter()
            .any(|line| line.starts_with("fake-agent: model ")),
        "{shown:?}"
    );
    assert!(
        !shown
            .iter()
            .any(|line| line.starts_with("fake-agent: effort ")),
        "{shown:?}"
    );
    assert!(
        !shown.iter().any(|line| line == "fake-agent: fast mode on"),
        "{shown:?}"
    );
    assert!(
        child.get("model").is_none_or(Value::is_null),
        "a child with no model records none: {child}"
    );
}

#[test]
fn an_effort_the_child_kind_does_not_list_is_refused_and_no_child_starts() {
    let sandbox = sandbox();
    let parent = start_parent(&sandbox);
    let before = sessions_of(&sandbox);
    let error = error_of(
        &sandbox,
        &[
            "agent",
            "delegate",
            "--from",
            &parent,
            "--kind",
            "fake-tuned",
            "--effort",
            "turbo",
            "--prompt",
            "check the options",
        ],
    );
    assert_eq!(error["code"], "request.invalid_params", "{error}");
    assert_eq!(sessions_of(&sandbox), before, "no child was created");
}

#[test]
fn a_model_the_child_kind_does_not_take_is_refused_and_no_child_starts() {
    let sandbox = sandbox();
    let parent = start_parent(&sandbox);
    let before = sessions_of(&sandbox);
    let error = error_of(
        &sandbox,
        &[
            "agent",
            "delegate",
            "--from",
            &parent,
            "--kind",
            "fake-plain",
            "--model",
            "big",
            "--prompt",
            "check the options",
        ],
    );
    assert_eq!(error["code"], "agent.option_unsupported", "{error}");
    assert_eq!(sessions_of(&sandbox), before, "no child was created");
}

#[test]
fn a_fast_mode_the_child_kind_does_not_offer_is_refused_and_no_child_starts() {
    let sandbox = sandbox();
    let parent = start_parent(&sandbox);
    let before = sessions_of(&sandbox);
    let error = error_of(
        &sandbox,
        &[
            "agent",
            "delegate",
            "--from",
            &parent,
            "--kind",
            "fake-plain",
            "--fast",
            "--prompt",
            "check the options",
        ],
    );
    assert_eq!(error["code"], "agent.option_unsupported", "{error}");
    assert_eq!(sessions_of(&sandbox), before, "no child was created");
}
