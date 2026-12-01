//! The launch settings section of an agent kind's item page: shown for a kind that declares fields, a pick and Clear send
//! the service's set, and a refused change is shown under its field. A scripted service answers each call.

use crate::model::marketplace::MarketplaceItemId;
use crate::model::navigation::MarketplacePage;
use crate::service::fixtures::agent_kind;
use crate::service::{Command, Refusal, StoreUpdate};
use crate::shell::service_tests::{Rig, click, draw, rig};
use gpui::{TestAppContext, VisualTestContext};
use massorca_protocol::methods::agents::{
    KindEffort, KindEffortLevel, KindLaunchField, KindModel, KindModelChoice, KindSettings,
    PackageState,
};
use massorca_ui::components::model_picker::{Choice, ModelPickerEvent};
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
