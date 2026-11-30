//! `massorca orchestration` Runs end to end (CLI-12, decision 0190): a retried run-create that takes effect once and is
//! reported by `request-show`, an unknown request id, binding the calling terminal, the recovery hint of a failed
//! mutation, and the retired coordinator commands.

mod harness;
mod orchestration_support;

use harness::{Sandbox, eventually, stdout_text};
use orchestration_support::*;
use serde_json::json;

#[test]
fn a_retried_run_create_takes_effect_once_and_request_show_reports_it() {
    let sandbox = Sandbox::new();
    let create = [
        "orchestration",
        "run-create",
        "--title",
        "parser",
        "--request-id",
        "req-run",
    ];
    let first = outside(&sandbox, &create);
    assert_eq!(first["repeated"], false, "{first}");
    assert_eq!(first["request_id"], "req-run");
    assert!(
        first.get("terminal").is_none(),
        "outside a terminal nothing is bound: {first}"
    );
    let run = id_of(&first["run"]);

    // The first response was lost; the caller retries with the same id.
    let retried = outside(&sandbox, &create);
    assert_eq!(retried["repeated"], true, "{retried}");
    assert_eq!(id_of(&retried["run"]), run);
    assert_eq!(
        count(&outside(&sandbox, &["orchestration", "run-list"]), "runs"),
        Some(1)
    );

    let receipt = outside(&sandbox, &["orchestration", "request-show", "req-run"]);
    assert_eq!(receipt["state"], "applied", "{receipt}");
    assert_eq!(receipt["method"], "orchestration.run_create");
    assert_eq!(receipt["subject_id"], run.as_str());
    assert_eq!(receipt["run_id"], run.as_str());
}

#[test]
fn an_unknown_request_id_says_it_did_not_take_effect() {
    let sandbox = Sandbox::new();
    let receipt = outside(&sandbox, &["orchestration", "request-show", "never-sent"]);
    assert_eq!(receipt["state"], "unknown", "{receipt}");
    assert_eq!(receipt["request_id"], "never-sent");
    assert!(receipt.get("method").is_none(), "{receipt}");

    let shown = text_run(&sandbox, &["orchestration", "request-show", "never-sent"]).success();
    let text = stdout_text(&shown);
    assert!(
        text.contains("retrying with the same request id is safe"),
        "{text}"
    );
}

#[test]
fn run_create_and_run_use_bind_the_calling_terminal() {
    let sandbox = Sandbox::new();
    let terminal = coordinator_terminal(&sandbox);
    let inside = Some(terminal.as_str());

    let created = ok_in(
        &sandbox,
        inside,
        &["orchestration", "run-create", "--title", "first"],
    );
    assert_eq!(created["terminal"], terminal.as_str(), "{created}");
    let first = id_of(&created["run"]);
    assert_eq!(
        id_of(&ok_in(&sandbox, inside, &["orchestration", "run-current"])),
        first
    );
    let shown = outside(&sandbox, &["orchestration", "run-show", first.as_str()]);
    assert_eq!(shown["terminals"], json!([terminal]), "{shown}");

    let second = id_of(
        &outside(
            &sandbox,
            &["orchestration", "run-create", "--title", "second"],
        )["run"],
    );
    let used = ok_in(
        &sandbox,
        inside,
        &[
            "orchestration",
            "run-use",
            second.as_str(),
            "--request-id",
            "req-use",
        ],
    );
    assert_eq!(id_of(&used["run"]), second);
    assert_eq!(
        id_of(&ok_in(&sandbox, inside, &["orchestration", "run-current"])),
        second
    );
    let shown = outside(&sandbox, &["orchestration", "run-show", first.as_str()]);
    assert_eq!(shown["terminals"], json!([]), "the binding moved: {shown}");

    // One id names one mutation: reusing it for another method is refused and changes nothing.
    let reused = error_in(
        &sandbox,
        inside,
        &["orchestration", "run-create", "--request-id", "req-use"],
    );
    assert_eq!(reused["code"], "orchestration.request_reused", "{reused}");
    assert_eq!(
        count(&outside(&sandbox, &["orchestration", "run-list"]), "runs"),
        Some(2)
    );

    // A failed mutation names the command that tells whether it took effect.
    let missing = error_in(
        &sandbox,
        inside,
        &[
            "orchestration",
            "run-use",
            "no-such-run",
            "--request-id",
            "req-miss",
        ],
    );
    assert_eq!(missing["code"], "orchestration.run_not_found", "{missing}");
    assert_eq!(
        missing["data"]["recovery"],
        "massorca orchestration request-show req-miss"
    );
    let message = missing["message"].as_str().unwrap_or_default();
    assert!(message.contains("request-show req-miss"), "{missing}");
    assert_eq!(
        outside(&sandbox, &["orchestration", "request-show", "req-miss"])["state"],
        "unknown"
    );

    // Outside a terminal there is nothing to read or bind.
    let current = error_in(&sandbox, None, &["orchestration", "run-current"]);
    assert_eq!(current["code"], "orchestration.not_bound", "{current}");
    let unbound = error_in(
        &sandbox,
        None,
        &["orchestration", "run-use", first.as_str()],
    );
    assert_eq!(unbound["code"], "orchestration.not_bound", "{unbound}");

    // A terminal id the host does not know is refused before anything is stored.
    let ghost_args = ["orchestration", "run-create", "--request-id", "req-ghost"];
    let ghost = error_in(&sandbox, Some("no-such-terminal"), &ghost_args);
    assert_eq!(ghost["code"], "orchestration.terminal_unknown", "{ghost}");
    assert_eq!(
        outside(&sandbox, &["orchestration", "request-show", "req-ghost"])["state"],
        "unknown"
    );
    assert_eq!(
        count(&outside(&sandbox, &["orchestration", "run-list"]), "runs"),
        Some(2)
    );
}

#[test]
fn a_retry_answers_from_its_receipt_even_after_its_terminal_is_gone() {
    let sandbox = Sandbox::new();
    let terminal = coordinator_terminal(&sandbox);
    let inside = Some(terminal.as_str());
    let create = [
        "orchestration",
        "run-create",
        "--title",
        "first",
        "--request-id",
        "req-run",
    ];
    let run = id_of(&ok_in(&sandbox, inside, &create)["run"]);
    let use_args = [
        "orchestration",
        "run-use",
        run.as_str(),
        "--request-id",
        "req-use",
    ];
    ok_in(&sandbox, inside, &use_args);

    // Retried from outside the terminal, run-create reports the terminal the first call bound.
    let elsewhere = outside(&sandbox, &create);
    assert_eq!(elsewhere["repeated"], true, "{elsewhere}");
    assert_eq!(elsewhere["terminal"], terminal.as_str(), "{elsewhere}");

    sandbox.json_ok("default", &["terminal", "close", terminal.as_str()]);
    for args in [&create[..], &use_args[..]] {
        let retried = ok_in(&sandbox, inside, args);
        assert_eq!(retried["repeated"], true, "{retried}");
        assert_eq!(id_of(&retried["run"]), run);
    }
    // A new request still needs a terminal the host knows.
    let fresh = ["orchestration", "run-create", "--request-id", "req-new"];
    let refused = error_in(&sandbox, inside, &fresh);
    assert_eq!(
        refused["code"], "orchestration.terminal_unknown",
        "{refused}"
    );
}

#[test]
fn an_exited_terminal_can_still_be_bound() {
    let sandbox = Sandbox::new();
    let terminal = coordinator_terminal(&sandbox);
    sandbox.json_ok("default", &["terminal", "kill", terminal.as_str()]);
    eventually("the terminal exits", || {
        let shown = sandbox.json_ok("default", &["terminal", "show", terminal.as_str()]);
        (shown["state"] == "exited").then_some(())
    });
    let created = ok_in(
        &sandbox,
        Some(terminal.as_str()),
        &["orchestration", "run-create"],
    );
    assert_eq!(created["terminal"], terminal.as_str(), "{created}");
}

#[test]
fn a_reused_request_id_with_other_parameters_is_refused() {
    let sandbox = Sandbox::new();
    let first = [
        "orchestration",
        "run-create",
        "--title",
        "one",
        "--request-id",
        "req-run",
    ];
    outside(&sandbox, &first);
    let other = [
        "orchestration",
        "run-create",
        "--title",
        "two",
        "--request-id",
        "req-run",
    ];
    let refused = error_in(&sandbox, None, &other);
    assert_eq!(refused["code"], "orchestration.request_reused", "{refused}");
    let runs = outside(&sandbox, &["orchestration", "run-list"]);
    assert_eq!(count(&runs, "runs"), Some(1), "{runs}");
    assert_eq!(runs["runs"][0]["title"], "one");
}

#[test]
fn the_terminal_is_sent_only_to_the_service_that_started_it() {
    let sandbox = Sandbox::new();
    let terminal = coordinator_terminal(&sandbox);
    // A terminal of another profile's service: its id means nothing to this service.
    let created = run_in_profile(
        &sandbox,
        Some(terminal.as_str()),
        "other",
        &["orchestration", "run-create"],
    );
    let created = harness::single_document(&created.success())["result"].clone();
    assert!(created.get("terminal").is_none(), "{created}");
}

#[test]
fn the_retired_coordinator_commands_point_to_the_skill_and_do_nothing() {
    let sandbox = Sandbox::new();
    for command in ["coordinator-start", "coordinator-stop"] {
        let args = ["--no-autostart", "orchestration", command, "--task", "x"];
        let result = sandbox.json_ok("default", &args);
        assert_eq!(result["retired"], true, "{result}");
        let message = result["message"].as_str().unwrap_or_default();
        assert!(message.contains("orchestration skill"), "{result}");
    }
    let status = sandbox.status("default");
    assert_eq!(status["running"], false, "nothing was started: {status}");
}
