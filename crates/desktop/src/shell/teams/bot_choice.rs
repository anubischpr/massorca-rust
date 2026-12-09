//! The shared model picker in the Add and Edit bot forms: the agents it offers, the choice an edit opens on, and the
//! model and effort a bot sends. Its rows come from the start page's adapter, so both pickers read one catalogue.

use std::collections::{BTreeMap, BTreeSet};

use gpui::SharedString;
use massorca_protocol::methods::agents::AgentKind;
use massorca_ui::components::model_picker::{
    AgentAvailability, AgentBrand, AgentOption, Choice, ModelList, PickerState,
};

use crate::model::agent_kinds::KindChoice;
use crate::model::agent_models::declared_models;
use crate::model::agent_sessions::agent_of_kind;
use crate::shell::rail::agent_kind;
use crate::shell::start_page::{picked_options, picker_agents};

/// The trigger and the row that leave a bot's model and effort to its job.
const PICKED_FROM_JOB: &str = "Picked from the job";
const FIELD_TOOLTIP: &str = "Agent, model and effort";

/// What a bot form keeps beside its picker: the service's kind id of each agent the picker offers, the choice the form
/// opened with, and a stored effort the picker cannot show.
#[derive(Debug)]
pub(super) struct OpenedBotChoice {
    pub(super) agents: Vec<String>,
    opened: Choice,
    kept_effort: Option<String>,
}

/// The catalogue inputs the start page's picker adapter takes when building a bot form's picker.
pub(super) struct BotPickerCatalog<'a> {
    pub(super) catalogue: &'a [AgentKind],
    pub(super) offered: &'a [KindChoice],
    pub(super) brands: &'a BTreeMap<String, AgentBrand>,
    pub(super) fast_offered: bool,
    pub(super) reasons: &'a BTreeMap<String, String>,
    pub(super) reading: &'a BTreeSet<String>,
    pub(super) featured: &'a BTreeMap<String, usize>,
}

/// The picker a bot form opens with, and what it keeps. `stored` is the kind, model and effort of the bot an edit changes.
pub(super) fn bot_picker(
    catalog: &BotPickerCatalog<'_>,
    stored: Option<(&str, Option<&str>, Option<&str>)>,
) -> (PickerState, OpenedBotChoice) {
    let mut agents = picker_agents(
        catalog.catalogue,
        catalog.offered,
        catalog.brands,
        catalog.fast_offered,
        catalog.reasons,
        catalog.reading,
        catalog.featured,
    );
    let mut ids: Vec<String> = catalog
        .offered
        .iter()
        .map(|choice| choice.id.clone())
        .collect();
    let (choice, kept_effort, current) = match stored {
        Some((kind, model, effort)) => {
            if !ids.iter().any(|id| id == kind) {
                // A kind the host no longer offers stays the bot's agent, so saving the form keeps it.
                agents.push(AgentOption {
                    kind: agent_kind(agent_of_kind(kind)),
                    availability: AgentAvailability::Missing,
                    list: ModelList::Loaded,
                    models: Vec::new(),
                    brand: None,
                    listing_reason: None,
                    featured_rows: None,
                });
                ids.push(kind.to_owned());
            }
            let (choice, kept) = stored_choice(catalog.catalogue, kind, model, effort);
            (choice, kept, ids.iter().position(|id| id == kind))
        }
        None => (empty_choice(), None, (!ids.is_empty()).then_some(0)),
    };
    let mut state = PickerState::new(agents, choice.clone())
        .with_unset(PICKED_FROM_JOB.into())
        .without_fast()
        .with_tooltip(FIELD_TOOLTIP.into());
    if let Some(index) = current {
        state.set_agent(index);
    }
    (
        state,
        OpenedBotChoice {
            agents: ids,
            opened: choice,
            kept_effort,
        },
    )
}

/// The service's kind id of the agent the picker names.
pub(super) fn kind_id(state: &PickerState, agents: &[String]) -> Option<String> {
    agents.get(state.current_agent()?).cloned()
}

/// The model and effort a bot sends from the picker, as `picked_options` maps them. A stored effort the picker cannot
/// show is sent as stored while the choice is still the one the form opened with.
pub(super) fn sent_values(
    state: &PickerState,
    catalogue: &[AgentKind],
    opened: &OpenedBotChoice,
) -> (Option<String>, Option<String>) {
    let choice = state.choice();
    if choice.model.is_empty() {
        return (None, None);
    }
    let picked = picked_options(state, true, catalogue);
    let model = if state.current_model().is_some() {
        picked.model
    } else {
        // A model no kind offers is sent as stored, until another is chosen.
        Some(choice.model.to_string())
    };
    let kept = || {
        (*choice == opened.opened)
            .then(|| opened.kept_effort.clone())
            .flatten()
    };
    (model, picked.effort.or_else(kept))
}

fn empty_choice() -> Choice {
    Choice {
        model: SharedString::default(),
        effort: None,
        fast: false,
    }
}

/// The picker's choice for a stored model and effort, and the effort kept as stored when the picker cannot show it.
fn stored_choice(
    catalogue: &[AgentKind],
    kind: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> (Choice, Option<String>) {
    let (row, index) = match (model, effort) {
        (Some(model), Some(effort)) => (
            Some(model),
            level_index(catalogue, kind, Some(model), effort),
        ),
        (Some(model), None) => (Some(model), None),
        // A kind that declares levels and no models offers them on its own row, so a level stands without a model.
        (None, Some(effort)) if kind_row_only(catalogue, kind) => {
            (Some(kind), level_index(catalogue, kind, None, effort))
        }
        (None, _) => (None, None),
    };
    let kept = match (model, effort) {
        (Some(_), Some(effort)) if index.is_none() => Some(effort.to_owned()),
        _ => None,
    };
    let choice = Choice {
        model: row.unwrap_or_default().into(),
        effort: index,
        fast: false,
    };
    (choice, kept)
}

/// The position of `effort` among the levels the picker lists on the row of `model`, or on the kind's own row.
fn level_index(
    catalogue: &[AgentKind],
    kind: &str,
    model: Option<&str>,
    effort: &str,
) -> Option<usize> {
    let declared = catalogue.iter().find(|candidate| candidate.id == kind)?;
    let levels: Vec<String> = match model {
        Some(model) => {
            let models = declared_models(declared);
            let found = models.iter().find(|candidate| candidate.holds(model))?;
            match found.variant(model) {
                Some(variant) => variant
                    .efforts
                    .iter()
                    .map(|level| level.id.clone())
                    .collect(),
                None => found.efforts.iter().map(|level| level.id.clone()).collect(),
            }
        }
        None => declared
            .effort
            .as_ref()?
            .levels
            .iter()
            .map(|level| level.id.clone())
            .collect(),
    };
    levels.iter().position(|level| level == effort)
}

/// Whether the kind declares no models of its own, so its one row stands for it.
fn kind_row_only(catalogue: &[AgentKind], kind: &str) -> bool {
    catalogue
        .iter()
        .find(|candidate| candidate.id == kind)
        .is_none_or(|candidate| declared_models(candidate).is_empty())
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::agents::{
        KindEffort, KindEffortLevel, KindModel, KindModelChoice, PackageState,
    };

    use super::*;
    use crate::service::fixtures::{agent_kind, base_kind_effort, base_kind_model_choice};

    fn level(id: &str) -> KindEffortLevel {
        KindEffortLevel {
            id: id.into(),
            label: id.into(),
        }
    }

    fn choice(id: &str, efforts: Option<&[&str]>) -> KindModelChoice {
        KindModelChoice {
            id: id.into(),
            label: id.into(),
            efforts: efforts.map(|ids| ids.iter().map(|id| (*id).to_owned()).collect()),
            ..base_kind_model_choice()
        }
    }

    /// Claude as `agent.kinds` lists it: Opus takes every level, Haiku only low, and the kind declares low and high.
    fn claude() -> AgentKind {
        AgentKind {
            model: Some(KindModel {
                listing: None,
                choices: vec![choice("opus", None), choice("haiku", Some(&["low"]))],
            }),
            effort: Some(KindEffort {
                levels: vec![level("low"), level("high")],
                ..base_kind_effort()
            }),
            ..agent_kind("claude", "Claude", PackageState::Enabled)
        }
    }

    fn picked(model: &str, effort: Option<usize>) -> Choice {
        Choice {
            model: model.into(),
            effort,
            fast: false,
        }
    }

    #[test]
    fn a_stored_model_and_level_the_kind_offers_are_chosen_on_the_picker() {
        assert_eq!(
            stored_choice(&[claude()], "claude", Some("opus"), Some("high")),
            (picked("opus", Some(1)), None)
        );
    }

    #[test]
    fn a_level_the_stored_model_does_not_accept_is_kept_as_stored() {
        assert_eq!(
            stored_choice(&[claude()], "claude", Some("haiku"), Some("high")),
            (picked("haiku", None), Some("high".to_owned()))
        );
    }

    #[test]
    fn a_model_the_kind_no_longer_lists_is_kept_as_stored_with_its_level() {
        assert_eq!(
            stored_choice(&[claude()], "claude", Some("gone"), Some("low")),
            (picked("gone", None), Some("low".to_owned()))
        );
    }

    #[test]
    fn picking_a_model_from_unset_syncs_default_effort_for_sent_values() {
        let mut kind = claude();
        if let Some(effort) = kind.effort.as_mut() {
            effort.default = Some("high".into());
        }
        let catalogue = vec![kind];
        let offered = vec![KindChoice {
            id: "claude".into(),
            name: "Claude".into(),
            unavailable: None,
        }];
        let (mut state, opened) = bot_picker(
            &BotPickerCatalog {
                catalogue: &catalogue,
                offered: &offered,
                brands: &BTreeMap::new(),
                fast_offered: false,
                reasons: &BTreeMap::new(),
                reading: &BTreeSet::new(),
                featured: &BTreeMap::new(),
            },
            None,
        );
        let opus = state.locate("opus").unwrap();
        assert!(state.select_model(opus));
        assert_eq!(state.chip_labels(), ("opus".into(), Some("high".into())));
        assert_eq!(
            sent_values(&state, &catalogue, &opened),
            (Some("opus".into()), Some("high".into()))
        );
    }
}
