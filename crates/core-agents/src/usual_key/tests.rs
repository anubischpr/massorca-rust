//! The usual key of Gentle Shell, read from a temporary home and a fake environment: no test reads the real home or the
//! real environment.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use super::*;
use crate::sessions::tests::service;

const KIND: &str = "gentle-shell";
const URL: &str = "https://cloud-api.nan.builders/api/usage/quota";

fn home() -> &'static UsualHome {
    usual_home(KIND).expect("gentle-shell has a usual key")
}

/// A source with the user home `home` and the variables `vars`.
fn source_of(home: Option<&Path>, vars: &[(&str, &str)]) -> KeySource {
    let vars: HashMap<String, OsString> = vars
        .iter()
        .map(|(name, value)| ((*name).to_owned(), OsString::from(value)))
        .collect();
    KeySource::new(
        move |name| vars.get(name).cloned(),
        home.map(Path::to_path_buf),
    )
}

/// Writes `text` as `auth.json` in the default agent home under `home`, returning its path.
fn write_auth(home: &Path, text: &str) -> PathBuf {
    let dir = home.join(".gentle-shell").join("agent");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("auth.json");
    fs::write(&path, text).unwrap();
    path
}

/// The key found, as a plain string for the assertions.
fn found(source: &KeySource) -> Option<String> {
    find(home(), source).map(|key| key.key().expose().to_owned())
}

#[test]
fn an_api_key_entry_in_the_agent_file_is_the_key() {
    let dir = tempfile::tempdir().unwrap();
    write_auth(
        dir.path(),
        r#"{"other":{"key":"fake-other"},"nan":{"type":"api_key","key":"fake-nan-file-key"}}"#,
    );
    let source = source_of(Some(dir.path()), &[("NAN_API_KEY", "fake-nan-env-key")]);
    assert_eq!(found(&source).as_deref(), Some("fake-nan-file-key"));
}

#[test]
fn an_entry_with_no_type_is_taken_and_its_key_trimmed() {
    let dir = tempfile::tempdir().unwrap();
    write_auth(dir.path(), r#"{"nan":{"key":"  fake-untyped-key  "}}"#);
    let source = source_of(Some(dir.path()), &[]);
    assert_eq!(found(&source).as_deref(), Some("fake-untyped-key"));
}

#[test]
fn an_entry_of_another_type_or_shape_is_ignored_for_the_variable() {
    let dir = tempfile::tempdir().unwrap();
    for text in [
        r#"{"nan":{"type":"oauth","key":"fake-oauth","access":"fake-access"}}"#,
        r#"{"nan":"fake-string-entry"}"#,
        r#"{"nan":{"type":"api_key","key":42}}"#,
        r#"{"nan":{"type":"api_key","key":"   "}}"#,
        "not json",
    ] {
        write_auth(dir.path(), text);
        let source = source_of(Some(dir.path()), &[("NAN_API_KEY", "fake-nan-env-key")]);
        assert_eq!(
            found(&source).as_deref(),
            Some("fake-nan-env-key"),
            "{text}"
        );
    }
}

/// A key starting with `!` is a shell command to the agent: it is never run here, and counts as no key.
#[test]
fn a_command_key_is_never_run_and_counts_as_none() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("command-ran");
    let command = format!("!touch {}", marker.display());
    let file = serde_json::json!({ "nan": { "type": "api_key", "key": command } }).to_string();
    write_auth(dir.path(), &file);
    let fallback = source_of(Some(dir.path()), &[("NAN_API_KEY", "fake-nan-env-key")]);
    assert_eq!(found(&fallback).as_deref(), Some("fake-nan-env-key"));
    let both = source_of(Some(dir.path()), &[("NAN_API_KEY", command.as_str())]);
    assert_eq!(found(&both), None);
    let spaced = source_of(None, &[("NAN_API_KEY", "  !echo fake")]);
    assert_eq!(found(&spaced), None, "trimmed before the check");
    assert!(!marker.exists(), "no command ran");
}

#[test]
fn a_key_with_a_line_break_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    write_auth(dir.path(), r#"{"nan":{"key":"fake-line\nbreak"}}"#);
    let source = source_of(Some(dir.path()), &[]);
    assert_eq!(found(&source), None, "an escaped line break in the file");
    for value in ["fake-line\nbreak", "fake-carriage\rreturn"] {
        let source = source_of(None, &[("NAN_API_KEY", value)]);
        assert_eq!(found(&source), None, "{value:?}");
    }
}

#[test]
fn with_no_file_the_variable_is_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let source = source_of(Some(dir.path()), &[("NAN_API_KEY", " fake-nan-env-key ")]);
    assert_eq!(found(&source).as_deref(), Some("fake-nan-env-key"));
}

#[test]
fn with_neither_there_is_no_key() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(found(&source_of(Some(dir.path()), &[])), None);
    assert_eq!(found(&source_of(None, &[])), None);
    assert_eq!(found(&source_of(None, &[("NAN_API_KEY", "")])), None);
    assert_eq!(found(&KeySource::empty()), None);
}

#[cfg(unix)]
fn make_link(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn make_link(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(target, link)
}

#[test]
fn a_linked_agent_file_is_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("elsewhere.json");
    fs::write(&target, r#"{"nan":{"key":"fake-linked-key"}}"#).unwrap();
    let agent = dir.path().join(".gentle-shell").join("agent");
    fs::create_dir_all(&agent).unwrap();
    if make_link(&target, &agent.join("auth.json")).is_err() {
        // Windows without the right to make links: nothing to check here.
        return;
    }
    let source = source_of(Some(dir.path()), &[("NAN_API_KEY", "fake-nan-env-key")]);
    assert_eq!(found(&source).as_deref(), Some("fake-nan-env-key"));
}

#[test]
fn the_agent_dir_variable_moves_the_agent_home() {
    let dir = tempfile::tempdir().unwrap();
    write_auth(dir.path(), r#"{"nan":{"key":"fake-default-home"}}"#);
    let moved = dir.path().join("moved");
    fs::create_dir_all(&moved).unwrap();
    fs::write(
        moved.join("auth.json"),
        r#"{"nan":{"key":"fake-moved-home"}}"#,
    )
    .unwrap();
    let padded = format!("  {}  ", moved.display());
    let source = source_of(
        Some(dir.path()),
        &[("PI_CODING_AGENT_DIR", padded.as_str())],
    );
    assert_eq!(found(&source).as_deref(), Some("fake-moved-home"));
    let blank = source_of(Some(dir.path()), &[("PI_CODING_AGENT_DIR", "  ")]);
    assert_eq!(
        found(&blank).as_deref(),
        Some("fake-default-home"),
        "a blank variable is unset"
    );
    // A relative or climbing directory names no file: the variable is used instead, never the default home.
    let climbing = moved.join("..").join("moved").display().to_string();
    for value in ["relative/agent", climbing.as_str()] {
        let source = source_of(
            Some(dir.path()),
            &[
                ("PI_CODING_AGENT_DIR", value),
                ("NAN_API_KEY", "fake-nan-env-key"),
            ],
        );
        assert_eq!(
            found(&source).as_deref(),
            Some("fake-nan-env-key"),
            "{value}"
        );
    }
}

#[test]
fn the_same_key_has_the_same_fingerprint_and_a_changed_key_another() {
    let one = find(home(), &source_of(None, &[("NAN_API_KEY", "fake-key-one")])).unwrap();
    let again = find(
        home(),
        &source_of(None, &[("NAN_API_KEY", " fake-key-one")]),
    )
    .unwrap();
    let two = find(home(), &source_of(None, &[("NAN_API_KEY", "fake-key-two")])).unwrap();
    assert_eq!(one.fingerprint(), again.fingerprint());
    assert_ne!(one.fingerprint(), two.fingerprint());
    let shown = format!("{one:?}");
    assert!(!shown.contains("fake-key-one"), "{shown}");
    assert!(shown.contains("[redacted]"), "{shown}");
}

#[test]
fn the_key_is_lent_with_the_checked_url_only() {
    let (agents, _workspace, _profile) = service();
    let source = source_of(None, &[("NAN_API_KEY", "fake-nan-env-key")]);
    let lent = agents
        .with_usual_key(KIND, URL, &source, |checked, key| {
            assert_eq!(checked.as_str(), URL);
            assert_eq!(checked.kind(), KIND);
            key.key().expose().to_owned()
        })
        .unwrap();
    assert_eq!(lent, "fake-nan-env-key");
}

#[test]
fn another_origin_is_refused_before_anything_is_read() {
    let (agents, _workspace, _profile) = service();
    let source = KeySource::new(
        |_| panic!("the environment is not read for a refused URL"),
        None,
    );
    for url in [
        "http://cloud-api.nan.builders/api/usage/quota",
        "https://example.com/api/usage/quota",
    ] {
        let refused = agents.with_usual_key(KIND, url, &source, |_, _| ());
        assert!(matches!(refused, Err(UsualKeyError::Endpoint(_))), "{url}");
    }
    let unsupported =
        agents.with_usual_key("claude", "https://api.anthropic.com/", &source, |_, _| ());
    assert!(matches!(
        unsupported,
        Err(UsualKeyError::Unsupported { .. })
    ));
}

#[test]
fn no_key_is_missing_and_the_closure_never_runs() {
    let (agents, _workspace, _profile) = service();
    let missing = agents.with_usual_key(KIND, URL, &KeySource::empty(), |_, _| {
        panic!("nothing to lend")
    });
    assert!(matches!(missing, Err(UsualKeyError::Missing { .. })));
}

#[test]
fn a_test_build_reads_no_key_from_this_process() {
    assert_eq!(found(&KeySource::process()), None);
}

#[test]
fn the_built_in_kind_is_enabled_and_an_unknown_one_is_not() {
    let (agents, _workspace, _profile) = service();
    assert!(agents.kind_enabled(KIND));
    assert!(!agents.kind_enabled("not-a-kind"));
}
