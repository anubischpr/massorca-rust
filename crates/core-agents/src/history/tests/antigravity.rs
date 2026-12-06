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
