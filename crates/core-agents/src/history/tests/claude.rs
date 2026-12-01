//! Claude Code's logs: `projects/<folder>/<session>.jsonl`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use massorca_protocol::methods::history::Role;
use serde_json::json;

use super::{SESSION, T0, T1, T2, home, millis, reply, user, write_lines};
use crate::history;

fn project_log(root: &Path, folder: &str) -> PathBuf {
    root.join("projects")
        .join(folder)
        .join(format!("{SESSION}.jsonl"))
}

fn texts(messages: &[massorca_protocol::methods::history::Message]) -> Vec<String> {
    messages
        .iter()
        .map(|message| message.text.clone())
        .collect()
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
    let homes = [home("claude", "default", root.path())];

    let listed = history::list(&homes, None);

    let conversation = &listed.conversations[0];
    assert_eq!(conversation.message_count, 2);
    assert_eq!(conversation.title.as_deref(), Some("first prompt"));
    let shown = history::show(&homes, &conversation.id, 0, 10).unwrap();
    assert_eq!(texts(&shown.messages), ["first prompt", "answer"]);
    assert_eq!(shown.messages[0].role, Role::User);
    assert_eq!(shown.messages[1].role, Role::Assistant);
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
fn show_reads_one_page_at_a_time_and_says_where_the_next_begins() {
    let root = tempfile::tempdir().unwrap();
    let lines: Vec<_> = (0..5)
        .flat_map(|i| {
            [
                user(T0, &format!("q{i}"), "/w"),
                reply(T1, &format!("a{i}")),
            ]
        })
        .collect();
    write_lines(&project_log(root.path(), "-w"), &lines);
    let homes = [home("claude", "default", root.path())];
    let id = format!("claude/default/{SESSION}");

    let first = history::show(&homes, &id, 0, 3).unwrap();
    assert_eq!(texts(&first.messages), ["q0", "a0", "q1"]);
    assert_eq!(first.total_messages, 10);
    assert_eq!(first.next_offset, Some(3));
    assert!(first.complete);

    let rest = history::show(&homes, &id, 3, 50).unwrap();
    assert_eq!(
        texts(&rest.messages),
        ["a1", "q2", "a2", "q3", "a3", "q4", "a4"]
    );
    assert_eq!(rest.next_offset, None);

    let past = history::show(&homes, &id, 99, 10).unwrap();
    assert!(past.messages.is_empty());
    assert_eq!(past.next_offset, None);
}

#[test]
fn show_cuts_a_long_message_to_the_message_bound_on_a_character_boundary() {
    let root = tempfile::tempdir().unwrap();
    let long = "é".repeat(20_000);
    write_lines(&project_log(root.path(), "-w"), &[user(T0, &long, "/w")]);
    let homes = [home("claude", "default", root.path())];

    let shown = history::show(&homes, &format!("claude/default/{SESSION}"), 0, 10).unwrap();

    let message = &shown.messages[0];
    assert!(message.truncated);
    assert!(message.text.len() <= history::MAX_MESSAGE_BYTES);
    assert!(message.text.chars().all(|c| c == 'é'));
}

#[test]
fn show_of_an_unknown_or_malformed_id_is_none() {
    let root = tempfile::tempdir().unwrap();
    write_lines(&project_log(root.path(), "-w"), &[user(T0, "x", "/w")]);
    let homes = [home("claude", "default", root.path())];
    for id in [
        "claude/default/missing",
        "claude/default/../../etc",
        "codex/default/SESSION",
        "claude/other/SESSION",
        "claude/default",
        "claude//x",
        "",
    ] {
        assert!(history::show(&homes, id, 0, 10).is_none(), "{id}");
    }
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

#[test]
fn a_linked_folder_inside_projects_is_skipped() {
    let home_root = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    write_lines(
        &elsewhere.path().join(format!("{SESSION}.jsonl")),
        &[user(T0, "outside", "/w"), reply(T1, "y")],
    );
    let projects = home_root.path().join("projects");
    fs::create_dir_all(&projects).unwrap();
    let inner = projects.join("-linked");
    #[cfg(windows)]
    junction::create(elsewhere.path(), &inner).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(elsewhere.path(), &inner).unwrap();

    let listed = history::list(&[home("claude", "default", home_root.path())], None);

    assert!(listed.conversations.is_empty());
}
