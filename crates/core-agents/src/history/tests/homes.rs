//! Where the logs are looked for, how ids are read, and which readers exist.

use std::path::{Path, PathBuf};

use super::{SESSION, T0, T1, home, reply, user, write_lines};
use crate::history::{self, UsualHomes};

#[test]
fn the_usual_home_is_the_vendor_override_else_the_user_folder() {
    let usual = UsualHomes {
        user_home: Some(PathBuf::from("/home/me")),
        claude_config_dir: Some(PathBuf::from("/cfg/claude")),
        codex_home: None,
    };

    assert_eq!(usual.for_kind("claude"), Some(PathBuf::from("/cfg/claude")));
    assert_eq!(
        usual.for_kind("codex"),
        Some(Path::new("/home/me").join(".codex"))
    );
    assert_eq!(
        usual.for_kind("antigravity"),
        Some(
            Path::new("/home/me")
                .join(".gemini")
                .join("antigravity-cli")
        )
    );
    assert_eq!(usual.for_kind("gentle-shell"), None);
    assert_eq!(UsualHomes::default().for_kind("claude"), None);
    assert_eq!(UsualHomes::default().for_kind("antigravity"), None);
}

#[test]
fn homes_lists_the_usual_profile_and_account_folders_once_each() {
    let profile = tempfile::tempdir().unwrap();
    let profile_dir = profile.path();
    let usual = UsualHomes {
        user_home: Some(profile_dir.join("user")),
        claude_config_dir: None,
        codex_home: None,
    };
    let account = "0195c0de-0000-7000-8000-0000000000a1";

    let homes = history::homes(&usual, profile_dir, "claude", &[account, account]);

    let labels: Vec<&str> = homes.iter().map(|home| home.label.as_str()).collect();
    assert_eq!(labels, ["default", "profile", account]);
    assert_eq!(homes[0].path, profile_dir.join("user").join(".claude"));
    assert_eq!(
        homes[1].path,
        profile_dir.join("agents").join("homes").join("claude")
    );
    assert_eq!(
        homes[2].path,
        profile_dir
            .join("agents")
            .join("accounts")
            .join("claude")
            .join(account)
    );
    assert!(homes.iter().all(|home| home.kind == "claude"));
}

#[test]
fn a_usual_home_that_is_the_profile_home_is_listed_once() {
    let profile = tempfile::tempdir().unwrap();
    let profile_dir = profile.path();
    let profile_home = profile_dir.join("agents").join("homes").join("claude");
    let usual = UsualHomes {
        user_home: None,
        claude_config_dir: Some(profile_home.clone()),
        codex_home: None,
    };

    let homes = history::homes(&usual, profile_dir, "claude", &[]);

    assert_eq!(homes.len(), 1);
    assert_eq!(homes[0].label, "default");
    assert_eq!(homes[0].path, profile_home);
}

#[test]
fn ids_split_into_kind_home_and_session_and_malformed_ones_are_refused() {
    assert_eq!(
        history::parse_id("claude/default/abc"),
        Some(("claude", "default", "abc"))
    );
    for id in [
        "claude/default/../x",
        "claude/default/",
        "claude/default/a:b",
        "claude\\default\\x",
        "claude/default/x/y",
        "",
    ] {
        assert_eq!(history::parse_id(id), None, "{id}");
    }
}

#[test]
fn the_readers_are_claude_and_codex_and_supported_kinds_include_antigravity() {
    let kinds: Vec<&str> = history::readers()
        .iter()
        .map(|reader| reader.kind())
        .collect();
    assert_eq!(kinds, ["claude", "codex"]);
    assert_eq!(
        history::supported_kinds(),
        ["claude", "codex", "antigravity"]
    );
    assert!(history::supports_kind("antigravity"));
    assert!(!history::supports_kind("gentle-shell"));
    assert!(history::reader("gentle-shell").is_none());

    let root = tempfile::tempdir().unwrap();
    write_lines(
        &root
            .path()
            .join("projects/-w")
            .join(format!("{SESSION}.jsonl")),
        &[user(T0, "x", "/w"), reply(T1, "y")],
    );
    let listed = history::list(&[home("gentle-shell", "default", root.path())], None);
    assert!(listed.conversations.is_empty());
}

#[test]
fn external_homes_returns_only_user_vendor_folder_and_excludes_profile_dirs() {
    let profile = tempfile::tempdir().unwrap();
    let profile_dir = profile.path().join("massorca-profile");
    let usual = UsualHomes {
        user_home: Some(profile.path().join("user")),
        claude_config_dir: None,
        codex_home: None,
    };

    let claude_homes = history::external_homes(&usual, &profile_dir, "claude");
    assert_eq!(claude_homes.len(), 1);
    assert_eq!(claude_homes[0].label, "default");
    assert_eq!(
        claude_homes[0].path,
        profile.path().join("user").join(".claude")
    );

    // An override pointing inside MassOrca's own profile folder is excluded.
    let inside_profile = UsualHomes {
        user_home: Some(profile.path().join("user")),
        claude_config_dir: Some(
            profile_dir
                .join("agents")
                .join("accounts")
                .join("claude")
                .join("a1"),
        ),
        codex_home: None,
    };
    assert!(history::external_homes(&inside_profile, &profile_dir, "claude").is_empty());
}
