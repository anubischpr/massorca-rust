//! The launch settings section of an agent kind's item page: shown for a kind that declares fields, a pick and Clear send
//! the service's set, and a refused change is shown under its field. A scripted service answers each call.

use crate::model::marketplace::MarketplaceItemId;
use crate::model::navigation::MarketplacePage;
use crate::service::fixtures::agent_kind;
use crate::service::{Command, ModelListingCommand, Refusal, StoreUpdate};
use crate::shell::service_tests::{Rig, click, draw, rig};
use gpui::{Entity, TestAppContext, VisualTestContext};
use massorca_protocol::methods::agents::{
    AgentModel, AgentModels, KindEffort, KindEffortLevel, KindLaunchField, KindModel,
    KindModelChoice, KindSettings, ModelListing, ModelSource, ModelVariant, PackageState,
};
use massorca_ui::components::model_picker::{Choice, ModelPicker, ModelPickerEvent, PickerView};
use tokio::sync::oneshot;

/// Antigravity as the service declares it: two launch fields, and one grouped model with two levels.
fn antigravity() -> massorca_protocol::methods::agents::AgentKind {
    let mut kind = agent_kind("antigravity", "Antigravity", PackageState::Enabled);
    kind.effort = Some(KindEffort {
        levels: vec![
            KindEffortLevel {
                id: "low".into(),
                label: "Low".into(),
            },
            KindEffortLevel {
                id: "high".into(),
                label: "High".into(),
            },
        ],
        default: Some("high".into()),
    });
    kind.model = Some(KindModel {
        listing: None,
        choices: vec![KindModelChoice {
            id: "gemini-flash".into(),
            label: "Flash".into(),
            efforts: Some(vec!["low".into(), "high".into()]),
            ..crate::service::fixtures::base_kind_model_choice()
        }],
    });
    kind
}

/// What `agent.settings.get` answers for Antigravity: its declared fields and the values set.
fn settings(kind: &str, fields: bool, options: &[(&str, &str)]) -> KindSettings {
    KindSettings {
        kind: kind.into(),
        launch_fields: if fields {
            ["planner", "executor"]
                .iter()
                .map(|id| KindLaunchField {
                    id: (*id).into(),
                    label: format!("{id} model"),
                    help: format!("Chooses the {id}."),
                })
                .collect()
        } else {
            Vec::new()
        },
        options: options
            .iter()
            .map(|(field, value)| ((*field).to_owned(), (*value).to_owned()))
            .collect(),
        ..Default::default()
    }
}

/// A connected shell that lists the kinds, with the item page of the first kind open.
fn open_kind<'a>(
    cx: &'a mut TestAppContext,
    kinds: Vec<massorca_protocol::methods::agents::AgentKind>,
    kind: &str,
) -> (Rig, &'a mut VisualTestContext, MarketplaceItemId) {
    let (rig, cx) = rig(cx, &[]);
    rig.updates
        .send(StoreUpdate::AgentSettingsOffered(true))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::AgentKindsResync(kinds))
        .expect("the store listens");
    cx.run_until_parked();
    let id = rig
        .shell
        .read_with(cx, |shell, _| {
            shell
                .model()
                .marketplace()
                .items
                .iter()
                .find(|item| item.agent_kind.as_deref() == Some(kind))
                .map(|item| item.id)
        })
        .expect("the kind is listed");
    rig.shell.update(cx, |shell, cx| {
        shell.open_marketplace(MarketplacePage::Item(id), cx)
    });
    (rig, cx, id)
}

/// Draws the page and answers the settings read the page asked for.
fn answer_read(rig: &mut Rig, cx: &mut VisualTestContext, answer: KindSettings) {
    draw(cx);
    cx.run_until_parked();
    while let Some(command) = rig.script.next() {
        if let Command::AgentSettingsGet { reply, .. } = command {
            let _ = reply.send(Ok(answer));
            cx.run_until_parked();
            draw(cx);
            return;
        }
    }
    panic!("the page reads the kind's settings");
}

type SetCall = (
    massorca_protocol::methods::agents::KindSettingsSetParams,
    oneshot::Sender<Result<KindSettings, Refusal>>,
);

fn next_set(rig: &mut Rig) -> SetCall {
    while let Some(command) = rig.script.next() {
        if let Command::AgentSettingsSet { params, reply } = command {
            return (params, reply);
        }
    }
    panic!("the change is sent to the service");
}

/// Emits a pick from the planner field's picker, as the person's choice in the popover does.
fn pick_planner(rig: &Rig, cx: &mut VisualTestContext, choice: Choice) {
    let key = ("antigravity".to_owned(), "planner".to_owned());
    let picker = rig.shell.read_with(cx, |shell, _| {
        shell
            .marketplace_launch
            .view
            .pickers
            .get(&key)
            .cloned()
            .expect("the planner field has a picker")
    });
    picker.update(cx, |_, cx| cx.emit(ModelPickerEvent::Changed(choice)));
    cx.run_until_parked();
}

#[gpui::test]
fn the_section_shows_for_a_kind_that_declares_launch_fields_and_not_for_one_that_does_not(
    cx: &mut TestAppContext,
) {
    let mut claude = agent_kind("claude", "Claude", PackageState::Enabled);
    claude.model = None;
    let (mut rig, cx, _) = open_kind(cx, vec![antigravity(), claude], "antigravity");
    answer_read(&mut rig, cx, settings("antigravity", true, &[]));
    assert!(cx.debug_bounds("marketplace-launch-settings").is_some());

    let claude_id = rig
        .shell
        .read_with(cx, |shell, _| {
            shell
                .model()
                .marketplace()
                .items
                .iter()
                .find(|item| item.agent_kind.as_deref() == Some("claude"))
                .map(|item| item.id)
        })
        .expect("claude is listed");
    rig.shell.update(cx, |shell, cx| {
        shell.open_marketplace(MarketplacePage::Item(claude_id), cx)
    });
    answer_read(&mut rig, cx, settings("claude", false, &[]));
    assert!(cx.debug_bounds("marketplace-launch-settings").is_none());
}

#[gpui::test]
fn a_pick_saves_the_model_and_level_under_its_field(cx: &mut TestAppContext) {
    let (mut rig, cx, _) = open_kind(cx, vec![antigravity()], "antigravity");
    answer_read(&mut rig, cx, settings("antigravity", true, &[]));
    pick_planner(
        &rig,
        cx,
        Choice {
            model: "gemini-flash".into(),
            effort: Some(0),
            fast: false,
        },
    );
    let (params, reply) = next_set(&mut rig);
    assert_eq!(params.kind, "antigravity");
    assert_eq!(
        params.options.get("planner").map(String::as_str),
        Some("gemini-flash-low")
    );
    assert!(params.remove_options.is_empty());
    let _ = reply.send(Ok(settings(
        "antigravity",
        true,
        &[("planner", "gemini-flash-low")],
    )));
    cx.run_until_parked();
    let saved = rig.shell.read_with(cx, |shell, _| {
        shell
            .marketplace_launch
            .view
            .settings
            .get("antigravity")
            .and_then(|settings| settings.options.get("planner").cloned())
    });
    assert_eq!(saved.as_deref(), Some("gemini-flash-low"));
}

#[gpui::test]
fn clear_removes_the_field_and_keeps_the_others(cx: &mut TestAppContext) {
    let (mut rig, cx, _) = open_kind(cx, vec![antigravity()], "antigravity");
    answer_read(
        &mut rig,
        cx,
        settings("antigravity", true, &[("planner", "gemini-flash-low")]),
    );
    click(cx, "marketplace-launch-clear-planner");
    let (params, reply) = next_set(&mut rig);
    assert_eq!(params.remove_options, ["planner"]);
    assert!(params.options.is_empty());
    let _ = reply.send(Ok(settings("antigravity", true, &[])));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("marketplace-launch-clear-planner")
            .is_none()
    );
}

#[gpui::test]
fn a_refused_save_shows_the_services_error_under_its_field(cx: &mut TestAppContext) {
    let (mut rig, cx, _) = open_kind(cx, vec![antigravity()], "antigravity");
    answer_read(&mut rig, cx, settings("antigravity", true, &[]));
    pick_planner(
        &rig,
        cx,
        Choice {
            model: "gemini-flash".into(),
            effort: None,
            fast: false,
        },
    );
    let (_, reply) = next_set(&mut rig);
    let _ = reply.send(Err(Refusal::Failed {
        code: "config.invalid_value".to_owned(),
        message: "agent kind antigravity does not list gemini-flash-x".to_owned(),
    }));
    cx.run_until_parked();
    let shown = rig
        .shell
        .read_with(cx, |shell, _| shell.marketplace_launch.view.refused.clone());
    let (kind, field, text) = shown.expect("the refusal is kept");
    assert_eq!((kind.as_str(), field.as_str()), ("antigravity", "planner"));
    assert!(text.contains("does not list gemini-flash-x"), "{text}");
}

/// Antigravity as the service lists it: no declared models, and the listing read on demand.
fn listed_antigravity() -> massorca_protocol::methods::agents::AgentKind {
    let mut kind = agent_kind("antigravity", "Antigravity", PackageState::Enabled);
    kind.effort = Some(KindEffort {
        levels: vec![
            KindEffortLevel {
                id: "low".into(),
                label: "Low".into(),
            },
            KindEffortLevel {
                id: "high".into(),
                label: "High".into(),
            },
        ],
        default: Some("high".into()),
    });
    kind.model = Some(KindModel {
        listing: Some(ModelListing::OnDemand),
        choices: Vec::new(),
    });
    kind
}

/// What `agent.models` lists for Antigravity: the Orchestrator with its three planner variants, then the plain models.
fn listing() -> AgentModels {
    let plain = |id: &str, label: &str, efforts: &[&str]| AgentModel {
        id: id.into(),
        label: label.into(),
        default: false,
        efforts: Some(efforts.iter().map(|level| (*level).into()).collect()),
        source: ModelSource::Discovered,
        variants: Vec::new(),
        default_effort: None,
    };
    let variant = |id: &str, label: &str, planner: &str| ModelVariant {
        id: id.into(),
        label: label.into(),
        planner: Some(planner.into()),
    };
    let orchestrator = AgentModel {
        id: "gemini-pro-orchestrator".into(),
        label: "Orchestrator".into(),
        default: false,
        efforts: Some(Vec::new()),
        source: ModelSource::Discovered,
        variants: vec![
            variant(
                "gemini-pro-orchestrator-neon",
                "Gemini 4 Neon",
                "gemini-4-neon",
            ),
            variant(
                "gemini-pro-orchestrator",
                "Gemini 4 Carbon",
                "gemini-4-carbon",
            ),
            variant(
                "gemini-pro-orchestrator-argon",
                "Claude Opus 5.5",
                "claude-opus-5-5",
            ),
        ],
        default_effort: None,
    };
    AgentModels {
        models: vec![
            orchestrator,
            plain("gemini-4-neon", "Gemini 4 Neon", &["low", "high"]),
            plain("gemini-4-carbon", "Gemini 4 Carbon", &["low", "high"]),
            plain("gemini-4-hydrogen", "Gemini 4 Hydrogen", &["low", "high"]),
            plain("claude-opus-5-5", "Claude Opus 5.5", &[]),
            plain("claude-sonnet-5-5", "Claude Sonnet 5.5", &[]),
        ],
        fetched_at_ms: Some(1),
        error: None,
        featured: Some(4),
    }
}

/// The picker of one of Antigravity's fields.
fn field_picker(rig: &Rig, cx: &mut VisualTestContext, field: &str) -> Entity<ModelPicker> {
    let key = ("antigravity".to_owned(), field.to_owned());
    rig.shell.read_with(cx, |shell, _| {
        shell
            .marketplace_launch
            .view
            .pickers
            .get(&key)
            .cloned()
            .expect("the field has a picker")
    })
}

/// The model ids a field's picker offers, in the order its agent lists them.
fn offered(rig: &Rig, cx: &mut VisualTestContext, field: &str) -> Vec<String> {
    field_picker(rig, cx, field).read_with(cx, |picker, _| {
        picker
            .state()
            .agents()
            .iter()
            .flat_map(|agent| agent.models.iter().map(|model| model.id.to_string()))
            .collect()
    })
}

/// Hands the service's listing of Antigravity's models to the store, as the service answers a read.
fn answer_listing(rig: &Rig, cx: &mut VisualTestContext) {
    rig.updates
        .send(StoreUpdate::AgentModelsRead {
            kind: "antigravity".into(),
            listing: listing(),
        })
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
}

/// Emits a pick from a field's picker, as the person's choice in the popover does.
fn pick(rig: &Rig, cx: &mut VisualTestContext, field: &str, choice: Choice) {
    field_picker(rig, cx, field).update(cx, |_, cx| cx.emit(ModelPickerEvent::Changed(choice)));
    cx.run_until_parked();
}

/// The kind a picker asked the service to list the models of.
fn next_listing(rig: &mut Rig) -> String {
    while let Some(command) = rig.script.next() {
        if let Command::AgentModels(ModelListingCommand::Refresh { kind, .. }) = command {
            return kind;
        }
    }
    panic!("the picker asks the service for the kind's models");
}

#[gpui::test]
fn opening_a_launch_picker_asks_for_its_kinds_models_and_opens_on_them(cx: &mut TestAppContext) {
    let (mut rig, cx, _) = open_kind(cx, vec![listed_antigravity()], "antigravity");
    answer_read(&mut rig, cx, settings("antigravity", true, &[]));
    let picker = field_picker(&rig, cx, "planner");
    picker.update_in(cx, |picker, window, cx| picker.open(window, cx));
    cx.run_until_parked();
    assert_eq!(next_listing(&mut rig), "antigravity");
    answer_listing(&rig, cx);
    let view = picker.read_with(cx, |picker, _| picker.state().view());
    assert_eq!(
        view,
        PickerView::Agent(0),
        "it opens on its kind, not on an empty favourites list"
    );
    let rows = picker.read_with(cx, |picker, _| picker.state().rows().len());
    assert_eq!(rows, 3, "Neon, Carbon and Opus 5.5 are the planner rows");
}

#[gpui::test]
fn each_field_offers_its_own_models(cx: &mut TestAppContext) {
    let (mut rig, cx, _) = open_kind(cx, vec![listed_antigravity()], "antigravity");
    answer_read(&mut rig, cx, settings("antigravity", true, &[]));
    answer_listing(&rig, cx);
    assert_eq!(
        offered(&rig, cx, "planner"),
        ["gemini-4-neon", "gemini-4-carbon", "claude-opus-5-5"]
    );
    assert_eq!(
        offered(&rig, cx, "executor"),
        [
            "gemini-4-neon",
            "gemini-4-carbon",
            "gemini-4-hydrogen",
            "claude-opus-5-5",
            "claude-sonnet-5-5",
        ]
    );
}

#[gpui::test]
fn a_pick_in_each_field_saves_its_model_and_level_under_that_field(cx: &mut TestAppContext) {
    let (mut rig, cx, _) = open_kind(cx, vec![listed_antigravity()], "antigravity");
    answer_read(&mut rig, cx, settings("antigravity", true, &[]));
    answer_listing(&rig, cx);
    pick(
        &rig,
        cx,
        "planner",
        Choice {
            model: "gemini-4-neon".into(),
            effort: Some(1),
            fast: false,
        },
    );
    let (params, reply) = next_set(&mut rig);
    assert_eq!(
        params.options.get("planner").map(String::as_str),
        Some("gemini-4-neon-high")
    );
    let _ = reply.send(Ok(settings(
        "antigravity",
        true,
        &[("planner", "gemini-4-neon-high")],
    )));
    cx.run_until_parked();
    pick(
        &rig,
        cx,
        "executor",
        Choice {
            model: "gemini-4-hydrogen".into(),
            effort: Some(0),
            fast: false,
        },
    );
    let (params, _) = next_set(&mut rig);
    assert_eq!(
        params.options.get("executor").map(String::as_str),
        Some("gemini-4-hydrogen-low")
    );
}

#[gpui::test]
fn a_kind_without_fast_mode_draws_no_speed_switch_in_its_pickers(cx: &mut TestAppContext) {
    let (mut rig, cx, _) = open_kind(cx, vec![listed_antigravity()], "antigravity");
    answer_read(&mut rig, cx, settings("antigravity", true, &[]));
    let picker = field_picker(&rig, cx, "planner");
    picker.update_in(cx, |picker, window, cx| picker.open(window, cx));
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("model-picker-dialog").is_some());
    assert!(
        cx.debug_bounds("model-picker-footer").is_none(),
        "Antigravity takes no fast mode, so there is no Standard or Fast switch"
    );
}

#[gpui::test]
fn an_open_popover_stays_inside_the_item_page_content(cx: &mut TestAppContext) {
    let (mut rig, cx, _) = open_kind(cx, vec![listed_antigravity()], "antigravity");
    answer_read(&mut rig, cx, settings("antigravity", true, &[]));
    let picker = field_picker(&rig, cx, "planner");
    picker.update_in(cx, |picker, window, cx| picker.open(window, cx));
    cx.run_until_parked();
    draw(cx);
    let area = rig
        .shell
        .read_with(cx, |shell, _| shell.marketplace_launch.view.area.get())
        .expect("the section's body is tracked");
    let dialog = cx
        .debug_bounds("model-picker-dialog")
        .expect("the popover is open");
    assert!(
        dialog.left() >= area.left() && dialog.right() <= area.right(),
        "the popover {dialog:?} stays inside the content {area:?}"
    );
}
