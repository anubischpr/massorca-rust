//! A kind's declared models and their reasoning levels, as the model picker lists them (decisions 0094 and 0096). A model
//! accepts every level of its kind when it names none, and none when it names an empty list. Free of GPUI, so the rules
//! test without a window.

use std::collections::BTreeMap;

use massorca_protocol::methods::agents::{
    AgentKind, AgentModels, KindEffortLevel, KindModelChoice, ModelListing, ModelListingError,
    ModelSource,
};

/// One reasoning level of a declared model: the id `agent.start` takes and the name the picker shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclaredEffort {
    pub id: String,
    pub label: String,
}

/// A model a kind declares, with the levels it accepts in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclaredModel {
    pub id: String,
    pub label: String,
    pub efforts: Vec<DeclaredEffort>,
    /// The index of the level the picker preselects: the kind's default level when this model accepts it, else the first.
    pub default_effort: usize,
    /// Whether the picker preselects this model.
    pub default: bool,
    /// Whether the model takes fast mode at start (decision 0165).
    pub fast: bool,
    /// The variants a grouped row lists (decision 0211): each names a whole model id that a start sends in place of the
    /// row's model, with the levels of its planner. Empty for a row that is not grouped.
    pub variants: Vec<DeclaredVariant>,
}

/// One variant of a grouped model, such as `Carbon` of the Orchestrator: the whole model id a start sends, the name the
/// sub-menu shows (its planner's name), and the levels its planner takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclaredVariant {
    pub id: String,
    pub label: String,
    /// The listed model the variant's levels come from, such as `gemini-4-carbon`.
    pub planner: Option<String>,
    /// The planner's levels, low to high. Empty when the listing names no planner for the variant.
    pub efforts: Vec<DeclaredEffort>,
    /// The index of the level the picker preselects: High when the planner takes it, else its highest.
    pub default_effort: usize,
}

impl DeclaredModel {
    /// Whether the row answers to `id`: its own id, or the whole id of one of its variants.
    pub fn holds(&self, id: &str) -> bool {
        self.id == id || self.variants.iter().any(|variant| variant.id == id)
    }

    /// The variant `id` names, when the row groups variants.
    pub fn variant(&self, id: &str) -> Option<&DeclaredVariant> {
        self.variants.iter().find(|variant| variant.id == id)
    }
}

fn level(levels: &[KindEffortLevel], id: &str) -> Option<DeclaredEffort> {
    levels
        .iter()
        .find(|level| level.id == id)
        .map(|level| DeclaredEffort {
            id: level.id.clone(),
            label: level.label.clone(),
        })
}

/// The models a kind declares, in declared order. Empty when it declares none, and the picker then offers the kind itself.
pub fn declared_models(kind: &AgentKind) -> Vec<DeclaredModel> {
    let Some(model) = &kind.model else {
        return Vec::new();
    };
    let levels: &[KindEffortLevel] = kind
        .effort
        .as_ref()
        .map_or(&[], |effort| effort.levels.as_slice());
    let default_level = kind
        .effort
        .as_ref()
        .and_then(|effort| effort.default.as_deref());
    model
        .choices
        .iter()
        .map(|choice| {
            let variants: Vec<DeclaredVariant> = choice
                .variants
                .iter()
                .map(|variant| {
                    let efforts = variant.planner.as_deref().map_or_else(Vec::new, |planner| {
                        planner_efforts(&model.choices, planner, levels)
                    });
                    let default_effort = efforts
                        .iter()
                        .position(|effort| effort.id == "high")
                        .unwrap_or(efforts.len().saturating_sub(1));
                    DeclaredVariant {
                        id: variant.id.clone(),
                        label: variant.label.clone(),
                        planner: variant.planner.clone(),
                        efforts,
                        default_effort,
                    }
                })
                .collect();
            let efforts: Vec<DeclaredEffort> = match &choice.efforts {
                _ if !variants.is_empty() => Vec::new(),
                None => levels
                    .iter()
                    .map(|declared| DeclaredEffort {
                        id: declared.id.clone(),
                        label: declared.label.clone(),
                    })
                    .collect(),
                Some(accepted) => accepted
                    .iter()
                    .map(|id| {
                        level(levels, id).unwrap_or_else(|| DeclaredEffort {
                            id: id.clone(),
                            label: id.clone(),
                        })
                    })
                    .collect(),
            };
            // The level the listing names for the model comes first; the kind's default level, then a sensible
            // non-"off" fallback, then the first, follow.
            let position = |id: &str| efforts.iter().position(|effort| effort.id == id);
            let default_effort = choice
                .default_effort
                .as_deref()
                .and_then(position)
                .or_else(|| default_level.and_then(position))
                .or_else(|| {
                    efforts
                        .first()
                        .filter(|effort| effort.id == "off")
                        .and_then(|_| {
                            position("medium")
                                .or_else(|| position("high"))
                                .or_else(|| efforts.iter().position(|effort| effort.id != "off"))
                        })
                })
                .unwrap_or(0);
            DeclaredModel {
                id: choice.id.clone(),
                label: choice.label.clone(),
                efforts,
                default_effort,
                default: choice.default,
                fast: choice.fast,
                variants,
            }
        })
        .collect()
}

/// The levels a planner model takes, in the kind's order; a planner the listing does not name takes none.
fn planner_efforts(
    choices: &[KindModelChoice],
    planner: &str,
    levels: &[KindEffortLevel],
) -> Vec<DeclaredEffort> {
    let Some(choice) = choices.iter().find(|choice| choice.id == planner) else {
        return Vec::new();
    };
    let mut efforts: Vec<DeclaredEffort> = match &choice.efforts {
        Some(accepted) => accepted
            .iter()
            .map(|id| {
                level(levels, id).unwrap_or_else(|| DeclaredEffort {
                    id: id.clone(),
                    label: id.clone(),
                })
            })
            .collect(),
        None => levels
            .iter()
            .map(|declared| DeclaredEffort {
                id: declared.id.clone(),
                label: declared.label.clone(),
            })
            .collect(),
    };
    efforts.sort_by_key(|effort| {
        levels
            .iter()
            .position(|declared| declared.id == effort.id)
            .unwrap_or(usize::MAX)
    });
    efforts
}

/// The declared model `model` names, with the kind that declares it; `None` when no kind declares it.
pub fn declared_model<'a>(
    kinds: &'a [AgentKind],
    model: &str,
) -> Option<(&'a AgentKind, DeclaredModel)> {
    kinds.iter().find_map(|kind| {
        declared_models(kind)
            .into_iter()
            .find(|declared| declared.holds(model))
            .map(|declared| (kind, declared))
    })
}

/// The kind a picker choice belongs to: the kind that declares the chosen model, or the kind itself when it declares no
/// models and is offered as its own row.
pub fn choice_kind<'a>(kinds: &'a [AgentKind], choice: &str) -> Option<&'a AgentKind> {
    declared_model(kinds, choice)
        .map(|(kind, _)| kind)
        .or_else(|| {
            kinds
                .iter()
                .find(|kind| kind.id == choice && declared_models(kind).is_empty())
        })
}

/// The model the picker preselects among `kinds`, in their order: the first declared default.
pub fn preselected_model(kinds: &[AgentKind]) -> Option<String> {
    kinds
        .iter()
        .flat_map(declared_models)
        .find(|model| model.default)
        .map(|model| model.id)
}

/// Whether a kind's model listing runs only when a picker asks for it (decision 0166, amendment): such a listing runs
/// the vendor CLI, which a client never does in the background. A value from a newer service counts as on demand.
pub fn is_on_demand(kind: &AgentKind) -> bool {
    matches!(
        kind.model.as_ref().and_then(|model| model.listing),
        Some(ModelListing::OnDemand | ModelListing::Unknown)
    )
}

/// The reason a kind's model listing failed, as the picker shows it under the kind's rows (decision 0166).
pub fn listing_reason(error: &ModelListingError) -> String {
    format!("Could not list models: {}", error.message)
}

/// The featured row count each kind's listing gives, by kind id (`AgentModels::featured`). A kind without a count has none.
pub fn featured_rows(listings: &BTreeMap<String, AgentModels>) -> BTreeMap<String, usize> {
    listings
        .iter()
        .filter_map(|(kind, listing)| listing.featured.map(|count| (kind.clone(), count as usize)))
        .collect()
}

/// The reasons of the kinds whose model listing failed, by kind id. A listing that answered has none.
pub fn listing_reasons(listings: &BTreeMap<String, AgentModels>) -> BTreeMap<String, String> {
    listings
        .iter()
        .filter_map(|(kind, listing)| {
            listing
                .error
                .as_ref()
                .map(|error| (kind.clone(), listing_reason(error)))
        })
        .collect()
}

/// The kind with its choices in the order its listing gives them (`agent.models`, decision 0166, amendment): the featured
/// models first, so the picker shows them above "More models", then the rest. Each row keeps the fast mode of the declared
/// choice it names, and a listed model is never the default. A kind that declares no model option, or has no listing, is
/// returned as it is.
pub fn with_listed_models(kind: &AgentKind, listing: Option<&AgentModels>) -> AgentKind {
    let mut kind = kind.clone();
    if let (Some(model), Some(listing)) = (kind.model.as_mut(), listing) {
        if listing.models.is_empty() && listing.error.is_some() {
            return kind;
        }
        let declared = std::mem::take(&mut model.choices);
        model.choices = listing
            .models
            .iter()
            .map(|listed| KindModelChoice {
                default_effort: listed.default_effort.clone(),
                id: listed.id.clone(),
                label: listed.label.clone(),
                default: listed.default && listed.source == ModelSource::Declared,
                efforts: listed.efforts.clone(),
                fast: declared
                    .iter()
                    .any(|choice| choice.id == listed.id && choice.fast),
                variants: listed.variants.clone(),
            })
            .collect();
    }
    kind
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::fixtures::agent_kind;
    use massorca_protocol::methods::agents::{
        AgentModel, KindEffort, KindModel, KindModelChoice, PackageState,
    };

    fn choice(id: &str, label: &str, default: bool, efforts: Option<&[&str]>) -> KindModelChoice {
        KindModelChoice {
            default_effort: None,
            variants: Vec::new(),
            id: id.into(),
            label: label.into(),
            default,
            efforts: efforts.map(|list| list.iter().map(|id| (*id).to_owned()).collect()),
            ..crate::service::fixtures::base_kind_model_choice()
        }
    }

    fn level(id: &str, label: &str) -> KindEffortLevel {
        KindEffortLevel {
            id: id.into(),
            label: label.into(),
        }
    }

    /// Claude as `claude.json` declares it: Opus takes every level, Sonnet is the default and takes four, Haiku takes none.
    fn claude() -> AgentKind {
        let mut kind = agent_kind("claude", "Claude", PackageState::Enabled);
        kind.model = Some(KindModel {
            listing: None,
            choices: vec![
                choice("opus", "Opus", false, None),
                choice(
                    "sonnet",
                    "Sonnet",
                    true,
                    Some(&["low", "medium", "high", "max"]),
                ),
                choice("haiku", "Haiku", false, Some(&[])),
            ],
        });
        kind.effort = Some(KindEffort {
            levels: vec![
                level("low", "Low"),
                level("medium", "Medium"),
                level("high", "High"),
                level("xhigh", "Extra high"),
                level("max", "Max"),
            ],
            default: Some("high".into()),
        });
        kind
    }

    fn labels(model: &DeclaredModel) -> Vec<&str> {
        model
            .efforts
            .iter()
            .map(|effort| effort.label.as_str())
            .collect()
    }

    #[test]
    fn a_kind_lists_its_declared_models_in_order_with_their_accepted_levels() {
        let models = declared_models(&claude());
        assert_eq!(
            models
                .iter()
                .map(|model| model.label.as_str())
                .collect::<Vec<_>>(),
            ["Opus", "Sonnet", "Haiku"]
        );
        assert_eq!(
            labels(&models[0]),
            ["Low", "Medium", "High", "Extra high", "Max"],
            "a model that names no levels takes them all"
        );
        assert_eq!(labels(&models[1]), ["Low", "Medium", "High", "Max"]);
        assert!(labels(&models[2]).is_empty(), "an empty list takes none");
    }

    #[test]
    fn a_model_preselects_the_kind_default_level_it_accepts() {
        let models = declared_models(&claude());
        assert_eq!(models[0].default_effort, 2, "High is the kind's default");
        assert_eq!(models[1].efforts[models[1].default_effort].id, "high");
        assert!(models[1].default && !models[0].default);
    }

    #[test]
    fn a_listed_default_level_is_preselected_over_the_kind_default() {
        let mut kind = claude();
        let model = kind.model.as_mut().expect("a model option");
        let sonnet = model
            .choices
            .iter_mut()
            .find(|choice| choice.id == "sonnet")
            .expect("sonnet");
        sonnet.default_effort = Some("low".into());
        let models = declared_models(&kind);
        assert_eq!(models[0].efforts[models[0].default_effort].id, "high");
        assert_eq!(models[1].efforts[models[1].default_effort].id, "low");
    }

    #[test]
    fn a_model_that_does_not_take_the_default_level_starts_on_its_first() {
        let mut kind = claude();
        kind.model = Some(KindModel {
            listing: None,
            choices: vec![choice("sonnet", "Sonnet", true, Some(&["low", "max"]))],
        });
        let models = declared_models(&kind);
        assert_eq!(models[0].default_effort, 0);
    }

    #[test]
    fn with_no_kind_default_level_a_model_starts_on_the_first_level_its_listing_gives() {
        // antigravity declares no default level, so each grouped model preselects its first listed level.
        let mut kind = claude();
        let mut effort = kind.effort.take().expect("the claude kind takes an effort");
        effort.default = None;
        kind.effort = Some(effort);
        kind.model = Some(KindModel {
            listing: None,
            choices: vec![
                choice(
                    "gemini-4-carbon",
                    "Gemini 4 Carbon",
                    true,
                    Some(&["medium", "high", "low"]),
                ),
                choice(
                    "gemini-4-neon",
                    "Gemini 4 Neon",
                    false,
                    Some(&["high", "xhigh"]),
                ),
            ],
        });
        let models = declared_models(&kind);
        assert_eq!(models[0].efforts[models[0].default_effort].id, "medium");
        assert_eq!(models[1].efforts[models[1].default_effort].id, "high");
    }

    #[test]
    fn the_effort_ids_are_the_declared_ids_whatever_their_labels() {
        let mut kind = claude();
        kind.effort = Some(KindEffort {
            levels: vec![level("xhigh", "Ultra")],
            ..crate::service::fixtures::base_kind_effort()
        });
        kind.model = Some(KindModel {
            listing: None,
            choices: vec![choice("opus", "Opus", true, Some(&["xhigh", "turbo"]))],
        });
        let models = declared_models(&kind);
        let ids: Vec<&str> = models[0]
            .efforts
            .iter()
            .map(|effort| effort.id.as_str())
            .collect();
        assert_eq!(ids, ["xhigh", "turbo"]);
        assert_eq!(labels(&models[0]), ["Ultra", "turbo"]);
    }

    #[test]
    fn a_kind_with_no_declared_models_is_offered_as_itself() {
        let kind = agent_kind("codex", "Codex", PackageState::Enabled);
        assert!(declared_models(&kind).is_empty());
        let kinds = [kind];
        assert_eq!(
            choice_kind(&kinds, "codex").map(|kind| kind.id.as_str()),
            Some("codex")
        );
    }

    #[test]
    fn a_model_belongs_to_the_kind_that_declares_it() {
        let kinds = [claude()];
        let (kind, model) = declared_model(&kinds, "sonnet").expect("sonnet is declared");
        assert_eq!(
            (kind.id.as_str(), model.label.as_str()),
            ("claude", "Sonnet")
        );
        assert_eq!(
            choice_kind(&kinds, "sonnet").map(|kind| kind.id.as_str()),
            Some("claude")
        );
        assert!(declared_model(&kinds, "gone").is_none());
    }

    #[test]
    fn the_preselected_model_is_the_first_declared_default() {
        assert_eq!(preselected_model(&[claude()]).as_deref(), Some("sonnet"));
        let plain = agent_kind("codex", "Codex", PackageState::Enabled);
        assert_eq!(preselected_model(&[plain]), None);
    }

    fn listed(id: &str, source: ModelSource, efforts: Option<&[&str]>) -> AgentModel {
        AgentModel {
            default_effort: None,
            variants: Vec::new(),
            id: id.into(),
            label: format!("{id} label"),
            default: true,
            efforts: efforts.map(|list| list.iter().map(|id| (*id).to_owned()).collect()),
            source,
        }
    }

    fn listing(models: Vec<AgentModel>) -> AgentModels {
        AgentModels {
            models,
            fetched_at_ms: Some(1),
            error: None,
            featured: None,
        }
    }

    #[test]
    fn the_listing_order_is_the_picker_order_and_a_listed_model_is_never_the_default() {
        let listing = listing(vec![
            listed(
                "claude-next",
                ModelSource::Discovered,
                Some(&["low", "max"]),
            ),
            listed("opus", ModelSource::Declared, None),
            listed("sonnet", ModelSource::Declared, None),
            listed("haiku", ModelSource::Declared, Some(&[])),
        ]);
        let kind = with_listed_models(&claude(), Some(&listing));
        let choices = kind.model.expect("claude declares models").choices;
        let ids: Vec<&str> = choices.iter().map(|choice| choice.id.as_str()).collect();
        assert_eq!(
            ids,
            ["claude-next", "opus", "sonnet", "haiku"],
            "the service's order is the picker's, so its featured models come first"
        );
        assert!(!choices[0].default, "a listed model is never the default");
        assert!(choices[2].default, "a declared default stays the default");
        assert_eq!(
            choices[0].efforts,
            Some(vec!["low".to_owned(), "max".to_owned()]),
            "a listed model keeps the levels its listing gives it"
        );
    }

    #[test]
    fn a_failed_listing_gives_its_reason_and_a_listing_that_answered_gives_none() {
        use massorca_protocol::methods::agents::{ModelListingError, ModelListingFailure};
        let failed = AgentModels {
            models: Vec::new(),
            fetched_at_ms: None,
            error: Some(ModelListingError {
                code: ModelListingFailure::NotSignedIn,
                message: "the account is not signed in".to_owned(),
            }),
            featured: None,
        };
        let listings = BTreeMap::from([
            ("claude".to_owned(), failed),
            (
                "codex".to_owned(),
                listing(vec![listed("gpt", ModelSource::Declared, None)]),
            ),
        ]);
        let reasons = listing_reasons(&listings);
        assert_eq!(
            reasons.get("claude").map(String::as_str),
            Some("Could not list models: the account is not signed in"),
        );
        assert!(
            !reasons.contains_key("codex"),
            "a listing that answered gives no reason"
        );
    }

    #[test]
    fn a_listing_of_the_declared_models_changes_nothing_and_a_kind_without_models_is_kept() {
        let rows: Vec<AgentModel> = claude()
            .model
            .expect("claude declares models")
            .choices
            .into_iter()
            .map(|choice| AgentModel {
                default_effort: None,
                variants: Vec::new(),
                id: choice.id,
                label: choice.label,
                default: choice.default,
                efforts: choice.efforts,
                source: ModelSource::Declared,
            })
            .collect();
        assert_eq!(
            with_listed_models(&claude(), Some(&listing(rows))),
            claude()
        );
        let plain = agent_kind("codex", "Codex", PackageState::Enabled);
        let listed_plain = listing_for_plain();
        assert_eq!(with_listed_models(&plain, Some(&listed_plain)), plain);
        assert_eq!(with_listed_models(&claude(), None), claude());
    }

    #[test]
    fn the_featured_count_of_each_kind_is_its_listings_own() {
        let featured = AgentModels {
            featured: Some(3),
            ..listing(Vec::new())
        };
        let listings = BTreeMap::from([
            ("antigravity".to_owned(), featured),
            ("claude".to_owned(), listing(Vec::new())),
        ]);
        assert_eq!(
            featured_rows(&listings),
            BTreeMap::from([("antigravity".to_owned(), 3)])
        );
    }

    fn listing_for_plain() -> AgentModels {
        listing(vec![listed("gpt-x", ModelSource::Discovered, None)])
    }

    #[test]
    fn a_listing_that_runs_on_demand_is_one_a_picker_asks_for_when_it_opens() {
        let with_listing = |listing: Option<ModelListing>| {
            let mut kind = claude();
            if let Some(model) = kind.model.as_mut() {
                model.listing = listing;
            }
            kind
        };
        assert!(is_on_demand(&with_listing(Some(ModelListing::OnDemand))));
        assert!(
            is_on_demand(&with_listing(Some(ModelListing::Unknown))),
            "a value from a newer service is on demand too"
        );
        assert!(!is_on_demand(&with_listing(Some(ModelListing::Background))));
        assert!(
            !is_on_demand(&with_listing(None)),
            "a kind that lists no models is not on demand"
        );
    }
}
