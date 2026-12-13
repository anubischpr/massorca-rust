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

#[test]
fn claude_prefers_latest_custom_title_over_summary_and_prompt() {
    let root = tempfile::tempdir().unwrap();
    let log = project_log(root.path(), "-work-app");
    write_lines(
        &log,
        &[
            json!({ "type": "summary", "summary": "Old summary", "leafUuid": "u1" }),
            user(T0, "First prompt", "/work/app"),
            json!({ "type": "custom-title", "customTitle": "Early title", "sessionId": SESSION }),
            reply(T1, "Answer"),
            json!({ "type": "custom-title", "customTitle": "Final renamed title", "sessionId": SESSION }),
        ],
    );
    let homes = [home("claude", "default", root.path())];

    let listed = history::list(&homes, Some("claude"));
    assert_eq!(listed.conversations.len(), 1);
    assert_eq!(
        listed.conversations[0].title.as_deref(),
        Some("Final renamed title")
    );

    let shown = history::show(&homes, &listed.conversations[0].id, 0, 10).unwrap();
    assert_eq!(
        shown.conversation.title.as_deref(),
        Some("Final renamed title")
    );

    let imported = history::read_for_import(&homes, &listed.conversations[0].id).unwrap();
    assert_eq!(imported.title.as_deref(), Some("Final renamed title"));
}

#[test]
fn claude_strips_synthetic_xml_tags_and_formats_slash_commands() {
    let root = tempfile::tempdir().unwrap();
    let s1 = "0195c0de-0000-7000-8000-0000000000e1";
    let s2 = "0195c0de-0000-7000-8000-0000000000e2";
    write_lines(
        &root
            .path()
            .join("projects/-work-app")
            .join(format!("{s1}.jsonl")),
        &[
            // Compaction transcript-only injection must be ignored.
            json!({
                "type": "user",
                "isVisibleInTranscriptOnly": true,
                "cwd": "/work/app",
                "timestamp": T0,
                "message": { "role": "user", "content": "<artifact-content-authored-by-others/> The summarized conversation..." }
            }),
            // Worktree system-reminder block followed by real user text block.
            json!({
                "type": "user",
                "cwd": r"\\?\D:\projects\app",
                "timestamp": T1,
                "message": {
                    "role": "user",
                    "content": [
                        { "type": "text", "text": "<system-reminder>\nYou are operating in a git worktree.\n</system-reminder>" },
                        { "type": "text", "text": "<ide_opened_file>src/main.rs</ide_opened_file>\nIntegrate IDENTIA biometrics API" }
                    ]
                }
            }),
            reply(T2, "Working on it."),
        ],
    );
    write_lines(
        &root
            .path()
            .join("projects/-work-app")
            .join(format!("{s2}.jsonl")),
        &[
            json!({
                "type": "user",
                "cwd": "/work/app",
                "timestamp": T1,
                "message": {
                    "role": "user",
                    "content": "<command-message>design</command-message>\n<command-name>/design</command-name>\n<command-args>Improve button hierarchy</command-args>"
                }
            }),
            reply(T2, "Here are three options."),
        ],
    );
    let homes = [home("claude", "default", root.path())];

    let listed = history::list(&homes, Some("claude"));
    assert_eq!(listed.conversations.len(), 2);

    let first = listed
        .conversations
        .iter()
        .find(|c| c.id.ends_with(s1))
        .unwrap();
    assert_eq!(
        first.title.as_deref(),
        Some("Integrate IDENTIA biometrics API")
    );
    assert_eq!(first.project.as_deref(), Some(r"D:\projects\app"));
    let shown = history::show(&homes, &first.id, 0, 10).unwrap();
    assert_eq!(
        texts(&shown.messages),
        ["Integrate IDENTIA biometrics API", "Working on it."]
    );

    let second = listed
        .conversations
        .iter()
        .find(|c| c.id.ends_with(s2))
        .unwrap();
    assert_eq!(
        second.title.as_deref(),
        Some("/design Improve button hierarchy")
    );
}

#[test]
fn claude_excludes_subagent_files_interrupted_only_warmup_massorca_internal_and_owned_sessions() {
    use std::collections::HashSet;

    let root = tempfile::tempdir().unwrap();
    let proj = root.path().join("projects/-work-app");
    let real_id = "0195c0de-0000-7000-8000-0000000000f1";
    let owned_id = "0195c0de-0000-7000-8000-0000000000f2";

    // Real user conversation -> MUST be included.
    write_lines(
        &proj.join(format!("{real_id}.jsonl")),
        &[
            user(T0, "Refactor auth middleware", "/work/app"),
            reply(T1, "Done."),
        ],
    );
    // Depth-1 agent-* subagent file -> MUST be excluded.
    write_lines(
        &proj.join("agent-a1b2c3.jsonl"),
        &[user(T0, "Subagent prompt", "/work/app"), reply(T1, "ok")],
    );
    // Sidechain-only file -> MUST be excluded.
    write_lines(
        &proj.join("0195c0de-0000-7000-8000-0000000000f3.jsonl"),
        &[json!({
            "type": "user",
            "isSidechain": true,
            "cwd": "/work/app",
            "timestamp": T0,
            "message": { "role": "user", "content": "Sidechain work" }
        })],
    );
    // Interrupted-only and Warmup-only files -> MUST be excluded.
    write_lines(
        &proj.join("0195c0de-0000-7000-8000-0000000000f4.jsonl"),
        &[user(T0, "[Request interrupted by user]", "/work/app")],
    );
    write_lines(
        &proj.join("0195c0de-0000-7000-8000-0000000000f5.jsonl"),
        &[user(T0, "Warmup", "/work/app")],
    );
    // MassOrca internal protocol / swarm / delegation / side-question / team-bot prompts -> MUST be excluded.
    for (idx, prompt) in [
        "[MassOrca Workspace Swarm Protocol]\nCoordinate workers.",
        "[MassOrca read-only delegation: inspect and analyze only]",
        "[MassOrca Read-Only Design Interview Mode]\nAsk questions.",
        "You are answering a read-only ephemeral side question about a separate main conversation.",
        "You are the sole Coordinator and planner for team Dev.",
        "<pasted_content id=\"1234\">\nYou are the Coordinator for team Dev.",
        "You are Claudia, a bot in the team Marketing. Your job: writer.",
        "You are reviewer, an ephemeral Swarm worker in the team Dev. Your job: audit.",
    ]
    .into_iter()
    .enumerate()
    {
        write_lines(
            &proj.join(format!("0195c0de-0000-7000-8000-00000000010{idx}.jsonl")),
            &[user(T0, prompt, "/work/app"), reply(T1, "Acknowledged.")],
        );
    }
    // Session already tracked natively by MassOrca -> MUST be excluded via excluded_refs.
    write_lines(
        &proj.join(format!("{owned_id}.jsonl")),
        &[
            json!({
                "type": "user",
                "sessionId": owned_id,
                "cwd": "/work/app",
                "timestamp": T0,
                "message": { "role": "user", "content": "Native MassOrca session" }
            }),
            reply(T1, "Done."),
        ],
    );

    let homes = [home("claude", "default", root.path())];
    let excluded = HashSet::from([("claude".to_owned(), owned_id.to_owned())]);
    let listed = history::list_excluding(&homes, Some("claude"), &excluded);

    assert_eq!(listed.conversations.len(), 1);
    assert_eq!(
        listed.conversations[0].id,
        format!("claude/default/{real_id}")
    );
    assert_eq!(
        listed.conversations[0].title.as_deref(),
        Some("Refactor auth middleware")
    );
}

#[test]
fn claude_large_log_uses_head_and_tail_summary_without_starving_other_conversations() {
    use super::set_modified;
    use crate::history::{LIST_FULL_SCAN_THRESHOLD, Limits};

    let root = tempfile::tempdir().unwrap();
    let proj = root.path().join("projects/-work-app");
    let huge_id = "0195c0de-0000-7000-8000-0000000000a9";
    let older_id = "0195c0de-0000-7000-8000-0000000000aa";

    // Build a Claude transcript larger than LIST_FULL_SCAN_THRESHOLD (512 KiB) with an early
    // cwd + user prompt, lots of middle filler, and a renamed custom-title at the tail.
    let mut lines = vec![
        user(T0, "Initial rough question", "/work/huge"),
        json!({ "type": "custom-title", "customTitle": "Early title", "sessionId": huge_id }),
    ];
    let filler = "x".repeat(4_096);
    for _ in 0..160 {
        lines.push(reply(T1, &filler));
    }
    lines.push(json!({
        "type": "custom-title",
        "customTitle": "Renamed tail title",
        "sessionId": huge_id
    }));
    lines.push(reply(T2, "Final reply"));

    let huge_path = proj.join(format!("{huge_id}.jsonl"));
    write_lines(&huge_path, &lines);
    assert!(fs::metadata(&huge_path).unwrap().len() > LIST_FULL_SCAN_THRESHOLD);
    set_modified(&huge_path, 2_000);

    let older_path = proj.join(format!("{older_id}.jsonl"));
    write_lines(
        &older_path,
        &[user(T0, "Older conversation", "/work/old"), reply(T1, "ok")],
    );
    set_modified(&older_path, 1_000);

    let homes = [home("claude", "default", root.path())];
    // Budget of 768 KiB is smaller than the huge file (~700+ KiB + older) if scanned naively,
    // yet head+tail (512 KiB max) leaves plenty of room for the older conversation too.
    let listed = history::list_within(
        &homes,
        Some("claude"),
        Limits {
            files: 100,
            bytes: LIST_FULL_SCAN_THRESHOLD + 256 * 1024,
        },
    );

    assert!(!listed.truncated);
    assert_eq!(listed.conversations.len(), 2);
    let huge = listed
        .conversations
        .iter()
        .find(|c| c.id.ends_with(huge_id))
        .unwrap();
    assert_eq!(huge.title.as_deref(), Some("Renamed tail title"));
    assert_eq!(huge.project.as_deref(), Some("/work/huge"));
    assert_eq!(huge.updated_at_ms, Some(millis(T2)));

    let older = listed
        .conversations
        .iter()
        .find(|c| c.id.ends_with(older_id))
        .unwrap();
    assert_eq!(older.title.as_deref(), Some("Older conversation"));
}
