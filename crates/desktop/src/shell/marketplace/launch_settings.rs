//! The launch settings of an agent kind, on its Marketplace item page (decision 0211): each field the kind declares, with
//! the shared model picker that sets it and Clear while a value is set. The service holds the values; the shell keeps
//! what the service last answered for each kind, and a refused change is shown under its field.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use gpui::{AnyElement, App, Context, Entity, Subscription, div, prelude::*, px};
use massorca_protocol::methods::agents::{AgentKind, KindSettings, KindSettingsSetParams};
use massorca_ui::components::button::ButtonVariant;
use massorca_ui::components::model_picker::{Choice, ModelPicker, ModelPickerEvent, PickerState};
use massorca_ui::components::popover::TriggerBounds;
use massorca_ui::tokens::{SPACE_1, SPACE_2, SPACE_4, TYPE_BODY_SM, TYPE_BODY_STRONG};
use massorca_ui::{ActiveTheme, TextStyled};

use super::MarketplaceFrame;
use super::item::{alert, shell_button};
use crate::model::agent_kinds::KindChoice;
use crate::model::agent_models::{featured_rows, listing_reasons};
use crate::model::canvas::Canvas;
use crate::model::marketplace::{
    MarketplaceItem, SECTION_TITLE, choice_of_option, clear_params, option_id, set_params,
};
use crate::model::navigation::{MarketplacePage, Page};
use crate::service::Refusal;
use crate::shell::Shell;
use crate::shell::start_page::{agent_brands, picker_agents};

/// What the item page draws: the settings each kind answered with, one picker per field, and the last refused change.
#[derive(Clone, Default)]
pub(in crate::shell) struct LaunchView {
    pub(in crate::shell) settings: BTreeMap<String, KindSettings>,
    pub(in crate::shell) pickers: BTreeMap<(String, String), Entity<ModelPicker>>,
    /// The refused change: its kind, its field and the sentence the service's refusal gives.
    pub(in crate::shell) refused: Option<(String, String, String)>,
    /// The section's body as it was last drawn: the content each picker's popover stays inside.
    pub(in crate::shell) area: TriggerBounds,
}

/// The shell's copy of the launch settings: the view the page draws, and the bookkeeping that keeps a kind asked once and
/// each picker's changes delivered.
#[derive(Default)]
pub(in crate::shell) struct LaunchSettings {
    pub(in crate::shell) view: LaunchView,
    asked: BTreeSet<String>,
    subscriptions: BTreeMap<(String, String), Subscription>,
}

impl fmt::Debug for LaunchSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LaunchSettings")
            .field("fields", &self.view.pickers.len())
            .finish_non_exhaustive()
    }
}

impl Shell {
    /// Asks the service for the launch settings of the kind the open item page shows, once per kind.
    pub(in crate::shell) fn ensure_launch_settings(&mut self, cx: &mut Context<Self>) {
        let Canvas::Page(Page::Marketplace(MarketplacePage::Item(id))) = self.model.canvas() else {
            return;
        };
        if !self.store.read(cx).state().agent_settings {
            return;
        }
        let Some(kind) = self
            .model
            .marketplace()
            .item(id)
            .and_then(|item| item.agent_kind.clone())
        else {
            return;
        };
        let Some(service) = self.service.clone() else {
            return;
        };
        if !self.marketplace_launch.asked.insert(kind.clone()) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let answer = service.agent_settings_get(&kind).await;
            let _ = this.update(cx, |shell, cx| shell.launch_settings_read(kind, answer, cx));
        })
        .detach();
    }

    fn launch_settings_read(
        &mut self,
        kind: String,
        answer: Result<KindSettings, Refusal>,
        cx: &mut Context<Self>,
    ) {
        if let Ok(settings) = answer {
            self.marketplace_launch
                .view
                .settings
                .insert(kind.clone(), settings);
            self.rebuild_launch_pickers(&kind, cx);
        }
        cx.notify();
    }

    /// A pick in a field's picker: the value its row and level name, sent as the field's option.
    fn pick_launch_setting(
        &mut self,
        kind: &str,
        field: &str,
        choice: &Choice,
        cx: &mut Context<Self>,
    ) {
        let Some(agent) = self.store_kind(kind, cx) else {
            return;
        };
        let Some(value) = option_id(&agent, choice) else {
            return;
        };
        self.send_launch_setting(kind, field, set_params(kind, field, value), cx);
    }

    /// Clear: removes the field's value, so the kind's default applies again.
    pub(super) fn clear_launch_setting(&mut self, kind: &str, field: &str, cx: &mut Context<Self>) {
        self.send_launch_setting(kind, field, clear_params(kind, field), cx);
    }

    fn send_launch_setting(
        &mut self,
        kind: &str,
        field: &str,
        params: KindSettingsSetParams,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        self.marketplace_launch.view.refused = None;
        let (kind, field) = (kind.to_owned(), field.to_owned());
        cx.spawn(async move |this, cx| {
            let answer = service.agent_settings_set(params).await;
            let _ = this.update(cx, |shell, cx| {
                shell.launch_setting_answered(kind, field, answer, cx)
            });
        })
        .detach();
        cx.notify();
    }

    /// The service's answer to a change: what it kept replaces the view's copy; a refusal is shown under the field. Either
    /// way the pickers show the kind's settings again, so a refused pick goes back to the stored value.
    fn launch_setting_answered(
        &mut self,
        kind: String,
        field: String,
        answer: Result<KindSettings, Refusal>,
        cx: &mut Context<Self>,
    ) {
        match answer {
            Ok(settings) => {
                self.marketplace_launch
                    .view
                    .settings
                    .insert(kind.clone(), settings);
            }
            Err(refusal) => {
                self.marketplace_launch.view.refused =
                    Some((kind.clone(), field, refusal.sentence()));
            }
        }
        self.rebuild_launch_pickers(&kind, cx);
        cx.notify();
    }

    /// The kind as the store lists it, when it is listed.
    fn store_kind(&self, kind: &str, cx: &App) -> Option<AgentKind> {
        self.store
            .read(cx)
            .state()
            .agent_kinds
            .iter()
            .find(|agent| agent.id == kind)
            .cloned()
    }

    /// One picker per declared field of the kind, each showing the field's stored model. A picker's change is a pick.
    fn rebuild_launch_pickers(&mut self, kind: &str, cx: &mut Context<Self>) {
        let Some(settings) = self.marketplace_launch.view.settings.get(kind).cloned() else {
            return;
        };
        let Some(agent) = self.store_kind(kind, cx) else {
            return;
        };
        let agents = {
            let state = self.store.read(cx).state();
            let choices = [KindChoice {
                id: agent.id.clone(),
                name: agent.name.clone(),
                unavailable: None,
            }];
            let brands = {
                let (installed, catalogue) = state.extension_lists();
                agent_brands(installed, catalogue)
            };
            let reasons = listing_reasons(&state.agent_model_listings);
            let featured = featured_rows(&state.agent_model_listings);
            picker_agents(
                std::slice::from_ref(&agent),
                &choices,
                &brands,
                false,
                &reasons,
                &state.agent_model_reading,
                &featured,
            )
        };
        for field in &settings.launch_fields {
            let shown = settings
                .options
                .get(&field.id)
                .and_then(|value| choice_of_option(&agent, value))
                .unwrap_or(Choice {
                    model: String::new().into(),
                    effort: None,
                    fast: false,
                });
            let picker = cx.new(|cx| ModelPicker::new(PickerState::new(agents.clone(), shown), cx));
            let key = (kind.to_owned(), field.id.clone());
            let (owner, id) = key.clone();
            let subscription =
                cx.subscribe(&picker, move |shell, _, event: &ModelPickerEvent, cx| {
                    let ModelPickerEvent::Changed(choice) = event;
                    shell.pick_launch_setting(&owner, &id, choice, cx);
                });
            self.marketplace_launch
                .subscriptions
                .insert(key.clone(), subscription);
            self.marketplace_launch.view.pickers.insert(key, picker);
        }
    }
}

/// The launch settings of an item's kind, when the kind declares any: the title, and per field its label, help text,
/// the shared model picker, Clear while a value is set, and the refused change under the field.
pub(super) fn launch_section(
    frame: &MarketplaceFrame,
    item: &MarketplaceItem,
    cx: &App,
) -> Option<AnyElement> {
    let kind = item.agent_kind.as_deref()?;
    let settings = frame.launch.settings.get(kind)?;
    if settings.launch_fields.is_empty() {
        return None;
    }
    let theme = *cx.theme();
    let p = &theme.palette;
    let mut body = div()
        .debug_selector(|| "marketplace-launch-settings".to_owned())
        .flex()
        .flex_col()
        .gap(px(SPACE_4))
        .child(
            div()
                .text_style(TYPE_BODY_STRONG)
                .text_color(p.text.primary)
                .child(SECTION_TITLE),
        );
    for field in &settings.launch_fields {
        let key = (kind.to_owned(), field.id.clone());
        let mut row = div().flex().flex_col().gap(px(SPACE_2)).child(
            div()
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .child(
                    div()
                        .text_style(TYPE_BODY_STRONG)
                        .text_color(p.text.primary)
                        .child(field.label.clone()),
                )
                .child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.secondary)
                        .child(field.help.clone()),
                ),
        );
        if let Some(picker) = frame.launch.pickers.get(&key) {
            row = row.child(picker.clone());
        }
        if settings.options.contains_key(&field.id) {
            let (owner, id) = (kind.to_owned(), field.id.clone());
            let selector = format!("marketplace-launch-clear-{}", field.id);
            let clear = shell_button(
                &frame.shell,
                selector.clone(),
                "Clear",
                ButtonVariant::Ghost,
                move |shell, cx| shell.clear_launch_setting(&owner, &id, cx),
            );
            row = row.child(div().debug_selector(move || selector).child(clear));
        }
        if let Some((_, _, text)) =
            frame
                .launch
                .refused
                .as_ref()
                .filter(|(refused_kind, refused_field, _)| {
                    refused_kind == kind && *refused_field == field.id
                })
        {
            row = row.child(alert(text, cx));
        }
        body = body.child(row);
    }
    Some(body.into_any_element())
}
