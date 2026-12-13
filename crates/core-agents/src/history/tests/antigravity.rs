//! Antigravity's logs: `{home}/.gemini/antigravity-cli/history.jsonl`.

use std::fs;
use std::io::Write;
use std::path::Path;

use massorca_protocol::methods::history::Role;
use serde_json::json;

use super::{SESSION, T0, T1, home, millis, write_lines};
use crate::history::{self, Limits, MAX_READ_BYTES};
use crate::log_files::MAX_LINE_BYTES;

const CONV_A: &str = "6f1d2c3a-4b5c-4d6e-8f70-123456789abc";
const CONV_B: &str = "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d";

fn agy_home_dir(user_home: &Path) -> std::path::PathBuf {
    user_home.join(".gemini").join("antigravity-cli")
}

#[test]
fn antigravity_lists_grouped_conversations_newest_first_even_without_optional_fields() {
    let user = tempfile::tempdir().unwrap();
    let agy_dir = agy_home_dir(user.path());
    let history_path = agy_dir.join("history.jsonl");
    write_lines(
        &history_path,
        &[
            json!({
                "conversationId": CONV_A,
                "workspace": "/work/app",
                "timestamp": 1_700_000_000_000_i64,
                "display": "First prompt"
            }),
            json!({
                "conversationId": CONV_B,
                "workspace": "/work/api",
                "timestamp": 1_700_000_010_000_i64
            }),
            json!({
                "conversationId": CONV_A,
                "workspace": "/work/app",
                "timestamp": 1_700_000_020_000_i64,
                "display": "Second prompt"
            }),
            // Invalid or unsafe conversationIds are skipped without failing the scan.
            json!({
                "conversationId": "../escape",
                "workspace": "/work/app",
                "timestamp": 1_700_000_030_000_i64
            }),
            json!({
                "workspace": "/work/app",
                "timestamp": 1_700_000_030_000_i64
            }),
        ],
    );
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(&history_path)
        .unwrap();
    writeln!(file, "{{\"conversationId\":\"{CONV_A}\"").unwrap();

    let homes = [home("antigravity", "default", &agy_dir)];
    let listed = history::list(&homes, Some("antigravity"));

    assert!(!listed.truncated);
    assert_eq!(listed.conversations.len(), 2);

    // CONV_A was updated at 1_700_000_020_000, newer than CONV_B (1_700_000_010_000).
    let first = &listed.conversations[0];
    assert_eq!(first.id, format!("antigravity/default/{CONV_A}"));
    assert_eq!(first.kind, "antigravity");
    assert_eq!(first.home, "default");
    assert_eq!(first.title.as_deref(), Some("First prompt"));
    assert_eq!(first.project.as_deref(), Some("/work/app"));
    assert_eq!(first.started_at_ms, Some(1_700_000_000_000));
    assert_eq!(first.updated_at_ms, Some(1_700_000_020_000));
    assert_eq!(first.message_count, 2);

    // CONV_B has no display/prompt/title field, yet is still discovered.
    let second = &listed.conversations[1];
    assert_eq!(second.id, format!("antigravity/default/{CONV_B}"));
    assert_eq!(second.title, None);
    assert_eq!(second.project.as_deref(), Some("/work/api"));
    assert_eq!(second.updated_at_ms, Some(1_700_000_010_000));
    assert_eq!(second.message_count, 0);
}

#[test]
fn antigravity_show_pages_prompts_and_supports_rfc3339_or_title_and_empty_messages() {
    let user = tempfile::tempdir().unwrap();
    let agy_dir = agy_home_dir(user.path());
    write_lines(
        &agy_dir.join("history.jsonl"),
        &[
            json!({
                "conversationId": CONV_A,
                "workspace": "/work/app",
                "timestamp": T0,
                "title": "Explicit title",
                "prompt": "Prompt one"
            }),
            json!({
                "conversationId": CONV_A,
                "workspace": "/work/app",
                "timestamp": T1,
                "display": "Prompt two"
            }),
            json!({
                "conversationId": CONV_B,
                "workspace": "/work/api",
                "timestamp": 1_700_000_000_000_i64
            }),
        ],
    );
    let homes = [home("antigravity", "default", &agy_dir)];

    let page_1 = history::show(&homes, &format!("antigravity/default/{CONV_A}"), 0, 1).unwrap();
    assert_eq!(page_1.conversation.title.as_deref(), Some("Explicit title"));
    assert_eq!(page_1.conversation.started_at_ms, Some(millis(T0)));
    assert_eq!(page_1.conversation.updated_at_ms, Some(millis(T1)));
    assert_eq!(page_1.total_messages, 2);
    assert_eq!(page_1.messages.len(), 1);
    assert_eq!(page_1.messages[0].role, Role::User);
    assert_eq!(page_1.messages[0].text, "Prompt one");
    assert_eq!(page_1.next_offset, Some(1));
    assert!(page_1.complete);

    let page_2 = history::show(&homes, &format!("antigravity/default/{CONV_A}"), 1, 10).unwrap();
    assert_eq!(page_2.messages.len(), 1);
    assert_eq!(page_2.messages[0].text, "Prompt two");
    assert_eq!(page_2.next_offset, None);

    let bare = history::show(&homes, &format!("antigravity/default/{CONV_B}"), 0, 10).unwrap();
    assert_eq!(bare.total_messages, 0);
    assert!(bare.messages.is_empty());
    assert!(bare.complete);

    assert!(history::show(&homes, &format!("antigravity/default/{SESSION}"), 0, 10).is_none());
    assert!(history::show(&homes, &format!("antigravity/other/{CONV_A}"), 0, 10).is_none());
}

#[test]
fn antigravity_refuses_symlinks_or_junctions_on_folder_or_history_file() {
    let user = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let target_history = elsewhere.path().join("history.jsonl");
    write_lines(
        &target_history,
        &[json!({
            "conversationId": CONV_A,
            "workspace": "/work/app",
            "timestamp": 1_700_000_000_000_i64,
            "display": "secret"
        })],
    );

    let gemini = user.path().join(".gemini");
    fs::create_dir_all(&gemini).unwrap();
    let linked_dir = gemini.join("antigravity-cli");
    #[cfg(windows)]
    let dir_linked = junction::create(elsewhere.path(), &linked_dir).is_ok();
    #[cfg(unix)]
    let dir_linked = std::os::unix::fs::symlink(elsewhere.path(), &linked_dir).is_ok();

    if dir_linked {
        let homes = [home("antigravity", "default", &linked_dir)];
        assert!(history::list(&homes, None).conversations.is_empty());
        assert!(history::show(&homes, &format!("antigravity/default/{CONV_A}"), 0, 10).is_none());
        assert!(
            history::read_for_import(&homes, &format!("antigravity/default/{CONV_A}")).is_none()
        );
    }

    // Linked history.jsonl inside a real antigravity-cli directory is also refused.
    let real_user = tempfile::tempdir().unwrap();
    let real_dir = agy_home_dir(real_user.path());
    fs::create_dir_all(&real_dir).unwrap();
    let linked_file = real_dir.join("history.jsonl");
    #[cfg(windows)]
    let file_linked = std::os::windows::fs::symlink_file(&target_history, &linked_file).is_ok();
    #[cfg(unix)]
    let file_linked = std::os::unix::fs::symlink(&target_history, &linked_file).is_ok();
    if file_linked {
        let homes = [home("antigravity", "default", &real_dir)];
        assert!(history::list(&homes, None).conversations.is_empty());
        assert!(history::show(&homes, &format!("antigravity/default/{CONV_A}"), 0, 10).is_none());
        assert!(
            history::read_for_import(&homes, &format!("antigravity/default/{CONV_A}")).is_none()
        );
    }
}

#[test]
fn antigravity_respects_file_cap_byte_budget_and_oversized_lines() {
    let user = tempfile::tempdir().unwrap();
    let agy_dir = agy_home_dir(user.path());
    let oversized = "x".repeat(MAX_LINE_BYTES + 10);
    let history_path = agy_dir.join("history.jsonl");
    write_lines(
        &history_path,
        &[
            json!({
                "conversationId": CONV_A,
                "workspace": "/work/a",
                "timestamp": 1_700_000_000_000_i64,
                "display": oversized
            }),
            json!({
                "conversationId": CONV_A,
                "workspace": "/work/a",
                "timestamp": 1_700_000_001_000_i64,
                "display": "short"
            }),
            json!({
                "conversationId": CONV_B,
                "workspace": "/work/b",
                "timestamp": 1_700_000_002_000_i64,
                "display": "newer"
            }),
        ],
    );
    let homes = [home("antigravity", "default", &agy_dir)];

    let capped = history::list_within(
        &homes,
        Some("antigravity"),
        Limits {
            files: 1,
            bytes: MAX_READ_BYTES,
        },
    );
    assert!(capped.truncated);
    assert_eq!(capped.conversations.len(), 1);
    assert_eq!(
        capped.conversations[0].id,
        format!("antigravity/default/{CONV_B}")
    );

    let tight = history::list_within(
        &homes,
        Some("antigravity"),
        Limits {
            files: 10,
            bytes: 16,
        },
    );
    assert!(tight.truncated);
}

type SummaryRow<'a> = (
    &'a str,
    &'a str,
    &'a str,
    i64,
    &'a str,
    &'a str,
    &'a str,
    &'a str,
    i64,
);

fn create_summaries_db(dir: &Path, rows: &[SummaryRow<'_>]) {
    fs::create_dir_all(dir).unwrap();
    let db_path = dir.join("conversation_summaries.db");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE conversation_summaries (
            conversation_id TEXT PRIMARY KEY,
            title TEXT NOT NULL DEFAULT '',
            preview TEXT NOT NULL DEFAULT '',
            step_count INTEGER NOT NULL DEFAULT 0,
            last_modified_time DATETIME NOT NULL,
            workspace_uris TEXT NOT NULL,
            last_user_input_time DATETIME NOT NULL DEFAULT '0001-01-01 00:00:00+00:00',
            parent_conversation_id TEXT NOT NULL DEFAULT '',
            nesting_depth INTEGER NOT NULL DEFAULT 0
        );",
    )
    .unwrap();
    for row in rows {
        conn.execute(
            "INSERT INTO conversation_summaries (
                conversation_id, title, preview, step_count, last_modified_time,
                workspace_uris, last_user_input_time, parent_conversation_id, nesting_depth
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            rusqlite::params![
                row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7, row.8
            ],
        )
        .unwrap();
    }
}

#[test]
fn antigravity_discovers_sibling_ide_summaries_db_decodes_uris_and_skips_subagents() {
    let user = tempfile::tempdir().unwrap();
    // Note: `.gemini/antigravity-cli` intentionally does NOT exist on disk; only `.gemini/antigravity` does.
    let cli_dir = agy_home_dir(user.path());
    let ide_dir = user.path().join(".gemini").join("antigravity");

    create_summaries_db(
        &ide_dir,
        &[
            (
                CONV_A,
                "Deploy PeruLaunch Admin",
                "Fallback preview",
                896,
                "2026-12-12 05:43:10.760748+00:00",
                r#"["file:///d%3A/projects/perulaunch"]"#,
                "2026-12-12 05:30:00+00:00",
                "",
                0,
            ),
            (
                CONV_B,
                "",
                "Preview-only title",
                40,
                "2026-12-11 07:31:19.930777+00:00",
                r#"["file:///c%3A/Users/alice/Pac%C3%ADfico%20API/sub","file:///c%3A/Users/alice/Pac%C3%ADfico%20API"]"#,
                "0001-01-01 00:00:00+00:00",
                "",
                0,
            ),
            // Nested subagent row must be ignored in top-level listing.
            (
                "c3ab8c36-8159-4d13-b6e9-0c2b80b9234c",
                "",
                "Subagent work",
                120,
                "2026-12-12 06:00:00+00:00",
                r#"["file:///d%3A/projects/perulaunch"]"#,
                "2026-12-12 05:59:00+00:00",
                CONV_A,
                1,
            ),
        ],
    );

    let homes = [home("antigravity", "default", &cli_dir)];
    let listed = history::list(&homes, Some("antigravity"));
    assert!(!listed.truncated);
    assert_eq!(listed.conversations.len(), 2);

    let first = &listed.conversations[0];
    assert_eq!(first.id, format!("antigravity/default/{CONV_A}"));
    assert_eq!(first.title.as_deref(), Some("Deploy PeruLaunch Admin"));
    assert_eq!(first.project.as_deref(), Some(r"D:\projects\perulaunch"));
    assert_eq!(first.message_count, 896);
    assert!(first.started_at_ms.is_some());
    assert!(first.updated_at_ms.is_some());
    assert!(first.started_at_ms <= first.updated_at_ms);

    let second = &listed.conversations[1];
    assert_eq!(second.id, format!("antigravity/default/{CONV_B}"));
    assert_eq!(second.title.as_deref(), Some("Preview-only title"));
    // Prefers the listed ancestor folder and percent-decodes UTF-8 characters.
    assert_eq!(
        second.project.as_deref(),
        Some(r"C:\Users\alice\Pacífico API")
    );
    // Go zero-time (`0001-01-01`) must not become a negative started_at_ms.
    assert!(second.started_at_ms.unwrap_or_default() > 0);
    assert_eq!(second.started_at_ms, second.updated_at_ms);
    assert_eq!(second.message_count, 40);

    // Import succeeds directly from the SQLite summary as a reference-only session.
    let imported = history::read_for_import(&homes, &format!("antigravity/default/{CONV_A}"))
        .expect("import reads DB-backed antigravity session");
    assert_eq!(imported.agent_ref, CONV_A);
    assert_eq!(imported.title.as_deref(), Some("Deploy PeruLaunch Admin"));
    assert_eq!(imported.project.as_deref(), Some(r"D:\projects\perulaunch"));
    assert!(imported.reference_only);
    assert!(imported.turns.is_empty());
    assert!(imported.complete);
}

#[test]
fn antigravity_show_extracts_user_and_assistant_turns_from_brain_transcript() {
    let user = tempfile::tempdir().unwrap();
    let cli_dir = agy_home_dir(user.path());
    let ide_dir = user.path().join(".gemini").join("antigravity");

    create_summaries_db(
        &ide_dir,
        &[(
            CONV_A,
            "Deploy PeruLaunch Admin",
            "",
            12,
            "2026-12-12 05:43:10+00:00",
            r#"["file:///d%3A/projects/perulaunch"]"#,
            "2026-12-12 05:30:00+00:00",
            "",
            0,
        )],
    );

    let transcript = ide_dir
        .join("brain")
        .join(CONV_A)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    write_lines(
        &transcript,
        &[
            json!({
                "step_index": 0,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "created_at": T0,
                "content": "<USER_REQUEST>\nDeploy local PeruLaunch admin\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nignored\n</ADDITIONAL_METADATA>"
            }),
            // Tool-calling planner step with thinking only (no content) must be skipped.
            json!({
                "step_index": 1,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "created_at": T0,
                "thinking": "Inspecting docker compose"
            }),
            // Generic tool output and system messages must be skipped.
            json!({
                "step_index": 2,
                "source": "MODEL",
                "type": "GENERIC",
                "created_at": T0,
                "content": "Created At: ..."
            }),
            json!({
                "step_index": 3,
                "source": "SYSTEM",
                "type": "SYSTEM_MESSAGE",
                "created_at": T0,
                "content": "<SYSTEM_MESSAGE>internal</SYSTEM_MESSAGE>"
            }),
            json!({
                "step_index": 4,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "created_at": T1,
                "content": "Local admin environment is running on port 3000."
            }),
        ],
    );

    let homes = [home("antigravity", "default", &cli_dir)];
    let shown = history::show(&homes, &format!("antigravity/default/{CONV_A}"), 0, 50)
        .expect("antigravity show reads brain transcript");

    assert_eq!(
        shown.conversation.title.as_deref(),
        Some("Deploy PeruLaunch Admin")
    );
    assert_eq!(
        shown.conversation.project.as_deref(),
        Some(r"D:\projects\perulaunch")
    );
    assert_eq!(shown.total_messages, 2);
    assert_eq!(shown.messages.len(), 2);
    assert_eq!(shown.messages[0].role, Role::User);
    assert_eq!(shown.messages[0].text, "Deploy local PeruLaunch admin");
    assert_eq!(shown.messages[1].role, Role::Assistant);
    assert_eq!(
        shown.messages[1].text,
        "Local admin environment is running on port 3000."
    );
    assert!(shown.complete);
}

#[test]
fn antigravity_deduplicates_across_cli_and_ide_dirs_and_decodes_unix_and_unc_uris() {
    let user = tempfile::tempdir().unwrap();
    let cli_dir = agy_home_dir(user.path());
    let ide_dir = user.path().join(".gemini").join("antigravity");

    create_summaries_db(
        &cli_dir,
        &[(
            CONV_A,
            "Shared conversation",
            "",
            10,
            "2026-12-10 10:00:00+00:00",
            r#"["file:///Users/alice/projects/perulaunch/"]"#,
            "2026-12-10 09:00:00+00:00",
            "",
            0,
        )],
    );
    create_summaries_db(
        &ide_dir,
        &[
            (
                CONV_A,
                "Shared conversation",
                "",
                25,
                "2026-12-12 10:00:00+00:00",
                r#"["file:///Users/alice/projects/perulaunch"]"#,
                "2026-12-10 09:00:00+00:00",
                "",
                0,
            ),
            (
                CONV_B,
                "UNC repo",
                "",
                5,
                "2026-12-11 10:00:00+00:00",
                r#"["file://nas/repos/perulaunch"]"#,
                "2026-12-11 09:00:00+00:00",
                "",
                0,
            ),
        ],
    );

    let homes = [home("antigravity", "default", &cli_dir)];
    let listed = history::list(&homes, Some("antigravity"));
    assert_eq!(listed.conversations.len(), 2);
    assert_eq!(
        listed.conversations[0].id,
        format!("antigravity/default/{CONV_A}")
    );
    assert_eq!(
        listed.conversations[0].project.as_deref(),
        Some("/Users/alice/projects/perulaunch")
    );
    assert_eq!(listed.conversations[0].message_count, 25);

    assert_eq!(
        listed.conversations[1].id,
        format!("antigravity/default/{CONV_B}")
    );
    assert_eq!(
        listed.conversations[1].project.as_deref(),
        Some(r"\\nas\repos\perulaunch")
    );
}

#[test]
fn claude_exhausting_byte_budget_does_not_starve_antigravity_discovery() {
    let user = tempfile::tempdir().unwrap();
    let claude_dir = user.path().join(".claude");
    let cli_dir = agy_home_dir(user.path());
    let ide_dir = user.path().join(".gemini").join("antigravity");

    let claude_log = claude_dir
        .join("projects/-d-projects-duwest")
        .join(format!("{SESSION}.jsonl"));
    write_lines(
        &claude_log,
        &[
            super::user(T0, &"a".repeat(2_000), r"D:\projects\duwest"),
            super::reply(T1, &"b".repeat(2_000)),
        ],
    );
    create_summaries_db(
        &ide_dir,
        &[(
            CONV_A,
            "PeruLaunch Antigravity session",
            "",
            15,
            "2026-12-12 05:00:00+00:00",
            r#"["file:///d%3A/projects/perulaunch"]"#,
            "2026-12-12 04:00:00+00:00",
            "",
            0,
        )],
    );

    let homes = [
        home("claude", "default", &claude_dir),
        home("antigravity", "default", &cli_dir),
    ];
    let listed = history::list_within(
        &homes,
        None,
        Limits {
            files: 50,
            bytes: 1_000,
        },
    );

    assert!(listed.truncated);
    assert!(
        listed
            .conversations
            .iter()
            .any(|c| c.id == format!("antigravity/default/{CONV_A}")),
        "antigravity conversation must not be starved by claude hitting byte budget: {listed:?}"
    );
}
