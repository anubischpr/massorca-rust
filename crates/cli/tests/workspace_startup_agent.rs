//! `workspace create --agent` (decision 0175): the workspace is created, its agent starts in it in the same call, and a
//! refused start keeps the workspace and says so. `massorca-fake-agent` is the agent: it prints `prompt at launch` when it
//! starts with a prompt and `model NAME` when it starts with a model.

mod harness;

use harness::{Sandbox, eventually, git_repo, stdout_text};
use serde_json::{Value, json};

fn status() -> Value {
    json!({
        "mechanism": "env-command",
        "events": { "start": "idle", "prompt": "working", "stop": "done" },
        "result_field": "result"
    })
}

/// Writes the profile's kind `id` with the given extra fields.
fn declare(sandbox: &Sandbox, id: &str, extra: Value) {
    let mut kind = json!({
        "id": id,
        "name": format!("Fake agent {id}"),
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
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

/// A sandbox with a folder project `notes`, a git project `repo` and two kinds: `fake-start`, which takes the model `big`,
/// and `fake-plain`, which cannot chat.
fn sandbox() -> Sandbox {
    let sandbox = Sandbox::new();
    declare(
        &sandbox,
        "fake-start",
        json!({
            "model": { "flag": "--model", "choices": [ { "id": "big", "label": "Big" } ] }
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
    let repo = sandbox.home().join("repo");
    git_repo(&repo);
    let repo_text = repo.to_string_lossy().into_owned();
    // Worktrees go under the sandbox, never under the user's default workspaces root.
    let workspaces = sandbox.home().join("ws");
    let workspaces_text = workspaces.to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &[
            "project",
            "add",
            repo_text.as_str(),
            "--workspaces-root",
            workspaces_text.as_str(),
        ],
    );
    sandbox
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

/// Waits until the terminal's screen shows `line`.
fn wait_for_line(sandbox: &Sandbox, terminal: &str, line: &str) {
    eventually(&format!("`{line}` on the agent's screen"), || {
        screen(sandbox, terminal)
            .iter()
            .any(|shown| shown == line)
            .then_some(())
    });
}

fn stop(sandbox: &Sandbox, session: &Value) {
    let id = session["id"].as_str().expect("session id");
    sandbox.json_ok("default", &["agent", "stop", id, "--force"]);
}

#[test]
fn the_agent_starts_in_the_new_folder_workspace_with_its_prompt() {
    let sandbox = sandbox();
    let created = sandbox.json_ok(
        "default",
        &[
            "workspace",
            "create",
            "notes",
            "main",
            "--agent",
            "fake-start",
            "--prompt",
            "hello there",
        ],
    );
    assert_eq!(created["startup_agent"]["outcome"], "started", "{created}");
    let session = created["startup_agent"]["session"].clone();
    assert_eq!(session["workspace_id"], created["id"], "{created}");
    assert_eq!(session["kind"], "fake-start", "{created}");
    let terminal = session["terminal_id"].as_str().expect("a terminal");
    wait_for_line(&sandbox, terminal, "fake-agent: prompt at launch");
    stop(&sandbox, &session);
}

#[test]
fn a_worktree_starts_its_agent_in_the_new_worktree() {
    let sandbox = sandbox();
    let created = sandbox.json_ok(
        "default",
        &[
            "workspace",
            "create",
            "repo",
            "feat",
            "--branch",
            "feat",
            "--agent",
            "fake-start",
        ],
    );
    assert_eq!(created["kind"], "worktree", "{created}");
    assert_eq!(created["startup_agent"]["outcome"], "started", "{created}");
    let session = created["startup_agent"]["session"].clone();
    assert_eq!(session["workspace_id"], created["id"], "{created}");
    stop(&sandbox, &session);
}

#[test]
fn the_model_reaches_the_agent() {
    let sandbox = sandbox();
    let created = sandbox.json_ok(
        "default",
        &[
            "workspace",
            "create",
            "notes",
            "modelled",
            "--agent",
            "fake-start",
            "--model",
            "big",
        ],
    );
    assert_eq!(created["startup_agent"]["outcome"], "started", "{created}");
    let session = created["startup_agent"]["session"].clone();
    let terminal = session["terminal_id"].as_str().expect("a terminal");
    wait_for_line(&sandbox, terminal, "fake-agent: model big");
    stop(&sandbox, &session);
}

#[test]
fn a_refused_start_keeps_the_workspace_and_exits_successfully() {
    let sandbox = sandbox();
    let outcome = sandbox.run(
        "default",
        &[
            "workspace",
            "create",
            "notes",
            "kept",
            "--agent",
            "no-such-kind",
        ],
    );
    let outcome = outcome.success();
    let text = stdout_text(&outcome);
    assert!(text.contains("agent did not start"), "{text}");
    assert!(text.contains("agent.kind_not_found"), "{text}");

    // A folder project has one workspace, its own folder, so the JSON case creates a worktree of the git project.
    let created = sandbox.json_ok(
        "default",
        &[
            "workspace",
            "create",
            "repo",
            "kept-json",
            "--agent",
            "no-such-kind",
        ],
    );
    assert_eq!(
        created["startup_agent"]["outcome"], "not_started",
        "{created}"
    );
    assert_eq!(
        created["startup_agent"]["code"], "agent.kind_not_found",
        "{created}"
    );
    let shown = sandbox.json_ok(
        "default",
        &["workspace", "show", created["id"].as_str().expect("id")],
    );
    assert_eq!(shown["name"], "kept-json", "{shown}");
}

#[test]
fn a_chat_on_a_kind_that_cannot_chat_is_refused_and_the_workspace_stays() {
    let sandbox = sandbox();
    let created = sandbox.json_ok(
        "default",
        &[
            "workspace",
            "create",
            "notes",
            "chatty",
            "--agent",
            "fake-plain",
            "--chat",
        ],
    );
    assert_eq!(
        created["startup_agent"]["outcome"], "not_started",
        "{created}"
    );
    assert_eq!(
        created["startup_agent"]["code"], "agent.chat_unsupported",
        "{created}"
    );
    assert_eq!(created["name"], "chatty", "{created}");
}

#[test]
fn an_account_the_kind_does_not_have_is_refused_and_the_workspace_stays() {
    let sandbox = sandbox();
    let created = sandbox.json_ok(
        "default",
        &[
            "workspace",
            "create",
            "notes",
            "accounted",
            "--agent",
            "fake-start",
            "--account",
            "no-such-account",
        ],
    );
    assert_eq!(
        created["startup_agent"]["outcome"], "not_started",
        "{created}"
    );
    assert_eq!(
        created["startup_agent"]["code"], "agent.account_not_found",
        "{created}"
    );
}

#[test]
fn a_repeated_request_returns_the_first_session() {
    let sandbox = sandbox();
    let args = [
        "workspace",
        "create",
        "notes",
        "twice",
        "--agent",
        "fake-start",
        "--request-id",
        "req-startup-1",
    ];
    let first = sandbox.json_ok("default", &args);
    let again = sandbox.json_ok("default", &args);
    assert_eq!(first["id"], again["id"], "{again}");
    assert_eq!(first["startup_agent"]["outcome"], "started", "{first}");
    assert_eq!(
        first["startup_agent"]["session"]["id"], again["startup_agent"]["session"]["id"],
        "{again}"
    );
    stop(&sandbox, &first["startup_agent"]["session"]);
}

#[test]
fn a_prompt_without_an_agent_is_a_usage_error_and_creates_nothing() {
    let sandbox = sandbox();
    sandbox
        .run(
            "default",
            &["workspace", "create", "notes", "bare", "--prompt", "hi"],
        )
        .failure();
    let listed = sandbox.json_ok("default", &["workspace", "list", "--project", "notes"]);
    let names: Vec<&str> = listed["workspaces"]
        .as_array()
        .expect("workspaces")
        .iter()
        .filter_map(|workspace| workspace["name"].as_str())
        .collect();
    assert!(!names.contains(&"bare"), "{listed}");
}
