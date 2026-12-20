//! The model chip on a session's composer (AG-14, decision 0171): it shows the session's model, effort and Fast, and a
//! pick asks `agent.set_options` while the service offers `agent-options-live/1`. Without the capability the session
//! composer has no chip, as before.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use gpui::{App, Context, Entity};
use massorca_protocol::methods::agents::{
    AgentKind, AgentModels, AgentOptionsSet, AgentSession, KindModelChoice, ModelListingFailure,
};
use massorca_ui::components::composer::Composer;
use massorca_ui::components::model_picker::Choice;

use super::Shell;
use super::start_page::{agent_brands, picker_agents};
use crate::model::agent_kinds::session_kind_choices;
use crate::model::live_options::{options_to_set, session_choice};
use crate::service::Refusal;

/// The option changes in flight, by session, and the kinds whose timed-out empty model listing has already had its
/// automatic background retry.
#[derive(Debug, Default)]
pub(super) struct LiveOptions {
    calls: HashSet<String>,
    auto_retried_listings: HashSet<String>,
}

/// Kinds whose model listing timed out with no previously cached models and have not yet had their one automatic
/// background retry. Clears the retry mark once a kind succeeds with models so a later failure may retry once again.
pub(super) fn kinds_needing_timeout_retry(
    listings: &BTreeMap<String, AgentModels>,
    reading: &BTreeSet<String>,
    retried: &mut HashSet<String>,
) -> Vec<String> {
    let mut to_retry = Vec::new();
    for (kind, listing) in listings {
        if listing.error.is_none() && !listing.models.is_empty() {
            retried.remove(kind);
        } else if listing.models.is_empty()
            && listing
                .error
                .as_ref()
                .is_some_and(|error| error.code == ModelListingFailure::TimedOut)
            && !reading.contains(kind)
            && retried.insert(kind.clone())
        {
            to_retry.push(kind.clone());
        }
    }
    to_retry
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
    /// amendment), and starts the one-time background retry for any kind whose initial listing timed out with no cached
    /// models.
    pub(super) fn open_agent_listing(
        &mut self,
        agent: massorca_ui::components::agent_icon::AgentKind,
        cx: &mut Context<Self>,
    ) {
        self.retry_timed_out_model_listings(cx);
        let on_demand = self.store.read(cx).state().agent_kinds.iter().any(|kind| {
            super::rail::agent_kind(crate::model::agent_sessions::agent_of_kind(&kind.id)) == agent
                && crate::model::agent_models::is_on_demand(kind)
        });
        if on_demand {
            self.refresh_agent_models(agent, cx);
        }
    }

    /// Retries once in the background any kind whose listing timed out with no previous models, so the picker shows a
    /// retry state instead of a dead end.
    pub(super) fn retry_timed_out_model_listings(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let to_retry = {
            let state = self.store.read(cx).state();
            kinds_needing_timeout_retry(
                &state.agent_model_listings,
                &state.agent_model_reading,
                &mut self.session_live_options.auto_retried_listings,
            )
        };
        for kind in to_retry {
            let service = service.clone();
            cx.spawn(async move |_, _| {
                let _ = service.refresh_agent_models(kind).await;
            })
            .detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use massorca_protocol::methods::agents::{AgentModel, ModelListingError, ModelSource};

    fn timed_out(models: Vec<AgentModel>) -> AgentModels {
        AgentModels {
            fetched_at_ms: (!models.is_empty()).then_some(1_000),
            models,
            error: Some(ModelListingError {
                code: ModelListingFailure::TimedOut,
                message: "the vendor CLI did not list its models in time".to_owned(),
            }),
            featured: None,
        }
    }

    fn loaded_model() -> AgentModel {
        AgentModel {
            id: "gemini-4-neon".to_owned(),
            label: "Gemini Neon".to_owned(),
            default: false,
            efforts: None,
            source: ModelSource::Discovered,
            variants: Vec::new(),
            default_effort: None,
        }
    }

    #[test]
    fn empty_timeout_retries_once_and_resets_after_success() {
        let mut retried = HashSet::new();
        let reading = BTreeSet::new();
        let mut listings = BTreeMap::from([("antigravity".to_owned(), timed_out(Vec::new()))]);

        assert_eq!(
            kinds_needing_timeout_retry(&listings, &reading, &mut retried),
            vec!["antigravity".to_owned()],
            "first empty timeout schedules one background retry"
        );
        assert!(
            kinds_needing_timeout_retry(&listings, &reading, &mut retried).is_empty(),
            "a repeated timeout does not loop automatically"
        );

        listings.insert(
            "antigravity".to_owned(),
            AgentModels {
                models: vec![loaded_model()],
                fetched_at_ms: Some(2_000),
                error: None,
                featured: Some(1),
            },
        );
        assert!(kinds_needing_timeout_retry(&listings, &reading, &mut retried).is_empty());

        listings.insert("antigravity".to_owned(), timed_out(Vec::new()));
        assert_eq!(
            kinds_needing_timeout_retry(&listings, &reading, &mut retried),
            vec!["antigravity".to_owned()],
            "after a success, a later empty timeout may retry once again"
        );
    }

    #[test]
    fn timeout_with_cached_models_or_in_flight_read_does_not_auto_retry() {
        let mut retried = HashSet::new();
        let listings = BTreeMap::from([
            ("cached".to_owned(), timed_out(vec![loaded_model()])),
            ("reading".to_owned(), timed_out(Vec::new())),
        ]);
        let reading = BTreeSet::from(["reading".to_owned()]);
        assert!(
            kinds_needing_timeout_retry(&listings, &reading, &mut retried).is_empty(),
            "stale cached models are already served, and an in-flight read is not duplicated"
        );
    }
}
