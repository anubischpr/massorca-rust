//! Shared setup of the run-scope tests (decision 0191). Fake kinds, runs the owner starts, and `massorca` commands typed the
//! way a run's agent types them: the run's session and token in the environment. The fake agent prints a variable's value
//! when `FAKE_AGENT_SHOW_ENV` names it, which is how a test reads a run's real token from its terminal screen.
#![allow(dead_code)] // each test module uses a different subset of these helpers

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use crate::harness::{Sandbox, eventually, execute, git, git_repo, single_document, with_json};

/// Generous upper bound for `--until`; each wait ends as soon as its state is observed.
pub const UNTIL_SECS: &str = "60";
/// The kind a run is started with.
pub const KIND: &str = "fake";
/// Another kind, which a run starts as its child. It declares a model and an effort.
pub const OTHER_KIND: &str = "fakeb";
/// The identity variables every run prints at start.
pub const IDENTITY: &str = "MASSORCA_AGENT_SESSION,MASSORCA_AGENT_TOKEN";

/// A sandbox whose runs print their identity, with kinds `fake` and `fakeb` declared.
pub fn sandbox() -> Sandbox {
    sandbox_showing(IDENTITY)
}

/// As [`sandbox`], with runs printing the variables `names` (comma-separated) instead of only their identity.
pub fn sandbox_showing(names: &str) -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.set_env("FAKE_AGENT_SHOW_ENV", names);
    declare_kinds(&sandbox);
    sandbox
}

fn declare_kinds(sandbox: &Sandbox) {
    sandbox.prepare_profile("default");
    let dir = sandbox.profile_dir("default").join("agents").join("kinds");
    fs::create_dir_all(&dir).expect("create the kinds directory");
    fs::write(dir.join("fake.json"), fake_kind().to_string()).expect("write kind fake");
    fs::write(dir.join("fakeb.json"), other_kind().to_string()).expect("write kind fakeb");
}

fn status() -> Value {
    json!({
        "mechanism": "env-command",
        "events": {
            "start": "idle", "prompt": "working", "ask": "waiting",
            "stop": "done", "fail": "done:failure"
        },
        "result_field": "result"
    })
}

fn fake_kind() -> Value {
    json!({
        "id": KIND,
        "name": "Fake agent",
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
        "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
        "status": status(),
        // The only variable a run may set for this kind (decision 0191, G-h).
        "run_env": ["MY_FLAG"]
    })
}

fn other_kind() -> Value {
    json!({
        "id": OTHER_KIND,
        "name": "Fake other agent",
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
        "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
        "status": status(),
        "model": { "flag": "--model", "choices": [{ "id": "m-large", "label": "Large" }] },
        "effort": {
            "flag": "--effort",
            "levels": [{ "id": "low", "label": "Low" }, { "id": "high", "label": "High" }]
        }
    })
}

/// A git project `name` under the home, whose workspaces go under `<home>/ws`. Returns its folder.
pub fn git_project(sandbox: &Sandbox, name: &str) -> PathBuf {
    let repo = sandbox.home().join(name);
    git_repo(&repo);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@example.invalid"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    let root = sandbox.home().join("ws");
    sandbox.json_ok(
        "default",
        &[
            "project",
            "add",
            path_text(&repo),
            "--workspaces-root",
            path_text(&root),
        ],
    );
    repo
}

/// A folder project `name` under the home. Returns its folder.
pub fn folder_project(sandbox: &Sandbox, name: &str) -> PathBuf {
    let folder = sandbox.home().join(name);
    fs::create_dir_all(&folder).expect("create the folder");
    sandbox.json_ok(
        "default",
        &["project", "add", path_text(&folder), "--folder"],
    );
    folder
}

/// Creates workspace `name` in project `project`, as the owner does.
pub fn workspace(sandbox: &Sandbox, project: &str, name: &str) {
    sandbox.json_ok("default", &["workspace", "create", project, name]);
}

pub fn path_text(path: &Path) -> &str {
    path.to_str().expect("a UTF-8 path")
}

/// A run of [`KIND`] or another kind, with the identity it reads from its own terminal screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub session: String,
    pub token: String,
    pub terminal: String,
}

/// Starts a run of `kind` in `workspace` as the owner, waits until it is idle and reads its identity from its screen.
pub fn start_run(sandbox: &Sandbox, kind: &str, workspace: &str) -> Run {
    let started = sandbox.json_ok(
        "default",
        &["agent", "start", kind, "--workspace", workspace],
    );
    let session = id_of(&started);
    let terminal = started["terminal_id"]
        .as_str()
        .expect("a terminal id")
        .to_owned();
    let run = read_identity(sandbox, &session, &terminal);
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "status",
            &session,
            "--until",
            "idle",
            "--timeout",
            UNTIL_SECS,
        ],
    );
    run
}

/// The identity a run prints on its screen: its session, which must be the one the owner was given, and its token.
pub fn read_identity(sandbox: &Sandbox, session: &str, terminal: &str) -> Run {
    let (shown_session, token) = eventually("the run's identity on its screen", || {
        let text = screen_text(sandbox, terminal);
        Some((
            shown_value(&text, "MASSORCA_AGENT_SESSION")?,
            shown_value(&text, "MASSORCA_AGENT_TOKEN")?,
        ))
    });
    assert_eq!(shown_session, session, "the run's session is its own");
    Run {
        session: session.to_owned(),
        token,
        terminal: terminal.to_owned(),
    }
}

/// The text of a terminal's screen, its lines joined without separators so a wrapped line reads whole.
pub fn screen_text(sandbox: &Sandbox, terminal: &str) -> String {
    let screen = sandbox.json_ok("default", &["terminal", "screen", terminal]);
    screen["lines"]
        .as_array()
        .map(|lines| lines.iter().filter_map(Value::as_str).collect::<String>())
        .unwrap_or_default()
}

/// The value the fake agent printed for `name`, from its `value NAME [VALUE]` line.
pub fn shown_value(text: &str, name: &str) -> Option<String> {
    let marker = format!("value {name} [");
    let start = text.find(&marker)? + marker.len();
    let end = text[start..].find(']')? + start;
    Some(text[start..end].to_owned())
}

/// `massorca --json <args>` typed by the run's agent: the run's session and token, and the profile its terminal exported.
pub fn as_run(sandbox: &Sandbox, run: &Run, args: &[&str]) -> Command {
    let mut command = sandbox.command("default");
    command
        .env("MASSORCA_PROFILE", "default")
        .env("MASSORCA_AGENT_SESSION", &run.session)
        .env("MASSORCA_AGENT_TOKEN", &run.token)
        .args(with_json(args));
    command
}

/// Runs `args` as the run's agent, which must succeed; returns the document's `result`.
pub fn run_ok(sandbox: &Sandbox, run: &Run, args: &[&str]) -> Value {
    let outcome = execute(&mut as_run(sandbox, run, args));
    let document = single_document(&outcome);
    assert_eq!(document["ok"], true, "{document}");
    document["result"].clone()
}

/// Runs `args` as the run's agent, which must fail; returns the error body.
pub fn run_refused(sandbox: &Sandbox, run: &Run, args: &[&str]) -> Value {
    let outcome = execute(&mut as_run(sandbox, run, args)).failure();
    let document = single_document(&outcome);
    assert_eq!(document["ok"], false, "{document}");
    document["error"].clone()
}

/// Runs `args` as the owner, which must fail; returns the error body.
pub fn owner_refused(sandbox: &Sandbox, args: &[&str]) -> Value {
    let outcome = sandbox.run("default", &with_json(args)).failure();
    let document = single_document(&outcome);
    assert_eq!(document["ok"], false, "{document}");
    document["error"].clone()
}

/// The message of a refusal, or an empty string.
pub fn message_of(error: &Value) -> &str {
    error["message"].as_str().unwrap_or_default()
}

/// Asserts a run's scope refusal: `permission.run_scope`, which names the run and the way out, so the agent does not retry.
pub fn assert_scope_refusal(error: &Value, run: &Run) {
    assert_eq!(error["code"], "permission.run_scope", "{error}");
    let message = message_of(error);
    assert!(message.contains(&run.session), "{message}");
    assert!(message.contains("ask the owner"), "{message}");
    assert_eq!(error["data"]["session"], run.session.as_str(), "{error}");
}

/// The ids of every session the owner lists.
pub fn session_ids(sandbox: &Sandbox) -> Vec<String> {
    sandbox.json_ok("default", &["agent", "list"])["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .filter_map(|session| session["id"].as_str().map(str::to_owned))
        .collect()
}

pub fn id_of(value: &Value) -> String {
    value["id"].as_str().expect("an id").to_owned()
}
