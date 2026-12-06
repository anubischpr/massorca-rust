//! Agent cases of the run scope (decision 0191): a run starts children in its own project, is refused outside it, cannot
//! pass launch arguments or redirect its home, loses its command once it has ended, and the owner keeps every command.

use crate::harness::eventually;
use crate::support::*;

#[test]
fn a_run_starts_a_child_of_another_kind_in_its_project_and_waits_for_its_result() {
    let sandbox = sandbox();
    git_project(&sandbox, "repo");
    workspace(&sandbox, "repo", "lead");
    let parent = start_run(&sandbox, KIND, "lead");

    let child = run_ok(
        &sandbox,
        &parent,
        &[
            "agent",
            "delegate",
            "--kind",
            OTHER_KIND,
            "--prompt",
            "explore the file list",
            "--title",
            "Explore",
        ],
    );
    let child_id = id_of(&child);
    assert_eq!(child["kind"], OTHER_KIND, "{child}");
    assert_eq!(child["parent_id"], parent.session.as_str(), "{child}");

    // The parent waits on its child from its own run, and reads the child's result.
    let done = run_ok(
        &sandbox,
        &parent,
        &[
            "agent",
            "status",
            &child_id,
            "--until",
            "done",
            "--timeout",
            UNTIL_SECS,
        ],
    );
    assert_eq!(done["result"], "done: explore the file list", "{done}");
    let tree = run_ok(&sandbox, &parent, &["agent", "tree", &parent.session]);
    let children = tree["children"].as_array().expect("children");
    assert_eq!(children.len(), 1, "{tree}");
    assert_eq!(children[0]["id"], child_id.as_str(), "{tree}");
    assert_eq!(
        children[0]["result"], "done: explore the file list",
        "{tree}"
    );
}

#[test]
fn a_run_starts_a_child_of_another_kind_with_a_model_and_an_effort_in_its_project() {
    // `agent delegate` takes no model or effort on this branch, so the run starts the child in its project instead.
    let sandbox = sandbox();
    git_project(&sandbox, "repo");
    workspace(&sandbox, "repo", "lead");
    let parent = start_run(&sandbox, KIND, "lead");

    let child = run_ok(
        &sandbox,
        &parent,
        &[
            "agent",
            "start",
            OTHER_KIND,
            "--workspace",
            "lead",
            "--read-only",
            "--model",
            "m-large",
            "--effort",
            "high",
            "--prompt",
            "look around",
        ],
    );
    let child_id = id_of(&child);
    let shown = run_ok(&sandbox, &parent, &["agent", "status", &child_id]);
    assert_eq!(shown["kind"], OTHER_KIND, "{shown}");
    assert_eq!(shown["model"], "m-large", "{shown}");
    assert_eq!(shown["effort"], "high", "{shown}");
}

#[test]
fn a_run_cannot_start_a_session_in_another_project_and_the_refusal_says_what_to_do() {
    let sandbox = sandbox();
    git_project(&sandbox, "repo");
    workspace(&sandbox, "repo", "lead");
    folder_project(&sandbox, "notes");
    workspace(&sandbox, "notes", "other");
    let run = start_run(&sandbox, KIND, "lead");
    let before = session_ids(&sandbox);

    let error = run_refused(
        &sandbox,
        &run,
        &[
            "agent",
            "start",
            KIND,
            "--workspace",
            "other",
            "--read-only",
        ],
    );

    assert_scope_refusal(&error, &run);
    // The refusal names the run's own workspace by its id, the way out the owner's refusal text gives.
    let own = error["data"]["workspace"]
        .as_str()
        .expect("the run's workspace id");
    assert!(
        message_of(&error).contains(&format!("use your own workspace {own}")),
        "{error}"
    );
    assert_eq!(
        session_ids(&sandbox),
        before,
        "the refused start made no session"
    );
}

#[test]
fn a_run_cannot_share_its_workspace_with_a_writing_child_and_the_refusal_says_what_to_do() {
    let sandbox = sandbox();
    git_project(&sandbox, "repo");
    workspace(&sandbox, "repo", "lead");
    let parent = start_run(&sandbox, KIND, "lead");
    let before = session_ids(&sandbox);

    let error = run_refused(
        &sandbox,
        &parent,
        &[
            "agent",
            "delegate",
            "--prompt",
            "change the file",
            "--same-workspace",
            "--title",
            "Sharer",
        ],
    );

    assert_scope_refusal(&error, &parent);
    assert!(
        message_of(&error).contains("without --same-workspace"),
        "{error}"
    );
    assert!(message_of(&error).contains("with --read-only"), "{error}");
    assert_eq!(
        session_ids(&sandbox),
        before,
        "the refused delegation made no session"
    );
}

#[test]
fn a_run_may_share_its_workspace_only_with_a_read_only_child() {
    let sandbox = sandbox();
    git_project(&sandbox, "repo");
    workspace(&sandbox, "repo", "lead");
    let parent = start_run(&sandbox, KIND, "lead");
    let lead = sandbox.json_ok("default", &["workspace", "show", "lead"]);

    let child = run_ok(
        &sandbox,
        &parent,
        &[
            "agent",
            "delegate",
            "--prompt",
            "look around",
            "--read-only",
            "--same-workspace",
            "--title",
            "Reader",
        ],
    );
    assert_eq!(child["read_only"], true, "{child}");
    assert_eq!(child["workspace_id"], lead["id"], "{child}");
    run_ok(
        &sandbox,
        &parent,
        &[
            "agent",
            "status",
            &id_of(&child),
            "--until",
            "done",
            "--timeout",
            UNTIL_SECS,
        ],
    );
}

#[test]
fn a_run_writing_child_without_the_pick_gets_a_worktree_of_its_own() {
    let sandbox = sandbox();
    git_project(&sandbox, "repo");
    workspace(&sandbox, "repo", "lead");
    let parent = start_run(&sandbox, KIND, "lead");
    let lead = sandbox.json_ok("default", &["workspace", "show", "lead"]);

    let child = run_ok(
        &sandbox,
        &parent,
        &[
            "agent",
            "delegate",
            "--prompt",
            "change the file",
            "--title",
            "Writer",
        ],
    );
    assert_ne!(child["workspace_id"], lead["id"], "{child}");
    run_ok(
        &sandbox,
        &parent,
        &[
            "agent",
            "status",
            &id_of(&child),
            "--until",
            "done",
            "--timeout",
            UNTIL_SECS,
        ],
    );
}

#[test]
fn a_run_in_a_plain_folder_may_pass_same_workspace_for_a_writing_child() {
    let sandbox = sandbox();
    folder_project(&sandbox, "notes");
    workspace(&sandbox, "notes", "other");
    let parent = start_run(&sandbox, KIND, "other");
    let folder = sandbox.json_ok("default", &["workspace", "show", "other"]);

    let child = run_ok(
        &sandbox,
        &parent,
        &[
            "agent",
            "delegate",
            "--prompt",
            "change the file",
            "--same-workspace",
            "--title",
            "Sharer",
        ],
    );
    assert_eq!(child["workspace_id"], folder["id"], "{child}");
    run_ok(
        &sandbox,
        &parent,
        &[
            "agent",
            "status",
            &id_of(&child),
            "--until",
            "done",
            "--timeout",
            UNTIL_SECS,
        ],
    );
}

#[test]
fn a_run_cannot_pass_launch_arguments_of_its_own() {
    let sandbox = sandbox();
    git_project(&sandbox, "repo");
    workspace(&sandbox, "repo", "lead");
    let run = start_run(&sandbox, KIND, "lead");
    let before = session_ids(&sandbox);

    let error = run_refused(
        &sandbox,
        &run,
        &[
            "agent",
            "start",
            KIND,
            "--workspace",
            "lead",
            "--",
            "--dangerously-skip-permissions",
        ],
    );

    assert_eq!(error["code"], "request.invalid_params", "{error}");
    let message = message_of(&error);
    for flag in ["--model", "--effort", "--permission-mode"] {
        assert!(
            message.contains(flag),
            "the refusal names {flag}: {message}"
        );
    }
    assert_eq!(
        session_ids(&sandbox),
        before,
        "the refused start made no session"
    );
}

#[test]
fn a_run_cannot_redirect_its_home_but_a_harmless_variable_reaches_its_child() {
    let sandbox = sandbox_showing(&format!("{IDENTITY},MY_FLAG"));
    git_project(&sandbox, "repo");
    workspace(&sandbox, "repo", "lead");
    let run = start_run(&sandbox, KIND, "lead");

    let error = run_refused(
        &sandbox,
        &run,
        &[
            "agent",
            "start",
            KIND,
            "--workspace",
            "lead",
            "--read-only",
            "--env",
            "HOME=/nonexistent/fake-home",
        ],
    );
    assert_eq!(error["code"], "request.invalid_params", "{error}");
    assert!(message_of(&error).contains("HOME"), "{error}");

    // A name the kind does not list is refused, and the refusal names the one it does (G-h).
    let error = run_refused(
        &sandbox,
        &run,
        &[
            "agent",
            "start",
            KIND,
            "--workspace",
            "lead",
            "--read-only",
            "--env",
            "OTHER_FLAG=on",
        ],
    );
    assert_eq!(error["code"], "request.invalid_params", "{error}");
    let message = message_of(&error);
    assert!(
        message.contains("OTHER_FLAG") && message.contains("MY_FLAG"),
        "{message}"
    );

    let child = run_ok(
        &sandbox,
        &run,
        &[
            "agent",
            "start",
            KIND,
            "--workspace",
            "lead",
            "--read-only",
            "--env",
            "MY_FLAG=on",
        ],
    );
    let child_terminal = child["terminal_id"]
        .as_str()
        .expect("a terminal id")
        .to_owned();
    eventually("the harmless variable on the child's screen", || {
        (shown_value(&screen_text(&sandbox, &child_terminal), "MY_FLAG").as_deref() == Some("on"))
            .then_some(())
    });
}

#[test]
fn a_stale_run_token_fails_the_handshake_once_the_run_has_ended() {
    let sandbox = sandbox();
    git_project(&sandbox, "repo");
    workspace(&sandbox, "repo", "lead");
    let run = start_run(&sandbox, KIND, "lead");
    run_ok(&sandbox, &run, &["agent", "status", &run.session]);

    // The owner ends the run; its token no longer matches a live run.
    sandbox.json_ok("default", &["agent", "stop", &run.session, "--force"]);
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "status",
            &run.session,
            "--until",
            "exited",
            "--timeout",
            UNTIL_SECS,
        ],
    );

    let error = run_refused(&sandbox, &run, &["agent", "status", &run.session]);
    assert_eq!(error["code"], "auth.run_token_invalid", "{error}");
    let message = message_of(&error);
    assert!(message.contains("the run has ended"), "{message}");
    assert!(message.contains("owner's own terminal"), "{message}");
}

#[test]
fn the_owner_keeps_the_commands_a_run_is_refused() {
    let sandbox = sandbox();
    git_project(&sandbox, "repo");
    workspace(&sandbox, "repo", "lead");
    folder_project(&sandbox, "notes");
    workspace(&sandbox, "notes", "other");
    let _run = start_run(&sandbox, KIND, "lead");

    // The owner starts in another project, with launch arguments and with an env name a run may not set.
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "start",
            KIND,
            "--workspace",
            "other",
            "--read-only",
        ],
    );
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "start",
            KIND,
            "--workspace",
            "lead",
            "--read-only",
            "--",
            "--dangerously-skip-permissions",
        ],
    );
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "start",
            KIND,
            "--workspace",
            "lead",
            "--read-only",
            "--env",
            "HOME=/nonexistent/fake-home",
        ],
    );
}
