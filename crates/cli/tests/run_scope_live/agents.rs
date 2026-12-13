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

#[test]
fn a_chat_run_receives_home_profile_session_and_token_and_is_scoped_to_run_principal() {
    use serde_json::{Value, json};
    use std::fs;
    use std::path::PathBuf;

    const PROFILE: &str = "teamchat";
    let fake_agent = env!("CARGO_BIN_EXE_massorca-fake-agent");
    let sandbox = crate::harness::Sandbox::new();

    let user = sandbox.home().join("user");
    for (name, folder) in [
        ("HOME", ""),
        ("USERPROFILE", ""),
        ("APPDATA", "AppData/Roaming"),
        ("LOCALAPPDATA", "AppData/Local"),
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_DATA_HOME", ".local/share"),
        ("XDG_STATE_HOME", ".local/state"),
        ("XDG_CACHE_HOME", ".cache"),
    ] {
        let path = user.join(folder);
        fs::create_dir_all(&path).expect("a private folder");
        sandbox.set_env(name, &path.to_string_lossy());
    }

    let scripts = sandbox.home().join("scripts");
    fs::create_dir_all(&scripts).expect("scripts folder");
    let script_path = scripts.join("chat-run-scope.jsonl");
    let steps = [
        json!({ "await": "user" }),
        json!({
            "type": "system",
            "subtype": "init",
            "session_id": "s-chat-g1",
            "claude_code_version": "2.1.330"
        }),
        json!({
            "id": "own-status",
            "run_massorca": [
                "--json",
                "agent",
                "status",
                "$MASSORCA_AGENT_SESSION"
            ]
        }),
        json!({
            "id": "cross-project",
            "run_massorca": [
                "--json",
                "agent",
                "start",
                "fakeclaude",
                "--workspace",
                "other",
                "--read-only"
            ]
        }),
        json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "result": "done",
            "session_id": "s-chat-g1"
        }),
    ];
    let script_body: String = steps.iter().map(|s| format!("{s}\n")).collect();
    fs::write(&script_path, script_body).expect("write claude script");

    sandbox.set_env(
        "MASSORCA_TEST_VERSION_PROBE_ALLOW",
        &PathBuf::from(fake_agent).to_string_lossy(),
    );
    sandbox.set_env("FAKE_CLAUDE_SCRIPT", &script_path.to_string_lossy());

    sandbox.prepare_profile(PROFILE);
    let kinds_dir = sandbox.profile_dir(PROFILE).join("agents").join("kinds");
    fs::create_dir_all(&kinds_dir).expect("create kinds directory");
    let fakeclaude = json!({
        "id": "fakeclaude",
        "name": "Fake Claude",
        "program": [fake_agent],
        "prompt": { "mode": "none" },
        "session_ref": { "assign": ["--session-id", "{ref}"] },
        "resume": ["--resume", "{ref}"],
        "chat": { "adapter": "claude-stream-json", "min_version": "2.1.258", "max_major": 2 }
    });
    fs::write(kinds_dir.join("fakeclaude.json"), fakeclaude.to_string())
        .expect("write fakeclaude kind");

    let repo = sandbox.home().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let mut init_cmd = sandbox.command(PROFILE);
    let init_args = crate::harness::with_json(&["project", "add", path_text(&repo), "--folder"]);
    init_cmd.args(&init_args);
    for name in ["CLAUDE_CONFIG_DIR", "CODEX_HOME", "PI_CODING_AGENT_DIR"] {
        init_cmd.env_remove(name);
    }
    sandbox
        .run_prepared(PROFILE, &init_args, &mut init_cmd)
        .success();
    sandbox.json_ok(PROFILE, &["workspace", "create", "repo", "lead"]);

    let notes = sandbox.home().join("notes");
    fs::create_dir_all(&notes).expect("create notes");
    sandbox.json_ok(PROFILE, &["project", "add", path_text(&notes), "--folder"]);
    sandbox.json_ok(PROFILE, &["workspace", "create", "notes", "other"]);

    let started = sandbox.json_ok(
        PROFILE,
        &[
            "agent",
            "start",
            "fakeclaude",
            "--workspace",
            "lead",
            "--chat",
            "--prompt",
            "check run env",
        ],
    );
    assert_eq!(started["run"], "chat", "{started}");
    let session_id = id_of(&started);

    // Both `run_massorca` commands omit `--profile` and rely on `MASSORCA_HOME`, `MASSORCA_PROFILE`,
    // `MASSORCA_AGENT_SESSION`, and `MASSORCA_AGENT_TOKEN` injected by `spawn_chat_run`.
    sandbox.json_ok(
        PROFILE,
        &[
            "agent",
            "status",
            &session_id,
            "--until",
            "done",
            "--timeout",
            UNTIL_SECS,
        ],
    );

    let history = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
        .block_on(async {
            let profile = massorca_profile::Profile::resolve_with(
                Some(sandbox.home().to_path_buf()),
                Some(PROFILE.to_owned()),
                |_| None,
            )
            .expect("resolve profile");
            let client = massorca_client::Client::connect(
                &profile,
                massorca_client::ConnectOptions::new(massorca_protocol::PeerInfo {
                    name: "run-scope-chat-test".to_owned(),
                    version: "0.0.0-test".to_owned(),
                }),
            )
            .await
            .expect("connect to service");
            client
                .call::<_, massorca_protocol::methods::chat::ChatHistoryPage>(
                    massorca_protocol::methods::chat::HISTORY,
                    &massorca_protocol::methods::chat::ChatHistoryParams {
                        session: session_id.clone(),
                        before: None,
                        limit: Some(50),
                    },
                )
                .await
                .expect("agent.chat.history")
        });

    let exec_texts: Vec<String> =
        history
            .items
            .into_iter()
            .filter_map(|item| match item.body {
                massorca_protocol::methods::chat::ChatItemBody::AssistantMessage {
                    text, ..
                } if text.starts_with("exec:") => Some(text),
                _ => None,
            })
            .collect();
    assert!(
        exec_texts.len() >= 2,
        "expected two run_massorca assistant messages, got: {exec_texts:?}"
    );

    let parse_exec = |text: &str| -> (String, Value) {
        let rest = text.strip_prefix("exec:").expect("exec prefix");
        let (code, payload) = rest.split_once(':').expect("code and payload");
        let (stdout, _stderr) = payload.rsplit_once(':').expect("stdout and stderr");
        let doc: Value = serde_json::from_str(stdout).expect("valid JSON stdout");
        (code.to_owned(), doc)
    };

    let (status_code, status_doc) = parse_exec(&exec_texts[0]);
    assert_eq!(status_code, "0", "status failed: {}", exec_texts[0]);
    assert_eq!(status_doc["ok"], true, "{status_doc}");
    assert_eq!(
        status_doc["result"]["id"],
        session_id.as_str(),
        "{status_doc}"
    );

    let (cross_code, cross_doc) = parse_exec(&exec_texts[1]);
    assert_ne!(
        cross_code, "0",
        "cross-project start must be refused: {}",
        exec_texts[1]
    );
    assert_eq!(cross_doc["ok"], false, "{cross_doc}");
    assert_eq!(
        cross_doc["error"]["code"], "permission.run_scope",
        "{cross_doc}"
    );
}
