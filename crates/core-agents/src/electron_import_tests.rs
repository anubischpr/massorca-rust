//! Electron profile import against fixture profiles in throwaway folders. The built-in claude and codex kinds are used with
//! an empty program search, so no vendor program ever runs.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use massorca_protocol::methods::agents::{ElectronAccount, ImportResult};
use serde_json::{Value, json};

use crate::sessions::Agents;
use crate::sessions::tests::service_searching;
use crate::{BuiltInPackages, SearchEnv, VendorSearch};

const CLAUDE_TOKEN: &str = r#"{"claudeAiOauth":{"accessToken":"fake-claude-token-c1"}}"#;
const CODEX_TOKEN: &str = r#"{"tokens":{"access_token":"fake-codex-token-x1"}}"#;

/// A service whose program search finds nothing: an import's check cannot start any vendor program.
fn service() -> (Agents, tempfile::TempDir) {
    let (agents, _project, profile) = service_searching(
        Arc::new(BuiltInPackages),
        VendorSearch::fixed(SearchEnv {
            path: None,
            pathext: None,
        }),
    );
    (agents, profile)
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// The settings document of the fixture profile, with its login folders under `root`.
fn settings(root: &Path) -> Value {
    json!({
        "claudeManagedAccounts": [
            {
                "id": "c1", "email": "owner@example.com", "authMethod": "subscription-oauth",
                "organizationName": "Example Org",
                "managedAuthPath": root.join("claude-profiles/c1/home").display().to_string(),
                "createdAt": 1, "updatedAt": 1, "lastAuthenticatedAt": 1
            },
            {
                "id": "c2", "email": "second@example.com", "authMethod": "subscription-oauth",
                "managedAuthPath": root.join("claude-profiles/c2/home").display().to_string(),
                "createdAt": 2, "updatedAt": 2, "lastAuthenticatedAt": 2
            },
            {
                "id": "cw", "email": "wsl@example.com", "authMethod": "subscription-oauth",
                "managedAuthPath": "/home/me/.orca/claude", "managedAuthRuntime": "wsl", "wslDistro": "Ubuntu",
                "createdAt": 3, "updatedAt": 3, "lastAuthenticatedAt": 3
            }
        ],
        "activeClaudeManagedAccountId": "c2",
        "codexManagedAccounts": [
            {
                "id": "x1", "email": "owner@example.com", "workspaceLabel": "Personal",
                "managedHomePath": root.join("codex-accounts/x1/home").display().to_string(),
                "createdAt": 1, "updatedAt": 1, "lastAuthenticatedAt": 1
            }
        ],
        "activeCodexManagedAccountId": null,
        "activeCodexManagedAccountIdsByRuntime": { "host": "x1", "wsl": {} }
    })
}

/// A user-data folder of the Electron app: its profile index, the login folders, and no profile state yet.
fn electron_folder() -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    write(
        &root.join("orca-profile-index.json"),
        &json!({ "activeProfileId": "local-default", "profiles": [{ "id": "local-default", "kind": "local" }] })
            .to_string(),
    );
    write(
        &root.join("claude-profiles/c1/home/.credentials.json"),
        CLAUDE_TOKEN,
    );
    write(
        &root.join("claude-profiles/c1/home/.claude.json"),
        r#"{"oauthAccount":{"emailAddress":"owner@example.com"},"projects":{}}"#,
    );
    write(
        &root.join("claude-profiles/c2/home/.credentials.json"),
        r#"{"fake":"c2"}"#,
    );
    write(&root.join("codex-accounts/x1/home/auth.json"), CODEX_TOKEN);
    write(
        &root.join("codex-accounts/x1/home/config.toml"),
        "model = \"fake\"\n",
    );
    folder
}

/// Writes the settings into the fixture's `profile-state.db` and returns the open connection: kept open in WAL mode,
/// the settings stay in the write-ahead log, as while the Electron app runs.
fn profile_database(root: &Path, settings: &Value) -> rusqlite::Connection {
    let directory = root.join("profiles/local-default");
    fs::create_dir_all(&directory).unwrap();
    let connection = rusqlite::Connection::open(directory.join("profile-state.db")).unwrap();
    connection
        .execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;
             CREATE TABLE profile_state_documents (domain TEXT PRIMARY KEY NOT NULL, payload TEXT NOT NULL,
               domain_version INTEGER NOT NULL, revision INTEGER NOT NULL, updated_at INTEGER NOT NULL,
               content_hash TEXT NOT NULL);",
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO profile_state_documents VALUES ('settings', ?1, 1, 1, 1, 'hash')",
            [settings.to_string()],
        )
        .unwrap();
    connection
}

/// Every file under `root`, by its relative path, with its bytes.
fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let relative = path.strip_prefix(root).unwrap().display().to_string();
                files.insert(relative, fs::read(&path).unwrap());
            }
        }
    }
    files
}

fn find<'a>(accounts: &'a [ElectronAccount], id: &str) -> &'a ElectronAccount {
    accounts
        .iter()
        .find(|account| account.source_id == id)
        .unwrap_or_else(|| panic!("no account {id} in {accounts:?}"))
}

#[test]
fn the_preview_lists_the_accounts_and_their_subscriptions_and_writes_nothing() {
    let (agents, _profile) = service();
    let electron = electron_folder();
    let root = electron.path();
    let _running = profile_database(root, &settings(root));
    let before = snapshot(root);

    let preview = agents
        .electron_import_preview(root.to_str().unwrap(), None)
        .expect("the preview reads the profile");

    assert_eq!(preview.profile, "local-default");
    assert_eq!(preview.source, "profile-state.db");
    let owner = find(&preview.accounts, "c1");
    assert!(owner.importable, "{owner:?}");
    assert_eq!(owner.kind, "claude");
    assert_eq!(owner.label, "owner@example.com");
    assert_eq!(
        owner.subscription.as_deref(),
        Some("Claude subscription (Example Org)")
    );
    assert_eq!(owner.files, [".credentials.json", ".claude.json"]);
    assert!(!owner.active);
    assert!(find(&preview.accounts, "c2").active);
    let wsl = find(&preview.accounts, "cw");
    assert!(!wsl.importable);
    assert!(
        wsl.reason
            .as_deref()
            .unwrap()
            .contains("WSL distribution Ubuntu"),
        "{wsl:?}"
    );
    let codex = find(&preview.accounts, "x1");
    assert!(codex.importable && codex.active, "{codex:?}");
    assert_eq!(
        codex.subscription.as_deref(),
        Some("ChatGPT workspace Personal")
    );
    assert_eq!(codex.files, ["auth.json", "config.toml"]);
    assert!(!preview.not_imported.is_empty());

    let wire = serde_json::to_string(&preview).unwrap();
    assert!(!wire.contains("fake-claude-token") && !wire.contains("fake-codex-token"));
    assert!(
        agents.accounts_list("claude").unwrap().is_empty(),
        "a preview imports nothing"
    );
    assert_eq!(snapshot(root), before, "the Electron profile is untouched");
}

#[test]
fn the_run_carries_the_accounts_and_their_active_choice_over_and_leaves_the_source_as_it_was() {
    let (agents, profile) = service();
    let electron = electron_folder();
    let root = electron.path();
    let running = profile_database(root, &settings(root));
    let before = snapshot(root);

    let run = agents
        .electron_import_run(root.to_str().unwrap(), None)
        .expect("the import runs");

    assert_eq!(run.imported.len(), 3, "{:?}", run.imported);
    assert!(
        run.imported
            .iter()
            .all(|done| done.result == ImportResult::Imported),
        "{:?}",
        run.imported
    );
    let claude = agents.accounts_list("claude").unwrap();
    let mut labels: Vec<&str> = claude
        .iter()
        .map(|account| account.label.as_str())
        .collect();
    labels.sort_unstable();
    assert_eq!(labels, ["owner@example.com", "second@example.com"]);
    let active = claude
        .iter()
        .find(|account| account.active)
        .expect("an active account");
    assert_eq!(
        active.label, "second@example.com",
        "the Electron app's active account"
    );
    let codex = agents.accounts_list("codex").unwrap();
    assert_eq!(codex.len(), 1);
    assert!(codex[0].active);

    let owner = claude
        .iter()
        .find(|account| account.label == "owner@example.com")
        .unwrap();
    let home = crate::paths::valid_account_home(profile.path(), "claude", &owner.id).unwrap();
    assert_eq!(
        fs::read_to_string(home.join(".credentials.json")).unwrap(),
        CLAUDE_TOKEN
    );
    drop(running);
    // Closing the writer checkpoints its own log; only that writer changed the source.
    let after: BTreeMap<_, _> = snapshot(root)
        .into_iter()
        .filter(|(path, _)| !path.contains("profile-state.db"))
        .collect();
    let before: BTreeMap<_, _> = before
        .into_iter()
        .filter(|(path, _)| !path.contains("profile-state.db"))
        .collect();
    assert_eq!(after, before, "the login folders are untouched");

    let again = agents
        .electron_import_run(root.to_str().unwrap(), None)
        .expect("a second run runs");
    assert!(again.imported.is_empty(), "{:?}", again.imported);
    assert!(
        find(&again.preview.accounts, "c1")
            .reason
            .as_deref()
            .unwrap()
            .starts_with("already imported as account")
    );
    assert_eq!(agents.accounts_list("claude").unwrap().len(), 2);
}

#[test]
fn a_login_folder_outside_the_user_data_folder_is_refused() {
    let (agents, _profile) = service();
    let electron = electron_folder();
    let root = electron.path();
    let elsewhere = tempfile::tempdir().unwrap();
    write(&elsewhere.path().join(".credentials.json"), CLAUDE_TOKEN);
    fs::remove_dir_all(root.join("claude-profiles/c1")).unwrap();
    let mut settings = settings(root);
    settings["claudeManagedAccounts"][0]["managedAuthPath"] =
        json!(elsewhere.path().display().to_string());
    let _running = profile_database(root, &settings);

    let preview = agents
        .electron_import_preview(root.to_str().unwrap(), None)
        .unwrap();
    let owner = find(&preview.accounts, "c1");
    assert!(!owner.importable);
    assert!(
        owner
            .reason
            .as_deref()
            .unwrap()
            .contains("not found inside"),
        "{owner:?}"
    );
}

#[test]
fn a_profile_without_a_database_is_read_from_its_json_and_a_missing_login_file_is_named() {
    let (agents, _profile) = service();
    let electron = electron_folder();
    let root = electron.path();
    fs::remove_file(root.join("claude-profiles/c2/home/.credentials.json")).unwrap();
    write(
        &root.join("profiles/local-default/orca-data.json"),
        &json!({ "settings": settings(root) }).to_string(),
    );

    let preview = agents
        .electron_import_preview(root.to_str().unwrap(), None)
        .unwrap();
    assert_eq!(preview.source, "orca-data.json");
    assert!(find(&preview.accounts, "c1").importable);
    let second = find(&preview.accounts, "c2");
    assert!(!second.importable);
    assert!(
        second
            .reason
            .as_deref()
            .unwrap()
            .contains(".credentials.json (missing)"),
        "{second:?}"
    );
}

#[test]
fn a_relative_or_missing_source_is_refused() {
    let (agents, _profile) = service();
    for from in ["relative/folder", "C:/no/such/electron/folder"] {
        let refused = agents.electron_import_preview(from, None);
        assert!(refused.is_err(), "{from}");
    }
    let empty = tempfile::tempdir().unwrap();
    assert!(
        agents
            .electron_import_preview(empty.path().to_str().unwrap(), None)
            .is_err()
    );
    assert!(
        agents
            .electron_import_preview(
                electron_folder().path().to_str().unwrap(),
                Some("../escape")
            )
            .is_err()
    );
}
