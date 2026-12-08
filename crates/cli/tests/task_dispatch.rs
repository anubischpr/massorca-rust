//! End-to-end CLI tests for `massorca task dispatch` (capability `task-dispatch/1`, decision 0252)
//! using `massorca-fake-agent` and temporary homes.

mod harness;

use std::path::PathBuf;

use harness::{Sandbox, eventually, git_repo, single_document, stdout_text, with_json};
use serde_json::{Value, json};

const UNTIL_SECS: &str = "60";

fn declare_fake(sandbox: &Sandbox) {
    sandbox.prepare_profile("default");
    let kind = json!({
        "id": "fake",
        "name": "Fake agent",
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
        "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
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

fn team_sandbox_with_env(extra_env: &[(&str, &str)], workspaces: bool) -> (Sandbox, PathBuf) {
    let sandbox = Sandbox::new();
    for (k, v) in extra_env {
        sandbox.set_env(k, v);
    }
    declare_fake(&sandbox);
    let root = sandbox.home().join("ws");
    let root_text = root.to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &[
            "config",
            "set",
            "workspaces.default_root",
            root_text.as_str(),
        ],
    );
    sandbox.json_ok(
        "default",
        &["team", "create", "alpha", "--purpose", "Ships the parser"],
    );
    if workspaces {
        sandbox.json_ok(
            "default",
            &["team", "update", "alpha", "--workspaces", "true"],
        );
    }
    (sandbox, root)
}

fn team_sandbox() -> (Sandbox, PathBuf) {
    team_sandbox_with_env(&[], false)
}

fn add_bot(sandbox: &Sandbox, name: &str, kind: &str) {
    sandbox.json_ok(
        "default",
        &[
            "team",
            "bot",
            "add",
            "alpha",
            name,
            "--agent",
            kind,
            "--job",
            "Writes the parser",
        ],
    );
}

fn create_task(sandbox: &Sandbox, title: &str, extra: &[&str]) -> String {
    let mut args = vec!["task", "create", "alpha", title];
    args.extend_from_slice(extra);
    let task = sandbox.json_ok("default", &args);
    task["id"].as_str().expect("task id").to_owned()
}

fn error_of(sandbox: &Sandbox, args: &[&str]) -> Value {
    let outcome = sandbox.run("default", &with_json(args)).failure().code(1);
    let document = single_document(&outcome);
    assert_eq!(document["ok"], false, "{document}");
    document["error"].clone()
}

fn screen_text(sandbox: &Sandbox, terminal: &str) -> String {
    let screen = sandbox.json_ok("default", &["terminal", "screen", terminal]);
    screen["lines"]
        .as_array()
        .map(|lines| {
            lines
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

#[test]
fn dispatch_to_existing_supervised_terminal_delivers_preamble_and_latches_outcome() {
    let (sandbox, _root) = team_sandbox();
    add_bot(&sandbox, "mara", "fake");

    let folder = sandbox.home().join("worker-ws");
    std::fs::create_dir_all(&folder).expect("create worker folder");
    let folder_text = folder.to_string_lossy().into_owned();
    sandbox.json_ok("default", &["project", "add", &folder_text, "--folder"]);
    sandbox.json_ok("default", &["workspace", "create", "worker-ws", "main"]);

    let worker = sandbox.json_ok(
        "default",
        &["agent", "start", "fake", "--workspace", "main"],
    );
    let session_id = worker["id"].as_str().expect("session id").to_owned();
    let terminal_id = worker["terminal_id"]
        .as_str()
        .expect("terminal id")
        .to_owned();
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "status",
            &session_id,
            "--until",
            "idle",
            "--timeout",
            UNTIL_SECS,
        ],
    );

    let task = create_task(
        &sandbox,
        "Parse the headers",
        &["--bot", "mara", "--body", "Start with hold, then stop."],
    );
    let dispatched = sandbox.json_ok(
        "default",
        &[
            "task",
            "dispatch",
            &task,
            "--to",
            &terminal_id,
            "--preamble",
            "Prioritize header safety",
        ],
    );
    assert_eq!(dispatched["target"], "existing_terminal", "{dispatched}");
    assert_eq!(dispatched["terminal_id"], terminal_id);
    assert_eq!(dispatched["session_id"], session_id);
    assert!(
        dispatched["dry_run"].is_null() || dispatched["dry_run"] == false,
        "{dispatched}"
    );
    assert!(
        dispatched["replayed"].is_null() || dispatched["replayed"] == false,
        "{dispatched}"
    );
    let prompt = dispatched["prompt"].as_str().expect("prompt");
    assert!(!prompt.contains('\n'), "{prompt}");
    assert!(prompt.contains(&format!("task={task}")), "{prompt}");
    assert!(prompt.contains("Prioritize header safety"), "{prompt}");
    assert!(
        prompt.contains("Keep this supervised terminal open"),
        "{prompt}"
    );

    sandbox.json_ok(
        "default",
        &[
            "agent",
            "status",
            &session_id,
            "--until",
            "working",
            "--timeout",
            UNTIL_SECS,
        ],
    );
    let shown = sandbox.json_ok("default", &["task", "show", &task]);
    assert_eq!(shown["column"], "running", "{shown}");
    assert_eq!(shown["session_id"], session_id);

    // Redispatching to the already-linked supervised session works with --force while working.
    let busy = error_of(
        &sandbox,
        &["task", "dispatch", &task, "--terminal", &terminal_id],
    );
    assert_eq!(busy["code"], "agent.busy", "{busy}");

    let redispatched = sandbox.json_ok(
        "default",
        &[
            "task",
            "dispatch",
            &task,
            "--terminal",
            &terminal_id,
            "--force",
        ],
    );
    assert!(
        redispatched["prompt"]
            .as_str()
            .expect("redispatch prompt")
            .contains("Redispatch: keep this supervised terminal open"),
        "{redispatched}"
    );

    eventually("dispatched prompt visible on terminal screen", || {
        let text = screen_text(&sandbox, &terminal_id);
        (text.contains(&format!("task={task}"))
            && text.contains("Prioritize header safety")
            && text.contains("Redispatch:"))
        .then_some(())
    });

    sandbox
        .run("default", &["terminal", "send", &terminal_id, "release"])
        .success();
    // `Task:` contains `ask:`, so fake-agent asks before completing the turn.
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "status",
            &session_id,
            "--until",
            "waiting",
            "--timeout",
            UNTIL_SECS,
        ],
    );
    sandbox
        .run("default", &["terminal", "send", &terminal_id, "yes"])
        .success();
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "status",
            &session_id,
            "--until",
            "done",
            "--timeout",
            UNTIL_SECS,
        ],
    );
    eventually("task outcome latches to Done", || {
        let shown = sandbox.json_ok("default", &["task", "show", &task]);
        (shown["column"] == "done").then_some(())
    });

    sandbox.json_ok("default", &["agent", "stop", &session_id, "--force"]);
}

#[test]
fn dispatch_spawns_new_supervised_terminal_for_assigned_unassigned_and_git_tasks() {
    let (sandbox, _root) = team_sandbox_with_env(&[], true);
    add_bot(&sandbox, "mara", "fake");

    // Unassigned task dispatched with explicit --agent fake and --preamble.
    let unassigned = create_task(
        &sandbox,
        "Audit headers",
        &["--body", "Start with hold, then stop."],
    );
    let missing_agent = error_of(&sandbox, &["task", "dispatch", &unassigned]);
    assert_eq!(missing_agent["code"], "task.no_bot", "{missing_agent}");

    let out = sandbox
        .run(
            "default",
            &[
                "task",
                "dispatch",
                &unassigned,
                "--agent",
                "fake",
                "--preamble",
                "Run strict checks",
            ],
        )
        .success();
    let text = stdout_text(&out);
    assert!(text.contains("dispatched task Audit headers"), "{text}");
    assert!(text.contains("target: spawned_terminal"), "{text}");

    let shown = sandbox.json_ok("default", &["task", "show", &unassigned]);
    let sess1 = shown["session_id"]
        .as_str()
        .expect("spawned session")
        .to_owned();
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "status",
            &sess1,
            "--until",
            "working",
            "--timeout",
            UNTIL_SECS,
        ],
    );

    // Linked git project task spawns a dedicated worktree and worker terminal.
    let repo = sandbox.home().join("repo");
    git_repo(&repo);
    let repo_text = repo.to_string_lossy().into_owned();
    let git_ws_root = sandbox.home().join("git-ws");
    let git_ws_root_text = git_ws_root.to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &[
            "project",
            "add",
            &repo_text,
            "--workspaces-root",
            &git_ws_root_text,
        ],
    );
    sandbox.json_ok(
        "default",
        &[
            "team",
            "project",
            "add",
            "alpha",
            "parser",
            "--source",
            "repo",
            "--goal",
            "Ship parser",
        ],
    );
    let git_task = create_task(
        &sandbox,
        "Implement lexer",
        &[
            "--bot",
            "mara",
            "--project",
            "parser",
            "--body",
            "Start with hold, then stop.",
        ],
    );
    let dispatched = sandbox.json_ok("default", &["task", "dispatch", &git_task]);
    assert_eq!(dispatched["target"], "spawned_terminal", "{dispatched}");
    let sess2 = dispatched["session_id"]
        .as_str()
        .expect("git task session")
        .to_owned();
    assert!(
        dispatched["task"]["branch"].as_str().is_some(),
        "{dispatched}"
    );
    let prompt = dispatched["prompt"].as_str().expect("prompt");
    assert!(prompt.contains("Goal: Ship parser"), "{prompt}");
    assert!(prompt.contains("massorca task show"), "{prompt}");

    for sess in [&sess1, &sess2] {
        sandbox.json_ok("default", &["agent", "stop", sess, "--force"]);
    }
}

#[test]
fn dry_run_and_request_id_replay_behave_safely() {
    let (sandbox, _root) = team_sandbox();
    add_bot(&sandbox, "mara", "fake");
    let task = create_task(
        &sandbox,
        "Dry run parser",
        &["--bot", "mara", "--body", "Start with hold, then stop."],
    );

    let dry = sandbox.json_ok(
        "default",
        &[
            "task",
            "dispatch",
            &task,
            "--dry-run",
            "--preamble",
            "Check edge cases",
        ],
    );
    assert_eq!(dry["dry_run"], true, "{dry}");
    assert_eq!(dry["target"], "spawned_terminal", "{dry}");
    assert_eq!(dry["session_id"], Value::Null, "{dry}");
    assert!(
        dry["prompt"]
            .as_str()
            .expect("prompt")
            .contains("Check edge cases"),
        "{dry}"
    );
    let shown = sandbox.json_ok("default", &["task", "show", &task]);
    assert_eq!(shown["column"], "open", "{shown}");
    assert_eq!(shown["session_id"], Value::Null, "{shown}");
    assert_eq!(
        sandbox.json_ok("default", &["agent", "list"])["sessions"],
        json!([])
    );

    // Real dispatch with --request-id, then replay with the same --request-id.
    let first = sandbox.json_ok(
        "default",
        &["task", "dispatch", &task, "--request-id", "req-dispatch-1"],
    );
    assert!(
        first["replayed"].is_null() || first["replayed"] == false,
        "{first}"
    );
    let session = first["session_id"].as_str().expect("session id").to_owned();

    let replay = sandbox.json_ok(
        "default",
        &["task", "dispatch", &task, "--request-id", "req-dispatch-1"],
    );
    assert_eq!(replay["replayed"], true, "{replay}");
    assert_eq!(replay["session_id"], session);
    assert_eq!(
        sandbox.json_ok("default", &["agent", "list"])["sessions"]
            .as_array()
            .expect("sessions")
            .len(),
        1
    );

    // Reusing the same request id for another task is refused.
    let other = create_task(&sandbox, "Other task", &["--bot", "mara"]);
    let reused = error_of(
        &sandbox,
        &["task", "dispatch", &other, "--request-id", "req-dispatch-1"],
    );
    assert_eq!(reused["code"], "request.invalid_params", "{reused}");

    sandbox.json_ok("default", &["agent", "stop", &session, "--force"]);
}

#[test]
fn three_failed_dispatches_trip_circuit_breaker_until_reopened() {
    let (sandbox, _root) = team_sandbox();
    add_bot(&sandbox, "ghost", "no-such-agent");
    let task = create_task(&sandbox, "Broken parser", &["--bot", "ghost"]);

    for _ in 0..2 {
        let refused = error_of(&sandbox, &["task", "dispatch", &task]);
        assert_eq!(refused["code"], "agent.kind_not_found", "{refused}");
    }
    let third = error_of(&sandbox, &["task", "dispatch", &task]);
    assert_eq!(third["code"], "task.circuit_broken", "{third}");
    assert!(
        third["message"]
            .as_str()
            .expect("message")
            .starts_with("Circuit broken: "),
        "{third}"
    );
    let shown = sandbox.json_ok("default", &["task", "show", &task]);
    assert_eq!(shown["error_code"], "task.circuit_broken", "{shown}");

    // Fixing the bot or passing --agent fake is still refused while the circuit is broken.
    sandbox.json_ok(
        "default",
        &["team", "bot", "update", "alpha", "ghost", "--agent", "fake"],
    );
    let still_broken = error_of(&sandbox, &["task", "dispatch", &task, "--agent", "fake"]);
    assert_eq!(
        still_broken["code"], "task.circuit_broken",
        "{still_broken}"
    );
    assert_eq!(
        sandbox.json_ok("default", &["agent", "list"])["sessions"],
        json!([])
    );

    // Reopen resets the breaker so dispatch succeeds.
    sandbox.json_ok("default", &["task", "reopen", &task]);
    let recovered = sandbox.json_ok("default", &["task", "dispatch", &task]);
    let session = recovered["session_id"].as_str().expect("session");
    sandbox.json_ok("default", &["agent", "stop", session, "--force"]);
}

#[test]
fn plain_non_agent_terminal_and_missing_targets_are_refused() {
    let (sandbox, _root) = team_sandbox();
    add_bot(&sandbox, "mara", "fake");

    let folder = sandbox.home().join("plain");
    std::fs::create_dir_all(&folder).expect("create plain folder");
    let folder_text = folder.to_string_lossy().into_owned();
    sandbox.json_ok("default", &["project", "add", &folder_text, "--folder"]);
    sandbox.json_ok("default", &["workspace", "create", "plain", "ws"]);

    // Plain non-agent terminal started directly with terminal create (not an agent session).
    let plain_term = sandbox.json_ok(
        "default",
        &[
            "terminal",
            "create",
            "ws",
            "--shell",
            env!("CARGO_BIN_EXE_massorca-fake-agent"),
        ],
    );
    let plain_term_id = plain_term["id"].as_str().expect("terminal id").to_owned();

    let task = create_task(&sandbox, "Plain target", &["--bot", "mara"]);
    let refused = error_of(
        &sandbox,
        &["task", "dispatch", &task, "--terminal", &plain_term_id],
    );
    assert_eq!(refused["code"], "agent.not_live", "{refused}");

    let missing_term = error_of(
        &sandbox,
        &["task", "dispatch", &task, "--terminal", "no-such-term"],
    );
    assert_eq!(missing_term["code"], "terminal.not_found", "{missing_term}");

    let missing_task = error_of(&sandbox, &["task", "dispatch", "no-such-task"]);
    assert_eq!(missing_task["code"], "task.not_found", "{missing_task}");

    sandbox.json_ok("default", &["terminal", "close", &plain_term_id]);
}

#[test]
fn agent_run_respects_run_scope_on_task_dispatch() {
    let (sandbox, _root) = team_sandbox_with_env(
        &[(
            "FAKE_AGENT_SHOW_ENV",
            "MASSORCA_AGENT_SESSION,MASSORCA_AGENT_TOKEN",
        )],
        true,
    );
    add_bot(&sandbox, "mara", "fake");

    let repo_a = sandbox.home().join("proj-a");
    git_repo(&repo_a);
    let repo_b = sandbox.home().join("proj-b");
    git_repo(&repo_b);
    let ws_root = sandbox.home().join("ws-git");
    let ws_root_text = ws_root.to_string_lossy().into_owned();
    for repo in [&repo_a, &repo_b] {
        let repo_text = repo.to_string_lossy().into_owned();
        sandbox.json_ok(
            "default",
            &[
                "project",
                "add",
                &repo_text,
                "--workspaces-root",
                &ws_root_text,
            ],
        );
    }
    sandbox.json_ok("default", &["workspace", "create", "proj-a", "ws-a"]);
    sandbox.json_ok("default", &["workspace", "create", "proj-b", "ws-b"]);

    // Start a run in proj-a and read its run-identity token from its terminal screen.
    let run = sandbox.json_ok(
        "default",
        &["agent", "start", "fake", "--workspace", "ws-a"],
    );
    let run_sess = run["id"].as_str().expect("session").to_owned();
    let run_term = run["terminal_id"].as_str().expect("terminal").to_owned();
    let token = eventually("run token on terminal screen", || {
        let joined: String =
            sandbox.json_ok("default", &["terminal", "screen", &run_term])["lines"]
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .collect();
        let marker = "value MASSORCA_AGENT_TOKEN [";
        let start = joined.find(marker)? + marker.len();
        let end = joined[start..].find(']')? + start;
        Some(joined[start..end].to_owned())
    });

    // Link team project to proj-b (outside the run's scope) and proj-a (inside its scope).
    sandbox.json_ok(
        "default",
        &[
            "team", "project", "add", "alpha", "tp-a", "--source", "proj-a",
        ],
    );
    sandbox.json_ok(
        "default",
        &[
            "team", "project", "add", "alpha", "tp-b", "--source", "proj-b",
        ],
    );
    let task_b = create_task(
        &sandbox,
        "Out of scope",
        &["--bot", "mara", "--project", "tp-b"],
    );
    let task_a = create_task(
        &sandbox,
        "In scope",
        &["--bot", "mara", "--project", "tp-a", "--body", "hold"],
    );

    // Out-of-scope task is refused with permission.run_scope.
    let mut cmd = sandbox.command("default");
    cmd.env("MASSORCA_PROFILE", "default")
        .env("MASSORCA_AGENT_SESSION", &run_sess)
        .env("MASSORCA_AGENT_TOKEN", &token)
        .args(with_json(&["task", "dispatch", &task_b]));
    let out = harness::execute(&mut cmd).failure();
    let doc = single_document(&out);
    assert_eq!(doc["error"]["code"], "permission.run_scope", "{doc}");

    // Owner shell in ws-a is refused from the run too.
    let owner_shell = sandbox.json_ok(
        "default",
        &[
            "terminal",
            "create",
            "ws-a",
            "--shell",
            env!("CARGO_BIN_EXE_massorca-fake-agent"),
        ],
    );
    let shell_id = owner_shell["id"].as_str().expect("shell id").to_owned();
    let mut cmd = sandbox.command("default");
    cmd.env("MASSORCA_PROFILE", "default")
        .env("MASSORCA_AGENT_SESSION", &run_sess)
        .env("MASSORCA_AGENT_TOKEN", &token)
        .args(with_json(&[
            "task",
            "dispatch",
            &task_a,
            "--terminal",
            &shell_id,
        ]));
    let out = harness::execute(&mut cmd).failure();
    let doc = single_document(&out);
    assert_eq!(doc["error"]["code"], "permission.run_scope", "{doc}");

    sandbox.json_ok("default", &["terminal", "close", &shell_id]);
    sandbox.json_ok("default", &["agent", "stop", &run_sess, "--force"]);
}
