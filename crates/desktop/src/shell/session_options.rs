//! The model chip on a session's composer (AG-14, decision 0171): it shows the session's model, effort and Fast, and a
//! pick asks `agent.set_options` while the service offers `agent-options-live/1`. Without the capability the session
//! composer has no chip, as before.

use std::borrow::Cow;
use std::collections::HashSet;

use gpui::{App, Context, Entity};
use massorca_protocol::methods::agents::{
    AgentKind, AgentOptionsSet, AgentSession, KindModelChoice,
};
use massorca_ui::components::composer::Composer;
use massorca_ui::components::model_picker::Choice;

use super::Shell;
use super::start_page::{agent_brands, picker_agents};
use crate::model::agent_kinds::session_kind_choices;
use crate::model::live_options::{options_to_set, session_choice};
use crate::service::Refusal;

/// The option changes in flight, by session.
#[derive(Debug, Default)]
pub(super) struct LiveOptions {
    calls: HashSet<String>,
}

fn kind_with_session_model<'a>(kind: &'a AgentKind, record: &AgentSession) -> Cow<'a, AgentKind> {
    let Some(stored) = record.meta.model.as_deref() else {
        return Cow::Borrowed(kind);
    };
    let Some(model) = &kind.model else {
        return Cow::Borrowed(kind);
    };
    let known = model.choices.iter().any(|choice| {
        choice.id == stored || choice.variants.iter().any(|variant| variant.id == stored)
    });
    if known {
        return Cow::Borrowed(kind);
    }
    let mut patched = kind.clone();
    if let Some(model) = patched.model.as_mut() {
        model.choices.push(KindModelChoice {
            id: stored.to_owned(),
            label: stored.to_owned(),
            default: false,
            efforts: None,
            fast: false,
            default_effort: None,
            variants: Vec::new(),
        });
    }
    Cow::Owned(patched)
}

impl LiveOptions {
    /// Kept for callers that notify on resume; live option notes are no longer retained.
    pub(super) fn resumed(&mut self, _session: &str) {}
}

impl Shell {
    /// Offers the session's composer the model chip of its kind, showing the session's options, while the service
    /// changes them live. The chip keeps a pick while its change is in flight; a refused pick goes back to the session's.
    pub(super) fn sync_session_options(
        &self,
        session: &str,
        composer: &Entity<Composer>,
        cx: &mut App,
    ) {
        let offer = {
            let state = self.store.read(cx).state();
            let record = state.agents.iter().find(|record| record.id == session);
            let kind = record
                .and_then(|record| state.agent_kinds.iter().find(|kind| kind.id == record.kind));
            match (state.agent_options_live, record, kind) {
                (true, Some(record), Some(kind)) => {
                    let choices: Vec<_> = session_kind_choices(&state.agent_kinds)
                        .into_iter()
                        .filter(|choice| choice.id == kind.id)
                        .collect();
                    let brands = {
                        let (installed, catalogue) = state.extension_lists();
                        agent_brands(installed, catalogue)
                    };
                    let reasons =
                        crate::model::agent_models::listing_reasons(&state.agent_model_listings);
                    let featured =
                        crate::model::agent_models::featured_rows(&state.agent_model_listings);
                    let patched_kind = kind_with_session_model(kind, record);
                    let patched_kinds: Vec<AgentKind> = state
                        .agent_kinds
                        .iter()
                        .map(|entry| {
                            if entry.id == patched_kind.id {
                                patched_kind.as_ref().clone()
                            } else {
                                entry.clone()
                            }
                        })
                        .collect();
                    let agents = picker_agents(
                        &patched_kinds,
                        &choices,
                        &brands,
                        state.agent_fast,
                        &reasons,
                        &state.agent_model_reading,
                        &featured,
                    );
                    (!agents.is_empty())
                        .then(|| (agents, session_choice(patched_kind.as_ref(), record)))
                }
                _ => None,
            }
        };
        let in_flight = self.session_live_options.calls.contains(session);
        composer.update(cx, |composer, cx| match offer {
            Some((agents, choice)) => {
                composer.set_picker_agents(agents, Some(choice.model.clone()), cx);
                if !in_flight {
                    composer.set_picker_choice(choice, cx);
                }
                composer.set_model_note(None, cx);
                composer.set_model_picker_offered(true, cx);
            }
            None => {
                composer.set_model_note(None, cx);
                composer.set_model_picker_offered(false, cx);
            }
        });
    }

    /// Asks the service to apply the options the chip picked that differ from the session's.
    pub(super) fn set_session_options(
        &mut self,
        session: &str,
        choice: &Choice,
        cx: &mut Context<Self>,
    ) {
        let params = {
            let state = self.store.read(cx).state();
            if !state.agent_options_live {
                return;
            }
            state
                .agents
                .iter()
                .find(|record| record.id == session)
                .and_then(|record| {
                    let kind = state
                        .agent_kinds
                        .iter()
                        .find(|kind| kind.id == record.kind)?;
                    let patched_kind = kind_with_session_model(kind, record);
                    options_to_set(patched_kind.as_ref(), record, choice)
                })
        };
        let (Some(params), Some(service)) = (params, self.service.clone()) else {
            return;
        };
        let had_notice = self.session_notices.remove(session).is_some();
        self.session_live_options.calls.insert(session.to_owned());
        let id = session.to_owned();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let answer = service.agent_set_options(params).await;
            let _ = shell.update(cx, |shell, cx| shell.finish_set_options(&id, answer, cx));
        })
        .detach();
        if had_notice {
            cx.notify();
        }
    }

    /// The answer to an option change: a refusal's sentence above the composer while the chip goes back to the
    /// session's options; an accepted change leaves the composer in place without repainting the shell.
    fn finish_set_options(
        &mut self,
        session: &str,
        answer: Result<AgentOptionsSet, Refusal>,
        cx: &mut Context<Self>,
    ) {
        self.session_live_options.calls.remove(session);
        if let Err(refusal) = answer {
            self.session_notices.insert(
                session.to_owned(),
                format!("Could not change the model: {}", refusal.sentence()),
            );
            cx.notify();
        }
    }
}

impl Shell {
    /// Asks the service for an agent kind's models again. The store takes the listing the service answers with (decision 0166).
    pub(super) fn refresh_agent_models(
        &mut self,
        agent: massorca_ui::components::agent_icon::AgentKind,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let kind = self
            .store
            .read(cx)
            .state()
            .agent_kinds
            .iter()
            .find(|kind| {
                super::rail::agent_kind(crate::model::agent_sessions::agent_of_kind(&kind.id))
                    == agent
            })
            .map(|kind| kind.id.clone());
        let Some(kind) = kind else {
            return;
        };
        cx.spawn(async move |_, _| {
            let _ = service.refresh_agent_models(kind).await;
        })
        .detach();
    }

    /// Asks for an agent kind's models when the picker opens on it, if the kind lists them on demand (decision 0166,
    /// amendment). It sends the same request as the picker's refresh: a `pi-table` listing answers it from the cache of
    /// its program version, so a request that finds the listing ready runs nothing.
    pub(super) fn open_agent_listing(
        &mut self,
        agent: massorca_ui::components::agent_icon::AgentKind,
        cx: &mut Context<Self>,
    ) {
        let on_demand = self.store.read(cx).state().agent_kinds.iter().any(|kind| {
            super::rail::agent_kind(crate::model::agent_sessions::agent_of_kind(&kind.id)) == agent
                && crate::model::agent_models::is_on_demand(kind)
        });
        if on_demand {
            self.refresh_agent_models(agent, cx);
        }
    }
}
