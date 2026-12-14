//! Element tests for the project-level History Import modal and its Start Page / Command Palette
//! entry points.

use super::*;
use crate::model::canvas::Canvas;
use crate::model::history_import::{
    AgentFilter, PreviewState, ScopeFilter, antigravity_reference_note,
};
use crate::model::marketplace::UnavailableMarketplace;
use crate::model::palette::PaletteMode;
use crate::model::teams::{TeamsSource, UnavailableTeams};
use crate::service::fixtures::{agent, project, workspace};
use crate::service::{
    Command as BridgeCommand, ConnectionState, HistoryCommand, Script, StoreUpdate,
};
use gpui::{
    AppContext, Modifiers, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px,
};
use massorca_protocol::methods::chat::RunType;
use massorca_protocol::methods::history::{
    Conversation, HistoryImportResult, HistoryList, HistoryShow, Message, Role,
};
use massorca_protocol::methods::projects::{ProjectFolder, ProjectFolderList};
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

fn rig(cx: &mut TestAppContext, offer_history: bool) -> (Rig, &mut VisualTestContext) {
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
    let mut pl = project("p1", "perulaunch");
    pl.path = r"D:\projects\perulaunch".to_owned();
    pl.workspaces_root = r"D:\projects\perulaunch\.worktrees".to_owned();
    let mut ws_active = workspace("w1", "p1", "massorca-grill-me-analiza", 1);
    ws_active.path = r"D:\projects\perulaunch\.worktrees\massorca-grill-me-analiza".to_owned();
    let mut ws_swarm = workspace("w2", "p1", "massorca-swarm-explora", 2);
    ws_swarm.path = r"D:\projects\perulaunch\.worktrees\massorca-swarm-explora".to_owned();

    updates
        .send(StoreUpdate::Resync {
            projects: vec![pl],
            workspaces: vec![ws_active, ws_swarm],
        })
        .expect("store listens");
    updates
        .send(StoreUpdate::HistoryOffered(offer_history))
        .expect("store listens");
    updates
        .send(StoreUpdate::HistoryImportOffered(offer_history))
        .expect("store listens");
    cx.run_until_parked();
    shell.update(cx, |shell, _| shell.model.open_workspace("w1"));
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

fn sample_conv(id: &str, kind: &str, title: &str, folder: &str) -> Conversation {
    Conversation {
        id: id.to_owned(),
        kind: kind.to_owned(),
        home: "default".to_owned(),
        title: Some(title.to_owned()),
        project: Some(folder.to_owned()),
        started_at_ms: Some(1_000),
        updated_at_ms: Some(2_000),
        message_count: 2,
    }
}

/// Drains `ProjectFoldersList` commands with an empty list (or supplied folders) until a
/// `HistoryCommand` is found.
fn next_history_command(script: &mut Script, extra_folders: &[ProjectFolder]) -> HistoryCommand {
    loop {
        match script.next().expect("expected service command") {
            BridgeCommand::History(cmd) => return cmd,
            BridgeCommand::ProjectFoldersList { project, reply } => {
                let _ = reply.send(Ok(ProjectFolderList {
                    project,
                    folders: extra_folders.to_vec(),
                }));
            }
            _ => panic!("unexpected non-history service command"),
        }
    }
}

#[gpui::test]
fn start_page_import_button_stays_closed_when_capability_is_missing(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, false);
    assert!(cx.debug_bounds("start-import-history").is_some());
    click(cx, "start-import-history");
    cx.run_until_parked();
    assert!(rig.script.next().is_none());
    rig.shell
        .read_with(cx, |shell, _| assert!(shell.history_import.is_none()));
}

#[gpui::test]
fn history_import_dialog_scopes_to_project_previews_antigravity_and_imports_idempotently(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx, true);

    click(cx, "start-import-history");
    cx.run_until_parked();

    let HistoryCommand::List { reply, .. } = next_history_command(&mut rig.script, &[]) else {
        panic!("expected history.list call");
    };
    let other_project = sample_conv(
        "claude/default/duwest",
        "claude",
        "Duwest unrelated",
        r"D:\projects\duwest",
    );
    let claude = sample_conv(
        "claude/default/c1",
        "claude",
        "Build auth",
        r"D:\projects\perulaunch\.worktrees\massorca-swarm-explora",
    );
    let agy = sample_conv(
        "antigravity/default/agy-42",
        "antigravity",
        "Deploy PeruLaunch Admin",
        r"D:\projects\perulaunch",
    );
    reply
        .send(Ok(HistoryList {
            conversations: vec![other_project, claude.clone(), agy.clone()],
            truncated: false,
        }))
        .expect("reply sent");
    cx.run_until_parked();
    draw(cx);

    // Dialog is titled for the project (`perulaunch`), NOT the active workspace slug.
    rig.shell.read_with(cx, |shell, _| {
        let dialog = shell.history_import.as_ref().expect("dialog open");
        assert_eq!(dialog.model.project_name, "perulaunch");
        assert_eq!(dialog.model.scope, ScopeFilter::Project);
        assert_eq!(dialog.model.scope_counts(), (2, 3));
        assert_eq!(dialog.model.filtered_conversations().len(), 2);
    });

    // Selecting Claude automatically triggers history.show for preview.
    let HistoryCommand::Show { params, reply } = next_history_command(&mut rig.script, &[]) else {
        panic!("expected history.show for claude conversation");
    };
    assert_eq!(params.id, "claude/default/c1");
    reply
        .send(Ok(HistoryShow {
            conversation: claude.clone(),
            messages: vec![
                Message {
                    role: Role::User,
                    text: "Implement auth".to_owned(),
                    at_ms: Some(1_000),
                    truncated: false,
                },
                Message {
                    role: Role::Assistant,
                    text: "Done.".to_owned(),
                    at_ms: Some(1_500),
                    truncated: false,
                },
            ],
            total_messages: 2,
            next_offset: None,
            complete: true,
        }))
        .expect("show reply sent");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("history-import-preview-messages").is_some());

    // Clicking the Antigravity row fetches history.show and renders BOTH reference banner and
    // preview messages when the transcript has turns.
    click(cx, "history-import-row-1");
    cx.run_until_parked();
    let HistoryCommand::Show { params, reply } = next_history_command(&mut rig.script, &[]) else {
        panic!("expected history.show for antigravity conversation");
    };
    assert_eq!(params.id, "antigravity/default/agy-42");
    reply
        .send(Ok(HistoryShow {
            conversation: agy.clone(),
            messages: vec![Message {
                role: Role::User,
                text: "Deploy local admin".to_owned(),
                at_ms: Some(1_000),
                truncated: false,
            }],
            total_messages: 1,
            next_offset: None,
            complete: true,
        }))
        .expect("agy show sent");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("history-import-antigravity-ref").is_some());
    assert!(cx.debug_bounds("history-import-preview-messages").is_some());

    // Renders cleanly in Light theme as well.
    cx.update(|_, cx| Theme::set(Appearance::Light, cx));
    draw(cx);
    cx.update(|_, cx| Theme::set(Appearance::Dark, cx));

    // When Antigravity has zero transcript messages, it falls back to the reference card.
    rig.shell.update(cx, |shell, cx| {
        shell.finish_history_show(
            "antigravity/default/agy-42",
            Ok(HistoryShow {
                conversation: agy,
                messages: Vec::new(),
                total_messages: 0,
                next_offset: None,
                complete: true,
            }),
            cx,
        );
    });
    draw(cx);
    assert!(cx.debug_bounds("history-import-antigravity-ref").is_some());
    rig.shell.read_with(cx, |shell, _| {
        let dialog = shell.history_import.as_ref().expect("dialog open");
        let Some(PreviewState::AntigravityReference(conv)) = &dialog.model.preview else {
            panic!("expected AntigravityReference");
        };
        assert_eq!(
            antigravity_reference_note(conv),
            "Antigravity reference (resumes via --conversation agy-42)"
        );
    });

    // Filter back to Claude and submit with an optional custom title.
    rig.shell.update_in(cx, |shell, window, cx| {
        shell.set_history_import_filter(AgentFilter::Claude, cx);
        let title = shell
            .history_import
            .as_ref()
            .expect("dialog open")
            .title
            .clone();
        title.update(cx, |field, cx| field.set_text("Custom Auth", window, cx));
    });
    cx.run_until_parked();
    if let HistoryCommand::Show { reply, .. } = next_history_command(&mut rig.script, &[]) {
        let _ = reply.send(Ok(HistoryShow {
            conversation: claude,
            messages: Vec::new(),
            total_messages: 0,
            next_offset: None,
            complete: true,
        }));
        cx.run_until_parked();
    }

    click(cx, "dialog-action");
    cx.run_until_parked();

    let HistoryCommand::Import { params, reply } = next_history_command(&mut rig.script, &[])
    else {
        panic!("expected history.import call");
    };
    assert_eq!(params.id, "claude/default/c1");
    // Routed to the matching worktree workspace (`w2`) within the project!
    assert_eq!(params.workspace, "w2");
    assert_eq!(params.title.as_deref(), Some("Custom Auth"));

    let mut imported_session = agent("s-imported", "w2", 5_000);
    imported_session.run = RunType::Chat;
    imported_session.title = Some("Custom Auth".to_owned());
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![imported_session.clone()]))
        .expect("store listens");
    reply
        .send(Ok(HistoryImportResult {
            session: imported_session,
            already_imported: true,
            imported_messages: 0,
            complete: true,
        }))
        .expect("import reply sent");
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.history_import.is_none());
        assert!(matches!(
            shell.model().canvas(),
            Canvas::Session(ref title) if title == "Custom Auth"
        ));
    });
}

#[gpui::test]
fn select_all_and_batch_import_imports_multiple_project_conversations_cleanly(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx, true);
    click(cx, "start-import-history");
    cx.run_until_parked();

    let extra_folder = ProjectFolder {
        id: "f1".to_owned(),
        project_id: "p1".to_owned(),
        path: r"E:\extra\perulaunch-docs".to_owned(),
        host_id: None,
        label: Some("Docs".to_owned()),
        added_at_ms: 1,
    };
    let HistoryCommand::List { reply, .. } =
        next_history_command(&mut rig.script, std::slice::from_ref(&extra_folder))
    else {
        panic!("expected history.list call");
    };
    let c1 = sample_conv(
        "claude/default/c1",
        "claude",
        "Swarm session",
        r"D:\projects\perulaunch\.worktrees\massorca-swarm-explora",
    );
    let c2 = sample_conv(
        "antigravity/default/agy-1",
        "antigravity",
        "Docs session",
        r"E:\extra\perulaunch-docs",
    );
    reply
        .send(Ok(HistoryList {
            conversations: vec![c1.clone(), c2.clone()],
            truncated: false,
        }))
        .expect("list sent");
    cx.run_until_parked();
    // Drain ProjectFoldersList + initial Show.
    let HistoryCommand::Show { reply, .. } =
        next_history_command(&mut rig.script, std::slice::from_ref(&extra_folder))
    else {
        panic!("expected history.show call");
    };
    let _ = reply.send(Ok(HistoryShow {
        conversation: c1,
        messages: Vec::new(),
        total_messages: 0,
        next_offset: None,
        complete: true,
    }));
    cx.run_until_parked();
    draw(cx);

    // Click "Select all" to check both project conversations (including the extra project folder!).
    click(cx, "history-import-select-all");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("history-import-selected-count").is_some());
    assert!(cx.debug_bounds("history-import-multi-title-note").is_some());

    click(cx, "dialog-action");
    cx.run_until_parked();

    let HistoryCommand::Import {
        params: first_params,
        reply: first_reply,
    } = next_history_command(&mut rig.script, &[])
    else {
        panic!("expected first import");
    };
    assert_eq!(first_params.id, "claude/default/c1");
    assert_eq!(first_params.workspace, "w2");
    assert_eq!(first_params.title, None);
    let s1 = agent("s1", "w2", 5_000);
    first_reply
        .send(Ok(HistoryImportResult {
            session: s1.clone(),
            already_imported: false,
            imported_messages: 2,
            complete: true,
        }))
        .expect("first reply");
    cx.run_until_parked();

    let HistoryCommand::Import {
        params: second_params,
        reply: second_reply,
    } = next_history_command(&mut rig.script, &[])
    else {
        panic!("expected second import");
    };
    assert_eq!(second_params.id, "antigravity/default/agy-1");
    assert_eq!(second_params.workspace, "w1");
    assert_eq!(second_params.title, None);
    let mut s2 = agent("s2", "w1", 6_000);
    s2.title = Some("Docs session".to_owned());
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![s1, s2.clone()]))
        .expect("resync");
    second_reply
        .send(Ok(HistoryImportResult {
            session: s2,
            already_imported: false,
            imported_messages: 0,
            complete: true,
        }))
        .expect("second reply");
    cx.run_until_parked();
    draw(cx);

    rig.shell
        .read_with(cx, |shell, _| assert!(shell.history_import.is_none()));
}

#[gpui::test]
fn empty_project_scope_offers_show_all_conversations_button(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, true);
    click(cx, "start-import-history");
    cx.run_until_parked();

    let HistoryCommand::List { reply, .. } = next_history_command(&mut rig.script, &[]) else {
        panic!("expected history.list call");
    };
    let other = sample_conv(
        "claude/default/other",
        "claude",
        "Other project chat",
        r"D:\projects\duwest",
    );
    reply
        .send(Ok(HistoryList {
            conversations: vec![other.clone()],
            truncated: false,
        }))
        .expect("list sent");
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("history-import-show-all").is_some());
    click(cx, "history-import-show-all");
    cx.run_until_parked();

    let HistoryCommand::Show { params, reply } = next_history_command(&mut rig.script, &[]) else {
        panic!("expected show after switching to All scope");
    };
    assert_eq!(params.id, "claude/default/other");
    let _ = reply.send(Ok(HistoryShow {
        conversation: other,
        messages: Vec::new(),
        total_messages: 0,
        next_offset: None,
        complete: true,
    }));
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, _| {
        let dialog = shell.history_import.as_ref().expect("dialog open");
        assert_eq!(dialog.model.scope, ScopeFilter::All);
        assert_eq!(dialog.model.filtered_conversations().len(), 1);
    });
}

#[gpui::test]
fn palette_command_opens_history_import_for_active_workspace(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, true);
    rig.shell.update_in(cx, |shell, window, cx| {
        shell.open_palette(PaletteMode::Commands, window, cx);
        shell.model.set_palette_query("import local");
        shell.confirm_palette(window, cx);
    });
    cx.run_until_parked();
    assert!(matches!(
        next_history_command(&mut rig.script, &[]),
        HistoryCommand::List { .. }
    ));
    rig.shell
        .read_with(cx, |shell, _| assert!(shell.history_import.is_some()));
}

#[gpui::test]
fn history_import_nested_scrolls_contain_wheel_events_without_leaking_to_dialog_body(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx, true);
    click(cx, "start-import-history");
    cx.run_until_parked();

    let HistoryCommand::List { reply, .. } = next_history_command(&mut rig.script, &[]) else {
        panic!("expected history.list call");
    };
    let conversations: Vec<Conversation> = (0..15)
        .map(|i| {
            sample_conv(
                &format!("claude/default/c-{i}"),
                "claude",
                &format!("Conversation {i}"),
                r"D:\projects\perulaunch",
            )
        })
        .collect();
    let first = conversations[0].clone();
    reply
        .send(Ok(HistoryList {
            conversations,
            truncated: false,
        }))
        .expect("list sent");
    cx.run_until_parked();

    let HistoryCommand::Show { reply, .. } = next_history_command(&mut rig.script, &[]) else {
        panic!("expected history.show call");
    };
    let messages: Vec<Message> = (0..20)
        .map(|i| Message {
            role: if i % 2 == 0 {
                Role::User
            } else {
                Role::Assistant
            },
            text: format!("Preview message line {i} with enough content to overflow."),
            at_ms: Some(1_000 + i as i64),
            truncated: false,
        })
        .collect();
    reply
        .send(Ok(HistoryShow {
            conversation: first,
            messages,
            total_messages: 20,
            next_offset: None,
            complete: true,
        }))
        .expect("show sent");
    cx.run_until_parked();
    draw(cx);

    let body_bounds = cx
        .debug_bounds("history-import-body")
        .expect("history import body");
    let body_y_0 = body_bounds.origin.y;
    let row0_bounds = cx
        .debug_bounds("history-import-row-0")
        .expect("first conversation row");

    // Scroll inside the conversation list: only the inner list should scroll.
    cx.simulate_event(ScrollEvent {
        position: row0_bounds.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-60.))),
        ..Default::default()
    });
    cx.run_until_parked();
    draw(cx);

    let row0_y_after = cx
        .debug_bounds("history-import-row-0")
        .expect("first row after scroll")
        .origin
        .y;
    assert!(
        row0_y_after < row0_bounds.origin.y,
        "conversation list should scroll ({row0_y_after:?} < {:?})",
        row0_bounds.origin.y
    );
    assert_eq!(
        cx.debug_bounds("history-import-body")
            .expect("body after list scroll")
            .origin
            .y,
        body_y_0,
        "scrolling conversation list must not leak to outer dialog-body"
    );

    // Scroll inside the message preview: only the inner preview should scroll.
    let msg_bounds = cx
        .debug_bounds("history-import-preview-messages")
        .expect("preview messages");
    let preview_hit = point(msg_bounds.origin.x + px(20.), msg_bounds.origin.y + px(20.));
    cx.simulate_event(ScrollEvent {
        position: preview_hit,
        delta: ScrollDelta::Pixels(point(px(0.), px(-60.))),
        ..Default::default()
    });
    cx.run_until_parked();
    draw(cx);

    let msg_y_after = cx
        .debug_bounds("history-import-preview-messages")
        .expect("preview messages after scroll")
        .origin
        .y;
    assert!(
        msg_y_after < msg_bounds.origin.y,
        "preview area should scroll ({msg_y_after:?} < {:?})",
        msg_bounds.origin.y
    );
    assert_eq!(
        cx.debug_bounds("history-import-body")
            .expect("body after preview scroll")
            .origin
            .y,
        body_y_0,
        "scrolling message preview must not leak to outer dialog-body"
    );

    // Scrolling on the non-nested dialog body area still scrolls the outer dialog-body.
    cx.simulate_event(ScrollEvent {
        position: point(
            body_bounds.origin.x + px(20.),
            body_bounds.origin.y + px(12.),
        ),
        delta: ScrollDelta::Pixels(point(px(0.), px(-40.))),
        ..Default::default()
    });
    cx.run_until_parked();
    draw(cx);

    let body_y_after = cx
        .debug_bounds("history-import-body")
        .expect("body after outer scroll")
        .origin
        .y;
    assert!(
        body_y_after < body_y_0,
        "outer dialog-body should still scroll directly ({body_y_after:?} < {body_y_0:?})"
    );
}

#[gpui::test]
fn sessions_tab_opens_history_import_on_zero_workspace_project_and_creates_in_place_workspace(
    cx: &mut TestAppContext,
) {
    setup(cx);
    let (updates, rx) = unbounded_channel();
    let (handle, mut script) = ServiceHandle::scripted();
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
    let mut pl = project("p1", "perulaunch");
    pl.path = r"D:\projects\perulaunch".to_owned();
    pl.workspaces_root = r"D:\projects\perulaunch\.worktrees".to_owned();
    updates
        .send(StoreUpdate::Resync {
            projects: vec![pl],
            workspaces: Vec::new(),
        })
        .expect("store listens");
    updates
        .send(StoreUpdate::HistoryOffered(true))
        .expect("store listens");
    updates
        .send(StoreUpdate::HistoryImportOffered(true))
        .expect("store listens");
    cx.run_until_parked();

    shell.update(cx, |shell, cx| {
        shell.home_project = Some(crate::model::workspace_flow::ProjectChoice::Project(
            "p1".to_owned(),
        ));
        shell
            .model
            .show_region(crate::model::regions::Region::ProjectSidebar);
        shell.select_project_tab_index(1, cx);
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("button:sessions-import-history").is_some());
    click(cx, "button:sessions-import-history");
    cx.run_until_parked();

    let HistoryCommand::List { reply, .. } = next_history_command(&mut script, &[]) else {
        panic!("expected history.list call");
    };
    let conv = sample_conv(
        "claude/default/c-zero",
        "claude",
        "Zero-workspace import",
        r"D:\projects\perulaunch",
    );
    reply
        .send(Ok(HistoryList {
            conversations: vec![conv.clone()],
            truncated: false,
        }))
        .expect("list sent");
    cx.run_until_parked();

    let HistoryCommand::Show { reply, .. } = next_history_command(&mut script, &[]) else {
        panic!("expected history.show call");
    };
    reply
        .send(Ok(HistoryShow {
            conversation: conv,
            messages: Vec::new(),
            total_messages: 0,
            next_offset: None,
            complete: true,
        }))
        .expect("show sent");
    cx.run_until_parked();
    draw(cx);

    shell.read_with(cx, |shell, _| {
        let dialog = shell.history_import.as_ref().expect("dialog open");
        assert_eq!(dialog.model.project_id, "p1");
        assert_eq!(dialog.model.project_name, "perulaunch");
        assert_eq!(dialog.model.workspaces.len(), 0);
        assert_eq!(dialog.model.filtered_conversations().len(), 1);
    });

    click(cx, "dialog-action");
    cx.run_until_parked();

    let Some(BridgeCommand::Create { params, reply }) = script.next() else {
        panic!("expected lazy in-place workspace.create before history.import");
    };
    assert_eq!(params.project, "p1");
    assert!(params.in_place);
    reply
        .send(Ok(workspace("w-in-place", "p1", "perulaunch", 1)))
        .expect("workspace create reply sent");
    cx.run_until_parked();

    let HistoryCommand::Import { params, reply } = next_history_command(&mut script, &[]) else {
        panic!("expected history.import after workspace creation");
    };
    assert_eq!(params.id, "claude/default/c-zero");
    assert_eq!(params.workspace, "w-in-place");

    let mut imported_session = agent("s-zero", "w-in-place", 5_000);
    imported_session.run = RunType::Chat;
    reply
        .send(Ok(HistoryImportResult {
            session: imported_session,
            already_imported: false,
            imported_messages: 0,
            complete: true,
        }))
        .expect("import reply sent");
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| assert!(shell.history_import.is_none()));
}
