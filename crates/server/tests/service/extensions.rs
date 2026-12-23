//! `extensions.*`: the wire shapes, the consent rules, the events published after each change, and the remove guards
//! other features register.

use std::path::Path;

use base64::Engine as _;
use massorca_core_extensions::HookError;
use massorca_core_store::{
    AgentSessionRow, ProjectKind, ProjectRow, RunExit, RunExitReason, RunMode, Store,
    WorkspaceKind, WorkspaceRow, WorkspaceState, new_id, now_ms,
};
use massorca_protocol::codes;
use massorca_protocol::methods::events::{self, ChangeEvent};
use massorca_protocol::methods::extensions::{
    CliPlanState, ExtensionAssetParams, ExtensionInstallParams, ExtensionRemoveParams,
    ExtensionRollbackParams, ExtensionRunAction, ExtensionRunOutcome, ExtensionSetEnabledParams,
    ExtensionState, ExtensionUpdateParams, RiskLevel,
};
use serde_json::json;
use tokio::time::timeout;

use super::common::{connect, profile, remote_code, start, stop, temp_home};

/// An agent package `acme.kit` with no CLI block, so installing it runs nothing.
fn write_package(dir: &Path) {
    let manifest = json!({
        "id": "acme.kit", "name": "Kit", "version": "1.2.0", "publisher": "acme",
        "description": "A coding agent.", "api": "1.0", "requires": { "massorca": ">=0.1.0" },
        "surfaces": ["desktop"], "modes": ["workspaces"],
        "permissions": [
            { "kind": "process", "scope": { "programs": ["kit"] }, "reason": "Runs the agent." }
        ],
        "contributes": { "agentAdapters": [{ "id": "kit", "kind": "agents/kit.json" }] },
        "listing": { "logo": "media/logo.svg", "mention": "kit" }
    });
    std::fs::create_dir_all(dir.join("agents")).expect("agents folder");
    std::fs::create_dir_all(dir.join("media")).expect("media folder");
    std::fs::write(dir.join("extension.json"), manifest.to_string()).expect("manifest");
    std::fs::write(dir.join("agents/kit.json"), r#"{"id":"kit"}"#).expect("declaration");
    std::fs::write(dir.join("media/logo.svg"), "<svg/>").expect("logo");
}

async fn next_event(subscription: &mut massorca_client::Subscription) -> ChangeEvent {
    timeout(
        super::common::REPLY_WAIT,
        subscription.next_as::<ChangeEvent>(),
    )
    .await
    .expect("an event arrives")
    .expect("the stream is open")
    .expect("the event decodes")
}

#[tokio::test]
async fn the_catalogue_lists_the_agent_and_tool_packages_and_each_decodes() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    let catalogue = client.extension_catalogue().await.expect("the catalogue");

    let ids: Vec<&str> = catalogue
        .extensions
        .iter()
        .map(|item| item.id.as_str())
        .collect();
    assert_eq!(
        ids,
        [
            "massorca.claude",
            "massorca.codex",
            "massorca.antigravity",
            "massorca.gentle-shell",
            "massorca.git",
            "massorca.gh",
            "massorca.node"
        ]
    );
    assert!(
        catalogue
            .extensions
            .iter()
            .all(|item| item.state == ExtensionState::Available)
    );
    let claude = client
        .extension_get("massorca.claude")
        .await
        .expect("a catalogue item");
    assert_eq!(claude.agents.len(), 1);
    assert!(claude.agents[0].cli.is_some());
    assert!(
        client
            .extension_list()
            .await
            .expect("list")
            .extensions
            .is_empty()
    );
    stop(running).await;
}

#[tokio::test]
async fn install_needs_the_accepted_review_and_publishes_events_after_each_change() {
    let home = temp_home();
    let package = temp_home();
    write_package(package.path());
    let source = format!("dir:{}", package.path().display());
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let mut subscription = client.subscribe_events().await.expect("subscribed");

    let review = client.extension_inspect(&source).await.expect("a review");
    assert_eq!(review.id, "acme.kit");
    assert_eq!(review.risk.level, RiskLevel::High);
    assert!(!review.runs_installer);
    assert_eq!(review.cli.len(), 1);
    assert_eq!(review.cli[0].state, CliPlanState::Unsupported);

    let refused = client
        .extension_install(&ExtensionInstallParams {
            source: source.clone(),
            consent: None,
            run_installer: false,
            sha256: None,
            agent_token: None,
        })
        .await
        .expect_err("no consent");
    assert_eq!(remote_code(&refused), codes::EXTENSION_CONSENT_REQUIRED);
    let wrong = client
        .extension_install(&ExtensionInstallParams {
            source: source.clone(),
            consent: Some("not the fingerprint".to_owned()),
            run_installer: false,
            sha256: None,
            agent_token: None,
        })
        .await
        .expect_err("a stale consent");
    assert_eq!(remote_code(&wrong), codes::EXTENSION_CONSENT_MISMATCH);
    assert!(
        client
            .extension_list()
            .await
            .expect("list")
            .extensions
            .is_empty()
    );

    let installed = client
        .extension_install(&ExtensionInstallParams {
            source: source.clone(),
            consent: Some(review.consent.clone()),
            run_installer: false,
            sha256: None,
            agent_token: None,
        })
        .await
        .expect("the install");
    assert_eq!(installed.id, "acme.kit");
    assert!(installed.enabled);
    assert_eq!(
        next_event(&mut subscription).await,
        ChangeEvent {
            topic: events::TOPIC_EXTENSION_INSTALLED.to_owned(),
            id: "acme.kit".to_owned()
        }
    );
    let again = client
        .extension_install(&ExtensionInstallParams {
            source,
            consent: Some(review.consent),
            run_installer: false,
            sha256: None,
            agent_token: None,
        })
        .await
        .expect_err("already installed");
    assert_eq!(remote_code(&again), codes::EXTENSION_ALREADY_INSTALLED);

    let off = client
        .extension_set_enabled(&ExtensionSetEnabledParams {
            id: "acme.kit".to_owned(),
            enabled: false,
        })
        .await
        .expect("disable");
    assert!(off.changed && !off.enabled);
    assert_eq!(
        next_event(&mut subscription).await.topic,
        events::TOPIC_EXTENSION_DISABLED
    );
    let same = client
        .extension_set_enabled(&ExtensionSetEnabledParams {
            id: "acme.kit".to_owned(),
            enabled: false,
        })
        .await
        .expect("disable again");
    assert!(!same.changed, "an unchanged state publishes nothing");
    client
        .extension_set_enabled(&ExtensionSetEnabledParams {
            id: "acme.kit".to_owned(),
            enabled: true,
        })
        .await
        .expect("enable");
    assert_eq!(
        next_event(&mut subscription).await.topic,
        events::TOPIC_EXTENSION_ENABLED
    );

    let item = client.extension_get("acme.kit").await.expect("get");
    assert_eq!(item.state, ExtensionState::Enabled);
    let asset = client
        .extension_asset(&ExtensionAssetParams {
            id: "acme.kit".to_owned(),
            path: "media/logo.svg".to_owned(),
        })
        .await
        .expect("a listed image");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(asset.data)
            .expect("base64"),
        b"<svg/>"
    );
    let unlisted = client
        .extension_asset(&ExtensionAssetParams {
            id: "acme.kit".to_owned(),
            path: "agents/kit.json".to_owned(),
        })
        .await
        .expect_err("only listed files");
    assert_eq!(remote_code(&unlisted), codes::EXTENSION_ASSET_NOT_LISTED);

    let removed = client
        .extension_remove(&ExtensionRemoveParams {
            id: "acme.kit".to_owned(),
            ..ExtensionRemoveParams::default()
        })
        .await
        .expect("remove");
    assert_eq!(removed.version, "1.2.0");
    assert_eq!(
        next_event(&mut subscription).await,
        ChangeEvent {
            topic: events::TOPIC_EXTENSION_REMOVED.to_owned(),
            id: "acme.kit".to_owned()
        }
    );
    assert!(
        client
            .extension_list()
            .await
            .expect("list")
            .extensions
            .is_empty()
    );
    stop(running).await;
}

/// An ended session of kind `kind` that can resume (a recorded end and a known ref), in a new folder workspace.
fn resumable_session(store: &Store, kind: &str) -> String {
    let project = ProjectRow {
        id: new_id(),
        kind: ProjectKind::Folder,
        path: "/work/app".to_owned(),
        path_key: "/work/app".to_owned(),
        name: "app".to_owned(),
        workspaces_root: "/work/app-workspaces".to_owned(),
        added_at: now_ms(),
        base_ref: None,
        icon: None,
    };
    store.insert_project(&project).expect("project");
    let workspace = WorkspaceRow {
        in_place: false,
        id: new_id(),
        project_id: project.id,
        kind: WorkspaceKind::Folder,
        name: "main".to_owned(),
        path: "/work/app".to_owned(),
        path_key: "/work/app".to_owned(),
        branch: None,
        base_ref: None,
        created_branch: false,
        state: WorkspaceState::Ready,
        request_id: None,
        created_at: now_ms(),
        comment: None,
        name_generated: false,
    };
    store.insert_workspace(&workspace).expect("workspace");
    let session = AgentSessionRow {
        id: new_id(),
        kind: kind.to_owned(),
        workspace_id: workspace.id,
        parent_id: None,
        title: None,
        read_only: true,
        agent_ref: Some("ref-1".to_owned()),
        terminal_id: None,
        request_id: None,
        created_at: now_ms(),
        exit: Some(RunExit {
            code: Some(0),
            signal: None,
            reason: RunExitReason::Exited,
            at: now_ms(),
        }),
        activity: None,
        result: None,
        brought_back_at: None,
        holds_secrets: false,
        mode: RunMode::default(),
        pending_permission_mode: None,
        retained: false,
        released_at: None,
        unlisted: false,
        side_question_of: None,
    };
    store.insert_agent_session(&session).expect("session");
    session.id
}

/// The service registers the agents' remove guard at start: a package whose kind a resumable session uses is neither
/// disabled nor removed, with `agent.busy` naming the session, until the session is forgotten.
#[tokio::test(flavor = "multi_thread")]
async fn a_package_whose_kind_a_session_uses_is_not_disabled_or_removed() {
    let home = temp_home();
    let package = temp_home();
    write_package(package.path());
    let source = format!("dir:{}", package.path().display());
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let review = client.extension_inspect(&source).await.expect("a review");
    client
        .extension_install(&ExtensionInstallParams {
            source,
            consent: Some(review.consent),
            run_installer: false,
            sha256: None,
            agent_token: None,
        })
        .await
        .expect("the install");
    let store = Store::open(profile(home.path(), "default").store_path()).expect("the store");
    let session = resumable_session(&store, "kit");

    let disable = client
        .extension_set_enabled(&ExtensionSetEnabledParams {
            id: "acme.kit".to_owned(),
            enabled: false,
        })
        .await
        .expect_err("a used kind keeps its package enabled");
    let remove = client
        .extension_remove(&ExtensionRemoveParams {
            id: "acme.kit".to_owned(),
            ..ExtensionRemoveParams::default()
        })
        .await
        .expect_err("a used kind keeps its package");
    for refused in [&disable, &remove] {
        assert_eq!(remote_code(refused), codes::AGENT_BUSY);
        assert!(refused.to_string().contains(&session), "{refused}");
    }

    client
        .agent_forget(&session)
        .await
        .expect("the session is forgotten");
    client
        .extension_remove(&ExtensionRemoveParams {
            id: "acme.kit".to_owned(),
            ..ExtensionRemoveParams::default()
        })
        .await
        .expect("removed once no session uses the kind");
    stop(running).await;
}

#[tokio::test]
async fn a_registered_guard_stops_a_disable_and_a_remove_with_its_own_code() {
    let home = temp_home();
    let package = temp_home();
    write_package(package.path());
    let source = format!("dir:{}", package.path().display());
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let review = client.extension_inspect(&source).await.expect("a review");
    client
        .extension_install(&ExtensionInstallParams {
            source,
            consent: Some(review.consent),
            run_installer: false,
            sha256: None,
            agent_token: None,
        })
        .await
        .expect("the install");
    let guard = running.extensions().register_remove_guard("agents", |_id| {
        Err(HookError::new(codes::AGENT_BUSY, "a session is live"))
    });

    let disable = client
        .extension_set_enabled(&ExtensionSetEnabledParams {
            id: "acme.kit".to_owned(),
            enabled: false,
        })
        .await
        .expect_err("the guard refuses");
    let remove = client
        .extension_remove(&ExtensionRemoveParams {
            id: "acme.kit".to_owned(),
            ..ExtensionRemoveParams::default()
        })
        .await
        .expect_err("the guard refuses");

    assert_eq!(remote_code(&disable), codes::AGENT_BUSY);
    assert_eq!(remote_code(&remove), codes::AGENT_BUSY);
    assert_eq!(
        client
            .extension_list()
            .await
            .expect("list")
            .extensions
            .len(),
        1
    );
    drop(guard);
    client
        .extension_remove(&ExtensionRemoveParams {
            id: "acme.kit".to_owned(),
            ..ExtensionRemoveParams::default()
        })
        .await
        .expect("remove once the guard is gone");
    stop(running).await;
}

#[tokio::test]
async fn bad_sources_and_unknown_ids_have_stable_codes() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    let source = client
        .extension_inspect("somewhere")
        .await
        .expect_err("no scheme");
    let missing = client
        .extension_get("acme.nothing")
        .await
        .expect_err("no such item");
    let archive = client
        .extension_install(&ExtensionInstallParams {
            source: "file:/no/such/package.zip".to_owned(),
            consent: None,
            run_installer: false,
            sha256: None,
            agent_token: None,
        })
        .await
        .expect_err("an archive needs its hash");

    assert_eq!(remote_code(&source), codes::EXTENSION_INVALID_SOURCE);
    assert_eq!(remote_code(&missing), codes::EXTENSION_NOT_FOUND);
    assert_eq!(remote_code(&archive), codes::EXTENSION_HASH_REQUIRED);
    stop(running).await;
}

#[tokio::test]
async fn a_request_carrying_an_agent_run_token_cannot_run_a_vendor_installer_or_uninstaller() {
    let home = temp_home();
    let package = temp_home();
    write_package(package.path());
    let source = format!("dir:{}", package.path().display());
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    let install = client
        .extension_install(&ExtensionInstallParams {
            source,
            consent: Some("unused".to_owned()),
            run_installer: true,
            sha256: None,
            agent_token: Some("a-run-token".to_owned()),
        })
        .await
        .expect_err("an agent run may not run the installer");
    assert_eq!(remote_code(&install), codes::EXTENSION_NEEDS_PERSON);

    let removal = client
        .extension_remove(&ExtensionRemoveParams {
            id: "acme.kit".to_owned(),
            uninstall_cli: true,
            agent_token: Some("a-run-token".to_owned()),
            ..Default::default()
        })
        .await
        .expect_err("an agent run may not run the uninstaller");
    assert_eq!(remote_code(&removal), codes::EXTENSION_NEEDS_PERSON);
    assert!(
        client
            .extension_list()
            .await
            .expect("the list")
            .extensions
            .is_empty(),
        "nothing was installed"
    );
    stop(running).await;
}

#[tokio::test]
async fn update_refuses_an_agent_run_and_names_a_package_that_is_not_installed() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    let refused = client
        .extension_update(&ExtensionUpdateParams {
            id: "acme.kit".to_owned(),
            consent: None,
            sha256: None,
            agent_token: Some("a-run-token".to_owned()),
        })
        .await
        .expect_err("an agent run may not update a package");
    assert_eq!(remote_code(&refused), codes::EXTENSION_NEEDS_PERSON);

    let missing = client
        .extension_update(&ExtensionUpdateParams {
            id: "acme.kit".to_owned(),
            consent: None,
            sha256: None,
            agent_token: None,
        })
        .await
        .expect_err("nothing is installed");
    assert_eq!(remote_code(&missing), codes::EXTENSION_NOT_INSTALLED);
    stop(running).await;
}

#[tokio::test]
async fn rollback_restores_the_version_an_update_replaced_and_refuses_what_it_cannot_restore() {
    let home = temp_home();
    let package = temp_home();
    write_package(package.path());
    let source = format!("dir:{}", package.path().display());
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    let refused = client
        .extension_rollback(&ExtensionRollbackParams {
            id: "acme.kit".to_owned(),
            consent: None,
            agent_token: Some("a-run-token".to_owned()),
        })
        .await
        .expect_err("an agent run may not roll back");
    assert_eq!(remote_code(&refused), codes::EXTENSION_NEEDS_PERSON);
    let missing = client
        .extension_rollback(&ExtensionRollbackParams {
            id: "acme.kit".to_owned(),
            consent: None,
            agent_token: None,
        })
        .await
        .expect_err("nothing is installed");
    assert_eq!(remote_code(&missing), codes::EXTENSION_NOT_INSTALLED);

    let first = client.extension_inspect(&source).await.expect("a review");
    client
        .extension_install(&ExtensionInstallParams {
            source: source.clone(),
            consent: Some(first.consent.clone()),
            run_installer: false,
            sha256: None,
            agent_token: None,
        })
        .await
        .expect("installs");
    let nothing_kept = client
        .extension_rollback(&ExtensionRollbackParams {
            id: "acme.kit".to_owned(),
            consent: Some(first.consent.clone()),
            agent_token: None,
        })
        .await
        .expect_err("no version is kept yet");
    assert_eq!(
        remote_code(&nothing_kept),
        codes::EXTENSION_NO_PREVIOUS_VERSION
    );

    let manifest_path = package.path().join("extension.json");
    let newer = std::fs::read_to_string(&manifest_path)
        .expect("manifest")
        .replace("\"1.2.0\"", "\"1.3.0\"");
    std::fs::write(&manifest_path, newer).expect("manifest");
    let second = client.extension_inspect(&source).await.expect("a review");
    client
        .extension_update(&ExtensionUpdateParams {
            id: "acme.kit".to_owned(),
            consent: Some(second.consent),
            sha256: None,
            agent_token: None,
        })
        .await
        .expect("updates");

    let rolled = client
        .extension_rollback(&ExtensionRollbackParams {
            id: "acme.kit".to_owned(),
            consent: Some(first.consent),
            agent_token: None,
        })
        .await
        .expect("rolls back");
    assert_eq!(rolled.version, "1.2.0");
    stop(running).await;
}

#[tokio::test]
async fn log_lists_the_runs_of_a_package_and_refuses_an_id_that_is_not_one() {
    let home = temp_home();
    let package = temp_home();
    write_package(package.path());
    let source = format!("dir:{}", package.path().display());
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    let empty = client.extension_log("acme.kit").await.expect("the log");
    assert!(empty.runs.is_empty(), "nothing has run yet");

    let review = client.extension_inspect(&source).await.expect("a review");
    client
        .extension_install(&ExtensionInstallParams {
            source,
            consent: Some(review.consent),
            run_installer: false,
            sha256: None,
            agent_token: None,
        })
        .await
        .expect("installs");

    let log = client.extension_log("acme.kit").await.expect("the log");
    assert_eq!(log.id, "acme.kit");
    assert_eq!(log.runs.len(), 1);
    assert_eq!(log.runs[0].action, ExtensionRunAction::Install);
    assert_eq!(log.runs[0].outcome, ExtensionRunOutcome::Ok);
    assert_eq!(log.runs[0].to_version.as_deref(), Some("1.2.0"));
    let invalid = client
        .extension_log("../acme.kit")
        .await
        .expect_err("not an id");
    assert_eq!(remote_code(&invalid), codes::EXTENSION_NOT_FOUND);
    stop(running).await;
}

#[tokio::test]
async fn extension_settings_get_set_validate_and_clear_on_remove() {
    use massorca_protocol::methods::extensions::{
        self as wire, ExtensionRef, ExtensionSettingValue, ExtensionSettings,
        ExtensionSettingsSetParams,
    };

    let home = temp_home();
    let package = temp_home();
    write_package(package.path());
    let manifest_path = package.path().join("extension.json");
    let mut manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).expect("read"))
            .expect("json");
    manifest["contributes"]["settings"] = json!([
        {
            "key": "mode",
            "title": "Mode",
            "type": "enum",
            "choices": ["fast", "safe"],
            "default": "fast"
        },
        {
            "key": "token",
            "title": "Token",
            "type": "secret_ref",
            "default": null
        }
    ]);
    std::fs::write(&manifest_path, manifest.to_string()).expect("write manifest");

    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let mut subscription = client.subscribe_events().await.expect("subscribe");
    let source = format!("dir:{}", package.path().display());
    let review = client.extension_inspect(&source).await.expect("inspect");
    client
        .extension_install(&ExtensionInstallParams {
            source,
            consent: Some(review.consent),
            run_installer: false,
            sha256: None,
            agent_token: None,
        })
        .await
        .expect("install");
    let _installed_event = next_event(&mut subscription).await;

    let initial: ExtensionSettings = client
        .call(
            wire::SETTINGS_GET,
            &ExtensionRef {
                id: "acme.kit".to_owned(),
            },
        )
        .await
        .expect("get");
    assert_eq!(initial.settings.len(), 2);
    assert_eq!(initial.settings[0].value, json!("fast"));
    assert!(initial.settings[0].is_default);

    let updated: ExtensionSettingValue = client
        .call(
            wire::SETTINGS_SET,
            &ExtensionSettingsSetParams {
                id: "acme.kit".to_owned(),
                key: "mode".to_owned(),
                value: json!("safe"),
            },
        )
        .await
        .expect("set enum");
    assert_eq!(updated.value, json!("safe"));
    assert!(!updated.is_default);
    assert_eq!(
        next_event(&mut subscription).await,
        ChangeEvent {
            topic: events::TOPIC_CONFIG_CHANGED.to_owned(),
            id: "ext:acme.kit/mode".to_owned(),
        }
    );

    let bad_secret = client
        .call::<_, ExtensionSettingValue>(
            wire::SETTINGS_SET,
            &ExtensionSettingsSetParams {
                id: "acme.kit".to_owned(),
                key: "token".to_owned(),
                value: json!("sk-plaintext-secret"),
            },
        )
        .await
        .expect_err("plaintext secret refused");
    assert_eq!(remote_code(&bad_secret), codes::EXTENSION_SETTING_INVALID);

    let secret_ref: ExtensionSettingValue = client
        .call(
            wire::SETTINGS_SET,
            &ExtensionSettingsSetParams {
                id: "acme.kit".to_owned(),
                key: "token".to_owned(),
                value: json!("KIT_API_TOKEN"),
            },
        )
        .await
        .expect("set secret_ref");
    assert_eq!(secret_ref.value, json!("KIT_API_TOKEN"));
    let _cfg_event = next_event(&mut subscription).await;

    client
        .extension_remove(&ExtensionRemoveParams {
            id: "acme.kit".to_owned(),
            ..ExtensionRemoveParams::default()
        })
        .await
        .expect("remove");
    stop(running).await;

    let store = Store::open(profile(home.path(), "default").store_path()).expect("store");
    assert!(
        store
            .list_settings(Some("ext:acme.kit"))
            .expect("list")
            .is_empty(),
        "remove clears ext:<package_id> settings rows"
    );
}

#[tokio::test]
async fn program_updates_check_uses_mock_probe_caches_and_invalidates_on_changes() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use massorca_protocol::capabilities;
    use massorca_protocol::methods::extensions::{
        ProgramUpdateCheckState, ProgramUpdateStatus, ProgramUpdatesCheckParams,
    };
    use massorca_server::{Service, ServiceConfig};

    let home = temp_home();
    let package = temp_home();
    let manifest = json!({
        "id": "acme.cli", "name": "Cli", "version": "1.0.0", "publisher": "acme",
        "description": "A package with a CLI declaration.", "api": "1.0",
        "requires": { "massorca": ">=0.1.0" },
        "surfaces": ["desktop"], "modes": ["workspaces"],
        "permissions": [
            { "kind": "process", "scope": { "programs": ["acme-cli"] }, "reason": "Runs the CLI." }
        ],
        "contributes": {
            "agentAdapters": [{
                "id": "acme-cli",
                "kind": "agents/acme-cli.json",
                "cli": {
                    "binary": "acme-cli",
                    "source": "https://example.com/acme-cli"
                }
            }]
        }
    });
    std::fs::create_dir_all(package.path().join("agents")).expect("agents folder");
    std::fs::write(package.path().join("extension.json"), manifest.to_string()).expect("manifest");
    std::fs::write(
        package.path().join("agents/acme-cli.json"),
        r#"{"id":"acme-cli"}"#,
    )
    .expect("declaration");
    let source = format!("dir:{}", package.path().display());

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_mock = Arc::clone(&calls);
    let running = Service::start_with_program_update_mock(
        ServiceConfig {
            profile: profile(home.path(), "default"),
            server_name: "massorca-test".to_owned(),
            server_version: "0.0.0-test".to_owned(),
        },
        move |id, program, binary| {
            calls_for_mock.fetch_add(1, Ordering::SeqCst);
            ProgramUpdateStatus {
                id: id.to_owned(),
                program: program.to_owned(),
                binary: binary.to_owned(),
                installed_version: Some("1.0.0".to_owned()),
                latest_version: Some("1.2.0".to_owned()),
                status: ProgramUpdateCheckState::UpdateAvailable,
                installed_by_package: false,
                can_update: true,
                source: Some("npm:acme-cli".to_owned()),
                error: None,
            }
        },
    )
    .await
    .expect("service starts");
    let client = connect(home.path(), "default").await;
    assert!(
        client.has_capability(capabilities::EXTENSIONS_PROGRAM_UPDATES),
        "server must advertise extensions-program-updates/1"
    );

    let review = client.extension_inspect(&source).await.expect("inspect");
    client
        .extension_install(&ExtensionInstallParams {
            source,
            consent: Some(review.consent),
            run_installer: false,
            sha256: None,
            agent_token: None,
        })
        .await
        .expect("install");

    // First call probes; second call within TTL hits cache.
    let first = client
        .extension_program_updates_check(&ProgramUpdatesCheckParams {
            id: None,
            refresh: false,
        })
        .await
        .expect("first check");
    assert_eq!(first.items.len(), 1);
    assert_eq!(first.items[0].id, "acme.cli");
    assert_eq!(
        first.items[0].status,
        ProgramUpdateCheckState::UpdateAvailable
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let second = client
        .extension_program_updates_check(&ProgramUpdatesCheckParams {
            id: None,
            refresh: false,
        })
        .await
        .expect("cached check");
    assert_eq!(second, first);
    assert_eq!(calls.load(Ordering::SeqCst), 1, "expected cache hit");

    // `refresh: true` bypasses the cache.
    let refreshed = client
        .extension_program_updates_check(&ProgramUpdatesCheckParams {
            id: Some("acme.cli".to_owned()),
            refresh: true,
        })
        .await
        .expect("refreshed check");
    assert_eq!(refreshed.items.len(), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 2, "expected refresh re-probe");

    // Unknown/uninstalled id returns extension.not_installed.
    let missing = client
        .extension_program_updates_check(&ProgramUpdatesCheckParams {
            id: Some("acme.missing".to_owned()),
            refresh: true,
        })
        .await
        .expect_err("uninstalled id fails");
    assert_eq!(remote_code(&missing), codes::EXTENSION_NOT_INSTALLED);

    // Removing the package invalidates the cache.
    client
        .extension_remove(&ExtensionRemoveParams {
            id: "acme.cli".to_owned(),
            ..ExtensionRemoveParams::default()
        })
        .await
        .expect("remove");
    let after_remove = client
        .extension_program_updates_check(&ProgramUpdatesCheckParams {
            id: None,
            refresh: false,
        })
        .await
        .expect("post-remove check");
    assert!(after_remove.items.is_empty());

    stop(running).await;
}
