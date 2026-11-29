//! The Add dialog's link mode (A28): "Link an existing secret instead" lists the owner's secrets held in other scopes, and
//! Link secret sends `secret.link` for the one chosen. Each test answers the scripted service's calls by hand.

use super::session_view_tests::{Rig, chat_s1, draw, kind, session_rig};
use crate::service::fixtures::base_secret_entry;
use crate::service::{Command, Refusal, Script, SecretCommand, SecretsUpdate, StoreUpdate};
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use massorca_protocol::methods::secrets::{SecretEntry, SecretLink};
use tokio::sync::oneshot;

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

/// An owned `OPENAI_API_KEY` in the global scope, which the rig's project `p1` can link its name to.
fn global_key() -> SecretEntry {
    SecretEntry {
        scope: "global".to_owned(),
        name: "OPENAI_API_KEY".to_owned(),
        owner_scope: "global".to_owned(),
        ..base_secret_entry()
    }
}

type LinkCall = (SecretLink, oneshot::Sender<Result<SecretEntry, Refusal>>);

/// Every link the shell sent since the last look, with the reply that answers it.
fn link_calls(script: &mut Script) -> Vec<LinkCall> {
    let mut calls = Vec::new();
    while let Some(command) = script.next() {
        if let Command::Secret(SecretCommand::Link { params, reply }) = command {
            calls.push((params, reply));
        }
    }
    calls
}

/// How many secrets the open Add dialog's link mode lists, or `None` while the dialog is not in link mode.
fn link_choices_shown(rig: &Rig, cx: &mut VisualTestContext) -> Option<usize> {
    rig.shell.read_with(cx, |shell, _| {
        shell
            .vault_dialog
            .as_ref()
            .and_then(|dialog| dialog.link.as_ref())
            .map(|link| link.choices.len())
    })
}

#[gpui::test]
fn the_add_dialog_links_its_name_to_another_scopes_secret_with_secret_link(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = session_rig(cx, vec![kind(false)], vec![chat_s1(false)]);
    push(
        &rig,
        cx,
        StoreUpdate::Secrets(SecretsUpdate::List(Ok(vec![global_key()]))),
    );
    rig.shell.update(cx, |shell, cx| shell.open_add_secret(cx));
    cx.run_until_parked();
    draw(cx);

    click(cx, "button:settings-vault-link");
    assert_eq!(
        link_choices_shown(&rig, cx),
        Some(1),
        "the dialog did not enter link mode"
    );

    rig.shell.update(cx, |shell, cx| shell.choose_link(0, cx));
    cx.update(|window, app| {
        rig.shell
            .update(app, |shell, cx| shell.link_secret(window, cx));
    });
    cx.run_until_parked();

    let mut calls = link_calls(&mut rig.script);
    assert_eq!(calls.len(), 1, "one link is sent");
    let (params, reply) = calls.remove(0);
    assert_eq!(
        params,
        SecretLink {
            scope: "project:p1".to_owned(),
            name: "OPENAI_API_KEY".to_owned(),
            from_scope: "global".to_owned(),
        }
    );
    let _ = reply.send(Ok(global_key()));
    cx.run_until_parked();
    draw(cx);
    assert!(
        rig.shell
            .read_with(cx, |shell, _| shell.vault_dialog.is_none()),
        "an accepted link closes the dialog"
    );
}

#[gpui::test]
fn back_leaves_the_link_mode_for_the_entry_fields(cx: &mut TestAppContext) {
    let (rig, cx) = session_rig(cx, vec![kind(false)], vec![chat_s1(false)]);
    push(
        &rig,
        cx,
        StoreUpdate::Secrets(SecretsUpdate::List(Ok(vec![global_key()]))),
    );
    rig.shell.update(cx, |shell, cx| shell.open_add_secret(cx));
    cx.run_until_parked();
    draw(cx);

    click(cx, "button:settings-vault-link");
    assert_eq!(link_choices_shown(&rig, cx), Some(1));
    click(cx, "button:settings-vault-link-back");

    assert_eq!(
        link_choices_shown(&rig, cx),
        None,
        "Back did not leave the link mode"
    );
}

#[gpui::test]
fn with_no_secret_in_another_scope_the_link_mode_lists_none(cx: &mut TestAppContext) {
    let (rig, cx) = session_rig(cx, vec![kind(false)], vec![chat_s1(false)]);
    rig.shell.update(cx, |shell, cx| shell.open_add_secret(cx));
    cx.run_until_parked();
    draw(cx);

    click(cx, "button:settings-vault-link");

    assert_eq!(
        link_choices_shown(&rig, cx),
        Some(0),
        "the link mode did not open with an empty list"
    );
}
