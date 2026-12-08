//! Element tests for per-package `contributes.settings` controls in `Part::Settings`:
//! capability gating (`extension-settings/1`), `boolean` switch, `string`/`integer`/`number` input + Apply,
//! `enum` selector, explicit Vault `secret_ref` selector/field with `extension.setting_invalid` error handling
//! (never echoing plaintext secret tokens), Reset, Clear, and `config.changed` store sync.

use super::extension_tests::{catalogue_package, installed_package};
use super::package_settings::SettingStatus;
use crate::model::marketplace::{HostTarget, MarketplaceItemId};
use crate::model::navigation::MarketplacePage;
use crate::service::{Command, ExtensionCommand, Refusal, SecretsUpdate, StoreUpdate};
use crate::shell::service_tests::{Rig, click, draw, rig};
use gpui::{TestAppContext, VisualTestContext};
use massorca_protocol::ErrorBody;
use massorca_protocol::codes;
use massorca_protocol::methods::extensions::{
    ExtensionItem, ExtensionSettingValue, ExtensionSettings, ExtensionSettingsSetParams,
    SettingItem,
};
use massorca_protocol::methods::secrets::SecretEntry;
use massorca_ui::components::select::SelectEvent;
use serde_json::{Value, json};
use tokio::sync::oneshot;

fn declared_settings() -> Vec<SettingItem> {
    vec![
        SettingItem {
            key: "auto_sync".to_owned(),
            title: "Auto sync".to_owned(),
            value_type: "boolean".to_owned(),
            section: "basic".to_owned(),
            default: json!(false),
            choices: None,
            help: Some("Sync notes automatically.".to_owned()),
            placeholder: None,
        },
        SettingItem {
            key: "endpoint".to_owned(),
            title: "Endpoint".to_owned(),
            value_type: "string".to_owned(),
            section: "basic".to_owned(),
            default: json!("https://notes.example"),
            choices: None,
            help: Some("Notes API URL.".to_owned()),
            placeholder: Some("https://...".to_owned()),
        },
        SettingItem {
            key: "timeout_s".to_owned(),
            title: "Timeout".to_owned(),
            value_type: "number".to_owned(),
            section: "basic".to_owned(),
            default: json!(30),
            choices: None,
            help: None,
            placeholder: Some("30".to_owned()),
        },
        SettingItem {
            key: "mode".to_owned(),
            title: "Mode".to_owned(),
            value_type: "enum".to_owned(),
            section: "basic".to_owned(),
            default: json!("fast"),
            choices: Some(vec!["fast".to_owned(), "safe".to_owned()]),
            help: None,
            placeholder: None,
        },
        SettingItem {
            key: "token".to_owned(),
            title: "Token".to_owned(),
            value_type: "secret_ref".to_owned(),
            section: "advanced".to_owned(),
            default: Value::Null,
            choices: None,
            help: Some("Vault secret name for API access.".to_owned()),
            placeholder: Some("NOTES_API_TOKEN".to_owned()),
        },
    ]
}

fn package_with_settings() -> ExtensionItem {
    let mut item = installed_package(true);
    item.settings = declared_settings();
    item
}

fn initial_settings() -> ExtensionSettings {
    ExtensionSettings {
        id: "acme.notes".to_owned(),
        settings: declared_settings()
            .into_iter()
            .map(|decl| ExtensionSettingValue {
                key: decl.key,
                title: decl.title,
                value_type: decl.value_type,
                section: decl.section,
                value: decl.default.clone(),
                default: decl.default,
                is_default: true,
                choices: decl.choices,
                help: decl.help,
                placeholder: decl.placeholder,
            })
            .collect(),
    }
}

fn open_package(
    cx: &mut TestAppContext,
    offered: bool,
) -> (Rig, &mut VisualTestContext, MarketplaceItemId) {
    let (rig, cx) = rig(cx, &[]);
    if offered {
        rig.updates
            .send(StoreUpdate::ExtensionSettingsOffered(true))
            .expect("the store listens");
    }
    let pkg = package_with_settings();
    let cat = {
        let mut c = catalogue_package();
        c.settings = declared_settings();
        c
    };
    rig.updates
        .send(StoreUpdate::Extensions(crate::service::ExtensionsRead {
            number: 1,
            installed: Ok(vec![pkg]),
            catalogue: Ok(vec![cat]),
            history: Default::default(),
        }))
        .expect("the store listens");
    cx.run_until_parked();
    let id = rig
        .shell
        .read_with(cx, |shell, _| {
            shell
                .model()
                .marketplace()
                .items
                .iter()
                .find(|item| item.name == "Notes")
                .map(|item| item.id)
        })
        .expect("the package is listed");
    rig.shell.update(cx, |shell, cx| {
        shell.open_marketplace(MarketplacePage::Item(id), cx)
    });
    (rig, cx, id)
}

fn answer_get(rig: &mut Rig, cx: &mut VisualTestContext, settings: ExtensionSettings) {
    draw(cx);
    cx.run_until_parked();
    while let Some(command) = rig.script.next() {
        if let Command::Extension(ExtensionCommand::SettingsGet { id, reply }) = command {
            assert_eq!(id, "acme.notes");
            let _ = reply.send(Ok(settings));
            cx.run_until_parked();
            draw(cx);
            return;
        }
    }
    panic!("expected extensions.settings.get command");
}

fn next_set(
    rig: &mut Rig,
) -> (
    ExtensionSettingsSetParams,
    oneshot::Sender<Result<ExtensionSettingValue, Refusal>>,
) {
    while let Some(command) = rig.script.next() {
        if let Command::Extension(ExtensionCommand::SettingsSet { params, reply }) = command {
            return (params, reply);
        }
    }
    panic!("expected extensions.settings.set command");
}

fn local_field_key(key: &str) -> (String, String, String) {
    (
        HostTarget::Local.id().0,
        "acme.notes".to_owned(),
        key.to_owned(),
    )
}

fn set_field_text(rig: &Rig, cx: &mut VisualTestContext, key: &str, text: &'static str) {
    let fk = local_field_key(key);
    let field = rig.shell.read_with(cx, |shell, _| {
        shell
            .marketplace_package_settings
            .view
            .fields
            .get(&fk)
            .cloned()
            .expect("field exists")
    });
    cx.update(|window, cx| field.update(cx, |f, cx| f.set_text(text, window, cx)));
    cx.run_until_parked();
}

#[gpui::test]
fn package_settings_are_gated_by_extension_settings_capability(cx: &mut TestAppContext) {
    let (mut rig, cx, _) = open_package(cx, false);
    draw(cx);
    cx.run_until_parked();
    assert!(
        rig.script.next().is_none(),
        "must not query extensions.settings.get without extension-settings/1"
    );
    assert!(cx.debug_bounds("marketplace-package-settings").is_none());
}

#[gpui::test]
fn boolean_switch_enum_select_and_scalar_apply_update_settings_and_reset(cx: &mut TestAppContext) {
    let (mut rig, cx, _) = open_package(cx, true);
    answer_get(&mut rig, cx, initial_settings());
    assert!(cx.debug_bounds("marketplace-package-settings").is_some());

    // 1) Toggle boolean switch
    click(cx, "marketplace-pkg-setting-auto_sync-switch");
    let (params, reply) = next_set(&mut rig);
    assert_eq!(params.key, "auto_sync");
    assert_eq!(params.value, json!(true));
    let mut updated = initial_settings().settings[0].clone();
    updated.value = json!(true);
    updated.is_default = false;
    let _ = reply.send(Ok(updated));
    cx.run_until_parked();
    draw(cx);

    assert_eq!(
        rig.shell.read_with(cx, |shell, _| shell
            .marketplace_package_settings
            .view
            .statuses
            .get(&local_field_key("auto_sync"))
            .cloned()),
        Some(SettingStatus::Saved)
    );

    // 2) Reset boolean back to default
    click(cx, "icon-button:marketplace-pkg-setting-auto_sync-reset");
    let (params, reply) = next_set(&mut rig);
    assert_eq!(params.key, "auto_sync");
    assert_eq!(params.value, json!(false));
    let _ = reply.send(Ok(initial_settings().settings[0].clone()));
    cx.run_until_parked();

    // 3) Enum selector change
    let mode_select = rig.shell.read_with(cx, |shell, _| {
        shell
            .marketplace_package_settings
            .view
            .selects
            .get(&local_field_key("mode"))
            .cloned()
            .expect("mode select")
    });
    mode_select.update(cx, |_, cx| cx.emit(SelectEvent::Changed(1)));
    cx.run_until_parked();
    let (params, reply) = next_set(&mut rig);
    assert_eq!(params.key, "mode");
    assert_eq!(params.value, json!("safe"));
    let mut mode_updated = initial_settings().settings[3].clone();
    mode_updated.value = json!("safe");
    mode_updated.is_default = false;
    let _ = reply.send(Ok(mode_updated));
    cx.run_until_parked();

    // 4) Number input: invalid text reports error locally; valid text sends JSON number
    set_field_text(&rig, cx, "timeout_s", "abc");
    click(cx, "button:marketplace-pkg-setting-timeout_s-apply");
    assert!(matches!(
        rig.shell.read_with(cx, |shell, _| shell
            .marketplace_package_settings
            .view
            .statuses
            .get(&local_field_key("timeout_s"))
            .cloned()),
        Some(SettingStatus::Error(_))
    ));
    assert!(rig.script.next().is_none());

    set_field_text(&rig, cx, "timeout_s", "45.5");
    click(cx, "button:marketplace-pkg-setting-timeout_s-apply");
    let (params, reply) = next_set(&mut rig);
    assert_eq!(params.key, "timeout_s");
    assert_eq!(params.value, json!(45.5));
    let mut num_updated = initial_settings().settings[2].clone();
    num_updated.value = json!(45.5);
    num_updated.is_default = false;
    let _ = reply.send(Ok(num_updated));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        rig.shell.read_with(cx, |shell, _| shell
            .marketplace_package_settings
            .view
            .statuses
            .get(&local_field_key("timeout_s"))
            .cloned()),
        Some(SettingStatus::Saved)
    );
}

#[gpui::test]
fn secret_ref_surfaces_setting_invalid_without_echoing_and_supports_vault_select_and_sync(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx, _) = open_package(cx, true);
    rig.updates
        .send(StoreUpdate::Secrets(SecretsUpdate::List(Ok(vec![
            SecretEntry {
                scope: "global".to_owned(),
                name: "NOTES_API_TOKEN".to_owned(),
                owner_scope: "global".to_owned(),
                linked: false,
                linked_scopes: Vec::new(),
                created_at_ms: 0,
                rotated_at_ms: 0,
                used_at_ms: None,
            },
        ]))))
        .expect("store listens");
    cx.run_until_parked();
    answer_get(&mut rig, cx, initial_settings());
    assert!(
        cx.debug_bounds("marketplace-pkg-setting-token-vault-select")
            .is_some()
    );

    // 1) Submitting a raw token surfaces extension.setting_invalid, never echoes it, and wipes the field
    set_field_text(&rig, cx, "token", "sk-plaintext-secret");
    click(cx, "button:marketplace-pkg-setting-token-apply");
    let (params, reply) = next_set(&mut rig);
    assert_eq!(params.key, "token");
    assert_eq!(params.value, json!("sk-plaintext-secret"));
    let _ = reply.send(Err(Refusal::from(&massorca_client::ClientError::Remote(
        ErrorBody::new(
            codes::EXTENSION_SETTING_INVALID,
            "invalid value for setting `token` of extension acme.notes: must be null or a Vault secret name",
        ),
    ))));
    cx.run_until_parked();
    draw(cx);

    let status = rig.shell.read_with(cx, |shell, _| {
        shell
            .marketplace_package_settings
            .view
            .statuses
            .get(&local_field_key("token"))
            .cloned()
    });
    match status {
        Some(SettingStatus::Error(msg)) => {
            assert!(!msg.contains("sk-plaintext-secret"));
            assert!(msg.contains("Vault secret name"));
        }
        other => panic!("expected SettingStatus::Error, got {other:?}"),
    }
    let field_text = rig.shell.read_with(cx, |shell, cx| {
        shell
            .marketplace_package_settings
            .view
            .fields
            .get(&local_field_key("token"))
            .expect("field")
            .read(cx)
            .text()
            .to_owned()
    });
    assert_eq!(
        field_text, "",
        "invalid secret token must be wiped from field"
    );

    // 2) Picking from Vault selector sets secret_ref cleanly
    let vault_select = rig.shell.read_with(cx, |shell, _| {
        shell
            .marketplace_package_settings
            .view
            .vault_selects
            .get(&local_field_key("token"))
            .cloned()
            .expect("vault select")
    });
    vault_select.update(cx, |_, cx| cx.emit(SelectEvent::Changed(0)));
    cx.run_until_parked();
    let (params, reply) = next_set(&mut rig);
    assert_eq!(params.key, "token");
    assert_eq!(params.value, json!("NOTES_API_TOKEN"));
    let mut tok_updated = initial_settings().settings[4].clone();
    tok_updated.value = json!("NOTES_API_TOKEN");
    tok_updated.is_default = false;
    let _ = reply.send(Ok(tok_updated));
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("button:marketplace-pkg-setting-token-clear")
            .is_some()
    );

    // 3) External config.changed store update updates the field
    let mut external = initial_settings();
    external.settings[1].value = json!("https://external.example");
    external.settings[1].is_default = false;
    rig.updates
        .send(StoreUpdate::ExtensionSettings(external))
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);
    let endpoint_text = rig.shell.read_with(cx, |shell, cx| {
        shell
            .marketplace_package_settings
            .view
            .fields
            .get(&local_field_key("endpoint"))
            .expect("endpoint field")
            .read(cx)
            .text()
            .to_owned()
    });
    assert_eq!(endpoint_text, "https://external.example");
}
