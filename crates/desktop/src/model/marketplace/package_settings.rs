//! Pure model helpers for per-package extension settings (`extension-settings/1`): input parsing,
//! display formatting, Vault secret name extraction, and basic/advanced section splitting.

use std::collections::BTreeSet;

use massorca_protocol::codes;
use massorca_protocol::methods::extensions::ExtensionSettingValue;
use serde_json::Value;

use super::extension_refusal_text;
use crate::service::{Refusal, SecretsState};

/// Formats a stored setting JSON value into the text shown in a single-line input field.
pub fn setting_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        other => other.to_string(),
    }
}

/// Parses a user-entered string according to the declared setting type.
pub fn parse_setting_input(value_type: &str, text: &str) -> Result<Value, String> {
    match value_type {
        "boolean" => match text.trim() {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err("Enter true or false.".to_owned()),
        },
        "integer" => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Err("Enter a whole number.".to_owned());
            }
            if let Ok(value) = trimmed.parse::<i64>() {
                Ok(Value::from(value))
            } else if let Ok(value) = trimmed.parse::<u64>() {
                Ok(Value::from(value))
            } else {
                Err("Enter a whole number.".to_owned())
            }
        }
        "number" => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Err("Enter a number.".to_owned());
            }
            if let Ok(value) = trimmed.parse::<i64>() {
                return Ok(Value::from(value));
            }
            let parsed: f64 = trimmed
                .parse()
                .map_err(|_| "Enter a valid number.".to_owned())?;
            serde_json::Number::from_f64(parsed)
                .map(Value::Number)
                .ok_or_else(|| "Enter a finite number.".to_owned())
        }
        "secret_ref" => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Ok(Value::Null)
            } else {
                Ok(Value::String(trimmed.to_owned()))
            }
        }
        _ => Ok(Value::String(text.to_owned())),
    }
}

/// Splits settings into `(basic, advanced)` groups while preserving each group's declaration order.
pub fn split_settings(
    settings: &[ExtensionSettingValue],
) -> (Vec<&ExtensionSettingValue>, Vec<&ExtensionSettingValue>) {
    let mut basic = Vec::new();
    let mut advanced = Vec::new();
    for setting in settings {
        if setting.section == "advanced" {
            advanced.push(setting);
        } else {
            basic.push(setting);
        }
    }
    (basic, advanced)
}

/// Sorted unique Vault secret names available to pick for `secret_ref` settings.
pub fn vault_secret_names(secrets: &SecretsState) -> Vec<String> {
    let Some(Ok(entries)) = secrets.list.as_ref() else {
        return Vec::new();
    };
    let names: BTreeSet<String> = entries.iter().map(|entry| entry.name.clone()).collect();
    names.into_iter().collect()
}

/// Whether `text` matches Vault secret reference syntax (`[A-Za-z_][A-Za-z0-9_]{0,63}`).
pub fn is_valid_secret_ref_name(text: &str) -> bool {
    let mut bytes = text.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if text.len() > 64 || !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// User-facing validation or refusal text for a package setting write.
/// Never echoes plaintext input back into error messages.
pub fn setting_refusal_text(refusal: &Refusal) -> String {
    if refusal.code() == Some(codes::EXTENSION_SETTING_INVALID) {
        let sentence = refusal.sentence();
        if sentence.trim().is_empty() {
            return "Invalid setting value.".to_owned();
        }
        return sentence;
    }
    extension_refusal_text(refusal.code(), &refusal.sentence())
}

#[cfg(test)]
mod tests {
    use super::*;
    use massorca_protocol::methods::secrets::SecretEntry;
    use serde_json::json;

    fn setting(key: &str, section: &str) -> ExtensionSettingValue {
        ExtensionSettingValue {
            key: key.to_owned(),
            title: key.to_owned(),
            value_type: "string".to_owned(),
            section: section.to_owned(),
            value: json!("a"),
            default: json!("a"),
            is_default: true,
            choices: None,
            help: None,
            placeholder: None,
        }
    }

    #[test]
    fn parse_setting_input_handles_all_scalar_types() {
        assert_eq!(parse_setting_input("integer", " 42 "), Ok(json!(42)));
        assert_eq!(parse_setting_input("integer", "-7"), Ok(json!(-7)));
        assert!(parse_setting_input("integer", "3.5").is_err());
        assert_eq!(parse_setting_input("number", "3.5"), Ok(json!(3.5)));
        assert_eq!(parse_setting_input("number", "10"), Ok(json!(10)));
        assert!(parse_setting_input("number", "NaN").is_err());
        assert_eq!(
            parse_setting_input("string", " hello "),
            Ok(json!(" hello "))
        );
        assert_eq!(parse_setting_input("secret_ref", "  "), Ok(Value::Null));
        assert_eq!(
            parse_setting_input("secret_ref", " API_TOKEN "),
            Ok(json!("API_TOKEN"))
        );
    }

    #[test]
    fn setting_text_formats_stored_values_cleanly() {
        assert_eq!(setting_text(&Value::Null), "");
        assert_eq!(setting_text(&json!("API_KEY")), "API_KEY");
        assert_eq!(setting_text(&json!(42)), "42");
        assert_eq!(setting_text(&json!(true)), "true");
    }

    #[test]
    fn split_settings_preserves_order_per_section() {
        let items = vec![
            setting("a", "basic"),
            setting("b", "advanced"),
            setting("c", "basic"),
        ];
        let (basic, advanced) = split_settings(&items);
        assert_eq!(
            basic.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(),
            ["a", "c"]
        );
        assert_eq!(
            advanced.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(),
            ["b"]
        );
    }

    #[test]
    fn vault_secret_names_deduplicates_and_sorts() {
        let entry = |name: &str, scope: &str| SecretEntry {
            scope: scope.to_owned(),
            name: name.to_owned(),
            owner_scope: scope.to_owned(),
            linked: false,
            linked_scopes: Vec::new(),
            created_at_ms: 0,
            rotated_at_ms: 0,
            used_at_ms: None,
        };
        let state = SecretsState {
            list: Some(Ok(vec![
                entry("Z_KEY", "global"),
                entry("A_KEY", "project:p1"),
                entry("A_KEY", "global"),
            ])),
            ..SecretsState::default()
        };
        assert_eq!(vault_secret_names(&state), ["A_KEY", "Z_KEY"]);
    }

    #[test]
    fn valid_secret_ref_name_matches_vault_rules() {
        assert!(is_valid_secret_ref_name("KIT_API_TOKEN"));
        assert!(is_valid_secret_ref_name("_private_1"));
        assert!(!is_valid_secret_ref_name(""));
        assert!(!is_valid_secret_ref_name("sk-plaintext-secret"));
        assert!(!is_valid_secret_ref_name("1_KEY"));
    }
}
