//! Per-package extension settings backed by `core-store::settings` under owner `ext:<package_id>`.

use std::collections::BTreeMap;

use massorca_core_store::Store;
use massorca_ext_package::display_chars;
use massorca_ext_package::ids;
use massorca_ext_package::manifest::Manifest;
use massorca_ext_package::manifest::settings::{Setting, SettingType};
use serde::Serialize;

use crate::error::Error;
use crate::service::Extensions;

/// A single resolved setting for an installed package: its schema metadata, current value, and default.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PackageSettingValue {
    pub key: String,
    pub title: String,
    #[serde(rename = "type")]
    pub value_type: &'static str,
    pub section: &'static str,
    pub value: serde_json::Value,
    pub default: serde_json::Value,
    pub is_default: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
}

/// All settings declared by an installed package, merged with their stored values.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PackageSettings {
    pub id: String,
    pub settings: Vec<PackageSettingValue>,
}

/// The `settings.owner` key in `core-store` for `package_id` (`ext:<package_id>`).
pub fn settings_owner(package_id: &str) -> String {
    format!("ext:{package_id}")
}

/// Reads every setting declared by the installed package `id`, overlaying any stored overrides from `store`.
pub fn get_package_settings(
    extensions: &Extensions,
    store: &Store,
    id: &str,
) -> Result<PackageSettings, Error> {
    let manifest = installed_package_manifest(extensions, id)?;
    let owner = settings_owner(id);
    let stored: BTreeMap<String, String> = store
        .list_settings(Some(&owner))?
        .into_iter()
        .map(|(_, key, raw)| (key, raw))
        .collect();

    let settings = manifest
        .contributes
        .settings
        .iter()
        .map(|decl| {
            let value = stored
                .get(&decl.key)
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
                .filter(|parsed| validate_runtime_value(decl, parsed).is_ok())
                .unwrap_or_else(|| decl.default.clone());
            setting_view(decl, value)
        })
        .collect();

    Ok(PackageSettings {
        id: id.to_owned(),
        settings,
    })
}

/// Validates `value` against the installed package's setting `key`, persists it in `store`, and returns the resolved view.
pub fn set_package_setting(
    extensions: &Extensions,
    store: &Store,
    id: &str,
    key: &str,
    value: serde_json::Value,
) -> Result<PackageSettingValue, Error> {
    let manifest = installed_package_manifest(extensions, id)?;
    let decl = manifest
        .contributes
        .settings
        .iter()
        .find(|item| item.key == key)
        .ok_or_else(|| Error::SettingUnknown {
            id: id.to_owned(),
            key: key.to_owned(),
        })?;

    if let Err(reason) = validate_runtime_value(decl, &value) {
        return Err(Error::SettingInvalid {
            id: id.to_owned(),
            key: key.to_owned(),
            reason,
        });
    }

    let owner = settings_owner(id);
    let encoded = serde_json::to_string(&value).map_err(|err| Error::SettingInvalid {
        id: id.to_owned(),
        key: key.to_owned(),
        reason: err.to_string(),
    })?;
    store.set_setting(&owner, key, &encoded)?;
    Ok(setting_view(decl, value))
}

/// Removes every stored setting row for `id` (`ext:<id>`). Used on package removal so no state lingers.
pub fn clear_package_settings(store: &Store, id: &str) -> Result<usize, Error> {
    let owner = settings_owner(id);
    let rows = store.list_settings(Some(&owner))?;
    let mut removed = 0;
    for (_, key, _) in rows {
        if store.delete_setting(&owner, &key)? {
            removed += 1;
        }
    }
    Ok(removed)
}

fn installed_package_manifest(extensions: &Extensions, id: &str) -> Result<Manifest, Error> {
    let lockfile = extensions.read_lockfile()?;
    let entry = lockfile
        .get(id)
        .ok_or_else(|| Error::NotInstalled(id.to_owned()))?;
    extensions.installed_manifest(entry)
}

fn setting_view(decl: &Setting, value: serde_json::Value) -> PackageSettingValue {
    let is_default = value == decl.default;
    PackageSettingValue {
        key: decl.key.clone(),
        title: decl.title.clone(),
        value_type: decl.value_type.wire(),
        section: decl.section.wire(),
        value,
        default: decl.default.clone(),
        is_default,
        choices: decl.choices.clone(),
        help: decl.help.clone(),
        placeholder: decl.placeholder.clone(),
    }
}

fn validate_runtime_value(decl: &Setting, value: &serde_json::Value) -> Result<(), String> {
    match decl.value_type {
        SettingType::Boolean => value
            .is_boolean()
            .then_some(())
            .ok_or_else(|| "must be a boolean".to_owned()),
        SettingType::Integer => (value.is_i64() || value.is_u64())
            .then_some(())
            .ok_or_else(|| "must be an integer".to_owned()),
        SettingType::Number => value
            .is_number()
            .then_some(())
            .ok_or_else(|| "must be a number".to_owned()),
        SettingType::String => value
            .as_str()
            .is_some_and(|text| display_chars::hidden_char(text).is_none())
            .then_some(())
            .ok_or_else(|| "must be a string without hidden characters".to_owned()),
        SettingType::Enum => {
            let choices = decl.choices.as_deref().unwrap_or(&[]);
            value
                .as_str()
                .is_some_and(|text| choices.iter().any(|choice| choice == text))
                .then_some(())
                .ok_or_else(|| format!("must be one of: {}", choices.join(", ")))
        }
        SettingType::SecretRef => {
            // Never echo the rejected input in case a caller accidentally passed a plaintext secret.
            if value.is_null() || value.as_str().is_some_and(ids::is_secret_ref_name) {
                Ok(())
            } else {
                Err(
                    "must be null or a Vault secret name ([A-Za-z_][A-Za-z0-9_]{0,63}); do not store plaintext secrets in settings"
                        .to_owned(),
                )
            }
        }
    }
}
