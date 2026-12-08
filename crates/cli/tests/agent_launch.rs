//! End-to-end CLI tests for `massorca agent launch` (capability `agent-launch/1`, decision 0250)
//! using `massorca-fake-agent`. Never spawns real vendor CLIs.

mod harness;

use std::path::PathBuf;

use harness::{Sandbox, eventually, git_repo, single_document, stdout_text, with_json};
use predicates::str::contains;
use serde_json::{Value, json};

const TEST_CHAT_KINDS_ENV: &str = "MASSORCA_TEST_CHAT_KINDS";
const GO_FILE_ENV: &str = "FAKE_CHAT_GO_FILE";
const VENDOR_HOME_ENV: [&str; 3] = ["CLAUDE_CONFIG_DIR", "CODEX_HOME", "PI_CODING_AGENT_DIR"];

fn fake_kind() -> Value {
    json!({
        "id": "fake",
        "name": "Fake agent",
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
        "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
        "resume": ["--resume", "{ref}"],
        "status": {
            "mechanism": "env-command",
            "events": { "start": "idle", "prompt": "working", "stop": "done", "fail": "done:failure" },
            "result_field": "result"
        }
    })
}

fn write_kind(sandbox: &Sandbox, file: &str, kind: &Value) {
    let dir = sandbox.profile_dir("default").join("agents").join("kinds");
    sandbox.prepare_profile("default");
    std::fs::create_dir_all(&dir).expect("create kinds dir");
    std::fs::write(dir.join(file), kind.to_string()).expect("write kind file");
}

fn setup_sandbox() -> (Sandbox, String) {
    let sandbox = Sandbox::new();
    write_kind(&sandbox, "fake.json", &fake_kind());

    let notes = sandbox.home().join("notes");
    std::fs::create_dir_all(&notes).expect("create notes folder");
    let notes_text = notes.to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &["project", "add", notes_text.as_str(), "--folder"],
    );
    let created = sandbox.json_ok("default", &["workspace", "create", "notes", "main"]);
    let ws_id = created["id"].as_str().expect("workspace id").to_owned();

    let repo = sandbox.home().join("repo");
    git_repo(&repo);
    let repo_text = repo.to_string_lossy().into_owned();
    let ws_root = sandbox.home().join("ws");
    let ws_root_text = ws_root.to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &[
            "project",
            "add",
            repo_text.as_str(),
            "--workspaces-root",
            ws_root_text.as_str(),
        ],
    );

    (sandbox, ws_id)
}

fn wait_for_line(sandbox: &Sandbox, terminal: &str, line: &str) {
    eventually(&format!("`{line}` on the agent's screen"), || {
        let screen = sandbox.json_ok("default", &["terminal", "screen", terminal]);
        screen["lines"]
            .as_array()
            .is_some_and(|lines| {
                lines
                    .iter()
                    .any(|shown| shown.as_str().map(str::trim) == Some(line))
            })
            .then_some(())
    });
}

fn error_code(sandbox: &Sandbox, args: &[&str]) -> String {
    let outcome = sandbox.run("default", &with_json(args)).failure();
    let doc = single_document(&outcome);
    assert_eq!(doc["ok"], false, "{doc}");
    doc["error"]["code"]
        .as_str()
        .expect("error code")
        .to_owned()
}

#[test]
fn launch_on_existing_workspace_prints_receipt_and_runs_fake_agent() {
    let (sandbox, ws_id) = setup_sandbox();

    let text_out = sandbox
        .run(
            "default",
            &[
                "agent",
                "launch",
                "fake",
                "--workspace",
                "main",
                "--prompt",
                "hello existing",
                "--title",
                "launch-existing",
            ],
        )
        .success();
    let stdout = stdout_text(&text_out);
    assert!(stdout.contains("placement: existing (main,"), "{stdout}");
    assert!(stdout.contains("launch mode: terminal"), "{stdout}");
    assert!(
        stdout.contains("delivery: handed_to_terminal (14 bytes;"),
        "{stdout}"
    );

    let listed = sandbox.json_ok("default", &["agent", "list", "--workspace", "main"]);
    let session = &listed["sessions"][0];
    let session_id = session["id"].as_str().expect("session id").to_owned();
    let terminal = session["terminal_id"]
        .as_str()
        .expect("terminal id")
        .to_owned();
    assert_eq!(session["workspace_id"], ws_id);
    assert_eq!(session["title"], "launch-existing");
    wait_for_line(&sandbox, &terminal, "fake-agent: done hello existing");

    sandbox.json_ok("default", &["agent", "stop", &session_id, "--force"]);
}

#[test]
fn launch_creates_worktree_and_replays_idempotently() {
    let (sandbox, _) = setup_sandbox();

    let receipt = sandbox.json_ok(
        "default",
        &[
            "agent",
            "launch",
            "fake",
            "--project",
            "repo",
            "--name",
            "feat-launch",
            "--branch",
            "feat-launch",
            "--prompt",
            "build feature",
            "--request-id",
            "req-wt-1",
        ],
    );
    assert_eq!(receipt["placement"]["kind"], "created", "{receipt}");
    assert_eq!(receipt["placement"]["workspace_name"], "feat-launch");
    assert_eq!(receipt["placement"]["workspace_kind"], "worktree");
    assert_eq!(receipt["placement"]["branch"], "feat-launch");
    assert_eq!(receipt["mode"]["actual"], "terminal");
    assert_eq!(receipt["delivery"]["status"], "handed_to_terminal");
    assert_eq!(receipt["delivery"]["bytes"], 13);
    assert!(receipt["replayed"].is_null() || receipt["replayed"] == false);

    let session_id = receipt["session"]["id"].as_str().expect("session id");
    let terminal = receipt["session"]["terminal_id"]
        .as_str()
        .expect("terminal id");
    wait_for_line(&sandbox, terminal, "fake-agent: done build feature");

    let replay = sandbox.json_ok(
        "default",
        &[
            "agent",
            "launch",
            "fake",
            "--project",
            "repo",
            "--name",
            "feat-launch",
            "--branch",
            "feat-launch",
            "--prompt",
            "build feature",
            "--request-id",
            "req-wt-1",
        ],
    );
    assert_eq!(replay["replayed"], true, "{replay}");
    assert_eq!(replay["session"]["id"], session_id);
    assert_eq!(replay["delivery"]["status"], "unconfirmed");

    sandbox.json_ok("default", &["agent", "stop", session_id, "--force"]);
}

#[test]
fn launch_find_or_create_and_auto_fallback_and_no_project_conversation() {
    let (sandbox, _) = setup_sandbox();

    // 1. Find-or-create with --create-if-missing creates on first call, reuses on second.
    let first = sandbox.json_ok(
        "default",
        &[
            "agent",
            "launch",
            "fake",
            "--project",
            "repo",
            "--workspace",
            "reusable",
            "--create-if-missing",
        ],
    );
    assert_eq!(first["placement"]["kind"], "created", "{first}");
    let first_session = first["session"]["id"].as_str().expect("session id");
    let first_ws = first["placement"]["workspace_id"]
        .as_str()
        .expect("workspace id");
    sandbox.json_ok("default", &["agent", "stop", first_session, "--force"]);

    let second = sandbox.json_ok(
        "default",
        &[
            "agent",
            "launch",
            "fake",
            "--project",
            "repo",
            "--workspace",
            "reusable",
            "--create-if-missing",
        ],
    );
    assert_eq!(second["placement"]["kind"], "existing", "{second}");
    assert_eq!(second["placement"]["reused"], true);
    assert_eq!(second["placement"]["workspace_id"], first_ws);
    let second_session = second["session"]["id"].as_str().expect("session id");
    sandbox.json_ok("default", &["agent", "stop", second_session, "--force"]);

    // 2. --surface auto falls back to terminal for terminal-only fake kind; --chat without --fallback refuses.
    let auto = sandbox.json_ok(
        "default",
        &[
            "agent",
            "launch",
            "fake",
            "--workspace",
            "main",
            "--surface",
            "auto",
        ],
    );
    assert_eq!(auto["mode"]["preferred"], "auto");
    assert_eq!(auto["mode"]["actual"], "terminal");
    assert_eq!(auto["mode"]["fallback"], true);
    assert_eq!(auto["mode"]["reason_code"], "chat_unsupported");
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "stop",
            auto["session"]["id"].as_str().expect("id"),
            "--force",
        ],
    );

    assert_eq!(
        error_code(
            &sandbox,
            &["agent", "launch", "fake", "--workspace", "main", "--chat"]
        ),
        "agent.chat_unsupported"
    );

    // 3. No workspace & no project creates a conversation placement.
    let conv = sandbox.json_ok(
        "default",
        &["agent", "launch", "fake", "--prompt", "conversation prompt"],
    );
    assert_eq!(conv["placement"]["kind"], "conversation", "{conv}");
    assert!(conv["placement"]["project_id"].is_null());
    assert_eq!(conv["delivery"]["status"], "handed_to_terminal");
    let conv_term = conv["session"]["terminal_id"].as_str().expect("terminal");
    wait_for_line(&sandbox, conv_term, "fake-agent: done conversation prompt");
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "stop",
            conv["session"]["id"].as_str().expect("id"),
            "--force",
        ],
    );
}

#[test]
fn launch_chat_mode_with_fakechat_delivers_opening_message() {
    let sandbox = Sandbox::new();
    let user = sandbox.home().join("user");
    for (name, folder) in [
        ("HOME", ""),
        ("USERPROFILE", ""),
        ("APPDATA", "AppData/Roaming"),
        ("LOCALAPPDATA", "AppData/Local"),
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_DATA_HOME", ".local/share"),
        ("XDG_STATE_HOME", ".local/state"),
        ("XDG_CACHE_HOME", ".cache"),
    ] {
        let path = user.join(folder);
        std::fs::create_dir_all(&path).expect("private dir");
        sandbox.set_env(name, &path.to_string_lossy());
    }
    sandbox.set_env(TEST_CHAT_KINDS_ENV, "fakechat");
    let go: PathBuf = sandbox.home().join("chat-go");
    sandbox.set_env(GO_FILE_ENV, &go.to_string_lossy());
    write_kind(
        &sandbox,
        "fakechat.json",
        &json!({
            "id": "fakechat",
            "name": "Fake chat",
            "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
            "prompt": { "mode": "none" }
        }),
    );

    let notes = sandbox.home().join("notes");
    std::fs::create_dir_all(&notes).expect("create notes");
    let notes_text = notes.to_string_lossy().into_owned();
    let add_args = with_json(&["project", "add", notes_text.as_str(), "--folder"]);
    let mut cmd = sandbox.command("default");
    cmd.args(&add_args);
    for name in VENDOR_HOME_ENV {
        cmd.env_remove(name);
    }
    sandbox
        .run_prepared("default", &add_args, &mut cmd)
        .success();
    sandbox.json_ok("default", &["workspace", "create", "notes", "main"]);

    let launched = sandbox.json_ok(
        "default",
        &[
            "agent",
            "launch",
            "fakechat",
            "--workspace",
            "main",
            "--surface",
            "auto",
            "--prompt",
            "hello structured chat",
        ],
    );
    assert_eq!(launched["mode"]["preferred"], "auto");
    assert_eq!(launched["mode"]["actual"], "chat");
    assert!(launched["mode"]["fallback"].is_null() || launched["mode"]["fallback"] == false);
    assert_eq!(launched["delivery"]["status"], "sent_to_chat");
    assert_eq!(launched["delivery"]["bytes"], 21);
    assert_eq!(launched["session"]["run"], "chat");

    sandbox
        .run("default", &["agent", "launch", "--help"])
        .success()
        .stdout(contains("--surface"))
        .stdout(contains("--create-if-missing"));

    sandbox.json_ok(
        "default",
        &[
            "agent",
            "stop",
            launched["session"]["id"].as_str().expect("id"),
            "--force",
        ],
    );
}
