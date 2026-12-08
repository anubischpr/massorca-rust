//! `agent.accounts.electron_preview` and `agent.accounts.electron_import` on a service running in-process on a throwaway
//! profile, against a fixture Electron profile (decision 0156). The fresh profile has no agent kind installed, so no
//! vendor program can run: the preview says why each account waits, and the run imports nothing.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use massorca_protocol::methods::agents::{
    self, AccountsList, ApiKeyImportResult, ElectronImportParams, ElectronImportPreview,
    ElectronImportRun,
};
use massorca_protocol::methods::events::TOPIC_SECRET_CHANGED;
use massorca_protocol::methods::secrets::{self, SecretList, SecretListParams, SecretStatus};
use massorca_server::{RunningService, Service, VaultOptions};
use serde_json::json;

use crate::common::{connect, service_config, stop, temp_home};
use crate::network::{client_side, offer, pair, start_listening_file_vault};

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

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

/// An Electron user-data folder from before profiles: `orca-data.json` with one Claude account and its login folder.
fn electron_folder() -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    write(
        &root.join("orca-data.json"),
        &json!({ "settings": {
            "claudeManagedAccounts": [{ "id": "c1", "email": "owner@example.com", "authMethod": "subscription-oauth" }],
            "activeClaudeManagedAccountId": "c1"
        }})
        .to_string(),
    );
    write(
        &root.join("claude-profiles/c1/home/.credentials.json"),
        r#"{"fake":"token-c1"}"#,
    );
    folder
}

#[tokio::test(flavor = "multi_thread")]
async fn the_service_previews_and_runs_an_electron_import_without_touching_the_source() {
    let home = temp_home();
    let running = start_file_vault(home.path()).await;
    let client = connect(home.path(), "default").await;
    let electron = electron_folder();
    let before = snapshot(electron.path());
    let params = ElectronImportParams {
        from: electron.path().display().to_string(),
        profile: None,
    };

    let preview: ElectronImportPreview = client
        .call(agents::ACCOUNTS_ELECTRON_PREVIEW, &params)
        .await
        .expect("the preview is answered");
    assert_eq!(preview.source, "orca-data.json");
    assert_eq!(preview.accounts.len(), 1, "{preview:?}");
    let account = &preview.accounts[0];
    assert_eq!(account.kind, "claude");
    assert_eq!(account.label, "owner@example.com");
    assert!(account.active);
    assert!(
        !account.importable && account.reason.is_some(),
        "the kind is not installed on a fresh profile: {account:?}"
    );

    let run: ElectronImportRun = client
        .call(agents::ACCOUNTS_ELECTRON_IMPORT, &params)
        .await
        .expect("the run is answered");
    assert!(run.imported.is_empty(), "{run:?}");
    let listed: AccountsList = client
        .call(agents::ACCOUNTS_LIST, &json!({ "kind": "claude" }))
        .await
        .expect("the accounts are listed");
    assert!(listed.accounts.is_empty());
    assert!(!serde_json::to_string(&run).unwrap().contains("token-c1"));

    let refused = client
        .call::<_, ElectronImportPreview>(
            agents::ACCOUNTS_ELECTRON_PREVIEW,
            &ElectronImportParams {
                from: "relative/folder".to_owned(),
                profile: None,
            },
        )
        .await;
    assert!(refused.is_err());
    assert_eq!(
        snapshot(electron.path()),
        before,
        "the Electron profile is untouched"
    );
    drop(client);
    stop(running).await;
}

async fn start_file_vault(home: &Path) -> RunningService {
    Service::start_with(
        service_config(home, "default"),
        VaultOptions { force_file: true },
    )
    .await
    .expect("the service starts")
}

fn electron_with_api_keys() -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    write(
        &root.join("orca-data.json"),
        &json!({
            "settings": {
                "openaiApiKey": "fake-service-openai-key",
                "secrets": {
                    "PATH": "/tmp/dangerous-path"
                }
            }
        })
        .to_string(),
    );
    write(
        &root.join(".orca/minimax-api-key.enc"),
        r#"{"mode":"plaintext","value":"fake-service-minimax-key"}"#,
    );
    write(
        &root.join(".orca/opencode-go-api-key.enc"),
        r#"{"encrypted":true,"ciphertext":"AQAA-service-encrypted"}"#,
    );
    folder
}

#[tokio::test(flavor = "multi_thread")]
async fn the_service_seals_electron_api_keys_into_the_vault_and_skips_encrypted_or_existing_keys() {
    let home = temp_home();
    let running = start_file_vault(home.path()).await;
    let client = connect(home.path(), "default").await;
    let mut events = client.subscribe_events().await.expect("events open");
    let electron = electron_with_api_keys();
    let before = snapshot(electron.path());
    let params = ElectronImportParams {
        from: electron.path().display().to_string(),
        profile: None,
    };

    let preview: ElectronImportPreview = client
        .call(agents::ACCOUNTS_ELECTRON_PREVIEW, &params)
        .await
        .expect("preview answers");
    assert_eq!(preview.api_keys.len(), 4, "{preview:?}");
    let preview_wire = serde_json::to_string(&preview).unwrap();
    assert!(!preview_wire.contains("fake-service-openai-key"));
    assert!(!preview_wire.contains("fake-service-minimax-key"));
    let before_list: SecretList = client
        .call(secrets::LIST, &SecretListParams::default())
        .await
        .expect("secret.list");
    assert!(before_list.secrets.is_empty(), "preview writes no secrets");

    let run: ElectronImportRun = client
        .call(agents::ACCOUNTS_ELECTRON_IMPORT, &params)
        .await
        .expect("import runs");
    let run_wire = serde_json::to_string(&run).unwrap();
    assert!(!run_wire.contains("fake-service-openai-key"));
    assert!(!run_wire.contains("fake-service-minimax-key"));

    let outcome = |name: &str| {
        run.api_keys
            .iter()
            .find(|k| k.name == name)
            .unwrap_or_else(|| panic!("missing {name} in {:?}", run.api_keys))
    };
    assert_eq!(
        outcome("OPENAI_API_KEY").result,
        ApiKeyImportResult::Imported
    );
    assert_eq!(
        outcome("MINIMAX_API_KEY").result,
        ApiKeyImportResult::Imported
    );
    assert_eq!(
        outcome("OPENCODE_API_KEY").result,
        ApiKeyImportResult::Skipped
    );
    assert_eq!(outcome("PATH").result, ApiKeyImportResult::Skipped);

    let listed: SecretList = client
        .call(secrets::LIST, &SecretListParams::default())
        .await
        .expect("secret.list");
    let mut names: Vec<&str> = listed.secrets.iter().map(|s| s.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["MINIMAX_API_KEY", "OPENAI_API_KEY"]);
    assert!(listed.secrets.iter().all(|s| s.scope == "global"));

    let status: SecretStatus = client.call(secrets::STATUS, &()).await.expect("status");
    assert_eq!(status.protection, "file");
    assert_eq!(status.state, "ready");
    assert_eq!(status.count, 2);

    let mut changed_ids = Vec::new();
    while changed_ids.len() < 2 {
        let item = tokio::time::timeout(crate::common::REPLY_WAIT, events.next())
            .await
            .expect("secret.changed arrives")
            .expect("event")
            .expect("valid frame");
        if item["topic"] == TOPIC_SECRET_CHANGED {
            changed_ids.push(item["id"].as_str().unwrap().to_owned());
        }
    }
    changed_ids.sort_unstable();
    assert_eq!(
        changed_ids,
        ["global/MINIMAX_API_KEY", "global/OPENAI_API_KEY"]
    );

    // Re-running skips already-stored secrets cleanly.
    let rerun: ElectronImportRun = client
        .call(agents::ACCOUNTS_ELECTRON_IMPORT, &params)
        .await
        .expect("rerun answers");
    assert!(
        rerun
            .api_keys
            .iter()
            .all(|k| k.result == ApiKeyImportResult::Skipped),
        "{:?}",
        rerun.api_keys
    );
    assert_eq!(snapshot(electron.path()), before);
    drop(client);
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_non_host_admin_device_cannot_import_electron_api_keys_into_the_vault() {
    let home = temp_home();
    let running = start_listening_file_vault(home.path()).await;
    let (_client_home, hosts) = client_side();
    let (device, _) = pair(&hosts, &offer(home.path(), false, None).await, "workspace")
        .await
        .expect("the device pairs");
    let electron = electron_with_api_keys();
    let params = ElectronImportParams {
        from: electron.path().display().to_string(),
        profile: None,
    };

    let run: ElectronImportRun = device
        .call(agents::ACCOUNTS_ELECTRON_IMPORT, &params)
        .await
        .expect("workspace device call succeeds without vault writes");
    let openai = run
        .api_keys
        .iter()
        .find(|k| k.name == "OPENAI_API_KEY")
        .unwrap();
    assert_eq!(openai.result, ApiKeyImportResult::Skipped);
    assert!(
        openai.reason.as_deref().unwrap().contains("host-admin"),
        "{openai:?}"
    );

    let listed: SecretList = device
        .call(secrets::LIST, &SecretListParams::default())
        .await
        .expect("secret.list");
    assert!(listed.secrets.is_empty());

    drop(device);
    stop(running).await;
}
