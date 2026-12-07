//! Settings: typed values with a default, and the section each appears in on the item page.

use std::collections::HashSet;

use serde::Deserialize;

use super::contributes::{list, required};
use super::{HIDDEN_TEXT, Manifest};
use crate::display_chars;
use crate::error::{Problems, at};
use crate::ids;

/// A typed setting. The default must match the type. `section` decides where it appears on the item page.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Setting {
    pub key: String,
    pub title: String,
    #[serde(rename = "type")]
    pub value_type: SettingType,
    #[serde(default)]
    pub section: SettingSection,
    #[serde(default)]
    pub default: serde_json::Value,
    #[serde(default)]
    pub choices: Option<Vec<String>>,
    #[serde(default)]
    pub help: Option<String>,
    #[serde(default)]
    pub placeholder: Option<String>,
}

/// The value types a setting may declare.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingType {
    Boolean,
    Integer,
    Number,
    String,
    Enum,
    #[serde(rename = "secret_ref", alias = "secretRef")]
    SecretRef,
}

impl SettingType {
    /// The wire/manifest name of this setting type.
    pub fn wire(self) -> &'static str {
        match self {
            Self::Boolean => "boolean",
            Self::Integer => "integer",
            Self::Number => "number",
            Self::String => "string",
            Self::Enum => "enum",
            Self::SecretRef => "secret_ref",
        }
    }
}

/// Where a setting is shown on the item page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingSection {
    #[default]
    Basic,
    Advanced,
}

impl SettingSection {
    /// The wire/manifest name of this section.
    pub fn wire(self) -> &'static str {
        match self {
            Self::Basic => "basic",
            Self::Advanced => "advanced",
        }
    }
}

/// Checks the settings: keys follow the key rule and are unique, and each default matches its type.
pub(crate) fn validate(manifest: &Manifest, problems: &mut Problems) {
    list(
        &manifest.contributes.settings,
        "settings",
        "key",
        ids::is_setting_key,
        |item| item.key.as_str(),
        problems,
        |item, here, problems| {
            required(&item.title, &at(here, "title"), problems);
            if display_chars::hidden_char(&item.title).is_some() {
                problems.add(at(here, "title"), HIDDEN_TEXT);
            }
            if let Some(help) = &item.help {
                required(help, &at(here, "help"), problems);
                if display_chars::hidden_char(help).is_some() {
                    problems.add(at(here, "help"), HIDDEN_TEXT);
                }
            }
            if let Some(placeholder) = &item.placeholder {
                required(placeholder, &at(here, "placeholder"), problems);
                if display_chars::hidden_char(placeholder).is_some() {
                    problems.add(at(here, "placeholder"), HIDDEN_TEXT);
                }
            }
            validate_choices(item, here, problems);
            if !matches_setting(item, &item.default) {
                problems.add(
                    at(here, "default"),
                    format!("must be {}", expected_default(item.value_type)),
                );
            }
        },
    );
}

fn validate_choices(item: &Setting, here: &str, problems: &mut Problems) {
    match (item.value_type, &item.choices) {
        (SettingType::Enum, None) => {
            problems.add(at(here, "choices"), "enum settings require choices");
        }
        (SettingType::Enum, Some(choices)) if choices.is_empty() => {
            problems.add(at(here, "choices"), "must list at least one choice");
        }
        (SettingType::Enum, Some(choices)) => {
            let mut seen = HashSet::new();
            for (index, choice) in choices.iter().enumerate() {
                let pointer = at(&at(here, "choices"), index);
                if choice.trim().is_empty() {
                    problems.add(pointer, "is required");
                } else if display_chars::hidden_char(choice).is_some() {
                    problems.add(pointer, HIDDEN_TEXT);
                } else if !seen.insert(choice.as_str()) {
                    problems.add(pointer, format!("`{choice}` is listed twice"));
                }
            }
        }
        (_, Some(_)) => {
            problems.add(
                at(here, "choices"),
                "choices are only valid for enum settings",
            );
        }
        (_, None) => {}
    }
}

fn matches_setting(item: &Setting, value: &serde_json::Value) -> bool {
    match item.value_type {
        SettingType::Boolean => value.is_boolean(),
        SettingType::Integer => value.is_i64() || value.is_u64(),
        SettingType::Number => value.is_number(),
        SettingType::String => value
            .as_str()
            .is_some_and(|text| display_chars::hidden_char(text).is_none()),
        SettingType::Enum => value.as_str().is_some_and(|text| {
            item.choices
                .as_ref()
                .is_some_and(|choices| choices.iter().any(|choice| choice == text))
        }),
        SettingType::SecretRef => match value {
            serde_json::Value::Null => true,
            serde_json::Value::String(text) => text.is_empty() || ids::is_secret_ref_name(text),
            _ => false,
        },
    }
}

fn expected_default(value_type: SettingType) -> &'static str {
    match value_type {
        SettingType::Boolean => "a boolean",
        SettingType::Integer => "an integer",
        SettingType::Number => "a number",
        SettingType::String => "a string",
        SettingType::Enum => "one of the declared choices",
        SettingType::SecretRef => "null or a Vault secret name",
    }
}
