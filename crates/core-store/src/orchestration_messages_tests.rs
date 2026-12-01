//! The orchestration message store (decision 0194): a check reads and marks a recipient's unread messages once, a reply
//! links to its message, references are checked, and each reset scope removes what it names.

use super::{OrchestrationMessageRow, OrchestrationRecipient};
use crate::orchestration::{
    OrchestrationChange, OrchestrationOutcome, OrchestrationResetScope, OrchestrationRunRow,
    OrchestrationTaskRow,
};
use crate::store::Store;

const AT: i64 = 1_000;

fn store_with_run_and_task() -> Store {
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
                    created_at: AT,
                },
                terminal: None,
            },
            AT,
        )
        .expect("run");
    store
        .apply_orchestration_change(
            "req-task",
            "orchestration.task_create",
            "",
            OrchestrationChange::CreateTask(OrchestrationTaskRow {
                id: "task-1".to_owned(),
                run_id: "run-1".to_owned(),
                title: "lexer".to_owned(),
                body: String::new(),
                status: "pending".to_owned(),
                created_at: AT,
                updated_at: AT,
            }),
            AT,
        )
        .expect("task");
    store
}

fn message(id: &str, sender: &str, to: OrchestrationRecipient) -> OrchestrationMessageRow {
    OrchestrationMessageRow {
        id: id.to_owned(),
        run_id: "run-1".to_owned(),
        sender: sender.to_owned(),
        to,
        kind: "status".to_owned(),
        priority: "normal".to_owned(),
        subject: "lexer started".to_owned(),
        body: "tokens are next".to_owned(),
        thread_id: id.to_owned(),
        in_reply_to: None,
        payload: None,
        created_at: AT,
        read_at: None,
    }
}

fn send(store: &Store, request: &str, row: OrchestrationMessageRow) -> OrchestrationOutcome {
    store
        .apply_orchestration_change(
            request,
            "orchestration.send",
            "",
            OrchestrationChange::SendMessage(row),
            AT,
        )
        .expect("the change is stored")
}

fn check(store: &Store, request: &str, recipient: OrchestrationRecipient) -> String {
    match store
        .apply_orchestration_change(
            request,
            "orchestration.check",
            "",
            OrchestrationChange::CheckInbox {
                run_id: "run-1".to_owned(),
                recipient,
            },
            AT,
        )
        .expect("the change is stored")
    {
        OrchestrationOutcome::Applied(receipt) => receipt.detail,
        other => panic!("expected an applied check, got {other:?}"),
    }
}

#[test]
fn a_check_returns_the_unread_message_once_and_then_marks_it_read() {
    let store = store_with_run_and_task();
    let sent = send(
        &store,
        "req-1",
        message(
            "msg-1",
            "coordinator",
            OrchestrationRecipient::Task("task-1".to_owned()),
        ),
    );
    assert!(matches!(sent, OrchestrationOutcome::Applied(_)));

    assert_eq!(check(&store, "req-2", task("task-1")), "msg-1");
    assert_eq!(check(&store, "req-3", task("task-1")), "");
    let read = store
        .orchestration_message("msg-1")
        .expect("read")
        .expect("the message");
    assert_eq!(read.read_at, Some(AT));
}

#[test]
fn a_check_reads_only_the_messages_of_its_recipient() {
    let store = store_with_run_and_task();
    send(
        &store,
        "req-1",
        message("msg-1", "coordinator", task("task-1")),
    );
    send(
        &store,
        "req-2",
        message("msg-2", "session-1", OrchestrationRecipient::Coordinator),
    );
    assert_eq!(
        check(&store, "req-3", OrchestrationRecipient::Coordinator),
        "msg-2"
    );
    assert_eq!(check(&store, "req-4", task("task-1")), "msg-1");
}

#[test]
fn a_repeated_request_id_takes_effect_once() {
    let store = store_with_run_and_task();
    send(
        &store,
        "req-1",
        message("msg-1", "coordinator", task("task-1")),
    );
    let again = send(
        &store,
        "req-1",
        message("msg-9", "coordinator", task("task-1")),
    );
    assert!(
        matches!(again, OrchestrationOutcome::Repeated(ref receipt) if receipt.subject_id.as_deref() == Some("msg-1"))
    );
    assert!(
        store
            .orchestration_message("msg-9")
            .expect("read")
            .is_none()
    );
}

#[test]
fn a_reply_links_its_thread_and_the_message_it_answers() {
    let store = store_with_run_and_task();
    send(
        &store,
        "req-1",
        message("msg-1", "coordinator", task("task-1")),
    );
    let mut reply = message(
        "msg-2",
        "task-1",
        OrchestrationRecipient::Session("session-1".to_owned()),
    );
    reply.thread_id = "msg-1".to_owned();
    reply.in_reply_to = Some("msg-1".to_owned());
    assert!(matches!(
        send(&store, "req-2", reply),
        OrchestrationOutcome::Applied(_)
    ));
    let stored = store
        .orchestration_message("msg-2")
        .expect("read")
        .expect("the reply");
    assert_eq!(stored.thread_id, "msg-1");
    assert_eq!(stored.in_reply_to.as_deref(), Some("msg-1"));
    assert_eq!(
        stored.to,
        OrchestrationRecipient::Session("session-1".to_owned())
    );
    assert!(
        store
            .orchestration_thread_exists("run-1", "msg-1")
            .expect("read")
    );
}

#[test]
fn an_unknown_task_or_reply_target_is_refused_and_stores_nothing() {
    let store = store_with_run_and_task();
    let to_nobody = send(
        &store,
        "req-1",
        message("msg-1", "coordinator", task("task-9")),
    );
    assert!(matches!(to_nobody, OrchestrationOutcome::TaskNotFound(ref task) if task == "task-9"));

    let mut dangling = message("msg-2", "task-1", OrchestrationRecipient::Coordinator);
    dangling.in_reply_to = Some("msg-404".to_owned());
    let refused = send(&store, "req-2", dangling);
    assert!(matches!(refused, OrchestrationOutcome::MessageNotFound(ref id) if id == "msg-404"));
    assert!(
        store
            .orchestration_messages("run-1", None)
            .expect("read")
            .is_empty()
    );
}

#[test]
fn inbox_lists_all_messages_or_one_recipients_oldest_first() {
    let store = store_with_run_and_task();
    send(
        &store,
        "req-1",
        message("msg-1", "coordinator", task("task-1")),
    );
    send(
        &store,
        "req-2",
        message("msg-2", "session-1", OrchestrationRecipient::Coordinator),
    );
    let all = store.orchestration_messages("run-1", None).expect("read");
    assert_eq!(
        all.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["msg-1", "msg-2"]
    );
    let to_task = store
        .orchestration_messages("run-1", Some(&task("task-1")))
        .expect("read");
    assert_eq!(
        to_task.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["msg-1"]
    );
}

#[test]
fn a_reset_clears_messages_by_scope() {
    let store = store_with_run_and_task();
    send(
        &store,
        "req-1",
        message("msg-1", "coordinator", task("task-1")),
    );
    send(
        &store,
        "req-2",
        message("msg-2", "session-1", OrchestrationRecipient::Coordinator),
    );
    reset(&store, "req-3", OrchestrationResetScope::Tasks);
    let left = store.orchestration_messages("run-1", None).expect("read");
    assert_eq!(
        left.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["msg-2"]
    );

    reset(&store, "req-4", OrchestrationResetScope::Messages);
    assert!(
        store
            .orchestration_messages("run-1", None)
            .expect("read")
            .is_empty()
    );
}

#[test]
fn removing_a_run_removes_its_messages() {
    let store = store_with_run_and_task();
    send(
        &store,
        "req-1",
        message("msg-1", "coordinator", task("task-1")),
    );
    reset(&store, "req-2", OrchestrationResetScope::All);
    assert!(
        store
            .orchestration_message("msg-1")
            .expect("read")
            .is_none()
    );
}

fn task(id: &str) -> OrchestrationRecipient {
    OrchestrationRecipient::Task(id.to_owned())
}

fn reset(store: &Store, request: &str, scope: OrchestrationResetScope) {
    assert!(matches!(
        store
            .apply_orchestration_change(
                request,
                "orchestration.reset",
                "",
                OrchestrationChange::Reset(scope),
                AT,
            )
            .expect("the reset is stored"),
        OrchestrationOutcome::Applied(_)
    ));
}

#[test]
fn the_recipient_queries_use_an_index_and_never_scan_the_table() {
    let store = store_with_run_and_task();
    let recipients = [
        OrchestrationRecipient::Coordinator,
        task("task-1"),
        OrchestrationRecipient::Session("session-1".to_owned()),
    ];
    for recipient in recipients {
        let sql = format!(
            "EXPLAIN QUERY PLAN SELECT id FROM orchestration_messages WHERE run_id = ?1 AND read_at IS NULL AND {}",
            super::recipient_predicate(&recipient)
        );
        let plan = store
            .query_all(
                &sql,
                rusqlite::params_from_iter(super::recipient_values("run-1", &recipient)),
                |row| row.get::<_, String>(3),
            )
            .expect("the plan");
        assert!(
            plan.iter().any(|step| step.contains("USING")),
            "{recipient:?} uses an index: {plan:?}"
        );
        assert!(
            plan.iter()
                .all(|step| !step.contains("SCAN orchestration_messages")),
            "{recipient:?} scans every message: {plan:?}"
        );
    }
}

#[test]
fn the_task_and_reply_indexes_exist() {
    let store = store_with_run_and_task();
    let names = store
        .query_all(
            "SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'orchestration_messages'",
            [],
            |row| row.get::<_, String>(0),
        )
        .expect("the indexes");
    assert!(
        names
            .iter()
            .any(|name| name == "orchestration_messages_by_task"),
        "{names:?}"
    );
    assert!(
        names
            .iter()
            .any(|name| name == "orchestration_messages_by_reply"),
        "{names:?}"
    );
}
