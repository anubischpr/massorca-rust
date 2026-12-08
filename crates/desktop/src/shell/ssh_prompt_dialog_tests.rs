//! Element and in-memory broker integration tests for the desktop SSH askpass dialog (REM-03).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread;

use gpui::{TestAppContext, VisualTestContext};
use massorca_core_remote::ssh_askpass::{self, Reply};
use massorca_core_remote::ssh_prompt::PromptKind;
use massorca_core_remote::ssh_prompt_broker::PromptBroker;
use zeroize::Zeroizing;

use super::service_tests::{Rig, click, draw, rig};
use crate::service::{
    Command, HostLink, SshPromptCoordinator, SshPromptNotice, SshPromptRequest, SshPromptResponse,
    StoreUpdate,
};

fn next_ssh_prompt_response(rig: &mut Rig) -> (u64, SshPromptResponse) {
    while let Some(command) = rig.script.next() {
        if let Command::RespondSshPrompt { id, response } = command {
            return (id, response);
        }
    }
    panic!("expected Command::RespondSshPrompt");
}

fn secret_request(id: u64) -> SshPromptRequest {
    SshPromptRequest {
        id,
        host: "vps".to_owned(),
        target: "deploy@vps.example".to_owned(),
        kind: PromptKind::Secret,
        text: "deploy@vps.example's password: ".to_owned(),
    }
}

fn type_secret(rig: &Rig, cx: &mut VisualTestContext, value: &str) {
    let field = rig.shell.read_with(cx, |shell, _| {
        shell
            .ssh_prompt
            .as_ref()
            .expect("ssh prompt dialog is open")
            .secret_field
            .clone()
            .expect("secret field is present")
    });
    field.update_in(cx, |field, window, cx| field.set_text(value, window, cx));
}

#[gpui::test]
fn secret_prompt_submits_typed_secret_and_closes_dialog(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.updates
        .send(StoreUpdate::SshPromptRequested(secret_request(11)))
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("ssh-prompt-text").is_some());
    assert!(cx.debug_bounds("ssh-prompt-secret").is_some());

    type_secret(&rig, cx, "test-passphrase");
    click(cx, "dialog-action");

    let (id, response) = next_ssh_prompt_response(&mut rig);
    assert_eq!(id, 11);
    match response {
        SshPromptResponse::Answer(secret) => assert_eq!(secret.as_str(), "test-passphrase"),
        SshPromptResponse::Declined => panic!("expected secret answer"),
    }
    assert!(
        rig.shell
            .read_with(cx, |shell, _| shell.ssh_prompt.is_none()),
        "dialog closes once submitted"
    );
}

#[gpui::test]
fn secret_prompt_cancel_sends_declined(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.updates
        .send(StoreUpdate::SshPromptRequested(secret_request(12)))
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);

    type_secret(&rig, cx, "discarded-secret");
    click(cx, "dialog-cancel");

    let (id, response) = next_ssh_prompt_response(&mut rig);
    assert_eq!(id, 12);
    assert!(matches!(response, SshPromptResponse::Declined));
    assert!(
        rig.shell
            .read_with(cx, |shell, _| shell.ssh_prompt.is_none())
    );
}

#[gpui::test]
fn host_key_prompt_sends_explicit_yes_or_no_without_secret_field(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.updates
        .send(StoreUpdate::SshPromptRequested(SshPromptRequest {
            id: 21,
            host: "vps".to_owned(),
            target: "deploy@vps.example".to_owned(),
            kind: PromptKind::HostKey,
            text: "Are you sure you want to continue connecting (yes/no/[fingerprint])?".to_owned(),
        }))
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("ssh-prompt-text").is_some());
    assert!(cx.debug_bounds("ssh-prompt-secret").is_none());

    click(cx, "dialog-cancel");
    let (id, response) = next_ssh_prompt_response(&mut rig);
    assert_eq!(id, 21);
    match response {
        SshPromptResponse::Answer(ans) => assert_eq!(ans.as_str(), "no"),
        SshPromptResponse::Declined => panic!("expected explicit no"),
    }

    rig.updates
        .send(StoreUpdate::SshPromptRequested(SshPromptRequest {
            id: 22,
            host: "vps".to_owned(),
            target: "deploy@vps.example".to_owned(),
            kind: PromptKind::HostKey,
            text: "Are you sure you want to continue connecting (yes/no/[fingerprint])?".to_owned(),
        }))
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);

    click(cx, "dialog-action");
    let (id, response) = next_ssh_prompt_response(&mut rig);
    assert_eq!(id, 22);
    match response {
        SshPromptResponse::Answer(ans) => assert_eq!(ans.as_str(), "yes"),
        SshPromptResponse::Declined => panic!("expected explicit yes"),
    }
}

#[gpui::test]
fn confirm_prompt_allows_on_action_and_declines_on_cancel(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.updates
        .send(StoreUpdate::SshPromptRequested(SshPromptRequest {
            id: 31,
            host: "vps".to_owned(),
            target: "deploy@vps.example".to_owned(),
            kind: PromptKind::Confirm,
            text: "Allow use of key deploy@vps?".to_owned(),
        }))
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);

    click(cx, "dialog-action");
    let (id, response) = next_ssh_prompt_response(&mut rig);
    assert_eq!(id, 31);
    match response {
        SshPromptResponse::Answer(ans) => assert_eq!(ans.as_str(), "yes"),
        SshPromptResponse::Declined => panic!("expected yes"),
    }

    rig.updates
        .send(StoreUpdate::SshPromptRequested(SshPromptRequest {
            id: 32,
            host: "vps".to_owned(),
            target: "deploy@vps.example".to_owned(),
            kind: PromptKind::Confirm,
            text: "Allow use of key deploy@vps?".to_owned(),
        }))
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);

    click(cx, "dialog-cancel");
    let (id, response) = next_ssh_prompt_response(&mut rig);
    assert_eq!(id, 32);
    assert!(matches!(response, SshPromptResponse::Declined));
}

#[gpui::test]
fn ssh_notice_shows_non_blocking_banner_without_opening_modal(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.updates
        .send(StoreUpdate::HostsResync(vec![
            massorca_client::HostRecord {
                name: "vps".to_owned(),
                addresses: vec!["127.0.0.1:9".to_owned()],
                ..crate::service::fixtures::base_host_record()
            },
        ]))
        .expect("store listens");
    rig.updates
        .send(StoreUpdate::SshPromptNotice(SshPromptNotice {
            id: 41,
            host: "vps".to_owned(),
            target: "deploy@vps.example".to_owned(),
            text: "Confirm user presence for key ED25519-SK".to_owned(),
        }))
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("ssh-prompt-notice-banner").is_some());
    assert!(cx.debug_bounds("ssh-prompt-text").is_none());

    rig.shell
        .update(cx, |shell, cx| shell.dismiss_ssh_prompt_notice(41, cx));
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("ssh-prompt-notice-banner").is_none());

    // A later notice with a new id shows again, and clears when the host connects.
    rig.updates
        .send(StoreUpdate::SshPromptNotice(SshPromptNotice {
            id: 42,
            host: "vps".to_owned(),
            target: "deploy@vps.example".to_owned(),
            text: "Confirm user presence for key ED25519-SK".to_owned(),
        }))
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("ssh-prompt-notice-banner").is_some());

    rig.updates
        .send(StoreUpdate::HostLinkChanged {
            name: "vps".to_owned(),
            link: HostLink::Connected {
                server: "vps".to_owned(),
                version: "0.1.0".to_owned(),
            },
        })
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("ssh-prompt-notice-banner").is_none());
}

#[gpui::test]
fn end_to_end_in_memory_broker_delivers_dialog_answer_to_askpass_helper(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    // Keep GPUI's TestScheduler strictly on the test thread by forwarding updates from the
    // coordinator's channel on the test thread rather than waking TestScheduler from broker OS threads.
    let (broker_tx, mut broker_rx) = tokio::sync::mpsc::unbounded_channel();
    let coordinator = SshPromptCoordinator::new(broker_tx);
    let suppressed = Arc::new(AtomicBool::new(false));
    let setup = coordinator.setup_with_helper(
        "vps".to_owned(),
        "deploy@vps.example".to_owned(),
        PathBuf::from("massorca"),
        suppressed,
    );
    let broker = PromptBroker::start(&setup).expect("in-memory broker starts");
    let endpoint = broker.wiring().endpoint.clone();
    let nonce = broker.wiring().nonce.as_str().to_owned();

    let helper_thread = thread::spawn(move || {
        ssh_askpass::answer(&endpoint, &nonce, "deploy@vps.example's password: ", None)
    });

    // Forward the broker's StoreUpdate::SshPromptRequested into the GPUI Shell.
    for _ in 0..200 {
        while let Ok(update) = broker_rx.try_recv() {
            rig.updates.send(update).expect("store listens");
        }
        cx.run_until_parked();
        if rig
            .shell
            .read_with(cx, |shell, _| shell.ssh_prompt.is_some())
        {
            break;
        }
        thread::sleep(std::time::Duration::from_millis(5));
    }
    draw(cx);
    assert!(
        cx.debug_bounds("ssh-prompt-secret").is_some(),
        "dialog opened from in-memory broker"
    );

    type_secret(&rig, cx, "fixture-secret-value");
    click(cx, "dialog-action");

    let (id, response) = next_ssh_prompt_response(&mut rig);
    assert!(coordinator.resolve(id, response));

    let reply = helper_thread
        .join()
        .expect("helper joins")
        .expect("broker answered helper");
    match reply {
        Reply::Answer(secret) => {
            assert_eq!(secret, Zeroizing::new("fixture-secret-value".to_owned()))
        }
        Reply::Shown => panic!("expected secret reply"),
    }
    drop(broker);
    while let Ok(update) = broker_rx.try_recv() {
        rig.updates.send(update).expect("store listens");
    }
    cx.run_until_parked();
    draw(cx);
    assert!(
        rig.shell
            .read_with(cx, |shell, _| shell.ssh_prompt.is_none()),
        "dialog cleared after broker reply"
    );
}
