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
    PrototypeAnnotateResult, PrototypeAnnotationAction, PrototypeDirectionSummary,
    PrototypeDirectionVersion, PrototypeList, PrototypePin, PrototypeSet, PrototypeSetSummary,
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

#[gpui::test]
fn prototypes_viewer_switches_viewports_navigates_directions_and_respects_overlay_rule(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx);
    cx.simulate_resize(gpui::size(gpui::px(1440.), gpui::px(900.)));
    let list = sample_list();
    rig.updates
        .send(StoreUpdate::PrototypesResync(list.clone()))
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);

    click(cx, "sidebar-nav-prototypes");
    cx.run_until_parked();

    let Some(BridgeCommand::Prototypes(PrototypeCommand::List { reply, .. })) = rig.script.next()
    else {
        panic!("expected prototype.list");
    };
    let _ = reply.send(Ok(list.clone()));
    cx.run_until_parked();

    let Some(BridgeCommand::Prototypes(PrototypeCommand::Get { reply, .. })) = rig.script.next()
    else {
        panic!("expected prototype.get");
    };
    let mut html = BTreeMap::new();
    html.insert(
        "A".to_owned(),
        "<html><head><title>Single</title></head><body><button class=\"go\">Go A</button></body></html>"
            .to_owned(),
    );
    html.insert(
        "B".to_owned(),
        "<html><head><title>Stepper</title></head><body><button class=\"pay\">Pay B</button></body></html>"
            .to_owned(),
    );
    let _ = reply.send(Ok(PrototypeSet {
        set: list.sets[0].clone(),
        captured_files: Vec::new(),
        pins: Vec::new(),
        has_merge_plan: false,
        direction_html: html,
    }));
    cx.run_until_parked();
    draw(cx);

    // Desktop viewport fills stage (> 390px) and tracks WebView bounds + visibility.
    assert!(cx.debug_bounds("prototype-webview-host").is_some());
    assert!(cx.debug_bounds("prototype-placeholder").is_none());
    let desktop_width = f32::from(
        cx.debug_bounds("prototypes-viewport-frame")
            .expect("viewport frame drawn")
            .size
            .width,
    );
    assert!(desktop_width > crate::model::prototypes::PHONE_VIEWPORT_WIDTH);

    let scale = cx.update(|window, _| window.scale_factor());
    rig.shell.read_with(cx, |shell, _| {
        let sync = shell.prototypes.host_sync.borrow();
        assert!(sync.visible);
        let logical = sync.last_logical_bounds.expect("logical bounds");
        assert_eq!(
            sync.last_physical_bounds,
            Some(crate::model::work_panel::scale_rect_to_physical(
                logical, scale
            ))
        );
    });

    // Switch to Phone viewport -> container narrows to 390px.
    click(cx, "prototypes-viewport-phone");
    cx.run_until_parked();
    draw(cx);
    let phone_width = f32::from(
        cx.debug_bounds("prototypes-viewport-frame")
            .expect("phone viewport frame")
            .size
            .width,
    );
    assert!(
        (phone_width - crate::model::prototypes::PHONE_VIEWPORT_WIDTH).abs() <= 1.0,
        "expected phone width ~390, got {phone_width}"
    );

    // Navigate between directions B -> A and back.
    let docs_before = rig.shell.read_with(cx, |shell, _| {
        shell.prototypes.host_sync.borrow().loaded_documents
    });
    click(cx, "prototypes-prev-direction");
    cx.run_until_parked();
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.prototypes.model.selected_direction.as_deref(),
            Some("A")
        );
        assert!(shell.prototypes.host_sync.borrow().loaded_documents > docs_before);
    });

    // View all toggle hides and restores the overview grid.
    assert!(cx.debug_bounds("prototypes-directions-grid").is_some());
    click(cx, "prototypes-view-all-toggle");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("prototypes-directions-grid").is_none());
    click(cx, "prototypes-view-all-toggle");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("prototypes-directions-grid").is_some());

    // ADR 0026/0258: Command Palette hides WebView behind sunken placeholder and returns focus.
    cx.update(|window, cx| {
        rig.shell
            .update(cx, |shell, cx| shell.toggle_palette(window, cx));
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("prototype-placeholder").is_some());
    assert!(cx.debug_bounds("prototype-webview-host").is_none());
    rig.shell.read_with(cx, |shell, _| {
        let sync = shell.prototypes.host_sync.borrow();
        assert!(!sync.visible);
        assert!(sync.focus_returned_count >= 1);
    });

    cx.update(|window, cx| {
        rig.shell
            .update(cx, |shell, cx| shell.toggle_palette(window, cx));
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("prototype-placeholder").is_none());
    assert!(cx.debug_bounds("prototype-webview-host").is_some());

    // Clicking outside the preview rectangle hands focus back to GPUI.
    let before_focus = rig.shell.read_with(cx, |shell, _| {
        shell.prototypes.host_sync.borrow().focus_returned_count
    });
    let outside = cx
        .debug_bounds("prototypes-list-pane")
        .expect("list pane")
        .origin
        + gpui::point(gpui::px(16.0), gpui::px(16.0));
    cx.simulate_click(outside, Modifiers::default());
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.prototypes.host_sync.borrow().focus_returned_count > before_focus);
    });
}

#[gpui::test]
fn prototypes_annotate_mode_picks_element_brings_back_panel_and_round_trips_pins(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx);
    let list = sample_list();
    rig.updates
        .send(StoreUpdate::PrototypesResync(list.clone()))
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);

    click(cx, "sidebar-nav-prototypes");
    cx.run_until_parked();
    let Some(BridgeCommand::Prototypes(PrototypeCommand::List { reply, .. })) = rig.script.next()
    else {
        panic!("expected prototype.list");
    };
    let _ = reply.send(Ok(list.clone()));
    cx.run_until_parked();

    let Some(BridgeCommand::Prototypes(PrototypeCommand::Get { reply, .. })) = rig.script.next()
    else {
        panic!("expected prototype.get");
    };
    let _ = reply.send(Ok(PrototypeSet {
        set: list.sets[0].clone(),
        captured_files: Vec::new(),
        pins: Vec::new(),
        has_merge_plan: false,
        direction_html: BTreeMap::from([(
            "B".to_owned(),
            "<html><body><button class=\"pay\">Pay Now</button></body></html>".to_owned(),
        )]),
    }));
    cx.run_until_parked();
    draw(cx);

    // Collapse the inspector panel, switch to Annotate, and pick an element in the preview.
    click(cx, "prototypes-panel-toggle");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("prototypes-inspector-panel").is_none());

    click(cx, "prototypes-mode-annotate");
    cx.run_until_parked();
    draw(cx);
    click(cx, "prototype-webview-host");
    cx.run_until_parked();
    draw(cx);

    // Picking an element brings back the side panel and opens the pin editor.
    assert!(cx.debug_bounds("prototypes-inspector-panel").is_some());
    assert!(cx.debug_bounds("prototypes-pin-editor").is_some());

    // Enter note and property edit, then save via prototype.annotate.
    let (note_field, edit_key, edit_val) = rig.shell.read_with(cx, |shell, _| {
        (
            shell.prototypes.pin_note.clone(),
            shell.prototypes.pin_edit_key.clone(),
            shell.prototypes.pin_edit_value.clone(),
        )
    });
    cx.update(|window, cx| {
        note_field.update(cx, |field, cx| {
            field.set_text("Make CTA primary", window, cx)
        });
        edit_key.update(cx, |field, cx| field.set_text("fill", window, cx));
        edit_val.update(cx, |field, cx| field.set_text("#1d4ed8", window, cx));
    });
    cx.run_until_parked();
    draw(cx);

    click(cx, "prototypes-pin-edit-add");
    cx.run_until_parked();
    draw(cx);
    click(cx, "prototypes-pin-save");
    cx.run_until_parked();

    let Some(BridgeCommand::Prototypes(PrototypeCommand::Annotate { params, reply })) =
        rig.script.next()
    else {
        panic!("expected prototype.annotate upsert");
    };
    assert_eq!(params.action, PrototypeAnnotationAction::Upsert);
    assert_eq!(params.direction.as_deref(), Some("B"));
    assert_eq!(params.selector.as_deref(), Some("button.pay"));
    assert_eq!(params.note.as_deref(), Some("Make CTA primary"));
    assert_eq!(
        params.edits.get("fill").map(String::as_str),
        Some("#1d4ed8")
    );
    assert!(params.x.is_some() && params.y.is_some());

    let saved_pin = PrototypePin {
        id: "pin-1".into(),
        direction: "B".into(),
        version: Some(1),
        selector: "button.pay".into(),
        element_kind: Some("button".into()),
        label: Some("Pay Now".into()),
        note: Some("Make CTA primary".into()),
        edits: BTreeMap::from([("fill".into(), "#1d4ed8".into())]),
        viewport: Some("desktop".into()),
        x: params.x,
        y: params.y,
        ..Default::default()
    };
    let _ = reply.send(Ok(PrototypeAnnotateResult {
        id: params.id.clone(),
        workspace_id: "w1".into(),
        action: PrototypeAnnotationAction::Upsert,
        pin: Some(saved_pin.clone()),
        pins: vec![saved_pin],
    }));
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("prototype-pin-marker-pin-1").is_some());
    assert!(cx.debug_bounds("prototypes-pin-row-pin-1").is_some());

    // Delete the persisted pin via prototype.annotate.
    click(cx, "prototypes-pin-delete");
    cx.run_until_parked();
    let Some(BridgeCommand::Prototypes(PrototypeCommand::Annotate { params, reply })) =
        rig.script.next()
    else {
        panic!("expected prototype.annotate delete");
    };
    assert_eq!(params.action, PrototypeAnnotationAction::Delete);
    assert_eq!(params.pin_id.as_deref(), Some("pin-1"));
    let _ = reply.send(Ok(PrototypeAnnotateResult {
        id: params.id.clone(),
        workspace_id: "w1".into(),
        action: PrototypeAnnotationAction::Delete,
        pin: None,
        pins: Vec::new(),
    }));
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("prototype-pin-marker-pin-1").is_none());
    assert!(cx.debug_bounds("prototypes-pin-row-pin-1").is_none());
}
