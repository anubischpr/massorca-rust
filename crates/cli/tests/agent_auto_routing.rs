//! CLI tests for `--auto` quota-headroom routing (`auto-route/1`, decision 0247).

mod harness;

use std::path::PathBuf;

use harness::{Sandbox, git, git_repo, single_document, with_json};
use serde_json::json;

const UNTIL_SECS: &str = "60";

fn declare_fake_kind(sandbox: &Sandbox, id: &str) {
    let kind = json!({
        "id": id,
        "name": format!("Fake {id}"),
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
    sandbox.prepare_profile("default");
    std::fs::create_dir_all(&dir).expect("create kinds directory");
    std::fs::write(dir.join(format!("{id}.json")), kind.to_string()).expect("write kind file");
}

fn git_only_path() -> std::ffi::OsString {
    let git_bin = if cfg!(windows) { "git.exe" } else { "git" };
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<PathBuf> = std::env::split_paths(&path_var)
        .filter(|dir| dir.join(git_bin).is_file())
        .collect();
    std::env::join_paths(dirs).expect("join git PATH")
}

fn setup_git_sandbox(kinds: &[&str]) -> (Sandbox, PathBuf) {
    let sandbox = Sandbox::new();
    // Isolate PATH to git's folder only so machine-installed vendor CLIs do not join the candidate pool.
    sandbox.set_env("PATH", &git_only_path().to_string_lossy());
    for kind in kinds {
        declare_fake_kind(&sandbox, kind);
    }
    let repo = sandbox.home().join("repo");
    git_repo(&repo);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@example.invalid"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    let repo_text = repo.to_string_lossy().into_owned();
    let root_text = sandbox.home().join("ws").to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &[
            "project",
            "add",
            repo_text.as_str(),
            "--workspaces-root",
            root_text.as_str(),
        ],
    );
    let lead = sandbox.json_ok("default", &["workspace", "create", "repo", "lead"]);
    let path = PathBuf::from(lead["path"].as_str().expect("workspace path"));
    (sandbox, path)
}

#[test]
fn agent_delegate_auto_conflicts_with_kind() {
    let sandbox = Sandbox::new();
    sandbox.prepare_profile("default");
    let out = sandbox
        .run(
            "default",
            &with_json(&[
                "agent", "delegate", "--from", "s-1", "--prompt", "look", "--kind", "claude",
                "--auto",
            ]),
        )
        .failure()
        .code(2);
    let doc = single_document(&out);
    assert_eq!(doc["ok"], false, "{doc}");
    assert_eq!(doc["error"]["code"], "usage.invalid_arguments", "{doc}");
}

#[test]
fn team_delegate_auto_conflicts_with_bot() {
    let sandbox = Sandbox::new();
    sandbox.prepare_profile("default");
    let out = sandbox
        .run(
            "default",
            &with_json(&[
                "team", "delegate", "--bot", "mara", "--text", "parse", "--auto",
            ]),
        )
        .failure()
        .code(2);
    let doc = single_document(&out);
    assert_eq!(doc["ok"], false, "{doc}");
    assert_eq!(doc["error"]["code"], "usage.invalid_arguments", "{doc}");
}

#[test]
fn agent_delegate_auto_routes_using_fallback_and_tie_breaker_and_records_decision() {
    let (sandbox, _lead) = setup_git_sandbox(&["fake-alpha", "fake-beta"]);
    // Configure default_kind to fake-beta; parent is fake-beta, so tie-break picks fake-beta via parent_kind.
    sandbox.json_ok(
        "default",
        &["config", "set", "agents.default_kind", "fake-alpha"],
    );

    let parent = sandbox.json_ok(
        "default",
        &["agent", "start", "fake-beta", "--workspace", "lead"],
    );
    let parent_id = parent["id"].as_str().expect("parent id").to_owned();
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "status",
            &parent_id,
            "--until",
            "idle",
            "--timeout",
            UNTIL_SECS,
        ],
    );

    let delegated = sandbox.json_ok(
        "default",
        &[
            "agent",
            "delegate",
            "--from",
            &parent_id,
            "--auto",
            "--read-only",
            "--prompt",
            "look",
        ],
    );

    assert_eq!(delegated["kind"], "fake-beta", "{delegated}");
    assert_eq!(
        delegated["routing"]["chosen_kind"], "fake-beta",
        "{delegated}"
    );
    assert_eq!(delegated["routing"]["utilization_pct"], 60.0, "{delegated}");
    assert_eq!(delegated["routing"]["stale_fallback"], true, "{delegated}");
    assert_eq!(
        delegated["routing"]["tie_break_used"], "parent_kind",
        "{delegated}"
    );
    let candidates = delegated["routing"]["candidates"]
        .as_array()
        .expect("candidates array");
    assert_eq!(candidates.len(), 2, "{delegated}");
    assert!(
        delegated["notes"]
            .as_array()
            .expect("notes")
            .iter()
            .any(|note| note
                .as_str()
                .is_some_and(|s| s.contains("Auto-routed to fake-beta"))),
        "session notes must record routing decision: {delegated}"
    );

    // Verify text output mode prints the routing line as well.
    let text_assert = sandbox
        .run(
            "default",
            &[
                "agent",
                "delegate",
                "--from",
                &parent_id,
                "--auto",
                "--read-only",
                "--prompt",
                "look again",
            ],
        )
        .success();
    let stdout = String::from_utf8_lossy(&text_assert.get_output().stdout);
    assert!(
        stdout.contains("routing: chose fake-beta"),
        "expected routing line in stdout: {stdout}"
    );
}
