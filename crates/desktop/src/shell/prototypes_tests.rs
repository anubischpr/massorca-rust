//! GPUI element and scripted-bridge tests for the Prototypes page and sidebar count (WS-41, PROTO-04).

use std::collections::BTreeMap;

use super::*;
use crate::model::canvas::Canvas;
use crate::model::marketplace::UnavailableMarketplace;
use crate::model::navigation::Page;
use crate::model::sidebar::{SidebarContent, sidebar_content};
use crate::model::teams::UnavailableTeams;
use crate::service::fixtures::{project, workspace};
use crate::service::{
    Command as BridgeCommand, ConnectionState, PrototypeCommand, Script, StoreUpdate,
};
use gpui::{AppContext, Modifiers, TestAppContext, VisualTestContext};
use massorca_protocol::methods::prototypes::{
    PrototypeDirectionSummary, PrototypeDirectionVersion, PrototypeList, PrototypePin,
    PrototypeSet, PrototypeSetSummary,
};
use massorca_ui::{Appearance, Theme};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

struct Rig {
    shell: Entity<Shell>,
    updates: UnboundedSender<StoreUpdate>,
    script: Script,
}

fn setup(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::set(Appearance::Dark, cx);
        bind_keys(cx);
    });
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    draw(cx);
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element with selector {selector}"));
    cx.simulate_click(bounds.center(), Modifiers::default());
}

fn rig(cx: &mut TestAppContext) -> (Rig, &mut VisualTestContext) {
    setup(cx);
    let (updates, rx) = unbounded_channel();
    let (handle, script) = ServiceHandle::scripted();
    let (shell, cx) = cx.add_window_view(|window, cx| {
        let store = cx.new(|cx| ServiceStore::following(rx, cx));
        Shell::with_store(
            store,
            Some(handle),
            None,
            UnavailableTeams.teams(),
            Box::new(UnavailableMarketplace),
            window,
            cx,
        )
    });
    updates
        .send(StoreUpdate::Connection(ConnectionState::Connected {
            server: "massorca".into(),
            version: "0.1.0".into(),
        }))
        .expect("store listens");
    let p1 = project("p1", "Alpha");
    let p2 = project("p2", "Beta");
    let w1 = workspace("w1", "p1", "main", 1);
    let w2 = workspace("w2", "p2", "feat", 2);
    updates
        .send(StoreUpdate::Resync {
            projects: vec![p1, p2],
            workspaces: vec![w1, w2],
        })
        .expect("store listens");
    updates
        .send(StoreUpdate::PrototypesOffered(true))
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);
    (
        Rig {
            shell,
            updates,
            script,
        },
        cx,
    )
}

fn direction(letter: &str, name: &str, is_main: bool, starred: bool) -> PrototypeDirectionSummary {
    PrototypeDirectionSummary {
        letter: letter.to_owned(),
        name: Some(name.to_owned()),
        tradeoff: Some(format!("Tradeoff {letter}")),
        file: format!("{letter}.html"),
        latest_version: 1,
        versions: vec![PrototypeDirectionVersion {
            version: 1,
            file: format!("{letter}.html"),
            size_bytes: 256,
        }],
        starred,
        is_main,
    }
}

fn sample_list() -> PrototypeList {
    PrototypeList {
        sets: vec![
            PrototypeSetSummary {
                id: "20261208-010000-aaaaaa".into(),
                workspace_id: "w1".into(),
                workspace_name: Some("main".into()),
                project_id: Some("p1".into()),
                project_name: Some("Alpha".into()),
                title: "Billing Flow".into(),
                prompt: Some("Explore billing checkout variants".into()),
                agent: Some("claude".into()),
                main_direction: Some("B".into()),
                direction_count: 2,
                directions: vec![
                    direction("A", "Single Page", false, true),
                    direction("B", "Stepper", true, false),
                ],
                pin_count: 1,
                file_count: 3,
                archived: false,
                design_system_version: Some(3),
                folder: "prototypes/20261208-010000-aaaaaa".into(),
                created_at_ms: 1_000,
                updated_at_ms: 2_000,
                ..Default::default()
            },
            PrototypeSetSummary {
                id: "20261208-020000-bbbbbb".into(),
                workspace_id: "w2".into(),
                workspace_name: Some("feat".into()),
                project_id: Some("p2".into()),
                project_name: Some("Beta".into()),
                title: "Onboarding Solo".into(),
                prompt: Some("Single onboarding view".into()),
                agent: Some("codex".into()),
                main_direction: Some("A".into()),
                direction_count: 1,
                directions: vec![direction("A", "Hero", true, false)],
                pin_count: 0,
                file_count: 2,
                archived: false,
                design_system_version: None,
                folder: "prototypes/20261208-020000-bbbbbb".into(),
                created_at_ms: 1_500,
                updated_at_ms: 1_500,
                ..Default::default()
            },
            PrototypeSetSummary {
                id: "20261207-010000-cccccc".into(),
                workspace_id: "w1".into(),
                workspace_name: Some("main".into()),
                project_id: Some("p1".into()),
                project_name: Some("Alpha".into()),
                title: "Archived Concept".into(),
                agent: Some("claude".into()),
                direction_count: 1,
                directions: vec![direction("A", "Old", true, false)],
                archived: true,
                folder: "prototypes/20261207-010000-cccccc".into(),
                created_at_ms: 500,
                updated_at_ms: 500,
                ..Default::default()
            },
        ],
        active_count: 2,
        truncated: false,
    }
}

#[gpui::test]
fn prototypes_sidebar_count_opens_page_groups_by_project_filters_and_renders_directions(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx);

    let list = sample_list();
    rig.updates
        .send(StoreUpdate::PrototypesResync(list.clone()))
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);

    // WS-41: Sidebar snapshot carries the real active_count (2, excluding archived).
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(shell.model.snapshot().prototypes, 2);
        let SidebarContent::Workspaces { nav, .. } = sidebar_content(
            shell.model.snapshot(),
            crate::model::navigation::Mode::Workspaces,
        ) else {
            panic!("workspaces sidebar expected");
        };
        assert_eq!(nav[0].count, Some(2));
        assert_eq!(nav[0].page, Some(Page::Prototypes));
    });

    // Click Prototypes entry in Sidebar -> opens Page::Prototypes and requests prototype.list.
    click(cx, "sidebar-nav-prototypes");
    draw(cx);
    cx.run_until_parked();

    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(shell.model.canvas(), Canvas::Page(Page::Prototypes));
    });

    let Some(BridgeCommand::Prototypes(PrototypeCommand::List { params, reply })) =
        rig.script.next()
    else {
        panic!("expected prototype.list when opening Page::Prototypes");
    };
    assert!(params.include_archived);
    let _ = reply.send(Ok(list.clone()));
    cx.run_until_parked();

    // Selecting the first active set triggers prototype.get with include_html = true.
    let Some(BridgeCommand::Prototypes(PrototypeCommand::Get { params, reply })) =
        rig.script.next()
    else {
        panic!("expected prototype.get for first active set");
    };
    assert_eq!(params.id, "20261208-010000-aaaaaa");
    assert!(params.include_html);
    let mut html = BTreeMap::new();
    html.insert(
        "A".to_owned(),
        "<html><head><title>Single</title></head><body><h1>One Page</h1></body></html>".to_owned(),
    );
    html.insert(
        "B".to_owned(),
        "<html><head><title>Stepper</title></head><body><h1>Step 1</h1></body></html>".to_owned(),
    );
    let _ = reply.send(Ok(PrototypeSet {
        set: list.sets[0].clone(),
        captured_files: Vec::new(),
        pins: vec![PrototypePin {
            id: "pin-1".into(),
            direction: "B".into(),
            selector: "button.pay".into(),
            label: Some("Pay button".into()),
            note: Some("Make primary".into()),
            ..Default::default()
        }],
        has_merge_plan: false,
        direction_html: html,
    }));
    cx.run_until_parked();
    draw(cx);

    // Multi-direction set renders project groups, archived group, sibling strip, grid cards, and pins.
    assert!(cx.debug_bounds("prototypes-page").is_some());
    assert!(cx.debug_bounds("prototypes-project-group-p1").is_some());
    assert!(cx.debug_bounds("prototypes-project-group-p2").is_some());
    assert!(cx.debug_bounds("prototypes-archived-group").is_some());
    assert!(cx.debug_bounds("prototypes-sibling-strip").is_some());
    assert!(cx.debug_bounds("prototypes-directions-grid").is_some());
    assert!(cx.debug_bounds("prototypes-direction-card-A").is_some());
    assert!(cx.debug_bounds("prototypes-direction-card-B").is_some());
    assert!(cx.debug_bounds("prototypes-pins-section").is_some());

    // Filter by Codex -> only p2 (Onboarding Solo, single direction) remains visible, and single-direction
    // set renders without grid or sibling strip.
    click(cx, "prototypes-agent-codex");
    cx.run_until_parked();

    let Some(BridgeCommand::Prototypes(PrototypeCommand::Get { params, reply })) =
        rig.script.next()
    else {
        panic!("expected prototype.get for codex set");
    };
    assert_eq!(params.id, "20261208-020000-bbbbbb");
    let _ = reply.send(Ok(PrototypeSet {
        set: list.sets[1].clone(),
        captured_files: Vec::new(),
        pins: Vec::new(),
        has_merge_plan: false,
        direction_html: BTreeMap::from([(
            "A".to_owned(),
            "<html><body>Solo Hero</body></html>".to_owned(),
        )]),
    }));
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("prototypes-project-group-p1").is_none());
    assert!(cx.debug_bounds("prototypes-project-group-p2").is_some());
    assert!(cx.debug_bounds("prototypes-single-direction").is_some());
    assert!(cx.debug_bounds("prototypes-directions-grid").is_none());
    assert!(cx.debug_bounds("prototypes-sibling-strip").is_none());

    // Renders cleanly in both Dark and Light themes.
    for appearance in [Appearance::Dark, Appearance::Light] {
        cx.update(|_, cx| Theme::set(appearance, cx));
        draw(cx);
    }
}
