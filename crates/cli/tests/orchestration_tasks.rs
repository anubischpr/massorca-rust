//! `massorca orchestration` tasks and reset end to end (CLI-12, decision 0190): retried task mutations that take effect
//! once, tasks of the bound Run, reset scopes, and invalid statuses.

mod harness;
mod orchestration_support;

use harness::Sandbox;
use orchestration_support::*;
use serde_json::json;

fn new_run(sandbox: &Sandbox) -> String {
    let args = ["orchestration", "run-create", "--request-id", "req-run"];
    id_of(&outside(sandbox, &args)["run"])
}

#[test]
fn retried_task_mutations_take_effect_once_and_request_show_reports_them() {
    let sandbox = Sandbox::new();
    let run = new_run(&sandbox);
    let create = [
        "orchestration",
        "task-create",
        "Write the lexer",
        "--run",
        run.as_str(),
        "--request-id",
        "req-task",
    ];
    let created = outside(&sandbox, &create);
    assert_eq!(created["task"]["status"], "pending", "{created}");
    let task = id_of(&created["task"]);
    let again = outside(&sandbox, &create);
    assert_eq!(again["repeated"], true);
    assert_eq!(id_of(&again["task"]), task);

    let update = [
        "orchestration",
        "task-update",
        task.as_str(),
        "--status",
        "completed",
        "--request-id",
        "req-done",
    ];
    assert_eq!(outside(&sandbox, &update)["task"]["status"], "completed");
    // A later change, then the lost-response retry of the earlier one: the retry must not undo the later change.
    outside(
        &sandbox,
        &[
            "orchestration",
            "task-update",
            task.as_str(),
            "--status",
            "blocked",
        ],
    );
    let replayed = outside(&sandbox, &update);
    assert_eq!(replayed["repeated"], true);
    assert_eq!(replayed["task"]["status"], "blocked", "{replayed}");

    let tasks = outside(
        &sandbox,
        &["orchestration", "task-list", "--run", run.as_str()],
    );
    assert_eq!(count(&tasks, "tasks"), Some(1), "{tasks}");
    assert_eq!(tasks["tasks"][0]["status"], "blocked");
    let receipt = outside(&sandbox, &["orchestration", "request-show", "req-task"]);
    assert_eq!(receipt["method"], "orchestration.task_create");
    assert_eq!(receipt["subject_id"], task.as_str());
    assert_eq!(receipt["run_id"], run.as_str());

    let reuse = [
        "orchestration",
        "reset",
        "--scope",
        "all",
        "--request-id",
        "req-task",
    ];
    let reused = error_in(&sandbox, None, &reuse);
    assert_eq!(reused["code"], "orchestration.request_reused", "{reused}");
    assert_eq!(
        count(&outside(&sandbox, &["orchestration", "run-list"]), "runs"),
        Some(1)
    );
}

#[test]
fn inside_a_bound_terminal_a_task_needs_no_run() {
    let sandbox = Sandbox::new();
    let terminal = coordinator_terminal(&sandbox);
    let inside = Some(terminal.as_str());
    let run = id_of(&ok_in(&sandbox, inside, &["orchestration", "run-create"])["run"]);

    let task = ok_in(&sandbox, inside, &["orchestration", "task-create", "Plan"]);
    assert_eq!(task["task"]["run_id"], run.as_str());
    let listed = ok_in(&sandbox, inside, &["orchestration", "task-list"]);
    assert_eq!(count(&listed, "tasks"), Some(1), "{listed}");
    let shown = outside(&sandbox, &["orchestration", "run-show", run.as_str()]);
    assert_eq!(shown["tasks"][0]["title"], "Plan", "{shown}");

    let unbound = error_in(&sandbox, None, &["orchestration", "task-create", "Orphan"]);
    assert_eq!(unbound["code"], "orchestration.not_bound", "{unbound}");
    let explicit_args = [
        "orchestration",
        "task-create",
        "Orphan",
        "--run",
        run.as_str(),
    ];
    assert_eq!(
        outside(&sandbox, &explicit_args)["task"]["run_id"],
        run.as_str()
    );
}

#[test]
fn reset_clears_only_the_scope_it_names() {
    let sandbox = Sandbox::new();
    let run = new_run(&sandbox);
    outside(
        &sandbox,
        &["orchestration", "task-create", "One", "--run", run.as_str()],
    );
    outside(
        &sandbox,
        &["orchestration", "task-create", "Two", "--run", run.as_str()],
    );
    let list = ["orchestration", "task-list", "--run", run.as_str()];
    let runs = ["orchestration", "run-list"];

    let messages = outside(&sandbox, &["orchestration", "reset", "--scope", "messages"]);
    assert_eq!(messages["scope"], "messages");
    assert_eq!(
        messages["cleared"],
        json!({ "runs": 0, "tasks": 0, "messages": 0 })
    );
    assert_eq!(count(&outside(&sandbox, &list), "tasks"), Some(2));

    let reset_tasks = [
        "orchestration",
        "reset",
        "--scope",
        "tasks",
        "--request-id",
        "req-reset",
    ];
    let tasks = outside(&sandbox, &reset_tasks);
    assert_eq!(tasks["cleared"]["tasks"], 2, "{tasks}");
    assert_eq!(count(&outside(&sandbox, &list), "tasks"), Some(0));
    assert_eq!(count(&outside(&sandbox, &runs), "runs"), Some(1));
    // The retried reset reports the first counts and clears nothing new.
    let retried = outside(&sandbox, &reset_tasks);
    assert_eq!(retried["repeated"], true);
    assert_eq!(retried["cleared"]["tasks"], 2);

    let reset_all = [
        "orchestration",
        "reset",
        "--scope",
        "all",
        "--request-id",
        "req-all",
    ];
    let all = outside(&sandbox, &reset_all);
    assert_eq!(all["cleared"]["runs"], 1, "{all}");
    assert_eq!(count(&outside(&sandbox, &runs), "runs"), Some(0));
    let receipt = outside(&sandbox, &["orchestration", "request-show", "req-run"]);
    assert_eq!(
        receipt["state"], "applied",
        "a reset keeps request ids: {receipt}"
    );

    // New work after the resets survives a retry of either of them.
    let fresh = id_of(&outside(&sandbox, &["orchestration", "run-create"])["run"]);
    outside(
        &sandbox,
        &[
            "orchestration",
            "task-create",
            "Three",
            "--run",
            fresh.as_str(),
        ],
    );
    for retry in [&reset_all[..], &reset_tasks[..]] {
        assert_eq!(outside(&sandbox, retry)["repeated"], true);
    }
    let fresh_list = ["orchestration", "task-list", "--run", fresh.as_str()];
    assert_eq!(count(&outside(&sandbox, &fresh_list), "tasks"), Some(1));

    // A retried create whose record a reset removed answers that it took effect, and creates nothing.
    let retried_run = outside(
        &sandbox,
        &["orchestration", "run-create", "--request-id", "req-run"],
    );
    assert_eq!(retried_run["repeated"], true, "{retried_run}");
    assert_eq!(retried_run["record_gone"], true, "{retried_run}");
    assert!(retried_run.get("run").is_none(), "{retried_run}");
    assert_eq!(count(&outside(&sandbox, &runs), "runs"), Some(1));

    text_run(&sandbox, &["orchestration", "reset"])
        .failure()
        .code(2);
}

#[test]
fn an_invalid_status_is_refused_and_changes_nothing() {
    let sandbox = Sandbox::new();
    let run = new_run(&sandbox);
    let create = ["orchestration", "task-create", "One", "--run", run.as_str()];
    let task = id_of(&outside(&sandbox, &create)["task"]);

    let invalid = [
        "orchestration",
        "task-update",
        task.as_str(),
        "--status",
        "done",
    ];
    text_run(&sandbox, &invalid).failure().code(2);
    let pending_args = [
        "orchestration",
        "task-list",
        "--run",
        run.as_str(),
        "--status",
        "pending",
    ];
    let pending = outside(&sandbox, &pending_args);
    assert_eq!(count(&pending, "tasks"), Some(1), "unchanged: {pending}");

    let missing_args = [
        "orchestration",
        "task-update",
        "no-such-task",
        "--status",
        "ready",
        "--request-id",
        "req-miss",
    ];
    let other_status = [
        "orchestration",
        "task-update",
        task.as_str(),
        "--status",
        "ready",
        "--request-id",
        "req-up",
    ];
    outside(&sandbox, &other_status);
    let reused = [
        "orchestration",
        "task-update",
        task.as_str(),
        "--status",
        "failed",
        "--request-id",
        "req-up",
    ];
    let refused = error_in(&sandbox, None, &reused);
    assert_eq!(refused["code"], "orchestration.request_reused", "{refused}");
    let ready_args = [
        "orchestration",
        "task-list",
        "--run",
        run.as_str(),
        "--status",
        "ready",
    ];
    assert_eq!(count(&outside(&sandbox, &ready_args), "tasks"), Some(1));

    let missing = error_in(&sandbox, None, &missing_args);
    assert_eq!(missing["code"], "orchestration.task_not_found", "{missing}");
    assert_eq!(
        missing["data"]["recovery"],
        "massorca orchestration request-show req-miss"
    );
}
