//! `massorca history list` and `show` against a service started on a throwaway profile. The vendor folders and the user's
//! home are temporary folders with fake logs, reached through the environment, so no read reaches a real folder.

mod harness;

use std::fs;
use std::path::Path;

use harness::Sandbox;
use serde_json::{Value, json};

const SESSION: &str = "0195c0de-0000-7000-8000-0000000000e1";
const ROLLOUT: &str = "rollout-2026-11-27T10-00-00-0195c0de-0000-7000-8000-0000000000e2";

fn write_lines(path: &Path, lines: &[Value]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(path, text).unwrap();
}

#[test]
fn history_lists_and_shows_the_vendor_logs_through_an_autostarted_service() {
    let sandbox = Sandbox::new();
    let vendors = tempfile::tempdir().unwrap();
    let claude = vendors.path().join("claude");
    let codex = vendors.path().join("codex");
    write_lines(
        &claude
            .join("projects/-work-app")
            .join(format!("{SESSION}.jsonl")),
        &[
            json!({ "type": "user", "cwd": "/work/app", "timestamp": "2026-11-27T10:00:00Z",
                    "message": { "role": "user", "content": "Add a login page" } }),
            json!({ "type": "assistant", "timestamp": "2026-11-27T10:01:00Z",
                    "message": { "role": "assistant", "content": [{ "type": "text", "text": "Done." }] } }),
        ],
    );
    write_lines(
        &codex
            .join("sessions/2026/11/27")
            .join(format!("{ROLLOUT}.jsonl")),
        &[
            json!({ "timestamp": "2026-11-27T10:00:00Z", "type": "session_meta",
                    "payload": { "id": SESSION, "cwd": "/work/api" } }),
            json!({ "timestamp": "2026-11-27T10:00:01Z", "type": "response_item",
                    "payload": { "type": "message", "role": "user",
                                 "content": [{ "type": "input_text", "text": "Fix the retry loop" }] } }),
        ],
    );
    sandbox.set_env(
        "MASSORCA_SKILL_HOME",
        &vendors.path().join("user").to_string_lossy(),
    );
    sandbox.set_env("CLAUDE_CONFIG_DIR", &claude.to_string_lossy());
    sandbox.set_env("CODEX_HOME", &codex.to_string_lossy());
    sandbox.prepare_profile("default");

    let listed = sandbox.json_ok("default", &["history", "list"]);
    let ids: Vec<&str> = listed["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|conversation| conversation["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            format!("claude/default/{SESSION}"),
            format!("codex/default/{ROLLOUT}"),
        ]
    );

    let shown = sandbox.json_ok(
        "default",
        &[
            "history",
            "show",
            &format!("claude/default/{SESSION}"),
            "--limit",
            "1",
        ],
    );
    assert_eq!(shown["messages"][0]["text"], "Add a login page");
    assert_eq!(shown["next_offset"], 1);

    let text = sandbox.run("default", &["history", "list"]);
    let stdout = String::from_utf8_lossy(&text.get_output().stdout).into_owned();
    assert!(
        stdout.contains("Fix the retry loop") || stdout.contains("Add a login page"),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("claude/default/{SESSION}")),
        "{stdout}"
    );
}
