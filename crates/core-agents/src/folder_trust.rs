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

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use toml_edit::{DocumentMut, Item, Table};

use crate::credentials::{self, MISSING};
use crate::kind::KindDecl;
use crate::state_file::{self, NOT_AN_OBJECT};

/// The largest trust store read: Claude Code's `.claude.json` holds project history and grows large (decision 0099).
const MAX_STORE_BYTES: u64 = 64 * 1024 * 1024;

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

/// The canonical `folder`, when it may be trusted: an absolute folder that exists and is neither one of `homes` nor a
/// folder above one.
fn exact_folder(folder: &Path, homes: &[Option<&Path>]) -> Result<PathBuf, String> {
    if !folder.is_absolute() {
        return Err("the folder is not an absolute path".to_owned());
    }
    let canonical =
        dunce::canonicalize(folder).map_err(|_| "the folder cannot be resolved".to_owned())?;
    for home in homes.iter().flatten() {
        let home = dunce::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
        if home.starts_with(&canonical) {
            return Err("the folder is a home folder or holds one".to_owned());
        }
    }
    Ok(canonical)
}

/// The store's bytes, `None` when it is missing. A link, anything but a regular file or a file over the cap is refused.
fn read_store(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match credentials::read_capped(path, MAX_STORE_BYTES) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(reason) if reason == MISSING => Ok(None),
        Err(reason) => Err(format!("its trust store cannot be used ({reason})")),
    }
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
    let mut state = match read_store(&home.join(CLAUDE_FILE))? {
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
    state_file::replace(home, CLAUDE_FILE, &state_file::to_bytes(state))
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
/// table, with the rest of the file kept as it is written. A folder the person marked otherwise is left as it is.
fn trust_codex(home: &Path, canonical: &Path) -> Result<(), String> {
    let mut doc = match read_store(&home.join(CODEX_FILE))? {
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
    // Codex folds key case on Windows, so an entry spelled in another case is the folder's own.
    let key = if cfg!(windows) {
        projects
            .iter()
            .map(|(existing, _)| existing)
            .find(|existing| existing.eq_ignore_ascii_case(&key))
            .map_or(key.clone(), str::to_owned)
    } else {
        key
    };
    match projects.get_mut(&key) {
        Some(project) => {
            let project = project
                .as_table_like_mut()
                .ok_or("its entry for the folder is not a table")?;
            match project.get(CODEX_TRUST_LEVEL) {
                Some(level) if level.as_str() == Some(CODEX_TRUSTED) => return Ok(()),
                Some(_) => return Err("the folder is marked otherwise there".to_owned()),
                None => {
                    project.insert(CODEX_TRUST_LEVEL, toml_edit::value(CODEX_TRUSTED));
                }
            }
        }
        None => {
            let mut project = Table::new();
            project.insert(CODEX_TRUST_LEVEL, toml_edit::value(CODEX_TRUSTED));
            projects.insert(&key, Item::Table(project));
        }
    }
    state_file::replace(home, CODEX_FILE, doc.to_string().as_bytes())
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

        #[test]
        fn a_session_on_an_account_home_records_its_folder_and_shows_the_note() {
            let folder = tempfile::tempdir().unwrap();
            let (agents, workspace, profile) = service_in(folder.path());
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
                credentials::create_account_home(profile.path(), "trusting", &account.id).unwrap()
            };
            agents
                .store()
                .set_active_agent_account("trusting", &account.id)
                .unwrap();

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
