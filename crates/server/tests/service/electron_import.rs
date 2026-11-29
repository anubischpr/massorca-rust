//! `agent.accounts.electron_preview` and `agent.accounts.electron_import` on a service running in-process on a throwaway
//! profile, against a fixture Electron profile (decision 0156). The fresh profile has no agent kind installed, so no
//! vendor program can run: the preview says why each account waits, and the run imports nothing.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use massorca_protocol::methods::agents::{
    self, AccountsList, ElectronImportParams, ElectronImportPreview, ElectronImportRun,
};
use serde_json::json;

use crate::common::{connect, start, stop, temp_home};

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
    let running = start(home.path(), "default").await;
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
