//! Element and bridge tests for the dedicated Past Sessions browser page (`Page::History`, HIST-01, 0246).

use super::*;
use crate::model::canvas::Canvas;
use crate::model::history_browser::{HistoryGroupBy, ScopeFilter};
use crate::model::history_import::{AgentFilter, PreviewState, antigravity_reference_note};
use crate::model::marketplace::UnavailableMarketplace;
use crate::model::navigation::Page;
use crate::model::palette::PaletteMode;
use crate::model::teams::UnavailableTeams;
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
    let mut p1 = project("p1", "alpha");
    p1.path = "D:/repos/alpha".to_owned();
    let mut w1 = workspace("w1", "p1", "main", 1);
    w1.path = "D:/repos/alpha/.worktrees/main".to_owned();
    let mut w2 = workspace("w2", "p1", "feat", 2);
    w2.path = "D:/repos/alpha/.worktrees/feat".to_owned();
    updates
        .send(StoreUpdate::Resync {
            projects: vec![p1],
            workspaces: vec![w1, w2],
        })
        .expect("store listens");
    updates
        .send(StoreUpdate::HistoryOffered(true))
        .expect("store listens");
    updates
        .send(StoreUpdate::HistoryImportOffered(true))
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

fn conv(id: &str, kind: &str, title: &str, folder: &str, updated: i64) -> Conversation {
    Conversation {
        id: id.to_owned(),
        kind: kind.to_owned(),
        home: "default".to_owned(),
        title: Some(title.to_owned()),
        project: Some(folder.to_owned()),
        started_at_ms: Some(1_000),
        updated_at_ms: Some(updated),
        message_count: 3,
    }
}

#[gpui::test]
fn dedicated_history_browser_opens_filters_by_scope_groups_and_respects_0246(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx);

    click(cx, "start-session-history");
    cx.run_until_parked();

    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(shell.model.canvas(), Canvas::Page(Page::History));
    });

    let Some(BridgeCommand::History(HistoryCommand::List { reply, .. })) = rig.script.next() else {
        panic!("expected history.list when opening Page::History");
    };
    let claude = conv(
        "claude/default/c1",
        "claude",
        "Build auth",
        "D:/repos/alpha/.worktrees/main",
        5_000,
    );
    let codex = conv(
        "codex/default/x1",
        "codex",
        "Feat refactor",
        "D:/repos/alpha/.worktrees/feat",
        4_000,
    );
    let agy = conv(
        "antigravity/default/agy-9",
        "antigravity",
        "External check",
        "D:/repos/other",
        3_000,
    );
    reply
        .send(Ok(HistoryList {
            conversations: vec![claude.clone(), codex.clone(), agy.clone()],
            truncated: false,
        }))
        .expect("list reply sent");
    cx.run_until_parked();

    let Some(BridgeCommand::History(HistoryCommand::Show { params, reply })) = rig.script.next()
    else {
        panic!("expected history.show for selected claude item");
    };
    assert_eq!(params.id, "claude/default/c1");
    reply
        .send(Ok(HistoryShow {
            conversation: claude.clone(),
            messages: vec![Message {
                role: Role::User,
                text: "Implement auth".to_owned(),
                at_ms: Some(1_000),
                truncated: false,
            }],
            total_messages: 1,
            next_offset: None,
            complete: true,
        }))
        .expect("show reply sent");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("history-browser-page").is_some());
    assert!(
        cx.debug_bounds("history-browser-preview-messages")
            .is_some()
    );

    // Group by Project and confirm group headers draw.
    rig.shell.update(cx, |shell, cx| {
        shell.set_history_browser_group(HistoryGroupBy::Project, cx);
    });
    draw(cx);
    assert!(cx.debug_bounds("history-browser-group-0").is_some());
    assert!(cx.debug_bounds("history-browser-group-1").is_some());

    // Filter by CurrentProject (excludes D:/repos/other).
    rig.shell.update(cx, |shell, cx| {
        shell.set_history_browser_scope(ScopeFilter::CurrentProject, cx);
    });
    draw(cx);
    rig.shell.read_with(cx, |shell, cx| {
        let scope_ctx = shell.history_browser_scope_context(cx);
        let visible = shell
            .history_browser
            .model
            .filtered_conversations(&scope_ctx);
        assert_eq!(visible.len(), 2);
    });

    // Switch back to All and select Antigravity: zero history.show calls, reference card shown (0246).
    rig.shell.update(cx, |shell, cx| {
        shell.set_history_browser_scope(ScopeFilter::All, cx);
        shell.set_history_browser_agent(AgentFilter::Antigravity, cx);
    });
    cx.run_until_parked();
    draw(cx);
    assert!(rig.script.next().is_none());
    assert!(cx.debug_bounds("history-browser-antigravity-ref").is_some());
    rig.shell.read_with(cx, |shell, _| {
        let Some(PreviewState::AntigravityReference(found)) = &shell.history_browser.model.preview
        else {
            panic!("expected AntigravityReference");
        };
        assert_eq!(
            antigravity_reference_note(found),
            "Antigravity reference (resumes via --conversation agy-9)"
        );
    });

    // Import Antigravity reference into active workspace w1.
    click(cx, "history-browser-import");
    cx.run_until_parked();
    let Some(BridgeCommand::History(HistoryCommand::Import { params, reply })) = rig.script.next()
    else {
        panic!("expected history.import");
    };
    assert_eq!(params.id, "antigravity/default/agy-9");
    assert_eq!(params.workspace, "w1");
    let mut imported_session = agent("s-agy", "w1", 9_000);
    imported_session.run = RunType::Terminal;
    imported_session.title = Some("External check".to_owned());
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![imported_session.clone()]))
        .expect("store listens");
    reply
        .send(Ok(HistoryImportResult {
            session: imported_session,
            already_imported: false,
            imported_messages: 0,
            complete: true,
        }))
        .expect("import reply sent");
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, _| {
        assert!(matches!(
            shell.model().canvas(),
            Canvas::Session(ref title) if title == "External check"
        ));
    });
}

#[gpui::test]
fn palette_command_opens_dedicated_session_history_browser(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx);
    rig.shell.update_in(cx, |shell, window, cx| {
        shell.open_palette(PaletteMode::Commands, window, cx);
        shell.model.set_palette_query("open session history");
        shell.confirm_palette(window, cx);
    });
    cx.run_until_parked();
    assert!(matches!(
        rig.script.next(),
        Some(BridgeCommand::History(HistoryCommand::List { .. }))
    ));
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(shell.model.canvas(), Canvas::Page(Page::History));
    });
}
