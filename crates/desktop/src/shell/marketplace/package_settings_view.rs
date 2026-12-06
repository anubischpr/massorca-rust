//! Rendering for per-package `contributes.settings` controls in `Part::Settings` (`extension-settings/1`).

use gpui::{AnyElement, App, SharedString, div, prelude::*, px};
use massorca_protocol::methods::extensions::ExtensionSettingValue;
use massorca_ui::components::button::{Button, ButtonVariant};
use massorca_ui::components::settings_row::{RowStatus, SettingsRow};
use massorca_ui::components::switch::Switch;
use massorca_ui::tokens::{SPACE_2, TYPE_BODY_SM, TYPE_BODY_STRONG};
use massorca_ui::{ActiveTheme, TextStyled};
use serde_json::Value;

use super::MarketplaceFrame;
use super::item::alert;
use super::package_settings::{FieldKey, SettingStatus};
use crate::model::marketplace::{MarketplaceItem, setting_text, split_settings};

/// Renders per-package settings controls for an installed extension package in `Part::Settings`.
pub(super) fn package_settings_section(
    frame: &MarketplaceFrame,
    item: &MarketplaceItem,
    cx: &App,
) -> Option<AnyElement> {
    if !frame.extension_settings_offered || !item.state.is_installed() {
        return None;
    }
    let entry = item.extension.as_deref()?;
    if entry.settings.is_empty() {
        return None;
    }
    let p = &cx.theme().palette;
    let pkg_key = (item.host.0.clone(), entry.id.clone());

    if let Some(message) = frame.package_settings.refusal.get(&pkg_key) {
        return Some(
            div()
                .debug_selector(|| "marketplace-package-settings-error".to_owned())
                .child(alert(message, cx))
                .into_any_element(),
        );
    }
    let Some(settings) = frame.package_settings.settings.get(&pkg_key) else {
        return Some(
            div()
                .debug_selector(|| "marketplace-package-settings-loading".to_owned())
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .child("Loading package settings...")
                .into_any_element(),
        );
    };
    if settings.settings.is_empty() {
        return None;
    }

    let (basic, advanced) = split_settings(&settings.settings);
    let mut body = div()
        .debug_selector(|| "marketplace-package-settings".to_owned())
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .children(
            basic
                .into_iter()
                .map(|s| setting_row(frame, &pkg_key.0, &pkg_key.1, s)),
        );
    if !advanced.is_empty() {
        body = body
            .child(
                div()
                    .pt(px(SPACE_2))
                    .text_style(TYPE_BODY_STRONG)
                    .text_color(p.text.secondary)
                    .child("Advanced"),
            )
            .children(
                advanced
                    .into_iter()
                    .map(|s| setting_row(frame, &pkg_key.0, &pkg_key.1, s)),
            );
    }
    Some(body.into_any_element())
}

fn setting_row(
    frame: &MarketplaceFrame,
    host: &str,
    package: &str,
    setting: &ExtensionSettingValue,
) -> AnyElement {
    let fk = (host.to_owned(), package.to_owned(), setting.key.clone());
    let row_id = SharedString::from(format!("marketplace-pkg-setting-{}", setting.key));
    let mut row = SettingsRow::new(row_id.clone(), setting.title.clone());
    if let Some(help) = &setting.help {
        row = row.helper(help.clone());
    } else if setting.value_type == "secret_ref" {
        row = row.helper("Vault secret reference name. Never paste a raw secret token.");
    }
    if let Some(status) = frame.package_settings.statuses.get(&fk) {
        row = row.status(match status {
            SettingStatus::Saving => RowStatus::Saving,
            SettingStatus::Saved => RowStatus::Saved,
            SettingStatus::Error(msg) => RowStatus::Error(msg.clone().into()),
        });
    }
    if !setting.is_default {
        let (shell, h, p, k, vt, default) = (
            frame.shell.clone(),
            host.to_owned(),
            package.to_owned(),
            setting.key.clone(),
            setting.value_type.clone(),
            setting.default.clone(),
        );
        row = row.reset(move |_, cx| {
            let _ = shell.update(cx, |s, cx| {
                s.send_package_setting(&h, &p, &k, &vt, default.clone(), cx);
            });
        });
    }

    let saving = matches!(
        frame.package_settings.statuses.get(&fk),
        Some(SettingStatus::Saving)
    );
    let key = setting.key.clone();
    let control = match setting.value_type.as_str() {
        "boolean" => {
            let checked = setting.value.as_bool().unwrap_or(false);
            let (shell, h, p, k) = (
                frame.shell.clone(),
                host.to_owned(),
                package.to_owned(),
                key.clone(),
            );
            let switch = Switch::new(SharedString::from(format!("{row_id}-switch")), checked)
                .accessible_name(setting.title.clone())
                .disabled(saving)
                .on_change(move |on, _, cx| {
                    let _ = shell.update(cx, |s, cx| {
                        s.send_package_setting(&h, &p, &k, "boolean", Value::Bool(on), cx);
                    });
                });
            div()
                .debug_selector(move || format!("marketplace-pkg-setting-{key}-switch"))
                .child(switch)
                .into_any_element()
        }
        "enum" => frame
            .package_settings
            .selects
            .get(&fk)
            .cloned()
            .map_or_else(
                || div().into_any_element(),
                |select| {
                    div()
                        .debug_selector(move || format!("marketplace-pkg-setting-{key}-select"))
                        .w_full()
                        .child(select)
                        .into_any_element()
                },
            ),
        "secret_ref" => {
            row = row.stacked(true);
            let mut stack = div().flex().flex_col().gap(px(SPACE_2)).w_full();
            if let Some(vault_select) = frame.package_settings.vault_selects.get(&fk) {
                let k = key.clone();
                stack = stack.child(
                    div()
                        .debug_selector(move || format!("marketplace-pkg-setting-{k}-vault-select"))
                        .w_full()
                        .child(vault_select.clone()),
                );
            }
            stack
                .child(apply_input_row(
                    frame,
                    &fk,
                    setting,
                    saving,
                    setting.value.is_string(),
                ))
                .into_any_element()
        }
        "string" | "integer" | "number" => apply_input_row(frame, &fk, setting, saving, false),
        _ => div()
            .text_style(TYPE_BODY_SM)
            .child(setting_text(&setting.value))
            .into_any_element(),
    };
    let k = setting.key.clone();
    div()
        .debug_selector(move || format!("marketplace-pkg-setting-{k}"))
        .child(row.control(control))
        .into_any_element()
}

fn apply_input_row(
    frame: &MarketplaceFrame,
    fk: &FieldKey,
    setting: &ExtensionSettingValue,
    saving: bool,
    show_clear: bool,
) -> AnyElement {
    let key = setting.key.clone();
    let mut row = div().flex().items_center().gap(px(SPACE_2)).w_full();
    if let Some(field) = frame.package_settings.fields.get(fk) {
        let k = key.clone();
        row = row.child(
            div()
                .debug_selector(move || format!("marketplace-pkg-setting-{k}-field"))
                .flex_1()
                .min_w(px(140.0))
                .child(field.clone()),
        );
    }
    let (shell, h, p, k, vt) = (
        frame.shell.clone(),
        fk.0.clone(),
        fk.1.clone(),
        fk.2.clone(),
        setting.value_type.clone(),
    );
    row = row.child(
        Button::new(
            SharedString::from(format!("marketplace-pkg-setting-{key}-apply")),
            "Apply",
        )
        .variant(ButtonVariant::Secondary)
        .disabled(saving)
        .on_click(move |_, cx| {
            let _ = shell.update(cx, |s, cx| {
                s.submit_package_setting_field(&h, &p, &k, &vt, cx)
            });
        }),
    );
    if show_clear {
        let (shell, h, p, k) = (
            frame.shell.clone(),
            fk.0.clone(),
            fk.1.clone(),
            fk.2.clone(),
        );
        row = row.child(
            Button::new(
                SharedString::from(format!("marketplace-pkg-setting-{key}-clear")),
                "Clear",
            )
            .variant(ButtonVariant::Ghost)
            .disabled(saving)
            .on_click(move |_, cx| {
                let _ = shell.update(cx, |s, cx| {
                    s.send_package_setting(&h, &p, &k, "secret_ref", Value::Null, cx);
                });
            }),
        );
    }
    row.into_any_element()
}
