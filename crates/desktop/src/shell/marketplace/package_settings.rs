//! Per-package `contributes.settings` controls in `Part::Settings` (`extension-settings/1`):
//! `boolean` switches, `enum` selectors, `string`/`integer`/`number` inputs with apply/save feedback,
//! and explicit Vault `secret_ref` selectors/fields that never persist or echo plaintext secret tokens.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use gpui::{AppContext, Context, Entity, Focusable, Subscription, Window};
use massorca_protocol::codes;
use massorca_protocol::methods::extensions::{
    ExtensionSettingValue, ExtensionSettings, ExtensionSettingsSetParams,
};
use massorca_ui::components::select::{SelectEvent, SelectView};
use massorca_ui::components::text_field::{TextField, TextFieldEvent};
use serde_json::Value;

use crate::model::canvas::Canvas;
use crate::model::marketplace::{
    HostTarget, is_valid_secret_ref_name, parse_setting_input, setting_refusal_text, setting_text,
    vault_secret_names,
};
use crate::model::navigation::{MarketplacePage, Page};
use crate::service::Refusal;
use crate::shell::Shell;

pub(in crate::shell) type PackageKey = (String, String);
pub(in crate::shell) type FieldKey = (String, String, String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) enum SettingStatus {
    Saving,
    Saved,
    Error(String),
}

/// View snapshot passed into `MarketplaceFrame` for rendering `Part::Settings`.
#[derive(Clone, Default)]
pub(in crate::shell) struct PackageSettingsView {
    pub(in crate::shell) settings: BTreeMap<PackageKey, ExtensionSettings>,
    pub(in crate::shell) fields: BTreeMap<FieldKey, Entity<TextField>>,
    pub(in crate::shell) selects: BTreeMap<FieldKey, Entity<SelectView>>,
    pub(in crate::shell) vault_selects: BTreeMap<FieldKey, Entity<SelectView>>,
    pub(in crate::shell) statuses: BTreeMap<FieldKey, SettingStatus>,
    pub(in crate::shell) refusal: BTreeMap<PackageKey, String>,
}

/// Shell-owned in-memory UI state for per-package settings (never persisted locally).
#[derive(Default)]
pub(in crate::shell) struct PackageSettings {
    pub(in crate::shell) view: PackageSettingsView,
    asked: BTreeSet<PackageKey>,
    synced: BTreeMap<FieldKey, String>,
    pending_sync: BTreeSet<FieldKey>,
    vault_options: BTreeMap<FieldKey, Vec<String>>,
    subscriptions: BTreeMap<FieldKey, Vec<Subscription>>,
    vault_subscriptions: BTreeMap<FieldKey, Subscription>,
}

impl fmt::Debug for PackageSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PackageSettings")
            .field("packages", &self.view.settings.len())
            .field("fields", &self.view.fields.len())
            .finish_non_exhaustive()
    }
}

impl Shell {
    /// Requests `extensions.settings.get` once for the open installed package when `extension-settings/1` is offered.
    pub(in crate::shell) fn ensure_package_settings(&mut self, cx: &mut Context<Self>) {
        let Canvas::Page(Page::Marketplace(MarketplacePage::Item(id))) = self.model.canvas() else {
            return;
        };
        if !self.store.read(cx).state().extension_settings {
            return;
        }
        let Some(item) = self.model.marketplace().item(id) else {
            return;
        };
        let Some(entry) = item.extension.as_deref() else {
            return;
        };
        if !item.state.is_installed() || entry.settings.is_empty() {
            return;
        }
        let (host, package) = (item.host.0.clone(), entry.id.clone());
        let key = (host.clone(), package.clone());
        if !self.marketplace_package_settings.asked.insert(key.clone()) {
            return;
        }
        let Some(service) = self.service.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let answer = match HostTarget::from_key(&host) {
                Some(HostTarget::Paired(name)) => {
                    service.extension_host_settings_get(name, package).await
                }
                _ => service.extension_settings_get(package).await,
            };
            let _ = this.update(cx, |shell, cx| shell.package_settings_read(key, answer, cx));
        })
        .detach();
    }

    /// Reconciles cached local package settings from `StoreState` after connect, `config.changed`, or `extensions.*`.
    pub(in crate::shell) fn follow_store_package_settings(&mut self, cx: &mut Context<Self>) {
        let state = self.store.read(cx).state();
        let local = HostTarget::Local.id().0;
        let (installed, _) = state.extension_lists();
        let keep: BTreeSet<&str> = installed.iter().map(|i| i.id.as_str()).collect();
        let ps = &mut self.marketplace_package_settings;
        ps.asked
            .retain(|(h, id)| h != &local || keep.contains(id.as_str()));
        ps.view
            .settings
            .retain(|(h, id), _| h != &local || keep.contains(id.as_str()));
        ps.view
            .refusal
            .retain(|(h, id), _| h != &local || keep.contains(id.as_str()));

        let incoming: Vec<ExtensionSettings> = state.package_settings.values().cloned().collect();
        for settings in incoming {
            let key = (local.clone(), settings.id.clone());
            if self.marketplace_package_settings.view.settings.get(&key) != Some(&settings) {
                self.marketplace_package_settings.asked.insert(key.clone());
                self.marketplace_package_settings
                    .view
                    .settings
                    .insert(key.clone(), settings);
                self.rebuild_package_controls(&key, true, cx);
            }
        }
    }

    /// Syncs `TextField` buffers and Vault `SelectView` options for the active item page on render.
    pub(in crate::shell) fn sync_package_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let vault_names = vault_secret_names(&self.store.read(cx).state().secrets);
        let keys: Vec<FieldKey> = self
            .marketplace_package_settings
            .view
            .fields
            .keys()
            .cloned()
            .collect();
        for fk in keys {
            let pkg_key = (fk.0.clone(), fk.1.clone());
            let Some(setting) = self
                .marketplace_package_settings
                .view
                .settings
                .get(&pkg_key)
                .and_then(|s| s.settings.iter().find(|v| v.key == fk.2))
                .cloned()
            else {
                continue;
            };
            let force = self.marketplace_package_settings.pending_sync.remove(&fk);
            let stored = setting_text(&setting.value);
            if let Some(field) = self
                .marketplace_package_settings
                .view
                .fields
                .get(&fk)
                .cloned()
            {
                let changed = self.marketplace_package_settings.synced.get(&fk) != Some(&stored);
                if force || changed {
                    self.marketplace_package_settings
                        .synced
                        .insert(fk.clone(), stored.clone());
                    field.update(cx, |field, cx| {
                        if (force || !field.focus_handle(cx).is_focused(window))
                            && field.text() != stored
                        {
                            field.set_text(&stored, window, cx);
                        }
                    });
                }
            }
            if setting.value_type == "secret_ref" {
                self.sync_vault_selector(&fk, &setting, &vault_names, cx);
            }
        }
    }

    fn sync_vault_selector(
        &mut self,
        fk: &FieldKey,
        setting: &ExtensionSettingValue,
        vault_names: &[String],
        cx: &mut Context<Self>,
    ) {
        let ps = &mut self.marketplace_package_settings;
        if vault_names.is_empty() {
            ps.view.vault_selects.remove(fk);
            ps.vault_options.remove(fk);
            ps.vault_subscriptions.remove(fk);
            return;
        }
        let selected = setting
            .value
            .as_str()
            .and_then(|cur| vault_names.iter().position(|n| n == cur));
        let changed = ps.vault_options.get(fk).is_none_or(|e| e != vault_names);
        if changed || !ps.view.vault_selects.contains_key(fk) {
            let options = vault_names.to_vec();
            let select = cx.new(|cx| {
                SelectView::new(options.iter().cloned(), cx)
                    .placeholder("Choose Vault secret")
                    .selected(selected)
                    .mono()
            });
            let (host, package, key) = fk.clone();
            let sub = cx.subscribe(&select, move |shell, _, event: &SelectEvent, cx| {
                let SelectEvent::Changed(index) = event;
                let fk = (host.clone(), package.clone(), key.clone());
                let Some(choice) = shell
                    .marketplace_package_settings
                    .vault_options
                    .get(&fk)
                    .and_then(|opts| opts.get(*index))
                    .cloned()
                else {
                    return;
                };
                shell.send_package_setting(
                    &host,
                    &package,
                    &key,
                    "secret_ref",
                    Value::String(choice),
                    cx,
                );
            });
            ps.vault_options.insert(fk.clone(), options);
            ps.vault_subscriptions.insert(fk.clone(), sub);
            ps.view.vault_selects.insert(fk.clone(), select);
        } else if let Some(select) = ps.view.vault_selects.get(fk).cloned() {
            select.update(cx, |s, cx| s.set_selected(selected, cx));
        }
    }

    fn package_settings_read(
        &mut self,
        key: PackageKey,
        answer: Result<ExtensionSettings, Refusal>,
        cx: &mut Context<Self>,
    ) {
        let ps = &mut self.marketplace_package_settings;
        match answer {
            Ok(settings) => {
                ps.view.refusal.remove(&key);
                ps.view.settings.insert(key.clone(), settings);
                self.rebuild_package_controls(&key, false, cx);
            }
            Err(refusal) => {
                ps.view.refusal.insert(key, setting_refusal_text(&refusal));
            }
        }
        cx.notify();
    }

    fn rebuild_package_controls(
        &mut self,
        pkg_key: &PackageKey,
        mark_pending: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(settings) = self
            .marketplace_package_settings
            .view
            .settings
            .get(pkg_key)
            .cloned()
        else {
            return;
        };
        let vault_names = vault_secret_names(&self.store.read(cx).state().secrets);
        for setting in &settings.settings {
            let fk = (pkg_key.0.clone(), pkg_key.1.clone(), setting.key.clone());
            match setting.value_type.as_str() {
                "enum" => self.build_enum_select(&fk, setting, cx),
                "string" | "integer" | "number" | "secret_ref" => {
                    self.build_text_field(&fk, setting, mark_pending, cx);
                    if setting.value_type == "secret_ref" {
                        self.sync_vault_selector(&fk, setting, &vault_names, cx);
                    }
                }
                _ => {}
            }
        }
    }

    fn build_enum_select(
        &mut self,
        fk: &FieldKey,
        setting: &ExtensionSettingValue,
        cx: &mut Context<Self>,
    ) {
        let choices = setting.choices.clone().unwrap_or_default();
        let selected = setting
            .value
            .as_str()
            .and_then(|val| choices.iter().position(|c| c == val));
        let select = cx.new(|cx| SelectView::new(choices.iter().cloned(), cx).selected(selected));
        let (host, package, key) = fk.clone();
        let sub = cx.subscribe(&select, move |shell, _, event: &SelectEvent, cx| {
            let SelectEvent::Changed(index) = event;
            if let Some(choice) = choices.get(*index).cloned() {
                shell.send_package_setting(
                    &host,
                    &package,
                    &key,
                    "enum",
                    Value::String(choice),
                    cx,
                );
            }
        });
        let ps = &mut self.marketplace_package_settings;
        ps.subscriptions.insert(fk.clone(), vec![sub]);
        ps.view.selects.insert(fk.clone(), select);
    }

    fn build_text_field(
        &mut self,
        fk: &FieldKey,
        setting: &ExtensionSettingValue,
        mark_pending: bool,
        cx: &mut Context<Self>,
    ) {
        let stored = setting_text(&setting.value);
        if mark_pending {
            self.marketplace_package_settings
                .pending_sync
                .insert(fk.clone());
        }
        if self
            .marketplace_package_settings
            .view
            .fields
            .contains_key(fk)
        {
            return;
        }
        let vt = setting.value_type.clone();
        let placeholder = setting.placeholder.clone().unwrap_or_else(|| {
            if vt == "secret_ref" {
                "VAULT_SECRET_NAME".to_owned()
            } else {
                String::new()
            }
        });
        let field = cx.new(|cx| {
            let mut tf = TextField::new(cx).with_text(&stored);
            if !placeholder.is_empty() {
                tf = tf.placeholder(placeholder);
            }
            if matches!(vt.as_str(), "integer" | "number" | "secret_ref") {
                tf = tf.mono();
            }
            tf
        });
        let (host, package, key) = fk.clone();
        let (h2, p2, k2, vt2) = (host.clone(), package.clone(), key.clone(), vt);
        let sub = cx.subscribe(&field, move |shell, entity, event: &TextFieldEvent, cx| {
            let fk = (h2.clone(), p2.clone(), k2.clone());
            match event {
                TextFieldEvent::Changed => {
                    let ps = &mut shell.marketplace_package_settings;
                    if ps.synced.get(&fk).map(String::as_str) == Some(entity.read(cx).text()) {
                        return;
                    }
                    if matches!(
                        ps.view.statuses.get(&fk),
                        Some(SettingStatus::Saved | SettingStatus::Error(_))
                    ) {
                        ps.view.statuses.remove(&fk);
                    }
                    cx.notify();
                }
                TextFieldEvent::Submitted => {
                    shell.submit_package_setting_field(&host, &package, &key, &vt2, cx);
                }
            }
        });
        let ps = &mut self.marketplace_package_settings;
        ps.synced.insert(fk.clone(), stored);
        ps.subscriptions.insert(fk.clone(), vec![sub]);
        ps.view.fields.insert(fk.clone(), field);
    }

    pub(super) fn submit_package_setting_field(
        &mut self,
        host: &str,
        package: &str,
        key: &str,
        value_type: &str,
        cx: &mut Context<Self>,
    ) {
        let fk = (host.to_owned(), package.to_owned(), key.to_owned());
        let Some(field) = self
            .marketplace_package_settings
            .view
            .fields
            .get(&fk)
            .cloned()
        else {
            return;
        };
        let text = field.read(cx).text().to_owned();
        match parse_setting_input(value_type, &text) {
            Ok(value) => self.send_package_setting(host, package, key, value_type, value, cx),
            Err(message) => {
                self.marketplace_package_settings
                    .view
                    .statuses
                    .insert(fk, SettingStatus::Error(message));
                cx.notify();
            }
        }
    }

    pub(super) fn send_package_setting(
        &mut self,
        host: &str,
        package: &str,
        key: &str,
        value_type: &str,
        value: Value,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let (host, package, key, vt) = (
            host.to_owned(),
            package.to_owned(),
            key.to_owned(),
            value_type.to_owned(),
        );
        self.marketplace_package_settings.view.statuses.insert(
            (host.clone(), package.clone(), key.clone()),
            SettingStatus::Saving,
        );
        cx.notify();
        let params = ExtensionSettingsSetParams {
            id: package.clone(),
            key: key.clone(),
            value,
        };
        cx.spawn(async move |this, cx| {
            let answer = match HostTarget::from_key(&host) {
                Some(HostTarget::Paired(name)) => {
                    service.extension_host_settings_set(name, params).await
                }
                _ => service.extension_settings_set(params).await,
            };
            let _ = this.update(cx, |shell, cx| {
                shell.package_setting_answered(&host, &package, &key, &vt, answer, cx)
            });
        })
        .detach();
    }

    fn package_setting_answered(
        &mut self,
        host: &str,
        package: &str,
        key: &str,
        value_type: &str,
        answer: Result<ExtensionSettingValue, Refusal>,
        cx: &mut Context<Self>,
    ) {
        let pkg_key = (host.to_owned(), package.to_owned());
        let fk = (host.to_owned(), package.to_owned(), key.to_owned());
        let ps = &mut self.marketplace_package_settings;
        match answer {
            Ok(updated) => {
                if let Some(settings) = ps.view.settings.get_mut(&pkg_key) {
                    match settings.settings.iter().position(|i| i.key == updated.key) {
                        Some(idx) => settings.settings[idx] = updated,
                        None => settings.settings.push(updated),
                    }
                }
                ps.view.statuses.insert(fk.clone(), SettingStatus::Saved);
                ps.pending_sync.insert(fk);
                self.rebuild_package_controls(&pkg_key, true, cx);
            }
            Err(refusal) => {
                // Never leave an invalid secret token lingering in a secret_ref field.
                if (value_type == "secret_ref"
                    || refusal.code() == Some(codes::EXTENSION_SETTING_INVALID))
                    && let Some(field) = ps.view.fields.get(&fk).cloned()
                    && value_type == "secret_ref"
                    && !is_valid_secret_ref_name(field.read(cx).text())
                {
                    ps.pending_sync.insert(fk.clone());
                }
                ps.view
                    .statuses
                    .insert(fk, SettingStatus::Error(setting_refusal_text(&refusal)));
                self.rebuild_package_controls(&pkg_key, false, cx);
            }
        }
        cx.notify();
    }
}
