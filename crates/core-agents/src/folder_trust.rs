//! Folder trust at session start (decision 0099, amended 2026-11-28): before a session starts on an account home,
//! the service records the session's workspace folder as trusted in that vendor's own trust store in that home, so the
//! vendor CLI does not ask to trust it.
//!
//! - Claude Code: `projects["<folder>"].hasTrustDialogAccepted = true` in `<home>/.claude.json`.
//! - Codex: `[projects."<folder>"] trust_level = "trusted"` in `<home>/config.toml`.
//!
//! Only the exact folder is written, never a folder that is a home or holds one. Edits are additive and idempotent: a
//! store that already trusts the folder is not written. A store that cannot be read or parsed is left as it is, and the
//! session goes on with a note saying so. Only a MassOrca account home is written: the person's own vendor files never
//! are, so a session without an account home (and every Antigravity session) is noted as not trusted. Contents are
//! never logged or returned: reasons only.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use serde_json::{Map, Value};
use toml_edit::{DocumentMut, Item, Table};

use crate::credentials::{self, MISSING};
use crate::kind::KindDecl;
use crate::state_file::{self, NOT_AN_OBJECT};

/// The largest trust store read: Claude Code's `.claude.json` holds project history and grows large (decision 0099).
#[cfg(not(test))]
const MAX_STORE_BYTES: u64 = 64 * 1024 * 1024;
/// A small cap, so a test can make a store too large without writing 64 MiB.
#[cfg(test)]
const MAX_STORE_BYTES: u64 = 64 * 1024;

/// The reason given when the store was changed by someone else between its read and its write.
const CHANGED: &str = "the store changed while it was being updated";

/// Claude Code's global state file in its home, and the key that holds a folder's trust.
const CLAUDE_FILE: &str = ".claude.json";
const CLAUDE_TRUSTED: &str = "hasTrustDialogAccepted";

/// Codex's config file in its home, and the key and value that hold a folder's trust.
const CODEX_FILE: &str = "config.toml";
const CODEX_TRUST_LEVEL: &str = "trust_level";
const CODEX_TRUSTED: &str = "trusted";

/// The kind id of Antigravity, whose trust store lives only in the person's own home.
const ANTIGRAVITY: &str = "antigravity";

/// The reason given when a session runs on the vendor's usual home, which is the person's own and never written
/// (decision 0099, amended; ruling of 2026-11-29).
pub(crate) const NO_ACCOUNT_HOME: &str = "no MassOrca account home";

/// A vendor trust store, known by the home variable the kind's CLI reads. Antigravity's store is known but never
/// written: it has no account home.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Store {
    Claude,
    Codex,
    Antigravity,
}

impl Store {
    fn of(decl: &KindDecl) -> Option<Self> {
        match decl
            .credentials
            .as_ref()
            .map(|credentials| credentials.home_env.as_str())
        {
            Some("CLAUDE_CONFIG_DIR") => Some(Self::Claude),
            Some("CODEX_HOME") => Some(Self::Codex),
            None if decl.id == ANTIGRAVITY => Some(Self::Antigravity),
            _ => None,
        }
    }
}

/// The note on a session whose folder trust holds.
fn trusted_note(agent: &str) -> String {
    format!("Folder trusted for {agent}")
}

/// The note on a session whose folder trust was not recorded, and why.
fn not_trusted_note(agent: &str, reason: &str) -> String {
    format!("Folder not trusted for {agent}: {reason}")
}

/// Records `folder` as trusted for the kind of `decl` in the account home `home`, and returns the note the session
/// shows: `Folder trusted for <agent>` when it holds, or why it was not recorded. A session with no account home runs on
/// the person's own vendor home, which is never written: its note says so. `None` for a kind with no known trust store.
/// `user_home` is the person's home folder. The caller holds the homes gate.
pub(crate) fn trust_folder(
    decl: &KindDecl,
    home: Option<&Path>,
    folder: &Path,
    user_home: Option<&Path>,
) -> Option<String> {
    let store = Store::of(decl)?;
    let Some(home) = home else {
        return Some(not_trusted_note(&decl.name, NO_ACCOUNT_HOME));
    };
    let recorded =
        exact_folder(folder, &[Some(home), user_home]).and_then(|canonical| match store {
            Store::Claude => trust_claude(home, folder),
            Store::Codex => trust_codex(home, &canonical),
            Store::Antigravity => Err(NO_ACCOUNT_HOME.to_owned()),
        });
    Some(match recorded {
        Ok(()) => trusted_note(&decl.name),
        Err(reason) => {
            tracing::warn!(kind = %decl.id, %reason, "a session's folder was not trusted");
            not_trusted_note(&decl.name, &reason)
        }
    })
}

/// The canonical `folder`, when it may be trusted: an absolute local folder that exists, is not a filesystem root, and
/// is neither one of `homes` nor a folder above one.
fn exact_folder(folder: &Path, homes: &[Option<&Path>]) -> Result<PathBuf, String> {
    if !folder.is_absolute() {
        return Err("the folder is not an absolute path".to_owned());
    }
    local_path(folder)?;
    let canonical =
        dunce::canonicalize(folder).map_err(|_| "the folder cannot be resolved".to_owned())?;
    local_path(&canonical)?;
    if canonical.parent().is_none() {
        return Err("the folder is a filesystem root".to_owned());
    }
    for home in homes.iter().flatten() {
        let home = dunce::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
        if home.starts_with(&canonical) {
            return Err("the folder is a home folder or holds one".to_owned());
        }
    }
    Ok(canonical)
}

/// Refuses a path that is not a plain local one: on Windows a UNC path or one still spelled with a `\\?\` or `\\.\`
/// prefix, which a share or an alias could make reach a home by another name.
fn local_path(path: &Path) -> Result<(), String> {
    match path.components().next() {
        Some(Component::Prefix(prefix)) if !matches!(prefix.kind(), std::path::Prefix::Disk(_)) => {
            Err("the folder is a network or device path".to_owned())
        }
        _ => Ok(()),
    }
}

/// A store's length and modification time when it was read; `None` when it was missing.
type Seen = Option<(u64, Option<SystemTime>)>;

/// What [`read_store`] found: the store's bytes (`None` when it is missing) and what they were read from.
struct Read {
    bytes: Option<Vec<u8>>,
    seen: Seen,
}

fn seen_now(path: &Path) -> Result<Seen, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some((meta.len(), meta.modified().ok()))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("its trust store cannot be used (unreadable)".to_owned()),
    }
}

/// The store at `path`. A link, anything but a regular file or a file over the cap is refused.
fn read_store(path: &Path) -> Result<Read, String> {
    let seen = seen_now(path)?;
    match credentials::read_capped(path, MAX_STORE_BYTES) {
        Ok(bytes) if seen.is_some_and(|(len, _)| len == bytes.len() as u64) => Ok(Read {
            bytes: Some(bytes),
            seen,
        }),
        Ok(_) => Err(CHANGED.to_owned()),
        Err(reason) if reason == MISSING && seen.is_none() => Ok(Read { bytes: None, seen }),
        Err(reason) if reason == MISSING => Err(CHANGED.to_owned()),
        Err(reason) => Err(format!("its trust store cannot be used ({reason})")),
    }
}

#[cfg(test)]
thread_local! {
    /// A test's action between a store's read and its write, given the store's path.
    static BEFORE_WRITE: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
}

/// Writes `bytes` as the store `name` of `home`, owner-only, unless it changed since `seen`: then nothing is written,
/// so an update another process made in between is never lost.
fn write_store(home: &Path, name: &str, seen: Seen, bytes: &[u8]) -> Result<(), String> {
    let path = home.join(name);
    #[cfg(test)]
    if let Some(hook) = BEFORE_WRITE.get() {
        hook(&path);
    }
    if seen_now(&path)? != seen {
        return Err(CHANGED.to_owned());
    }
    state_file::replace(home, name, bytes)
}

/// Claude Code keeps a folder under its working directory as spelled, with forward slashes on Windows.
fn claude_key(folder: &Path) -> String {
    let key = folder.to_string_lossy().into_owned();
    if cfg!(windows) {
        key.replace('\\', "/")
    } else {
        key
    }
}

/// Sets `projects["<folder>"].hasTrustDialogAccepted` to `true` in Claude Code's state file, keeping every other key.
fn trust_claude(home: &Path, folder: &Path) -> Result<(), String> {
    let read = read_store(&home.join(CLAUDE_FILE))?;
    let mut state = match read.bytes {
        None => Map::new(),
        Some(bytes) => state_file::parse_object(&bytes)
            .ok_or_else(|| format!("its trust store is {NOT_AN_OBJECT}"))?,
    };
    let projects = state
        .entry("projects")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or("its projects entry is not a JSON object")?;
    let project = projects
        .entry(claude_key(folder))
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or("its entry for the folder is not a JSON object")?;
    if project.get(CLAUDE_TRUSTED) == Some(&Value::Bool(true)) {
        return Ok(());
    }
    project.insert(CLAUDE_TRUSTED.to_owned(), Value::Bool(true));
    write_store(home, CLAUDE_FILE, read.seen, &state_file::to_bytes(state))
}

/// Codex keeps a folder under its canonical path, lower-cased on Windows (its `project_trust_key`).
fn codex_key(canonical: &Path) -> String {
    let key = canonical.to_string_lossy().into_owned();
    if cfg!(windows) {
        key.to_ascii_lowercase()
    } else {
        key
    }
}

/// Sets `[projects."<folder>"] trust_level = "trusted"` in Codex's config, as Codex itself writes it: an explicit
/// table, with the rest of the file kept as it is written. A folder the person marked otherwise, under any spelling
/// Codex reads as the folder's, is left as it is.
fn trust_codex(home: &Path, canonical: &Path) -> Result<(), String> {
    let read = read_store(&home.join(CODEX_FILE))?;
    let mut doc = match read.bytes {
        None => DocumentMut::new(),
        Some(bytes) => String::from_utf8(bytes)
            .ok()
            .and_then(|text| text.parse::<DocumentMut>().ok())
            .ok_or("its trust store is not valid TOML")?,
    };
    let key = codex_key(canonical);
    let projects = doc
        .entry("projects")
        .or_insert_with(|| {
            let mut projects = Table::new();
            projects.set_implicit(true);
            Item::Table(projects)
        })
        .as_table_like_mut()
        .ok_or("its projects entry is not a table")?;
    // Codex folds key case on Windows, so every entry spelled in another case is the folder's own too. Each one is
    // judged: one that is not a table, or holds another trust level, keeps the file as it is.
    let mut matches = Vec::new();
    let mut trusted = false;
    for (existing, project) in projects.iter() {
        let same = if cfg!(windows) {
            existing.eq_ignore_ascii_case(&key)
        } else {
            existing == key
        };
        if !same {
            continue;
        }
        let project = project
            .as_table_like()
            .ok_or("its entry for the folder is not a table")?;
        match project.get(CODEX_TRUST_LEVEL) {
            Some(level) if level.as_str() == Some(CODEX_TRUSTED) => trusted = true,
            Some(_) => return Err("the folder is marked otherwise there".to_owned()),
            None => {}
        }
        matches.push(existing.to_owned());
    }
    if trusted {
        return Ok(());
    }
    // The exact spelling when it is there, else the first other spelling, else a new table under the exact one.
    let target = if matches.contains(&key) {
        Some(key.clone())
    } else {
        matches.into_iter().next()
    };
    match target.and_then(|target| projects.get_mut(&target)) {
        Some(project) => {
            if let Some(project) = project.as_table_like_mut() {
                project.insert(CODEX_TRUST_LEVEL, toml_edit::value(CODEX_TRUSTED));
            }
        }
        None => {
            let mut project = Table::new();
            project.insert(CODEX_TRUST_LEVEL, toml_edit::value(CODEX_TRUSTED));
            projects.insert(&key, Item::Table(project));
        }
    }
    write_store(home, CODEX_FILE, read.seen, doc.to_string().as_bytes())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use serde_json::{Value, json};

    use super::*;

    fn kind(home_env: &str, name: &str) -> KindDecl {
        KindDecl::from_json(
            &json!({
                "id": "fake",
                "name": name,
                "program": ["fake"],
                "credentials": { "home_env": home_env, "files": ["token.json"] }
            })
            .to_string(),
        )
        .expect("the fake kind parses")
    }

    fn claude() -> KindDecl {
        kind("CLAUDE_CONFIG_DIR", "Claude")
    }

    fn codex() -> KindDecl {
        kind("CODEX_HOME", "Codex")
    }

    /// A fake account home, a fake person's home and a workspace folder, each its own temporary folder.
    struct Fixture {
        home: tempfile::TempDir,
        user_home: tempfile::TempDir,
        folder: tempfile::TempDir,
    }

    fn fixture() -> Fixture {
        Fixture {
            home: tempfile::tempdir().unwrap(),
            user_home: tempfile::tempdir().unwrap(),
            folder: tempfile::tempdir().unwrap(),
        }
    }

    impl Fixture {
        fn trust(&self, decl: &KindDecl, folder: &Path) -> Option<String> {
            trust_folder(
                decl,
                Some(self.home.path()),
                folder,
                Some(self.user_home.path()),
            )
        }

        fn claude_file(&self) -> PathBuf {
            self.home.path().join(".claude.json")
        }

        fn codex_file(&self) -> PathBuf {
            self.home.path().join("config.toml")
        }

        fn entries(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(self.home.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
    }

    /// The key Claude Code keeps a folder under: the folder as the session's working directory spells it, with forward
    /// slashes on Windows.
    fn claude_key(folder: &Path) -> String {
        let key = folder.to_string_lossy().into_owned();
        if cfg!(windows) {
            key.replace('\\', "/")
        } else {
            key
        }
    }

    /// The key Codex keeps a folder under (`project_trust_key`): the canonical folder, lower-cased on Windows.
    fn codex_key(folder: &Path) -> String {
        let key = dunce::canonicalize(folder)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        if cfg!(windows) {
            key.to_ascii_lowercase()
        } else {
            key
        }
    }

    fn json_of(path: &Path) -> Value {
        serde_json::from_slice(&fs::read(path).unwrap()).expect("the file is JSON")
    }

    fn trust_level(path: &Path, key: &str) -> Option<String> {
        let text = fs::read_to_string(path).unwrap();
        let doc: toml_edit::DocumentMut = text.parse().expect("the file is TOML");
        doc.get("projects")?
            .get(key)?
            .get("trust_level")?
            .as_str()
            .map(str::to_owned)
    }

    fn not_trusted(note: Option<String>, agent: &str) -> String {
        let note = note.expect("a refusal is noted on the session");
        assert!(
            note.starts_with(&format!("Folder not trusted for {agent}: ")),
            "{note}"
        );
        note
    }

    #[test]
    fn claude_creates_a_missing_state_file_with_the_folder_trusted() {
        let fixture = fixture();
        let folder = fixture.folder.path();
        assert_eq!(
            fixture.trust(&claude(), folder),
            Some("Folder trusted for Claude".to_owned())
        );
        assert_eq!(
            json_of(&fixture.claude_file()),
            json!({ "projects": { claude_key(folder): { "hasTrustDialogAccepted": true } } })
        );
        assert_eq!(
            fixture.entries(),
            [".claude.json"],
            "no temporary file is left"
        );
    }

    #[test]
    fn claude_adds_the_folder_and_keeps_every_other_key() {
        let fixture = fixture();
        let folder = fixture.folder.path();
        let key = claude_key(folder);
        fs::write(
            fixture.claude_file(),
            json!({
                "hasCompletedOnboarding": true,
                "oauthAccount": { "emailAddress": "fake@example.invalid" },
                "projects": {
                    "/fake/other": { "hasTrustDialogAccepted": false, "allowedTools": ["fake"] },
                    key.clone(): { "hasTrustDialogAccepted": false, "history": ["fake"] }
                }
            })
            .to_string(),
        )
        .unwrap();

        assert_eq!(
            fixture.trust(&claude(), folder),
            Some("Folder trusted for Claude".to_owned())
        );
        assert_eq!(
            json_of(&fixture.claude_file()),
            json!({
                "hasCompletedOnboarding": true,
                "oauthAccount": { "emailAddress": "fake@example.invalid" },
                "projects": {
                    "/fake/other": { "hasTrustDialogAccepted": false, "allowedTools": ["fake"] },
                    key: { "hasTrustDialogAccepted": true, "history": ["fake"] }
                }
            })
        );
    }

    #[test]
    fn a_second_trust_leaves_each_store_byte_identical() {
        let fixture = fixture();
        let folder = fixture.folder.path();
        for (decl, path) in [
            (claude(), fixture.claude_file()),
            (codex(), fixture.codex_file()),
        ] {
            assert!(fixture.trust(&decl, folder).is_some());
            let before = fs::read(&path).unwrap();
            let modified = fs::metadata(&path).unwrap().modified().unwrap();
            assert_eq!(
                fixture.trust(&decl, folder),
                Some(format!("Folder trusted for {}", decl.name))
            );
            assert_eq!(fs::read(&path).unwrap(), before, "{}", decl.name);
            assert_eq!(
                fs::metadata(&path).unwrap().modified().unwrap(),
                modified,
                "a store that already trusts the folder is not written"
            );
        }
        assert_eq!(fixture.entries(), [".claude.json", "config.toml"]);
    }

    #[test]
    fn codex_creates_a_missing_config_with_the_folder_trusted() {
        let fixture = fixture();
        let folder = fixture.folder.path();
        assert_eq!(
            fixture.trust(&codex(), folder),
            Some("Folder trusted for Codex".to_owned())
        );
        assert_eq!(
            trust_level(&fixture.codex_file(), &codex_key(folder)).as_deref(),
            Some("trusted")
        );
        let text = fs::read_to_string(fixture.codex_file()).unwrap();
        assert!(text.starts_with("[projects."), "an explicit table: {text}");
        assert_eq!(
            fixture.entries(),
            ["config.toml"],
            "no temporary file is left"
        );
    }

    #[test]
    fn codex_adds_the_folder_and_keeps_the_rest_of_the_file_as_written() {
        let fixture = fixture();
        let folder = fixture.folder.path();
        let original = "# the person's own comment\nmodel = \"fake-model\"  # trailing\n\n[projects.\"/fake/other\"]\ntrust_level = \"trusted\"\n\n[tui]\nnotifications = true\n";
        fs::write(fixture.codex_file(), original).unwrap();

        assert_eq!(
            fixture.trust(&codex(), folder),
            Some("Folder trusted for Codex".to_owned())
        );
        let text = fs::read_to_string(fixture.codex_file()).unwrap();
        for line in original.lines() {
            assert!(text.contains(line), "{line:?} is kept in {text}");
        }
        assert_eq!(
            trust_level(&fixture.codex_file(), &codex_key(folder)).as_deref(),
            Some("trusted")
        );
        assert_eq!(
            trust_level(&fixture.codex_file(), "/fake/other").as_deref(),
            Some("trusted")
        );
    }

    #[test]
    fn codex_keeps_a_folder_the_person_marked_untrusted() {
        let fixture = fixture();
        let folder = fixture.folder.path();
        let original = format!(
            "[projects.'{}']\ntrust_level = \"untrusted\"\n",
            codex_key(folder)
        );
        fs::write(fixture.codex_file(), &original).unwrap();
        not_trusted(fixture.trust(&codex(), folder), "Codex");
        assert_eq!(fs::read_to_string(fixture.codex_file()).unwrap(), original);
    }

    #[test]
    fn a_home_or_a_folder_above_it_is_never_trusted() {
        let fixture = fixture();
        let account_parent = fixture.home.path().parent().unwrap().to_path_buf();
        for decl in [claude(), codex()] {
            for folder in [
                fixture.user_home.path(),
                fixture.user_home.path().parent().unwrap(),
                fixture.home.path(),
                account_parent.as_path(),
            ] {
                let note = not_trusted(fixture.trust(&decl, folder), &decl.name);
                assert!(note.contains("home"), "{note}");
            }
        }
        assert!(fixture.entries().is_empty(), "nothing is written");
    }

    #[test]
    fn a_relative_folder_is_never_trusted() {
        let fixture = fixture();
        for decl in [claude(), codex()] {
            let note = not_trusted(fixture.trust(&decl, Path::new("relative/app")), &decl.name);
            assert!(note.contains("absolute"), "{note}");
        }
        assert!(fixture.entries().is_empty());
    }

    #[test]
    fn a_store_that_does_not_parse_is_left_as_it_is() {
        let fixture = fixture();
        let folder = fixture.folder.path();
        for (decl, path, content) in [
            (claude(), fixture.claude_file(), "not json"),
            (claude(), fixture.claude_file(), "[true]"),
            (claude(), fixture.claude_file(), "{\"projects\": []}"),
            (codex(), fixture.codex_file(), "model = = broken"),
            (codex(), fixture.codex_file(), "projects = 1\n"),
        ] {
            fs::write(&path, content).unwrap();
            not_trusted(fixture.trust(&decl, folder), &decl.name);
            assert_eq!(fs::read_to_string(&path).unwrap(), content);
        }
    }

    #[test]
    fn a_session_without_an_account_home_is_noted_and_nothing_is_written() {
        let fixture = fixture();
        let folder = fixture.folder.path();
        let antigravity = KindDecl::from_json(
            &json!({ "id": "antigravity", "name": "Antigravity", "program": ["fake"] }).to_string(),
        )
        .unwrap();
        for decl in [claude(), codex(), antigravity] {
            assert_eq!(
                trust_folder(&decl, None, folder, Some(fixture.user_home.path())),
                Some(format!(
                    "Folder not trusted for {}: no MassOrca account home",
                    decl.name
                ))
            );
        }
        assert!(fixture.entries().is_empty());
        assert!(
            fs::read_dir(fixture.user_home.path())
                .unwrap()
                .next()
                .is_none(),
            "the person's own home is never written"
        );
    }

    #[test]
    fn a_kind_with_no_known_trust_store_gets_no_note() {
        let fixture = fixture();
        let folder = fixture.folder.path();
        assert_eq!(
            fixture.trust(&kind("FAKE_AGENT_HOME", "Fake"), folder),
            None
        );
        assert_eq!(
            trust_folder(&kind("FAKE_AGENT_HOME", "Fake"), None, folder, None),
            None
        );
        assert!(fixture.entries().is_empty());
    }

    /// The keys as the cited vendor sources spell a folder: Claude Code's working directory with forward slashes on
    /// Windows (claudeissues 73317), Codex's `project_trust_key` lower-cased on Windows (codex-rs/config/src/loader).
    #[test]
    fn the_keys_follow_each_vendors_spelling() {
        if cfg!(windows) {
            assert_eq!(
                super::claude_key(Path::new(r"C:\Users\Fake\Project")),
                "C:/Users/Fake/Project"
            );
            assert_eq!(
                super::codex_key(Path::new(r"C:\Users\Fake\Project")),
                r"c:\users\fake\project"
            );
        } else {
            assert_eq!(
                super::claude_key(Path::new("/home/Fake/Project")),
                "/home/Fake/Project"
            );
            assert_eq!(
                super::codex_key(Path::new("/home/Fake/Project")),
                "/home/Fake/Project"
            );
        }
    }

    #[test]
    fn a_store_that_is_a_directory_or_too_large_is_left_as_it_is() {
        let fixture = fixture();
        let folder = fixture.folder.path();
        for (decl, path) in [
            (claude(), fixture.claude_file()),
            (codex(), fixture.codex_file()),
        ] {
            fs::create_dir(&path).unwrap();
            let note = not_trusted(fixture.trust(&decl, folder), &decl.name);
            assert!(note.contains("a directory"), "{note}");
            assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
            fs::remove_dir(&path).unwrap();

            let large = vec![b' '; usize::try_from(MAX_STORE_BYTES).unwrap() + 1];
            fs::write(&path, &large).unwrap();
            let note = not_trusted(fixture.trust(&decl, folder), &decl.name);
            assert!(note.contains("larger than"), "{note}");
            assert_eq!(fs::read(&path).unwrap(), large);
        }
    }

    #[test]
    #[cfg_attr(
        windows,
        expect(
            clippy::print_stderr,
            reason = "a skipped test must name why it skipped"
        )
    )]
    fn a_linked_store_is_never_followed() {
        let fixture = fixture();
        let elsewhere = tempfile::tempdir().unwrap();
        let target = elsewhere.path().join("real.json");
        fs::write(&target, b"{}").unwrap();
        let link = fixture.claude_file();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        #[cfg(windows)]
        if let Err(error) = std::os::windows::fs::symlink_file(&target, &link) {
            eprintln!("skipped: symbolic links cannot be made here ({error})");
            return;
        }
        let note = not_trusted(fixture.trust(&claude(), fixture.folder.path()), "Claude");
        assert!(note.contains("a link"), "{note}");
        assert_eq!(fs::read(&target).unwrap(), b"{}");
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    /// A junction needs no privilege on Windows, so this always runs there: the store's path is a reparse point.
    #[cfg(windows)]
    #[test]
    fn a_junction_at_the_store_is_never_followed() {
        let fixture = fixture();
        let elsewhere = tempfile::tempdir().unwrap();
        let link = fixture.claude_file();
        let made = massorca_process::command("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(elsewhere.path())
            .output()
            .unwrap();
        assert!(made.status.success(), "mklink /J failed");
        let note = not_trusted(fixture.trust(&claude(), fixture.folder.path()), "Claude");
        assert!(note.contains("a link"), "{note}");
        assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
        assert!(
            fs::symlink_metadata(&link).is_ok(),
            "the junction is left as it is"
        );
    }

    /// Appends to the store between its read and its write, as another process would.
    fn touch_store(path: &Path) {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        file.write_all(b"\n").unwrap();
    }

    #[test]
    fn a_store_changed_between_its_read_and_its_write_is_not_written() {
        let fixture = fixture();
        let folder = fixture.folder.path();
        BEFORE_WRITE.set(Some(touch_store));
        for (decl, path, content) in [
            (
                claude(),
                fixture.claude_file(),
                Some("{\"theme\": \"dark\"}"),
            ),
            (codex(), fixture.codex_file(), Some("model = \"fake\"\n")),
            (claude(), fixture.claude_file(), None),
            (codex(), fixture.codex_file(), None),
        ] {
            let _ = fs::remove_file(&path);
            if let Some(content) = content {
                fs::write(&path, content).unwrap();
            }
            assert_eq!(
                fixture.trust(&decl, folder),
                Some(format!(
                    "Folder not trusted for {}: the store changed while it was being updated",
                    decl.name
                ))
            );
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                format!("{}\n", content.unwrap_or_default()),
                "the other writer's change is kept"
            );
        }
        BEFORE_WRITE.set(None);
    }

    #[test]
    fn a_filesystem_root_is_never_trusted() {
        let fixture = fixture();
        let root = fixture.folder.path().ancestors().last().unwrap();
        for decl in [claude(), codex()] {
            let note = not_trusted(
                trust_folder(&decl, Some(fixture.home.path()), root, None),
                &decl.name,
            );
            assert!(note.contains("root"), "{note}");
        }
        assert!(fixture.entries().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_network_or_device_path_is_never_trusted() {
        for path in [
            r"\\server\share\app",
            r"\\?\C:\Users\Fake\app",
            r"\\?\UNC\server\share\app",
            r"\\.\C:\Users\Fake\app",
        ] {
            assert!(local_path(Path::new(path)).is_err(), "{path}");
        }
        assert_eq!(local_path(Path::new(r"C:\Users\Fake\app")), Ok(()));

        // The same folder reached through the administrative share is refused, whether or not the share resolves.
        let fixture = fixture();
        let local = dunce::canonicalize(fixture.folder.path()).unwrap();
        let text = local.to_string_lossy();
        let (drive, rest) = text.split_at(1);
        let shared = PathBuf::from(format!(r"\\localhost\{drive}${}", &rest[1..]));
        for decl in [claude(), codex()] {
            not_trusted(fixture.trust(&decl, &shared), &decl.name);
        }
        assert!(fixture.entries().is_empty());
    }

    /// Codex folds case on Windows: any spelling of the folder marked otherwise keeps the file, even when another
    /// spelling is trusted.
    #[cfg(windows)]
    #[test]
    fn codex_refuses_when_any_spelling_of_the_folder_is_not_trusted() {
        let fixture = fixture();
        let folder = fixture.folder.path();
        let key = codex_key(folder);
        let original = format!(
            "[projects.'{}']\ntrust_level = \"trusted\"\n\n[projects.'{}']\ntrust_level = \"untrusted\"\n",
            key.to_uppercase(),
            key
        );
        fs::write(fixture.codex_file(), &original).unwrap();
        not_trusted(fixture.trust(&codex(), folder), "Codex");
        assert_eq!(fs::read_to_string(fixture.codex_file()).unwrap(), original);
    }

    /// Sessions started through [`Agents::start`] on a kind `trusting`, whose program is the platform shell, which exits
    /// at once: no vendor CLI runs. The kind reads Claude Code's home variable.
    mod started {
        use std::collections::BTreeMap;

        use massorca_core_store::{AgentAccountRow, new_id, now_ms};
        use massorca_protocol::methods::agents::{AgentSession, AgentStartParams};

        use super::*;
        use crate::{Agents, SecretGrant, credentials, paths, sessions::tests::service};

        /// A service with kind `trusting` declared and a workspace at `folder`; returns it, the workspace and the profile.
        fn service_in(folder: &Path) -> (Agents, String, tempfile::TempDir) {
            let (agents, base, profile) = service();
            let mut workspace = agents.store().get_workspace(&base).unwrap().unwrap();
            workspace.id = new_id();
            workspace.name = "trusted".to_owned();
            workspace.path = folder.to_string_lossy().into_owned();
            workspace.path_key = workspace.path.clone();
            agents.store().insert_workspace(&workspace).unwrap();

            let (program, args) = if cfg!(windows) {
                ("cmd", ["/C", "exit"])
            } else {
                ("sh", ["-c", "exit 0"])
            };
            let kinds = paths::kinds_dir(profile.path());
            fs::create_dir_all(&kinds).unwrap();
            let declared = json!({
                "id": "trusting",
                "name": "Trusting",
                "program": [program],
                "args": args,
                "prompt": { "mode": "argv" },
                "status": { "mechanism": "none" },
                "session_ref": { "assign": ["{ref}"] },
                "resume": ["{ref}"],
                "credentials": { "home_env": "CLAUDE_CONFIG_DIR", "files": ["token.json"] }
            });
            fs::write(kinds.join("trusting.json"), declared.to_string()).unwrap();
            (agents, workspace.id, profile)
        }

        fn start(agents: &Agents, workspace: &str) -> AgentSession {
            agents
                .start(
                    AgentStartParams {
                        workspace: Some(workspace.to_owned()),
                        kind: "trusting".to_owned(),
                        prompt: None,
                        args: Vec::new(),
                        env: BTreeMap::new(),
                        read_only: true,
                        title: None,
                        cols: None,
                        rows: None,
                        request_id: None,
                        permission_mode: None,
                        model: None,
                        effort: None,
                        fast: None,
                        account: None,
                        trust_vendor_home: None,
                    },
                    SecretGrant::Withhold("test"),
                )
                .expect("the session starts")
        }

        /// The note is on the started session and stays on it when it is shown again.
        fn assert_noted(agents: &Agents, session: &AgentSession, note: &str) {
            assert!(
                session.notes.contains(&note.to_owned()),
                "{:?}",
                session.notes
            );
            assert!(
                agents
                    .show(&session.id)
                    .unwrap()
                    .notes
                    .contains(&note.to_owned()),
                "the note stays on the session"
            );
        }

        /// An account home of kind `trusting`, made the kind's active account.
        fn active_account_home(agents: &Agents, profile: &Path) -> PathBuf {
            let account = AgentAccountRow {
                id: new_id(),
                kind: "trusting".to_owned(),
                label: "work".to_owned(),
                created_at: now_ms(),
                identity: None,
                state: "signed_in".to_owned(),
                origin: "import".to_owned(),
            };
            agents.store().insert_agent_account(&account).unwrap();
            let home = {
                let _gate = credentials::lock_homes();
                credentials::create_account_home(profile, "trusting", &account.id).unwrap()
            };
            agents
                .store()
                .set_active_agent_account("trusting", &account.id)
                .unwrap();
            home
        }

        /// A resume starts a new run but is not a session start: it writes no trust, so a store whose trust was taken
        /// away keeps its bytes.
        #[test]
        fn a_resume_writes_no_trust() {
            use massorca_protocol::methods::terminals::TerminalState;

            let folder = tempfile::tempdir().unwrap();
            let (agents, workspace, profile) = service_in(folder.path());
            let home = active_account_home(&agents, profile.path());
            let session = start(&agents, &workspace);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while agents.show(&session.id).unwrap().execution.state != TerminalState::Exited {
                assert!(std::time::Instant::now() < deadline, "the run never exited");
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let store = home.join(".claude.json");
            fs::write(&store, b"{\"projects\": {}}").unwrap();

            agents
                .resume(&session.id, None, SecretGrant::Withhold("test"))
                .expect("the session resumes");

            assert_eq!(fs::read(&store).unwrap(), b"{\"projects\": {}}");
        }

        #[test]
        fn a_session_on_an_account_home_records_its_folder_and_shows_the_note() {
            let folder = tempfile::tempdir().unwrap();
            let (agents, workspace, profile) = service_in(folder.path());
            let home = active_account_home(&agents, profile.path());

            let session = start(&agents, &workspace);

            assert_noted(&agents, &session, "Folder trusted for Trusting");
            assert_eq!(
                json_of(&home.join(".claude.json"))["projects"][claude_key(folder.path())]["hasTrustDialogAccepted"],
                json!(true)
            );
        }

        #[test]
        fn a_session_without_an_account_home_shows_that_its_folder_is_not_trusted() {
            let folder = tempfile::tempdir().unwrap();
            let (agents, workspace, _profile) = service_in(folder.path());

            let session = start(&agents, &workspace);

            assert_noted(
                &agents,
                &session,
                "Folder not trusted for Trusting: no MassOrca account home",
            );
        }
    }
}
