//! The Work panel on a scripted service: its strip and panes for the selected workspace, the calls
//! they make, and the attach streams they follow. Each call is answered by hand, and no window
//! opens.

use std::{cell::RefCell, rc::Rc, time::Instant};

use gpui::{Modifiers, TestAppContext, VisualTestContext, px};
use massorca_client::AttachUpdate;
use massorca_profile::Profile;
use massorca_protocol::methods::terminals::{
    AttachMode, Terminal, TerminalAttachParams, TerminalCreateParams, TerminalExit, TerminalState,
};
use massorca_ui::components::browser_chrome::BrowserAction;
use massorca_ui::components::menu::MenuEntry;
use massorca_ui::components::toast::{ToastKind, ToastSpec, Toasts};
use massorca_ui::components::work_panel_tabs::{WorkTabKind, WorkTabsAction};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;

use super::service_tests::{Rig, click, connected, draw, rig};
use super::work_panel::{
    BrowserEngineEvent, BrowserEventSink, PANE_WAIT_FRAMES, should_keep_recycled_webview,
};
use super::work_panel_swarm::tests::sample_snapshot;
use super::*;
use crate::model::work_panel::{
    LogicalRect, NEW_TERMINAL_COLS, NEW_TERMINAL_ROWS, WorkTabId, rects_overlap,
    scale_rect_to_physical,
};
use crate::service::{
    Command, ConnectionState, Refusal, Script, StoreUpdate, StreamEnd, TerminalCommand,
    TerminalStreamItem, TerminalWrite,
};

type TerminalReply = oneshot::Sender<Result<Terminal, Refusal>>;
type AttachReply = oneshot::Sender<Result<UnboundedReceiver<TerminalStreamItem>, Refusal>>;

/// A live terminal of workspace w1, as the service lists it.
fn live(id: &str) -> Terminal {
    terminal(id, TerminalState::Live, None)
}

fn exited(id: &str, code: i64) -> Terminal {
    terminal(
        id,
        TerminalState::Exited,
        Some(TerminalExit {
            code: Some(code),
            ..crate::service::fixtures::base_terminal_exit()
        }),
    )
}

fn terminal(id: &str, state: TerminalState, exit: Option<TerminalExit>) -> Terminal {
    Terminal {
        id: id.to_owned(),
        state,
        cols: 120,
        rows: 40,
        exit,
        ..crate::service::fixtures::base_terminal()
    }
}

/// The first call of the work panel that `pick` takes; the calls before it are passed over.
fn find_call<T>(script: &mut Script, pick: impl Fn(Command) -> Option<T>) -> Option<T> {
    while let Some(command) = script.next() {
        if let Some(found) = pick(command) {
            return Some(found);
        }
    }
    None
}

fn create_call(script: &mut Script) -> Option<(TerminalCreateParams, TerminalReply)> {
    find_call(script, |command| match command {
        Command::Terminal(TerminalCommand::Create { params, reply }) => Some((params, reply)),
        _ => None,
    })
}

fn attach_call(script: &mut Script) -> Option<(TerminalAttachParams, AttachReply)> {
    find_call(script, |command| match command {
        Command::Terminal(TerminalCommand::Attach { params, reply }) => Some((params, reply)),
        _ => None,
    })
}

fn close_call(script: &mut Script) -> Option<(String, TerminalReply)> {
    find_call(script, |command| match command {
        Command::Terminal(TerminalCommand::Close { terminal, reply }) => Some((terminal, reply)),
        _ => None,
    })
}

fn input_call(script: &mut Script) -> Option<(String, Vec<u8>)> {
    find_call(script, |command| match command {
        Command::Terminal(TerminalCommand::Write(TerminalWrite::Input { terminal, bytes })) => {
            Some((terminal, bytes))
        }
        _ => None,
    })
}

/// A shell on the start page of workspace w1, with the service connected.
fn start_page(cx: &mut TestAppContext) -> (Rig, &mut VisualTestContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.shell.update(cx, |shell, _| {
        shell.model.select_workspace(Some("w1".to_owned()))
    });
    cx.run_until_parked();
    draw(cx);
    (rig, cx)
}

#[gpui::test]
fn swarm_running_header_hides_rows_but_keeps_the_count_and_reopens(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    let mut coordinator = crate::service::fixtures::agent("s-coord", "w1", 1);
    coordinator.run = massorca_protocol::methods::chat::RunType::Chat;
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![coordinator]))
        .expect("agents");
    rig.updates
        .send(StoreUpdate::WorkspaceSwarmOffered(true))
        .expect("swarm capability");
    rig.updates
        .send(StoreUpdate::WorkspaceSwarmRead {
            coordinator_session_id: "s-coord".to_owned(),
            swarm: Some(sample_snapshot(2)),
        })
        .expect("swarm snapshot");
    cx.run_until_parked();

    rig.shell.update(cx, |shell, cx| {
        shell.open_session("s-coord", cx);
        shell.open_workspace_swarm_panel("w1", "m1", cx);
    });
    cx.run_until_parked();
    draw(cx);

    let row = "workspace-swarm-running-row-mem-w2";
    let header = "workspace-swarm-running-header";
    assert!(cx.debug_bounds(row).is_some());

    click(cx, header);
    draw(cx);
    assert!(cx.debug_bounds(row).is_none());
    assert!(cx.debug_bounds("workspace-swarm-running-count-1").is_some());

    click(cx, header);
    draw(cx);
    assert!(cx.debug_bounds(row).is_some());
}

/// "Open terminal" on the start page, answered with the live terminal t1 the store then lists.
fn open_terminal(rig: &mut Rig, cx: &mut VisualTestContext) {
    let (params, reply) = start_terminal_create(rig, cx);
    assert_eq!(params.workspace, "w1");
    let terminal = live("t1");
    rig.updates
        .send(StoreUpdate::TerminalChanged(terminal.clone()))
        .expect("the store listens");
    reply
        .send(Ok(terminal))
        .expect("the shell waits for its answer");
    cx.run_until_parked();
}

/// One frame as the platform runs it: the callbacks scheduled for it, then the paint.
fn frame(cx: &mut VisualTestContext) {
    frame_callbacks(cx);
    draw(cx);
    cx.run_until_parked();
}

/// Runs the callbacks scheduled for the next frame, without painting it.
fn frame_callbacks(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
}

/// "Open terminal" on the start page, run through the frames its create waits for: the pane paints
/// its size first, then the create goes out at that grid.
fn start_terminal_create(
    rig: &mut Rig,
    cx: &mut VisualTestContext,
) -> (TerminalCreateParams, TerminalReply) {
    click(cx, "start-terminal");
    frame(cx);
    frame(cx);
    create_call(&mut rig.script).expect("a terminal.create call once the pane has painted")
}

/// Answers the attach of the selected view with a stream the test feeds.
fn attach_with_stream(
    script: &mut Script,
) -> (TerminalAttachParams, UnboundedSender<TerminalStreamItem>) {
    let (params, reply) = attach_call(script).expect("a terminal.attach call");
    let (items, received) = unbounded_channel();
    reply
        .send(Ok(received))
        .expect("the view waits for its attach");
    (params, items)
}

/// Feeds the attach a snapshot that shows "hello" on the first row.
fn show_hello(items: &UnboundedSender<TerminalStreamItem>) {
    items
        .send(TerminalStreamItem::Update(AttachUpdate::Attached {
            terminal: live("t1"),
            mode: AttachMode::Snapshot,
            offset: 0,
        }))
        .expect("the view listens");
    items
        .send(TerminalStreamItem::Update(AttachUpdate::Snapshot {
            offset: 0,
            cols: 120,
            rows: 40,
            bytes: b"hello".to_vec(),
        }))
        .expect("the view listens");
}

/// Opens t1 and shows its pane with "hello" on it; returns the stream that feeds the pane.
fn open_and_show(rig: &mut Rig, cx: &mut VisualTestContext) -> UnboundedSender<TerminalStreamItem> {
    open_terminal(rig, cx);
    let (_, items) = attach_with_stream(&mut rig.script);
    show_hello(&items);
    cx.run_until_parked();
    draw(cx);
    items
}

/// A live terminal the service created at `cols` x `rows`, as the store then lists it.
fn live_at(id: &str, cols: u16, rows: u16) -> Terminal {
    Terminal {
        cols,
        rows,
        ..live(id)
    }
}

fn resize_call(script: &mut Script) -> Option<String> {
    find_call(script, |command| match command {
        Command::Terminal(TerminalCommand::Write(TerminalWrite::Resize { terminal, .. })) => {
            Some(terminal)
        }
        _ => None,
    })
}

#[gpui::test]
fn a_new_work_panel_terminal_opens_at_the_grid_its_pane_applies_without_a_resize(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = start_page(cx);
    // t1 is attached but no output is fed, so its emulator keeps the grid its pane applied on the first draw.
    open_terminal(&mut rig, cx);
    let (_, _items) = attach_with_stream(&mut rig.script);
    cx.run_until_parked();
    draw(cx);
    // t1's pane has painted, so the Work panel knows its size; the grid its surface applied is the one it fits.
    let applied = rig.shell.read_with(cx, |shell, cx| {
        let feed = shell
            .terminal_views
            .get("t1")
            .expect("t1 has a view")
            .surface
            .read(cx)
            .feed();
        (feed.columns() as u16, feed.lines() as u16)
    });
    while rig.script.next().is_some() {}

    cx.update(|window, cx| {
        rig.shell.update(cx, |shell, cx| {
            shell.work_action(WorkTabsAction::New(WorkTabKind::Terminal), window, cx)
        })
    });
    cx.run_until_parked();
    let (params, reply) = create_call(&mut rig.script).expect("a terminal.create call");
    assert_eq!(
        (params.cols, params.rows),
        (Some(applied.0), Some(applied.1)),
        "the second terminal opens at the grid t1's pane applied"
    );

    let terminal = live_at("t2", applied.0, applied.1);
    rig.updates
        .send(StoreUpdate::TerminalChanged(terminal.clone()))
        .expect("the store listens");
    reply
        .send(Ok(terminal))
        .expect("the shell waits for its answer");
    cx.run_until_parked();
    draw(cx);
    cx.run_until_parked();

    assert!(
        resize_call(&mut rig.script).is_none(),
        "the first draw fits the grid the service already holds"
    );
    rig.shell.read_with(cx, |shell, cx| {
        let feed = shell
            .terminal_views
            .get("t2")
            .expect("t2 has a view")
            .surface
            .read(cx)
            .feed();
        assert_eq!(
            (feed.columns() as u16, feed.lines() as u16),
            applied,
            "the surface applies the grid terminal.create sent"
        );
    });
}

#[gpui::test]
fn a_fresh_run_opens_its_first_terminal_at_the_grid_its_pane_applies_without_a_resize(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = start_page(cx);
    // No pane has painted yet in this run, so the create waits for the first paint and sends the grid it measured.
    let (params, reply) = start_terminal_create(&mut rig, cx);
    let (cols, rows) = (params.cols.unwrap(), params.rows.unwrap());
    let terminal = live_at("t1", cols, rows);
    rig.updates
        .send(StoreUpdate::TerminalChanged(terminal.clone()))
        .expect("the store listens");
    reply
        .send(Ok(terminal))
        .expect("the shell waits for its answer");
    cx.run_until_parked();
    draw(cx);
    cx.run_until_parked();

    assert!(
        resize_call(&mut rig.script).is_none(),
        "the first draw fits the grid the service already holds"
    );
    rig.shell.read_with(cx, |shell, cx| {
        let feed = shell
            .terminal_views
            .get("t1")
            .expect("t1 has a view")
            .surface
            .read(cx)
            .feed();
        assert_eq!(
            (feed.columns() as u16, feed.lines() as u16),
            (cols, rows),
            "the surface applies the grid terminal.create sent"
        );
    });
}

#[gpui::test]
fn a_pane_that_never_paints_opens_its_terminal_at_the_fixed_size(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    // The Work panel stays hidden, so its pane never paints and no size arrives: the wait runs out.
    cx.update(|window, cx| {
        rig.shell.update(cx, |shell, cx| {
            shell.work_action(WorkTabsAction::New(WorkTabKind::Terminal), window, cx)
        })
    });
    cx.run_until_parked();
    for _ in 0..PANE_WAIT_FRAMES {
        frame_callbacks(cx);
    }
    cx.run_until_parked();
    assert!(
        create_call(&mut rig.script).is_none(),
        "the create waits while its frames run out"
    );
    frame_callbacks(cx);
    cx.run_until_parked();
    let (params, _) = create_call(&mut rig.script).expect("a terminal.create call");
    assert_eq!(
        (params.cols, params.rows),
        (Some(NEW_TERMINAL_COLS), Some(NEW_TERMINAL_ROWS)),
        "without a measured pane the terminal opens at the fixed size"
    );
}

#[gpui::test]
fn open_terminal_opens_the_work_panel_and_shows_the_terminal_it_creates(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    let _items = open_and_show(&mut rig, cx);

    rig.shell.read_with(cx, |shell, cx| {
        assert!(shell.model().region_visible(Region::WorkPanel));
        let view = shell.terminal_views.get("t1").expect("t1 has a view");
        assert_eq!(view.surface.read(cx).feed().row_text(0), "hello");
        assert_eq!(shell.model().snapshot().status.terminals, 1);
    });
}

#[gpui::test]
fn the_pane_declares_that_it_answers_the_queries_it_forwards(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    open_terminal(&mut rig, cx);
    let (params, _items) = attach_with_stream(&mut rig.script);
    assert_eq!(params.terminal, "t1");
    assert_eq!(
        params.answers_queries,
        Some(true),
        "the pane forwards its replies"
    );
}

#[gpui::test]
fn typing_in_the_pane_sends_the_keys_to_the_terminal(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    let _items = open_and_show(&mut rig, cx);

    cx.simulate_keystrokes("a");
    cx.run_until_parked();
    assert_eq!(
        input_call(&mut rig.script),
        Some(("t1".to_owned(), b"a".to_vec()))
    );
}

#[gpui::test]
fn keep_running_hides_the_pane_and_leaves_the_tab_and_the_process(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    let items = open_and_show(&mut rig, cx);

    click(cx, "close-0");
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(shell.stop_prompt.as_deref(), Some("t1"))
    });
    click(cx, "dialog-cancel");

    rig.shell.read_with(cx, |shell, _| {
        assert!(
            !shell.terminal_views.contains_key("t1"),
            "the pane is hidden"
        );
        assert_eq!(
            shell.model().terminal_selection().selected("w1"),
            Some("t1")
        );
        assert!(shell.stop_prompt.is_none());
    });
    assert!(items.is_closed(), "dropping the view detaches the attach");
    assert!(close_call(&mut rig.script).is_none(), "nothing was closed");
    draw(cx);
    assert!(cx.debug_bounds("work-tab-0").is_some(), "the tab stays");
}

#[gpui::test]
fn a_kept_terminal_still_counts_in_the_status_bar(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    let _items = open_and_show(&mut rig, cx);

    click(cx, "close-0");
    click(cx, "dialog-cancel");
    // Any store change recomputes the status bar; the store still holds the kept terminal.
    rig.updates
        .send(StoreUpdate::Connection(connected()))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, cx| {
        assert!(
            !shell.terminal_views.contains_key("t1"),
            "the pane is hidden"
        );
        assert!(
            shell
                .store
                .read(cx)
                .state()
                .terminals
                .iter()
                .any(|terminal| terminal.id == "t1"),
            "the store still holds the kept terminal"
        );
        let status = &shell.model().snapshot().status;
        assert_eq!(status.terminals, 1, "the kept terminal may still run");
        assert_eq!(status.terminals_text(), "1 terminal");
    });
    assert!(cx.debug_bounds("status-terminals").is_some());
}

#[gpui::test]
fn stop_process_closes_the_terminal_and_its_tab_goes(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    let _items = open_and_show(&mut rig, cx);

    click(cx, "close-0");
    click(cx, "dialog-action");
    let (terminal, reply) = close_call(&mut rig.script).expect("a terminal.close call");
    assert_eq!(terminal, "t1");
    reply
        .send(Ok(live("t1")))
        .expect("the shell waits for its answer");
    rig.updates
        .send(StoreUpdate::TerminalGone("t1".to_owned()))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, _| {
        assert!(!shell.terminal_views.contains_key("t1"));
        assert_eq!(shell.model().terminal_selection().selected("w1"), None);
    });
    assert!(
        cx.debug_bounds("work-tab-0").is_none(),
        "the strip is empty"
    );
}

#[gpui::test]
fn an_exited_terminal_shows_its_exit_row_and_restart_opens_another(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    let items = open_and_show(&mut rig, cx);
    items
        .send(TerminalStreamItem::Update(AttachUpdate::Exited {
            terminal: exited("t1", 0),
        }))
        .expect("the view listens");
    items
        .send(TerminalStreamItem::Ended(StreamEnd::Finished))
        .expect("the view listens");
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, cx| {
        let view = shell.terminal_views.get("t1").expect("t1 has a view");
        assert!(view.surface.read(cx).feed().exit().is_some());
    });
    click(cx, "terminal-restart");
    let (params, reply) = create_call(&mut rig.script).expect("a terminal.create call");
    assert_eq!(params.workspace, "w1");
    rig.updates
        .send(StoreUpdate::TerminalChanged(live("t2")))
        .expect("the store listens");
    reply
        .send(Ok(live("t2")))
        .expect("the shell waits for its answer");
    cx.run_until_parked();

    let (attached, _) = attach_with_stream(&mut rig.script);
    assert_eq!(attached.terminal, "t2");
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.model().terminal_selection().selected("w1"),
            Some("t2")
        );
    });
}

#[gpui::test]
fn an_unverifiable_terminal_says_it_may_still_run(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    let _items = open_and_show(&mut rig, cx);

    let mut unreachable = live("t1");
    unreachable.state = TerminalState::Unverifiable;
    rig.updates
        .send(StoreUpdate::TerminalChanged(unreachable))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("work-unreachable").is_some());
}

#[gpui::test]
fn a_lost_link_attaches_again_without_an_offset_once_the_service_is_back(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    let items = open_and_show(&mut rig, cx);

    let down = ConnectionState::Reconnecting {
        attempt: 1,
        retry_at: Instant::now(),
    };
    rig.script.set_connection(down.clone());
    rig.updates
        .send(StoreUpdate::Connection(down))
        .expect("the store listens");
    items
        .send(TerminalStreamItem::Ended(StreamEnd::Lost))
        .expect("the view listens");
    cx.run_until_parked();
    assert!(
        attach_call(&mut rig.script).is_none(),
        "nothing attaches while the link is down"
    );

    rig.script.set_connection(connected());
    rig.updates
        .send(StoreUpdate::Connection(connected()))
        .expect("the store listens");
    cx.run_until_parked();
    let (params, _) = attach_call(&mut rig.script).expect("the view attaches again");
    assert_eq!(params.since, None, "a snapshot, not a resume");
}

#[gpui::test]
fn a_gap_in_the_output_attaches_again_at_once(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    let items = open_and_show(&mut rig, cx);

    items
        .send(TerminalStreamItem::Update(AttachUpdate::Output {
            offset: 1_000,
            bytes: b"x".to_vec(),
        }))
        .expect("the view listens");
    cx.run_until_parked();
    let (params, _) = attach_call(&mut rig.script).expect("the view attaches again");
    assert_eq!(params.since, None);
}

#[gpui::test]
fn a_refused_attach_says_why_and_draws_no_pane(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    let (_, reply) = start_terminal_create(&mut rig, cx);
    rig.updates
        .send(StoreUpdate::TerminalChanged(live("t1")))
        .expect("the store listens");
    reply
        .send(Ok(live("t1")))
        .expect("the shell waits for its answer");
    cx.run_until_parked();

    let (_, attach) = attach_call(&mut rig.script).expect("a terminal.attach call");
    attach
        .send(Err(Refusal::Failed {
            code: "terminal.not_found".to_owned(),
            message: "There is no such terminal.".to_owned(),
        }))
        .expect("the view waits for its attach");
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("work-attach-failed").is_some());
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.terminal_views["t1"].failure.as_deref(),
            Some("There is no such terminal.")
        );
    });
}

#[gpui::test]
fn a_new_terminal_starts_the_shell_the_settings_name_and_the_host_default_when_empty(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = start_page(cx);
    let shell_setting = |value: &str| {
        StoreUpdate::ConfigChanged(massorca_protocol::methods::config::ConfigValue {
            owner: "core".into(),
            key: "terminal.shell".into(),
            value: value.into(),
            ..Default::default()
        })
    };
    rig.updates
        .send(shell_setting(" pwsh "))
        .expect("the store listens");
    cx.run_until_parked();

    let (params, _reply) = start_terminal_create(&mut rig, cx);

    assert_eq!(
        params.shell,
        Some(massorca_protocol::methods::terminals::ShellSpec {
            program: "pwsh".into(),
            args: Vec::new(),
        })
    );
}

#[gpui::test]
fn opening_a_session_enables_work_panel_actions_for_its_workspace(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    let session = crate::service::fixtures::agent("s1", "w1", 10);
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![session]))
        .expect("the store listens");
    cx.run_until_parked();

    rig.shell.update(cx, |shell, cx| {
        shell.open_session("s1", cx);
        shell.model.show_region(Region::WorkPanel);
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);

    click(cx, "New terminal");
    for _ in 0..PANE_WAIT_FRAMES {
        frame(cx);
    }
    let (params, _reply) = create_call(&mut rig.script).expect("terminal.create is sent");
    assert_eq!(params.workspace, "w1");
}

#[gpui::test]
fn work_panel_does_not_mount_terminal_already_shown_in_active_session(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    let mut session = crate::service::fixtures::agent("s1", "w1", 10);
    session.terminal_id = Some("t1".to_owned());
    let term = live("t1");
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![session]))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::TerminalChanged(term))
        .expect("the store listens");
    cx.run_until_parked();

    cx.update(|_window, cx| {
        rig.shell.update(cx, |shell, cx| {
            shell.open_session("s1", cx);
            shell.open_session_terminal("w1", "t1", cx);
        });
    });
    cx.run_until_parked();
    draw(cx);

    assert!(
        cx.debug_bounds("session-terminal").is_some(),
        "session view mounts its terminal surface"
    );
    assert!(
        cx.debug_bounds("work-shown-in-session").is_some(),
        "Work panel avoids dual-mounting the terminal currently shown in Canvas::Session"
    );
}

#[test]
fn work_add_menu_entries_list_all_five_kinds_with_unavailable_reasons() {
    let unavailable = super::work_panel::work_tab_unavailable(true, true);
    let entries = super::work_panel::work_add_menu_entries(&unavailable);
    let rows: Vec<(&str, bool)> = entries
        .iter()
        .map(|entry| match entry {
            MenuEntry::Item(item) => (item.label().as_ref(), item.is_disabled()),
            _ => panic!("expected MenuEntry::Item"),
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            ("New terminal", false),
            ("New browser tab", false),
            ("New side question", false),
            ("New Markdown", true),
            ("New mobile emulator", true),
        ]
    );

    let without_session = super::work_panel::work_tab_unavailable_with_session(true, true, false);
    let entries_without_session = super::work_panel::work_add_menu_entries(&without_session);
    let sq_disabled = match &entries_without_session[2] {
        MenuEntry::Item(item) => item.is_disabled(),
        _ => panic!("expected MenuEntry::Item"),
    };
    assert!(
        sq_disabled,
        "New side question is disabled when no session is open"
    );
}

#[gpui::test]
fn add_action_opens_tab_kind_menu_and_choosing_terminal_creates_one(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    let _items = open_and_show(&mut rig, cx);
    while rig.script.next().is_some() {}

    cx.update(|window, cx| {
        rig.shell.update(cx, |shell, cx| {
            shell.work_action(WorkTabsAction::Add, window, cx);
        });
    });
    cx.run_until_parked();
    draw(cx);

    assert!(
        create_call(&mut rig.script).is_none(),
        "opening the + menu does not create a terminal yet"
    );
    rig.shell.read_with(cx, |shell, _| {
        assert!(
            shell.dialogs.menu.as_ref().is_some_and(|open| matches!(
                open.target,
                super::workspace_dialogs::MenuTarget::WorkAdd(_)
            )),
            "WorkTabsAction::Add opens the Work panel + menu"
        );
    });
    for selector in [
        "menu-item-0",
        "menu-item-1",
        "menu-item-2",
        "menu-item-3",
        "menu-item-4",
    ] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "{selector} should be rendered"
        );
    }

    click(cx, "menu-item-0");
    rig.shell.read_with(cx, |shell, _| {
        assert!(
            shell.dialogs.menu.is_none(),
            "choosing a row closes the + menu"
        );
    });
    assert!(
        create_call(&mut rig.script).is_some(),
        "choosing New terminal creates a terminal"
    );
}

#[gpui::test]
fn agent_run_terminals_stay_hidden_unless_pinned_and_clear_on_agent_gone(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    let mut session = crate::service::fixtures::agent("s1", "w1", 10);
    session.terminal_id = Some("t-agent".to_owned());
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![session]))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::TerminalChanged(live("t-agent")))
        .expect("the store listens");
    cx.run_until_parked();

    rig.shell.update(cx, |shell, cx| {
        shell.model.show_region(Region::WorkPanel);
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);

    assert!(
        cx.debug_bounds("work-tab-0").is_none(),
        "agent run terminals are hidden from the Work panel strip by default"
    );

    rig.shell.update(cx, |shell, cx| {
        shell.open_session_terminal("w1", "t-agent", cx);
    });
    cx.run_until_parked();
    let _ = attach_with_stream(&mut rig.script);
    cx.run_until_parked();
    draw(cx);

    assert!(
        cx.debug_bounds("work-tab-0").is_some(),
        "opening the session terminal pins it in the Work panel strip"
    );
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.pinned_session_terminals.contains_key("t-agent"));
    });

    rig.updates
        .send(StoreUpdate::AgentGone("s1".to_owned()))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);

    assert!(
        cx.debug_bounds("work-tab-0").is_none(),
        "AgentGone evicts the agent terminal tab"
    );
    rig.shell.read_with(cx, |shell, cx| {
        assert!(!shell.pinned_session_terminals.contains_key("t-agent"));
        assert!(!shell.terminal_views.contains_key("t-agent"));
        assert!(
            shell
                .store
                .read(cx)
                .state()
                .terminals
                .iter()
                .all(|terminal| terminal.id != "t-agent")
        );
    });
}

#[gpui::test]
fn closing_a_tab_that_failed_attach_with_not_found_closes_immediately_and_clears_state(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = start_page(cx);
    let (_, reply) = start_terminal_create(&mut rig, cx);
    rig.updates
        .send(StoreUpdate::TerminalChanged(live("t1")))
        .expect("the store listens");
    reply
        .send(Ok(live("t1")))
        .expect("the shell waits for its answer");
    cx.run_until_parked();

    let (_, attach) = attach_call(&mut rig.script).expect("a terminal.attach call");
    attach
        .send(Err(Refusal::Failed {
            code: "terminal.not_found".to_owned(),
            message: "There is no such terminal.".to_owned(),
        }))
        .expect("the view waits for its attach");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("work-attach-failed").is_some());

    click(cx, "close-0");
    rig.shell.read_with(cx, |shell, _| {
        assert!(
            shell.stop_prompt.is_none(),
            "terminal.not_found tabs close immediately without asking Stop process?"
        );
    });

    let (terminal, close_reply) = close_call(&mut rig.script).expect("a terminal.close call");
    assert_eq!(terminal, "t1");
    close_reply
        .send(Err(Refusal::Failed {
            code: "terminal.not_found".to_owned(),
            message: "There is no such terminal.".to_owned(),
        }))
        .expect("the shell waits for its close answer");
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, cx| {
        assert!(!shell.terminal_views.contains_key("t1"));
        assert_eq!(shell.model().terminal_selection().selected("w1"), None);
        assert!(shell.terminal_notice.is_none());
        assert!(
            shell
                .store
                .read(cx)
                .state()
                .terminals
                .iter()
                .all(|item| item.id != "t1")
        );
    });
    assert!(
        cx.debug_bounds("work-tab-0").is_none(),
        "the ghost tab is gone"
    );
}

#[gpui::test]
fn side_question_tab_coexists_with_terminal_streams_prompts_and_forgets_on_close(
    cx: &mut TestAppContext,
) {
    use massorca_protocol::methods::agents::PackageState;
    use massorca_protocol::methods::chat::{
        ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatSnapshot, MessageState, RunType,
    };
    use massorca_ui::components::composer::ComposerEvent;

    let (mut rig, cx) = start_page(cx);
    let _items = open_and_show(&mut rig, cx);
    assert!(cx.debug_bounds("work-tab-0").is_some());

    // Add a parent chat session with explicit model & effort plus transcript context.
    let mut parent = crate::service::fixtures::agent("s1", "w1", 10);
    parent.run = RunType::Chat;
    parent.terminal_id = None;
    parent.meta.model = Some("claude-sonnet-4-6".to_owned());
    parent.meta.effort = Some("high".to_owned());
    rig.updates
        .send(StoreUpdate::AgentKindsResync(vec![
            crate::service::fixtures::agent_kind("claude", "Claude Code", PackageState::Enabled),
        ]))
        .expect("store listens");
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![parent]))
        .expect("store listens");
    rig.updates
        .send(StoreUpdate::Chat {
            session: "s1".to_owned(),
            event: ChatEvent::Snapshot(Box::new(ChatSnapshot {
                cursor: ChatCursor {
                    seq: 2,
                    ..crate::service::fixtures::base_chat_cursor()
                },
                items: vec![
                    ChatItem {
                        id: "u1".to_owned(),
                        position: 1,
                        seq: 1,
                        body: ChatItemBody::UserMessage {
                            text: "Explain the state machine".to_owned(),
                            reply_to: None,
                            annotations: Vec::new(),
                        },
                        ..crate::service::fixtures::base_chat_item()
                    },
                    ChatItem {
                        id: "a1".to_owned(),
                        position: 2,
                        seq: 2,
                        body: ChatItemBody::AssistantMessage {
                            text: "The state machine transitions from idle to running.".to_owned(),
                            state: MessageState::Completed,
                        },
                        ..crate::service::fixtures::base_chat_item()
                    },
                ],
                ..crate::service::fixtures::base_chat_snapshot()
            })),
        })
        .expect("store listens");
    cx.run_until_parked();
    while rig.script.next().is_some() {}

    // Trigger opening an ephemeral side question from parent `s1`.
    rig.shell.update_in(cx, |shell, window, cx| {
        shell.open_side_question(
            "s1",
            "Claude Code".to_owned(),
            "transitions from idle to running".to_owned(),
            window,
            cx,
        );
    });
    cx.run_until_parked();
    draw(cx);

    // Work panel shows Terminal (`work-tab-0`) and Side question (`work-tab-1`), with Side question active,
    // blank (no priming turn, no starting spinner), and an enabled composer holding `pending_context`.
    assert!(cx.debug_bounds("work-tab-0").is_some());
    assert!(cx.debug_bounds("work-tab-1").is_some());
    assert!(cx.debug_bounds("work-side-question-sq-1").is_some());
    assert!(cx.debug_bounds("work-side-question-context").is_some());
    assert!(cx.debug_bounds("work-side-question-composer").is_some());
    assert!(cx.debug_bounds("work-side-question-starting").is_none());
    assert!(
        rig.script.next().is_none(),
        "opening side question must be lazy and must not call agent.chat.start before the first message"
    );

    let (sq_composer, pending_ctx) = rig.shell.read_with(cx, |shell, cx| {
        let sq = shell.side_questions.find("sq-1").expect("sq-1 exists");
        assert_eq!(sq.session_id, None);
        assert!(!sq.starting);
        assert!(sq.composer.read(cx).disabled_reason().is_none());
        (
            sq.composer.clone(),
            sq.pending_context
                .clone()
                .expect("pending_context is stored on tab"),
        )
    });
    assert!(pending_ctx.contains("Explain the state machine"));
    assert!(pending_ctx.contains("transitions from idle to running"));
    assert!(
        !pending_ctx.contains("Acknowledge briefly"),
        "lazy-start context must not ask the model to acknowledge before the question"
    );

    // First question in the composer triggers `agent.chat.start` ONCE with clean `prompt` and full `wire_prompt`.
    sq_composer.update(cx, |composer, cx| {
        composer.set_draft("What triggers idle -> running?", cx);
        cx.emit(ComposerEvent::Send(
            "What triggers idle -> running?".to_owned(),
        ));
    });
    cx.run_until_parked();
    draw(cx);

    let (start_params, start_reply) = find_call(&mut rig.script, |cmd| match cmd {
        Command::Chat(crate::service::ChatCommand::Start { params, reply }) => {
            Some((params, reply))
        }
        _ => None,
    })
    .expect("first side question message calls agent.chat.start");
    assert_eq!(start_params.workspace.as_deref(), Some("w1"));
    assert_eq!(start_params.kind, "claude");
    assert_eq!(start_params.model.as_deref(), Some("claude-sonnet-4-6"));
    assert_eq!(start_params.effort.as_deref(), Some("high"));
    assert!(start_params.read_only);
    assert!(start_params.unlisted);
    assert_eq!(start_params.side_question_of.as_deref(), Some("s1"));
    assert_eq!(
        start_params.prompt.as_deref(),
        Some("What triggers idle -> running?")
    );
    let wire = start_params.wire_prompt.expect("wire_prompt included");
    assert_eq!(
        wire,
        format!("{pending_ctx}\n\nUser question:\nWhat triggers idle -> running?")
    );

    // Resolve `agent.chat.start` with unlisted session `sq-sess-1`.
    let mut sq_session = crate::service::fixtures::agent("sq-sess-1", "w1", 20);
    sq_session.run = RunType::Chat;
    sq_session.terminal_id = None;
    sq_session.read_only = true;
    sq_session.unlisted = true;
    sq_session.side_question_of = Some("s1".to_owned());
    rig.updates
        .send(StoreUpdate::AgentChanged(Box::new(sq_session.clone())))
        .expect("store listens");
    start_reply.send(Ok(sq_session)).expect("shell waits");
    cx.run_until_parked();
    draw(cx);

    // Draft is cleared and pending_context consumed once the session starts.
    rig.shell.read_with(cx, |shell, cx| {
        let sq = shell.side_questions.find("sq-1").expect("sq-1 exists");
        assert_eq!(sq.session_id.as_deref(), Some("sq-sess-1"));
        assert!(!sq.starting);
        assert_eq!(sq.pending_context, None);
        assert_eq!(sq.composer.read(cx).composed_draft(cx), "");
    });

    // Side question watches its own chat stream.
    let watched = find_call(&mut rig.script, |cmd| match cmd {
        Command::Chat(crate::service::ChatCommand::Watch { session }) => Some(session),
        _ => None,
    });
    assert_eq!(watched.as_deref(), Some("sq-sess-1"));

    // Push the real user question + assistant answer into `sq-sess-1` and verify it draws in Work panel.
    rig.updates
        .send(StoreUpdate::Chat {
            session: "sq-sess-1".to_owned(),
            event: ChatEvent::Snapshot(Box::new(ChatSnapshot {
                cursor: ChatCursor {
                    seq: 2,
                    ..crate::service::fixtures::base_chat_cursor()
                },
                items: vec![
                    ChatItem {
                        id: "sq-u1".to_owned(),
                        position: 1,
                        seq: 1,
                        body: ChatItemBody::UserMessage {
                            text: "What triggers idle -> running?".to_owned(),
                            reply_to: None,
                            annotations: Vec::new(),
                        },
                        ..crate::service::fixtures::base_chat_item()
                    },
                    ChatItem {
                        id: "sq-a1".to_owned(),
                        position: 2,
                        seq: 2,
                        body: ChatItemBody::AssistantMessage {
                            text: "Submitting a prompt transitions idle to running.".to_owned(),
                            state: MessageState::Completed,
                        },
                        ..crate::service::fixtures::base_chat_item()
                    },
                ],
                ..crate::service::fixtures::base_chat_snapshot()
            })),
        })
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("transcript-row-sq-u1").is_some());
    assert!(cx.debug_bounds("transcript-row-sq-a1").is_some());

    // Subsequent turns from the side-question composer use `agent.prompt` targeting `sq-sess-1`, never `agent.chat.start`.
    sq_composer.update(cx, |composer, cx| {
        composer.set_draft("And running -> idle?", cx);
        cx.emit(ComposerEvent::Send("And running -> idle?".to_owned()));
    });
    cx.run_until_parked();
    let (prompt_params, prompt_reply) = find_call(&mut rig.script, |cmd| match cmd {
        Command::AgentPrompt { params, reply } => Some((params, reply)),
        _ => None,
    })
    .expect("subsequent side question prompt sent via agent.prompt");
    assert_eq!(prompt_params.session, "sq-sess-1");
    assert_eq!(prompt_params.text, "And running -> idle?");
    let _ = prompt_reply.send(Ok(crate::service::fixtures::base_prompt_receipt()));
    cx.run_until_parked();

    // Switching to Terminal tab and back to Side question works cleanly.
    click(cx, "work-tab-0");
    draw(cx);
    assert!(cx.debug_bounds("work-side-question-sq-1").is_none());
    click(cx, "work-tab-1");
    draw(cx);
    assert!(cx.debug_bounds("work-side-question-sq-1").is_some());

    // Closing the Side question tab removes it immediately, unwatches chat, and forgets with stop_if_running.
    click(cx, "close-1");
    draw(cx);
    assert!(cx.debug_bounds("work-tab-1").is_none());
    assert!(cx.debug_bounds("work-tab-0").is_some());
    assert!(cx.debug_bounds("work-side-question-sq-1").is_none());

    let mut unwatched = None;
    let mut forgot = None;
    while let Some(cmd) = rig.script.next() {
        match cmd {
            Command::Chat(crate::service::ChatCommand::Unwatch { session }) => {
                unwatched = Some(session);
            }
            Command::AgentForget { params, reply } => {
                forgot = Some(params);
                let _ = reply.send(Ok(crate::service::fixtures::agent("sq-sess-1", "w1", 20)));
            }
            _ => {}
        }
    }
    assert_eq!(unwatched.as_deref(), Some("sq-sess-1"));
    let forgot = forgot.expect("closing side question calls agent.forget");
    assert_eq!(forgot.session, "sq-sess-1");
    assert!(forgot.stop_if_running);
    assert!(!forgot.remove_workspace);
}

#[gpui::test]
fn side_question_failed_lazy_start_retains_context_and_closing_blank_tab_sends_nothing(
    cx: &mut TestAppContext,
) {
    use massorca_protocol::methods::agents::PackageState;
    use massorca_protocol::methods::chat::RunType;
    use massorca_ui::components::composer::ComposerEvent;

    let (mut rig, cx) = start_page(cx);
    let _items = open_and_show(&mut rig, cx);

    let mut parent = crate::service::fixtures::agent("s1", "w1", 10);
    parent.run = RunType::Chat;
    parent.terminal_id = None;
    rig.updates
        .send(StoreUpdate::AgentKindsResync(vec![
            crate::service::fixtures::agent_kind("claude", "Claude Code", PackageState::Enabled),
        ]))
        .expect("store listens");
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![parent]))
        .expect("store listens");
    cx.run_until_parked();
    while rig.script.next().is_some() {}

    // Open and immediately close a blank side-question tab: no RPC calls made.
    rig.shell.update_in(cx, |shell, window, cx| {
        shell.open_side_question(
            "s1",
            "Claude Code".to_owned(),
            "quoted line".to_owned(),
            window,
            cx,
        );
    });
    cx.run_until_parked();
    draw(cx);
    click(cx, "close-1");
    draw(cx);
    assert!(rig.script.next().is_none());

    // Open another side question, fail the first `agent.chat.start`, and verify retry stays possible.
    rig.shell.update_in(cx, |shell, window, cx| {
        shell.open_side_question(
            "s1",
            "Claude Code".to_owned(),
            "quoted line".to_owned(),
            window,
            cx,
        );
    });
    cx.run_until_parked();
    draw(cx);

    let composer = rig.shell.read_with(cx, |shell, _| {
        shell
            .side_questions
            .find("sq-2")
            .expect("sq-2 exists")
            .composer
            .clone()
    });
    composer.update(cx, |c, cx| {
        c.set_draft("First try", cx);
        cx.emit(ComposerEvent::Send("First try".to_owned()));
    });
    cx.run_until_parked();

    let (_params, start_reply) = find_call(&mut rig.script, |cmd| match cmd {
        Command::Chat(crate::service::ChatCommand::Start { params, reply }) => {
            Some((params, reply))
        }
        _ => None,
    })
    .expect("first try starts chat");
    start_reply
        .send(Err(Refusal::Failed {
            code: "agent.start_failed".to_owned(),
            message: "cli failed".to_owned(),
        }))
        .expect("shell waits");
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("work-side-question-notice").is_some());
    rig.shell.read_with(cx, |shell, cx| {
        let sq = shell.side_questions.find("sq-2").expect("sq-2 exists");
        assert!(!sq.starting);
        assert_eq!(sq.session_id, None);
        assert!(sq.pending_context.is_some());
        assert!(sq.composer.read(cx).disabled_reason().is_none());
    });
}

fn open_browser_in_work_panel(rig: &mut Rig, cx: &mut VisualTestContext) -> String {
    rig.shell.update(cx, |shell, cx| {
        shell.model.show_region(Region::WorkPanel);
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);
    click(cx, "New browser tab");
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        shell
            .browser
            .active_browser_id
            .clone()
            .expect("browser tab is active")
    })
}

fn to_logical_rect(bounds: gpui::Bounds<gpui::Pixels>) -> LogicalRect {
    LogicalRect {
        x: f32::from(bounds.origin.x),
        y: f32::from(bounds.origin.y),
        width: f32::from(bounds.size.width),
        height: f32::from(bounds.size.height),
    }
}

#[gpui::test]
fn opening_a_browser_tab_syncs_bounds_dpi_and_visibility(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    let browser_id = open_browser_in_work_panel(&mut rig, cx);

    assert!(cx.debug_bounds("work-tab-0").is_some());
    assert!(cx.debug_bounds("browser-content").is_some());
    assert!(cx.debug_bounds("browser-webview-host").is_some());
    assert!(cx.debug_bounds("browser-placeholder").is_none());

    let scale = cx.update(|window, _| window.scale_factor());
    rig.shell.read_with(cx, |shell, _| {
        let view = shell.browser.views.get(&browser_id).expect("browser view");
        let sync = view.host_sync.borrow();
        assert!(sync.visible);
        let logical = sync.last_logical_bounds.expect("logical bounds recorded");
        assert!(logical.is_non_empty());
        assert_eq!(sync.last_scale_factor, Some(scale));
        assert_eq!(
            sync.last_physical_bounds,
            Some(scale_rect_to_physical(logical, scale))
        );
    });
}

#[gpui::test]
fn resizing_work_panel_updates_embedded_webview_bounds(cx: &mut TestAppContext) {
    use gpui::{MouseButton, point};

    let (mut rig, cx) = start_page(cx);
    cx.simulate_resize(gpui::size(px(1440.0), px(900.0)));
    let browser_id = open_browser_in_work_panel(&mut rig, cx);

    let initial_logical = rig.shell.read_with(cx, |shell, _| {
        shell.browser.views[&browser_id]
            .host_sync
            .borrow()
            .last_logical_bounds
            .expect("initial logical bounds recorded")
    });

    let hit = cx
        .debug_bounds("work-panel-splitter")
        .expect("work panel splitter is drawn")
        .center();
    let at = |dx: f32| hit + point(px(dx), px(0.0));
    cx.simulate_mouse_down(hit, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(at(-20.0), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(at(-100.0), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(at(-100.0), MouseButton::Left, Modifiers::none());
    draw(cx);

    let scale = cx.update(|window, _| window.scale_factor());
    rig.shell.read_with(cx, |shell, _| {
        let sync = shell.browser.views[&browser_id].host_sync.borrow();
        let resized_logical = sync
            .last_logical_bounds
            .expect("resized logical bounds recorded");
        assert!(
            resized_logical.width > initial_logical.width,
            "widening Work panel must widen embedded browser page slot"
        );
        assert_eq!(
            sync.last_physical_bounds,
            Some(scale_rect_to_physical(resized_logical, scale))
        );
    });
}

#[gpui::test]
fn opening_command_palette_hides_browser_webview_behind_sunken_placeholder(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = start_page(cx);
    let browser_id = open_browser_in_work_panel(&mut rig, cx);

    cx.update(|window, cx| {
        rig.shell
            .update(cx, |shell, cx| shell.toggle_palette(window, cx));
    });
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("command-palette").is_some());
    assert!(cx.debug_bounds("browser-placeholder").is_some());
    assert!(cx.debug_bounds("browser-webview-host").is_none());
    rig.shell.read_with(cx, |shell, _| {
        let sync = shell.browser.views[&browser_id].host_sync.borrow();
        assert!(!sync.visible);
        assert!(sync.focus_returned_count >= 1);
    });

    cx.update(|window, cx| {
        rig.shell
            .update(cx, |shell, cx| shell.toggle_palette(window, cx));
    });
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("browser-placeholder").is_none());
    assert!(cx.debug_bounds("browser-webview-host").is_some());
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.browser.views[&browser_id].host_sync.borrow().visible);
    });
}

#[gpui::test]
fn opening_a_modal_dialog_hides_browser_webview_behind_sunken_placeholder(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    let browser_id = open_browser_in_work_panel(&mut rig, cx);

    rig.shell.update(cx, |shell, cx| {
        shell.stop_prompt = Some("t1".to_owned());
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("browser-placeholder").is_some());
    assert!(cx.debug_bounds("browser-webview-host").is_none());
    rig.shell.read_with(cx, |shell, _| {
        assert!(!shell.browser.views[&browser_id].host_sync.borrow().visible);
    });

    click(cx, "dialog-cancel");
    draw(cx);

    assert!(cx.debug_bounds("browser-placeholder").is_none());
    assert!(cx.debug_bounds("browser-webview-host").is_some());
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.browser.views[&browser_id].host_sync.borrow().visible);
    });
}

#[gpui::test]
fn switching_between_browser_and_terminal_tabs_toggles_webview_visibility(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    let _items = open_and_show(&mut rig, cx);

    cx.update(|window, cx| {
        rig.shell.update(cx, |shell, cx| {
            shell.open_browser_tab("w1", Some("https://example.com"), window, cx);
        });
    });
    cx.run_until_parked();
    draw(cx);

    let browser_id = rig.shell.read_with(cx, |shell, _| {
        shell
            .browser
            .active_browser_id
            .clone()
            .expect("browser tab active")
    });
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.browser.views[&browser_id].host_sync.borrow().visible);
    });

    click(cx, "work-tab-0");
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        assert!(!shell.browser.views[&browser_id].host_sync.borrow().visible);
    });

    click(cx, "work-tab-1");
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.browser.views[&browser_id].host_sync.borrow().visible);
    });
}

#[gpui::test]
fn clicking_outside_browser_page_hands_focus_back_to_gpui(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    let browser_id = open_browser_in_work_panel(&mut rig, cx);

    let before = rig.shell.read_with(cx, |shell, _| {
        shell.browser.views[&browser_id]
            .host_sync
            .borrow()
            .focus_returned_count
    });
    let outside =
        cx.debug_bounds("canvas").expect("canvas drawn").origin + gpui::point(px(24.0), px(24.0));
    cx.simulate_click(outside, Modifiers::none());
    cx.run_until_parked();

    rig.shell.read_with(cx, |shell, _| {
        let sync = shell.browser.views[&browser_id].host_sync.borrow();
        assert!(sync.focus_returned_count > before);
    });

    cx.update(|window, cx| {
        rig.shell.update(cx, |shell, cx| {
            shell.browser_action(&browser_id, BrowserAction::FocusPage, window, cx);
        });
    });
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.browser.views[&browser_id]
                .host_sync
                .borrow()
                .focus_page_count,
            1
        );
    });
}

#[gpui::test]
fn toasts_move_away_from_browser_page_rectangle_when_browser_tab_is_visible(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = start_page(cx);
    cx.update(|_, cx| {
        Toasts::show(cx, ToastSpec::new(ToastKind::Info, "Workspace ready"));
    });
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("toast-host-right").is_some());
    assert!(cx.debug_bounds("toast-host-left").is_none());

    let _browser_id = open_browser_in_work_panel(&mut rig, cx);
    let left_host = cx
        .debug_bounds("toast-host-left")
        .expect("toast moves to the left lane away from the browser tab");
    assert!(cx.debug_bounds("toast-host-right").is_none());
    let browser_rect = to_logical_rect(
        cx.debug_bounds("browser-content")
            .expect("browser page bounds"),
    );
    let toast_rect = to_logical_rect(left_host);
    assert!(
        !rects_overlap(toast_rect, browser_rect),
        "left toast lane must not overlap the browser page rectangle"
    );
}

#[gpui::test]
fn multi_tab_browser_opens_switches_reorders_and_closes_cleanly(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    let first_id = open_browser_in_work_panel(&mut rig, cx);

    click(cx, "work-new-browser");
    draw(cx);
    let second_id = rig.shell.read_with(cx, |shell, _| {
        shell
            .browser
            .active_browser_id
            .clone()
            .expect("second browser tab is active")
    });
    assert_ne!(first_id, second_id);

    rig.shell.read_with(cx, |shell, _| {
        let tabs = &shell.browser.tabs_by_workspace["w1"];
        assert_eq!(tabs.len(), 2);
        assert!(!shell.browser.views[&first_id].host_sync.borrow().visible);
        assert!(shell.browser.views[&second_id].host_sync.borrow().visible);
    });

    // Switch back to first tab, then forward to second tab.
    click(cx, "work-tab-0");
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.browser.views[&first_id].host_sync.borrow().visible);
        assert!(!shell.browser.views[&second_id].host_sync.borrow().visible);
    });

    // Reorder tabs (0 -> 1) and verify strip order updates.
    cx.update(|window, cx| {
        rig.shell.update(cx, |shell, cx| {
            shell.work_action(WorkTabsAction::Move { from: 0, to: 1 }, window, cx);
        });
    });
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        let ids: Vec<&str> = shell.browser.tabs_by_workspace["w1"]
            .iter()
            .map(|tab| tab.id.as_str())
            .collect();
        assert_eq!(ids, vec![second_id.as_str(), first_id.as_str()]);
    });

    // Closing the active tab selects the remaining browser tab and drops the closed view.
    click(cx, "close-1");
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        assert!(!shell.browser.views.contains_key(&first_id));
        assert_eq!(
            shell.browser.selected_by_workspace.get("w1"),
            Some(&WorkTabId::Browser(second_id.clone()))
        );
        assert!(shell.browser.views[&second_id].host_sync.borrow().visible);
    });
}

#[gpui::test]
fn browser_address_bar_back_forward_reload_and_stop_update_state_and_chrome(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = start_page(cx);
    let browser_id = open_browser_in_work_panel(&mut rig, cx);

    // Blank tab opens with address bar focused; typing a domain + Enter navigates.
    cx.simulate_input("docs.rs/tokio");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, cx| {
        let tab = &shell.browser.tabs_by_workspace["w1"][0];
        assert_eq!(tab.url, "https://docs.rs/tokio");
        assert!(tab.loading);
        assert!(!tab.can_back);
        assert_eq!(
            shell.browser.views[&browser_id].address.read(cx).text(),
            "https://docs.rs/tokio"
        );
    });

    // Stop while loading, then navigate to a second URL and verify history flags.
    click(cx, "stop");
    rig.shell.read_with(cx, |shell, _| {
        let tab = &shell.browser.tabs_by_workspace["w1"][0];
        assert!(!tab.loading);
        assert_eq!(
            shell.browser.views[&browser_id]
                .host_sync
                .borrow()
                .stop_count,
            1
        );
    });

    click(cx, "browser-address");
    cx.update(|window, cx| {
        rig.shell.update(cx, |shell, cx| {
            shell.browser.views[&browser_id]
                .address
                .update(cx, |field, cx| field.clear_text(window, cx));
        });
    });
    cx.simulate_input("rust wry");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, _| {
        let tab = &shell.browser.tabs_by_workspace["w1"][0];
        assert_eq!(tab.url, "https://duckduckgo.com/?q=rust+wry");
        assert!(tab.can_back);
        assert!(!tab.can_forward);
    });

    // Back and Forward buttons navigate history and sync the address bar.
    click(cx, "back");
    draw(cx);
    rig.shell.read_with(cx, |shell, cx| {
        let tab = &shell.browser.tabs_by_workspace["w1"][0];
        assert_eq!(tab.url, "https://docs.rs/tokio");
        assert!(!tab.can_back);
        assert!(tab.can_forward);
        assert_eq!(
            shell.browser.views[&browser_id].address.read(cx).text(),
            "https://docs.rs/tokio"
        );
        assert_eq!(
            shell.browser.views[&browser_id]
                .host_sync
                .borrow()
                .back_count,
            1
        );
    });

    click(cx, "forward");
    draw(cx);
    rig.shell.read_with(cx, |shell, cx| {
        let tab = &shell.browser.tabs_by_workspace["w1"][0];
        assert_eq!(tab.url, "https://duckduckgo.com/?q=rust+wry");
        assert!(tab.can_back);
        assert!(!tab.can_forward);
        assert_eq!(
            shell.browser.views[&browser_id].address.read(cx).text(),
            "https://duckduckgo.com/?q=rust+wry"
        );
        assert_eq!(
            shell.browser.views[&browser_id]
                .host_sync
                .borrow()
                .forward_count,
            1
        );
    });

    // Engine title/load events update tab title and finish loading before Reload.
    let events_tx = rig.shell.read_with(cx, |shell, _| {
        shell.browser.views[&browser_id].events_tx.clone()
    });
    events_tx
        .send(BrowserEngineEvent::TitleChanged(
            "Search Results".to_owned(),
        ))
        .expect("events channel open");
    events_tx
        .send(BrowserEngineEvent::LoadFinished(
            "https://duckduckgo.com/?q=rust+wry".to_owned(),
        ))
        .expect("events channel open");
    cx.run_until_parked();
    draw(cx);

    click(cx, "reload");
    rig.shell.read_with(cx, |shell, _| {
        let tab = &shell.browser.tabs_by_workspace["w1"][0];
        assert_eq!(tab.title, "Search Results");
        assert!(tab.loading);
        assert_eq!(
            shell.browser.views[&browser_id]
                .host_sync
                .borrow()
                .reload_count,
            1
        );
    });
}

#[gpui::test]
fn popup_window_open_requests_open_new_work_panel_browser_tab(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    let opener_id = open_browser_in_work_panel(&mut rig, cx);
    let events_tx = rig.shell.read_with(cx, |shell, _| {
        shell.browser.views[&opener_id].events_tx.clone()
    });

    // Unsafe or blank popups are ignored.
    events_tx
        .send(BrowserEngineEvent::OpenTabRequested(
            "javascript:alert(1)".to_owned(),
        ))
        .expect("events channel open");
    events_tx
        .send(BrowserEngineEvent::OpenTabRequested(
            "about:blank".to_owned(),
        ))
        .expect("events channel open");
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(shell.browser.tabs_by_workspace["w1"].len(), 1);
    });

    // Valid HTTP/HTTPS popup opens and activates a new Work panel tab in the same workspace.
    events_tx
        .send(BrowserEngineEvent::OpenTabRequested(
            "https://auth.example.test/login".to_owned(),
        ))
        .expect("events channel open");
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, cx| {
        let tabs = &shell.browser.tabs_by_workspace["w1"];
        assert_eq!(tabs.len(), 2);
        let popup_tab = &tabs[1];
        assert_eq!(popup_tab.url, "https://auth.example.test/login");
        assert_eq!(
            shell.browser.active_browser_id.as_deref(),
            Some(popup_tab.id.as_str())
        );
        assert!(!shell.browser.views[&opener_id].host_sync.borrow().visible);
        assert!(
            shell.browser.views[&popup_tab.id]
                .host_sync
                .borrow()
                .visible
        );
        assert_eq!(
            shell.browser.views[&popup_tab.id].address.read(cx).text(),
            "https://auth.example.test/login"
        );
    });
}

#[gpui::test]
fn browser_webview_storage_uses_isolated_profile_directory_from_temp_home(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("temp home");
    let work_profile = Profile::resolve_with(
        Some(temp.path().to_path_buf()),
        Some("work".to_owned()),
        |_| None,
    )
    .expect("work profile resolves");
    let personal_profile = Profile::resolve_with(
        Some(temp.path().to_path_buf()),
        Some("personal".to_owned()),
        |_| None,
    )
    .expect("personal profile resolves");

    // Without ui_state installed, no fallback to %APPDATA% occurs.
    let (mut rig, cx) = start_page(cx);
    let _ = open_browser_in_work_panel(&mut rig, cx);
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(shell.browser.data_directory, None);
    });

    // Installing a profile isolates WebContext storage under that profile's desktop/browser folder.
    cx.update(|_, cx| {
        ui_state::install(cx, work_profile.clone(), ui_state::UiState::default());
    });
    let expected_work_dir = work_profile.desktop_browser_dir();
    assert_ne!(expected_work_dir, personal_profile.desktop_browser_dir());

    cx.update(|window, cx| {
        rig.shell.update(cx, |shell, cx| {
            shell.open_browser_tab("w1", Some("https://example.com"), window, cx);
        });
    });
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.browser.data_directory.as_ref(),
            Some(&expected_work_dir)
        );
        assert!(expected_work_dir.is_dir());
    });
}

#[gpui::test]
fn add_action_menu_choosing_browser_opens_a_browser_tab(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    let _items = open_and_show(&mut rig, cx);
    while rig.script.next().is_some() {}

    cx.update(|window, cx| {
        rig.shell.update(cx, |shell, cx| {
            shell.work_action(WorkTabsAction::Add, window, cx);
        });
    });
    cx.run_until_parked();
    draw(cx);

    click(cx, "menu-item-1");
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.dialogs.menu.is_none());
        assert!(
            shell.browser.active_browser_id.is_some(),
            "choosing New browser tab opens a browser tab"
        );
    });
}

#[gpui::test]
fn open_close_and_reopen_browser_tabs_stays_consistent(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    rig.shell.update(cx, |shell, cx| {
        shell.model.show_region(Region::WorkPanel);
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);

    let tab_1 = open_browser_in_work_panel(&mut rig, cx);
    click(cx, "close-0");
    cx.run_until_parked();
    draw(cx);

    let tab_2 = open_browser_in_work_panel(&mut rig, cx);
    click(cx, "close-0");
    cx.run_until_parked();
    draw(cx);

    let tab_3 = open_browser_in_work_panel(&mut rig, cx);
    rig.shell.read_with(cx, |shell, _| {
        assert!(!shell.browser.views.contains_key(&tab_1));
        assert!(!shell.browser.views.contains_key(&tab_2));
        assert!(shell.browser.views.contains_key(&tab_3));
        assert_eq!(
            shell.browser.active_browser_id.as_deref(),
            Some(tab_3.as_str())
        );
        assert_eq!(
            shell.browser.selected_by_workspace.get("w1"),
            Some(&WorkTabId::Browser(tab_3))
        );
    });
}

#[test]
fn browser_event_sink_rebinds_to_new_receiver_when_recycled() {
    let (tx1, mut rx1) = unbounded_channel::<BrowserEngineEvent>();
    let (tx2, mut rx2) = unbounded_channel::<BrowserEngineEvent>();
    let sink: BrowserEventSink = Rc::new(RefCell::new(tx1));

    let _ = sink.borrow().send(BrowserEngineEvent::LoadStarted(
        "https://example.com".to_owned(),
    ));
    assert!(matches!(
        rx1.try_recv(),
        Ok(BrowserEngineEvent::LoadStarted(url)) if url == "https://example.com"
    ));

    *sink.borrow_mut() = tx2;
    let _ = sink
        .borrow()
        .send(BrowserEngineEvent::TitleChanged("Rebound".to_owned()));

    assert!(rx1.try_recv().is_err());
    assert!(matches!(
        rx2.try_recv(),
        Ok(BrowserEngineEvent::TitleChanged(title)) if title == "Rebound"
    ));
}

#[test]
fn should_keep_recycled_webview_caps_pool_at_limit() {
    assert!(should_keep_recycled_webview(0));
    assert!(should_keep_recycled_webview(1));
    assert!(!should_keep_recycled_webview(2));
    assert!(!should_keep_recycled_webview(3));
}

#[gpui::test]
fn add_action_menu_choosing_side_question_opens_clean_tab_scoped_to_active_session(
    cx: &mut TestAppContext,
) {
    use massorca_protocol::methods::agents::PackageState;
    use massorca_protocol::methods::chat::RunType;
    use massorca_ui::components::composer::ComposerEvent;

    let (mut rig, cx) = start_page(cx);
    let _items = open_and_show(&mut rig, cx);

    let mut parent = crate::service::fixtures::agent("s1", "w1", 10);
    parent.run = RunType::Chat;
    parent.terminal_id = None;
    parent.title = Some("Auth refactor".to_owned());
    parent.meta.model = Some("claude-sonnet-4-6".to_owned());
    rig.updates
        .send(StoreUpdate::AgentKindsResync(vec![
            crate::service::fixtures::agent_kind("claude", "Claude Code", PackageState::Enabled),
        ]))
        .expect("store listens");
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![parent]))
        .expect("store listens");
    cx.run_until_parked();
    rig.shell.update(cx, |shell, cx| {
        shell.model.open_started_session("s1".to_owned());
        cx.notify();
    });
    cx.run_until_parked();
    while rig.script.next().is_some() {}

    // Open the Work Panel "+" menu and click "New side question" (index 2).
    cx.update(|window, cx| {
        rig.shell.update(cx, |shell, cx| {
            shell.work_action(WorkTabsAction::Add, window, cx);
        });
    });
    cx.run_until_parked();
    draw(cx);

    click(cx, "menu-item-2");
    draw(cx);

    assert!(cx.debug_bounds("work-side-question-sq-1").is_some());
    assert!(cx.debug_bounds("work-side-question-composer").is_some());
    assert!(
        rig.script.next().is_none(),
        "clean side question stays lazy until the user asks a question"
    );

    let (sq_composer, pending_ctx) = rig.shell.read_with(cx, |shell, _| {
        let sq = shell.side_questions.find("sq-1").expect("sq-1 opened");
        assert_eq!(sq.parent_session_id, "s1");
        assert_eq!(sq.excerpt_preview, "");
        assert_eq!(sq.excerpt_speaker, "Auth refactor");
        (
            sq.composer.clone(),
            sq.pending_context
                .clone()
                .expect("clean side question carries read-only context"),
        )
    });
    assert!(
        !pending_ctx.contains("Selected excerpt"),
        "clean side question must not include a fake selected excerpt"
    );

    // Asking a question starts the unlisted read-only session scoped to `s1`.
    sq_composer.update(cx, |composer, cx| {
        composer.set_draft("Summarize the auth boundary", cx);
        cx.emit(ComposerEvent::Send(
            "Summarize the auth boundary".to_owned(),
        ));
    });
    cx.run_until_parked();

    let (start_params, _reply) = find_call(&mut rig.script, |cmd| match cmd {
        Command::Chat(crate::service::ChatCommand::Start { params, reply }) => {
            Some((params, reply))
        }
        _ => None,
    })
    .expect("first question calls agent.chat.start");
    assert_eq!(start_params.side_question_of.as_deref(), Some("s1"));
    assert!(start_params.read_only);
    assert!(start_params.unlisted);
    assert_eq!(
        start_params.prompt.as_deref(),
        Some("Summarize the auth boundary")
    );
}

#[gpui::test]
fn browser_find_in_page_toggles_bar_runs_search_scripts_and_updates_match_counts(
    cx: &mut TestAppContext,
) {
    use crate::model::browser_navigation::BrowserIpcMessage;

    let (mut rig, cx) = start_page(cx);
    let browser_id = open_browser_in_work_panel(&mut rig, cx);

    assert!(cx.debug_bounds("browser-find-bar").is_none());

    // Clicking Find toggles the compact find-in-page bar open and focuses its input.
    click(cx, "find");
    draw(cx);
    assert!(cx.debug_bounds("browser-find-bar").is_some());

    cx.simulate_input("tokio");
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, _| {
        let scripts = &shell.browser.views[&browser_id]
            .host_sync
            .borrow()
            .scripts_run;
        assert!(
            scripts
                .iter()
                .any(|s| s.contains("window.__massorcaBrowser.find(\"tokio\", 0)")),
            "typing in find bar must search in webview"
        );
    });

    // Deliver match count IPC from the webview.
    let events_tx = rig.shell.read_with(cx, |shell, _| {
        shell.browser.views[&browser_id].events_tx.clone()
    });
    events_tx
        .send(BrowserEngineEvent::Ipc(Box::new(
            BrowserIpcMessage::FindResult {
                current: 2,
                total: 5,
            },
        )))
        .expect("events channel open");
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("browser-find-count").is_some());
    rig.shell.read_with(cx, |shell, _| {
        let tab = &shell.browser.tabs_by_workspace["w1"][0];
        assert_eq!((tab.find_match_current, tab.find_match_total), (2, 5));
    });

    // Next and Prev step forward and backward; Close clears highlights and hides the bar.
    click(cx, "browser-find-next");
    click(cx, "browser-find-prev");
    click(cx, "browser-find-close");
    draw(cx);

    assert!(cx.debug_bounds("browser-find-bar").is_none());
    rig.shell.read_with(cx, |shell, _| {
        let scripts = &shell.browser.views[&browser_id]
            .host_sync
            .borrow()
            .scripts_run;
        assert!(
            scripts
                .iter()
                .any(|s| s.contains("window.__massorcaBrowser.find(\"tokio\", 1)"))
        );
        assert!(
            scripts
                .iter()
                .any(|s| s.contains("window.__massorcaBrowser.find(\"tokio\", -1)"))
        );
        assert!(
            scripts
                .iter()
                .any(|s| s.contains("window.__massorcaBrowser.clearFind()"))
        );
    });
}

#[gpui::test]
fn browser_overflow_menu_hides_webview_copies_url_hard_reloads_and_clears_annotations(
    cx: &mut TestAppContext,
) {
    use crate::model::browser_navigation::BrowserMoreAction;
    use massorca_protocol::methods::chat::RunType;
    use massorca_ui::components::composer::{ElementAnnotation, ElementBounds};

    let (mut rig, cx) = start_page(cx);
    let mut session = crate::service::fixtures::agent("s1", "w1", 10);
    session.run = RunType::Chat;
    session.terminal_id = None;
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![session]))
        .expect("store listens");
    cx.run_until_parked();
    rig.shell.update(cx, |shell, cx| {
        shell.model.open_started_session("s1".to_owned());
        cx.notify();
    });
    cx.run_until_parked();

    let browser_id = open_browser_in_work_panel(&mut rig, cx);
    cx.update(|window, cx| {
        rig.shell.update(cx, |shell, cx| {
            shell.browser_action(
                &browser_id,
                BrowserAction::Navigate(
                    massorca_ui::components::browser_chrome::AddressIntent::Open(
                        "https://example.com/app".to_owned(),
                    ),
                ),
                window,
                cx,
            );
        });
    });
    draw(cx);

    // Opening the overflow menu hides the native child WebView behind the placeholder.
    click(cx, "more");
    draw(cx);
    assert!(cx.debug_bounds("browser-placeholder").is_some());
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.browser.views[&browser_id].more_menu.is_some());
        assert!(!shell.browser.views[&browser_id].host_sync.borrow().visible);
    });

    // Clicking "Copy URL" (row 1) writes the active URL to clipboard and closes the menu.
    click(cx, "menu-item-1");
    draw(cx);
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text().map(|s| s.to_owned())),
        Some("https://example.com/app".to_owned())
    );
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.browser.views[&browser_id].more_menu.is_none());
        assert!(shell.browser.views[&browser_id].host_sync.borrow().visible);
    });

    // Hard reload and Clear annotations actions execute against the WebView and active composer.
    cx.update(|window, cx| {
        rig.shell.update(cx, |shell, cx| {
            let composer = shell.session_composer("s1", cx);
            composer.update(cx, |c, cx| {
                c.add_element_annotation(
                    ElementAnnotation {
                        id: 0,
                        tab_id: Some(browser_id.clone().into()),
                        tag: "div".into(),
                        selector: "#banner".into(),
                        element_id: Some("banner".into()),
                        classes: Vec::new(),
                        display_name: "Hero".into(),
                        text_snippet: "Hero".into(),
                        bounds: ElementBounds::default(),
                        page_url: "https://example.com/app".into(),
                        page_title: "App".into(),
                        comment: "Tighten spacing".into(),
                        preview: None,
                    },
                    cx,
                );
            });
            shell.run_browser_more_action(
                &browser_id,
                BrowserMoreAction::ReloadIgnoringCache,
                window,
                cx,
            );
            shell.run_browser_more_action(
                &browser_id,
                BrowserMoreAction::ClearAnnotations,
                window,
                cx,
            );
        });
    });
    cx.run_until_parked();

    rig.shell.read_with(cx, |shell, cx| {
        let scripts = &shell.browser.views[&browser_id]
            .host_sync
            .borrow()
            .scripts_run;
        assert!(
            scripts
                .iter()
                .any(|s| s.contains("window.__massorcaBrowser.reloadIgnoringCache()"))
        );
        assert!(
            scripts
                .iter()
                .any(|s| s.contains("window.__massorcaBrowser.clearAnnotations()"))
        );
        assert!(
            shell.session_composers["s1"]
                .entity
                .read(cx)
                .element_annotations()
                .is_empty()
        );
    });
}

#[gpui::test]
fn browser_element_picker_toggles_and_attaches_annotation_to_active_session_composer(
    cx: &mut TestAppContext,
) {
    use crate::model::browser_navigation::BrowserIpcMessage;
    use massorca_protocol::methods::chat::RunType;

    let (mut rig, cx) = start_page(cx);
    let mut session = crate::service::fixtures::agent("s1", "w1", 10);
    session.run = RunType::Chat;
    session.terminal_id = None;
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![session]))
        .expect("store listens");
    cx.run_until_parked();
    rig.shell.update(cx, |shell, cx| {
        shell.model.open_started_session("s1".to_owned());
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);

    let browser_id = open_browser_in_work_panel(&mut rig, cx);

    // Click the crosshair button to activate element inspection mode.
    click(cx, "grab");
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        let tab = &shell.browser.tabs_by_workspace["w1"][0];
        assert!(tab.picker_active);
        let sync = shell.browser.views[&browser_id].host_sync.borrow();
        assert!(sync.picker_active);
        assert!(
            sync.scripts_run
                .iter()
                .any(|s| s.contains("window.__massorcaBrowser.setPickerActive(true)"))
        );
    });

    // Escape cancellation from the WebView turns inspection mode off.
    let events_tx = rig.shell.read_with(cx, |shell, _| {
        shell.browser.views[&browser_id].events_tx.clone()
    });
    events_tx
        .send(BrowserEngineEvent::Ipc(Box::new(
            BrowserIpcMessage::PickerCancelled,
        )))
        .expect("events channel open");
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        assert!(!shell.browser.tabs_by_workspace["w1"][0].picker_active);
    });

    // Re-activate picker and deliver a submitted DOM element annotation with PNG preview over wry IPC.
    use base64::Engine as _;
    let png_img = image::RgbaImage::from_pixel(120, 40, image::Rgba([66, 133, 244, 255]));
    let mut png_bytes = Vec::new();
    image::DynamicImage::ImageRgba8(png_img)
        .write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .expect("encode png");
    let preview_data_url = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&png_bytes)
    );

    click(cx, "grab");
    draw(cx);
    events_tx
        .send(BrowserEngineEvent::Ipc(Box::new(
            BrowserIpcMessage::ElementAnnotated {
                tag: "svg".to_owned(),
                selector: "div#sI1XGe > div.naW5gc:nth-of-type(1) > svg.ESTs9d".to_owned(),
                element_id: None,
                classes: vec!["ESTs9d".to_owned()],
                display_name: "Google".to_owned(),
                text_snippet: "Google".to_owned(),
                x: 420,
                y: 24,
                width: 272,
                height: 92,
                page_url: "https://www.google.com/".to_owned(),
                page_title: "Google".to_owned(),
                comment: "Change visually to Guugle".to_owned(),
                preview_data_url: Some(preview_data_url),
                preview_width: 120,
                preview_height: 40,
            },
        )))
        .expect("events channel open");
    cx.run_until_parked();
    draw(cx);

    // Picker turns off and the annotation chip with visual preview is attached to active session `s1`'s composer.
    assert!(cx.debug_bounds("composer-annotation-chip-1").is_some());
    rig.shell.read_with(cx, |shell, cx| {
        assert!(!shell.browser.tabs_by_workspace["w1"][0].picker_active);
        let composer = shell.session_composers["s1"].entity.read(cx);
        let anns = composer.element_annotations();
        assert_eq!(anns.len(), 1);
        assert_eq!(anns[0].tab_id.as_deref(), Some(browser_id.as_str()));
        assert_eq!(anns[0].friendly_label(), "Google");
        assert!(!anns[0].chip_label().contains("svg.ESTs9d"));
        assert!(!anns[0].tooltip_text().contains("div#sI1XGe"));
        assert!(anns[0].preview.is_some());
        assert_eq!(
            anns[0].selector,
            "div#sI1XGe > div.naW5gc:nth-of-type(1) > svg.ESTs9d"
        );
        assert_eq!(anns[0].comment, "Change visually to Guugle");
        assert_eq!(anns[0].page_url, "https://www.google.com/");
    });

    // Clicking the chip opens the inline comment editor showing the visual preview (no raw CSS selector).
    click(cx, "composer-annotation-chip-1");
    draw(cx);
    assert!(cx.debug_bounds("composer-annotation-editor").is_some());
    assert!(
        cx.debug_bounds("composer-annotation-editor-preview")
            .is_some()
    );
}

#[gpui::test]
fn browser_control_bridge_publishes_tabs_and_executes_navigate_eval_and_inspect(
    cx: &mut TestAppContext,
) {
    use crate::model::browser_navigation::BrowserIpcMessage;
    use crate::service::BrowserBridgeHandle;
    use massorca_protocol::methods::browser::{BrowserHostCommand, BrowserHostCommandKind};

    let (mut rig, cx) = start_page(cx);
    let (bridge_handle, commands_rx, mut script) = BrowserBridgeHandle::scripted();
    cx.update(|window, cx| {
        rig.shell.update(cx, |shell, cx| {
            shell.attach_browser_bridge(bridge_handle, commands_rx, window, cx);
        });
    });

    let browser_id = open_browser_in_work_panel(&mut rig, cx);
    cx.run_until_parked();

    // Opening a tab publishes it to the bridge.
    let published = script.tabs_rx.borrow().clone();
    assert_eq!(published.len(), 1);
    assert_eq!(published[0].tab_id, browser_id);
    assert!(published[0].active);
    assert_eq!(published[0].workspace_id.as_deref(), Some("w1"));

    // Navigate command updates tab state, address bar, and replies ok.
    script
        .commands_tx
        .send(BrowserHostCommand {
            request_id: "req-nav".to_owned(),
            tab_id: browser_id.clone(),
            command: BrowserHostCommandKind::Navigate {
                url: "https://www.google.com/".to_owned(),
            },
        })
        .expect("send nav");
    cx.run_until_parked();
    draw(cx);

    let nav_reply = script
        .replies_rx
        .try_recv()
        .expect("navigate reply received");
    assert_eq!(nav_reply.request_id, "req-nav");
    assert!(nav_reply.ok);
    assert_eq!(
        nav_reply
            .result
            .as_ref()
            .and_then(|v| v.get("url"))
            .and_then(|v| v.as_str()),
        Some("https://www.google.com/")
    );
    rig.shell.read_with(cx, |shell, cx| {
        assert_eq!(
            shell.browser.views[&browser_id].address.read(cx).text(),
            "https://www.google.com/"
        );
    });

    // Unsafe javascript: navigate is refused cleanly.
    script
        .commands_tx
        .send(BrowserHostCommand {
            request_id: "req-bad-nav".to_owned(),
            tab_id: browser_id.clone(),
            command: BrowserHostCommandKind::Navigate {
                url: "javascript:alert(1)".to_owned(),
            },
        })
        .expect("send bad nav");
    cx.run_until_parked();
    let bad_reply = script.replies_rx.try_recv().expect("bad nav reply");
    assert!(!bad_reply.ok);

    // Eval command runs injected JS helper and resolves when WebView posts HostCommandResult IPC.
    script
        .commands_tx
        .send(BrowserHostCommand {
            request_id: "req-eval".to_owned(),
            tab_id: browser_id.clone(),
            command: BrowserHostCommandKind::Eval {
                script: "document.title = 'Guugle'".to_owned(),
            },
        })
        .expect("send eval");
    cx.run_until_parked();

    let events_tx = rig.shell.read_with(cx, |shell, _| {
        let scripts = &shell.browser.views[&browser_id]
            .host_sync
            .borrow()
            .scripts_run;
        assert!(
            scripts
                .iter()
                .any(|s| s.contains("window.__massorcaBrowser.runAgentEval(\"req-eval\"")),
            "eval script dispatched to WebView"
        );
        shell.browser.views[&browser_id].events_tx.clone()
    });
    events_tx
        .send(BrowserEngineEvent::Ipc(Box::new(
            BrowserIpcMessage::HostCommandResult {
                request_id: "req-eval".to_owned(),
                ok: true,
                result: Some(serde_json::json!({
                    "url": "https://www.google.com/",
                    "value": "Guugle"
                })),
                error: None,
            },
        )))
        .expect("ipc send");
    cx.run_until_parked();

    let eval_reply = script.replies_rx.try_recv().expect("eval reply received");
    assert_eq!(eval_reply.request_id, "req-eval");
    assert!(eval_reply.ok);
    assert_eq!(
        eval_reply
            .result
            .as_ref()
            .and_then(|v| v.get("tab_id"))
            .and_then(|v| v.as_str()),
        Some(browser_id.as_str())
    );
    assert_eq!(
        eval_reply
            .result
            .as_ref()
            .and_then(|v| v.get("value"))
            .and_then(|v| v.as_str()),
        Some("Guugle")
    );

    // Inspect command runs injected inspect helper and resolves cleanly.
    script
        .commands_tx
        .send(BrowserHostCommand {
            request_id: "req-inspect".to_owned(),
            tab_id: browser_id.clone(),
            command: BrowserHostCommandKind::Inspect {
                selector: Some("svg.ESTs9d".to_owned()),
            },
        })
        .expect("send inspect");
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        let scripts = &shell.browser.views[&browser_id]
            .host_sync
            .borrow()
            .scripts_run;
        assert!(scripts.iter().any(|s| {
            s.contains("window.__massorcaBrowser.runAgentInspect(\"req-inspect\", \"svg.ESTs9d\")")
        }));
    });
    events_tx
        .send(BrowserEngineEvent::Ipc(Box::new(
            BrowserIpcMessage::HostCommandResult {
                request_id: "req-inspect".to_owned(),
                ok: true,
                result: Some(serde_json::json!({
                    "url": "https://www.google.com/",
                    "title": "Google",
                    "selector": "svg.ESTs9d",
                    "match_count": 1,
                    "elements": []
                })),
                error: None,
            },
        )))
        .expect("ipc inspect send");
    cx.run_until_parked();
    let inspect_reply = script
        .replies_rx
        .try_recv()
        .expect("inspect reply received");
    assert_eq!(inspect_reply.request_id, "req-inspect");
    assert!(inspect_reply.ok);
}

#[gpui::test]
fn side_question_composer_attaches_files_and_answers_mentions(cx: &mut TestAppContext) {
    use massorca_protocol::methods::agents::PackageState;
    use massorca_protocol::methods::chat::RunType;
    use massorca_ui::components::composer::ComposerEvent;

    let (mut rig, cx) = start_page(cx);
    let _items = open_and_show(&mut rig, cx);

    let mut parent = crate::service::fixtures::agent("s1", "w1", 10);
    parent.run = RunType::Chat;
    parent.terminal_id = None;
    rig.updates
        .send(StoreUpdate::AgentKindsResync(vec![
            crate::service::fixtures::agent_kind("claude", "Claude Code", PackageState::Enabled),
        ]))
        .expect("store listens");
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![parent]))
        .expect("store listens");
    // The workspace lives in a temp folder: sending stages the picked files inside it.
    let workspace_dir = tempfile::tempdir().expect("workspace temp dir");
    let mut w1 = crate::service::fixtures::workspace("w1", "p1", "fix-login", 1);
    w1.path = workspace_dir.path().to_string_lossy().into_owned();
    rig.updates
        .send(StoreUpdate::WorkspaceChanged(w1))
        .expect("store listens");
    rig.updates
        .send(StoreUpdate::FilesOffered(true))
        .expect("store listens");
    rig.updates
        .send(StoreUpdate::FileSearchOffered(true))
        .expect("store listens");
    cx.run_until_parked();
    while rig.script.next().is_some() {}

    rig.shell.update_in(cx, |shell, window, cx| {
        shell.open_side_question(
            "s1",
            "Claude Code".to_owned(),
            "an excerpt".to_owned(),
            window,
            cx,
        );
    });
    cx.run_until_parked();
    draw(cx);
    let sq_composer = rig.shell.read_with(cx, |shell, _| {
        shell
            .side_questions
            .find("sq-1")
            .expect("sq-1 exists")
            .composer
            .clone()
    });
    assert!(
        cx.debug_bounds("composer-attach").is_some(),
        "the side-question composer offers the attach button"
    );

    // A mention query before the first question searches the tab's workspace.
    cx.simulate_input("@notes");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    let searched = find_call(&mut rig.script, |cmd| match cmd {
        Command::Files(crate::service::FileCommand::Search { params, .. }) => {
            Some(params.workspace)
        }
        _ => None,
    });
    assert_eq!(
        searched.as_deref(),
        Some("w1"),
        "a mention in a blank side question searches its workspace"
    );
    while rig.script.next().is_some() {}
    sq_composer.update(cx, |composer, cx| composer.set_draft("", cx));
    cx.run_until_parked();

    // A dropped file becomes an attachment chip and can be removed again.
    let dir = tempfile::tempdir().expect("temp dir");
    let first = dir.path().join("first.txt");
    let second = dir.path().join("second.txt");
    std::fs::write(&first, b"one").expect("write first");
    std::fs::write(&second, b"two").expect("write second");
    sq_composer.update(cx, |_, cx| {
        cx.emit(ComposerEvent::DroppedFiles(vec![
            first.clone(),
            second.clone(),
        ]));
    });
    cx.run_until_parked();
    let chips = sq_composer.read_with(cx, |c, _| {
        c.attachments().iter().map(|a| a.id).collect::<Vec<_>>()
    });
    assert_eq!(chips.len(), 2);
    sq_composer.update(cx, |_, cx| {
        cx.emit(ComposerEvent::RemoveAttachment(chips[1]));
    });
    cx.run_until_parked();
    assert_eq!(sq_composer.read_with(cx, |c, _| c.attachments().len()), 1);

    // The first question starts the chat WITH the staged attachment.
    // The question is only its attachment: no text at all.
    sq_composer.update(cx, |_, cx| {
        cx.emit(ComposerEvent::Send(String::new()));
    });
    cx.run_until_parked();
    let (start_params, staged, start_reply) = find_call(&mut rig.script, |cmd| match cmd {
        Command::Chat(crate::service::ChatCommand::StartWithAttachments {
            params,
            attachments,
            reply,
        }) => Some((params, attachments, reply)),
        _ => None,
    })
    .expect("a first question with attachments starts the chat with them");
    assert_eq!(start_params.side_question_of.as_deref(), Some("s1"));
    assert!(
        start_params
            .wire_prompt
            .as_deref()
            .is_some_and(|wire| wire.ends_with("User question:\n(See the attached files.)")),
        "the context still travels with an attachment-only question: {:?}",
        start_params.wire_prompt
    );
    assert_eq!(staged.len(), 1);
    assert!(staged[0].contains("first"), "staged {staged:?}");
    assert!(
        workspace_dir.path().join(&staged[0]).is_file(),
        "staged inside the workspace: {staged:?}"
    );
    // Until the service answers, the picked file stays on the tab.
    assert_eq!(sq_composer.read_with(cx, |c, _| c.attachments().len()), 1);

    let mut sq_session = crate::service::fixtures::agent("sq-sess-1", "w1", 20);
    sq_session.run = RunType::Chat;
    sq_session.terminal_id = None;
    sq_session.read_only = true;
    sq_session.unlisted = true;
    sq_session.side_question_of = Some("s1".to_owned());
    rig.updates
        .send(StoreUpdate::AgentChanged(Box::new(sq_session.clone())))
        .expect("store listens");
    start_reply.send(Ok(sq_session)).expect("shell waits");
    cx.run_until_parked();
    assert_eq!(sq_composer.read_with(cx, |c, _| c.attachments().len()), 0);
    rig.shell.read_with(cx, |shell, _| {
        let sq = shell.side_questions.find("sq-1").expect("sq-1 exists");
        assert!(sq.attachments.borrow().is_empty());
    });
    while rig.script.next().is_some() {}

    // A resync lists listed sessions only, so the side-question session leaves the store: the tab's workspace
    // still decides where files are staged and searched.
    let mut listed_parent = crate::service::fixtures::agent("s1", "w1", 10);
    listed_parent.run = RunType::Chat;
    listed_parent.terminal_id = None;
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![listed_parent]))
        .expect("store listens");
    cx.run_until_parked();
    while rig.script.next().is_some() {}

    // A follow-up question carries its own attachment over `agent.prompt` and clears it once accepted.
    sq_composer.update(cx, |_, cx| {
        cx.emit(ComposerEvent::DroppedFiles(vec![second.clone()]));
    });
    cx.run_until_parked();
    assert_eq!(sq_composer.read_with(cx, |c, _| c.attachments().len()), 1);
    sq_composer.update(cx, |composer, cx| {
        composer.set_draft("And this one?", cx);
        cx.emit(ComposerEvent::Send("And this one?".to_owned()));
    });
    cx.run_until_parked();
    let (prompt_params, prompt_reply) = find_call(&mut rig.script, |cmd| match cmd {
        Command::AgentPrompt { params, reply } => Some((params, reply)),
        _ => None,
    })
    .expect("the follow-up goes over agent.prompt");
    assert_eq!(prompt_params.session, "sq-sess-1");
    assert_eq!(prompt_params.attachments.len(), 1);
    assert!(prompt_params.attachments[0].path.contains("second"));
    assert!(
        workspace_dir
            .path()
            .join(&prompt_params.attachments[0].path)
            .is_file(),
        "staged inside the workspace, not in the temp fallback: {}",
        prompt_params.attachments[0].path
    );
    let _ = prompt_reply.send(Ok(crate::service::fixtures::base_prompt_receipt()));
    cx.run_until_parked();
    assert_eq!(sq_composer.read_with(cx, |c, _| c.attachments().len()), 0);

    // With a session, a mention query still reaches the workspace's files.
    while rig.script.next().is_some() {}
    sq_composer.update_in(cx, |composer, window, cx| composer.focus(window, cx));
    cx.simulate_input("@notes");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    let searched = find_call(&mut rig.script, |cmd| match cmd {
        Command::Files(crate::service::FileCommand::Search { params, .. }) => {
            Some(params.workspace)
        }
        _ => None,
    });
    assert_eq!(searched.as_deref(), Some("w1"));
}

#[gpui::test]
fn side_question_quote_shows_above_its_composer_and_travels_with_the_next_question(
    cx: &mut TestAppContext,
) {
    use massorca_protocol::methods::agents::PackageState;
    use massorca_protocol::methods::chat::{
        ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatSnapshot, MessageState, RunType,
    };
    use massorca_ui::components::composer::ComposerEvent;

    let (mut rig, cx) = start_page(cx);
    let _items = open_and_show(&mut rig, cx);

    let mut parent = crate::service::fixtures::agent("s1", "w1", 10);
    parent.run = RunType::Chat;
    parent.terminal_id = None;
    rig.updates
        .send(StoreUpdate::AgentKindsResync(vec![
            crate::service::fixtures::agent_kind("claude", "Claude Code", PackageState::Enabled),
        ]))
        .expect("store listens");
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![parent]))
        .expect("store listens");
    cx.run_until_parked();
    while rig.script.next().is_some() {}

    rig.shell.update_in(cx, |shell, window, cx| {
        shell.open_side_question(
            "s1",
            "Claude Code".to_owned(),
            "an excerpt".to_owned(),
            window,
            cx,
        );
    });
    cx.run_until_parked();
    let sq_composer = rig.shell.read_with(cx, |shell, _| {
        shell
            .side_questions
            .find("sq-1")
            .expect("sq-1 exists")
            .composer
            .clone()
    });
    sq_composer.update(cx, |composer, cx| {
        composer.set_draft("What triggers it?", cx);
        cx.emit(ComposerEvent::Send("What triggers it?".to_owned()));
    });
    cx.run_until_parked();
    let (_, start_reply) = find_call(&mut rig.script, |cmd| match cmd {
        Command::Chat(crate::service::ChatCommand::Start { params, reply }) => {
            Some((params, reply))
        }
        _ => None,
    })
    .expect("the first question starts the chat");
    let mut sq_session = crate::service::fixtures::agent("sq-sess-1", "w1", 20);
    sq_session.run = RunType::Chat;
    sq_session.terminal_id = None;
    sq_session.read_only = true;
    sq_session.unlisted = true;
    sq_session.side_question_of = Some("s1".to_owned());
    rig.updates
        .send(StoreUpdate::AgentChanged(Box::new(sq_session.clone())))
        .expect("store listens");
    start_reply.send(Ok(sq_session)).expect("shell waits");
    rig.updates
        .send(StoreUpdate::Chat {
            session: "sq-sess-1".to_owned(),
            event: ChatEvent::Snapshot(Box::new(ChatSnapshot {
                cursor: ChatCursor {
                    seq: 2,
                    ..crate::service::fixtures::base_chat_cursor()
                },
                items: vec![
                    ChatItem {
                        id: "sq-u1".to_owned(),
                        position: 1,
                        seq: 1,
                        body: ChatItemBody::UserMessage {
                            text: "What triggers it?".to_owned(),
                            reply_to: None,
                            annotations: Vec::new(),
                        },
                        ..crate::service::fixtures::base_chat_item()
                    },
                    ChatItem {
                        id: "sq-a1".to_owned(),
                        position: 2,
                        seq: 2,
                        body: ChatItemBody::AssistantMessage {
                            text: "Submitting a prompt triggers it.".to_owned(),
                            state: MessageState::Completed,
                        },
                        ..crate::service::fixtures::base_chat_item()
                    },
                ],
                ..crate::service::fixtures::base_chat_snapshot()
            })),
        })
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);
    while rig.script.next().is_some() {}
    assert!(cx.debug_bounds("work-side-question-replying").is_none());

    // Quoting the answer shows the card above the side-question composer.
    let reply = cx
        .debug_bounds("icon-button:transcript-reply-sq-a1")
        .expect("the answer offers Reply");
    cx.simulate_click(reply.center(), Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("work-side-question-replying").is_some());
    assert!(
        cx.debug_bounds("work-side-question-reply-preview")
            .is_some()
    );

    // Clicking the card jumps to the quoted message once: the request is not kept for a later frame.
    let jump = cx
        .debug_bounds("work-side-question-reply-jump")
        .expect("the card jumps to its message");
    cx.simulate_click(jump.center(), Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("transcript-row-highlighted-sq-a1")
            .is_some(),
        "clicking the card highlights the quoted message"
    );
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        let sq = shell.side_questions.find("sq-1").expect("sq-1 exists");
        assert!(sq.reply.is_some());
        assert!(
            sq.jump_request_for_test().is_none(),
            "a delivered jump is dropped so re-showing the tab does not scroll again"
        );
    });

    // Cancel removes it; quoting again brings it back.
    let cancel = cx
        .debug_bounds("icon-button:work-side-question-reply-cancel")
        .expect("the card has a cancel button");
    cx.simulate_click(cancel.center(), Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("work-side-question-replying").is_none());
    let reply = cx
        .debug_bounds("icon-button:transcript-reply-sq-a1")
        .expect("the answer offers Reply");
    cx.simulate_click(reply.center(), Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("work-side-question-replying").is_some());

    // The next question carries the quote, and the card leaves once the service accepts it.
    sq_composer.update(cx, |composer, cx| {
        composer.set_draft("Why?", cx);
        cx.emit(ComposerEvent::Send("Why?".to_owned()));
    });
    cx.run_until_parked();
    let (prompt_params, prompt_reply) = find_call(&mut rig.script, |cmd| match cmd {
        Command::AgentPrompt { params, reply } => Some((params, reply)),
        _ => None,
    })
    .expect("the follow-up goes over agent.prompt");
    assert_eq!(prompt_params.session, "sq-sess-1");
    let quoted = prompt_params.reply_to.expect("the quote travels");
    assert_eq!(quoted.item_id, "sq-a1");
    assert_eq!(quoted.preview, "Submitting a prompt triggers it.");
    draw(cx);
    assert!(
        cx.debug_bounds("work-side-question-replying").is_some(),
        "the card stays until the prompt is accepted"
    );
    let _ = prompt_reply.send(Ok(crate::service::fixtures::base_prompt_receipt()));
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("work-side-question-replying").is_none());
}

#[gpui::test]
fn edit_on_a_side_questions_queued_message_brings_it_back_to_the_tabs_composer(
    cx: &mut TestAppContext,
) {
    use massorca_protocol::methods::agents::{AgentQueueList, PackageState, QueuedPrompt};
    use massorca_protocol::methods::chat::RunType;

    let (mut rig, cx) = start_page(cx);
    let _items = open_and_show(&mut rig, cx);
    let mut parent = crate::service::fixtures::agent("s1", "w1", 10);
    parent.run = RunType::Chat;
    parent.terminal_id = None;
    let mut asked = crate::service::fixtures::agent("sq-sess-1", "w1", 20);
    asked.run = RunType::Chat;
    asked.terminal_id = None;
    asked.read_only = true;
    asked.unlisted = true;
    asked.side_question_of = Some("s1".to_owned());
    let workspace_dir = tempfile::tempdir().expect("workspace temp dir");
    std::fs::write(workspace_dir.path().join("notes.txt"), b"x").expect("a file");
    let mut w1 = crate::service::fixtures::workspace("w1", "p1", "fix-login", 1);
    w1.path = workspace_dir.path().to_string_lossy().into_owned();
    let queued = QueuedPrompt {
        attachments: vec!["notes.txt".to_owned()],
        ..crate::service::fixtures::queued("q1", "sq-sess-1", 1)
    };
    for update in [
        StoreUpdate::AgentKindsResync(vec![crate::service::fixtures::agent_kind(
            "claude",
            "Claude Code",
            PackageState::Enabled,
        )]),
        StoreUpdate::AgentsResync(vec![parent]),
        StoreUpdate::AgentChanged(Box::new(asked)),
        StoreUpdate::WorkspaceChanged(w1),
        StoreUpdate::AgentQueuesResync(Some(vec![AgentQueueList {
            session: "sq-sess-1".to_owned(),
            items: vec![queued.clone()],
        }])),
    ] {
        rig.updates.send(update).expect("store listens");
    }
    cx.run_until_parked();
    rig.shell.update_in(cx, |shell, window, cx| {
        shell.open_side_question(
            "s1",
            "Claude Code".to_owned(),
            "an excerpt".to_owned(),
            window,
            cx,
        );
    });
    cx.run_until_parked();
    // The tab's chat has started: it names its session.
    rig.shell.update(cx, |shell, cx| {
        let sq = shell
            .side_questions
            .sessions
            .iter_mut()
            .find(|sq| sq.tab_id == "sq-1")
            .expect("sq-1 exists");
        sq.session_id = Some("sq-sess-1".to_owned());
        sq.starting = false;
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);
    while rig.script.next().is_some() {}
    let (composer, dock) = rig.shell.read_with(cx, |shell, _| {
        let sq = shell.side_questions.find("sq-1").expect("sq-1 exists");
        (sq.composer.clone(), sq.dock.clone())
    });
    assert!(dock.read_with(cx, |dock, _| dock.edits_in_composer()));
    composer.update(cx, |composer, cx| composer.set_draft("and also", cx));

    dock.update_in(cx, |dock, window, cx| {
        dock.request_edit(crate::model::agent_queue::row_id("q1"), window, cx);
    });
    cx.run_until_parked();
    let reply = find_call(&mut rig.script, |cmd| match cmd {
        Command::AgentQueue(crate::service::QueueCommand::Remove { id, reply }) => {
            Some((id, reply))
        }
        _ => None,
    });
    let (id, reply) = reply.expect("Edit takes the question out of the queue");
    assert_eq!(id, "q1");
    assert_eq!(
        composer.read_with(cx, |composer, cx| composer.draft(cx)),
        "and also"
    );
    reply.send(Ok(queued)).expect("the shell waits");
    cx.run_until_parked();
    draw(cx);

    assert_eq!(
        composer.read_with(cx, |composer, cx| composer.draft(cx)),
        "and also\n\nprompt q1"
    );
    let chips: Vec<String> = composer.read_with(cx, |composer, _| {
        composer
            .attachments()
            .iter()
            .map(|chip| chip.name.to_string())
            .collect()
    });
    assert_eq!(chips, ["notes.txt"]);
    rig.shell.read_with(cx, |shell, _| {
        let sq = shell.side_questions.find("sq-1").expect("sq-1 exists");
        assert_eq!(
            sq.attachments.borrow().items().len(),
            1,
            "in the tab's own bucket"
        );
        assert!(
            !shell.session_composers.contains_key("sq-sess-1"),
            "no session composer is made for a side question"
        );
    });
}
