//! A session row's menu (A97): the rows it offers, and what Stop, Copy path, Reveal in Work panel and Delete session…
//! reach. The scripted service of the composer tests stands in for the service.

use super::session_view_tests::{Rig, draw, session_rig, setup, stop_call};
use super::workspace_dialogs::MenuTarget;
use crate::model::regions::Region;
use crate::model::session_delete::SessionDeleteStage;
use crate::model::session_menu::{SessionMenuId, SessionMenuRow};
use crate::service::Script;
use crate::service::fixtures::{agent, agent_kind};
use crate::service::{Command, ForgetSessionParams, Refusal, StoreUpdate};
use gpui::{TestAppContext, VisualTestContext};
use massorca_protocol::methods::agents::{AgentKind, AgentSession, PackageState};
use massorca_protocol::methods::terminals::TerminalState;
use tokio::sync::oneshot;

type ForgetCall = (
    ForgetSessionParams,
    oneshot::Sender<Result<AgentSession, Refusal>>,
);

fn kinds() -> Vec<AgentKind> {
    vec![agent_kind("claude", "Claude Code", PackageState::Enabled)]
}

/// Session s1 in w1, running, with its terminal.
fn running_s1() -> AgentSession {
    let mut session = agent("s1", "w1", 10);
    session.terminal_id = Some("t1".to_owned());
    session
}

/// Session s1 in w1 after its run has ended; its terminal stays.
fn ended_s1() -> AgentSession {
    let mut session = running_s1();
    session.execution.state = TerminalState::Exited;
    session
}

/// Tells the store that the service offers `agent-archive/1`, as a connect does.
fn offer_archive(rig: &Rig, cx: &mut VisualTestContext) {
    rig.updates
        .send(StoreUpdate::AgentArchiveOffered(true))
        .expect("the store listens");
    cx.run_until_parked();
}

/// Opens the menu of the row of `session` (None for a workspace with no session) and returns the rows it offers.
fn open_menu(
    rig: &Rig,
    cx: &mut VisualTestContext,
    session: Option<&str>,
    local: bool,
) -> Vec<SessionMenuRow> {
    let session = session.map(str::to_owned);
    rig.shell.update_in(cx, |shell, window, cx| {
        shell.open_session_menu(session, "w1".to_owned(), local, window, cx);
    });
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        match shell.dialogs.menu.as_ref().map(|menu| &menu.target) {
            Some(MenuTarget::Session { rows, .. }) => rows.clone(),
            _ => panic!("the session menu is not open"),
        }
    })
}

fn item(id: SessionMenuId) -> SessionMenuRow {
    SessionMenuRow::Item(id)
}

fn forget_call(script: &mut Script) -> Option<ForgetCall> {
    while let Some(command) = script.next() {
        if let Command::AgentForget { params, reply } = command {
            return Some((params, reply));
        }
    }
    None
}

fn delete_title(rig: &Rig, cx: &mut VisualTestContext) -> Option<String> {
    rig.shell.read_with(cx, |shell, _| {
        shell
            .dialogs
            .delete_session
            .as_ref()
            .map(|flow| flow.copy().title)
    })
}

#[gpui::test]
fn a_running_session_offers_stop_copy_open_folder_and_reveal(cx: &mut TestAppContext) {
    setup(cx);
    let (rig, cx) = session_rig(cx, kinds(), vec![running_s1()]);
    assert_eq!(
        open_menu(&rig, cx, Some("s1"), true),
        [
            item(SessionMenuId::Stop),
            item(SessionMenuId::CopyPath),
            item(SessionMenuId::OpenFolder),
            item(SessionMenuId::RevealInWorkPanel),
        ]
    );
}

#[gpui::test]
fn an_ended_session_offers_no_stop(cx: &mut TestAppContext) {
    setup(cx);
    let (rig, cx) = session_rig(cx, kinds(), vec![ended_s1()]);
    assert_eq!(
        open_menu(&rig, cx, Some("s1"), true),
        [
            item(SessionMenuId::CopyPath),
            item(SessionMenuId::OpenFolder),
            item(SessionMenuId::RevealInWorkPanel),
        ]
    );
}

#[gpui::test]
fn a_session_on_another_host_offers_no_open_folder(cx: &mut TestAppContext) {
    setup(cx);
    let (rig, cx) = session_rig(cx, kinds(), vec![running_s1()]);
    assert_eq!(
        open_menu(&rig, cx, Some("s1"), false),
        [
            item(SessionMenuId::Stop),
            item(SessionMenuId::CopyPath),
            item(SessionMenuId::RevealInWorkPanel),
        ]
    );
}

#[gpui::test]
fn a_workspace_without_a_session_offers_only_the_folder_rows(cx: &mut TestAppContext) {
    setup(cx);
    let (rig, cx) = session_rig(cx, kinds(), vec![]);
    assert_eq!(
        open_menu(&rig, cx, None, true),
        [
            item(SessionMenuId::CopyPath),
            item(SessionMenuId::OpenFolder)
        ]
    );
}

#[gpui::test]
fn an_ended_session_offers_delete_after_a_divider_once_the_service_offers_it(
    cx: &mut TestAppContext,
) {
    setup(cx);
    let (rig, cx) = session_rig(cx, kinds(), vec![ended_s1()]);
    offer_archive(&rig, cx);
    assert_eq!(
        open_menu(&rig, cx, Some("s1"), true),
        [
            item(SessionMenuId::CopyPath),
            item(SessionMenuId::OpenFolder),
            item(SessionMenuId::RevealInWorkPanel),
            item(SessionMenuId::Rename),
            item(SessionMenuId::Archive),
            SessionMenuRow::Divider,
            item(SessionMenuId::Delete),
        ]
    );
}

#[gpui::test]
fn a_running_session_offers_delete_after_a_divider_once_the_service_offers_it(
    cx: &mut TestAppContext,
) {
    setup(cx);
    let (rig, cx) = session_rig(cx, kinds(), vec![running_s1()]);
    offer_archive(&rig, cx);
    assert_eq!(
        open_menu(&rig, cx, Some("s1"), true),
        [
            item(SessionMenuId::Stop),
            item(SessionMenuId::CopyPath),
            item(SessionMenuId::OpenFolder),
            item(SessionMenuId::RevealInWorkPanel),
            item(SessionMenuId::Rename),
            SessionMenuRow::Divider,
            item(SessionMenuId::Delete),
        ]
    );
}

#[gpui::test]
fn confirm_on_a_running_session_sends_stop_if_running(cx: &mut TestAppContext) {
    setup(cx);
    let (mut rig, cx) = session_rig(cx, kinds(), vec![running_s1()]);
    offer_archive(&rig, cx);
    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(Some("s1"), "w1", SessionMenuId::Delete, cx);
    });
    let copy = rig.shell.read_with(cx, |shell, _| {
        shell
            .dialogs
            .delete_session
            .as_ref()
            .expect("the delete confirm is open")
            .copy()
    });
    assert!(copy.body.contains("stops the active session"));
    assert_eq!(copy.action, "Stop and delete session");

    rig.shell
        .update(cx, |shell, cx| shell.confirm_session_delete(cx));
    cx.run_until_parked();
    let (params, reply) = forget_call(&mut rig.script).expect("a forget call");
    assert_eq!(
        params,
        ForgetSessionParams {
            session: "s1".to_owned(),
            remove_workspace: false,
            force: false,
            stop_if_running: true,
        }
    );
    reply.send(Ok(ended_s1())).expect("the shell listens");
    cx.run_until_parked();
    assert_eq!(delete_title(&rig, cx), None);
}

#[gpui::test]
fn stop_sends_agent_stop_for_the_session(cx: &mut TestAppContext) {
    setup(cx);
    let (mut rig, cx) = session_rig(cx, kinds(), vec![running_s1()]);
    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(Some("s1"), "w1", SessionMenuId::Stop, cx);
    });
    cx.run_until_parked();
    let (session, _reply) = stop_call(&mut rig.script).expect("a stop call");
    assert_eq!(session, "s1");
}

#[gpui::test]
fn copy_path_writes_the_workspace_folder_to_the_clipboard(cx: &mut TestAppContext) {
    setup(cx);
    let (rig, cx) = session_rig(cx, kinds(), vec![running_s1()]);
    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(Some("s1"), "w1", SessionMenuId::CopyPath, cx);
    });
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("/repos/fix-login"));
}

#[gpui::test]
fn reveal_shows_the_work_panel_with_the_session_terminal(cx: &mut TestAppContext) {
    setup(cx);
    let (rig, cx) = session_rig(cx, kinds(), vec![running_s1()]);
    rig.shell.update(cx, |shell, _| {
        if shell.model.region_visible(Region::WorkPanel) {
            shell.model.toggle_region(Region::WorkPanel);
        }
    });
    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(Some("s1"), "w1", SessionMenuId::RevealInWorkPanel, cx);
    });
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.model.region_visible(Region::WorkPanel));
    });
    draw(cx);
}

#[gpui::test]
fn delete_opens_the_confirm_and_sends_nothing_until_confirmed(cx: &mut TestAppContext) {
    setup(cx);
    let (mut rig, cx) = session_rig(cx, kinds(), vec![ended_s1()]);
    offer_archive(&rig, cx);
    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(Some("s1"), "w1", SessionMenuId::Delete, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        delete_title(&rig, cx).as_deref(),
        Some("Delete session feat/fix-login?")
    );
    assert!(
        forget_call(&mut rig.script).is_none(),
        "nothing is sent before the confirm"
    );
}

#[gpui::test]
fn cancel_closes_the_confirm_and_sends_nothing(cx: &mut TestAppContext) {
    setup(cx);
    let (mut rig, cx) = session_rig(cx, kinds(), vec![ended_s1()]);
    offer_archive(&rig, cx);
    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(Some("s1"), "w1", SessionMenuId::Delete, cx);
    });
    rig.shell
        .update(cx, |shell, cx| shell.close_session_delete(cx));
    cx.run_until_parked();
    assert_eq!(delete_title(&rig, cx), None);
    assert!(forget_call(&mut rig.script).is_none());
}

#[gpui::test]
fn delete_confirm_shows_descendant_session_count_and_stops_running_children(
    cx: &mut TestAppContext,
) {
    setup(cx);
    let parent = ended_s1();
    let mut child = agent("c1", "w1", 20);
    child.parent_id = Some("s1".to_owned());
    child.execution.state = TerminalState::Live;
    let mut grandchild = agent("gc1", "w1", 30);
    grandchild.parent_id = Some("c1".to_owned());
    grandchild.execution.state = TerminalState::Exited;

    let (mut rig, cx) = session_rig(cx, kinds(), vec![parent, child, grandchild]);
    offer_archive(&rig, cx);
    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(Some("s1"), "w1", SessionMenuId::Delete, cx);
    });
    cx.run_until_parked();
    draw(cx);

    let copy = rig.shell.read_with(cx, |shell, _| {
        let flow = shell
            .dialogs
            .delete_session
            .as_ref()
            .expect("the delete confirm is open");
        assert_eq!(flow.descendant_count(), 2);
        assert!(flow.running(), "a live child marks the tree as running");
        flow.copy()
    });
    assert!(copy.body.contains("2 child sessions"), "{}", copy.body);
    assert!(
        copy.loss
            .iter()
            .any(|line| line.contains("2 child sessions")),
        "{:?}",
        copy.loss
    );
    assert_eq!(copy.action, "Stop and delete session");

    rig.shell
        .update(cx, |shell, cx| shell.confirm_session_delete(cx));
    cx.run_until_parked();
    let (params, reply) = forget_call(&mut rig.script).expect("a forget call");
    assert!(
        params.stop_if_running,
        "live descendant requires stop_if_running"
    );
    reply.send(Ok(ended_s1())).expect("the shell listens");
    cx.run_until_parked();
}

#[gpui::test]
fn confirm_sends_a_plain_forget_for_the_session(cx: &mut TestAppContext) {
    setup(cx);
    let (mut rig, cx) = session_rig(cx, kinds(), vec![ended_s1()]);
    offer_archive(&rig, cx);
    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(Some("s1"), "w1", SessionMenuId::Delete, cx);
    });
    rig.shell
        .update(cx, |shell, cx| shell.confirm_session_delete(cx));
    cx.run_until_parked();
    let (params, reply) = forget_call(&mut rig.script).expect("a forget call");
    assert_eq!(
        params,
        ForgetSessionParams {
            session: "s1".to_owned(),
            remove_workspace: false,
            force: false,
            stop_if_running: false,
        }
    );
    reply.send(Ok(ended_s1())).expect("the shell listens");
    cx.run_until_parked();
    assert_eq!(
        delete_title(&rig, cx),
        None,
        "the dialog closes once deleted"
    );
}

#[gpui::test]
fn the_worktree_option_sends_remove_workspace(cx: &mut TestAppContext) {
    setup(cx);
    let (mut rig, cx) = session_rig(cx, kinds(), vec![ended_s1()]);
    offer_archive(&rig, cx);
    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(Some("s1"), "w1", SessionMenuId::Delete, cx);
    });
    rig.shell.update(cx, |shell, cx| {
        shell.set_session_delete_remove_workspace(true, cx)
    });
    rig.shell
        .update(cx, |shell, cx| shell.confirm_session_delete(cx));
    cx.run_until_parked();
    let (params, _reply) = forget_call(&mut rig.script).expect("a forget call");
    assert!(params.remove_workspace);
    assert!(!params.force);
}

#[gpui::test]
fn a_dirty_worktree_asks_to_discard_and_then_retries_with_force(cx: &mut TestAppContext) {
    setup(cx);
    let (mut rig, cx) = session_rig(cx, kinds(), vec![ended_s1()]);
    offer_archive(&rig, cx);
    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(Some("s1"), "w1", SessionMenuId::Delete, cx);
    });
    rig.shell.update(cx, |shell, cx| {
        shell.set_session_delete_remove_workspace(true, cx)
    });
    rig.shell
        .update(cx, |shell, cx| shell.confirm_session_delete(cx));
    cx.run_until_parked();
    let (_params, reply) = forget_call(&mut rig.script).expect("the first call");
    reply.send(Err(Refusal::Dirty)).expect("the shell listens");
    cx.run_until_parked();
    let stage = rig.shell.read_with(cx, |shell, _| {
        shell
            .dialogs
            .delete_session
            .as_ref()
            .map(|flow| flow.stage().clone())
    });
    assert_eq!(stage, Some(SessionDeleteStage::Dirty));

    rig.shell
        .update(cx, |shell, cx| shell.confirm_session_delete(cx));
    cx.run_until_parked();
    let (params, reply) = forget_call(&mut rig.script).expect("the retry");
    assert!(params.remove_workspace && params.force);
    reply.send(Ok(ended_s1())).expect("the shell listens");
    cx.run_until_parked();
    assert_eq!(delete_title(&rig, cx), None);
}

type RenameCall = (
    String,
    String,
    oneshot::Sender<Result<AgentSession, Refusal>>,
);

fn rename_call_with_reply(script: &mut Script) -> Option<RenameCall> {
    while let Some(command) = script.next() {
        if let Command::AgentRename {
            session,
            title,
            reply,
        } = command
        {
            return Some((session, title, reply));
        }
    }
    None
}

fn rename_call(script: &mut Script) -> Option<(String, String)> {
    rename_call_with_reply(script).map(|(session, title, _)| (session, title))
}

fn mark_seen_call(
    script: &mut Script,
) -> Option<(
    massorca_protocol::methods::agents::AgentMarkSeenParams,
    oneshot::Sender<Result<AgentSession, Refusal>>,
)> {
    while let Some(command) = script.next() {
        if let Command::MarkSeen { params, reply } = command {
            return Some((params, reply));
        }
    }
    None
}

fn archive_call(script: &mut Script) -> Option<(String, bool)> {
    while let Some(command) = script.next() {
        if let Command::AgentArchive {
            session, archived, ..
        } = command
        {
            return Some((session, archived));
        }
    }
    None
}

#[gpui::test]
fn an_archived_session_offers_unarchive_in_place_of_archive(cx: &mut TestAppContext) {
    setup(cx);
    let mut archived = ended_s1();
    archived.archived = true;
    let (rig, cx) = session_rig(cx, kinds(), vec![archived]);
    offer_archive(&rig, cx);
    assert_eq!(
        open_menu(&rig, cx, Some("s1"), true),
        [
            item(SessionMenuId::CopyPath),
            item(SessionMenuId::OpenFolder),
            item(SessionMenuId::RevealInWorkPanel),
            item(SessionMenuId::Rename),
            item(SessionMenuId::Unarchive),
            SessionMenuRow::Divider,
            item(SessionMenuId::Delete),
        ]
    );
}

#[gpui::test]
fn rename_opens_an_inline_editor_and_enter_sends_agent_rename(cx: &mut TestAppContext) {
    setup(cx);
    let (mut rig, cx) = session_rig(cx, kinds(), vec![ended_s1()]);
    offer_archive(&rig, cx);
    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(Some("s1"), "w1", SessionMenuId::Rename, cx);
    });
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("sidebar-rename-s1").is_some(),
        "the session's row becomes a title editor"
    );
    rig.shell.read_with(cx, |shell, cx| {
        let rename = shell.session_rename.as_ref().expect("rename is open");
        assert_eq!(rename.field.read(cx).text(), "feat/fix-login");
    });
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    });
    cx.simulate_input("Fix login v2");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        rename_call(&mut rig.script),
        Some(("s1".to_owned(), "Fix login v2".to_owned()))
    );
}

fn set_rename_text(rig: &Rig, cx: &mut VisualTestContext, text: &str) {
    rig.shell.update_in(cx, |shell, window, cx| {
        if let Some(rename) = &shell.session_rename {
            rename
                .field
                .update(cx, |field, cx| field.set_text(text, window, cx));
        }
    });
}

#[gpui::test]
fn rename_prefills_explicit_title_and_persists_on_blur_and_numpad_enter(cx: &mut TestAppContext) {
    setup(cx);
    let mut session = ended_s1();
    session.title = Some("Existing title".to_owned());
    let (mut rig, cx) = session_rig(cx, kinds(), vec![session]);
    cx.update(|window, _| window.activate_window());
    offer_archive(&rig, cx);
    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(Some("s1"), "w1", SessionMenuId::Rename, cx);
    });
    cx.run_until_parked();
    draw(cx);
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, cx| {
        let rename = shell.session_rename.as_ref().expect("rename is open");
        assert_eq!(rename.field.read(cx).text(), "Existing title");
    });

    // Blurring without editing closes the editor without sending a redundant rename.
    let other_focus = rig.shell.read_with(cx, |shell, _| {
        shell.zones.get(super::Zone::Conversation).clone()
    });
    cx.update(|window, cx| {
        window.focus(&other_focus, cx);
    });
    draw(cx);
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        assert!(
            shell.session_rename.is_none(),
            "blur closes the rename editor"
        );
    });
    assert_eq!(rename_call(&mut rig.script), None);

    // Re-open, edit, and blur to persist.
    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(Some("s1"), "w1", SessionMenuId::Rename, cx);
    });
    cx.run_until_parked();
    draw(cx);
    cx.run_until_parked();
    set_rename_text(&rig, cx, "Blurred title");
    cx.update(|window, cx| {
        window.focus(&other_focus, cx);
    });
    draw(cx);
    cx.run_until_parked();
    assert_eq!(
        rename_call(&mut rig.script),
        Some(("s1".to_owned(), "Blurred title".to_owned()))
    );

    // Re-open, edit, and submit via numpad-enter fallback.
    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(Some("s1"), "w1", SessionMenuId::Rename, cx);
    });
    cx.run_until_parked();
    draw(cx);
    set_rename_text(&rig, cx, "Numpad title");
    cx.simulate_event(gpui::KeyDownEvent {
        keystroke: gpui::Keystroke {
            key: "numpad-enter".to_owned(),
            ..Default::default()
        },
        is_held: false,
        prefer_character_input: false,
    });
    cx.run_until_parked();
    assert_eq!(
        rename_call(&mut rig.script),
        Some(("s1".to_owned(), "Numpad title".to_owned()))
    );
}

#[gpui::test]
fn rename_escape_cancels_without_persisting_even_after_blur(cx: &mut TestAppContext) {
    setup(cx);
    let (mut rig, cx) = session_rig(cx, kinds(), vec![ended_s1()]);
    offer_archive(&rig, cx);
    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(Some("s1"), "w1", SessionMenuId::Rename, cx);
    });
    cx.run_until_parked();
    draw(cx);
    set_rename_text(&rig, cx, "Discarded");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    draw(cx);
    assert_eq!(rename_call(&mut rig.script), None);
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.session_rename.is_none());
    });
}

#[gpui::test]
fn rename_refusal_surfaces_error_notice(cx: &mut TestAppContext) {
    setup(cx);
    let (mut rig, cx) = session_rig(cx, kinds(), vec![ended_s1()]);
    offer_archive(&rig, cx);
    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(Some("s1"), "w1", SessionMenuId::Rename, cx);
    });
    cx.run_until_parked();
    draw(cx);
    set_rename_text(&rig, cx, "Bad title");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let (_session, _title, reply) =
        rename_call_with_reply(&mut rig.script).expect("agent.rename was sent");
    reply
        .send(Err(Refusal::Failed {
            code: "invalid_title".to_owned(),
            message: "title is reserved".to_owned(),
        }))
        .expect("shell awaits rename reply");
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("session-rename-notice").is_some(),
        "rename refusal banner is shown"
    );
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.rename_notice.as_deref(),
            Some("Could not rename the session: Title is reserved")
        );
        assert_eq!(
            shell.session_notices.get("s1").map(String::as_str),
            Some("Could not rename the session: Title is reserved")
        );
    });
}

#[gpui::test]
fn active_open_session_marks_seen_automatically_when_turn_finishes_and_shows_sending_spinner(
    cx: &mut TestAppContext,
) {
    setup(cx);
    let (mut rig, cx) = session_rig(cx, kinds(), vec![running_s1()]);
    rig.updates
        .send(StoreUpdate::AgentSeenOffered(true))
        .expect("the store listens");
    cx.run_until_parked();

    // While SessionCall::Sending is in flight, sidebar row and session header show optimistic Running.
    let mut idle_s1 = ended_s1();
    idle_s1.execution.state = TerminalState::Live;
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![idle_s1]))
        .expect("the store listens");
    cx.run_until_parked();
    rig.shell.update(cx, |shell, cx| {
        shell.open_session("s1", cx);
        shell
            .session_calls
            .insert("s1".to_owned(), super::session_view::SessionCall::Sending);
        cx.notify();
    });
    draw(cx);
    rig.shell.update(cx, |shell, cx| {
        let frame = shell.session_frame(cx).expect("session is open");
        assert_eq!(
            frame.status,
            massorca_ui::components::agent_status::AgentState::Running
        );
        let crate::model::sidebar::SidebarContent::Workspaces { tree, .. } =
            shell.model().sidebar()
        else {
            panic!("workspaces sidebar expected");
        };
        let row = tree
            .iter()
            .find(|r| {
                matches!(
                    r,
                    crate::model::sidebar::TreeRow::Session { id, .. } if id == "s1"
                )
            })
            .expect("s1 row in tree");
        assert_eq!(
            super::sidebar::effective_session_state(row, &shell.session_calls),
            Some(crate::model::shell::AgentState::Running)
        );
    });

    // When the currently open session finishes a turn, agent.mark_seen is sent automatically.
    let mut done = running_s1();
    done.activity = Some(massorca_protocol::methods::agents::Activity {
        state: massorca_protocol::methods::agents::ActivityState::Done,
        at_ms: 42_000,
        ..crate::service::fixtures::base_activity()
    });
    rig.updates
        .send(StoreUpdate::AgentChanged(Box::new(done)))
        .expect("the store listens");
    cx.run_until_parked();
    let (params, _reply) =
        mark_seen_call(&mut rig.script).expect("auto mark_seen sent for active session");
    assert_eq!(params.session, "s1");
    assert_eq!(params.at_ms, Some(42_000));
}

#[gpui::test]
fn archive_and_unarchive_send_agent_archive_with_the_flag(cx: &mut TestAppContext) {
    setup(cx);
    let (mut rig, cx) = session_rig(cx, kinds(), vec![ended_s1()]);
    offer_archive(&rig, cx);
    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(Some("s1"), "w1", SessionMenuId::Archive, cx);
    });
    cx.run_until_parked();
    assert_eq!(archive_call(&mut rig.script), Some(("s1".to_owned(), true)));
    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(Some("s1"), "w1", SessionMenuId::Unarchive, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        archive_call(&mut rig.script),
        Some(("s1".to_owned(), false))
    );
}

fn offer_workspace_actions(rig: &Rig, cx: &mut VisualTestContext) {
    rig.updates
        .send(StoreUpdate::WorkspacePinOffered(true))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::WorkspaceArchiveOffered(true))
        .expect("the store listens");
    cx.run_until_parked();
}

fn workspace_pin_call(script: &mut Script) -> Option<(String, bool)> {
    while let Some(command) = script.next() {
        if let Command::WorkspacePin {
            workspace, pinned, ..
        } = command
        {
            return Some((workspace, pinned));
        }
    }
    None
}

fn workspace_archive_call(script: &mut Script) -> Option<(String, bool)> {
    while let Some(command) = script.next() {
        if let Command::WorkspaceArchive {
            workspace,
            archived,
            ..
        } = command
        {
            return Some((workspace, archived));
        }
    }
    None
}

#[gpui::test]
fn workspace_pin_and_archive_menu_items_follow_capabilities_and_workspace_state(
    cx: &mut TestAppContext,
) {
    setup(cx);
    let (rig, cx) = session_rig(cx, kinds(), vec![ended_s1()]);
    offer_workspace_actions(&rig, cx);
    assert_eq!(
        open_menu(&rig, cx, None, true),
        [
            item(SessionMenuId::CopyPath),
            item(SessionMenuId::OpenFolder),
            item(SessionMenuId::PinWorkspace),
            item(SessionMenuId::ArchiveWorkspace),
        ]
    );
    assert_eq!(
        open_menu(&rig, cx, Some("s1"), true),
        [
            item(SessionMenuId::CopyPath),
            item(SessionMenuId::OpenFolder),
            item(SessionMenuId::RevealInWorkPanel),
            item(SessionMenuId::PinWorkspace),
            item(SessionMenuId::ArchiveWorkspace),
        ]
    );

    let mut updated = crate::service::fixtures::workspace("w1", "p1", "fix-login", 1);
    updated.pinned = true;
    updated.archived = true;
    rig.updates
        .send(StoreUpdate::WorkspaceChanged(updated))
        .expect("the store listens");
    cx.run_until_parked();

    assert_eq!(
        open_menu(&rig, cx, Some("s1"), true),
        [
            item(SessionMenuId::CopyPath),
            item(SessionMenuId::OpenFolder),
            item(SessionMenuId::RevealInWorkPanel),
            item(SessionMenuId::UnpinWorkspace),
            item(SessionMenuId::UnarchiveWorkspace),
        ]
    );
}

#[gpui::test]
fn workspace_pin_and_archive_actions_send_workspace_commands(cx: &mut TestAppContext) {
    setup(cx);
    let (mut rig, cx) = session_rig(cx, kinds(), vec![]);
    offer_workspace_actions(&rig, cx);

    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(None, "w1", SessionMenuId::PinWorkspace, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        workspace_pin_call(&mut rig.script),
        Some(("w1".to_owned(), true))
    );

    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(None, "w1", SessionMenuId::UnpinWorkspace, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        workspace_pin_call(&mut rig.script),
        Some(("w1".to_owned(), false))
    );

    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(None, "w1", SessionMenuId::ArchiveWorkspace, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        workspace_archive_call(&mut rig.script),
        Some(("w1".to_owned(), true))
    );

    rig.shell.update(cx, |shell, cx| {
        shell.run_session_action(None, "w1", SessionMenuId::UnarchiveWorkspace, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        workspace_archive_call(&mut rig.script),
        Some(("w1".to_owned(), false))
    );
}
