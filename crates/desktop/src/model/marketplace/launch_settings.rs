//! A kind's launch settings as the Marketplace item page shows and changes them (decision 0211): the model each declared
//! field holds, and the value a pick sends. Free of GPUI, so the rules test as Rust.

use std::collections::BTreeMap;

use massorca_protocol::methods::agents::{AgentKind, KindSettingsSetParams};
use massorca_ui::components::model_picker::Choice;

use crate::model::agent_models::{DeclaredModel, declared_models};

/// The section's title. A kind's declaration names no title, only each field's id, label and help, so the title is this.
pub const SECTION_TITLE: &str = "Launch settings";

/// The id a pick sends for a field: a variant row sends the variant's whole id, a row with levels sends `<row>-<level>`,
/// and any other row sends its own id. `None` when the kind lists no model with the picked row.
pub fn option_id(kind: &AgentKind, choice: &Choice) -> Option<String> {
    let declared = declared_models(kind);
    let model = declared
        .iter()
        .find(|model| model.id == choice.model.as_ref())?;
    let level = choice.effort.and_then(|index| model.efforts.get(index));
    Some(match level {
        Some(level) if model.variants => level.id.clone(),
        Some(level) => format!("{}-{}", model.id, level.id),
        None => model.id.clone(),
    })
}

/// The picker choice that shows a stored field value: the row it names, with the level it names. `None` when the kind
/// lists no model with that id.
pub fn choice_of_option(kind: &AgentKind, value: &str) -> Option<Choice> {
    declared_models(kind).iter().find_map(|model| {
        if model.variants {
            return level_choice(model, value);
        }
        if model.id == value {
            let effort = (!model.efforts.is_empty()).then_some(model.default_effort);
            return Some(choice(model, effort));
        }
        level_choice(model, value)
    })
}

/// The choice of the row whose level (or variant) has `value` as its id.
fn level_choice(model: &DeclaredModel, value: &str) -> Option<Choice> {
    model
        .efforts
        .iter()
        .position(|effort| {
            if model.variants {
                effort.id == value
            } else {
                format!("{}-{}", model.id, effort.id) == value
            }
        })
        .map(|index| choice(model, Some(index)))
}

fn choice(model: &DeclaredModel, effort: Option<usize>) -> Choice {
    Choice {
        model: model.id.clone().into(),
        effort,
        fast: false,
    }
}

/// The `agent.settings.set` that stores `value` for `field` of `kind`; the kind's other fields keep their values.
pub fn set_params(kind: &str, field: &str, value: String) -> KindSettingsSetParams {
    KindSettingsSetParams {
        kind: kind.to_owned(),
        options: BTreeMap::from([(field.to_owned(), value)]),
        ..Default::default()
    }
}

/// The `agent.settings.set` that removes `field` of `kind`; the kind's other fields keep their values.
pub fn clear_params(kind: &str, field: &str) -> KindSettingsSetParams {
    KindSettingsSetParams {
        kind: kind.to_owned(),
        remove_options: vec![field.to_owned()],
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::fixtures::{agent_kind, base_kind_model_choice};
    use massorca_protocol::methods::agents::{
        KindEffort, KindEffortLevel, KindModel, KindModelChoice, ModelVariant, PackageState,
    };

    fn level(id: &str) -> KindEffortLevel {
        KindEffortLevel {
            id: id.into(),
            label: id.into(),
        }
    }

    fn variant(id: &str) -> ModelVariant {
        ModelVariant {
            id: id.into(),
            label: id.into(),
            planner: None,
        }
    }

    /// Antigravity's shape: a row of three variants, and a grouped row with two levels.
    fn antigravity() -> AgentKind {
        let mut kind = agent_kind("antigravity", "Antigravity", PackageState::Enabled);
        kind.effort = Some(KindEffort {
            levels: vec![level("low"), level("high")],
            default: Some("high".into()),
        });
        kind.model = Some(KindModel {
            listing: None,
            choices: vec![
                KindModelChoice {
                    id: "gemini-pro-orchestrator-neon".into(),
                    label: "Orchestrator".into(),
                    variants: vec![
                        variant("gemini-pro-orchestrator-neon"),
                        variant("gemini-pro-orchestrator"),
                        variant("gemini-pro-orchestrator-argon"),
                    ],
                    ..base_kind_model_choice()
                },
                KindModelChoice {
                    id: "gemini-flash".into(),
                    label: "Flash".into(),
                    efforts: Some(vec!["low".into(), "high".into()]),
                    ..base_kind_model_choice()
                },
            ],
        });
        kind
    }

    fn pick(model: &str, effort: Option<usize>) -> Choice {
        Choice {
            model: model.into(),
            effort,
            fast: false,
        }
    }

    #[test]
    fn a_variant_row_sends_the_whole_variant_id() {
        assert_eq!(
            option_id(
                &antigravity(),
                &pick("gemini-pro-orchestrator-neon", Some(2))
            )
            .as_deref(),
            Some("gemini-pro-orchestrator-argon")
        );
    }

    #[test]
    fn a_grouped_row_sends_its_row_and_level() {
        assert_eq!(
            option_id(&antigravity(), &pick("gemini-flash", Some(0))).as_deref(),
            Some("gemini-flash-low")
        );
        assert_eq!(
            option_id(&antigravity(), &pick("gemini-flash", None)).as_deref(),
            Some("gemini-flash")
        );
    }

    #[test]
    fn a_model_the_kind_does_not_list_sends_nothing() {
        assert_eq!(option_id(&antigravity(), &pick("gemini-x", None)), None);
    }

    #[test]
    fn a_stored_value_shows_its_row_and_level() {
        let kind = antigravity();
        assert_eq!(
            choice_of_option(&kind, "gemini-pro-orchestrator"),
            Some(pick("gemini-pro-orchestrator-neon", Some(1)))
        );
        assert_eq!(
            choice_of_option(&kind, "gemini-flash-high"),
            Some(pick("gemini-flash", Some(1)))
        );
        assert_eq!(
            choice_of_option(&kind, "gemini-flash"),
            Some(pick("gemini-flash", Some(1))),
            "a row without a level shows the kind's default level"
        );
        assert_eq!(choice_of_option(&kind, "gemini-x"), None);
    }

    #[test]
    fn a_pick_round_trips_through_its_stored_value() {
        let kind = antigravity();
        for choice in [
            pick("gemini-pro-orchestrator-neon", Some(2)),
            pick("gemini-flash", Some(0)),
        ] {
            let value = option_id(&kind, &choice).expect("listed");
            let shown = choice_of_option(&kind, &value).map(|shown| (shown.model, shown.effort));
            assert_eq!(shown, Some((choice.model, choice.effort)));
        }
    }

    #[test]
    fn set_and_clear_name_only_their_field() {
        let set = set_params("antigravity", "planner", "gemini-flash-low".into());
        assert_eq!(set.kind, "antigravity");
        assert_eq!(
            set.options.get("planner").map(String::as_str),
            Some("gemini-flash-low")
        );
        assert!(set.remove_options.is_empty());

        let clear = clear_params("antigravity", "planner");
        assert_eq!(clear.remove_options, ["planner"]);
        assert!(clear.options.is_empty());
    }
}
