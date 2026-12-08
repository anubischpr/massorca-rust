//! The delegate form under a running session, on a scripted service: a submit sends `agent.delegate` with its fields
//! and a fresh id, a refusal shows its reason and keeps the input, the next submit sends the same id, and the form
//! offers the child it made.
//! Only the agents turned on and detected on this host are offered. No service runs.

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, point, px};
use massorca_protocol::codes;
use massorca_protocol::methods::agents::{
    AgentDelegated, AgentSession, AutoRouteDecision, PackageState,
};
use massorca_ui::components::picker::PickerEvent;
use massorca_ui::components::popover::OverlayLayer;
use massorca_ui::components::text_field::TextField;

use super::delegate::DelegateForm;
use super::service_tests::{Rig, click, draw, rig};
use crate::model::agent_delegate::{
    AutoRouteSummary, PROMPT_REQUIRED, SessionDelegation, WritingChild,
};
use crate::model::canvas::Canvas;
use crate::model::marketplace::ItemKind;
use crate::model::navigation::{MarketplacePage, Page};
use crate::service::fixtures::{agent, agent_kind};
use crate::service::{Command, Refusal, StoreUpdate};

/// A connected shell with one running session `s` in workspace `w1`, and the agents the host offers: Claude and
/// Codex turned on, Gemini turned off, Aider not installed.
fn with_running_session(cx: &mut TestAppContext) -> (Rig, &mut VisualTestContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.updates
        .send(StoreUpdate::AgentKindsResync(vec![
            agent_kind("claude", "Claude", PackageState::Enabled),
            agent_kind("codex", "Codex", PackageState::Enabled),
            agent_kind("gemini", "Gemini", PackageState::Disabled),
            agent_kind("aider", "Aider", PackageState::Available),
        ]))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![agent("s", "w1", 10)]))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    (rig, cx)
}

fn open_form(rig: &Rig, cx: &mut VisualTestContext) {
    rig.shell
        .update_in(cx, |shell, window, cx| shell.open_delegate("s", window, cx));
    draw(cx);
}

/// Declares the open form's session delegation, as a parent session that carries the field would.
fn declare(rig: &Rig, cx: &mut VisualTestContext, delegation: SessionDelegation) {
    rig.shell.update(cx, |shell, cx| {
        if let Some(form) = shell.delegate.as_mut() {
            form.delegation = Some(delegation);
        }
        cx.notify();
    });
    draw(cx);
}

/// A delegation whose writing child is `writing_child`, with a read-only child allowed and no reason.
fn writing(writing_child: WritingChild) -> SessionDelegation {
    SessionDelegation {
        writing_child,
        read_only_child: true,
        reason: None,
    }
}

/// Types `text` into one of the form's fields through the field's own entity, as the person's typing does.
fn type_into(
    rig: &Rig,
    cx: &mut VisualTestContext,
    field: impl Fn(&DelegateForm) -> &Entity<TextField>,
    text: &'static str,
) {
    rig.shell.update_in(cx, |shell, window, cx| {
        let form = shell.delegate.as_ref().expect("the delegate form is open");
        field(form).update(cx, |text_field, cx| text_field.set_text(text, window, cx));
    });
}

/// Types `text` into the form's multi-line prompt.
fn type_prompt(rig: &Rig, cx: &mut VisualTestContext, text: &'static str) {
    rig.shell.update_in(cx, |shell, window, cx| {
        let form = shell.delegate.as_ref().expect("the delegate form is open");
        form.prompt
            .update(cx, |area, cx| area.set_text(text, window, cx));
    });
}

/// The child the service made for a delegate call from `s`.
fn started_child() -> AgentDelegated {
    AgentDelegated {
        session: AgentSession {
            parent_id: Some("s".to_owned()),
            title: Some("Write the tests".to_owned()),
            ..agent("c", "w1", 20)
        },
        ..crate::service::fixtures::base_agent_delegated()
    }
}

#[gpui::test]
fn a_submit_sends_its_fields_with_a_new_request_id_and_then_offers_the_child(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = with_running_session(cx);
    open_form(&rig, cx);
    type_prompt(&rig, cx, "Write the tests");
    type_into(&rig, cx, |form| &form.title, "Feed endpoints");
    rig.shell
        .update(cx, |shell, cx| shell.set_delegate_kind(1, cx));
    click(cx, "dialog-action");

    let Some(Command::Delegate { params, reply }) = rig.script.next() else {
        panic!("an agent.delegate call was expected");
    };
    assert_eq!(
        (
            params.parent.as_str(),
            params.prompt.as_str(),
            params.kind.as_deref()
        ),
        ("s", "Write the tests", Some("codex"))
    );
    assert_eq!(
        (
            params.name.as_deref(),
            params.title.as_deref(),
            params.read_only
        ),
        (None, Some("Feed endpoints"), false)
    );
    assert!(
        params
            .request_id
            .as_deref()
            .is_some_and(|id| !id.is_empty())
    );
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.delegate.as_ref().expect("open").sending);
    });

    reply.send(Ok(started_child())).expect("the shell waits");
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        let started = shell
            .delegate
            .as_ref()
            .and_then(|form| form.started.as_ref());
        assert_eq!(started.map(|child| child.id.as_str()), Some("c"));
    });

    click(cx, "dialog-action");
    rig.shell.read_with(cx, |shell, _| {
        assert!(
            shell.delegate.is_none(),
            "the form closes when its child opens"
        );
    });
}

#[gpui::test]
fn a_refusal_shows_its_reason_and_keeps_delegate_live_with_the_same_request_id(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = with_running_session(cx);
    open_form(&rig, cx);
    type_prompt(&rig, cx, "Write the tests");
    click(cx, "dialog-action");
    let Some(Command::Delegate {
        params: first,
        reply,
    }) = rig.script.next()
    else {
        panic!("an agent.delegate call was expected");
    };
    reply
        .send(Err(Refusal::Failed {
            code: codes::AGENT_DELEGATE_NEEDS_GIT.to_owned(),
            message: "The parent workspace has no branch to start from.".to_owned(),
        }))
        .expect("the shell waits");
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, app| {
        let form = shell.delegate.as_ref().expect("the form stays open");
        assert_eq!(form.prompt.read(app).text(), "Write the tests");
        assert_eq!(
            form.error.as_deref(),
            Some("The parent workspace has no branch to start from.")
        );
        assert!(!form.sending);
    });

    click(cx, "dialog-action");
    let Some(Command::Delegate {
        params: retry,
        reply,
    }) = rig.script.next()
    else {
        panic!("a second agent.delegate call was expected");
    };
    assert!(first.request_id.is_some());
    assert_eq!(retry.request_id, first.request_id);
    reply.send(Ok(started_child())).expect("the shell waits");
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        assert!(
            shell
                .delegate
                .as_ref()
                .is_some_and(|form| form.started.is_some())
        );
    });
}

#[gpui::test]
fn an_edit_after_a_refusal_makes_the_next_submit_a_new_call(cx: &mut TestAppContext) {
    let (mut rig, cx) = with_running_session(cx);
    open_form(&rig, cx);
    type_prompt(&rig, cx, "Write the tests");
    click(cx, "dialog-action");
    let Some(Command::Delegate {
        params: first,
        reply,
    }) = rig.script.next()
    else {
        panic!("an agent.delegate call was expected");
    };
    reply
        .send(Err(Refusal::unavailable("The service is not connected.")))
        .expect("the shell waits");
    cx.run_until_parked();

    type_prompt(&rig, cx, "Write more tests");
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.delegate.as_ref().expect("open").error,
            None,
            "an edit clears the refusal"
        );
    });

    click(cx, "dialog-action");
    let Some(Command::Delegate { params: second, .. }) = rig.script.next() else {
        panic!("a second agent.delegate call was expected");
    };
    assert_ne!(second.request_id, first.request_id);
}

#[gpui::test]
fn a_read_only_child_is_sent_without_a_name(cx: &mut TestAppContext) {
    let (mut rig, cx) = with_running_session(cx);
    open_form(&rig, cx);
    type_prompt(&rig, cx, "Review the diff");
    type_into(&rig, cx, |form| &form.name, "docs");
    rig.shell
        .update(cx, |shell, cx| shell.set_delegate_read_only(true, cx));
    click(cx, "dialog-action");

    let Some(Command::Delegate { params, .. }) = rig.script.next() else {
        panic!("an agent.delegate call was expected");
    };
    assert_eq!((params.read_only, params.name), (true, None));
}

#[gpui::test]
fn a_picked_current_worktree_is_sent_without_a_name(cx: &mut TestAppContext) {
    let (mut rig, cx) = with_running_session(cx);
    open_form(&rig, cx);
    declare(&rig, cx, writing(WritingChild::OwnWorktree));
    type_prompt(&rig, cx, "Fix the parser");
    type_into(&rig, cx, |form| &form.name, "docs");
    rig.shell
        .update(cx, |shell, cx| shell.set_delegate_same_workspace(true, cx));
    click(cx, "dialog-action");

    let Some(Command::Delegate { params, .. }) = rig.script.next() else {
        panic!("an agent.delegate call was expected");
    };
    assert_eq!(
        (params.same_workspace, params.read_only, params.name),
        (true, false, None)
    );
}

#[gpui::test]
fn choosing_this_worktree_in_the_placement_picker_sends_the_pick(cx: &mut TestAppContext) {
    let (mut rig, cx) = with_running_session(cx);
    open_form(&rig, cx);
    declare(&rig, cx, writing(WritingChild::OwnWorktree));
    type_prompt(&rig, cx, "Fix the parser");
    let placement = rig.shell.read_with(cx, |shell, _| {
        shell
            .delegate
            .as_ref()
            .expect("the form is open")
            .placement
            .clone()
    });
    placement.update(cx, |_, cx| {
        cx.emit(PickerEvent::Chosen("current-worktree".into()))
    });
    click(cx, "dialog-action");

    let Some(Command::Delegate { params, .. }) = rig.script.next() else {
        panic!("an agent.delegate call was expected");
    };
    assert_eq!(
        (params.same_workspace, params.read_only, params.name),
        (true, false, None)
    );
}

#[gpui::test]
fn the_agent_field_starts_on_the_parents_agent_on_its_default_model(cx: &mut TestAppContext) {
    let (rig, cx) = with_running_session(cx);
    open_form(&rig, cx);
    let picker = rig.shell.read_with(cx, |shell, _| {
        shell
            .delegate
            .as_ref()
            .expect("the form is open")
            .picker
            .clone()
    });
    picker.read_with(cx, |picker, _| {
        let state = picker.state();
        assert!(
            state.is_unset(),
            "no model is chosen, so the default one runs"
        );
        assert_eq!(state.current_agent(), Some(0), "the parent's agent starts");
    });
}

#[gpui::test]
fn the_agent_field_opens_the_picker_on_the_dialog_layer_and_sends_the_chosen_agent(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = with_running_session(cx);
    open_form(&rig, cx);
    type_prompt(&rig, cx, "Fix the parser");
    declare(&rig, cx, writing(WritingChild::OwnWorktree));
    click(cx, "model-picker-trigger");
    draw(cx);
    let picker = rig.shell.read_with(cx, |shell, _| {
        shell
            .delegate
            .as_ref()
            .expect("the form is open")
            .picker
            .clone()
    });
    assert_eq!(
        picker.read_with(cx, |picker, _| (picker.is_open(), picker.overlay_layer())),
        (true, OverlayLayer::Dialog)
    );
    click(cx, "rail-codex");
    draw(cx);
    click(cx, "model-picker-unset");
    draw(cx);
    rig.shell.update(cx, |shell, cx| shell.submit_delegate(cx));
    cx.run_until_parked();

    let Some(Command::Delegate { params, .. }) = rig.script.next() else {
        panic!("an agent.delegate call was expected");
    };
    assert_eq!(params.kind.as_deref(), Some("codex"));
}

#[gpui::test]
fn the_zero_agent_marketplace_link_opens_the_agents_marketplace(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.updates
        .send(StoreUpdate::AgentKindsResync(vec![agent_kind(
            "claude",
            "Claude",
            PackageState::Disabled,
        )]))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![agent("s", "w1", 10)]))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    open_form(&rig, cx);
    click(cx, "model-picker-trigger");
    draw(cx);
    click(cx, "model-picker-marketplace");
    draw(cx);
    assert_eq!(
        rig.shell.read_with(cx, |shell, _| shell.model.canvas()),
        Canvas::Page(Page::Marketplace(MarketplacePage::Category(
            ItemKind::Agent
        )))
    );
}

#[gpui::test]
fn the_agents_offered_are_the_ones_turned_on_and_detected_here(cx: &mut TestAppContext) {
    let (rig, cx) = with_running_session(cx);
    open_form(&rig, cx);
    rig.shell.read_with(cx, |shell, _| {
        let form = shell.delegate.as_ref().expect("the form is open");
        let offered: Vec<&str> = form.kinds.iter().map(|kind| kind.id.as_str()).collect();
        assert_eq!(offered, ["claude", "codex"]);
        assert_eq!(form.kind, Some(0), "the form starts on the parent's agent");
    });
}

#[gpui::test]
fn a_blank_prompt_is_not_sent(cx: &mut TestAppContext) {
    let (mut rig, cx) = with_running_session(cx);
    open_form(&rig, cx);
    rig.shell.update(cx, |shell, cx| shell.submit_delegate(cx));
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell
                .delegate
                .as_ref()
                .and_then(|form| form.error.as_deref()),
            Some(PROMPT_REQUIRED)
        );
    });
    assert!(rig.script.next().is_none(), "no call reaches the service");
}

#[gpui::test]
fn enter_adds_a_line_to_the_prompt_and_mod_enter_sends_it(cx: &mut TestAppContext) {
    let (mut rig, cx) = with_running_session(cx);
    open_form(&rig, cx);
    rig.shell.update_in(cx, |shell, window, cx| {
        let form = shell.delegate.as_ref().expect("the delegate form is open");
        form.prompt.update(cx, |area, cx| area.focus(window, cx));
    });
    cx.run_until_parked();
    cx.simulate_input("Write the tests");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("for the feed");
    cx.run_until_parked();
    assert!(
        rig.script.next().is_none(),
        "Enter adds a line and sends nothing"
    );
    let typed = rig.shell.read_with(cx, |shell, app| {
        let form = shell.delegate.as_ref().expect("the delegate form is open");
        form.prompt.read(app).text().to_owned()
    });
    assert_eq!(
        typed,
        "Write the tests
for the feed"
    );
    draw(cx);
    assert!(
        cx.debug_bounds("delegate-prompt-hint").is_some(),
        "the hint says how to send"
    );
    let send = if cfg!(target_os = "macos") {
        "cmd-enter"
    } else {
        "ctrl-enter"
    };
    cx.simulate_keystrokes(send);
    cx.run_until_parked();
    let Some(Command::Delegate { params, .. }) = rig.script.next() else {
        panic!("the modified Enter sends agent.delegate");
    };
    assert_eq!(
        params.prompt,
        "Write the tests
for the feed"
    );
}

#[gpui::test]
fn an_own_worktree_child_is_described_before_the_person_types(cx: &mut TestAppContext) {
    let (rig, cx) = with_running_session(cx);
    open_form(&rig, cx);
    declare(&rig, cx, writing(WritingChild::OwnWorktree));
    assert!(
        cx.debug_bounds("delegate-placement-notice").is_some(),
        "the placement shows as the form opens"
    );
    rig.shell.read_with(cx, |shell, app| {
        let form = shell.delegate.as_ref().expect("the form is open");
        assert!(
            form.prompt.read(app).text().is_empty(),
            "nothing is typed yet"
        );
    });
}

#[gpui::test]
fn a_shared_folder_child_is_described_before_the_person_types(cx: &mut TestAppContext) {
    let (rig, cx) = with_running_session(cx);
    open_form(&rig, cx);
    declare(&rig, cx, writing(WritingChild::SharedFolder));
    assert!(
        cx.debug_bounds("delegate-placement-notice").is_some(),
        "the placement shows as the form opens"
    );
    rig.shell.read_with(cx, |shell, app| {
        let form = shell.delegate.as_ref().expect("the form is open");
        assert!(
            form.prompt.read(app).text().is_empty(),
            "nothing is typed yet"
        );
    });
}

#[gpui::test]
fn a_read_only_child_gets_no_isolation_line_and_a_writing_one_gets_it_back(
    cx: &mut TestAppContext,
) {
    let (rig, cx) = with_running_session(cx);
    open_form(&rig, cx);
    declare(&rig, cx, writing(WritingChild::SharedFolder));
    rig.shell
        .update(cx, |shell, cx| shell.set_delegate_read_only(true, cx));
    draw(cx);
    assert!(
        cx.debug_bounds("delegate-placement-notice").is_none(),
        "a read-only child needs no isolation line"
    );
    rig.shell
        .update(cx, |shell, cx| shell.set_delegate_read_only(false, cx));
    draw(cx);
    assert!(
        cx.debug_bounds("delegate-placement-notice").is_some(),
        "the line returns for a child that may write"
    );
}

#[gpui::test]
fn a_session_that_declares_no_placement_shows_no_line_and_sends_as_before(cx: &mut TestAppContext) {
    let (mut rig, cx) = with_running_session(cx);
    open_form(&rig, cx);
    assert!(
        cx.debug_bounds("delegate-placement-notice").is_none(),
        "no session declares a placement yet"
    );
    type_prompt(&rig, cx, "Write the tests");
    click(cx, "dialog-action");
    let Some(Command::Delegate { params, .. }) = rig.script.next() else {
        panic!("an agent.delegate call was expected");
    };
    assert_eq!(params.prompt, "Write the tests");
}

#[gpui::test]
fn a_writing_unavailable_session_sends_a_read_only_child_only_with_read_only_on(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = with_running_session(cx);
    open_form(&rig, cx);
    declare(
        &rig,
        cx,
        SessionDelegation {
            writing_child: WritingChild::Unavailable,
            read_only_child: true,
            reason: Some("Writing is paused in this session.".to_owned()),
        },
    );
    assert!(
        cx.debug_bounds("delegate-placement-notice").is_some(),
        "the reason shows before typing"
    );
    type_prompt(&rig, cx, "Review the diff");
    click(cx, "dialog-action");
    rig.shell.update(cx, |shell, cx| shell.submit_delegate(cx));
    cx.run_until_parked();
    assert!(
        rig.script.next().is_none(),
        "with Read only off, a writing child cannot start"
    );

    rig.shell
        .update(cx, |shell, cx| shell.set_delegate_read_only(true, cx));
    draw(cx);
    assert!(
        cx.debug_bounds("delegate-placement-notice").is_some(),
        "the reason stays with Read only on"
    );
    click(cx, "dialog-action");
    let Some(Command::Delegate { params, .. }) = rig.script.next() else {
        panic!("with Read only on, the session's read-only child is sent");
    };
    assert_eq!((params.read_only, params.name), (true, None));
}

#[gpui::test]
fn a_writing_unavailable_session_without_read_only_children_keeps_delegate_off(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = with_running_session(cx);
    open_form(&rig, cx);
    declare(
        &rig,
        cx,
        SessionDelegation {
            writing_child: WritingChild::Unavailable,
            read_only_child: false,
            reason: Some("This session has reached its delegation depth.".to_owned()),
        },
    );
    assert!(
        cx.debug_bounds("delegate-placement-notice").is_some(),
        "the reason shows before typing"
    );
    type_prompt(&rig, cx, "Review the diff");
    click(cx, "dialog-action");
    rig.shell.update(cx, |shell, cx| shell.submit_delegate(cx));
    cx.run_until_parked();
    assert!(
        rig.script.next().is_none(),
        "with Read only off, nothing can start"
    );

    rig.shell
        .update(cx, |shell, cx| shell.set_delegate_read_only(true, cx));
    draw(cx);
    assert!(
        cx.debug_bounds("delegate-placement-notice").is_some(),
        "the reason stays with Read only on"
    );
    click(cx, "dialog-action");
    rig.shell.update(cx, |shell, cx| shell.submit_delegate(cx));
    cx.run_until_parked();
    assert!(
        rig.script.next().is_none(),
        "with Read only on, the session still starts no child"
    );
}

#[gpui::test]
fn an_own_worktree_session_that_starts_no_child_keeps_delegate_off(cx: &mut TestAppContext) {
    let (mut rig, cx) = with_running_session(cx);
    open_form(&rig, cx);
    declare(
        &rig,
        cx,
        SessionDelegation {
            writing_child: WritingChild::OwnWorktree,
            read_only_child: false,
            reason: Some("This session has reached its delegation depth.".to_owned()),
        },
    );
    assert!(
        cx.debug_bounds("delegate-placement-notice").is_some(),
        "the reason shows before typing"
    );
    type_prompt(&rig, cx, "Write the tests");
    click(cx, "dialog-action");
    rig.shell.update(cx, |shell, cx| shell.submit_delegate(cx));
    cx.run_until_parked();
    assert!(
        rig.script.next().is_none(),
        "with Read only off, no child starts"
    );

    rig.shell
        .update(cx, |shell, cx| shell.set_delegate_read_only(true, cx));
    draw(cx);
    assert!(
        cx.debug_bounds("delegate-placement-notice").is_some(),
        "the reason stays with Read only on"
    );
    click(cx, "dialog-action");
    rig.shell.update(cx, |shell, cx| shell.submit_delegate(cx));
    cx.run_until_parked();
    assert!(
        rig.script.next().is_none(),
        "with Read only on, no child starts either"
    );
}

fn with_auto_route_session(cx: &mut TestAppContext) -> (Rig, &mut VisualTestContext) {
    let (rig, cx) = with_running_session(cx);
    rig.updates
        .send(StoreUpdate::AutoRouteOffered(true))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    (rig, cx)
}

fn click_auto_route_track(cx: &mut VisualTestContext) {
    draw(cx);
    let bounds = cx
        .debug_bounds("delegate-auto-route")
        .expect("auto-route switch is drawn");
    let track = point(
        bounds.origin.x + bounds.size.width - px(8.),
        bounds.center().y,
    );
    cx.simulate_click(track, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
}

#[gpui::test]
fn the_auto_route_toggle_is_hidden_until_the_service_offers_auto_route(cx: &mut TestAppContext) {
    let (rig, cx) = with_running_session(cx);
    open_form(&rig, cx);
    assert!(
        cx.debug_bounds("delegate-auto-route").is_none(),
        "auto-route toggle stays hidden without auto-route/1"
    );
    assert!(
        cx.debug_bounds("delegate-agent-picker").is_some(),
        "manual picker remains visible"
    );
    rig.shell.read_with(cx, |shell, _| {
        let form = shell.delegate.as_ref().expect("open");
        assert!(!form.auto_route_offered);
        assert!(!form.auto);
    });
}

#[gpui::test]
fn toggling_auto_route_collapses_the_picker_and_shows_the_helper_note(cx: &mut TestAppContext) {
    let (rig, cx) = with_auto_route_session(cx);
    open_form(&rig, cx);
    assert!(cx.debug_bounds("delegate-auto-route").is_some());
    assert!(cx.debug_bounds("delegate-agent-picker").is_some());
    assert!(cx.debug_bounds("delegate-auto-helper").is_none());

    click_auto_route_track(cx);
    assert!(
        cx.debug_bounds("delegate-agent-picker").is_none(),
        "explicit picker collapses while automatic routing is active"
    );
    assert!(
        cx.debug_bounds("delegate-auto-helper").is_some(),
        "helper note explains quota routing"
    );
    rig.shell.read_with(cx, |shell, _| {
        let form = shell.delegate.as_ref().expect("open");
        assert!(form.auto);
        assert_eq!(form.kind, Some(0), "manual selection is preserved");
    });

    click_auto_route_track(cx);
    assert!(cx.debug_bounds("delegate-agent-picker").is_some());
    assert!(cx.debug_bounds("delegate-auto-helper").is_none());
    rig.shell.read_with(cx, |shell, _| {
        let form = shell.delegate.as_ref().expect("open");
        assert!(!form.auto);
        assert_eq!(form.kind, Some(0));
    });
}

#[gpui::test]
fn auto_route_submit_omits_kind_and_displays_routing_decision_and_fallback_badge(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = with_auto_route_session(cx);
    open_form(&rig, cx);
    type_prompt(&rig, cx, "Audit tests");
    click_auto_route_track(cx);
    click(cx, "dialog-action");

    let Some(Command::Delegate { params, reply }) = rig.script.next() else {
        panic!("an agent.delegate call was expected");
    };
    assert!(params.auto);
    assert_eq!(params.kind, None);

    reply
        .send(Ok(AgentDelegated {
            routing: Some(AutoRouteDecision {
                chosen_kind: "codex".to_owned(),
                utilization_pct: 60.0,
                window: None,
                stale_fallback: true,
                tie_break_used: Some("parent_kind".to_owned()),
                reason: "cached usage reading is stale; tie broken by parent_kind".to_owned(),
                candidates: Vec::new(),
            }),
            ..started_child()
        }))
        .expect("the shell waits");
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("delegate-routing-summary").is_some());
    assert!(
        cx.debug_bounds("delegate-routing-fallback").is_some(),
        "stale fallback badge highlights fallback decisions"
    );
    rig.shell.read_with(cx, |shell, _| {
        let started = shell
            .delegate
            .as_ref()
            .and_then(|form| form.started.as_ref())
            .expect("started child shown");
        assert_eq!(
            started.routing,
            Some(AutoRouteSummary {
                chosen_agent: "Codex".to_owned(),
                quota_label: "60.0% utilized".to_owned(),
                stale_fallback: true,
                reason: "cached usage reading is stale; tie broken by parent_kind".to_owned(),
            })
        );
    });
}

#[gpui::test]
fn non_fallback_auto_route_decision_omits_fallback_badge(cx: &mut TestAppContext) {
    let (mut rig, cx) = with_auto_route_session(cx);
    open_form(&rig, cx);
    type_prompt(&rig, cx, "Audit tests");
    click_auto_route_track(cx);
    click(cx, "dialog-action");

    let Some(Command::Delegate { reply, .. }) = rig.script.next() else {
        panic!("an agent.delegate call was expected");
    };
    reply
        .send(Ok(AgentDelegated {
            routing: Some(AutoRouteDecision {
                chosen_kind: "claude".to_owned(),
                utilization_pct: 18.5,
                window: Some("5h".to_owned()),
                stale_fallback: false,
                tie_break_used: None,
                reason: "18.5% 5h utilized".to_owned(),
                candidates: Vec::new(),
            }),
            ..started_child()
        }))
        .expect("the shell waits");
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("delegate-routing-summary").is_some());
    assert!(cx.debug_bounds("delegate-routing-fallback").is_none());
}

#[gpui::test]
fn no_eligible_agent_refusal_shows_clear_error_and_lets_user_switch_to_manual(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = with_auto_route_session(cx);
    open_form(&rig, cx);
    type_prompt(&rig, cx, "Write the tests");
    click_auto_route_track(cx);
    click(cx, "dialog-action");

    let Some(Command::Delegate { reply, .. }) = rig.script.next() else {
        panic!("an agent.delegate call was expected");
    };
    reply
        .send(Err(Refusal::Failed {
            code: codes::AGENT_NO_ELIGIBLE_AGENT.to_owned(),
            message: "every eligible agent kind is at or above 90% quota utilization; automatic routing refused rather than exceeding the guard".to_owned(),
        }))
        .expect("the shell waits");
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, _| {
        let form = shell.delegate.as_ref().expect("the form stays open");
        let error = form.error.as_deref().expect("error shown");
        assert!(error.contains("90%"), "{error}");
        assert!(error.contains("Turn off Automatic"), "{error}");
        assert!(form.started.is_none());
    });

    // Turning off automatic routing clears the error and submits explicit kind.
    click_auto_route_track(cx);
    click(cx, "dialog-action");
    let Some(Command::Delegate { params, .. }) = rig.script.next() else {
        panic!("manual fallback submit expected");
    };
    assert!(!params.auto);
    assert_eq!(params.kind.as_deref(), Some("claude"));
}
