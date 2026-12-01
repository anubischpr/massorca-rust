//! The bounds of a listing and of a page: files, bytes and line size. Each call's budget is passed in, so the tests stay
//! small.

use std::fs;
use std::path::Path;

use super::{SESSION, T0, T1, home, reply, set_modified, user, write_lines};
use crate::history::{self, Limits, MAX_READ_BYTES};
use crate::log_files::MAX_LINE_BYTES;

const SESSIONS: [&str; 3] = [
    "0195c0de-0000-7000-8000-0000000000c1",
    "0195c0de-0000-7000-8000-0000000000c2",
    "0195c0de-0000-7000-8000-0000000000c3",
];

fn log_of(root: &Path, session: &str) -> std::path::PathBuf {
    root.join("projects/-w").join(format!("{session}.jsonl"))
}

/// Three conversations, the third the newest.
fn three_conversations(root: &Path) {
    for (index, session) in SESSIONS.iter().enumerate() {
        let log = log_of(root, session);
        write_lines(&log, &[user(T0, "prompt", "/w"), reply(T1, "reply")]);
        set_modified(&log, 1_000 + index as u64 * 100);
    }
}

fn ids(conversations: &[massorca_protocol::methods::history::Conversation]) -> Vec<String> {
    conversations.iter().map(|c| c.id.clone()).collect()
}

#[test]
fn a_listing_keeps_the_newest_files_within_its_file_budget() {
    let root = tempfile::tempdir().unwrap();
    three_conversations(root.path());
    let homes = [home("claude", "default", root.path())];

    let listed = history::list_within(
        &homes,
        None,
        Limits {
            files: 2,
            bytes: MAX_READ_BYTES,
        },
    );

    assert!(listed.truncated);
    assert_eq!(
        ids(&listed.conversations),
        [
            format!("claude/default/{}", SESSIONS[2]),
            format!("claude/default/{}", SESSIONS[1]),
        ]
    );
}

#[test]
fn a_listing_stops_at_its_byte_budget_and_keeps_what_it_read() {
    let root = tempfile::tempdir().unwrap();
    three_conversations(root.path());
    let homes = [home("claude", "default", root.path())];
    let size = |session: &str| fs::metadata(log_of(root.path(), session)).unwrap().len();
    let budget = size(SESSIONS[2]) + size(SESSIONS[1]);

    let listed = history::list_within(
        &homes,
        None,
        Limits {
            files: 100,
            bytes: budget,
        },
    );

    assert!(listed.truncated);
    assert_eq!(listed.conversations.len(), 2);
    assert_eq!(
        listed.conversations[0].id,
        format!("claude/default/{}", SESSIONS[2])
    );
}

#[test]
fn a_full_listing_within_its_bounds_is_not_truncated() {
    let root = tempfile::tempdir().unwrap();
    three_conversations(root.path());

    let listed = history::list(&[home("claude", "default", root.path())], None);

    assert!(!listed.truncated);
    assert_eq!(listed.conversations.len(), 3);
}

#[test]
fn an_oversized_line_is_skipped_and_the_rest_of_the_conversation_still_counts() {
    let root = tempfile::tempdir().unwrap();
    let oversized = "x".repeat(MAX_LINE_BYTES + 10);
    write_lines(
        &log_of(root.path(), SESSION),
        &[user(T0, &oversized, "/w"), reply(T1, "after")],
    );

    let listed = history::list(&[home("claude", "default", root.path())], None);

    assert_eq!(listed.conversations.len(), 1);
    assert_eq!(listed.conversations[0].message_count, 1);
    assert_eq!(listed.conversations[0].title, None);
}

#[test]
fn show_says_when_a_byte_budget_stopped_the_count() {
    let root = tempfile::tempdir().unwrap();
    let lines = [
        user(T0, "q0", "/w"),
        reply(T1, "a0"),
        user(T0, "q1", "/w"),
        reply(T1, "a1"),
    ];
    write_lines(&log_of(root.path(), SESSION), &lines);
    let first_two: u64 = lines[..2]
        .iter()
        .map(|line| format!("{line}\n").len() as u64)
        .sum();
    let homes = [home("claude", "default", root.path())];

    let shown = history::show_within(
        &homes,
        &format!("claude/default/{SESSION}"),
        0,
        10,
        Limits {
            files: 100,
            bytes: first_two,
        },
    )
    .unwrap();

    assert!(!shown.complete);
    assert_eq!(shown.total_messages, 2);
    assert_eq!(shown.messages.len(), 2);
    assert_eq!(shown.next_offset, Some(2));
}
