//! Electron profile import against fixture profiles in throwaway folders. The built-in claude and codex kinds are used with
//! an empty program search, so no vendor program ever runs.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use massorca_core_store::{AgentAccountRow, new_id};
use massorca_core_vault::{Scope, SecretValue, Vault};
use massorca_protocol::methods::agents::{
    ApiKeyImportResult, ElectronAccount, ElectronApiKey, ElectronApiKeyImported, ImportResult,
};
use serde_json::{Value, json};

use crate::electron_import::VaultTarget;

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

    let copies = crate::paths::agents_dir(profile.path()).join("electron-copies");
    assert_eq!(
        fs::read_dir(&copies).unwrap().count(),
        0,
        "the database copy is deleted"
    );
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

/// Records an account of `kind` with `label` and `identity`, as an earlier import or sign-in left it.
fn existing_account(agents: &Agents, kind: &str, label: &str, identity: Option<&str>) {
    agents
        .store()
        .insert_agent_account(&AgentAccountRow {
            id: new_id(),
            kind: kind.to_owned(),
            label: label.to_owned(),
            created_at: 1,
            identity: identity.map(str::to_owned),
            state: "signed_in".to_owned(),
            origin: "import".to_owned(),
        })
        .unwrap();
}

/// A JSON-only Electron profile whose Claude accounts are `accounts`, each with a login folder named by its id.
fn claude_profile(root: &Path, accounts: Value) {
    for account in accounts.as_array().unwrap() {
        let id = account["id"].as_str().unwrap();
        write(
            &root.join(format!("claude-profiles/{id}/home/.credentials.json")),
            r#"{"fake":true}"#,
        );
    }
    write(
        &root.join("profiles/local-default/orca-data.json"),
        &json!({ "settings": { "claudeManagedAccounts": accounts } }).to_string(),
    );
}

#[test]
fn only_a_recorded_identity_equal_to_the_email_marks_an_account_imported() {
    let (agents, _profile) = service();
    let electron = electron_folder();
    let root = electron.path();
    claude_profile(
        root,
        json!([
            { "id": "a1", "email": "owner@example.com" },
            { "id": "a2", "email": "bob@x.com" },
            { "id": "a3", "email": "carol@x.com" }
        ]),
    );
    existing_account(&agents, "claude", "work", Some(" Owner@Example.COM "));
    existing_account(&agents, "claude", "other", Some("jimbob@x.com"));
    existing_account(&agents, "claude", "carol@x.com", None);

    let preview = agents
        .electron_import_preview(root.to_str().unwrap(), None)
        .unwrap();
    let owner = find(&preview.accounts, "a1");
    assert!(!owner.importable);
    assert!(
        owner
            .reason
            .as_deref()
            .unwrap()
            .starts_with("already imported as account"),
        "{owner:?}"
    );
    assert!(
        find(&preview.accounts, "a2").importable,
        "jimbob@x.com is not bob@x.com"
    );
    assert!(
        find(&preview.accounts, "a3").importable,
        "a label equal to the email proves nothing"
    );
}

#[test]
fn accounts_without_an_email_do_not_block_each_other() {
    let (agents, _profile) = service();
    let electron = electron_folder();
    let root = electron.path();
    claude_profile(root, json!([{ "id": "n1" }, { "id": "n2", "email": "" }]));
    existing_account(&agents, "claude", "electron claude", None);

    let run = agents
        .electron_import_run(root.to_str().unwrap(), None)
        .unwrap();
    assert!(find(&run.preview.accounts, "n1").importable);
    assert!(find(&run.preview.accounts, "n2").importable);
    assert_eq!(run.imported.len(), 2, "{:?}", run.imported);
    assert!(
        run.imported
            .iter()
            .all(|done| done.result == ImportResult::Imported)
    );
}

#[test]
fn a_stray_copy_is_swept_and_no_copy_is_left() {
    let (agents, profile) = service();
    let electron = electron_folder();
    let root = electron.path();
    let _running = profile_database(root, &settings(root));
    let copies = crate::paths::agents_dir(profile.path()).join("electron-copies");
    write(
        &copies.join("stray").join("profile-state.db"),
        "left by a crash",
    );

    agents
        .electron_import_preview(root.to_str().unwrap(), None)
        .unwrap();
    assert_eq!(
        fs::read_dir(&copies).unwrap().count(),
        0,
        "the stray copy is swept"
    );
}

#[test]
fn a_login_folder_that_is_the_user_data_folder_itself_is_refused() {
    let (agents, _profile) = service();
    let electron = electron_folder();
    let root = electron.path();
    fs::remove_dir_all(root.join("claude-profiles/c1")).unwrap();
    write(&root.join(".credentials.json"), CLAUDE_TOKEN);
    let mut settings = settings(root);
    settings["claudeManagedAccounts"][0]["managedAuthPath"] = json!(root.display().to_string());
    write(
        &root.join("profiles/local-default/orca-data.json"),
        &json!({ "settings": settings }).to_string(),
    );

    let preview = agents
        .electron_import_preview(root.to_str().unwrap(), None)
        .unwrap();
    let owner = find(&preview.accounts, "c1");
    assert!(!owner.importable, "{owner:?}");
}

#[cfg(windows)]
#[test]
fn network_and_device_paths_are_refused_by_both_imports() {
    let (agents, _profile) = service();
    for from in [
        r"\\server\share\orca",
        r"\\?\UNC\server\share\orca",
        r"\\?\GLOBALROOT\Device\orca",
        r"\\.\C:\orca",
        "//server/share/orca",
    ] {
        let refused = agents.electron_import_preview(from, None).expect_err(from);
        assert!(
            refused.message.contains("network or device path"),
            "{from}: {}",
            refused.message
        );
        let imported = agents
            .accounts_import("claude", Some(from), None)
            .expect("an answer");
        assert_eq!(imported.result, ImportResult::Failed, "{from}");
        assert!(
            imported
                .reason
                .as_deref()
                .unwrap_or_default()
                .contains("network or device path"),
            "{from}: {imported:?}"
        );
    }
    assert!(crate::credentials::refuse_network_path(Path::new(r"\\?\C:\Users\me")).is_ok());
    assert!(crate::credentials::refuse_network_path(Path::new(r"C:\Users\me")).is_ok());
}

#[cfg(windows)]
#[test]
fn a_profile_folder_that_leads_outside_the_user_data_folder_is_refused() {
    let (agents, _profile) = service();
    let electron = electron_folder();
    let root = electron.path();
    let elsewhere = tempfile::tempdir().unwrap();
    write(
        &elsewhere.path().join("orca-data.json"),
        &json!({ "settings": settings(root) }).to_string(),
    );
    fs::create_dir_all(root.join("profiles")).unwrap();
    junction::create(elsewhere.path(), root.join("profiles/local-default")).unwrap();

    let refused = agents
        .electron_import_preview(root.to_str().unwrap(), None)
        .expect_err("a profile outside the folder is refused");
    assert!(
        refused.message.contains("resolves outside"),
        "{}",
        refused.message
    );
}

#[cfg(windows)]
#[test]
fn a_network_login_folder_in_the_settings_is_refused_before_it_is_resolved() {
    let (agents, _profile) = service();
    let electron = electron_folder();
    let root = electron.path();
    // The derived folder is gone, so the folder the settings name is the one tried.
    fs::remove_dir_all(root.join("claude-profiles/c1")).unwrap();
    let mut settings = settings(root);
    settings["claudeManagedAccounts"][0]["managedAuthPath"] =
        json!(r"\\localhost\massorca-no-such-share\home");
    write(
        &root.join("profiles/local-default/orca-data.json"),
        &json!({ "settings": settings }).to_string(),
    );

    let preview = agents
        .electron_import_preview(root.to_str().unwrap(), None)
        .unwrap();
    let owner = find(&preview.accounts, "c1");
    assert!(!owner.importable, "{owner:?}");
    assert!(
        owner
            .reason
            .as_deref()
            .unwrap()
            .contains("network or device path"),
        "{owner:?}"
    );
    assert!(find(&preview.accounts, "c2").importable);
}

fn find_key<'a>(keys: &'a [ElectronApiKey], name: &str) -> &'a ElectronApiKey {
    keys.iter()
        .find(|key| key.name == name)
        .unwrap_or_else(|| panic!("no api key {name} in {keys:?}"))
}

fn find_key_outcome<'a>(
    keys: &'a [ElectronApiKeyImported],
    name: &str,
) -> &'a ElectronApiKeyImported {
    keys.iter()
        .find(|key| key.name == name)
        .unwrap_or_else(|| panic!("no api key outcome {name} in {keys:?}"))
}

fn file_vault(agents: &Agents, profile_dir: &Path) -> Vault {
    Vault::new(agents.store().clone(), profile_dir.join("vault"), true)
}

#[test]
fn preview_and_run_seal_plaintext_api_keys_into_vault_and_never_leak_values() {
    let (agents, profile) = service();
    let vault = file_vault(&agents, profile.path());
    let electron = tempfile::tempdir().unwrap();
    let root = electron.path();
    write(
        &root.join("orca-profile-index.json"),
        &json!({ "activeProfileId": "local-default", "profiles": [{ "id": "local-default", "kind": "local" }] })
            .to_string(),
    );

    let mut cfg = json!({
        "openaiApiKey": "fake-openai-key-111",
        "jevApiKey": "[redacted]",
        "apiKeys": {
            "anthropic": "fake-anthropic-key-222",
            "CUSTOM_TOKEN": { "mode": "plaintext", "value": "fake-custom-token-333" }
        },
        "secrets": {
            "PATH": "/tmp/should-be-refused",
            "123BAD": "bad-name-value"
        }
    });
    cfg["claudeManagedAccounts"] = json!([]);
    let _running = profile_database(root, &cfg);
    write(
        &root.join(".orca/minimax-api-key.enc"),
        "minimax:plaintext:fake-minimax-key-444",
    );
    write(
        &root.join(".orca/opencode-go-api-key.enc"),
        r#"{"encrypted":true,"ciphertext":"AQAA-fake-safestorage-blob"}"#,
    );
    let before = snapshot(root);

    let preview = agents
        .electron_import_preview(root.to_str().unwrap(), None)
        .expect("preview reads api keys");
    let preview_wire = serde_json::to_string(&preview).unwrap();
    for secret in [
        "fake-openai-key-111",
        "fake-anthropic-key-222",
        "fake-custom-token-333",
        "fake-minimax-key-444",
        "AQAA-fake-safestorage-blob",
        "/tmp/should-be-refused",
    ] {
        assert!(!preview_wire.contains(secret), "preview leaked {secret}");
    }
    assert!(find_key(&preview.api_keys, "OPENAI_API_KEY").importable);
    assert!(find_key(&preview.api_keys, "ANTHROPIC_API_KEY").importable);
    assert!(find_key(&preview.api_keys, "CUSTOM_TOKEN").importable);
    assert!(find_key(&preview.api_keys, "MINIMAX_API_KEY").importable);
    assert!(!find_key(&preview.api_keys, "OPENCODE_API_KEY").importable);
    assert!(
        find_key(&preview.api_keys, "OPENCODE_API_KEY")
            .reason
            .as_deref()
            .unwrap()
            .contains("safeStorage")
    );
    assert!(!find_key(&preview.api_keys, "PATH").importable);
    assert!(!find_key(&preview.api_keys, "123BAD").importable);
    assert!(!find_key(&preview.api_keys, "JEV_API_KEY").importable);
    assert_eq!(vault.status().unwrap().count, 0, "preview writes nothing");
    assert_eq!(snapshot(root), before);

    let run = agents
        .electron_import_run_into_vault(
            root.to_str().unwrap(),
            None,
            Some(VaultTarget::Vault(&vault)),
        )
        .expect("run seals api keys");
    let run_wire = serde_json::to_string(&run).unwrap();
    for secret in [
        "fake-openai-key-111",
        "fake-anthropic-key-222",
        "fake-custom-token-333",
        "fake-minimax-key-444",
    ] {
        assert!(!run_wire.contains(secret), "run leaked {secret}");
    }
    for name in [
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "CUSTOM_TOKEN",
        "MINIMAX_API_KEY",
    ] {
        assert_eq!(
            find_key_outcome(&run.api_keys, name).result,
            ApiKeyImportResult::Imported,
            "{name}: {:?}",
            run.api_keys
        );
    }
    for name in ["OPENCODE_API_KEY", "PATH", "123BAD", "JEV_API_KEY"] {
        assert_eq!(
            find_key_outcome(&run.api_keys, name).result,
            ApiKeyImportResult::Skipped,
            "{name}: {:?}",
            run.api_keys
        );
    }

    let env = vault
        .environment_for("any-project")
        .expect("vault env opens");
    let get_env = |name: &str| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.expose());
    assert_eq!(get_env("OPENAI_API_KEY"), Some("fake-openai-key-111"));
    assert_eq!(get_env("ANTHROPIC_API_KEY"), Some("fake-anthropic-key-222"));
    assert_eq!(get_env("CUSTOM_TOKEN"), Some("fake-custom-token-333"));
    assert_eq!(get_env("MINIMAX_API_KEY"), Some("fake-minimax-key-444"));
    assert_eq!(get_env("OPENCODE_API_KEY"), None);
    assert_eq!(get_env("PATH"), None);

    // Verify stored ciphertext in the store never holds plaintext and no file in profile contains plaintext.
    let stored = agents
        .store()
        .find_secret("global", "OPENAI_API_KEY")
        .unwrap()
        .expect("secret row exists");
    assert!(
        !stored
            .ciphertext
            .windows(b"fake-openai-key-111".len())
            .any(|w| w == b"fake-openai-key-111"),
        "vault ciphertext must never contain plaintext"
    );
    for (_, bytes) in snapshot(profile.path()) {
        assert!(
            !bytes
                .windows(b"fake-openai-key-111".len())
                .any(|w| w == b"fake-openai-key-111"),
            "profile files must never contain plaintext"
        );
    }
}

#[test]
fn existing_vault_secrets_and_case_clashes_are_skipped_without_overwriting() {
    let (agents, profile) = service();
    let vault = file_vault(&agents, profile.path());
    vault
        .set(
            &Scope::Global,
            "OPENAI_API_KEY",
            &SecretValue::new("keep-existing-openai".to_owned()).unwrap(),
            false,
        )
        .unwrap();
    vault
        .set(
            &Scope::Project("p1".to_owned()),
            "ProjectKey",
            &SecretValue::new("project-val".to_owned()).unwrap(),
            false,
        )
        .unwrap();

    let electron = tempfile::tempdir().unwrap();
    let root = electron.path();
    write(
        &root.join("orca-data.json"),
        &json!({
            "settings": {
                "openaiApiKey": "new-should-skip",
                "anthropicApiKey": "fresh-anthropic",
                "apiKeys": {
                    "projectkey": "clash-should-skip"
                }
            }
        })
        .to_string(),
    );

    let run = agents
        .electron_import_run_into_vault(
            root.to_str().unwrap(),
            None,
            Some(VaultTarget::Vault(&vault)),
        )
        .unwrap();
    assert_eq!(
        find_key_outcome(&run.api_keys, "OPENAI_API_KEY").result,
        ApiKeyImportResult::Skipped
    );
    assert_eq!(
        find_key_outcome(&run.api_keys, "projectkey").result,
        ApiKeyImportResult::Skipped
    );
    assert_eq!(
        find_key_outcome(&run.api_keys, "ANTHROPIC_API_KEY").result,
        ApiKeyImportResult::Imported
    );

    let env = vault.environment_for("any-project").unwrap();
    let get_env = |name: &str| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.expose());
    assert_eq!(get_env("OPENAI_API_KEY"), Some("keep-existing-openai"));
    assert_eq!(get_env("ANTHROPIC_API_KEY"), Some("fresh-anthropic"));
}

#[test]
fn locked_vault_and_withheld_target_handle_api_keys_cleanly() {
    let (agents, profile) = service();
    let vault = file_vault(&agents, profile.path());
    vault
        .set(
            &Scope::Global,
            "EXISTING_KEY",
            &SecretValue::new("existing".to_owned()).unwrap(),
            false,
        )
        .unwrap();

    let electron = tempfile::tempdir().unwrap();
    let root = electron.path();
    write(
        &root.join("orca-data.json"),
        &json!({
            "settings": {
                "geminiApiKey": "fake-gemini-secret-555"
            }
        })
        .to_string(),
    );

    // Withheld target skips importable keys cleanly and writes nothing.
    let withheld = agents
        .electron_import_run_into_vault(
            root.to_str().unwrap(),
            None,
            Some(VaultTarget::Withheld("requires host-admin permission")),
        )
        .unwrap();
    let outcome = find_key_outcome(&withheld.api_keys, "GEMINI_API_KEY");
    assert_eq!(outcome.result, ApiKeyImportResult::Skipped);
    assert_eq!(
        outcome.reason.as_deref(),
        Some("requires host-admin permission")
    );

    // Lock the vault by deleting its key file; import fails cleanly without leaking the secret value.
    fs::remove_file(profile.path().join("vault/key")).unwrap();
    let locked_vault = file_vault(&agents, profile.path());
    let failed = agents
        .electron_import_run_into_vault(
            root.to_str().unwrap(),
            None,
            Some(VaultTarget::Vault(&locked_vault)),
        )
        .unwrap();
    let outcome = find_key_outcome(&failed.api_keys, "GEMINI_API_KEY");
    assert_eq!(outcome.result, ApiKeyImportResult::Failed);
    assert!(
        !serde_json::to_string(&failed)
            .unwrap()
            .contains("fake-gemini-secret-555")
    );
}

#[cfg(windows)]
#[test]
fn a_linked_orca_folder_outside_the_user_data_folder_is_ignored() {
    let (agents, profile) = service();
    let vault = file_vault(&agents, profile.path());
    let electron = tempfile::tempdir().unwrap();
    let root = electron.path();
    let elsewhere = tempfile::tempdir().unwrap();
    write(
        &elsewhere.path().join("minimax-api-key.enc"),
        "minimax:plaintext:must-never-be-read",
    );
    write(
        &root.join("orca-data.json"),
        &json!({ "settings": {} }).to_string(),
    );
    junction::create(elsewhere.path(), root.join(".orca")).unwrap();

    let run = agents
        .electron_import_run_into_vault(
            root.to_str().unwrap(),
            None,
            Some(VaultTarget::Vault(&vault)),
        )
        .unwrap();
    assert!(run.api_keys.is_empty(), "{:?}", run.api_keys);
    assert_eq!(vault.status().unwrap().count, 0);
}
