//! Per-package settings validation, `ext:<package_id>` store persistence, and cleanup.

use std::fs;

use massorca_core_extensions::codes;
use massorca_core_extensions::package_settings::{
    clear_package_settings, get_package_settings, set_package_setting, settings_owner,
};
use massorca_core_store::Store;
use serde_json::json;

use crate::fakes::FakeHost;
use crate::fixture::agent_package;
use crate::service::setup;

fn install_settings_package() -> (crate::service::Setup, tempfile::TempDir, Store) {
    let s = setup(FakeHost::new().with_program("kit"));
    let mut manifest = agent_package("acme", "kit", "kit");
    manifest["contributes"]["settings"] = json!([
        {
            "key": "enabled",
            "title": "Enabled",
            "type": "boolean",
            "default": true
        },
        {
            "key": "mode",
            "title": "Mode",
            "type": "enum",
            "choices": ["fast", "thorough"],
            "default": "fast",
            "help": "Execution mode"
        },
        {
            "key": "endpoint",
            "title": "Endpoint",
            "type": "string",
            "default": "https://api.example",
            "placeholder": "https://..."
        },
        {
            "key": "api_key",
            "title": "API key",
            "type": "secret_ref",
            "default": null
        }
    ]);
    let source = s.package_dir("kit", &manifest);
    s.install(&source, false).expect("installs");
    let store_dir = tempfile::tempdir().expect("store dir");
    let store = Store::open(store_dir.path().join("state.db")).expect("opens store");
    (s, store_dir, store)
}

#[test]
fn package_settings_default_validate_persist_and_clear_under_ext_owner() {
    let (s, _store_dir, store) = install_settings_package();

    let initial = get_package_settings(&s.service, &store, "acme.kit").expect("gets defaults");
    assert_eq!(initial.id, "acme.kit");
    assert_eq!(initial.settings.len(), 4);
    assert!(initial.settings.iter().all(|item| item.is_default));
    assert_eq!(
        initial.settings[1].choices.as_deref(),
        Some(&["fast".to_owned(), "thorough".to_owned()][..])
    );
    assert_eq!(initial.settings[1].help.as_deref(), Some("Execution mode"));

    let updated = set_package_setting(&s.service, &store, "acme.kit", "mode", json!("thorough"))
        .expect("sets enum");
    assert_eq!(updated.value, json!("thorough"));
    assert!(!updated.is_default);

    let secret = set_package_setting(
        &s.service,
        &store,
        "acme.kit",
        "api_key",
        json!("ACME_API_KEY"),
    )
    .expect("sets Vault secret reference");
    assert_eq!(secret.value, json!("ACME_API_KEY"));
    assert!(!secret.is_default);

    let rows = store
        .list_settings(Some(&settings_owner("acme.kit")))
        .expect("lists owner rows");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0, "ext:acme.kit");

    let fetched = get_package_settings(&s.service, &store, "acme.kit").expect("gets updated");
    assert_eq!(fetched.settings[1].value, json!("thorough"));
    assert_eq!(fetched.settings[3].value, json!("ACME_API_KEY"));

    store
        .set_setting("global", "keep_me", "true")
        .expect("other owner setting");
    assert_eq!(
        clear_package_settings(&store, "acme.kit").expect("clears"),
        2
    );
    assert!(
        store
            .list_settings(Some("ext:acme.kit"))
            .expect("empty")
            .is_empty()
    );
    assert_eq!(
        store.get_setting("global", "keep_me").expect("kept"),
        Some("true".to_owned())
    );
}

#[test]
fn package_settings_reject_unknown_keys_invalid_enums_and_plaintext_secrets() {
    let (s, _store_dir, store) = install_settings_package();

    let unknown = set_package_setting(&s.service, &store, "acme.kit", "missing", json!(true))
        .expect_err("unknown key");
    assert_eq!(unknown.code(), codes::SETTING_UNKNOWN);

    let bad_enum = set_package_setting(&s.service, &store, "acme.kit", "mode", json!("turbo"))
        .expect_err("invalid choice");
    assert_eq!(bad_enum.code(), codes::SETTING_INVALID);

    let plaintext = "sk-live-do-not-echo-this-secret";
    let bad_secret =
        set_package_setting(&s.service, &store, "acme.kit", "api_key", json!(plaintext))
            .expect_err("plaintext secret refused");
    assert_eq!(bad_secret.code(), codes::SETTING_INVALID);
    assert!(
        !bad_secret.to_string().contains(plaintext),
        "error message must never echo a potential plaintext secret"
    );

    let cleared = set_package_setting(&s.service, &store, "acme.kit", "api_key", json!(null))
        .expect("null clears secret_ref");
    assert_eq!(cleared.value, json!(null));
}

#[test]
fn package_settings_reject_not_installed_and_tampered_packages() {
    let (s, _store_dir, store) = install_settings_package();

    let missing =
        get_package_settings(&s.service, &store, "acme.missing").expect_err("missing package");
    assert_eq!(missing.code(), codes::NOT_INSTALLED);

    let rel = s.lock_json().expect("lock")["packages"][0]["path"]
        .as_str()
        .expect("path")
        .to_owned();
    let manifest_path = s.service.layout().resolve(&format!("{rel}/extension.json"));
    let mut bytes = fs::read(&manifest_path).expect("manifest");
    bytes.push(b'\n');
    fs::write(&manifest_path, bytes).expect("tamper");

    let tampered = set_package_setting(&s.service, &store, "acme.kit", "enabled", json!(false))
        .expect_err("tampered package refused");
    assert_eq!(tampered.code(), codes::TAMPERED);
}
