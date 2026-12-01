//! The message rules of `orchestration.send`, `check`, `reply` and `inbox` (decision 0194) that do not need a running
//! service: who speaks, what a run may not name, which types are refused, and the run scope of a Run's terminals.

use massorca_core_store::{
    OrchestrationChange, OrchestrationMessageRow, OrchestrationRecipient, OrchestrationRunRow,
    Store,
};
use massorca_protocol::methods::orchestration::{OrchestrationMessageKind, OrchestrationPriority};
use massorca_protocol::{ErrorBody, codes};
use serde_json::json;

use super::*;
use crate::permission::Principal;
use crate::permission::tests::run_principal;

fn store_with_run_bound_to(terminal: Option<&str>) -> Store {
    let store = Store::open_in_memory().expect("store");
    store
        .apply_orchestration_change(
            "req-run",
            "orchestration.run_create",
            "",
            OrchestrationChange::CreateRun {
                run: OrchestrationRunRow {
                    id: "run-1".to_owned(),
                    title: "parser".to_owned(),
                    created_at: 1,
                },
                terminal: terminal.map(str::to_owned),
            },
            1,
        )
        .expect("the run is stored");
    store
}

/// Where a terminal of the test runs: workspace `ws-9` of project `proj-1` (the run principal's own project), or
/// `ws-2` of `proj-2` for the other project.
fn own_project(terminal: &str) -> Option<(String, Option<String>)> {
    match terminal {
        "term-1" => Some(("ws-9".to_owned(), Some("proj-1".to_owned()))),
        "term-2" => Some(("ws-2".to_owned(), Some("proj-2".to_owned()))),
        _ => None,
    }
}

#[test]
fn a_run_bound_to_its_own_terminal_speaks_as_the_coordinator() {
    let speaker = run_speaker("sess-c", Some("run-1"), "run-1".to_owned());
    assert!(speaker.coordinator);
    assert_eq!(speaker.sender, COORDINATOR_SENDER);
    assert_eq!(speaker.address, OrchestrationRecipient::Coordinator);
}

#[test]
fn a_worker_run_writes_and_is_answered_as_its_own_session() {
    for own in [None, Some("run-9")] {
        let speaker = run_speaker("sess-w", own, "run-1".to_owned());
        assert!(!speaker.coordinator, "{own:?}");
        assert_eq!(speaker.sender, "sess-w");
        assert_eq!(
            speaker.address,
            OrchestrationRecipient::Session("sess-w".to_owned())
        );
    }
}

#[test]
fn a_run_that_names_a_from_field_is_refused() {
    let refused =
        sender_allowed(&run_principal(), Some(COORDINATOR_SENDER.to_owned())).unwrap_err();
    assert_eq!(
        refused.code,
        codes::ORCHESTRATION_SENDER_NOT_ALLOWED,
        "{refused:?}"
    );
    assert!(
        refused.message.contains("drop the from field"),
        "{}",
        refused.message
    );
}

#[test]
fn an_owner_may_send_only_as_the_coordinator() {
    assert!(sender_allowed(&Principal::Owner, None).is_ok());
    assert!(sender_allowed(&Principal::Owner, Some(COORDINATOR_SENDER.to_owned())).is_ok());
    let refused = sender_allowed(&Principal::Owner, Some("sess-1".to_owned())).unwrap_err();
    assert_eq!(refused.code, codes::REQUEST_INVALID_PARAMS, "{refused:?}");
}

#[test]
fn dispatch_and_worker_done_are_refused_until_settlement_exists() {
    for kind in [
        OrchestrationMessageKind::Dispatch,
        OrchestrationMessageKind::WorkerDone,
    ] {
        let refused = settable_kind(kind).unwrap_err();
        assert_eq!(
            refused.code,
            codes::ORCHESTRATION_MESSAGE_TYPE_DEFERRED,
            "{kind:?}"
        );
        assert!(refused.message.contains("AUTO-16"), "{}", refused.message);
    }
    assert_eq!(
        settable_kind(OrchestrationMessageKind::Question).unwrap(),
        OrchestrationMessageKind::Question
    );
    let unknown = settable_kind(OrchestrationMessageKind::Unknown).unwrap_err();
    assert_eq!(unknown.code, codes::REQUEST_INVALID_PARAMS);
    assert!(settable_priority(OrchestrationPriority::Unknown).is_err());
}

#[test]
fn a_run_scope_admits_a_run_bound_to_its_own_project_and_refuses_another() {
    let store = store_with_run_bound_to(Some("term-1"));
    let run = run_principal();
    assert!(require_run_in_scope(&run, own_project, &store, "orchestration.send", "run-1").is_ok());

    let other = store_with_run_bound_to(Some("term-2"));
    let refused =
        require_run_in_scope(&run, own_project, &other, "orchestration.send", "run-1").unwrap_err();
    assert_eq!(refused.code, codes::PERMISSION_RUN_SCOPE, "{refused:?}");
    assert!(
        refused.message.starts_with("orchestration.send"),
        "{}",
        refused.message
    );
    assert!(refused.message.contains("proj-2"), "{}", refused.message);
    assert_eq!(
        refused
            .data
            .as_ref()
            .map(|data| data["requested_project"].clone()),
        Some(json!("proj-2"))
    );
}

#[test]
fn a_run_with_no_terminal_or_an_unknown_terminal_is_outside_every_scope() {
    let run = run_principal();
    let unbound = store_with_run_bound_to(None);
    let refused = require_run_in_scope(&run, own_project, &unbound, "orchestration.inbox", "run-1")
        .unwrap_err();
    assert_eq!(refused.code, codes::PERMISSION_RUN_SCOPE);
    assert!(
        refused.message.contains("bound to no terminal"),
        "{}",
        refused.message
    );

    let gone = store_with_run_bound_to(Some("term-404"));
    let refused =
        require_run_in_scope(&run, own_project, &gone, "orchestration.check", "run-1").unwrap_err();
    assert_eq!(refused.code, codes::PERMISSION_RUN_SCOPE);
    assert!(
        refused.message.contains("no longer knows"),
        "{}",
        refused.message
    );
}

#[test]
fn the_owner_is_never_scoped() {
    let store = store_with_run_bound_to(Some("term-2"));
    assert!(
        require_run_in_scope(
            &Principal::Owner,
            own_project,
            &store,
            "orchestration.send",
            "run-1"
        )
        .is_ok()
    );
}

#[test]
fn a_payload_is_json_text_and_a_null_payload_is_none() {
    assert_eq!(
        payload_text(Some(json!({"a": 1}))).unwrap().as_deref(),
        Some("{\"a\":1}")
    );
    assert_eq!(payload_text(Some(json!(null))).unwrap(), None);
    assert_eq!(payload_text(None).unwrap(), None);
    let huge = json!({ "text": "x".repeat(MAX_PAYLOAD_BYTES) });
    assert_eq!(
        payload_text(Some(huge)).unwrap_err().code,
        codes::REQUEST_INVALID_PARAMS
    );
}

#[test]
fn a_reply_without_a_subject_answers_with_re_once() {
    assert_eq!(reply_subject("lexer"), "Re: lexer");
    assert_eq!(reply_subject("Re: lexer"), "Re: lexer");
}

#[test]
fn a_stored_message_reads_back_with_its_words_and_read_state() {
    let row = OrchestrationMessageRow {
        id: "msg-1".to_owned(),
        run_id: "run-1".to_owned(),
        sender: "coordinator".to_owned(),
        to: OrchestrationRecipient::Task("task-1".to_owned()),
        kind: "worker_done".to_owned(),
        priority: "urgent".to_owned(),
        subject: "done".to_owned(),
        body: "tests pass".to_owned(),
        thread_id: "msg-1".to_owned(),
        in_reply_to: None,
        payload: Some("{\"files\":2}".to_owned()),
        created_at: 5,
        read_at: Some(6),
    };
    let view = message_view(row);
    assert_eq!(view.kind, OrchestrationMessageKind::WorkerDone);
    assert_eq!(view.priority, OrchestrationPriority::Urgent);
    assert_eq!(view.to_kind, MessageAddressKind::Task);
    assert_eq!(view.to, "task-1");
    assert_eq!(view.payload, Some(json!({"files": 2})));
    assert!(view.read);

    let future = OrchestrationMessageRow {
        kind: "some_future_word".to_owned(),
        ..message_row_for_view()
    };
    assert_eq!(message_view(future).kind, OrchestrationMessageKind::Unknown);
}

fn message_row_for_view() -> OrchestrationMessageRow {
    OrchestrationMessageRow {
        id: "msg-2".to_owned(),
        run_id: "run-1".to_owned(),
        sender: "coordinator".to_owned(),
        to: OrchestrationRecipient::Coordinator,
        kind: "status".to_owned(),
        priority: "normal".to_owned(),
        subject: "s".to_owned(),
        body: "b".to_owned(),
        thread_id: "msg-2".to_owned(),
        in_reply_to: None,
        payload: None,
        created_at: 1,
        read_at: None,
    }
}

#[test]
fn an_error_for_a_message_names_only_the_message_id() {
    let error: ErrorBody = message_not_found("msg-404");
    assert_eq!(error.code, codes::ORCHESTRATION_MESSAGE_UNKNOWN);
    assert!(error.message.contains("msg-404"), "{}", error.message);
}
