//! `massorca history import <id> --workspace <ws>` (decision 0246, HIST-18):
//! imports Claude Code and Codex conversations into a MassOrca workspace journal,
//! deduplicates by `(workspace_id, imported_from)`, supports `agent list`, `agent.chat.history`,
//! and `agent resume`, and leaves vendor `.jsonl` logs untouched on `agent forget`.

mod chat_claude_support;
mod harness;

use std::fs;
use std::path::Path;

use chat_claude_support::{
    FAKE_AGENT, Logs, VENDOR_HOME_ENV, await_input, connect, result, runtime, write_script,
};
use harness::Sandbox;
use massorca_process::test_executable::copy_executable;
use massorca_protocol::methods::chat::{self, ChatHistoryPage, ChatHistoryParams, ChatItemBody};
use serde_json::{Value, json};

const CLAUDE_SESSION: &str = "0195c0de-0000-7000-8000-0000000000f1";
const CODEX_THREAD: &str = "0195c0de-0000-7000-8000-0000000000f2";
const CODEX_ROLLOUT: &str = "rollout-2026-11-27T10-00-00-0195c0de-0000-7000-8000-0000000000f3";

fn write_lines(path: &Path, lines: &[Value]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(path, text).unwrap();
}

fn setup_sandbox_with_vendors() -> (Sandbox, std::path::PathBuf, std::path::PathBuf, Logs) {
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
        fs::create_dir_all(&path).unwrap();
        sandbox.set_env(name, &path.to_string_lossy());
    }

    let vendors = sandbox.home().join("vendors");
    let claude_dir = vendors.join("claude");
    let codex_dir = vendors.join("codex");

    let claude_log = claude_dir
        .join("projects/-work-app")
        .join(format!("{CLAUDE_SESSION}.jsonl"));
    write_lines(
        &claude_log,
        &[
            json!({
                "type": "user",
                "cwd": "/work/app",
                "timestamp": "2026-11-27T10:00:00Z",
                "message": { "role": "user", "content": "Build login flow" }
            }),
            json!({
                "type": "assistant",
                "timestamp": "2026-11-27T10:01:00Z",
                "message": { "role": "assistant", "content": [{ "type": "text", "text": "Implemented login flow." }] }
            }),
        ],
    );

    let codex_log = codex_dir
        .join("sessions/2026/11/27")
        .join(format!("{CODEX_ROLLOUT}.jsonl"));
    write_lines(
        &codex_log,
        &[
            json!({
                "timestamp": "2026-11-27T10:00:00Z",
                "type": "session_meta",
                "payload": { "id": CODEX_THREAD, "cwd": "/work/api" }
            }),
            json!({
                "timestamp": "2026-11-27T10:00:01Z",
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{ "type": "input_text", "text": "<environment_context>\n  <cwd>/work/api</cwd>\n</environment_context>" }]
                }
            }),
            json!({
                "timestamp": "2026-11-27T10:00:02Z",
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{ "type": "input_text", "text": "Fix retry backoff" }]
                }
            }),
            json!({
                "timestamp": "2026-11-27T10:00:05Z",
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": "Fixed exponential backoff." }]
                }
            }),
        ],
    );

    let bin = sandbox.home().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let fake_claude = bin.join(format!("claude{}", std::env::consts::EXE_SUFFIX));
    copy_executable(FAKE_AGENT, &fake_claude).unwrap();
    let path_env = match std::env::var_os("PATH") {
        Some(existing) => {
            let mut entries = vec![bin];
            entries.extend(std::env::split_paths(&existing));
            std::env::join_paths(entries)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        }
        None => bin.to_string_lossy().into_owned(),
    };

    let scripts = sandbox.home().join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    let resume_script = scripts.join("resumed.jsonl");
    write_script(&resume_script, &[await_input("user"), result(true)]);
    let logs = Logs {
        stdin: scripts.join("stdin.log"),
        args: scripts.join("args.log"),
    };

    sandbox.set_env("PATH", &path_env);
    sandbox.set_env("MASSORCA_SKILL_HOME", &user.to_string_lossy());
    sandbox.set_env("CLAUDE_CONFIG_DIR", &claude_dir.to_string_lossy());
    sandbox.set_env("CODEX_HOME", &codex_dir.to_string_lossy());
    sandbox.set_env("MASSORCA_TEST_VERSION_PROBE_ALLOW", FAKE_AGENT);
    sandbox.set_env(
        "FAKE_CLAUDE_RESUME_SCRIPT",
        &resume_script.to_string_lossy(),
    );
    sandbox.set_env("FAKE_CLAUDE_STDIN_LOG", &logs.stdin.to_string_lossy());
    sandbox.set_env("FAKE_CLAUDE_ARGS_LOG", &logs.args.to_string_lossy());
    sandbox.prepare_profile("default");

    let repo = sandbox.home().join("app");
    fs::create_dir_all(&repo).unwrap();
    let repo_text = repo.to_string_lossy().into_owned();
    let mut cmd = sandbox.command("default");
    let args = harness::with_json(&["project", "add", &repo_text, "--folder"]);
    cmd.args(&args);
    for name in VENDOR_HOME_ENV {
        // Keep CLAUDE_CONFIG_DIR and CODEX_HOME set on the first service start.
        if name == "PI_CODING_AGENT_DIR" {
            cmd.env_remove(name);
        }
    }
    sandbox.run_prepared("default", &args, &mut cmd).success();
    sandbox.json_ok("default", &["workspace", "create", "app", "main"]);
    (sandbox, claude_log, codex_log, logs)
}

#[test]
fn imports_claude_and_codex_deduplicates_resumes_and_forgets_without_touching_vendor_logs() {
    let (sandbox, claude_log, codex_log, logs) = setup_sandbox_with_vendors();
    let claude_before = fs::read(&claude_log).unwrap();
    let codex_before = fs::read(&codex_log).unwrap();

    // 1. Discover both via history list.
    let listed = sandbox.json_ok("default", &["history", "list"]);
    let ids: Vec<&str> = listed["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 2, "{listed}");
    let claude_hist_id = format!("claude/default/{CLAUDE_SESSION}");
    let codex_hist_id = format!("codex/default/{CODEX_ROLLOUT}");
    assert!(ids.contains(&claude_hist_id.as_str()));
    assert!(ids.contains(&codex_hist_id.as_str()));

    // 2. Import Claude session into workspace `main`.
    let imported_claude = sandbox.json_ok(
        "default",
        &["history", "import", &claude_hist_id, "--workspace", "main"],
    );
    assert_eq!(
        imported_claude["already_imported"], false,
        "{imported_claude}"
    );
    assert_eq!(imported_claude["imported_messages"], 2, "{imported_claude}");
    assert_eq!(imported_claude["complete"], true, "{imported_claude}");
    let claude_session_id = imported_claude["session"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(imported_claude["session"]["kind"], "claude");
    assert_eq!(imported_claude["session"]["run"], "chat");
    assert_eq!(imported_claude["session"]["agent_ref"], CLAUDE_SESSION);
    assert_eq!(imported_claude["session"]["execution"]["state"], "exited");
    assert_eq!(imported_claude["session"]["title"], "Build login flow");

    // 3. Idempotent re-import into same workspace returns existing session without duplicating.
    let reimported = sandbox.json_ok(
        "default",
        &["history", "import", &claude_hist_id, "--workspace", "main"],
    );
    assert_eq!(reimported["already_imported"], true, "{reimported}");
    assert_eq!(reimported["session"]["id"], claude_session_id);

    // 4. Import Codex session into workspace `main` and check agent_ref == session_meta.payload.id.
    let imported_codex = sandbox.json_ok(
        "default",
        &["history", "import", &codex_hist_id, "--workspace", "main"],
    );
    assert_eq!(
        imported_codex["already_imported"], false,
        "{imported_codex}"
    );
    assert_eq!(imported_codex["imported_messages"], 2, "{imported_codex}");
    let codex_session_id = imported_codex["session"]["id"].as_str().unwrap().to_owned();
    assert_eq!(imported_codex["session"]["kind"], "codex");
    assert_eq!(imported_codex["session"]["agent_ref"], CODEX_THREAD);
    assert_eq!(imported_codex["session"]["title"], "Fix retry backoff");

    // 5. `agent list` shows exactly the 2 imported sessions.
    let agents = sandbox.json_ok("default", &["agent", "list", "--workspace", "main"]);
    let listed_ids: Vec<&str> = agents["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|session| session["id"].as_str().unwrap())
        .collect();
    assert_eq!(listed_ids.len(), 2, "{agents}");
    assert!(listed_ids.contains(&claude_session_id.as_str()));
    assert!(listed_ids.contains(&codex_session_id.as_str()));

    // 6. `agent.chat.history` returns the copied turns for both sessions.
    runtime().block_on(async {
        let client = connect(sandbox.home()).await;
        let page: ChatHistoryPage = client
            .call(
                chat::HISTORY,
                &ChatHistoryParams {
                    session: claude_session_id.clone(),
                    before: None,
                    limit: None,
                },
            )
            .await
            .unwrap();
        let texts: Vec<String> = page
            .items
            .iter()
            .filter_map(|item| match &item.body {
                ChatItemBody::UserMessage { text } => Some(format!("user:{text}")),
                ChatItemBody::AssistantMessage { text, .. } => Some(format!("assistant:{text}")),
                _ => None,
            })
            .collect();
        assert_eq!(
            texts,
            ["user:Build login flow", "assistant:Implemented login flow."]
        );

        let codex_page: ChatHistoryPage = client
            .call(
                chat::HISTORY,
                &ChatHistoryParams {
                    session: codex_session_id.clone(),
                    before: None,
                    limit: None,
                },
            )
            .await
            .unwrap();
        let codex_texts: Vec<String> = codex_page
            .items
            .iter()
            .filter_map(|item| match &item.body {
                ChatItemBody::UserMessage { text } => Some(format!("user:{text}")),
                ChatItemBody::AssistantMessage { text, .. } => Some(format!("assistant:{text}")),
                _ => None,
            })
            .collect();
        assert_eq!(
            codex_texts,
            [
                "user:Fix retry backoff",
                "assistant:Fixed exponential backoff."
            ]
        );
    });

    // 7. `agent resume` on the imported Claude session passes `--resume <CLAUDE_SESSION>`.
    sandbox.json_ok(
        "default",
        &["extension", "install", "catalogue:massorca.claude", "--yes"],
    );
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "settings",
            "set",
            "claude",
            "--program",
            FAKE_AGENT,
        ],
    );
    let resumed = sandbox.json_ok("default", &["agent", "resume", &claude_session_id]);
    assert_eq!(resumed["run"], "chat", "{resumed}");
    assert_eq!(resumed["agent_ref"], CLAUDE_SESSION);
    let runs = logs.runs();
    assert_eq!(runs.len(), 1, "{runs:?}");
    let pos = runs[0].iter().position(|arg| arg == "--resume").unwrap();
    assert_eq!(runs[0][pos + 1], CLAUDE_SESSION);

    sandbox.json_ok("default", &["agent", "stop", &claude_session_id]);

    // 8. `agent forget` deletes MassOrca's sessions while vendor `.jsonl` logs stay untouched.
    sandbox.json_ok("default", &["agent", "forget", &claude_session_id]);
    sandbox.json_ok("default", &["agent", "forget", &codex_session_id]);
    let after_forget = sandbox.json_ok("default", &["agent", "list", "--workspace", "main"]);
    assert_eq!(after_forget["sessions"].as_array().unwrap().len(), 0);
    assert_eq!(fs::read(&claude_log).unwrap(), claude_before);
    assert_eq!(fs::read(&codex_log).unwrap(), codex_before);
}

fn json_err(sandbox: &Sandbox, args: &[&str]) -> Value {
    let assert = sandbox.run("default", &harness::with_json(args)).failure();
    harness::single_document(&assert)
}

#[test]
fn import_refuses_unknown_history_or_workspace() {
    let (sandbox, _, _, _) = setup_sandbox_with_vendors();

    let missing_hist = json_err(
        &sandbox,
        &[
            "history",
            "import",
            "claude/default/does-not-exist",
            "--workspace",
            "main",
        ],
    );
    assert_eq!(
        missing_hist["error"]["code"], "history.not_found",
        "{missing_hist}"
    );

    let missing_ws = json_err(
        &sandbox,
        &[
            "history",
            "import",
            &format!("claude/default/{CLAUDE_SESSION}"),
            "--workspace",
            "no-such-ws",
        ],
    );
    assert_eq!(
        missing_ws["error"]["code"], "workspace.not_found",
        "{missing_ws}"
    );
}
