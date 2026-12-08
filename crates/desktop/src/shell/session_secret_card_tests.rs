//! A chat session's secret request cards (X-CH-07) against a scripted service: where an agent's request sits in its
//! transcript, what the card's buttons send, and how the card settles once the service answers.

use super::session_view_tests::{Rig, chat_s1, draw, kind, session_rig};
use crate::model::navigation::Page;
use crate::model::settings_sections::SettingsSection;
use crate::service::fixtures::agent;
use crate::service::{
    Command, HostAgents, HostSessionsRead, Refusal, Script, SecretCommand, SecretsUpdate,
    StoreUpdate,
};
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use massorca_protocol::methods::chat::{
    ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatSnapshot, MessageState,
};
use massorca_protocol::methods::secrets::{SecretDecline, SecretRequest};
use massorca_ui::components::secret_request_card::SecretFocus;
use massorca_ui::components::transcript::TranscriptRow;
use tokio::sync::oneshot;

fn assistant(id: &str, position: u64, text: &str) -> ChatItem {
    ChatItem {
        id: id.to_owned(),
        position,
        seq: position,
        body: ChatItemBody::AssistantMessage {
            text: text.to_owned(),
            state: MessageState::Completed,
        },
        ..crate::service::fixtures::base_chat_item()
    }
}

fn snapshot(items: Vec<ChatItem>) -> StoreUpdate {
    let seq = items.last().map_or(0, |item| item.seq);
    StoreUpdate::Chat {
        session: "s1".to_owned(),
        event: ChatEvent::Snapshot(Box::new(ChatSnapshot {
            cursor: ChatCursor {
                epoch: "e1".to_owned(),
                seq,
            },
            items,
            ..crate::service::fixtures::base_chat_snapshot()
        })),
    }
}

/// A request for `OPENAI_API_KEY` in the rig's project `p1`, asked by `session` and in `state`.
fn request(id: &str, session: Option<&str>, state: &str) -> SecretRequest {
    SecretRequest {
        id: id.to_owned(),
        scope: "project:p1".to_owned(),
        name: "OPENAI_API_KEY".to_owned(),
        reason: "Calls the OpenAI API for the project.".to_owned(),
        session: session.map(str::to_owned),
        state: state.to_owned(),
        created_at_ms: 20,
        ..crate::service::fixtures::base_secret_request()
    }
}

fn requests(list: Vec<SecretRequest>) -> StoreUpdate {
    StoreUpdate::Secrets(SecretsUpdate::Requests(Ok(list)))
}

fn push(rig: &Rig, cx: &mut VisualTestContext, update: StoreUpdate) {
    rig.updates.send(update).expect("the store listens");
    cx.run_until_parked();
    draw(cx);
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let center = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element with selector {selector}"))
        .center();
    cx.simulate_click(center, Modifiers::default());
    cx.run_until_parked();
}

type DeclineCall = (
    SecretDecline,
    oneshot::Sender<Result<SecretRequest, Refusal>>,
);

/// Every decline the shell sent since the last look, with the reply that answers it.
fn decline_calls(script: &mut Script) -> Vec<DeclineCall> {
    let mut calls = Vec::new();
    while let Some(command) = script.next() {
        if let Command::Secret(SecretCommand::Decline { params, reply }) = command {
            calls.push((params, reply));
        }
    }
    calls
}

/// The request the open Add dialog answers, if a dialog is open.
fn dialog_request(rig: &Rig, cx: &mut VisualTestContext) -> Option<String> {
    rig.shell.read_with(cx, |shell, _| {
        shell
            .vault_dialog
            .as_ref()
            .and_then(|dialog| dialog.request.clone())
    })
}

/// A chat session of the rig with one message and the secret requests `list` held by the store.
fn chat_with(cx: &mut TestAppContext, list: Vec<SecretRequest>) -> (Rig, &mut VisualTestContext) {
    let (rig, cx) = session_rig(cx, vec![kind(false)], vec![chat_s1(false)]);
    push(
        &rig,
        cx,
        snapshot(vec![assistant("a1", 1, "I need a key.")]),
    );
    push(&rig, cx, requests(list));
    (rig, cx)
}

#[gpui::test]
fn a_pending_request_of_this_session_sits_in_its_transcript_with_add_and_decline(
    cx: &mut TestAppContext,
) {
    let (_rig, cx) = chat_with(cx, vec![request("r1", Some("s1"), "pending")]);

    assert!(cx.debug_bounds("transcript-row-secret-r1").is_some());
    assert!(cx.debug_bounds("button:secret-r1-add").is_some());
    assert!(cx.debug_bounds("button:secret-r1-decline").is_some());
}

#[gpui::test]
fn another_sessions_request_and_one_from_the_command_line_are_not_drawn_here(
    cx: &mut TestAppContext,
) {
    let (_rig, cx) = chat_with(
        cx,
        vec![
            request("r2", Some("s2"), "pending"),
            request("r3", None, "pending"),
        ],
    );

    assert!(cx.debug_bounds("transcript-row-secret-r2").is_none());
    assert!(cx.debug_bounds("transcript-row-secret-r3").is_none());
}

#[gpui::test]
fn add_opens_the_add_dialog_for_the_request_and_the_card_stays_while_it_is_open(
    cx: &mut TestAppContext,
) {
    let (rig, cx) = chat_with(cx, vec![request("r1", Some("s1"), "pending")]);

    click(cx, "button:secret-r1-add");

    assert_eq!(dialog_request(&rig, cx).as_deref(), Some("r1"));
    assert!(cx.debug_bounds("transcript-row-secret-r1").is_some());
}

#[gpui::test]
fn decline_sends_secret_decline_for_the_request_and_the_card_settles_as_declined(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = chat_with(cx, vec![request("r1", Some("s1"), "pending")]);

    click(cx, "button:secret-r1-decline");
    let mut calls = decline_calls(&mut rig.script);
    assert_eq!(calls.len(), 1, "one decline is sent");
    let (params, reply) = calls.remove(0);
    assert_eq!(params.request, "r1");
    let _ = reply.send(Ok(request("r1", Some("s1"), "declined")));
    push(
        &rig,
        cx,
        requests(vec![request("r1", Some("s1"), "declined")]),
    );

    assert!(cx.debug_bounds("button:secret-r1-decline").is_none());
    assert!(cx.debug_bounds("transcript-row-secret-r1").is_some());
}

#[gpui::test]
fn a_stored_request_settles_into_a_row_whose_open_vault_link_opens_the_vault(
    cx: &mut TestAppContext,
) {
    let (rig, cx) = chat_with(cx, vec![request("r1", Some("s1"), "stored")]);

    assert!(cx.debug_bounds("button:secret-r1-add").is_none());
    click(cx, "link:secret-r1-vault");

    let page = rig
        .shell
        .read_with(cx, |shell, _| shell.model().navigation().page);
    assert_eq!(page, Page::Settings);
    assert_eq!(
        rig.shell.read_with(cx, |shell, _| shell.settings.section),
        SettingsSection::Vault
    );
}

#[gpui::test]
fn a_team_request_opens_add_with_team_scope_and_offers_decline(cx: &mut TestAppContext) {
    let team = SecretRequest {
        scope: "team:t1".to_owned(),
        ..request("r1", Some("s1"), "pending")
    };
    let (rig, cx) = chat_with(cx, vec![team]);

    click(cx, "button:secret-r1-add");

    assert_eq!(dialog_request(&rig, cx).as_deref(), Some("r1"));
    assert_eq!(
        rig.shell
            .read_with(cx, |shell, _| shell
                .vault_dialog
                .as_ref()
                .map(|d| d.form.scope.clone()))
            .as_deref(),
        Some("team:t1")
    );
    assert!(cx.debug_bounds("button:secret-r1-decline").is_some());
}

#[gpui::test]
fn a_refused_answer_shows_its_reason_and_retry_opens_the_add_dialog_again(cx: &mut TestAppContext) {
    let (rig, cx) = chat_with(cx, vec![request("r1", Some("s1"), "pending")]);
    rig.shell.update(cx, |shell, cx| {
        shell.request_notice = Some(("r1".to_owned(), "The vault is locked.".to_owned()));
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("button:secret-r1-retry").is_some());
    click(cx, "button:secret-r1-retry");

    assert_eq!(dialog_request(&rig, cx).as_deref(), Some("r1"));
}

/// Closes the open Add dialog as Cancel and Escape do.
fn close_dialog(rig: &Rig, cx: &mut VisualTestContext) {
    cx.update(|window, app| {
        rig.shell
            .update(app, |shell, cx| shell.close_secret_dialog(window, cx));
    });
    cx.run_until_parked();
    draw(cx);
}

/// The focus handles of request `request`'s card, as the transcript drew it.
fn focus_of(rig: &Rig, cx: &mut VisualTestContext, request: &str) -> SecretFocus {
    rig.shell
        .read_with(cx, |shell, _| shell.secret_focus.get(request).cloned())
        .expect("the card drew with focus handles")
}

#[gpui::test]
fn closing_the_add_dialog_without_an_answer_returns_focus_to_its_add_button(
    cx: &mut TestAppContext,
) {
    let (rig, cx) = chat_with(cx, vec![request("r1", Some("s1"), "pending")]);
    click(cx, "button:secret-r1-add");

    close_dialog(&rig, cx);

    let control = focus_of(&rig, cx, "r1").control;
    assert!(
        cx.update(|window, _| control.is_focused(window)),
        "focus is not back on Add"
    );
}

#[gpui::test]
fn a_request_answered_while_its_dialog_is_open_returns_focus_to_its_card(cx: &mut TestAppContext) {
    let (rig, cx) = chat_with(cx, vec![request("r1", Some("s1"), "pending")]);
    click(cx, "button:secret-r1-add");
    push(
        &rig,
        cx,
        requests(vec![request("r1", Some("s1"), "stored")]),
    );

    close_dialog(&rig, cx);

    let card = focus_of(&rig, cx, "r1").card;
    assert!(
        cx.update(|window, _| card.is_focused(window)),
        "focus is not on the card"
    );
}

/// A read of paired host `host` that lists session `session` among its sessions.
fn host_lists(host: &str, session: &str) -> StoreUpdate {
    StoreUpdate::HostSessions(HostSessionsRead {
        host: host.to_owned(),
        request: 1,
        answer: Some(HostAgents {
            sessions: vec![agent(session, "w1", 1)],
            workspaces: Vec::new(),
        }),
    })
}

/// The host the card of request `request` names, as the shell draws the cards of session `session`.
fn host_of(rig: &Rig, cx: &mut VisualTestContext, session: &str, request: &str) -> String {
    let cards = rig.shell.update(cx, |shell, cx| {
        shell.session_secret_cards(session, "Claude", cx)
    });
    cards
        .iter()
        .find_map(|card| match &card.row {
            TranscriptRow::Secret { secret, .. } if secret.request_id.as_ref() == request => {
                Some(secret.host.to_string())
            }
            _ => None,
        })
        .expect("the request's card is drawn")
}

#[gpui::test]
fn a_card_names_the_paired_host_that_runs_its_session_and_this_pc_otherwise(
    cx: &mut TestAppContext,
) {
    let (rig, cx) = chat_with(cx, vec![request("r1", Some("s1"), "pending")]);
    push(&rig, cx, host_lists("pv-vps", "s9"));
    push(
        &rig,
        cx,
        requests(vec![
            request("r1", Some("s1"), "pending"),
            request("r9", Some("s9"), "pending"),
        ]),
    );

    assert_eq!(host_of(&rig, cx, "s9", "r9"), "pv-vps");
    assert_eq!(host_of(&rig, cx, "s1", "r1"), "this PC");
}
