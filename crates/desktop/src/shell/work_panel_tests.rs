//! The Work panel on a scripted service: its strip and panes for the selected workspace, the calls
//! they make, and the attach streams they follow. Each call is answered by hand, and no window
//! opens.

use std::{cell::RefCell, rc::Rc, time::Instant};

use gpui::{Modifiers, TestAppContext, VisualTestContext, px};
use massorca_client::AttachUpdate;
use massorca_profile::Profile;
use massorca_protocol::methods::browser::{
    BrowserCloseParams, BrowserClosed, BrowserList, BrowserSwitchParams, BrowserTab,
};
use massorca_protocol::methods::files::{
    FileDiffTarget, FileRead, FileReadParams, FileTab, FileTabKind,
};
use massorca_protocol::methods::git::diff::{DiffTarget, GitDiffFile, GitDiffFileParams};
use massorca_protocol::methods::terminals::{
    AttachMode, Terminal, TerminalAttachParams, TerminalCreateParams, TerminalExit, TerminalState,
};
use massorca_ui::components::browser_chrome::BrowserAction;
use massorca_ui::components::toast::{ToastKind, ToastSpec, Toasts};
use massorca_ui::components::work_panel_tabs::WorkTabsAction;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;

use super::service_tests::{Rig, click, connected, draw, rig};
use super::work_panel::{
    BrowserEngineEvent, BrowserEventSink, PANE_WAIT_FRAMES, should_keep_recycled_webview,
};
use super::*;
use crate::model::work_panel::{
    LogicalRect, NEW_TERMINAL_COLS, NEW_TERMINAL_ROWS, WorkTabId, rects_overlap,
    scale_rect_to_physical,
};
use crate::service::{
    BrowserCommand, Command, ConnectionState, FileCommand, Refusal, Script, StoreUpdate, StreamEnd,
    TerminalCommand, TerminalStreamItem, TerminalWrite,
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
            shell.work_action(WorkTabsAction::Add, window, cx)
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
            shell.work_action(WorkTabsAction::Add, window, cx)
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

fn browser_switch_call(
    script: &mut Script,
) -> Option<(
    BrowserSwitchParams,
    oneshot::Sender<Result<BrowserTab, Refusal>>,
)> {
    find_call(script, |command| match command {
        Command::Browser(BrowserCommand::Switch { params, reply }) => Some((params, reply)),
        _ => None,
    })
}

fn browser_close_call(
    script: &mut Script,
) -> Option<(
    BrowserCloseParams,
    oneshot::Sender<Result<BrowserClosed, Refusal>>,
)> {
    find_call(script, |command| match command {
        Command::Browser(BrowserCommand::Close { params, reply }) => Some((params, reply)),
        _ => None,
    })
}

fn file_read_call(
    script: &mut Script,
) -> Option<(FileReadParams, oneshot::Sender<Result<FileRead, Refusal>>)> {
    find_call(script, |command| match command {
        Command::Files(FileCommand::Read { params, reply }) => Some((params, reply)),
        _ => None,
    })
}

fn git_diff_file_call(
    script: &mut Script,
) -> Option<(
    GitDiffFileParams,
    oneshot::Sender<Result<GitDiffFile, Refusal>>,
)> {
    find_call(script, |command| match command {
        Command::GitDiffFile { params, reply } => Some((params, reply)),
        _ => None,
    })
}

#[gpui::test]
fn service_browser_tabs_sync_open_switch_close_and_preview_badge_in_work_panel(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = start_page(cx);
    rig.updates
        .send(StoreUpdate::BrowserTabsOffered(true))
        .expect("the store listens");
    let preview_tab = BrowserTab {
        id: "btab-1".to_owned(),
        workspace_id: "w1".to_owned(),
        url: "http://fix-login.orca.localhost:5173/".to_owned(),
        title: Some("App Preview".to_owned()),
        active: true,
        preview: true,
        target_url: Some("http://localhost:5173/".to_owned()),
        preview_host: Some("fix-login.orca.localhost".to_owned()),
        source_path: None,
        created_at_ms: 1,
        updated_at_ms: 1,
    };
    rig.updates
        .send(StoreUpdate::BrowserTabChanged(preview_tab.clone()))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("work-tab-0").is_some());
    assert!(cx.debug_bounds("browser-preview-badge").is_some());
    assert!(cx.debug_bounds("browser-webview-host").is_some());
    rig.shell.read_with(cx, |shell, cx| {
        assert!(shell.model().region_visible(Region::WorkPanel));
        assert_eq!(shell.browser.active_browser_id.as_deref(), Some("btab-1"));
        assert_eq!(
            shell.browser.views["btab-1"].address.read(cx).text(),
            "http://fix-login.orca.localhost:5173/"
        );
    });

    // A second tab becomes active via browser.tabs_changed list sync.
    let second_tab = BrowserTab {
        id: "btab-2".to_owned(),
        workspace_id: "w1".to_owned(),
        url: "https://example.com/docs".to_owned(),
        title: Some("Docs".to_owned()),
        active: true,
        preview: false,
        target_url: None,
        preview_host: None,
        source_path: None,
        created_at_ms: 2,
        updated_at_ms: 2,
    };
    let mut first_inactive = preview_tab;
    first_inactive.active = false;
    rig.updates
        .send(StoreUpdate::BrowserTabsWorkspace {
            workspace_id: "w1".to_owned(),
            list: BrowserList {
                tabs: vec![first_inactive, second_tab],
                active_tab_id: Some("btab-2".to_owned()),
            },
        })
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(shell.browser.active_browser_id.as_deref(), Some("btab-2"));
        assert!(!shell.browser.views["btab-1"].host_sync.borrow().visible);
        assert!(shell.browser.views["btab-2"].host_sync.borrow().visible);
    });
    assert!(cx.debug_bounds("browser-preview-badge").is_none());

    // Clicking tab 0 sends browser.switch to the service and brings back the preview badge.
    click(cx, "work-tab-0");
    let (switch_params, switch_reply) =
        browser_switch_call(&mut rig.script).expect("browser.switch call");
    assert_eq!(switch_params.tab, "btab-1");
    assert_eq!(switch_params.workspace.as_deref(), Some("w1"));
    let _ = switch_reply;
    draw(cx);
    assert!(cx.debug_bounds("browser-preview-badge").is_some());

    // Closing tab 0 sends browser.close and removes it cleanly.
    click(cx, "close-0");
    let (close_params, close_reply) =
        browser_close_call(&mut rig.script).expect("browser.close call");
    assert_eq!(close_params.tab, "btab-1");
    let _ = close_reply.send(Ok(BrowserClosed {
        tab_id: "btab-1".to_owned(),
        workspace_id: "w1".to_owned(),
        active_tab_id: Some("btab-2".to_owned()),
    }));
    cx.run_until_parked();
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        assert!(!shell.browser.views.contains_key("btab-1"));
        assert_eq!(shell.browser.active_browser_id.as_deref(), Some("btab-2"));
    });
}

#[gpui::test]
fn service_file_open_and_diff_tabs_sync_and_render_in_work_panel(cx: &mut TestAppContext) {
    use base64::Engine as _;

    let (mut rig, cx) = start_page(cx);
    rig.updates
        .send(StoreUpdate::BrowserTabsOffered(true))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::FileTabsOffered(true))
        .expect("the store listens");

    let file_tab = FileTab {
        id: "ftab-1".to_owned(),
        workspace_id: "w1".to_owned(),
        kind: FileTabKind::File,
        path: "README.md".to_owned(),
        title: Some("README.md".to_owned()),
        preview: false,
        focus: true,
        active: true,
        diff_target: None,
        browser_tab_id: None,
        preview_url: None,
        created_at_ms: 1,
        updated_at_ms: 1,
    };
    rig.updates
        .send(StoreUpdate::FileTabChanged(file_tab))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);

    let (read_params, read_reply) = file_read_call(&mut rig.script).expect("file.read call");
    assert_eq!(read_params.workspace, "w1");
    assert_eq!(read_params.path, "README.md");
    read_reply
        .send(Ok(FileRead {
            path: "README.md".to_owned(),
            size: 12,
            offset: 0,
            content_base64: Some(
                base64::engine::general_purpose::STANDARD.encode(b"# Hello\nline"),
            ),
            binary: false,
            too_large: false,
        }))
        .expect("file tab waits");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("work-file-header").is_some());
    assert!(cx.debug_bounds("work-file-content").is_some());

    // Open a diff tab with --staged --preview and focus.
    let diff_tab = FileTab {
        id: "ftab-2".to_owned(),
        workspace_id: "w1".to_owned(),
        kind: FileTabKind::Diff,
        path: "src/lib.rs".to_owned(),
        title: Some("lib.rs".to_owned()),
        preview: true,
        focus: true,
        active: true,
        diff_target: Some(FileDiffTarget::Staged),
        browser_tab_id: None,
        preview_url: None,
        created_at_ms: 2,
        updated_at_ms: 2,
    };
    rig.updates
        .send(StoreUpdate::FileTabChanged(diff_tab))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);

    let (diff_params, diff_reply) =
        git_diff_file_call(&mut rig.script).expect("git.diff_file call");
    assert_eq!(diff_params.workspace, "w1");
    assert_eq!(diff_params.path, "src/lib.rs");
    assert_eq!(diff_params.target, DiffTarget::Staged);
    diff_reply
        .send(Ok(GitDiffFile {
            path: "src/lib.rs".to_owned(),
            binary: false,
            old_size: Some(10),
            new_size: Some(20),
            patch: Some("@@ -1,1 +1,1 @@\n-old\n+new\n".to_owned()),
            truncated: false,
            submodule: None,
        }))
        .expect("diff tab waits");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("work-diff-content").is_some());

    // HTML file.open --preview links to a browser preview tab and opens it in the Work panel.
    let html_browser = BrowserTab {
        id: "btab-html".to_owned(),
        workspace_id: "w1".to_owned(),
        url: "file:///tmp/out/report.html".to_owned(),
        title: Some("report.html".to_owned()),
        active: true,
        preview: true,
        target_url: None,
        preview_host: None,
        source_path: Some("out/report.html".to_owned()),
        created_at_ms: 3,
        updated_at_ms: 3,
    };
    let html_file = FileTab {
        id: "ftab-3".to_owned(),
        workspace_id: "w1".to_owned(),
        kind: FileTabKind::File,
        path: "out/report.html".to_owned(),
        title: Some("report.html".to_owned()),
        preview: true,
        focus: true,
        active: true,
        diff_target: None,
        browser_tab_id: Some("btab-html".to_owned()),
        preview_url: Some("file:///tmp/out/report.html".to_owned()),
        created_at_ms: 3,
        updated_at_ms: 3,
    };
    rig.updates
        .send(StoreUpdate::BrowserTabChanged(html_browser))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::FileTabChanged(html_file))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("browser-preview-badge").is_some());
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.browser.active_browser_id.as_deref(),
            Some("btab-html")
        );
    });
}

fn browser_open_call(script: &mut Script) -> Option<oneshot::Sender<Result<BrowserTab, Refusal>>> {
    find_call(script, |command| match command {
        Command::Browser(BrowserCommand::Open { reply, .. }) => Some(reply),
        _ => None,
    })
}

#[gpui::test]
fn open_close_and_reopen_browser_tabs_with_service_sync_stays_consistent(cx: &mut TestAppContext) {
    let (mut rig, cx) = start_page(cx);
    rig.updates
        .send(StoreUpdate::BrowserTabsOffered(true))
        .expect("the store listens");
    rig.shell.update(cx, |shell, cx| {
        shell.model.show_region(Region::WorkPanel);
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);

    // 1. Open first browser tab and promote it via browser.open reply.
    click(cx, "New browser tab");
    draw(cx);
    let open_reply_1 = browser_open_call(&mut rig.script).expect("first browser.open call");
    let _ = open_reply_1.send(Ok(BrowserTab {
        id: "btab-cycle-1".to_owned(),
        workspace_id: "w1".to_owned(),
        url: "https://example.com/1".to_owned(),
        title: Some("Cycle 1".to_owned()),
        active: true,
        preview: false,
        target_url: None,
        preview_host: None,
        source_path: None,
        created_at_ms: 10,
        updated_at_ms: 10,
    }));
    cx.run_until_parked();
    draw(cx);

    // 2. Close it while service browser.close is in flight, then immediately open a new tab.
    click(cx, "close-0");
    let (close_params_1, close_reply_1) =
        browser_close_call(&mut rig.script).expect("first browser.close call");
    assert_eq!(close_params_1.tab, "btab-cycle-1");
    let _ = close_reply_1.send(Ok(BrowserClosed {
        tab_id: "btab-cycle-1".to_owned(),
        workspace_id: "w1".to_owned(),
        active_tab_id: None,
    }));
    cx.run_until_parked();
    draw(cx);

    click(cx, "New browser tab");
    draw(cx);
    let open_reply_2 = browser_open_call(&mut rig.script).expect("second browser.open call");
    let _ = open_reply_2.send(Ok(BrowserTab {
        id: "btab-cycle-2".to_owned(),
        workspace_id: "w1".to_owned(),
        url: "https://example.com/2".to_owned(),
        title: Some("Cycle 2".to_owned()),
        active: true,
        preview: false,
        target_url: None,
        preview_host: None,
        source_path: None,
        created_at_ms: 20,
        updated_at_ms: 20,
    }));
    cx.run_until_parked();
    draw(cx);

    // 3. Repeat close + reopen once more and verify views/selection converge cleanly.
    click(cx, "close-0");
    let (close_params_2, close_reply_2) =
        browser_close_call(&mut rig.script).expect("second browser.close call");
    assert_eq!(close_params_2.tab, "btab-cycle-2");
    let _ = close_reply_2.send(Ok(BrowserClosed {
        tab_id: "btab-cycle-2".to_owned(),
        workspace_id: "w1".to_owned(),
        active_tab_id: None,
    }));
    cx.run_until_parked();
    draw(cx);

    let tab_3 = open_browser_in_work_panel(&mut rig, cx);
    let open_reply_3 = browser_open_call(&mut rig.script).expect("third browser.open call");
    let _ = open_reply_3.send(Ok(BrowserTab {
        id: "btab-cycle-3".to_owned(),
        workspace_id: "w1".to_owned(),
        url: "https://example.com/3".to_owned(),
        title: Some("Cycle 3".to_owned()),
        active: true,
        preview: false,
        target_url: None,
        preview_host: None,
        source_path: None,
        created_at_ms: 30,
        updated_at_ms: 30,
    }));
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, _| {
        assert!(!tab_3.is_empty());
        assert!(!shell.browser.views.contains_key("btab-cycle-1"));
        assert!(!shell.browser.views.contains_key("btab-cycle-2"));
        assert!(shell.browser.views.contains_key("btab-cycle-3"));
        assert_eq!(
            shell.browser.active_browser_id.as_deref(),
            Some("btab-cycle-3")
        );
        assert_eq!(
            shell.browser.selected_by_workspace.get("w1"),
            Some(&WorkTabId::Browser("btab-cycle-3".to_owned()))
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
