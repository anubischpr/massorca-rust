//! `massorca orchestration send|check|reply|inbox` end to end (CLI-13, decision 0194): a worker writes to its coordinator, the
//! coordinator reads each message once and answers on its thread, a worker cannot read the inbox or send a deferred type,
//! a run cannot message a Run of another project, and a repeated request id answers from its receipt. The runs are fake
//! agents reading their identity from their own terminals, as in `run_scope_live`.

mod harness;

#[path = "run_scope_live/support.rs"]
mod support;

use harness::{Sandbox, execute, single_document};
use serde_json::Value;
use support::{
    KIND, Run, as_run, assert_scope_refusal, folder_project, message_of, owner_refused, run_ok,
    run_refused, sandbox, start_run, workspace,
};

/// The variable the service sets to a terminal's id in every terminal it starts.
const TERMINAL_ENV: &str = "MASSORCA_TERMINAL_ID";

/// `massorca --json <args>` typed by `run`'s agent inside its own terminal, which binds that terminal to a Run.
fn run_in_terminal(sandbox: &Sandbox, run: &Run, args: &[&str]) -> Value {
    let mut command = as_run(sandbox, run, args);
    command.env(TERMINAL_ENV, &run.terminal);
    let document = single_document(&execute(&mut command));
    assert_eq!(document["ok"], true, "{document}");
    document["result"].clone()
}

/// A coordinator run in project `notes`, bound to its own terminal by its own `run-create`, and a worker run in the same
/// project. Returns the coordinator, the worker and the Run's id.
fn coordinator_and_worker(sandbox: &Sandbox) -> (Run, Run, String) {
    folder_project(sandbox, "notes");
    workspace(sandbox, "notes", "main");
    let coordinator = start_run(sandbox, KIND, "main");
    let created = run_in_terminal(
        sandbox,
        &coordinator,
        &["orchestration", "run-create", "--title", "parser"],
    );
    let run = created["run"]["id"].as_str().expect("a run id").to_owned();
    let worker = start_run(sandbox, KIND, "main");
    (coordinator, worker, run)
}

#[test]
fn a_worker_writes_to_its_coordinator_and_the_coordinator_reads_each_message_once() {
    let sandbox = sandbox();
    let (coordinator, worker, run) = coordinator_and_worker(&sandbox);

    let sent = run_ok(
        &sandbox,
        &worker,
        &[
            "orchestration",
            "send",
            "--run",
            &run,
            "--to",
            "coordinator",
            "--subject",
            "lexer started",
            "--body",
            "tokens are next",
        ],
    );
    assert_eq!(sent["repeated"], false, "{sent}");
    let message = &sent["message"];
    assert_eq!(
        message["from"],
        worker.session.as_str(),
        "a worker writes as its session: {sent}"
    );
    assert_eq!(message["to_kind"], "coordinator", "{sent}");
    assert_eq!(message["read"], false, "{sent}");
    let id = message["id"].as_str().expect("a message id").to_owned();

    let checked = run_ok(&sandbox, &coordinator, &["orchestration", "check"]);
    let messages = checked["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 1, "{checked}");
    assert_eq!(messages[0]["id"], id.as_str(), "{checked}");
    assert_eq!(messages[0]["read"], true, "{checked}");

    let again = run_ok(&sandbox, &coordinator, &["orchestration", "check"]);
    assert_eq!(
        again["messages"],
        Value::Array(vec![]),
        "a read message is not returned twice: {again}"
    );

    let inbox = run_ok(&sandbox, &coordinator, &["orchestration", "inbox"]);
    assert_eq!(
        inbox["messages"].as_array().map(Vec::len),
        Some(1),
        "{inbox}"
    );
}

#[test]
fn the_coordinator_answers_on_the_thread_and_the_worker_reads_the_reply() {
    let sandbox = sandbox();
    let (coordinator, worker, run) = coordinator_and_worker(&sandbox);
    let sent = run_ok(
        &sandbox,
        &worker,
        &[
            "orchestration",
            "send",
            "--run",
            &run,
            "--to",
            "coordinator",
            "--subject",
            "lexer started",
            "--body",
            "tokens are next",
        ],
    );
    let question = sent["message"]["id"].as_str().expect("id").to_owned();
    let thread = sent["message"]["thread"]
        .as_str()
        .expect("thread")
        .to_owned();

    let reply = run_ok(
        &sandbox,
        &coordinator,
        &["orchestration", "reply", &question, "--body", "go ahead"],
    );
    assert_eq!(
        reply["message"]["in_reply_to"],
        question.as_str(),
        "{reply}"
    );
    assert_eq!(
        reply["message"]["thread"],
        thread.as_str(),
        "the reply joins the thread: {reply}"
    );
    assert_eq!(reply["message"]["from"], "coordinator", "{reply}");
    assert_eq!(reply["message"]["to_kind"], "session", "{reply}");
    assert_eq!(reply["message"]["to"], worker.session.as_str(), "{reply}");
    assert_eq!(reply["message"]["subject"], "Re: lexer started", "{reply}");

    let read = run_ok(
        &sandbox,
        &worker,
        &["orchestration", "check", "--run", &run],
    );
    let messages = read["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 1, "{read}");
    assert_eq!(messages[0]["body"], "go ahead", "{read}");
}

#[test]
fn a_worker_cannot_read_the_inbox_and_the_deferred_types_are_refused() {
    let sandbox = sandbox();
    let (coordinator, worker, run) = coordinator_and_worker(&sandbox);

    let inbox = run_refused(
        &sandbox,
        &worker,
        &["orchestration", "inbox", "--run", &run],
    );
    assert_eq!(inbox["code"], "orchestration.not_coordinator", "{inbox}");

    for kind in ["dispatch", "worker_done"] {
        let refused = run_refused(
            &sandbox,
            &coordinator,
            &[
                "orchestration",
                "send",
                "--run",
                &run,
                "--to",
                "coordinator",
                "--type",
                kind,
                "--subject",
                "s",
                "--body",
                "b",
            ],
        );
        assert_eq!(
            refused["code"], "orchestration.message_type_deferred",
            "{refused}"
        );
        assert!(message_of(&refused).contains("AUTO-16"), "{refused}");
    }
}

#[test]
fn a_run_cannot_message_a_run_of_another_project() {
    let sandbox = sandbox();
    let (_coordinator, _worker, run) = coordinator_and_worker(&sandbox);
    folder_project(&sandbox, "elsewhere");
    workspace(&sandbox, "elsewhere", "other");
    let outsider = start_run(&sandbox, KIND, "other");

    let refused = run_refused(
        &sandbox,
        &outsider,
        &[
            "orchestration",
            "send",
            "--run",
            &run,
            "--to",
            "coordinator",
            "--subject",
            "hello",
            "--body",
            "from another project",
        ],
    );
    assert_scope_refusal(&refused, &outsider);
}

#[test]
fn a_repeated_request_id_answers_from_its_receipt_and_a_reused_one_is_refused() {
    let sandbox = sandbox();
    let (_coordinator, worker, run) = coordinator_and_worker(&sandbox);
    let send = |body: &str| {
        vec![
            "orchestration".to_owned(),
            "send".to_owned(),
            "--run".to_owned(),
            run.clone(),
            "--to".to_owned(),
            "coordinator".to_owned(),
            "--subject".to_owned(),
            "lexer started".to_owned(),
            "--body".to_owned(),
            body.to_owned(),
            "--request-id".to_owned(),
            "req-send-1".to_owned(),
        ]
    };

    let first = run_ok(&sandbox, &worker, &refs(&send("tokens are next")));
    assert_eq!(first["repeated"], false, "{first}");
    let retried = run_ok(&sandbox, &worker, &refs(&send("tokens are next")));
    assert_eq!(retried["repeated"], true, "{retried}");
    assert_eq!(
        retried["message"]["id"], first["message"]["id"],
        "{retried}"
    );

    let reused = run_refused(&sandbox, &worker, &refs(&send("a different body")));
    assert_eq!(reused["code"], "orchestration.request_reused", "{reused}");
}

#[test]
fn the_owner_sends_to_a_task_as_the_coordinator_and_reads_the_inbox() {
    let sandbox = sandbox();
    let (coordinator, _worker, run) = coordinator_and_worker(&sandbox);
    let task = run_in_terminal_task(&sandbox, &coordinator, &run);

    let sent = sandbox.json_ok(
        "default",
        &[
            "orchestration",
            "send",
            "--run",
            &run,
            "--to",
            &task,
            "--subject",
            "start the lexer",
            "--body",
            "take the lexer task",
        ],
    );
    assert_eq!(sent["message"]["from"], "coordinator", "{sent}");
    assert_eq!(sent["message"]["to_kind"], "task", "{sent}");

    let inbox = sandbox.json_ok(
        "default",
        &["orchestration", "inbox", "--run", &run, "--to", &task],
    );
    assert_eq!(
        inbox["messages"].as_array().map(Vec::len),
        Some(1),
        "{inbox}"
    );

    let missing = owner_refused(
        &sandbox,
        &[
            "orchestration",
            "send",
            "--run",
            &run,
            "--to",
            "task-404",
            "--subject",
            "s",
            "--body",
            "b",
        ],
    );
    assert_eq!(missing["code"], "orchestration.task_not_found", "{missing}");

    let bad_payload = owner_refused(
        &sandbox,
        &[
            "orchestration",
            "send",
            "--run",
            &run,
            "--to",
            "coordinator",
            "--subject",
            "s",
            "--body",
            "b",
            "--payload",
            "not json",
        ],
    );
    assert_eq!(
        bad_payload["code"], "request.invalid_params",
        "{bad_payload}"
    );
}

/// The arguments as the `&str` slice a run is called with.
fn refs(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

/// Creates a task in the Run as its coordinator and returns its id.
fn run_in_terminal_task(sandbox: &Sandbox, coordinator: &Run, run: &str) -> String {
    let created = run_ok(
        sandbox,
        coordinator,
        &["orchestration", "task-create", "lexer", "--run", run],
    );
    created["task"]["id"]
        .as_str()
        .expect("a task id")
        .to_owned()
}

#[test]
fn a_replayed_check_is_not_answered_to_another_coordinator() {
    let sandbox = sandbox();
    let (coordinator, _worker, run) = coordinator_and_worker(&sandbox);
    // The owner reads with a request id; a coordinator run must not get that receipt back.
    sandbox.json_ok(
        "default",
        &[
            "orchestration",
            "check",
            "--run",
            &run,
            "--request-id",
            "req-check",
        ],
    );

    let replayed = run_refused(
        &sandbox,
        &coordinator,
        &[
            "orchestration",
            "check",
            "--run",
            &run,
            "--request-id",
            "req-check",
        ],
    );
    assert_eq!(
        replayed["code"], "orchestration.request_reused",
        "{replayed}"
    );
}

#[test]
fn a_reused_request_id_does_not_name_the_method_of_the_other_request() {
    let sandbox = sandbox();
    let (_coordinator, worker, run) = coordinator_and_worker(&sandbox);
    run_ok(
        &sandbox,
        &worker,
        &[
            "orchestration",
            "send",
            "--run",
            &run,
            "--to",
            "coordinator",
            "--subject",
            "s",
            "--body",
            "b",
            "--request-id",
            "req-n1",
        ],
    );

    let other_method = run_refused(
        &sandbox,
        &worker,
        &[
            "orchestration",
            "check",
            "--run",
            &run,
            "--request-id",
            "req-n1",
        ],
    );
    assert_eq!(
        other_method["code"], "orchestration.request_reused",
        "{other_method}"
    );
    assert!(
        message_of(&other_method).contains("another request"),
        "{other_method}"
    );
    assert!(
        other_method["data"].get("method").is_none(),
        "the other request's method is not named: {other_method}"
    );
}
