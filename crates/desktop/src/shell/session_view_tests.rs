//! Element tests of a session's composer: what it sends for the session (a prompt, a stop, a resume), what it holds
//! while the call is in flight, and what it says about the session's state. A scripted handle stands in for the
//! service, and each test answers its calls by hand.

use super::service_tests::connected;
use super::*;
use crate::model::agent_queue::row_id;
use crate::model::marketplace::UnavailableMarketplace;
use crate::model::teams::{TeamsSource, UnavailableTeams};
use crate::service::fixtures::{agent, agent_kind, project, queued, workspace};
use crate::service::{
    Command, ConnectionState, QueueCommand, Refusal, Script, ServiceHandle, StoreUpdate,
    TerminalCommand, TerminalStreamItem,
};
use crate::store::ServiceStore;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use massorca_protocol::codes;
use massorca_protocol::methods::agents::{
    Activity, ActivityState, AgentKind, AgentModeSet, AgentPromptParams, AgentQueueList,
    AgentSession, AgentSetModeParams, AgentStartParams, ModeSource, PackageState, PromptReceipt,
    QUEUE_REASON_PAUSED_STOPPED, QueuedPrompt, ReceiptKind, ResumeState,
};
use massorca_protocol::methods::terminals::{ExitReason, TerminalExit, TerminalState};
use massorca_ui::components::composer::Composer;
use massorca_ui::components::composer::ComposerEvent;
use massorca_ui::components::queued_message::{QueuedMessages, QueuedMessagesEvent};
use massorca_ui::components::select::{SelectEvent, SelectView};
use massorca_ui::components::terminal_surface::feed::FeedEvent;
use massorca_ui::{Appearance, Theme};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;

/// A shell on a connected scripted service, with project p1 and workspace w1, these kinds and sessions, and s1 open.
pub(super) struct Rig {
    pub(super) shell: Entity<Shell>,
    pub(super) updates: UnboundedSender<StoreUpdate>,
    pub(super) script: Script,
}

pub(super) fn setup(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::set(Appearance::Dark, cx);
        bind_keys(cx);
    });
}

pub(super) fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

pub(super) fn session_rig(
    cx: &mut TestAppContext,
    kinds: Vec<AgentKind>,
    sessions: Vec<AgentSession>,
) -> (Rig, &mut VisualTestContext) {
    queue_rig(cx, kinds, sessions, None)
}

/// As `session_rig`, on a service that keeps these queues, or none when `queues` is `None`.
pub(super) fn queue_rig(
    cx: &mut TestAppContext,
    kinds: Vec<AgentKind>,
    sessions: Vec<AgentSession>,
    queues: Option<Vec<AgentQueueList>>,
) -> (Rig, &mut VisualTestContext) {
    setup(cx);
    let (updates, rx) = unbounded_channel();
    let (handle, script) = ServiceHandle::scripted();
    script.set_connection(connected());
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
    let listed = [
        StoreUpdate::Connection(ConnectionState::Connected {
            server: "massorca".into(),
            version: "0.1.0".into(),
        }),
        StoreUpdate::Resync {
            projects: vec![project("p1", "alpha")],
            workspaces: vec![workspace("w1", "p1", "fix-login", 1)],
        },
        StoreUpdate::AgentKindsResync(kinds),
        StoreUpdate::AgentsResync(sessions),
        StoreUpdate::AgentQueuesResync(queues),
    ];
    for update in listed {
        updates.send(update).expect("the store listens");
    }
    cx.run_until_parked();
    shell.update(cx, |shell, _| {
        shell.model.open_started_session("s1".to_owned())
    });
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

/// An agent kind of the service's, able or unable to resume.
pub(super) fn kind(resumable: bool) -> AgentKind {
    let mut kind = agent_kind("claude", "Claude Code", PackageState::Enabled);
    kind.resumable = resumable;
    kind
}

/// Session s1 of kind `claude` in w1: live or ended, and reporting `state` when given.
pub(super) fn s1(ended: bool, state: Option<ActivityState>) -> AgentSession {
    let mut session = agent("s1", "w1", 10);
    if ended {
        session.execution.state = TerminalState::Exited;
    }
    session.activity = state.map(|state| Activity {
        state,
        ..crate::service::fixtures::base_activity()
    });
    session
}

fn composer_of(rig: &Rig, cx: &mut VisualTestContext) -> Entity<Composer> {
    rig.shell
        .update(cx, |shell, cx| shell.session_composer("s1", cx))
}

fn draft_of(composer: &Entity<Composer>, cx: &VisualTestContext) -> String {
    composer.read_with(cx, |composer, cx| composer.draft(cx))
}

fn reason_of(composer: &Entity<Composer>, cx: &VisualTestContext) -> Option<String> {
    composer.read_with(cx, |composer, _| {
        composer.disabled_reason().map(ToString::to_string)
    })
}

/// Puts `text` in the session's composer and sends it, as Enter does there. A terminal-arm session draws no composer,
/// so the test emits the event the composer emits.
fn type_and_send(rig: &Rig, cx: &mut VisualTestContext, text: &str) {
    let composer = composer_of(rig, cx);
    composer.update(cx, |composer, cx| {
        composer.set_draft(text, cx);
        cx.emit(ComposerEvent::Send(text.to_owned()));
    });
    cx.run_until_parked();
}

/// Puts `text` in the session's composer and queues it, as Send does while a queueing session's agent is busy.
fn type_and_queue(rig: &Rig, cx: &mut VisualTestContext, text: &str) {
    let composer = composer_of(rig, cx);
    composer.update(cx, |composer, cx| {
        composer.set_draft(text, cx);
        cx.emit(ComposerEvent::Queue(text.to_owned()));
    });
    cx.run_until_parked();
}

/// The ended session's bar as the shell offers it: its reason, whether Resume is offered, whether Start a new session
/// here is offered.
fn ended_of(rig: &Rig, cx: &mut VisualTestContext) -> Option<(String, bool, bool)> {
    rig.shell.update(cx, |shell, cx| {
        shell
            .session_frame(cx)
            .and_then(|frame| frame.ended)
            .map(|ended| (ended.reason.to_owned(), ended.resume, ended.start_new))
    })
}

/// Clicks the element `selector` and lets the call it starts reach the script.
fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let center = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element with selector {selector}"))
        .center();
    cx.simulate_click(center, Modifiers::default());
    cx.run_until_parked();
}

/// An `agent.prompt` the shell sent, with the reply that answers it.
type PromptCall = (
    AgentPromptParams,
    oneshot::Sender<Result<PromptReceipt, Refusal>>,
);

/// A session call the shell sent, with the reply that answers it.
type SessionCallReply = (String, oneshot::Sender<Result<AgentSession, Refusal>>);

fn interrupt_call(
    script: &mut Script,
) -> Option<(
    String,
    oneshot::Sender<Result<massorca_protocol::methods::chat::ChatInterrupted, Refusal>>,
)> {
    while let Some(command) = script.next() {
        if let Command::Chat(crate::service::ChatCommand::Interrupt { session, reply }) = command {
            return Some((session, reply));
        }
    }
    None
}

fn prompt_call(script: &mut Script) -> Option<PromptCall> {
    while let Some(command) = script.next() {
        if let Command::AgentPrompt { params, reply } = command {
            return Some((params, reply));
        }
    }
    None
}

pub(super) fn stop_call(script: &mut Script) -> Option<SessionCallReply> {
    while let Some(command) = script.next() {
        if let Command::AgentStop { session, reply } = command {
            return Some((session, reply));
        }
    }
    None
}

fn resume_call(script: &mut Script) -> Option<SessionCallReply> {
    while let Some(command) = script.next() {
        if let Command::AgentResume { params, reply } = command {
            return Some((params.session, reply));
        }
    }
    None
}

fn refused(code: &str, message: &str) -> Refusal {
    Refusal::Failed {
        code: code.to_owned(),
        message: message.to_owned(),
    }
}

#[gpui::test]
fn sending_a_prompt_types_the_text_into_the_session_without_force(cx: &mut TestAppContext) {
    let (mut rig, cx) = session_rig(cx, vec![kind(true)], vec![s1(false, None)]);
    type_and_send(&rig, cx, "fix the login");
    cx.run_until_parked();
    let (params, _reply) = prompt_call(&mut rig.script).expect("the prompt is sent to the service");
    assert_eq!(params.session, "s1");
    assert_eq!(params.text, "fix the login");
    assert!(
        !params.force,
        "a prompt never overrides the agent's readiness"
    );
}

#[gpui::test]
fn the_draft_stays_read_only_until_the_service_accepts_the_prompt(cx: &mut TestAppContext) {
    let (mut rig, cx) = session_rig(cx, vec![kind(true)], vec![s1(false, None)]);
    type_and_send(&rig, cx, "fix the login");
    cx.run_until_parked();
    let (_, reply) = prompt_call(&mut rig.script).expect("the prompt is sent to the service");
    draw(cx);
    let composer = composer_of(&rig, cx);
    assert_eq!(draft_of(&composer, cx), "fix the login", "not accepted yet");
    assert_eq!(reason_of(&composer, cx).as_deref(), Some("Sending…"));
    reply
        .send(Ok(PromptReceipt {
            receipt: ReceiptKind::HandedToTerminal,
            bytes: 15,
        }))
        .expect("the shell waits for the answer");
    cx.run_until_parked();
    draw(cx);
    assert_eq!(draft_of(&composer, cx), "", "accepted: the text is gone");
    assert_eq!(reason_of(&composer, cx), None);
}

#[gpui::test]
fn a_refused_prompt_keeps_the_draft_and_shows_the_services_sentence(cx: &mut TestAppContext) {
    let (mut rig, cx) = session_rig(cx, vec![kind(true)], vec![s1(false, None)]);
    type_and_send(&rig, cx, "fix the login");
    cx.run_until_parked();
    let (_, reply) = prompt_call(&mut rig.script).expect("the prompt is sent to the service");
    let refusal = refused(
        codes::AGENT_BUSY,
        "session s1 is not ready for a prompt: wait for its agent to report, or use force",
    );
    reply
        .send(Err(refusal.clone()))
        .expect("the shell waits for the answer");
    cx.run_until_parked();
    draw(cx);
    let composer = composer_of(&rig, cx);
    let error = composer.read_with(cx, |composer, _| {
        composer.error_reason().map(ToString::to_string)
    });
    assert_eq!(error, Some(refusal.sentence()));
    assert_eq!(draft_of(&composer, cx), "fix the login");
}

#[gpui::test]
fn while_the_agent_works_the_header_stop_stops_it_at_once(cx: &mut TestAppContext) {
    let (mut rig, cx) = session_rig(
        cx,
        vec![kind(true)],
        vec![s1(false, Some(ActivityState::Working))],
    );
    assert!(
        cx.debug_bounds("composer-primary").is_none(),
        "a terminal-arm session draws no composer"
    );
    assert!(cx.debug_bounds("button:session-stop").is_some());
    click(cx, "button:session-stop");
    let (session, _reply) =
        stop_call(&mut rig.script).expect("the stop is sent at once, with no confirm");
    assert_eq!(session, "s1");
}

#[gpui::test]
fn a_live_run_without_status_hooks_keeps_a_header_stop(cx: &mut TestAppContext) {
    let (mut rig, cx) = session_rig(cx, vec![kind(true)], vec![s1(false, None)]);
    click(cx, "button:session-stop");
    let (session, _reply) =
        stop_call(&mut rig.script).expect("the header Stop stops the live run at once");
    assert_eq!(session, "s1");
}

#[gpui::test]
fn a_refused_stop_says_why_above_the_terminal(cx: &mut TestAppContext) {
    let (mut rig, cx) = session_rig(
        cx,
        vec![kind(true)],
        vec![s1(false, Some(ActivityState::Working))],
    );
    click(cx, "button:session-stop");
    let (_, reply) = stop_call(&mut rig.script).expect("the stop is sent to the service");
    let refusal = refused(codes::AGENT_NOT_LIVE, "session s1 is not live");
    reply
        .send(Err(refusal.clone()))
        .expect("the shell waits for the answer");
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("session-notice").is_some(),
        "the refusal is drawn"
    );
    let notice = rig
        .shell
        .read_with(cx, |shell, _| shell.session_notices.get("s1").cloned());
    assert_eq!(
        notice,
        Some(format!("Could not stop the agent: {}", refusal.sentence()))
    );
}

#[gpui::test]
fn an_ended_resumable_session_offers_resume_and_sends_agent_resume(cx: &mut TestAppContext) {
    let (mut rig, cx) = session_rig(
        cx,
        vec![kind(true)],
        vec![s1(true, Some(ActivityState::Done))],
    );
    assert_eq!(
        ended_of(&rig, cx),
        Some(("This session has ended.".to_owned(), true, false)),
        "the ended terminal offers Resume and nothing else"
    );
    click(cx, "button:session-resume");
    let (session, _reply) =
        resume_call(&mut rig.script).expect("the resume is sent to the service");
    assert_eq!(session, "s1");
}

/// The next `agent.resume` the shell sends, with its whole params.
fn resume_params(
    script: &mut Script,
) -> Option<massorca_protocol::methods::agents::AgentResumeParams> {
    while let Some(command) = script.next() {
        if let Command::AgentResume { params, .. } = command {
            return Some(params);
        }
    }
    None
}

#[gpui::test]
fn a_resume_names_the_session_and_carries_a_pending_bypass_mode(cx: &mut TestAppContext) {
    let mut claude = kind(true);
    claude.permission_modes = vec![massorca_protocol::methods::agents::PermissionMode {
        ..crate::service::fixtures::base_permission_mode()
    }];
    let mut session = s1(true, Some(ActivityState::Done));
    session.pending_permission_mode = Some("bypassPermissions".to_owned());
    let (mut rig, cx) = session_rig(cx, vec![claude], vec![session]);
    click(cx, "button:session-resume");
    let params = resume_params(&mut rig.script).expect("the resume is sent to the service");
    assert_eq!(params.session, "s1");
    assert_eq!(params.permission_mode.as_deref(), Some("bypassPermissions"));
}

#[gpui::test]
fn a_resume_starts_the_terminal_at_the_grid_the_session_view_last_drew(cx: &mut TestAppContext) {
    let mut session = s1(true, Some(ActivityState::Done));
    session.terminal_id = Some("t1".to_owned());
    let (mut rig, cx) = session_rig(cx, vec![kind(true)], vec![session]);
    rig.shell.update(cx, |shell, cx| {
        shell.note_terminal_grid("t1", 150, 70, cx);
        // A terminal the session view does not show leaves the size alone.
        shell.note_terminal_grid("t2", 90, 20, cx);
    });
    assert_eq!(
        rig.shell.read_with(cx, |shell, _| shell.session_grid()),
        Some((150, 70))
    );
    click(cx, "button:session-resume");
    let params = resume_params(&mut rig.script).expect("the resume is sent to the service");
    assert_eq!((params.cols, params.rows), (Some(150), Some(70)));
}

#[gpui::test]
fn a_resume_before_any_drawn_grid_starts_at_the_grid_the_conversation_fits(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = session_rig(
        cx,
        vec![kind(true)],
        vec![s1(true, Some(ActivityState::Done))],
    );
    click(cx, "button:session-resume");
    let params = resume_params(&mut rig.script).expect("the resume is sent to the service");
    let (width, height) = rig
        .shell
        .read_with(cx, |shell, _| shell.conversation_size.get())
        .expect("the canvas measured the Conversation as it drew");
    let cell = cx
        .update(|_, cx| massorca_ui::components::terminal_surface::grid_paint::cell_metrics(cx))
        .expect("the terminal font has cell metrics");
    let fitted = crate::shell::session_grid::session_pane_grid(width, height, cell);
    assert_eq!((params.cols, params.rows), (Some(fitted.0), Some(fitted.1)));
}

#[gpui::test]
fn a_refused_resume_says_why_above_the_composer(cx: &mut TestAppContext) {
    let (mut rig, cx) = session_rig(
        cx,
        vec![kind(true)],
        vec![s1(true, Some(ActivityState::Done))],
    );
    click(cx, "button:session-resume");
    let (session, reply) = resume_call(&mut rig.script).expect("the resume is sent to the service");
    assert_eq!(session, "s1");
    let refusal = refused(codes::AGENT_NOT_LIVE, "the agent is gone");
    reply
        .send(Err(refusal.clone()))
        .expect("the shell waits for the answer");
    cx.run_until_parked();
    let notice = rig
        .shell
        .read_with(cx, |shell, _| shell.session_notices.get("s1").cloned());
    assert_eq!(
        notice,
        Some(format!(
            "Could not resume the session: {}",
            refusal.sentence()
        ))
    );
}

#[gpui::test]
fn an_ended_session_that_cannot_resume_says_so_and_offers_a_new_start_only(
    cx: &mut TestAppContext,
) {
    let (rig, cx) = session_rig(cx, vec![kind(false)], vec![s1(true, None)]);
    assert_eq!(
        ended_of(&rig, cx),
        Some((
            "This session has ended and cannot be resumed.".to_owned(),
            false,
            true
        ))
    );
    assert!(cx.debug_bounds("button:session-resume").is_none());
    assert!(cx.debug_bounds("button:session-start-new").is_some());
    assert!(cx.debug_bounds("button:session-stop").is_none());
}

#[gpui::test]
fn after_a_resume_the_session_view_attaches_the_terminal_of_the_new_run(cx: &mut TestAppContext) {
    let (mut rig, cx) = session_rig(
        cx,
        vec![kind(true)],
        vec![s1(true, Some(ActivityState::Done))],
    );
    click(cx, "button:session-resume");
    let (_, reply) = resume_call(&mut rig.script).expect("the resume is sent to the service");
    let mut resumed = s1(false, None);
    resumed.terminal_id = Some("t2".to_owned());
    reply
        .send(Ok(resumed.clone()))
        .expect("the shell waits for the answer");
    // The bridge hears the answer and hands the store the session it names.
    rig.updates
        .send(StoreUpdate::AgentChanged(Box::new(resumed)))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(
        rig.shell
            .read_with(cx, |shell, _| shell.terminal_views.contains_key("t2")),
        "the canvas follows the session to its new terminal"
    );
}

/// The reply that answers a `terminal.attach` the view sent.
type AttachReply = oneshot::Sender<Result<UnboundedReceiver<TerminalStreamItem>, Refusal>>;

/// The next `terminal.attach` the view sends for `terminal`, with its reply; other attaches are passed over.
fn attach_for(script: &mut Script, terminal: &str) -> Option<AttachReply> {
    while let Some(command) = script.next() {
        if let Command::Terminal(TerminalCommand::Attach { params, reply }) = command
            && params.terminal == terminal
        {
            return Some(reply);
        }
    }
    None
}

/// Refuses the view's attach of `terminal`, as the service refuses a terminal it no longer has.
fn refuse_attach(script: &mut Script, terminal: &str) -> bool {
    attach_for(script, terminal).is_some_and(|reply| {
        reply
            .send(Err(refused(
                "terminal.not_found",
                "There is no such terminal.",
            )))
            .is_ok()
    })
}

/// Session s1 ended because the service restarted, on terminal t1, with `resume` as the service answers it.
fn stopped_by_service(resume: Option<ResumeState>) -> AgentSession {
    let mut session = s1(true, Some(ActivityState::Done));
    session.terminal_id = Some("t1".to_owned());
    session.execution.exit = Some(TerminalExit {
        reason: ExitReason::ServiceStopped,
        ..crate::service::fixtures::base_terminal_exit()
    });
    session.resume = resume;
    session
}

#[gpui::test]
fn an_ended_run_whose_terminal_is_gone_shows_its_reason_and_no_banner_or_retry(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = session_rig(
        cx,
        vec![kind(true)],
        vec![stopped_by_service(Some(ResumeState::available()))],
    );
    cx.run_until_parked();
    assert!(
        refuse_attach(&mut rig.script, "t1"),
        "the view asks the service for the terminal"
    );
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("session-attach-failed").is_none(),
        "an ended run shows no error banner"
    );
    assert!(
        cx.debug_bounds("button:session-retry-attach").is_none(),
        "and offers no Retry"
    );
    assert!(
        cx.debug_bounds("session-ended").is_some(),
        "the reason is the ended row"
    );
    assert_eq!(
        ended_of(&rig, cx),
        Some((
            "The session ended because MassOrca's service restarted.".to_owned(),
            true,
            false
        ))
    );
}

#[gpui::test]
fn an_ended_run_the_service_stopped_offers_resume_only_when_it_can_resume(cx: &mut TestAppContext) {
    let (rig, cx) = session_rig(
        cx,
        vec![kind(true)],
        vec![stopped_by_service(Some(ResumeState::available()))],
    );
    assert_eq!(
        ended_of(&rig, cx),
        Some((
            "The session ended because MassOrca's service restarted.".to_owned(),
            true,
            false
        ))
    );
    assert!(cx.debug_bounds("button:session-resume").is_some());
    assert!(cx.debug_bounds("button:session-start-new").is_none());
}

#[gpui::test]
fn an_ended_run_that_cannot_resume_shows_the_services_reason_and_a_new_start_only(
    cx: &mut TestAppContext,
) {
    let refusal = ResumeState::refused(
        codes::AGENT_RESUME_UNAVAILABLE,
        "its agent ref is not known",
    );
    let (rig, cx) = session_rig(
        cx,
        vec![kind(true)],
        vec![stopped_by_service(Some(refusal))],
    );
    assert_eq!(
        ended_of(&rig, cx),
        Some(("its agent ref is not known".to_owned(), false, true))
    );
    assert!(cx.debug_bounds("button:session-resume").is_none());
    assert!(cx.debug_bounds("button:session-start-new").is_some());
}

#[gpui::test]
fn a_new_run_of_the_same_session_is_followed_without_a_click(cx: &mut TestAppContext) {
    let (mut rig, cx) = session_rig(
        cx,
        vec![kind(true)],
        vec![stopped_by_service(Some(ResumeState::available()))],
    );
    // The service starts the run again under the same session id, on a terminal of its own.
    let mut resumed = s1(false, None);
    resumed.terminal_id = Some("t2".to_owned());
    rig.updates
        .send(StoreUpdate::AgentChanged(Box::new(resumed)))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    cx.run_until_parked();
    let attach = attach_for(&mut rig.script, "t2");
    assert!(
        attach.is_some(),
        "the view asks the service for the new run's terminal"
    );
    assert!(
        rig.shell
            .read_with(cx, |shell, _| shell.terminal_views.contains_key("t2")),
        "the view attaches the terminal of the new run"
    );
    assert!(ended_of(&rig, cx).is_none(), "a live run has no ended row");
}

#[gpui::test]
fn a_live_terminal_whose_attach_is_refused_keeps_the_banner_and_its_retry(cx: &mut TestAppContext) {
    let mut live = s1(false, None);
    live.terminal_id = Some("t1".to_owned());
    let (mut rig, cx) = session_rig(cx, vec![kind(true)], vec![live]);
    cx.run_until_parked();
    assert!(
        refuse_attach(&mut rig.script, "t1"),
        "the view asks the service for the terminal"
    );
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("session-attach-failed").is_some(),
        "a live terminal that failed to attach says so"
    );
    assert!(
        cx.debug_bounds("button:session-retry-attach").is_some(),
        "and offers Retry"
    );
    assert!(cx.debug_bounds("session-ended").is_none());
}

/// s1's queue as the service lists it.
fn s1_queue(items: Vec<QueuedPrompt>) -> Option<Vec<AgentQueueList>> {
    Some(vec![AgentQueueList {
        items,
        ..crate::service::fixtures::base_agent_queue_list()
    }])
}

fn dock_of(rig: &Rig, cx: &mut VisualTestContext) -> Entity<QueuedMessages> {
    rig.shell
        .read_with(cx, |shell, _| shell.session_composers["s1"].dock.clone())
}

fn queue_call(script: &mut Script) -> Option<QueueCommand> {
    while let Some(command) = script.next() {
        if let Command::AgentQueue(command) = command {
            return Some(command);
        }
    }
    None
}

#[gpui::test]
fn send_while_the_agent_works_queues_the_text_for_the_session(cx: &mut TestAppContext) {
    let (mut rig, cx) = queue_rig(
        cx,
        vec![kind(true)],
        vec![s1(false, Some(ActivityState::Working))],
        s1_queue(Vec::new()),
    );
    type_and_queue(&rig, cx, "also add tests");
    cx.run_until_parked();
    let Some(QueueCommand::Add { params, reply }) = queue_call(&mut rig.script) else {
        panic!("the text is queued through agent.queue");
    };
    assert_eq!(params.session, "s1");
    assert_eq!(params.text, "also add tests");
    draw(cx);
    let composer = composer_of(&rig, cx);
    assert_eq!(reason_of(&composer, cx).as_deref(), Some("Queueing…"));
    reply
        .send(Ok(queued("q1", "s1", 1)))
        .expect("the shell waits for the answer");
    cx.run_until_parked();
    assert_eq!(
        draft_of(&composer, cx),
        "",
        "accepted: the draft is cleared"
    );
}

#[gpui::test]
fn a_refused_queue_keeps_the_draft_with_the_services_sentence(cx: &mut TestAppContext) {
    let (mut rig, cx) = queue_rig(
        cx,
        vec![kind(true)],
        vec![s1(false, Some(ActivityState::Working))],
        s1_queue(Vec::new()),
    );
    type_and_queue(&rig, cx, "also add tests");
    cx.run_until_parked();
    let Some(QueueCommand::Add { reply, .. }) = queue_call(&mut rig.script) else {
        panic!("the text is queued through agent.queue");
    };
    let refusal = refused(codes::AGENT_BUSY, "the queue of session s1 is full");
    reply
        .send(Err(refusal.clone()))
        .expect("the shell waits for the answer");
    cx.run_until_parked();
    let composer = composer_of(&rig, cx);
    let error = composer.read_with(cx, |composer, _| {
        composer.error_reason().map(ToString::to_string)
    });
    assert_eq!(error, Some(refusal.sentence()));
    assert_eq!(draft_of(&composer, cx), "also add tests");
}

/// The texts the dock of s1 holds.
fn dock_texts(rig: &Rig, cx: &mut VisualTestContext) -> Vec<String> {
    dock_of(rig, cx).read_with(cx, |dock, _| {
        dock.items()
            .iter()
            .map(|item| item.text.to_string())
            .collect()
    })
}

#[gpui::test]
fn the_dock_draws_the_stores_queue_and_follows_its_changes(cx: &mut TestAppContext) {
    let (rig, cx) = queue_rig(
        cx,
        vec![kind(true)],
        vec![s1(false, Some(ActivityState::Working))],
        s1_queue(vec![queued("q1", "s1", 1), queued("q2", "s1", 2)]),
    );
    draw(cx);
    assert!(
        cx.debug_bounds("session-queue").is_some(),
        "the dock is drawn"
    );
    assert_eq!(dock_texts(&rig, cx), ["prompt q1", "prompt q2"]);
    rig.updates
        .send(StoreUpdate::AgentQueueChanged(AgentQueueList {
            items: vec![queued("q2", "s1", 2)],
            ..crate::service::fixtures::base_agent_queue_list()
        }))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        dock_texts(&rig, cx),
        ["prompt q2"],
        "the delivered head left"
    );
    rig.updates
        .send(StoreUpdate::AgentQueueChanged(AgentQueueList {
            ..crate::service::fixtures::base_agent_queue_list()
        }))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("session-queue").is_none(),
        "an empty queue has no dock"
    );
}

#[gpui::test]
fn the_docks_actions_ask_the_service_by_prompt_id(cx: &mut TestAppContext) {
    let (mut rig, cx) = queue_rig(
        cx,
        vec![kind(true)],
        vec![s1(false, Some(ActivityState::Working))],
        s1_queue(vec![queued("q1", "s1", 1), queued("q2", "s1", 2)]),
    );
    let dock = dock_of(&rig, cx);
    let emit = |event: QueuedMessagesEvent, cx: &mut VisualTestContext| {
        dock.update(cx, |_, cx| cx.emit(event));
        cx.run_until_parked();
    };
    emit(
        QueuedMessagesEvent::Edited {
            id: row_id("q2"),
            text: "new words".into(),
        },
        cx,
    );
    let Some(QueueCommand::Edit { params, .. }) = queue_call(&mut rig.script) else {
        panic!("an edit is sent as agent.queue.edit");
    };
    assert_eq!(
        (params.id.as_str(), params.text.as_str()),
        ("q2", "new words")
    );
    emit(QueuedMessagesEvent::Removed(row_id("q1")), cx);
    let Some(QueueCommand::Remove { id, .. }) = queue_call(&mut rig.script) else {
        panic!("a removal is sent as agent.queue.remove");
    };
    assert_eq!(id, "q1");
    emit(QueuedMessagesEvent::SendNow(row_id("q2")), cx);
    let Some(QueueCommand::SendNow { id, reply }) = queue_call(&mut rig.script) else {
        panic!("send now is sent as agent.queue.send_now");
    };
    assert_eq!(id, "q2");
    let refusal = refused(codes::AGENT_BUSY, "session s1 is asking a question");
    reply
        .send(Err(refusal.clone()))
        .expect("the shell waits for the answer");
    cx.run_until_parked();
    let notice = rig
        .shell
        .read_with(cx, |shell, _| shell.session_notices.get("s1").cloned());
    assert_eq!(
        notice,
        Some(format!(
            "Could not send the queued message: {}",
            refusal.sentence()
        ))
    );
}

#[gpui::test]
fn a_paused_queue_offers_resume_and_sends_agent_queue_resume(cx: &mut TestAppContext) {
    let mut paused = queued("q1", "s1", 1);
    paused.reason = Some(QUEUE_REASON_PAUSED_STOPPED.to_owned());
    let (mut rig, cx) = queue_rig(
        cx,
        vec![kind(true)],
        vec![s1(false, Some(ActivityState::Done))],
        s1_queue(vec![paused]),
    );
    draw(cx);
    click(cx, "button:queued-resume");
    let Some(QueueCommand::Resume { session, .. }) = queue_call(&mut rig.script) else {
        panic!("Resume is sent as agent.queue.resume");
    };
    assert_eq!(session, "s1");
}

#[gpui::test]
fn without_the_queue_there_is_no_dock_and_nothing_queues(cx: &mut TestAppContext) {
    let (mut rig, cx) = session_rig(
        cx,
        vec![kind(true)],
        vec![s1(false, Some(ActivityState::Working))],
    );
    assert!(cx.debug_bounds("session-queue").is_none());
    type_and_send(&rig, cx, "later");
    cx.run_until_parked();
    assert!(queue_call(&mut rig.script).is_none(), "nothing is queued");
    assert_eq!(draft_of(&composer_of(&rig, cx), cx), "later");
}

/// Claude with two modes, Plan the vendor's own default and a bypass mode.
fn kind_with_modes() -> AgentKind {
    use massorca_protocol::methods::agents::PermissionMode;
    let mode = |id: &str, label: &str, bypass: bool| PermissionMode {
        id: id.into(),
        label: label.into(),
        bypass,
        ..crate::service::fixtures::base_permission_mode()
    };
    let mut kind = kind(true);
    kind.permission_modes = vec![
        mode("plan", "Plan", false),
        mode("bypassPermissions", "Bypass permissions", true),
    ];
    kind.default_permission_mode = Some("plan".into());
    kind
}

type SetModeCall = (
    AgentSetModeParams,
    oneshot::Sender<Result<AgentModeSet, Refusal>>,
);

fn set_mode_call(script: &mut Script) -> Option<SetModeCall> {
    while let Some(command) = script.next() {
        if let Command::AgentSetMode { params, reply } = command {
            return Some((params, reply));
        }
    }
    None
}

/// The header's mode chip of session s1.
fn header_chip(rig: &Rig, cx: &VisualTestContext) -> Entity<SelectView> {
    rig.shell
        .read_with(cx, |shell, _| shell.session_mode_chips["s1"].entity.clone())
}

/// The header's mode chip of session s1: its entries, and the selected one.
fn header_chip_of(rig: &Rig, cx: &VisualTestContext) -> (Vec<String>, Option<usize>) {
    rig.shell.read_with(cx, |shell, cx| {
        let chip = &shell.session_mode_chips["s1"];
        (chip.names.clone(), chip.entity.read(cx).selected_index())
    })
}

/// The next `agent.start` the shell sends, with the reply that answers it.
type StartCall = (
    AgentStartParams,
    oneshot::Sender<Result<AgentSession, Refusal>>,
);

fn start_call(script: &mut Script) -> Option<StartCall> {
    while let Some(command) = script.next() {
        if let Command::AgentStart { params, reply } = command {
            return Some((params, reply));
        }
    }
    None
}

#[gpui::test]
fn an_agent_runs_exit_draws_no_restart_because_its_session_view_answers_it(
    cx: &mut TestAppContext,
) {
    let mut session = s1(false, None);
    session.terminal_id = Some("t1".to_owned());
    let (rig, cx) = session_rig(cx, vec![kind(true)], vec![session]);
    let surface = rig
        .shell
        .read_with(cx, |shell, _| shell.terminal_views["t1"].surface.clone());
    surface.update(cx, |surface, cx| {
        surface
            .apply(FeedEvent::Exited { code: Some(0) }, cx)
            .expect("the exit is applied")
    });
    draw(cx);
    assert!(cx.debug_bounds("terminal-restart").is_none());
}

#[gpui::test]
fn start_a_new_session_here_starts_the_same_agent_in_the_same_workspace(cx: &mut TestAppContext) {
    let (mut rig, cx) = session_rig(cx, vec![kind(false)], vec![s1(true, None)]);
    click(cx, "button:session-start-new");
    let (params, reply) =
        start_call(&mut rig.script).expect("the new session is started through agent.start");
    assert_eq!(params.workspace.as_deref(), Some("w1"));
    assert_eq!(params.kind, "claude");
    assert_eq!(
        params.prompt, None,
        "no prompt or saved conversation carries over"
    );
    let started = agent("s2", "w1", 20);
    reply
        .send(Ok(started.clone()))
        .expect("the shell waits for the answer");
    rig.updates
        .send(StoreUpdate::AgentChanged(Box::new(started)))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    let active = rig
        .shell
        .read_with(cx, |shell, _| shell.model.snapshot().active_session.clone());
    assert_eq!(active.as_deref(), Some("s2"), "the new session opens here");
}

#[gpui::test]
fn a_refused_start_a_new_session_says_why_above_the_terminal(cx: &mut TestAppContext) {
    let (mut rig, cx) = session_rig(cx, vec![kind(false)], vec![s1(true, None)]);
    click(cx, "button:session-start-new");
    let (_, reply) = start_call(&mut rig.script).expect("the start is sent to the service");
    let refusal = refused(codes::AGENT_BUSY, "the workspace is busy");
    reply
        .send(Err(refusal.clone()))
        .expect("the shell waits for the answer");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("session-notice").is_some());
    let notice = rig
        .shell
        .read_with(cx, |shell, _| shell.session_notices.get("s1").cloned());
    assert_eq!(
        notice,
        Some(format!(
            "Could not start a new session: {}",
            refusal.sentence()
        ))
    );
}

#[gpui::test]
fn a_resume_refused_for_a_missing_conversation_says_so_and_offers_a_new_start(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = session_rig(
        cx,
        vec![kind(true)],
        vec![s1(true, Some(ActivityState::Done))],
    );
    click(cx, "button:session-resume");
    let (_, reply) = resume_call(&mut rig.script).expect("the resume is sent to the service");
    reply
        .send(Err(refused(
            codes::AGENT_RESUME_UNAVAILABLE,
            "its agent ref is not known",
        )))
        .expect("the shell waits for the answer");
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        ended_of(&rig, cx),
        Some((
            "The saved conversation could not be found.".to_owned(),
            false,
            true
        ))
    );
    assert!(
        cx.debug_bounds("session-notice").is_none(),
        "the reason replaces the refusal sentence"
    );
}

#[gpui::test]
fn a_session_in_the_vendors_default_shows_it_and_a_pick_asks_the_service(cx: &mut TestAppContext) {
    let mut session = s1(false, None);
    session.mode_source = Some(ModeSource::VendorDefault);
    let (mut rig, cx) = session_rig(cx, vec![kind_with_modes()], vec![session.clone()]);
    assert_eq!(
        header_chip_of(&rig, cx),
        (
            vec![
                "The CLI's default (Plan)".to_owned(),
                "Plan".to_owned(),
                "Bypass permissions".to_owned()
            ],
            Some(0)
        )
    );
    assert!(cx.debug_bounds("select-trigger").is_some());
    assert!(cx.debug_bounds("composer-primary").is_none());
    assert!(cx.debug_bounds("session-arm").is_some());

    header_chip(&rig, cx).update(cx, |_, cx| cx.emit(SelectEvent::Changed(1)));
    cx.run_until_parked();
    let (params, reply) =
        set_mode_call(&mut rig.script).expect("the switch is sent to the service");
    assert_eq!(params.session, "s1");
    assert_eq!(params.permission_mode, "plan");
    assert!(!params.force);

    session.pending_permission_mode = Some("plan".into());
    reply
        .send(Ok(AgentModeSet {
            session: session.clone(),
            ..crate::service::fixtures::base_agent_mode_set()
        }))
        .expect("the shell waits for the answer");
    rig.updates
        .send(StoreUpdate::AgentChanged(Box::new(session)))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        header_chip_of(&rig, cx).1,
        Some(0),
        "the running mode is unchanged"
    );
    assert!(cx.debug_bounds("session-mode-note").is_some());
}

#[gpui::test]
fn picking_the_running_mode_or_the_clis_default_sends_nothing(cx: &mut TestAppContext) {
    let mut session = s1(false, None);
    session.mode_source = Some(ModeSource::VendorDefault);
    let (mut rig, cx) = session_rig(cx, vec![kind_with_modes()], vec![session]);
    header_chip(&rig, cx).update(cx, |_, cx| cx.emit(SelectEvent::Changed(0)));
    cx.run_until_parked();
    assert!(set_mode_call(&mut rig.script).is_none());
}

#[gpui::test]
fn a_refused_switch_says_why_above_the_composer(cx: &mut TestAppContext) {
    let mut session = s1(false, None);
    session.permission_mode = Some("plan".into());
    session.mode_source = Some(ModeSource::Chosen);
    session.mode_confirmed = true;
    let (mut rig, cx) = session_rig(cx, vec![kind_with_modes()], vec![session]);
    assert_eq!(header_chip_of(&rig, cx).1, Some(0));
    header_chip(&rig, cx).update(cx, |_, cx| cx.emit(SelectEvent::Changed(1)));
    cx.run_until_parked();
    let (params, reply) =
        set_mode_call(&mut rig.script).expect("the switch is sent to the service");
    assert_eq!(params.permission_mode, "bypassPermissions");
    let refusal = refused(codes::AGENT_MODE_UNAVAILABLE, "mode cannot be applied");
    reply
        .send(Err(refusal.clone()))
        .expect("the shell waits for the answer");
    cx.run_until_parked();
    let notice = rig
        .shell
        .read_with(cx, |shell, _| shell.session_notices.get("s1").cloned());
    assert_eq!(
        notice,
        Some(format!("Could not change the mode: {}", refusal.sentence()))
    );
    assert_eq!(
        header_chip_of(&rig, cx).1,
        Some(0),
        "the chip keeps the service's mode"
    );
}

#[gpui::test]
fn a_kind_without_modes_has_no_chip_in_the_session(cx: &mut TestAppContext) {
    let (rig, cx) = session_rig(cx, vec![kind(true)], vec![s1(false, None)]);
    assert!(
        !rig.shell
            .read_with(cx, |shell, _| shell.session_mode_chips.contains_key("s1"))
    );
    assert!(cx.debug_bounds("select-trigger").is_none());
}

/// The mode the next `agent.resume` names.
fn resume_mode(script: &mut Script) -> Option<Option<String>> {
    while let Some(command) = script.next() {
        if let Command::AgentResume { params, .. } = command {
            return Some(params.permission_mode);
        }
    }
    None
}

#[gpui::test]
fn resume_names_a_pending_bypass_mode_and_leaves_any_other_to_the_service(cx: &mut TestAppContext) {
    let mut session = s1(true, Some(ActivityState::Done));
    session.permission_mode = Some("plan".into());
    session.mode_source = Some(ModeSource::Chosen);
    session.pending_permission_mode = Some("bypassPermissions".into());
    let (mut rig, cx) = session_rig(cx, vec![kind_with_modes()], vec![session.clone()]);
    click(cx, "button:session-resume");
    assert_eq!(
        resume_mode(&mut rig.script),
        Some(Some("bypassPermissions".to_owned()))
    );

    let mut other = s1(true, Some(ActivityState::Done));
    other.permission_mode = Some("bypassPermissions".into());
    other.mode_source = Some(ModeSource::Chosen);
    other.pending_permission_mode = Some("plan".into());
    rig.updates
        .send(StoreUpdate::AgentChanged(Box::new(other)))
        .expect("the store listens");
    rig.shell.update(cx, |shell, _| {
        shell.session_calls.remove("s1");
    });
    cx.run_until_parked();
    draw(cx);
    click(cx, "button:session-resume");
    assert_eq!(resume_mode(&mut rig.script), Some(None));
}

/// The transcript a chat session holds after its first exchange: the person's ask and the agent's answer.
fn chat_transcript() -> crate::model::chat_transcript::ChatTranscript {
    use massorca_protocol::methods::chat::{
        ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatSnapshot, MessageState,
    };

    let item = |id: &str, position: u64, body: ChatItemBody| ChatItem {
        id: id.to_owned(),
        position,
        seq: position,
        body,
        ..crate::service::fixtures::base_chat_item()
    };
    let mut transcript = crate::model::chat_transcript::ChatTranscript::default();
    transcript.apply(ChatEvent::Snapshot(Box::new(ChatSnapshot {
        cursor: ChatCursor {
            ..crate::service::fixtures::base_chat_cursor()
        },
        items: vec![
            item(
                "ask",
                1,
                ChatItemBody::UserMessage {
                    text: "Fix the parser.".to_owned(),
                    reply_to: None,
                    annotations: Vec::new(),
                },
            ),
            item(
                "answer",
                2,
                ChatItemBody::AssistantMessage {
                    text: "Reading it now.".to_owned(),
                    state: MessageState::Completed,
                },
            ),
        ],
        ..crate::service::fixtures::base_chat_snapshot()
    })));
    transcript
}

#[gpui::test]
fn a_chat_arm_session_draws_its_transcript_and_composer_and_no_terminal(cx: &mut TestAppContext) {
    let (rig, cx) = session_rig(cx, vec![kind(false)], vec![s1(false, None)]);
    rig.shell.update(cx, |shell, _| {
        shell
            .chat_transcripts
            .insert("s1".to_owned(), chat_transcript());
    });
    draw(cx);

    assert!(cx.debug_bounds("transcript-list").is_some());
    assert!(cx.debug_bounds("transcript-row-ask").is_some());
    assert!(cx.debug_bounds("composer-primary").is_some());
    assert!(cx.debug_bounds("session-terminal").is_none());
}

/// A session whose service record says it runs as a chat.
pub(super) fn chat_s1(ended: bool) -> AgentSession {
    let mut session = s1(ended, None);
    session.run = massorca_protocol::methods::chat::RunType::Chat;
    session.terminal_id = None;
    session
}

#[gpui::test]
fn a_session_the_service_runs_as_a_chat_opens_the_transcript_view_with_no_terminal(
    cx: &mut TestAppContext,
) {
    let (_rig, cx) = session_rig(cx, vec![kind(false)], vec![chat_s1(false)]);

    assert!(cx.debug_bounds("transcript-list").is_some());
    assert!(cx.debug_bounds("composer-primary").is_some());
    assert!(cx.debug_bounds("session-terminal").is_none());
    assert!(cx.debug_bounds("session-arm").is_none());
}

#[gpui::test]
fn a_session_without_a_run_is_a_terminal_session_and_keeps_its_terminal_arm(
    cx: &mut TestAppContext,
) {
    let (_rig, cx) = session_rig(cx, vec![kind(false)], vec![s1(false, None)]);

    assert!(cx.debug_bounds("transcript-list").is_none());
    assert!(cx.debug_bounds("composer-primary").is_none());
    assert!(cx.debug_bounds("session-arm").is_some());
}

#[gpui::test]
fn a_parent_waits_on_a_child_that_writes_in_its_worktree_and_can_open_it(cx: &mut TestAppContext) {
    let mut child = agent("c", "w1", 20);
    child.parent_id = Some("s1".into());
    child.activity = Some(massorca_protocol::methods::agents::Activity {
        state: massorca_protocol::methods::agents::ActivityState::Working,
        ..crate::service::fixtures::base_activity()
    });
    let (rig, cx) = session_rig(cx, vec![kind(true)], vec![s1(false, None), child]);
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("session-child-wait").is_some(),
        "the parent says it waits for the child"
    );
    click(cx, "button:session-open-child");
    let open = rig
        .shell
        .read_with(cx, |shell, _| shell.model.snapshot().active_session.clone());
    assert_eq!(open.as_deref(), Some("c"), "Open child opens the child");
}

#[gpui::test]
fn live_chat_mode_switch_updates_composer_chip_immediately_without_pending_resume(
    cx: &mut TestAppContext,
) {
    use massorca_protocol::methods::agents::ModeApplied;

    let mut session = chat_s1(false);
    session.mode_source = Some(ModeSource::VendorDefault);
    let (mut rig, cx) = session_rig(cx, vec![kind_with_modes()], vec![session.clone()]);

    let composer = rig
        .shell
        .read_with(cx, |shell, _| shell.session_composers["s1"].entity.clone());
    assert_eq!(
        composer.read_with(cx, |c, _| c.access_index()),
        0,
        "starts on The CLI's default (Plan)"
    );

    // Pick Bypass permissions (index 2: [The CLI's default (Plan), Plan, Bypass permissions]).
    composer.update(cx, |_, cx| cx.emit(ComposerEvent::AccessChanged(2)));
    cx.run_until_parked();
    let (params, reply) =
        set_mode_call(&mut rig.script).expect("the switch is sent to the service");
    assert_eq!(params.session, "s1");
    assert_eq!(params.permission_mode, "bypassPermissions");

    session.permission_mode = Some("bypassPermissions".into());
    session.mode_source = Some(ModeSource::Chosen);
    session.mode_confirmed = false;
    session.pending_permission_mode = None;
    reply
        .send(Ok(AgentModeSet {
            applied: ModeApplied::Live,
            session,
        }))
        .expect("the shell waits for the answer");
    cx.run_until_parked();
    draw(cx);

    // Chip updates immediately from finish_set_mode without needing a separate AgentChanged message or resume.
    // Once permission_mode is Some("bypassPermissions"), choices are ["Plan", "Bypass permissions"], so index is 1.
    let (modes, selected) = composer.read_with(cx, |c, _| {
        (
            c.access_modes()
                .iter()
                .map(|m| m.name.to_string())
                .collect::<Vec<_>>(),
            c.access_index(),
        )
    });
    assert_eq!(modes, vec!["Plan", "Bypass permissions"]);
    assert_eq!(selected, 1);
}

#[gpui::test]
fn a_chat_session_omits_header_delegate_and_stop_buttons(cx: &mut TestAppContext) {
    let (_rig, cx) = session_rig(cx, vec![kind(false)], vec![chat_s1(false)]);
    assert!(cx.debug_bounds("button:session-delegate").is_none());
    assert!(cx.debug_bounds("button:session-stop").is_none());

    let mut working = chat_s1(false);
    working.activity = Some(massorca_protocol::methods::agents::Activity {
        state: ActivityState::Working,
        ..crate::service::fixtures::base_activity()
    });
    let (_rig, cx) = session_rig(cx, vec![kind(false)], vec![working]);
    assert!(cx.debug_bounds("button:session-delegate").is_none());
    assert!(cx.debug_bounds("button:session-stop").is_none());
}

#[gpui::test]
fn chat_session_composer_at_mention_menu_suggests_and_sends_chip(cx: &mut TestAppContext) {
    let mut s_other = agent("s2", "w1", 5);
    s_other.title = Some("Past bugfix".to_owned());
    let (mut rig, cx) = session_rig(
        cx,
        vec![
            kind(false),
            agent_kind("codex", "Codex", PackageState::Enabled),
        ],
        vec![chat_s1(false), s_other],
    );
    rig.updates
        .send(StoreUpdate::FilesOffered(true))
        .expect("store listens");
    rig.updates
        .send(StoreUpdate::FileSearchOffered(true))
        .expect("store listens");
    cx.run_until_parked();

    rig.shell.update_in(cx, |shell, window, cx| {
        let composer = shell.session_composer("s1", cx);
        composer.update(cx, |composer, cx| composer.focus(window, cx));
    });
    cx.run_until_parked();

    cx.simulate_input("delegate to @");
    cx.run_until_parked();
    while let Some(cmd) = rig.script.next() {
        if let Command::Files(crate::service::FileCommand::List { reply, .. }) = cmd {
            let _ = reply.send(Ok(massorca_protocol::methods::files::FileList {
                path: String::new(),
                entries: vec![massorca_protocol::methods::files::FileEntry {
                    name: "src/lib.rs".to_owned(),
                    name_lossy: false,
                    kind: massorca_protocol::methods::files::FileKind::File,
                    size: Some(42),
                    modified_ms: None,
                }],
                truncated: false,
            }));
        }
    }
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("composer-mention-menu").is_some());
    assert!(
        cx.debug_bounds("composer-mention-empty").is_none(),
        "typing @ in a chat session must populate suggestions rather than showing empty state"
    );
    assert!(cx.debug_bounds("composer-mention-row-0").is_some());

    // Pick first suggestion (Claude Code agent) with Enter -> inserts chip, then send.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    let (params, _reply) = prompt_call(&mut rig.script).expect("prompt sent with mention chip");
    assert_eq!(params.session, "s1");
    assert_eq!(params.text, "delegate to @agent:claude");
}

#[gpui::test]
fn chat_session_transcript_supports_selection_copy_reply_banner_and_side_question(
    cx: &mut TestAppContext,
) {
    use gpui::{MouseButton, point, px};
    use massorca_protocol::methods::chat::{
        ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatSnapshot, MessageState,
    };

    let (mut rig, cx) = session_rig(cx, vec![kind(false)], vec![chat_s1(false)]);
    let item = |id: &str, position: u64, body: ChatItemBody| ChatItem {
        id: id.to_owned(),
        position,
        seq: position,
        body,
        ..crate::service::fixtures::base_chat_item()
    };
    let mut transcript = crate::model::chat_transcript::ChatTranscript::default();
    transcript.apply(ChatEvent::Snapshot(Box::new(ChatSnapshot {
        cursor: ChatCursor {
            ..crate::service::fixtures::base_chat_cursor()
        },
        items: vec![
            item(
                "ask",
                1,
                ChatItemBody::UserMessage {
                    text: "Check @agent:claude on @file:src/lib.rs with /boost".to_owned(),
                    reply_to: None,
                    annotations: Vec::new(),
                },
            ),
            item(
                "answer",
                2,
                ChatItemBody::AssistantMessage {
                    text: "First inspected line\nSecond verified line".to_owned(),
                    state: MessageState::Completed,
                },
            ),
        ],
        ..crate::service::fixtures::base_chat_snapshot()
    })));
    rig.shell.update(cx, |shell, _| {
        shell.chat_transcripts.insert("s1".to_owned(), transcript);
    });
    draw(cx);
    cx.run_until_parked();

    // User message renders inline pills and both messages expose Copy & Reply icon buttons.
    assert!(cx.debug_bounds("transcript-inline-pill-ask-0").is_some());
    assert!(cx.debug_bounds("transcript-inline-pill-ask-1").is_some());
    assert!(cx.debug_bounds("transcript-inline-pill-ask-2").is_some());
    assert!(cx.debug_bounds("icon-button:transcript-copy-ask").is_some());
    assert!(
        cx.debug_bounds("icon-button:transcript-reply-ask")
            .is_some()
    );
    assert!(
        cx.debug_bounds("icon-button:transcript-copy-answer")
            .is_some()
    );
    assert!(
        cx.debug_bounds("icon-button:transcript-reply-answer")
            .is_some()
    );

    // Clicking Copy on the assistant message copies its full text.
    let copy_bounds = cx
        .debug_bounds("icon-button:transcript-copy-answer")
        .expect("assistant copy button");
    cx.simulate_click(copy_bounds.center(), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("First inspected line\nSecond verified line".to_owned())
    );

    // Clicking Reply loads the reply banner above the session composer; clicking it jumps and highlights `answer`,
    // and Cancel dismisses it.
    let reply_bounds = cx
        .debug_bounds("icon-button:transcript-reply-answer")
        .expect("assistant reply button");
    cx.simulate_click(reply_bounds.center(), Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("session-replying").is_some());
    assert!(cx.debug_bounds("session-reply-author").is_some());
    assert!(cx.debug_bounds("session-reply-preview-text").is_some());
    assert!(
        cx.debug_bounds("transcript-row-highlighted-answer")
            .is_none()
    );

    let jump_bounds = cx
        .debug_bounds("session-reply-preview-jump")
        .expect("reply banner jump target");
    cx.simulate_click(jump_bounds.center(), Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("transcript-row-highlighted-answer")
            .is_some(),
        "clicking reply banner highlights referenced bubble"
    );

    let cancel_reply = cx
        .debug_bounds("icon-button:session-reply-cancel")
        .expect("cancel reply button");
    cx.simulate_click(cancel_reply.center(), Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("session-replying").is_none());

    // Drag-select multiline assistant text, verify Ctrl+C + floating pill -> Side question opens Work Panel.
    let select_answer = |cx: &mut VisualTestContext| {
        let bounds = cx
            .debug_bounds("transcript-message-text-answer")
            .expect("assistant message bounds");
        let start = point(bounds.left() + px(1.0), bounds.top() + px(4.0));
        let end = point(bounds.right() + px(20.0), bounds.bottom() + px(8.0));
        cx.simulate_mouse_move(start, None, Modifiers::none());
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        draw(cx);
    };

    select_answer(cx);
    assert!(cx.debug_bounds("transcript-selection-pill").is_some());
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    });
    let copied = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("Ctrl+C copies active transcript selection");
    assert!(copied.contains("First inspected line"));

    while rig.script.next().is_some() {}
    let sq_btn = cx
        .debug_bounds("button:transcript-selection-side-question")
        .expect("floating Side question button");
    cx.simulate_click(sq_btn.center(), Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("transcript-selection-pill").is_none());
    assert!(
        cx.debug_bounds("session-side-question-banner").is_none(),
        "side question opens in Work panel instead of main composer banner"
    );
    assert!(
        cx.debug_bounds("work-side-question-sq-1").is_some(),
        "ephemeral side question tab opens in Work panel"
    );
    assert!(
        cx.debug_bounds("work-side-question-context").is_some(),
        "side question preserves selected context before lazy start"
    );
    while let Some(cmd) = rig.script.next() {
        assert!(
            !matches!(
                cmd,
                Command::Chat(crate::service::ChatCommand::Start { .. })
                    | Command::AgentPrompt { .. }
            ),
            "opening side question is lazy and must not start or prompt before the first message"
        );
    }

    let sq_composer = rig.shell.read_with(cx, |shell, _| {
        shell
            .side_questions
            .find("sq-1")
            .expect("sq-1 exists")
            .composer
            .clone()
    });
    sq_composer.update(cx, |composer, cx| {
        composer.set_draft("Why this line?", cx);
        cx.emit(ComposerEvent::Send("Why this line?".to_owned()));
    });
    cx.run_until_parked();
    draw(cx);

    let mut started_sq = None;
    let mut main_prompts = 0usize;
    while let Some(cmd) = rig.script.next() {
        match cmd {
            Command::Chat(crate::service::ChatCommand::Start { params, .. }) => {
                started_sq = Some(params);
            }
            Command::AgentPrompt { .. } => {
                main_prompts += 1;
            }
            _ => {}
        }
    }
    assert_eq!(main_prompts, 0, "main session must stay untouched");
    let sq_params = started_sq.expect("first side question prompt calls agent.chat.start");
    assert!(sq_params.read_only);
    assert!(sq_params.unlisted);
    assert_eq!(sq_params.side_question_of.as_deref(), Some("s1"));
    assert_eq!(sq_params.workspace.as_deref(), Some("w1"));
    assert_eq!(sq_params.kind, "claude");
    assert_eq!(sq_params.prompt.as_deref(), Some("Why this line?"));
    assert!(
        sq_params
            .wire_prompt
            .as_deref()
            .is_some_and(|p| p.contains("First inspected line") && p.contains("Why this line?")),
        "wire_prompt carries selected excerpt and user question"
    );

    // Floating Quote loads reply banner and sends clean text with `reply_to` metadata (no raw `> `).
    select_answer(cx);
    let quote_btn = cx
        .debug_bounds("button:transcript-selection-quote")
        .expect("floating Quote button");
    cx.simulate_click(quote_btn.center(), Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("session-replying").is_some());

    cx.simulate_input("Follow up on this.");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let (params, reply) = prompt_call(&mut rig.script).expect("quoted prompt sent");
    assert_eq!(params.text, "Follow up on this.");
    assert!(!params.text.starts_with('>'));
    let reply_ref = params
        .reply_to
        .expect("reply_to metadata attached to AgentPromptParams");
    assert_eq!(reply_ref.item_id, "answer");
    assert_eq!(reply_ref.speaker, "Claude Code");
    assert!(reply_ref.preview.contains("First inspected line"));
    assert!(reply_ref.is_excerpt);
    let _ = reply.send(Ok(crate::service::fixtures::base_prompt_receipt()));
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("session-replying").is_none());
}

#[gpui::test]
fn chat_session_omits_session_header_and_terminal_arm_deduplicates_kind(cx: &mut TestAppContext) {
    // Chat sessions omit session-header completely to reclaim vertical space.
    let (_rig, cx) = session_rig(cx, vec![kind(false)], vec![chat_s1(false)]);
    assert!(
        cx.debug_bounds("session-header").is_none(),
        "chat session must omit redundant session-header"
    );

    // Terminal-arm session whose title matches its kind omits the duplicated kind label.
    let (_rig, cx) = session_rig(cx, vec![kind(false)], vec![s1(false, None)]);
    assert!(cx.debug_bounds("session-header").is_some());
    assert!(cx.debug_bounds("session-arm").is_some());
    assert!(
        cx.debug_bounds("session-kind").is_none(),
        "duplicated kind label omitted when title == kind"
    );

    // Terminal-arm session with a custom title shows the kind label beside it.
    let mut titled = s1(false, None);
    titled.title = Some("Fix auth bug".to_owned());
    let (_rig, cx) = session_rig(cx, vec![kind(false)], vec![titled]);
    assert!(cx.debug_bounds("session-header").is_some());
    assert!(cx.debug_bounds("session-kind").is_some());
}

#[gpui::test]
fn queued_chat_reply_sends_reply_to_without_raw_quote_prefix(cx: &mut TestAppContext) {
    use massorca_protocol::methods::chat::{
        ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatSnapshot, MessageState,
    };

    let mut busy_chat = chat_s1(false);
    busy_chat.activity = Some(Activity {
        state: ActivityState::Working,
        ..crate::service::fixtures::base_activity()
    });
    let (mut rig, cx) = queue_rig(cx, vec![kind(false)], vec![busy_chat], Some(Vec::new()));
    let mut transcript = crate::model::chat_transcript::ChatTranscript::default();
    transcript.apply(ChatEvent::Snapshot(Box::new(ChatSnapshot {
        cursor: ChatCursor {
            ..crate::service::fixtures::base_chat_cursor()
        },
        items: vec![ChatItem {
            id: "a1".to_owned(),
            position: 1,
            seq: 1,
            body: ChatItemBody::AssistantMessage {
                text: "Working on step one".to_owned(),
                state: MessageState::Completed,
            },
            ..crate::service::fixtures::base_chat_item()
        }],
        ..crate::service::fixtures::base_chat_snapshot()
    })));
    rig.shell.update(cx, |shell, _| {
        shell.chat_transcripts.insert("s1".to_owned(), transcript);
    });
    draw(cx);
    cx.run_until_parked();

    click(cx, "icon-button:transcript-reply-a1");
    draw(cx);
    assert!(cx.debug_bounds("session-replying").is_some());

    type_and_queue(&rig, cx, "Please check edge cases too.");
    let Some(QueueCommand::Add { params, .. }) = queue_call(&mut rig.script) else {
        panic!("queued prompt sent to service");
    };
    assert_eq!(params.text, "Please check edge cases too.");
    assert!(!params.text.starts_with('>'));
    let reply_ref = params
        .reply_to
        .expect("reply_to attached to AgentQueueParams");
    assert_eq!(reply_ref.item_id, "a1");
    assert_eq!(reply_ref.speaker, "Claude Code");
    assert_eq!(reply_ref.preview, "Working on step one");
    assert!(!reply_ref.is_excerpt);
}

#[gpui::test]
fn sent_user_message_quote_card_jumps_and_highlights_referenced_row(cx: &mut TestAppContext) {
    use massorca_protocol::methods::chat::{
        ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatReplyRef, ChatSnapshot, MessageState,
    };

    let (rig, cx) = session_rig(cx, vec![kind(false)], vec![chat_s1(false)]);
    let mut transcript = crate::model::chat_transcript::ChatTranscript::default();
    transcript.apply(ChatEvent::Snapshot(Box::new(ChatSnapshot {
        cursor: ChatCursor {
            ..crate::service::fixtures::base_chat_cursor()
        },
        items: vec![
            ChatItem {
                id: "a1".to_owned(),
                position: 1,
                seq: 1,
                body: ChatItemBody::AssistantMessage {
                    text: "Root cause identified in parser.".to_owned(),
                    state: MessageState::Completed,
                },
                ..crate::service::fixtures::base_chat_item()
            },
            ChatItem {
                id: "u2".to_owned(),
                position: 2,
                seq: 2,
                body: ChatItemBody::UserMessage {
                    text: "Let us patch it.".to_owned(),
                    reply_to: Some(ChatReplyRef {
                        item_id: "a1".to_owned(),
                        speaker: "Claude Code".to_owned(),
                        preview: "Root cause identified in parser.".to_owned(),
                        is_excerpt: false,
                    }),
                    annotations: Vec::new(),
                },
                ..crate::service::fixtures::base_chat_item()
            },
        ],
        ..crate::service::fixtures::base_chat_snapshot()
    })));
    rig.shell.update(cx, |shell, _| {
        shell.chat_transcripts.insert("s1".to_owned(), transcript);
    });
    draw(cx);
    cx.run_until_parked();

    assert!(cx.debug_bounds("transcript-quote-u2").is_some());
    assert!(cx.debug_bounds("transcript-row-highlighted-a1").is_none());

    click(cx, "transcript-quote-jump-u2");
    draw(cx);
    assert!(
        cx.debug_bounds("transcript-row-highlighted-a1").is_some(),
        "clicking sent quote card highlights referenced bubble"
    );
}

#[gpui::test]
fn chat_swarm_link_keeps_work_panel_closed_until_clicked_then_opens_swarm_tab(
    cx: &mut TestAppContext,
) {
    use massorca_protocol::methods::workspace_swarm::{
        WorkspaceSwarmMember, WorkspaceSwarmMemberRole, WorkspaceSwarmMemberState,
        WorkspaceSwarmMission, WorkspaceSwarmMissionStatus, WorkspaceSwarmSnapshot,
    };

    let (rig, cx) = session_rig(cx, vec![kind(false)], vec![chat_s1(false)]);
    // Opening a session auto-opens WorkPanel; collapse it first to verify Swarm start leaves it closed.
    rig.shell.update(cx, |shell, cx| {
        shell
            .model
            .close_region(crate::model::regions::Region::WorkPanel);
        cx.notify();
    });
    rig.updates
        .send(StoreUpdate::WorkspaceSwarmRead {
            coordinator_session_id: "s1".to_owned(),
            swarm: Some(WorkspaceSwarmSnapshot {
                mission: WorkspaceSwarmMission {
                    id: "m-chat".to_owned(),
                    workspace_id: "w1".to_owned(),
                    coordinator_session_id: "s1".to_owned(),
                    title: "Inspect workspace files".to_owned(),
                    goal: "Inspect workspace files".to_owned(),
                    status: WorkspaceSwarmMissionStatus::Active,
                    created_at_ms: 1,
                    updated_at_ms: 2,
                    closed_at_ms: None,
                },
                members: vec![WorkspaceSwarmMember {
                    id: "mem-w1".to_owned(),
                    mission_id: "m-chat".to_owned(),
                    name: "pdf-reader".to_owned(),
                    role: WorkspaceSwarmMemberRole::Worker,
                    session_id: Some("s-w1".to_owned()),
                    kind: Some("claude".to_owned()),
                    model: None,
                    effort: None,
                    task_title: Some("Read PDFs".to_owned()),
                    state: WorkspaceSwarmMemberState::Working,
                    created_at_ms: 1,
                    updated_at_ms: 2,
                }],
                messages: Vec::new(),
                head_seq: 0,
                threads: Vec::new(),
                tasks: Vec::new(),
            }),
        })
        .expect("send swarm snapshot");
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, _| {
        assert!(
            !shell
                .model()
                .region_visible(crate::model::regions::Region::WorkPanel),
            "WorkPanel must stay closed when Swarm starts"
        );
    });
    assert!(
        cx.debug_bounds("session-swarm-link").is_some(),
        "clickable Swarm link with Swarm icon renders in chat"
    );

    click(cx, "session-swarm-link");
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, _| {
        assert!(
            shell
                .model()
                .region_visible(crate::model::regions::Region::WorkPanel),
            "clicking Swarm link opens WorkPanel"
        );
        assert_eq!(
            shell.side_questions.selection.selected_swarm("w1"),
            Some("m-chat")
        );
    });
    assert!(
        cx.debug_bounds("workspace-swarm-panel").is_some(),
        "clicking Swarm link renders the Workspace Swarm panel"
    );
}

#[gpui::test]
fn chat_teamwork_link_keeps_work_panel_closed_until_clicked_then_opens_teamwork_tab(
    cx: &mut TestAppContext,
) {
    use crate::model::regions::Region;
    use crate::service::TeamworkSnapshot;
    use massorca_protocol::methods::orchestration::{
        OrchestrationMode, OrchestrationRun, RunPhase,
    };

    let (rig, cx) = session_rig(cx, vec![kind(false)], vec![chat_s1(false)]);
    rig.shell.update(cx, |shell, cx| {
        shell.model.close_region(Region::WorkPanel);
        cx.notify();
    });
    let snapshot = |id: &str, session: &str, created_at_ms| TeamworkSnapshot {
        run: OrchestrationRun {
            id: id.to_owned(),
            title: format!("Review {id}"),
            origin_session_id: Some(session.to_owned()),
            base_workspace_id: Some("w1".to_owned()),
            mode: Some(OrchestrationMode::Teamwork),
            phase: Some(RunPhase::Running),
            created_at_ms,
            ..Default::default()
        },
        ..Default::default()
    };
    let other = snapshot("other", "s2", 3);
    rig.updates
        .send(StoreUpdate::TeamworkRunsResync(vec![other.clone()]))
        .expect("another session's run");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("session-teamwork-link").is_none());

    rig.updates
        .send(StoreUpdate::TeamworkRunsResync(vec![
            other.clone(),
            snapshot("new", "s1", 2),
            snapshot("old", "s1", 1),
        ]))
        .expect("session teamwork runs");
    cx.run_until_parked();
    draw(cx);
    // A newly active Teamwork Run auto-opens the Work panel once on the newest run.
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.model().region_visible(Region::WorkPanel));
        assert_eq!(
            shell.side_questions.selection.selected_teamwork("w1"),
            Some("new")
        );
    });
    assert!(cx.debug_bounds("session-teamwork-link").is_some());

    // Once the user closes the Work panel, subsequent resyncs do not fight them until clicked.
    rig.shell.update(cx, |shell, cx| {
        shell.model.close_region(Region::WorkPanel);
        cx.notify();
    });
    rig.updates
        .send(StoreUpdate::TeamworkRunsResync(vec![
            other,
            snapshot("new", "s1", 2),
            snapshot("old", "s1", 1),
        ]))
        .expect("resync after user close");
    cx.run_until_parked();
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        assert!(!shell.model().region_visible(Region::WorkPanel));
    });

    click(cx, "session-teamwork-link");
    cx.run_until_parked();
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.model().region_visible(Region::WorkPanel));
        assert_eq!(
            shell.side_questions.selection.selected_teamwork("w1"),
            Some("new")
        );
    });
    assert!(cx.debug_bounds("teamwork-run-view-new").is_some());
}

#[gpui::test]
fn multi_run_teamwork_auto_opens_work_panel_and_renders_inline_gate_callout_actions(
    cx: &mut TestAppContext,
) {
    use crate::model::regions::Region;
    use crate::service::{Command, TeamworkSnapshot};
    use crate::shell::work_panel_teamwork::TeamworkPanelTab;
    use massorca_protocol::methods::orchestration::{
        GateStatus, GateType, OrchestrationMode, OrchestrationRun, RunGate, RunPhase,
    };

    let (mut rig, cx) = session_rig(cx, vec![kind(false)], vec![chat_s1(false)]);

    let run1 = TeamworkSnapshot {
        run: OrchestrationRun {
            id: "run-1".to_owned(),
            title: "Run #1".to_owned(),
            origin_session_id: Some("s1".to_owned()),
            base_workspace_id: Some("w1".to_owned()),
            mode: Some(OrchestrationMode::Teamwork),
            phase: Some(RunPhase::Completed),
            created_at_ms: 100,
            ..Default::default()
        },
        ..Default::default()
    };
    rig.updates
        .send(StoreUpdate::TeamworkRunsResync(vec![run1.clone()]))
        .expect("run 1");
    cx.run_until_parked();
    rig.shell.update(cx, |shell, cx| {
        shell.select_teamwork_tab("w1", "run-1", cx);
        shell.model.close_region(Region::WorkPanel);
        cx.notify();
    });
    draw(cx);

    let run2 = TeamworkSnapshot {
        run: OrchestrationRun {
            id: "run-2".to_owned(),
            title: "Run #2".to_owned(),
            origin_session_id: Some("s1".to_owned()),
            base_workspace_id: Some("w2".to_owned()),
            mode: Some(OrchestrationMode::Teamwork),
            phase: Some(RunPhase::AwaitingPlanApproval),
            created_at_ms: 200,
            ..Default::default()
        },
        gates: vec![RunGate {
            id: "g-plan-2".to_owned(),
            run_id: "run-2".to_owned(),
            milestone_id: None,
            task_id: None,
            gate_type: GateType::PlanApproval,
            title: "Approve Run #2 plan".to_owned(),
            body: "Review milestone plan before execution.".to_owned(),
            options: Vec::new(),
            status: GateStatus::Pending,
            decision: None,
            resolved_by: None,
            created_at_ms: 201,
            resolved_at_ms: None,
        }],
        ..Default::default()
    };
    rig.updates
        .send(StoreUpdate::TeamworkRunsResync(vec![run1, run2]))
        .expect("run 2 with pending gate");
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.model().region_visible(Region::WorkPanel));
        assert_eq!(
            shell.side_questions.selection.selected_teamwork("w1"),
            Some("run-2"),
            "overrides stale Run #1 selection in w1"
        );
        assert_eq!(
            shell.work_panel_teamwork.tab_for("run-2"),
            TeamworkPanelTab::Overview
        );
    });
    assert!(cx.debug_bounds("teamwork-run-view-run-2").is_some());
    assert!(cx.debug_bounds("session-teamwork-gate-g-plan-2").is_some());
    assert!(
        cx.debug_bounds("button:session-tw-gate-g-plan-2-approve")
            .is_some()
    );
    assert!(
        cx.debug_bounds("button:session-tw-gate-g-plan-2-reject")
            .is_some()
    );
    assert!(
        cx.debug_bounds("button:session-tw-gate-g-plan-2-review")
            .is_some()
    );

    // Review button re-opens WorkPanel if the user collapsed it.
    rig.shell.update(cx, |shell, cx| {
        shell.model.close_region(Region::WorkPanel);
        cx.notify();
    });
    draw(cx);
    click(cx, "button:session-tw-gate-g-plan-2-review");
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.model().region_visible(Region::WorkPanel));
        assert_eq!(
            shell.side_questions.selection.selected_teamwork("w1"),
            Some("run-2")
        );
    });

    // Clicking Approve sends ResolveGate(Approved) and busy state blocks duplicate submits.
    while rig.script.next().is_some() {}
    click(cx, "button:session-tw-gate-g-plan-2-approve");
    draw(cx);
    let approve_cmd = std::iter::from_fn(|| rig.script.next())
        .find_map(|cmd| match cmd {
            Command::Teamwork(tw) => Some(tw),
            _ => None,
        })
        .expect("expected Teamwork ResolveGate(Approved) command");
    let approve_debug = format!("{approve_cmd:?}");
    assert!(
        approve_debug.contains("ResolveGate")
            && approve_debug.contains("g-plan-2")
            && approve_debug.contains("Approved"),
        "expected ResolveGate(Approved) for g-plan-2, got {approve_debug}"
    );
    click(cx, "button:session-tw-gate-g-plan-2-approve");
    let duplicate =
        std::iter::from_fn(|| rig.script.next()).any(|cmd| matches!(cmd, Command::Teamwork(_)));
    assert!(
        !duplicate,
        "in-flight busy_runs must block duplicate Approve clicks"
    );
    drop(approve_cmd);
    cx.run_until_parked();
    draw(cx);

    // Clicking Reject sends ResolveGate(Rejected).
    click(cx, "button:session-tw-gate-g-plan-2-reject");
    let reject_cmd = std::iter::from_fn(|| rig.script.next())
        .find_map(|cmd| match cmd {
            Command::Teamwork(tw) => Some(tw),
            _ => None,
        })
        .expect("expected Teamwork ResolveGate(Rejected) command");
    let reject_debug = format!("{reject_cmd:?}");
    assert!(
        reject_debug.contains("ResolveGate")
            && reject_debug.contains("g-plan-2")
            && reject_debug.contains("Rejected"),
        "expected ResolveGate(Rejected) for g-plan-2, got {reject_debug}"
    );
}

#[gpui::test]
fn closing_completed_teamwork_tab_and_clicking_composer_pill_reopens_same_and_cross_workspace(
    cx: &mut TestAppContext,
) {
    use crate::model::regions::Region;
    use crate::service::TeamworkSnapshot;
    use massorca_protocol::methods::orchestration::{
        OrchestrationMode, OrchestrationRun, RunPhase,
    };

    for (run_id, base_ws, view_selector) in [
        ("run-same-ws", "w1", "teamwork-run-view-run-same-ws"),
        ("run-cross-ws", "w2", "teamwork-run-view-run-cross-ws"),
    ] {
        let (rig, cx) = session_rig(cx, vec![kind(false)], vec![chat_s1(false)]);
        let completed = TeamworkSnapshot {
            run: OrchestrationRun {
                id: run_id.to_owned(),
                title: format!("Completed {run_id}"),
                origin_session_id: Some("s1".to_owned()),
                base_workspace_id: Some(base_ws.to_owned()),
                mode: Some(OrchestrationMode::Teamwork),
                phase: Some(RunPhase::Completed),
                created_at_ms: 100,
                ..Default::default()
            },
            ..Default::default()
        };
        rig.updates
            .send(StoreUpdate::TeamworkRunsResync(vec![completed]))
            .expect("completed run");
        cx.run_until_parked();
        rig.shell.update(cx, |shell, cx| {
            shell.open_teamwork_work_panel("w1", run_id, cx);
        });
        draw(cx);
        assert!(cx.debug_bounds(view_selector).is_some());

        // Close the completed Teamwork tab: Work Panel becomes empty.
        rig.shell.update(cx, |shell, cx| {
            shell.close_teamwork_tab(run_id, cx);
        });
        cx.run_until_parked();
        draw(cx);
        assert!(
            cx.debug_bounds(view_selector).is_none(),
            "closing completed Teamwork tab must leave Work Panel without the run view"
        );

        // Clicking the composer pill un-dismisses, restores, selects, and renders the run view.
        click(cx, "session-teamwork-link");
        cx.run_until_parked();
        draw(cx);
        rig.shell.read_with(cx, |shell, cx| {
            assert!(shell.model().region_visible(Region::WorkPanel));
            assert_eq!(
                shell.side_questions.selection.selected_teamwork("w1"),
                Some(run_id)
            );
            let tabs = shell.workspace_teamwork_tabs(shell.store.read(cx).state(), "w1");
            assert!(tabs.iter().any(|tab| tab.run_id == run_id));
        });
        assert!(
            cx.debug_bounds(view_selector).is_some(),
            "clicking composer pill must render {view_selector} for base_workspace_id={base_ws}"
        );
    }
}

#[gpui::test]
fn ask_gate_on_subsequent_teamwork_run_renders_inline_options_and_resolves_gate(
    cx: &mut TestAppContext,
) {
    use crate::service::{Command, TeamworkSnapshot};
    use massorca_protocol::methods::orchestration::{
        GateStatus, GateType, OrchestrationMode, OrchestrationRun, RunGate, RunPhase,
    };

    let (mut rig, cx) = session_rig(cx, vec![kind(false)], vec![chat_s1(false)]);
    let run1 = TeamworkSnapshot {
        run: OrchestrationRun {
            id: "run-1".to_owned(),
            title: "Run #1".to_owned(),
            origin_session_id: Some("s1".to_owned()),
            base_workspace_id: Some("w1".to_owned()),
            mode: Some(OrchestrationMode::Teamwork),
            phase: Some(RunPhase::Completed),
            created_at_ms: 100,
            ..Default::default()
        },
        ..Default::default()
    };
    let run2 = TeamworkSnapshot {
        run: OrchestrationRun {
            id: "run-2".to_owned(),
            title: "Run #2".to_owned(),
            origin_session_id: Some("s1".to_owned()),
            base_workspace_id: Some("w2".to_owned()),
            mode: Some(OrchestrationMode::Teamwork),
            phase: Some(RunPhase::Running),
            created_at_ms: 200,
            ..Default::default()
        },
        gates: vec![RunGate {
            id: "g-ask-2".to_owned(),
            run_id: "run-2".to_owned(),
            milestone_id: None,
            task_id: None,
            gate_type: GateType::Ask,
            title: "Choose deployment target".to_owned(),
            body: "Which target should workers configure?".to_owned(),
            options: vec!["Staging".to_owned(), "Production".to_owned()],
            status: GateStatus::Pending,
            decision: None,
            resolved_by: None,
            created_at_ms: 201,
            resolved_at_ms: None,
        }],
        ..Default::default()
    };
    rig.updates
        .send(StoreUpdate::TeamworkRunsResync(vec![run1, run2]))
        .expect("runs with ask gate");
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("session-teamwork-gate-g-ask-2").is_some());
    assert!(
        cx.debug_bounds("button:session-tw-gate-g-ask-2-opt-0")
            .is_some()
    );
    assert!(
        cx.debug_bounds("button:session-tw-gate-g-ask-2-opt-1")
            .is_some()
    );
    assert!(
        cx.debug_bounds("button:session-tw-gate-g-ask-2-review")
            .is_some()
    );

    while rig.script.next().is_some() {}
    click(cx, "button:session-tw-gate-g-ask-2-opt-1");
    let ask_cmd = std::iter::from_fn(|| rig.script.next())
        .find_map(|cmd| match cmd {
            Command::Teamwork(tw) => Some(tw),
            _ => None,
        })
        .expect("expected Teamwork ResolveGate(Resolved, Production) command");
    let debug = format!("{ask_cmd:?}");
    assert!(
        debug.contains("ResolveGate")
            && debug.contains("g-ask-2")
            && debug.contains("Resolved")
            && debug.contains("Production"),
        "expected ResolveGate(Resolved, Production) for g-ask-2, got {debug}"
    );
}

#[gpui::test]
fn chat_teamwork_strip_shows_running_workers_waiting_gate_and_completed_clearing_phase1_waiting(
    cx: &mut TestAppContext,
) {
    use crate::service::TeamworkSnapshot;
    use massorca_protocol::methods::agents::Outcome;
    use massorca_protocol::methods::orchestration::{
        DispatchStatus, GateStatus, GateType, OrchestrationMode, OrchestrationRole,
        OrchestrationRun, RunDispatch, RunGate, RunPhase,
    };
    use massorca_ui::components::agent_status::AgentState as GlyphState;

    let mut s1 = chat_s1(false);
    s1.activity = Some(Activity {
        state: ActivityState::Done,
        outcome: Some(Outcome::Success),
        at_ms: 10,
        ..crate::service::fixtures::base_activity()
    });
    s1.result = Some("```massorca-checklist\n- [~] Phase 1\n```".to_owned());

    let (rig, cx) = session_rig(cx, vec![kind(false)], vec![s1]);

    let make_worker = |id: &str, status: DispatchStatus| RunDispatch {
        id: id.to_owned(),
        run_id: "run-1".to_owned(),
        task_id: None,
        role: OrchestrationRole::Worker,
        session_id: Some(format!("s-{id}")),
        workspace_id: Some("w1".to_owned()),
        kind: "claude".to_owned(),
        model: None,
        effort: None,
        branch: None,
        status,
        attempt: 1,
        prompt_path: "PROMPT.md".to_owned(),
        summary: None,
        error: None,
        last_activity_at_ms: Some(10),
        started_at_ms: 10,
        finished_at_ms: None,
    };

    let active = TeamworkSnapshot {
        run: OrchestrationRun {
            id: "run-1".to_owned(),
            title: "Ship M3".to_owned(),
            origin_session_id: Some("s1".to_owned()),
            base_workspace_id: Some("w1".to_owned()),
            mode: Some(OrchestrationMode::Teamwork),
            phase: Some(RunPhase::Running),
            created_at_ms: 10,
            ..Default::default()
        },
        dispatches: vec![
            make_worker("w1", DispatchStatus::Running),
            make_worker("w2", DispatchStatus::Starting),
        ],
        ..Default::default()
    };

    // 1. Active Teamwork run with 2 workers and 0 pending gates -> Running indicator + "2 workers running".
    let (glyph, label, _) = super::session_view::teamwork_strip_status(&active);
    assert_eq!(glyph, GlyphState::Running);
    assert_eq!(label, "2 workers running");

    rig.updates
        .send(StoreUpdate::TeamworkRunsResync(vec![active.clone()]))
        .expect("active teamwork run");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("session-teamwork-status-running").is_some());
    assert!(cx.debug_bounds("session-teamwork-status-waiting").is_none());

    // 2. Pending gate -> Waiting indicator + "Waiting on approval".
    let mut gated = active.clone();
    gated.gates.push(RunGate {
        id: "g1".to_owned(),
        run_id: "run-1".to_owned(),
        milestone_id: None,
        task_id: None,
        gate_type: GateType::PlanApproval,
        title: "Approve plan".to_owned(),
        body: "Review plan".to_owned(),
        options: Vec::new(),
        status: GateStatus::Pending,
        decision: None,
        resolved_by: None,
        created_at_ms: 10,
        resolved_at_ms: None,
    });
    let (glyph, label, _) = super::session_view::teamwork_strip_status(&gated);
    assert_eq!(glyph, GlyphState::Waiting);
    assert_eq!(label, "Waiting on approval");

    rig.updates
        .send(StoreUpdate::TeamworkRunsResync(vec![gated]))
        .expect("gated teamwork run");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("session-teamwork-status-waiting").is_some());
    assert!(cx.debug_bounds("session-teamwork-status-running").is_none());

    // 3. Completed run clears stale Phase 1 waiting -> Done indicator + "Completed".
    let mut completed = active;
    completed.run.phase = Some(RunPhase::Completed);
    for dispatch in &mut completed.dispatches {
        dispatch.status = DispatchStatus::Completed;
    }
    let (glyph, label, _) = super::session_view::teamwork_strip_status(&completed);
    assert_eq!(glyph, GlyphState::Done);
    assert_eq!(label, "Completed");

    rig.updates
        .send(StoreUpdate::TeamworkRunsResync(vec![completed]))
        .expect("completed teamwork run");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("session-teamwork-status-done").is_some());
    assert!(cx.debug_bounds("session-teamwork-status-waiting").is_none());
}

#[gpui::test]
fn massorca_question_card_sends_answer_without_clearing_composer_and_settles_on_reply(
    cx: &mut TestAppContext,
) {
    use massorca_protocol::methods::chat::{
        ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatSnapshot, MessageState,
    };

    let (mut rig, cx) = session_rig(cx, vec![kind(false)], vec![chat_s1(false)]);
    let item = |id: &str, position: u64, body: ChatItemBody| ChatItem {
        id: id.to_owned(),
        position,
        seq: position,
        body,
        ..crate::service::fixtures::base_chat_item()
    };
    let question_markdown = "Let's decide the auth flow:\n\n```massorca-question\nquestion: Which biometric fallback should we use?\ncontext: RENIEC can time out at peak hours.\nmulti: false\n- (Recommended) Fallback to OTP — Keeps onboarding conversion\n- Block signup — Strict zero-fallback\n```";
    let mut transcript = crate::model::chat_transcript::ChatTranscript::default();
    transcript.apply(ChatEvent::Snapshot(Box::new(ChatSnapshot {
        cursor: ChatCursor {
            ..crate::service::fixtures::base_chat_cursor()
        },
        items: vec![item(
            "grill-1",
            1,
            ChatItemBody::AssistantMessage {
                text: question_markdown.to_owned(),
                state: MessageState::Completed,
            },
        )],
        ..crate::service::fixtures::base_chat_snapshot()
    })));
    rig.shell.update(cx, |shell, cx| {
        shell.chat_transcripts.insert("s1".to_owned(), transcript);
        let composer = shell.session_composer("s1", cx);
        composer.update(cx, |composer, cx| {
            composer.set_draft("unrelated draft note", cx);
        });
    });
    draw(cx);
    cx.run_until_parked();

    assert!(cx.debug_bounds("question-card-grill-1-q-0").is_some());
    let opt = cx
        .debug_bounds("question-option-grill-1-q-0-0")
        .expect("recommended option bounds");
    cx.simulate_click(opt.center(), Modifiers::none());
    draw(cx);
    let submit = cx
        .debug_bounds("button:question-submit-grill-1-q-0")
        .expect("submit button bounds");
    cx.simulate_click(submit.center(), Modifiers::none());
    cx.run_until_parked();

    // Immediately marked Sending in flight before the RPC round-trip finishes so "waiting for you" clears on click.
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.session_calls.get("s1"),
            Some(&super::session_view::SessionCall::Sending),
            "answering a question must mark the session in-flight immediately"
        );
    });

    let (params, reply) = prompt_call(&mut rig.script).expect("question answer calls agent.prompt");
    assert_eq!(params.session, "s1");
    assert_eq!(params.text, "Fallback to OTP");
    let _ = reply.send(Ok(PromptReceipt {
        receipt: ReceiptKind::HandedToTerminal,
        bytes: 15,
    }));
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.session_calls.get("s1"),
            None,
            "in-flight Sending clears once the answer round-trip finishes"
        );
    });

    // Unrelated composer draft stays intact.
    rig.shell.update(cx, |shell, cx| {
        let composer = shell.session_composer("s1", cx);
        assert_eq!(composer.read(cx).draft(cx), "unrelated draft note");
    });

    // Once the user's answer appears in the transcript stream, the card settles.
    rig.shell.update(cx, |shell, cx| {
        if let Some(t) = shell.chat_transcripts.get_mut("s1") {
            t.apply(ChatEvent::Snapshot(Box::new(ChatSnapshot {
                cursor: ChatCursor {
                    ..crate::service::fixtures::base_chat_cursor()
                },
                items: vec![
                    item(
                        "grill-1",
                        1,
                        ChatItemBody::AssistantMessage {
                            text: question_markdown.to_owned(),
                            state: MessageState::Completed,
                        },
                    ),
                    item(
                        "user-reply",
                        2,
                        ChatItemBody::UserMessage {
                            text: "Fallback to OTP".to_owned(),
                            reply_to: None,
                            annotations: Vec::new(),
                        },
                    ),
                ],
                ..crate::service::fixtures::base_chat_snapshot()
            })));
        }
        cx.notify();
    });
    draw(cx);
    assert!(
        cx.debug_bounds("question-card-answered-grill-1-q-0")
            .is_some()
    );
    assert!(cx.debug_bounds("question-card-grill-1-q-0").is_none());
    // Prose copy button is present, while the consumed question answer is not duplicated as a separate user bubble.
    assert!(
        cx.debug_bounds("icon-button:transcript-copy-grill-1")
            .is_some()
    );
    assert!(
        cx.debug_bounds("icon-button:transcript-copy-user-reply")
            .is_none()
    );
}

#[gpui::test]
fn massorca_question_card_interrupts_lingering_chat_turn_sends_prompt_and_falls_back_to_queue(
    cx: &mut TestAppContext,
) {
    use massorca_protocol::methods::chat::{
        ChatCursor, ChatEvent, ChatInterrupted, ChatItem, ChatItemBody, ChatSnapshot, MessageState,
    };

    let mut running = chat_s1(false);
    running.activity = Some(Activity {
        state: ActivityState::Working,
        ..crate::service::fixtures::base_activity()
    });
    let (mut rig, cx) = session_rig(cx, vec![kind(true)], vec![running]);
    let item = |id: &str, position: u64, body: ChatItemBody| ChatItem {
        id: id.to_owned(),
        position,
        seq: position,
        body,
        ..crate::service::fixtures::base_chat_item()
    };
    let question_markdown = "```massorca-question\nquestion: Deploy strategy?\n- (Recommended) Canary — Safer rollout\n- Big bang — Faster cutover\n```";
    let mut transcript = crate::model::chat_transcript::ChatTranscript::default();
    transcript.apply(ChatEvent::Snapshot(Box::new(ChatSnapshot {
        cursor: ChatCursor {
            ..crate::service::fixtures::base_chat_cursor()
        },
        items: vec![item(
            "plan-1",
            1,
            ChatItemBody::AssistantMessage {
                text: question_markdown.to_owned(),
                state: MessageState::Completed,
            },
        )],
        ..crate::service::fixtures::base_chat_snapshot()
    })));
    rig.shell.update(cx, |shell, _| {
        shell.chat_transcripts.insert("s1".to_owned(), transcript);
    });
    draw(cx);
    cx.run_until_parked();

    // First attempt: chat turn still reports Working -> interrupts lingering turn cleanly,
    // then agent.prompt still refuses AGENT_BUSY -> falls back to agent.queue which fails here so
    // the card recovers back to Pending with a session notice.
    let opt = cx
        .debug_bounds("question-option-plan-1-q-0-0")
        .expect("option bounds");
    cx.simulate_click(opt.center(), Modifiers::none());
    cx.run_until_parked();
    let submit = cx
        .debug_bounds("button:question-submit-plan-1-q-0")
        .expect("submit button bounds");
    cx.simulate_click(submit.center(), Modifiers::none());
    cx.run_until_parked();

    let (int_session, int_reply) = interrupt_call(&mut rig.script)
        .expect("working chat session must interrupt lingering turn first");
    assert_eq!(int_session, "s1");
    let _ = int_reply.send(Ok(ChatInterrupted {
        interrupted: true,
        turn: Some("t1".to_owned()),
    }));
    cx.run_until_parked();

    let (params, prompt_reply) =
        prompt_call(&mut rig.script).expect("answer calls agent.prompt after interrupt");
    assert_eq!(params.session, "s1");
    assert_eq!(params.text, "Canary");
    let _ = prompt_reply.send(Err(Refusal::Failed {
        code: codes::AGENT_BUSY.to_owned(),
        message: "still busy".to_owned(),
    }));
    cx.run_until_parked();

    let Some(QueueCommand::Add { params, reply }) = queue_call(&mut rig.script) else {
        panic!("agent.prompt AGENT_BUSY after interrupt must fall back to agent.queue");
    };
    assert_eq!(params.session, "s1");
    assert_eq!(params.text, "Canary");
    let _ = reply.send(Err(Refusal::Failed {
        code: "queue.full".to_owned(),
        message: "queue temporarily full".to_owned(),
    }));
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("question-card-plan-1-q-0").is_some());
    assert!(
        rig.shell
            .read_with(cx, |shell, _| shell.session_notices.contains_key("s1"))
    );

    // Retry succeeds directly via agent.prompt right after interrupt without wedging on the queue:
    let submit_retry = cx
        .debug_bounds("button:question-submit-plan-1-q-0")
        .expect("submit button bounds on retry");
    cx.simulate_click(submit_retry.center(), Modifiers::none());
    cx.run_until_parked();
    let (int_session, int_reply) =
        interrupt_call(&mut rig.script).expect("retry interrupts lingering turn");
    assert_eq!(int_session, "s1");
    let _ = int_reply.send(Ok(ChatInterrupted {
        interrupted: false,
        turn: None,
    }));
    cx.run_until_parked();

    let (params, prompt_reply) =
        prompt_call(&mut rig.script).expect("retry calls agent.prompt directly");
    assert_eq!(params.text, "Canary");
    let _ = prompt_reply.send(Ok(PromptReceipt {
        receipt: ReceiptKind::HandedToTerminal,
        bytes: 6,
    }));
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("question-card-answered-plan-1-q-0")
            .is_some(),
        "question answer must settle immediately once delivered"
    );
    assert!(cx.debug_bounds("question-card-plan-1-q-0").is_none());
}

#[gpui::test]
fn sending_chat_prompt_with_browser_element_annotations_serializes_context_and_clears_on_accept(
    cx: &mut TestAppContext,
) {
    use massorca_protocol::methods::chat::RunType;
    use massorca_ui::components::composer::{ElementAnnotation, ElementBounds};

    let mut chat = s1(false, None);
    chat.run = RunType::Chat;
    chat.terminal_id = None;
    let (mut rig, cx) = session_rig(cx, vec![kind(true)], vec![chat]);
    let composer = composer_of(&rig, cx);

    // Attach an element annotation, edit its comment, and type a message.
    composer.update(cx, |c, cx| {
        let id = c.add_element_annotation(
            ElementAnnotation {
                id: 0,
                tab_id: Some("browser-1".into()),
                tag: "a".into(),
                selector: "header > a.nav-docs".into(),
                element_id: None,
                classes: vec!["nav-docs".into()],
                display_name: "Docs".into(),
                text_snippet: "Docs".into(),
                bounds: ElementBounds {
                    x: 80,
                    y: 12,
                    width: 48,
                    height: 24,
                },
                page_url: "http://localhost:3000/".into(),
                page_title: "Landing".into(),
                comment: "Old note".into(),
                preview: None,
            },
            cx,
        );
        c.update_element_annotation_comment(id, "Open docs in a new tab", cx);
        c.set_draft("Please update this nav link.", cx);
    });
    draw(cx);
    assert!(cx.debug_bounds("composer-annotation-chip-1").is_some());

    // Queueing mode toggle rebuilds the composer while preserving both draft and element annotations.
    rig.updates
        .send(StoreUpdate::AgentQueuesResync(s1_queue(Vec::new())))
        .expect("store listens");
    cx.run_until_parked();
    let rebuilt = composer_of(&rig, cx);
    rebuilt.read_with(cx, |c, cx| {
        assert_eq!(c.draft(cx), "Please update this nav link.");
        assert_eq!(c.element_annotations().len(), 1);
        assert_eq!(c.element_annotations()[0].comment, "Open docs in a new tab");
    });

    // Clicking Send keeps the user-facing message clean (no raw CSS selectors or comment dump)
    // while sending full technical metadata in `wire_prompt` and structured `annotations`.
    click(cx, "composer-primary");
    let (params, reply) = prompt_call(&mut rig.script).expect("prompt sent with annotations");
    assert_eq!(params.session, "s1");
    assert_eq!(params.text, "Please update this nav link.");
    assert!(!params.text.contains("header > a.nav-docs"));
    assert!(!params.text.contains("[Docs]"));
    assert_eq!(params.annotations.len(), 1);
    assert_eq!(params.annotations[0].label, "Docs");
    assert_eq!(params.annotations[0].selector, "header > a.nav-docs");
    assert_eq!(params.annotations[0].page_url, "http://localhost:3000/");
    assert_eq!(params.annotations[0].page_title.as_deref(), Some("Landing"));
    assert_eq!(params.annotations[0].comment, "Open docs in a new tab");

    let wire = params
        .wire_prompt
        .as_deref()
        .expect("wire_prompt carries full browser annotation context");
    assert!(wire.contains("[Browser Element Annotations]"));
    assert!(wire.contains("Tab: browser-1"));
    assert!(wire.contains("header > a.nav-docs"));
    assert!(wire.contains("http://localhost:3000/"));
    assert!(wire.contains("Comment: Open docs in a new tab"));
    assert!(wire.contains("massorca browser eval"));
    assert!(wire.ends_with("Please update this nav link."));

    // Accepting the prompt clears both draft text and attached annotations.
    reply
        .send(Ok(PromptReceipt {
            receipt: ReceiptKind::HandedToTerminal,
            bytes: params.text.len() as u64,
        }))
        .expect("shell waits");
    cx.run_until_parked();
    draw(cx);

    rebuilt.read_with(cx, |c, cx| {
        assert_eq!(c.draft(cx), "");
        assert!(c.element_annotations().is_empty());
    });
    assert!(cx.debug_bounds("composer-annotation-chip-1").is_none());
}

#[gpui::test]
fn queueing_chat_prompt_with_annotations_keeps_text_clean_and_passes_structured_preview(
    cx: &mut TestAppContext,
) {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use massorca_protocol::methods::chat::RunType;
    use massorca_ui::components::composer::{ElementAnnotation, ElementBounds, ElementPreview};

    const TINY_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8,
        0xCF, 0xC0, 0x50, 0x0F, 0x00, 0x04, 0x85, 0x01, 0x80, 0x84, 0xA9, 0x8C, 0x21, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    let mut chat = s1(false, Some(ActivityState::Working));
    chat.run = RunType::Chat;
    chat.terminal_id = None;
    let (mut rig, cx) = queue_rig(cx, vec![kind(true)], vec![chat], s1_queue(Vec::new()));
    let composer = composer_of(&rig, cx);
    let preview = ElementPreview::from_png(TINY_PNG.to_vec(), 96, 32).expect("valid png");

    composer.update(cx, |c, cx| {
        c.add_element_annotation(
            ElementAnnotation {
                id: 0,
                tab_id: Some("browser-1".into()),
                tag: "button".into(),
                selector: "button.modo-ia".into(),
                element_id: None,
                classes: vec!["modo-ia".into()],
                display_name: "Modo IA".into(),
                text_snippet: "Modo IA".into(),
                bounds: ElementBounds {
                    x: 10,
                    y: 20,
                    width: 96,
                    height: 32,
                },
                page_url: "http://localhost:3000/".into(),
                page_title: "App".into(),
                comment: "cambiar texto a \"Modo AI\"".into(),
                preview: Some(preview),
            },
            cx,
        );
    });
    draw(cx);
    while rig.script.next().is_some() {}
    click(cx, "composer-primary");

    let Some(Command::AgentQueue(QueueCommand::Add { params, reply })) = rig.script.next() else {
        panic!("expected AgentQueue::Add command");
    };
    assert_eq!(params.session, "s1");
    assert_eq!(params.text, "");
    assert_eq!(params.annotations.len(), 1);
    assert_eq!(params.annotations[0].label, "Modo IA");
    assert_eq!(params.annotations[0].comment, "cambiar texto a \"Modo AI\"");
    assert_eq!(
        params.annotations[0].preview_png_base64.as_deref(),
        Some(STANDARD.encode(TINY_PNG).as_str())
    );
    assert_eq!(params.annotations[0].preview_width, Some(96));
    assert_eq!(params.annotations[0].preview_height, Some(32));
    let wire = params
        .wire_prompt
        .as_deref()
        .expect("wire_prompt carries annotation details");
    assert!(wire.contains("button.modo-ia"));
    assert!(wire.contains("cambiar texto a \"Modo AI\""));

    let _ = reply.send(Ok(queued("q1", "s1", 1)));
    cx.run_until_parked();
}

#[gpui::test]
fn open_file_transcript_action_normalizes_workspace_paths_and_scrolls_to_line(
    cx: &mut TestAppContext,
) {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use massorca_protocol::methods::chat::RunType;
    use massorca_protocol::methods::files::FileRead;
    use massorca_ui::components::transcript::TranscriptAction;

    let mut chat = s1(false, None);
    chat.run = RunType::Chat;
    chat.terminal_id = None;
    let (mut rig, cx) = session_rig(cx, vec![kind(true)], vec![chat]);
    let ws_path = rig.shell.read_with(cx, |shell, cx| {
        shell
            .store
            .read(cx)
            .state()
            .workspace("w1")
            .expect("w1 exists")
            .path
            .clone()
    });

    // 1. Workspace-relative path with 1-based line opens editor tab and scrolls after load.
    while rig.script.next().is_some() {}
    cx.update(|window, cx| {
        rig.shell.update(cx, |shell, cx| {
            shell.answer_transcript(
                "s1",
                TranscriptAction::OpenFile {
                    path: "./src/main.rs".into(),
                    line: Some(4),
                },
                window,
                cx,
            );
        });
    });
    cx.run_until_parked();
    let Some(Command::Files(crate::service::FileCommand::Read { params, reply })) =
        rig.script.next()
    else {
        panic!("expected file.read for relative path");
    };
    assert_eq!(params.workspace, "w1");
    assert_eq!(params.path, "src/main.rs");
    let _ = reply.send(Ok(FileRead {
        path: "src/main.rs".into(),
        size: 30,
        offset: 0,
        content_base64: Some(STANDARD.encode("l1\nl2\nl3\nl4\nl5\n")),
        binary: false,
        too_large: false,
    }));
    cx.run_until_parked();
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        let tabs = shell.editor_tabs_for_workspace("w1");
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].rel_path, "src/main.rs");
        assert!(!tabs[0].loading);
    });

    // 2. Absolute path inside workspace root normalizes to relative Work Panel tab.
    let abs_inside = std::path::Path::new(&ws_path)
        .join("src")
        .join("lib.rs")
        .to_string_lossy()
        .into_owned();
    cx.update(|window, cx| {
        rig.shell.update(cx, |shell, cx| {
            shell.answer_transcript(
                "s1",
                TranscriptAction::OpenFile {
                    path: abs_inside.into(),
                    line: None,
                },
                window,
                cx,
            );
        });
    });
    cx.run_until_parked();
    let Some(Command::Files(crate::service::FileCommand::Read { params, reply })) =
        rig.script.next()
    else {
        panic!("expected file.read for absolute path inside workspace");
    };
    assert_eq!(params.path, "src/lib.rs");
    let _ = reply.send(Ok(FileRead {
        path: "src/lib.rs".into(),
        size: 8,
        offset: 0,
        content_base64: Some(STANDARD.encode("pub fn x() {}\n")),
        binary: false,
        too_large: false,
    }));
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(shell.editor_tabs_for_workspace("w1").len(), 2);
    });

    // 3. Re-opening an already-loaded file at a line focuses/scrolls without issuing another file.read.
    cx.update(|window, cx| {
        rig.shell.update(cx, |shell, cx| {
            shell.answer_transcript(
                "s1",
                TranscriptAction::OpenFile {
                    path: "src/main.rs".into(),
                    line: Some(2),
                },
                window,
                cx,
            );
        });
    });
    cx.run_until_parked();
    assert!(rig.script.next().is_none());
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(shell.editor_tabs_for_workspace("w1").len(), 2);
    });

    // 4. Verify true absolute workspace root normalization and outside-workspace fallback routing.
    let outside = if cfg!(windows) {
        "Z:/outside-other-repo/notes.rs"
    } else {
        "/tmp/outside-other-repo/notes.rs"
    };
    let abs_root = if cfg!(windows) {
        std::path::Path::new("C:\\work\\alpha")
    } else {
        std::path::Path::new("/work/alpha")
    };
    let abs_inside_file = if cfg!(windows) {
        "C:/work/alpha/crates/ui/src/lib.rs"
    } else {
        "/work/alpha/crates/ui/src/lib.rs"
    };
    assert_eq!(
        super::session_view::resolve_workspace_file(abs_inside_file, Some(abs_root)),
        Ok("crates/ui/src/lib.rs".to_owned())
    );
    assert!(super::session_view::resolve_workspace_file(outside, Some(abs_root)).is_err());
    assert!(super::session_view::resolve_workspace_file("../escape.rs", Some(abs_root)).is_err());
}

#[gpui::test]
fn side_question_file_pill_click_opens_work_panel_editor_at_line(cx: &mut TestAppContext) {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use massorca_protocol::methods::chat::{
        ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatSnapshot, MessageState, RunType,
    };
    use massorca_protocol::methods::files::FileRead;

    let mut chat = s1(false, None);
    chat.run = RunType::Chat;
    chat.terminal_id = None;
    let (mut rig, cx) = session_rig(cx, vec![kind(true)], vec![chat]);

    cx.update(|window, cx| {
        rig.shell.update(cx, |shell, cx| {
            shell.open_side_question("s1", "Claude Code".into(), "Why failed?".into(), window, cx);
        });
    });
    cx.run_until_parked();
    draw(cx);

    let sq_composer = rig.shell.read_with(cx, |shell, _| {
        shell
            .side_questions
            .find("sq-1")
            .expect("sq-1 opened")
            .composer
            .clone()
    });
    sq_composer.update(cx, |c, cx| {
        c.set_draft("Where is it?", cx);
        cx.emit(ComposerEvent::Send("Where is it?".to_owned()));
    });
    cx.run_until_parked();

    let mut start_reply = None;
    while let Some(cmd) = rig.script.next() {
        if let Command::Chat(crate::service::ChatCommand::Start { reply, .. }) = cmd {
            start_reply = Some(reply);
            break;
        }
    }
    let start_reply = start_reply.expect("side question agent.chat.start");
    let mut sq_session = agent("sq-sess-1", "w1", 20);
    sq_session.run = RunType::Chat;
    sq_session.terminal_id = None;
    sq_session.read_only = true;
    sq_session.unlisted = true;
    sq_session.side_question_of = Some("s1".to_owned());
    rig.updates
        .send(StoreUpdate::AgentChanged(Box::new(sq_session.clone())))
        .expect("store listens");
    let _ = start_reply.send(Ok(sq_session));
    cx.run_until_parked();

    rig.updates
        .send(StoreUpdate::Chat {
            session: "sq-sess-1".to_owned(),
            event: ChatEvent::Snapshot(Box::new(ChatSnapshot {
                cursor: ChatCursor {
                    seq: 1,
                    ..crate::service::fixtures::base_chat_cursor()
                },
                items: vec![ChatItem {
                    id: "sq-a1".to_owned(),
                    position: 1,
                    seq: 1,
                    body: ChatItemBody::AssistantMessage {
                        text: "Look at `src/side.rs:3`.".to_owned(),
                        state: MessageState::Completed,
                    },
                    ..crate::service::fixtures::base_chat_item()
                }],
                ..crate::service::fixtures::base_chat_snapshot()
            })),
        })
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);

    // Drain any Watch call before clicking the inline file pill inside the SideQuestion transcript.
    while rig.script.next().is_some() {}
    click(cx, "transcript-inline-pill-sq-a1-0");
    draw(cx);

    let mut read_call = None;
    while let Some(cmd) = rig.script.next() {
        if let Command::Files(crate::service::FileCommand::Read { params, reply }) = cmd {
            read_call = Some((params, reply));
            break;
        }
    }
    let (params, reply) = read_call.expect("clicking SideQuestion file pill calls file.read");
    assert_eq!(params.workspace, "w1");
    assert_eq!(params.path, "src/side.rs");
    let _ = reply.send(Ok(FileRead {
        path: "src/side.rs".into(),
        size: 16,
        offset: 0,
        content_base64: Some(STANDARD.encode("a\nb\nc\nd\n")),
        binary: false,
        too_large: false,
    }));
    cx.run_until_parked();
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        let tabs = shell.editor_tabs_for_workspace("w1");
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].rel_path, "src/side.rs");
        assert!(!tabs[0].loading);
    });
}

#[gpui::test]
fn composer_task_list_syncs_with_swarm_tasks_and_checklist_and_drives_bug_f_status(
    cx: &mut TestAppContext,
) {
    use massorca_protocol::methods::chat::{
        ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatSnapshot, MessageState,
    };
    use massorca_protocol::methods::workspace_swarm::{
        WorkspaceSwarmMission, WorkspaceSwarmMissionStatus, WorkspaceSwarmSnapshot,
        WorkspaceSwarmTask, WorkspaceSwarmTaskStatus,
    };
    use massorca_ui::components::agent_status::AgentState as GlyphState;

    let mut chat = chat_s1(false);
    chat.activity = Some(Activity {
        state: ActivityState::Done,
        outcome: Some(massorca_protocol::methods::agents::Outcome::Success),
        ..crate::service::fixtures::base_activity()
    });
    let (rig, cx) = session_rig(cx, vec![kind(true)], vec![chat]);

    // 1. Active Swarm snapshot with structured 0251 tasks renders the Wave 1 composer TaskList
    // alongside the clickable Swarm link, and marks session status as Waiting (Bug F).
    rig.updates
        .send(StoreUpdate::WorkspaceSwarmRead {
            coordinator_session_id: "s1".to_owned(),
            swarm: Some(WorkspaceSwarmSnapshot {
                mission: WorkspaceSwarmMission {
                    id: "m-tasks".to_owned(),
                    workspace_id: "w1".to_owned(),
                    coordinator_session_id: "s1".to_owned(),
                    title: "Wave 2".to_owned(),
                    goal: "Ship TaskList".to_owned(),
                    status: WorkspaceSwarmMissionStatus::Active,
                    created_at_ms: 1,
                    updated_at_ms: 2,
                    closed_at_ms: None,
                },
                members: Vec::new(),
                messages: Vec::new(),
                head_seq: 0,
                threads: Vec::new(),
                tasks: vec![
                    WorkspaceSwarmTask {
                        id: "tk-1".to_owned(),
                        mission_id: "m-tasks".to_owned(),
                        thread_id: None,
                        member_name: None,
                        title: "Add TranscriptRow::TaskList".to_owned(),
                        status: WorkspaceSwarmTaskStatus::Done,
                        ordinal: 0,
                        created_at_ms: 1,
                        updated_at_ms: 2,
                    },
                    WorkspaceSwarmTask {
                        id: "tk-2".to_owned(),
                        mission_id: "m-tasks".to_owned(),
                        thread_id: None,
                        member_name: None,
                        title: "Verify session view".to_owned(),
                        status: WorkspaceSwarmTaskStatus::Running,
                        ordinal: 1,
                        created_at_ms: 1,
                        updated_at_ms: 2,
                    },
                ],
            }),
        })
        .expect("send swarm snapshot");
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("session-swarm-link").is_some());
    assert!(cx.debug_bounds("session-composer-task-list-s1").is_some());
    assert!(
        cx.debug_bounds("session-composer-task-list-s1-toggle")
            .is_some()
    );
    assert!(
        cx.debug_bounds("session-composer-task-list-s1-scroll")
            .is_none()
    );

    rig.shell.update(cx, |shell, cx| {
        let frame = shell.session_frame(cx).expect("open session");
        assert_eq!(frame.status, GlyphState::Waiting);
        assert_eq!(
            frame
                .task_list
                .as_ref()
                .map(|l| (l.completed_count(), l.tasks.len())),
            Some((1, 2))
        );
    });

    // Clicking the composer TaskList toggle expands the scrollable task list.
    click(cx, "session-composer-task-list-s1-toggle");
    draw(cx);
    assert!(
        cx.debug_bounds("session-composer-task-list-s1-scroll")
            .is_some()
    );
    assert!(
        cx.debug_bounds("session-composer-task-list-s1-row-0")
            .is_some()
    );
    assert!(
        cx.debug_bounds("session-composer-task-list-s1-row-1")
            .is_some()
    );

    // Clicking Swarm link still opens the Swarm tab in WorkPanel.
    click(cx, "session-swarm-link");
    draw(cx);
    assert!(cx.debug_bounds("workspace-swarm-panel").is_some());

    // 2. Completing the swarm mission and emitting a completed massorca-checklist transitions
    // the inline transcript TaskList, composer TaskList, and status back to Done.
    rig.updates
        .send(StoreUpdate::WorkspaceSwarmRead {
            coordinator_session_id: "s1".to_owned(),
            swarm: None,
        })
        .expect("clear swarm");
    rig.updates
        .send(StoreUpdate::Chat {
            session: "s1".to_owned(),
            event: ChatEvent::Snapshot(Box::new(ChatSnapshot {
                cursor: ChatCursor {
                    ..crate::service::fixtures::base_chat_cursor()
                },
                items: vec![ChatItem {
                    id: "chk-done".to_owned(),
                    position: 1,
                    seq: 1,
                    body: ChatItemBody::AssistantMessage {
                        text: "All done.\n\n```massorca-checklist\n- [x] Add TranscriptRow::TaskList\n- [x] Verify session view\n```"
                            .to_owned(),
                        state: MessageState::Completed,
                    },
                    ..crate::service::fixtures::base_chat_item()
                }],
                ..crate::service::fixtures::base_chat_snapshot()
            })),
        })
        .expect("send completed checklist");
    cx.run_until_parked();
    draw(cx);

    assert!(
        cx.debug_bounds("transcript-row-chk-done-tl-0").is_some(),
        "inline TaskList row renders in transcript"
    );
    rig.shell.update(cx, |shell, cx| {
        let frame = shell.session_frame(cx).expect("open session");
        assert_eq!(frame.status, GlyphState::Done);
        assert_eq!(
            frame
                .task_list
                .as_ref()
                .map(|l| (l.completed_count(), l.tasks.len())),
            Some((2, 2))
        );
    });
}

#[gpui::test]
fn load_older_chat_requests_160_item_page_limit(cx: &mut TestAppContext) {
    use massorca_protocol::methods::chat::{
        ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatSnapshot, MessageState,
    };

    let (mut rig, cx) = session_rig(cx, vec![kind(false)], vec![chat_s1(false)]);
    rig.updates
        .send(StoreUpdate::Chat {
            session: "s1".to_owned(),
            event: ChatEvent::Snapshot(Box::new(ChatSnapshot {
                cursor: ChatCursor {
                    epoch: "e1".to_owned(),
                    seq: 2,
                },
                items: vec![ChatItem {
                    id: "c".to_owned(),
                    position: 2,
                    seq: 2,
                    body: ChatItemBody::AssistantMessage {
                        text: "Three".to_owned(),
                        state: MessageState::Completed,
                    },
                    ..crate::service::fixtures::base_chat_item()
                }],
                has_older: true,
                ..crate::service::fixtures::base_chat_snapshot()
            })),
        })
        .expect("store listens");
    cx.run_until_parked();
    while rig.script.next().is_some() {}

    rig.shell
        .update(cx, |shell, cx| shell.load_older_chat("s1", cx));
    cx.run_until_parked();

    let mut limit = None;
    while let Some(cmd) = rig.script.next() {
        if let Command::Chat(crate::service::ChatCommand::History { params, .. }) = cmd {
            limit = Some(params.limit);
        }
    }
    assert_eq!(limit, Some(Some(160)));
}

#[gpui::test]
fn session_frame_memoizes_transcript_rows_and_invalidates_on_key_changes(cx: &mut TestAppContext) {
    use massorca_protocol::methods::chat::{
        ChatBatch, ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatSnapshot, ChatUpdate,
        MessageState,
    };
    use massorca_protocol::methods::secrets::SecretRequest;
    use massorca_protocol::methods::workspace_swarm::{
        WorkspaceSwarmMission, WorkspaceSwarmMissionStatus, WorkspaceSwarmSnapshot,
        WorkspaceSwarmTask, WorkspaceSwarmTaskStatus,
    };
    use std::rc::Rc;

    let mut chat = chat_s1(false);
    chat.activity = Some(Activity {
        state: ActivityState::Working,
        ..crate::service::fixtures::base_activity()
    });
    let (rig, cx) = session_rig(cx, vec![kind(true)], vec![chat.clone()]);

    rig.updates
        .send(StoreUpdate::Chat {
            session: "s1".to_owned(),
            event: ChatEvent::Snapshot(Box::new(ChatSnapshot {
                cursor: ChatCursor {
                    epoch: "e1".to_owned(),
                    seq: 1,
                },
                items: vec![ChatItem {
                    id: "q-item".to_owned(),
                    position: 1,
                    seq: 1,
                    body: ChatItemBody::AssistantMessage {
                        text: "```massorca-question\nquestion: Proceed?\n- Yes\n- No\n```"
                            .to_owned(),
                        state: MessageState::Completed,
                    },
                    ..crate::service::fixtures::base_chat_item()
                }],
                ..crate::service::fixtures::base_chat_snapshot()
            })),
        })
        .expect("store listens");
    cx.run_until_parked();

    // First frame builds once; second frame with identical inputs hits cache and shares Rc.
    let (rows1, rows2, builds_after_two) = rig.shell.update(cx, |shell, cx| {
        let f1 = shell.session_frame(cx).expect("open session");
        let b1 = shell.transcript_cache_builds("s1");
        let f2 = shell.session_frame(cx).expect("open session");
        let b2 = shell.transcript_cache_builds("s1");
        assert_eq!(b1, b2);
        (f1.transcript.unwrap(), f2.transcript.unwrap(), b2)
    });
    assert!(Rc::ptr_eq(&rows1, &rows2));

    // 1. chat_revision change invalidates cache.
    rig.updates
        .send(StoreUpdate::Chat {
            session: "s1".to_owned(),
            event: ChatEvent::Batch(ChatBatch {
                cursor: ChatCursor {
                    epoch: "e1".to_owned(),
                    seq: 2,
                },
                updates: vec![ChatUpdate::Item {
                    item: ChatItem {
                        id: "p-2".to_owned(),
                        position: 2,
                        seq: 2,
                        body: ChatItemBody::AssistantMessage {
                            text: "Follow-up".to_owned(),
                            state: MessageState::Completed,
                        },
                        ..crate::service::fixtures::base_chat_item()
                    },
                }],
                ..crate::service::fixtures::base_chat_batch()
            }),
        })
        .expect("store listens");
    cx.run_until_parked();
    let builds = rig.shell.update(cx, |shell, cx| {
        let _ = shell.session_frame(cx).expect("open session");
        shell.transcript_cache_builds("s1")
    });
    assert_eq!(builds, builds_after_two + 1);

    // 2. session_working change invalidates cache.
    chat.activity = Some(Activity {
        state: ActivityState::Done,
        ..crate::service::fixtures::base_activity()
    });
    rig.updates
        .send(StoreUpdate::AgentChanged(Box::new(chat)))
        .expect("store listens");
    cx.run_until_parked();
    let builds = rig.shell.update(cx, |shell, cx| {
        let _ = shell.session_frame(cx).expect("open session");
        let _ = shell.session_frame(cx).expect("open session");
        shell.transcript_cache_builds("s1")
    });
    assert_eq!(builds, builds_after_two + 2);

    // 3. question_state_fingerprint change invalidates cache.
    let builds = rig.shell.update(cx, |shell, cx| {
        shell
            .question_answered
            .insert(("s1".to_owned(), "q-item-q-0".to_owned()), "Yes".to_owned());
        let _ = shell.session_frame(cx).expect("open session");
        shell.transcript_cache_builds("s1")
    });
    assert_eq!(builds, builds_after_two + 3);

    // 4. secrets_fingerprint change invalidates cache.
    rig.updates
        .send(StoreUpdate::Secrets(
            crate::service::SecretsUpdate::Requests(Ok(vec![SecretRequest {
                id: "sec-1".to_owned(),
                scope: "project:p1".to_owned(),
                name: "API_KEY".to_owned(),
                reason: "Auth".to_owned(),
                session: Some("s1".to_owned()),
                state: "pending".to_owned(),
                created_at_ms: 1,
                resolved_at_ms: None,
            }])),
        ))
        .expect("store listens");
    cx.run_until_parked();
    let builds = rig.shell.update(cx, |shell, cx| {
        let _ = shell.session_frame(cx).expect("open session");
        shell.transcript_cache_builds("s1")
    });
    assert_eq!(builds, builds_after_two + 4);

    // 5. swarm_revision change invalidates cache.
    rig.updates
        .send(StoreUpdate::WorkspaceSwarmRead {
            coordinator_session_id: "s1".to_owned(),
            swarm: Some(WorkspaceSwarmSnapshot {
                mission: WorkspaceSwarmMission {
                    id: "m-1".to_owned(),
                    workspace_id: "w1".to_owned(),
                    coordinator_session_id: "s1".to_owned(),
                    title: "Cache test".to_owned(),
                    goal: "Verify".to_owned(),
                    status: WorkspaceSwarmMissionStatus::Active,
                    created_at_ms: 1,
                    updated_at_ms: 2,
                    closed_at_ms: None,
                },
                members: Vec::new(),
                messages: Vec::new(),
                head_seq: 0,
                threads: Vec::new(),
                tasks: vec![WorkspaceSwarmTask {
                    id: "t-1".to_owned(),
                    mission_id: "m-1".to_owned(),
                    thread_id: None,
                    member_name: None,
                    title: "Check".to_owned(),
                    status: WorkspaceSwarmTaskStatus::Running,
                    ordinal: 0,
                    created_at_ms: 1,
                    updated_at_ms: 2,
                }],
            }),
        })
        .expect("store listens");
    cx.run_until_parked();
    let builds = rig.shell.update(cx, |shell, cx| {
        let _ = shell.session_frame(cx).expect("open session");
        shell.transcript_cache_builds("s1")
    });
    assert_eq!(builds, builds_after_two + 5);

    // 6. workspace_path change invalidates cache.
    let mut ws2 = workspace("w1", "p1", "fix-login", 1);
    ws2.path = "/tmp/updated-worktree".to_owned();
    rig.updates
        .send(StoreUpdate::WorkspaceChanged(ws2))
        .expect("store listens");
    cx.run_until_parked();
    let builds = rig.shell.update(cx, |shell, cx| {
        let _ = shell.session_frame(cx).expect("open session");
        let _ = shell.session_frame(cx).expect("open session");
        shell.transcript_cache_builds("s1")
    });
    assert_eq!(builds, builds_after_two + 6);
}

#[gpui::test]
fn underfilled_chat_session_auto_backfills_once_and_stops_when_has_older_is_false(
    cx: &mut TestAppContext,
) {
    use massorca_protocol::methods::chat::{
        ChatCursor, ChatEvent, ChatHistoryPage, ChatItem, ChatItemBody, ChatSnapshot, MessageState,
    };

    let (mut rig, cx) = session_rig(cx, vec![kind(false)], vec![chat_s1(false)]);
    rig.updates
        .send(StoreUpdate::Chat {
            session: "s1".to_owned(),
            event: ChatEvent::Snapshot(Box::new(ChatSnapshot {
                cursor: ChatCursor {
                    epoch: "e1".to_owned(),
                    seq: 10,
                },
                items: vec![ChatItem {
                    id: "c10".to_owned(),
                    position: 10,
                    seq: 10,
                    body: ChatItemBody::AssistantMessage {
                        text: "Latest message.".to_owned(),
                        state: MessageState::Completed,
                    },
                    ..crate::service::fixtures::base_chat_item()
                }],
                has_older: true,
                ..crate::service::fixtures::base_chat_snapshot()
            })),
        })
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);
    while rig.script.next().is_some() {}

    // Next frame after underfilled layout triggers load_older_chat automatically.
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();

    let mut history_reply = None;
    let mut history_count = 0usize;
    while let Some(cmd) = rig.script.next() {
        if let Command::Chat(crate::service::ChatCommand::History { params, reply }) = cmd {
            assert_eq!(params.limit, Some(160));
            history_count += 1;
            history_reply = Some(reply);
        }
    }
    assert_eq!(history_count, 1);

    let page = ChatHistoryPage {
        epoch: "e1".to_owned(),
        items: vec![ChatItem {
            id: "c9".to_owned(),
            position: 9,
            seq: 9,
            body: ChatItemBody::AssistantMessage {
                text: "Older message.".to_owned(),
                state: MessageState::Completed,
            },
            ..crate::service::fixtures::base_chat_item()
        }],
        has_older: false,
    };
    rig.updates
        .send(StoreUpdate::ChatHistory {
            session: "s1".to_owned(),
            page: page.clone(),
        })
        .expect("store listens");
    let _ = history_reply.expect("history call waiting").send(Ok(page));
    cx.run_until_parked();
    draw(cx);
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    draw(cx);
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();

    let mut extra_history = 0usize;
    while let Some(cmd) = rig.script.next() {
        if matches!(
            cmd,
            Command::Chat(crate::service::ChatCommand::History { .. })
        ) {
            extra_history += 1;
        }
    }
    assert_eq!(
        extra_history, 0,
        "must not issue extra history RPCs once has_older is false"
    );
}

#[gpui::test]
fn open_transcript_file_routes_workspace_project_binary_and_outside_toast_reveal(
    cx: &mut TestAppContext,
) {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use massorca_protocol::methods::files::FileRead;

    let (mut rig, cx) = session_rig(cx, vec![kind(false)], vec![chat_s1(false)]);
    let project_dir = tempfile::tempdir().expect("project tempdir");
    let worktree_dir = project_dir.path().join(".worktrees").join("tw-1");
    std::fs::create_dir_all(&worktree_dir).expect("create worktree dir");
    let outside_dir = tempfile::tempdir().expect("outside tempdir");

    let mut proj = project("p1", "massorca-rust");
    proj.path = project_dir.path().to_string_lossy().into_owned();
    let mut ws = workspace("w1", "p1", "tw-1", 1);
    ws.path = worktree_dir.to_string_lossy().into_owned();

    rig.updates
        .send(StoreUpdate::Resync {
            projects: vec![proj],
            workspaces: vec![ws],
        })
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);
    while rig.script.next().is_some() {}
    let _ = super::work_panel_editor::take_revealed_paths();

    // 1. In-workspace text file opens an editor tab scoped to workspace w1.
    rig.shell.update(cx, |shell, cx| {
        shell.open_transcript_file("s1", "src/lib.rs", None, cx);
    });
    cx.run_until_parked();
    let Some(Command::Files(crate::service::FileCommand::Read { params, reply })) =
        rig.script.next()
    else {
        panic!("expected file.read for in-workspace text file");
    };
    assert_eq!(params.workspace, "w1");
    assert_eq!(params.project, None);
    assert_eq!(params.path, "src/lib.rs");
    let _ = reply.send(Ok(FileRead {
        path: "src/lib.rs".into(),
        size: 12,
        offset: 0,
        content_base64: Some(STANDARD.encode("pub fn ok(){}")),
        binary: false,
        too_large: false,
    }));
    cx.run_until_parked();
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        let tabs = shell.editor_tabs_for_workspace("w1");
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].rel_path, "src/lib.rs");
        assert_eq!(tabs[0].project_scope, None);
    });

    // 2. Parent-project .exe (outside worktree, inside project root) opens inside w1's Work Panel
    // using project scope and shows EmptyState("Binary file") with "Show in file explorer".
    let project_exe = project_dir
        .path()
        .join("target")
        .join("debug")
        .join("massorca-desktop.exe");
    rig.shell.update(cx, |shell, cx| {
        shell.open_transcript_file("s1", &project_exe.to_string_lossy(), None, cx);
    });
    cx.run_until_parked();
    let Some(Command::Files(crate::service::FileCommand::Read { params, reply })) =
        rig.script.next()
    else {
        panic!("expected file.read for parent-project binary file");
    };
    assert_eq!(params.workspace, "");
    assert_eq!(params.project.as_deref(), Some("p1"));
    assert_eq!(params.path, "target/debug/massorca-desktop.exe");
    let _ = reply.send(Ok(FileRead {
        path: "target/debug/massorca-desktop.exe".into(),
        size: 4096,
        offset: 0,
        content_base64: None,
        binary: true,
        too_large: false,
    }));
    cx.run_until_parked();
    draw(cx);

    let binary_tab_id = rig.shell.read_with(cx, |shell, _| {
        let tabs = shell.editor_tabs_for_workspace("w1");
        assert_eq!(tabs.len(), 2);
        assert_eq!(tabs[1].project_scope.as_deref(), Some("p1"));
        assert!(tabs[1].binary);
        tabs[1].tab_id.clone()
    });
    assert_eq!(binary_tab_id, "editor-2");
    assert!(cx.debug_bounds("button:editor-reveal-editor-2").is_some());
    click(cx, "button:editor-reveal-editor-2");
    assert_eq!(
        super::work_panel_editor::take_revealed_paths(),
        vec![project_exe]
    );

    // 3. File outside BOTH workspace and project root must NEVER open with system; it pushes a
    // persistent actionable toast whose "Show in file explorer" button invokes reveal_path.
    let outside_exe = outside_dir.path().join("external-tool.exe");
    rig.shell.update(cx, |shell, cx| {
        shell.open_transcript_file("s1", &outside_exe.to_string_lossy(), None, cx);
    });
    cx.run_until_parked();
    draw(cx);

    assert!(
        rig.script.next().is_none(),
        "outside-root file must not issue file.read"
    );
    assert_eq!(cx.opened_url(), None);
    let toast_action: &'static str = Box::leak(
        format!(
            "button:{}",
            gpui::ElementId::from((gpui::ElementId::from(("toast", 1usize)), "action"))
        )
        .into_boxed_str(),
    );
    assert!(
        cx.debug_bounds(toast_action).is_some(),
        "expected persistent actionable toast with 'Show in file explorer'"
    );
    click(cx, toast_action);
    assert_eq!(
        super::work_panel_editor::take_revealed_paths(),
        vec![outside_exe]
    );
}
