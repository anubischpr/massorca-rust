//! `massorca team message send|reply` and `massorca team inbox` end to end (decisions 0129 and 0257): outside a bot's
//! agent run each is refused with its own code before any service call; inside a live delegation tree, group mentions
//! (`@all`, `@idle`, `@<provider>`, `@worktree[:<name|id>]`) expand deterministically and deduplicated.

mod harness;

use std::fs;
use std::path::Path;
use std::process::Command;

use harness::{Sandbox, eventually, execute, git, git_repo, single_document, with_json};
use serde_json::{Value, json};

const UNTIL_SECS: &str = "60";

fn error_of(sandbox: &Sandbox, args: &[&str]) -> Value {
    let outcome = sandbox.run("default", &with_json(args)).failure().code(1);
    let document = single_document(&outcome);
    assert_eq!(document["ok"], false, "{document}");
    document["error"].clone()
}

fn kind_json(id: &str, name: &str) -> Value {
    json!({
        "id": id,
        "name": name,
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
        "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
        "status": {
            "mechanism": "env-command",
            "events": {
                "start": "idle",
                "prompt": "working",
                "ask": "waiting",
                "stop": "idle",
                "fail": "done:failure"
            },
            "result_field": "result"
        }
    })
}

fn screen_text(sandbox: &Sandbox, terminal: &str) -> String {
    let screen = sandbox.json_ok("default", &["terminal", "screen", terminal]);
    screen["lines"]
        .as_array()
        .map(|lines| lines.iter().filter_map(Value::as_str).collect::<String>())
        .unwrap_or_default()
}

fn shown_value(text: &str, name: &str) -> Option<String> {
    let marker = format!("value {name} [");
    let start = text.find(&marker)? + marker.len();
    let end = text[start..].find(']')? + start;
    Some(text[start..end].to_owned())
}

struct BotRun {
    session: String,
    token: String,
    terminal: String,
    task_id: String,
    workspace_id: String,
}

fn read_bot_run(sandbox: &Sandbox, task: &Value) -> BotRun {
    let task_id = task["id"]
        .as_str()
        .unwrap_or_else(|| panic!("missing task id in {task}"))
        .to_owned();
    let session = task["session_id"]
        .as_str()
        .unwrap_or_else(|| panic!("missing session_id in {task}"))
        .to_owned();
    let workspace_id = task["workspace_id"]
        .as_str()
        .unwrap_or_else(|| panic!("missing workspace_id in {task}"))
        .to_owned();
    let status = sandbox.json_ok("default", &["agent", "status", &session]);
    let terminal = status["terminal_id"]
        .as_str()
        .expect("terminal_id")
        .to_owned();
    let (shown_session, token) = eventually("run identity on terminal screen", || {
        let text = screen_text(sandbox, &terminal);
        Some((
            shown_value(&text, "MASSORCA_AGENT_SESSION")?,
            shown_value(&text, "MASSORCA_AGENT_TOKEN")?,
        ))
    });
    assert_eq!(shown_session, session);
    BotRun {
        session,
        token,
        terminal,
        task_id,
        workspace_id,
    }
}

fn settle_to_idle(sandbox: &Sandbox, run: &BotRun) {
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "status",
            &run.session,
            "--until",
            "waiting",
            "--timeout",
            UNTIL_SECS,
        ],
    );
    sandbox
        .run("default", &["terminal", "send", &run.terminal, "yes"])
        .success();
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "status",
            &run.session,
            "--until",
            "idle",
            "--timeout",
            UNTIL_SECS,
        ],
    );
}

fn as_run(sandbox: &Sandbox, run: &BotRun, args: &[&str]) -> Command {
    let mut command = sandbox.command("default");
    command
        .env("MASSORCA_PROFILE", "default")
        .env("MASSORCA_AGENT_SESSION", &run.session)
        .env("MASSORCA_AGENT_TOKEN", &run.token)
        .args(with_json(args));
    command
}

fn run_ok(sandbox: &Sandbox, run: &BotRun, args: &[&str]) -> Value {
    let outcome = execute(&mut as_run(sandbox, run, args));
    let document = single_document(&outcome);
    assert_eq!(document["ok"], true, "{document}");
    document["result"].clone()
}

fn run_err(sandbox: &Sandbox, run: &BotRun, args: &[&str]) -> Value {
    let outcome = execute(&mut as_run(sandbox, run, args));
    let document = single_document(&outcome);
    assert_eq!(document["ok"], false, "{document}");
    document["error"].clone()
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("UTF-8 path")
}

#[test]
fn team_messages_typed_outside_an_agent_run_are_refused_with_their_code() {
    let sandbox = Sandbox::new();
    sandbox.prepare_profile("default");

    let send = error_of(
        &sandbox,
        &[
            "team",
            "message",
            "send",
            "--to",
            "parent",
            "--type",
            "worker_done",
            "--subject",
            "Lexer",
            "--body",
            "Done",
            "--outcome",
            "succeeded",
        ],
    );
    assert_eq!(send["code"], "team.message_not_a_bot", "{send}");
    let reply = error_of(
        &sandbox,
        &["team", "message", "reply", "m1", "--body", "Thanks"],
    );
    assert_eq!(reply["code"], "team.message_not_a_bot", "{reply}");
    let inbox = error_of(&sandbox, &["team", "inbox", "--mark-read"]);
    assert_eq!(inbox["code"], "team.message_not_a_bot", "{inbox}");
}

#[test]
fn group_mentions_expand_across_providers_idle_and_worktrees_end_to_end() {
    let sandbox = Sandbox::new();
    sandbox.set_env(
        "FAKE_AGENT_SHOW_ENV",
        "MASSORCA_AGENT_SESSION,MASSORCA_AGENT_TOKEN",
    );
    sandbox.prepare_profile("default");
    let kinds_dir = sandbox.profile_dir("default").join("agents").join("kinds");
    fs::create_dir_all(&kinds_dir).expect("create kinds dir");
    fs::write(
        kinds_dir.join("fake.json"),
        kind_json("fake", "Fake one").to_string(),
    )
    .expect("write fake");
    fs::write(
        kinds_dir.join("fakeb.json"),
        kind_json("fakeb", "Fake two").to_string(),
    )
    .expect("write fakeb");

    let repo = sandbox.home().join("repo");
    git_repo(&repo);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@example.invalid"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    let ws_root = sandbox.home().join("ws");
    sandbox.json_ok(
        "default",
        &[
            "config",
            "set",
            "workspaces.default_root",
            path_str(&ws_root),
        ],
    );
    sandbox.json_ok(
        "default",
        &[
            "project",
            "add",
            path_str(&repo),
            "--workspaces-root",
            path_str(&ws_root),
        ],
    );

    sandbox.json_ok(
        "default",
        &["team", "create", "alpha", "--purpose", "Build"],
    );
    sandbox.json_ok(
        "default",
        &["team", "update", "alpha", "--workspaces", "true"],
    );
    sandbox.json_ok(
        "default",
        &[
            "team", "project", "add", "alpha", "repo", "--source", "repo",
        ],
    );
    sandbox.json_ok(
        "default",
        &[
            "team", "bot", "add", "alpha", "mara", "--agent", "fake", "--job", "Lead", "--lead",
        ],
    );
    sandbox.json_ok(
        "default",
        &[
            "team", "bot", "add", "alpha", "jun", "--agent", "fake", "--job", "Lexer",
        ],
    );
    sandbox.json_ok(
        "default",
        &[
            "team", "bot", "add", "alpha", "sora", "--agent", "fakeb", "--job", "Docs",
        ],
    );

    let parent_created = sandbox.json_ok(
        "default",
        &[
            "task",
            "create",
            "alpha",
            "Coordinate build",
            "--bot",
            "mara",
            "--project",
            "repo",
        ],
    );
    let parent_started = sandbox.json_ok(
        "default",
        &["task", "start", parent_created["id"].as_str().expect("id")],
    );
    let parent = read_bot_run(&sandbox, &parent_started);
    settle_to_idle(&sandbox, &parent);

    // 1) Writing child on provider `fake` in its own worktree, settled to Idle.
    let c_idle = run_ok(
        &sandbox,
        &parent,
        &["team", "delegate", "--bot", "jun", "--text", "Review lexer"],
    );
    let idle_run = read_bot_run(&sandbox, &c_idle["task"]);
    settle_to_idle(&sandbox, &idle_run);

    // 2) Writing child in its own worktree, held in Working state.
    let c_working = run_ok(
        &sandbox,
        &parent,
        &[
            "team",
            "delegate",
            "--bot",
            "jun",
            "--text",
            "Implement hold parser",
        ],
    );
    let working_run = read_bot_run(&sandbox, &c_working["task"]);
    eventually("working child enters hold", || {
        let text = screen_text(&sandbox, &working_run.terminal);
        text.contains("holding").then_some(())
    });

    // 3) Writing child on provider `fakeb` in its own worktree, settled to Idle.
    let c_other = run_ok(
        &sandbox,
        &parent,
        &["team", "delegate", "--bot", "sora", "--text", "Write docs"],
    );
    let other_run = read_bot_run(&sandbox, &c_other["task"]);
    settle_to_idle(&sandbox, &other_run);

    let idle_ws = sandbox.json_ok("default", &["workspace", "show", &idle_run.workspace_id]);
    let idle_wt_name = idle_ws["name"].as_str().expect("idle worktree name");
    let working_ws = sandbox.json_ok("default", &["workspace", "show", &working_run.workspace_id]);
    let working_wt_name = working_ws["name"].as_str().expect("worktree name");

    // @all -> all 3 children
    let sent_all = run_ok(
        &sandbox,
        &parent,
        &[
            "team",
            "message",
            "send",
            "--to",
            "@all",
            "--type",
            "status",
            "--subject",
            "All",
            "--body",
            "Broadcast",
        ],
    );
    assert_eq!(sent_all["message"]["to_task"], idle_run.task_id);

    // @idle -> idle_run + other_run (excludes working_run)
    run_ok(
        &sandbox,
        &parent,
        &[
            "team",
            "message",
            "send",
            "--to",
            "@idle",
            "--type",
            "handoff",
            "--subject",
            "Idle",
            "--body",
            "Ready work",
        ],
    );

    // @fakeb -> other_run only
    run_ok(
        &sandbox,
        &parent,
        &[
            "team",
            "message",
            "send",
            "--to",
            "@fakeb",
            "--type",
            "status",
            "--subject",
            "Fakeb",
            "--body",
            "Provider ping",
        ],
    );

    // @worktree:<idle_wt_name> -> idle_run only
    let idle_wt_target = format!("@worktree:{idle_wt_name}");
    run_ok(
        &sandbox,
        &parent,
        &[
            "team",
            "message",
            "send",
            "--to",
            &idle_wt_target,
            "--type",
            "status",
            "--subject",
            "LexerWT",
            "--body",
            "Lexer tree",
        ],
    );

    // @worktree:<working_wt_name> -> working_run only
    let wt_target = format!("@worktree:{working_wt_name}");
    run_ok(
        &sandbox,
        &parent,
        &[
            "team",
            "message",
            "send",
            "--to",
            &wt_target,
            "--type",
            "status",
            "--subject",
            "ParserWT",
            "--body",
            "Parser tree",
        ],
    );

    // @fake,@idle -> deduplicated across overlapping groups (each of the 3 gets 1 message)
    run_ok(
        &sandbox,
        &parent,
        &[
            "team",
            "message",
            "send",
            "--to",
            "@fake,@idle",
            "--type",
            "status",
            "--subject",
            "Dedup",
            "--body",
            "Once per task",
        ],
    );

    // Refusals: worker_done on group, and empty provider match
    let bad_done = run_err(
        &sandbox,
        &parent,
        &[
            "team",
            "message",
            "send",
            "--to",
            "@all",
            "--type",
            "worker_done",
            "--outcome",
            "succeeded",
            "--subject",
            "Bad",
            "--body",
            "No",
        ],
    );
    assert_eq!(bad_done["code"], "request.invalid_params", "{bad_done}");
    let no_match = run_err(
        &sandbox,
        &parent,
        &[
            "team",
            "message",
            "send",
            "--to",
            "@codex",
            "--type",
            "status",
            "--subject",
            "None",
            "--body",
            "Missing",
        ],
    );
    assert_eq!(no_match["code"], "team.message_no_edge", "{no_match}");

    let subjects = |run: &BotRun| -> (Vec<String>, Vec<String>) {
        let inbox = run_ok(&sandbox, run, &["team", "inbox", "--mark-read"]);
        let msgs = inbox["messages"].as_array().expect("messages array");
        let subs = msgs
            .iter()
            .map(|m| m["subject"].as_str().expect("subject").to_owned())
            .collect();
        let ids = msgs
            .iter()
            .map(|m| m["id"].as_str().expect("id").to_owned())
            .collect();
        (subs, ids)
    };

    let (idle_subs, idle_ids) = subjects(&idle_run);
    assert_eq!(idle_subs, vec!["All", "Idle", "LexerWT", "Dedup"]);
    let (working_subs, _) = subjects(&working_run);
    assert_eq!(working_subs, vec!["All", "ParserWT", "Dedup"]);
    let (other_subs, _) = subjects(&other_run);
    assert_eq!(other_subs, vec!["All", "Idle", "Fakeb", "Dedup"]);

    // Reply from a group-delivered message reaches the parent's inbox.
    run_ok(
        &sandbox,
        &idle_run,
        &[
            "team",
            "message",
            "reply",
            &idle_ids[0],
            "--body",
            "Ack from child",
        ],
    );
    let parent_inbox = run_ok(&sandbox, &parent, &["team", "inbox", "--mark-read"]);
    let parent_msgs = parent_inbox["messages"].as_array().expect("parent inbox");
    assert_eq!(parent_msgs.len(), 1);
    assert_eq!(parent_msgs[0]["body"], "Ack from child");

    // Release the held worker cleanly before Sandbox tears down.
    sandbox
        .run(
            "default",
            &["terminal", "send", &working_run.terminal, "release"],
        )
        .success();
    settle_to_idle(&sandbox, &working_run);
}
