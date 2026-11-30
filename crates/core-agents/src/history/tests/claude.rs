//! Claude Code's logs: `projects/<folder>/<session>.jsonl`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::json;

use super::{SESSION, T0, T1, T2, home, millis, reply, user, write_lines};
use crate::history;

fn project_log(root: &Path, folder: &str) -> PathBuf {
    root.join("projects")
        .join(folder)
        .join(format!("{SESSION}.jsonl"))
}

#[test]
fn claude_lists_top_level_conversations_with_title_count_and_times() {
    let root = tempfile::tempdir().unwrap();
    write_lines(
        &project_log(root.path(), "-work-app"),
        &[
            user(T0, "Add a login page", "/work/app"),
            reply(T1, "Done, see login.tsx"),
        ],
    );
    // A subagent's log sits under the session and is not a conversation of its own.
    write_lines(
        &root
            .path()
            .join("projects/-work-app")
            .join(SESSION)
            .join("subagents/agent-1.jsonl"),
        &[user(T0, "inner prompt", "/work/app")],
    );
    fs::write(
        root.path().join("projects/-work-app/notes.txt"),
        "not a log",
    )
    .unwrap();

    let listed = history::list(&[home("claude", "default", root.path())], Some("claude"));

    assert!(!listed.truncated);
    assert_eq!(listed.conversations.len(), 1);
    let conversation = &listed.conversations[0];
    assert_eq!(conversation.id, format!("claude/default/{SESSION}"));
    assert_eq!(conversation.kind, "claude");
    assert_eq!(conversation.home, "default");
    assert_eq!(conversation.title.as_deref(), Some("Add a login page"));
    assert_eq!(conversation.project.as_deref(), Some("/work/app"));
    assert_eq!(conversation.message_count, 2);
    assert_eq!(conversation.started_at_ms, Some(millis(T0)));
    assert_eq!(conversation.updated_at_ms, Some(millis(T1)));
}

#[test]
fn claude_counts_prompts_and_replies_but_not_meta_sidechain_or_tool_lines() {
    let root = tempfile::tempdir().unwrap();
    let log = project_log(root.path(), "-w");
    write_lines(
        &log,
        &[
            json!({ "type": "user", "isMeta": true, "timestamp": T0, "cwd": "/w",
                    "message": { "role": "user", "content": "Caveat: local commands" } }),
            user(T0, "first prompt", "/w"),
            json!({ "type": "assistant", "isSidechain": true, "timestamp": T0,
                    "message": { "role": "assistant", "content": [{ "type": "text", "text": "side chat" }] } }),
            json!({ "type": "user", "timestamp": T1,
                    "message": { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": "ok" }] } }),
            json!({ "type": "assistant", "timestamp": T1,
                    "message": { "role": "assistant", "content": [{ "type": "tool_use", "id": "t1", "name": "Bash", "input": {} }] } }),
            reply(T2, "answer"),
        ],
    );
    // A line a log still being written can end in is not JSON and is skipped.
    let mut file = fs::OpenOptions::new().append(true).open(&log).unwrap();
    writeln!(file, "{{\"type\":\"user\"").unwrap();

    let listed = history::list(&[home("claude", "default", root.path())], None);

    let conversation = &listed.conversations[0];
    assert_eq!(conversation.message_count, 2);
    assert_eq!(conversation.title.as_deref(), Some("first prompt"));
}

#[test]
fn claude_title_is_the_summary_the_cli_wrote() {
    let root = tempfile::tempdir().unwrap();
    write_lines(
        &project_log(root.path(), "-w"),
        &[
            json!({ "type": "summary", "summary": "Login page work", "leafUuid": "u1" }),
            user(T0, "first prompt", "/w"),
            reply(T1, "ok"),
        ],
    );

    let listed = history::list(&[home("claude", "default", root.path())], None);

    assert_eq!(
        listed.conversations[0].title.as_deref(),
        Some("Login page work")
    );
}

#[test]
fn a_log_without_messages_is_not_listed() {
    let root = tempfile::tempdir().unwrap();
    write_lines(
        &project_log(root.path(), "-w"),
        &[json!({ "type": "summary", "summary": "Nothing said" })],
    );

    let listed = history::list(&[home("claude", "default", root.path())], None);

    assert!(listed.conversations.is_empty());
}

#[test]
fn the_title_is_the_first_line_of_the_first_prompt_cut_short() {
    let root = tempfile::tempdir().unwrap();
    let prompt = format!("{}\nsecond line", "a".repeat(300));
    write_lines(
        &project_log(root.path(), "-w"),
        &[user(T0, &prompt, "/w"), reply(T1, "ok")],
    );

    let listed = history::list(&[home("claude", "default", root.path())], None);

    let title = listed.conversations[0].title.clone().unwrap();
    assert!(title.chars().count() <= 120, "{title}");
    assert!(title.starts_with("aaaa") && !title.contains('\n'));
}

#[test]
fn a_linked_projects_folder_lists_nothing() {
    let home_root = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    write_lines(
        &elsewhere.path().join("-w").join(format!("{SESSION}.jsonl")),
        &[user(T0, "x", "/w"), reply(T1, "y")],
    );
    let root = home_root.path().join("projects");
    #[cfg(windows)]
    junction::create(elsewhere.path(), &root).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(elsewhere.path(), &root).unwrap();

    let listed = history::list(&[home("claude", "default", home_root.path())], None);

    assert!(listed.conversations.is_empty());
}
