//! Element tests for the History Import modal and its Start Page / Command Palette entry points.

use super::*;
use crate::model::canvas::Canvas;
use crate::model::history_import::{AgentFilter, PreviewState, antigravity_reference_note};
use crate::model::marketplace::UnavailableMarketplace;
use crate::model::palette::PaletteMode;
use crate::model::teams::{TeamsSource, UnavailableTeams};
use crate::service::fixtures::{agent, project, workspace};
use crate::service::{
    Command as BridgeCommand, ConnectionState, HistoryCommand, Script, StoreUpdate,
};
use gpui::{AppContext, Modifiers, TestAppContext, VisualTestContext};
use massorca_protocol::methods::chat::RunType;
use massorca_protocol::methods::history::{
    Conversation, HistoryImportResult, HistoryList, HistoryShow, Message, Role,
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
    updates
        .send(StoreUpdate::Resync {
            projects: vec![project("p1", "alpha")],
            workspaces: vec![workspace("w1", "p1", "main", 1)],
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
fn history_import_dialog_lists_previews_claude_shows_antigravity_ref_and_imports_idempotently(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx, true);

    click(cx, "start-import-history");
    cx.run_until_parked();

    let Some(BridgeCommand::History(HistoryCommand::List { reply, .. })) = rig.script.next() else {
        panic!("expected history.list call");
    };
    let claude = sample_conv("claude/default/c1", "claude", "Build auth", "/repos/alpha");
    let agy = sample_conv(
        "antigravity/default/agy-42",
        "antigravity",
        "Investigate bug",
        "/repos/alpha",
    );
    reply
        .send(Ok(HistoryList {
            conversations: vec![claude.clone(), agy.clone()],
            truncated: false,
        }))
        .expect("reply sent");
    cx.run_until_parked();
    draw(cx);

    // Selecting Claude automatically triggers history.show for preview.
    let Some(BridgeCommand::History(HistoryCommand::Show { params, reply })) = rig.script.next()
    else {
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

    // Clicking the Antigravity row shows the --conversation reference without calling history.show.
    click(cx, "history-import-row-1");
    cx.run_until_parked();
    draw(cx);
    assert!(rig.script.next().is_none());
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

    // Renders cleanly in Light theme as well.
    cx.update(|_, cx| Theme::set(Appearance::Light, cx));
    draw(cx);
    cx.update(|_, cx| Theme::set(Appearance::Dark, cx));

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
    // Drain the show call caused by selecting claude after filter change.
    if let Some(BridgeCommand::History(HistoryCommand::Show { reply, .. })) = rig.script.next() {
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

    let Some(BridgeCommand::History(HistoryCommand::Import { params, reply })) = rig.script.next()
    else {
        panic!("expected history.import call");
    };
    assert_eq!(params.id, "claude/default/c1");
    assert_eq!(params.workspace, "w1");
    assert_eq!(params.title.as_deref(), Some("Custom Auth"));

    let mut imported_session = agent("s-imported", "w1", 5_000);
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
fn palette_command_opens_history_import_for_active_workspace(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, true);
    rig.shell.update_in(cx, |shell, window, cx| {
        shell.open_palette(PaletteMode::Commands, window, cx);
        shell.model.set_palette_query("import local");
        shell.confirm_palette(window, cx);
    });
    cx.run_until_parked();
    assert!(matches!(
        rig.script.next(),
        Some(BridgeCommand::History(HistoryCommand::List { .. }))
    ));
    rig.shell
        .read_with(cx, |shell, _| assert!(shell.history_import.is_some()));
}
