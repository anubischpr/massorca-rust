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

/// A service a test starts reads no real folder: the harness removes the vendor folder overrides and points the user home
/// at an empty folder of the test's own, which on Windows is the only thing that keeps it off the real home.
#[test]
fn a_history_command_under_the_harness_sees_an_empty_fake_home() {
    let sandbox = Sandbox::new();
    sandbox.prepare_profile("default");
    let command = sandbox.command("default");
    let env: Vec<(String, Option<String>)> = command
        .get_envs()
        .map(|(name, value)| {
            (
                name.to_string_lossy().into_owned(),
                value.map(|value| value.to_string_lossy().into_owned()),
            )
        })
        .collect();
    for name in ["CLAUDE_CONFIG_DIR", "CODEX_HOME"] {
        assert!(env.contains(&(name.to_owned(), None)), "{name} is removed");
    }
    let user_home = env
        .iter()
        .find(|(name, _)| name == "MASSORCA_SKILL_HOME")
        .and_then(|(_, value)| value.clone())
        .expect("the harness sets the user home");
    assert!(
        Path::new(&user_home).starts_with(sandbox.home()),
        "the user home is inside the test's home"
    );

    let listed = sandbox.json_ok("default", &["history", "list"]);

    assert_eq!(listed["conversations"], json!([]));
}

/// Commands under the harness keep temporary files in the test's own home: the shared system temporary folder refused
/// files under load. A program the command spawns inherits the same folders.
#[test]
fn a_program_spawned_under_the_harness_sees_temporary_folders_in_the_test_home() {
    let sandbox = Sandbox::new();
    sandbox.prepare_profile("default");
    let harness_command = sandbox.command("default");
    let temp = sandbox.home().join(harness::TEST_TEMP);

    #[cfg(windows)]
    let mut probe = {
        let mut probe = massorca_process::command("cmd");
        probe.args(["/D", "/C", "set", "T"]);
        probe
    };
    #[cfg(unix)]
    let mut probe = {
        let mut probe = massorca_process::command("sh");
        probe.args([
            "-c",
            r#"printf '%s\n' "TEMP=$TEMP" "TMP=$TMP" "TMPDIR=$TMPDIR""#,
        ]);
        probe
    };
    for (name, value) in harness_command.get_envs() {
        match value {
            Some(value) => probe.env(name, value),
            None => probe.env_remove(name),
        };
    }
    let output = probe.output().expect("the probe runs");
    let printed = String::from_utf8_lossy(&output.stdout);

    assert!(temp.is_dir(), "the harness creates {}", temp.display());
    for name in ["TEMP", "TMP", "TMPDIR"] {
        let line = format!("{name}={}", temp.display());
        assert!(
            printed.lines().any(|printed| printed == line),
            "{line} in {printed}"
        );
    }
}
