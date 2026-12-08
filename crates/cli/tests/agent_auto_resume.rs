//! Automatic resume after a service restart (decision 0054, amended): a session whose last run the service stopped starts
//! again once when the service starts. One the user stopped, one that exited on its own, and one without an agent ref
//! stay exited with their reason, and a resume that fails is not tried again. The fake agent plays the vendor CLI.

mod harness;

use std::fs;
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use harness::{
    ChildGuard, Sandbox, eventually, execute, execute_with_stdin, massorca_in, single_document,
    stdout_text, with_json,
};
use serde_json::{Value, json};

const NOTE: &str = "Resumed automatically after the service restarted.";
const NO_REF: &str = "kind noref declares no way to learn or assign its agent ref (session_ref), so a run cannot be resumed";

/// Declares `kind` as the fake agent with a resume form; `extra` replaces fields of the declaration.
fn declare(sandbox: &Sandbox, kind: &str, extra: Value) {
    declare_in(sandbox, "default", kind, extra);
}

fn declare_in(sandbox: &Sandbox, profile: &str, kind: &str, extra: Value) {
    let dir = sandbox.profile_dir(profile).join("agents").join("kinds");
    sandbox.prepare_profile(profile);
    fs::create_dir_all(&dir).expect("create the kinds directory");
    let mut declared = json!({
        "id": kind,
        "name": "Fake agent",
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
        "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
        "resume": ["--resume", "{ref}"],
        "status": { "mechanism": "env-command", "events": { "start": "idle", "stop": "done" } }
    });
    for (key, value) in extra.as_object().expect("an object") {
        if value.is_null() {
            declared.as_object_mut().expect("an object").remove(key);
        } else {
            declared[key] = value.clone();
        }
    }
    fs::write(dir.join(format!("{kind}.json")), declared.to_string()).expect("write a kind");
}

fn path_text(path: &Path) -> &str {
    path.to_str().expect("a UTF-8 path")
}

/// A project folder with workspace `main`.
fn add_workspace(sandbox: &Sandbox) {
    let notes = sandbox.home().join("notes");
    fs::create_dir_all(&notes).unwrap();
    sandbox.json_ok(
        "default",
        &["project", "add", path_text(&notes), "--folder"],
    );
    sandbox.json_ok("default", &["workspace", "create", "notes", "main"]);
}

/// Starts the service with `env` set on it, and waits until it serves.
fn start_service(sandbox: &Sandbox, env: &[(&str, &str)]) -> ChildGuard {
    sandbox.track("default");
    let mut command = massorca_in(sandbox.home());
    command
        .args(["--profile", "default", "service", "run"])
        .env("MASSORCA_TERMINAL_HOST", "embedded")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (name, value) in env {
        command.env(name, value);
    }
    let guard = ChildGuard::new(command.spawn().expect("the service process starts"));
    sandbox.wait_for_running("default", true);
    guard
}

/// Stops the service the way `massorca service stop` does: its live runs end as `service_stopped`.
fn stop_service(sandbox: &Sandbox) {
    sandbox.run("default", &["service", "stop"]).success();
    sandbox.wait_for_running("default", false);
}

/// Starts `kind` in `main` and returns the session once its first report says it is idle.
fn start_idle(sandbox: &Sandbox, kind: &str) -> Value {
    let started = sandbox.json_ok("default", &["agent", "start", kind, "--workspace", "main"]);
    let id = started["id"].as_str().expect("a session id").to_owned();
    eventually("the first report", || {
        let shown = sandbox.json_ok("default", &["agent", "status", &id]);
        (shown["activity"]["state"] == "idle").then_some(shown)
    })
}

fn status(sandbox: &Sandbox, session: &str) -> Value {
    sandbox.json_ok("default", &["agent", "status", session])
}

fn id_of(session: &Value) -> String {
    session["id"].as_str().expect("a session id").to_owned()
}

fn exit_reason(session: &Value) -> &str {
    session["execution"]["exit"]["reason"]
        .as_str()
        .unwrap_or("")
}

fn notes_of(session: &Value) -> Vec<String> {
    session["notes"]
        .as_array()
        .map(|notes| {
            notes
                .iter()
                .filter_map(|note| note.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn a_session_whose_run_the_service_stopped_starts_again_when_the_service_starts() {
    let sandbox = Sandbox::new();
    declare(&sandbox, "fake", json!({}));
    let _service = start_service(&sandbox, &[]);
    add_workspace(&sandbox);
    let before = start_idle(&sandbox, "fake");
    let id = id_of(&before);
    assert!(before["agent_ref"].is_string(), "{before}");
    stop_service(&sandbox);

    let _service = start_service(&sandbox, &[]);
    let resumed = eventually("the session to start again", || {
        let shown = status(&sandbox, &id);
        (shown["execution"]["state"] == "live" && shown["terminal_id"] != before["terminal_id"])
            .then_some(shown)
    });
    assert_eq!(resumed["id"], before["id"], "the same session");
    assert_eq!(resumed["agent_ref"], before["agent_ref"], "the same ref");
    assert_eq!(resumed["permission_mode"], before["permission_mode"]);
    assert!(notes_of(&resumed).contains(&NOTE.to_owned()), "{resumed}");

    let text = stdout_text(&sandbox.run("default", &["agent", "status", &id]).success());
    assert!(text.contains(&format!("note: {NOTE}")), "{text}");
    sandbox.json_ok("default", &["agent", "stop", &id, "--force"]);
}

#[test]
fn a_session_the_user_stopped_or_that_exited_on_its_own_is_not_started_again() {
    let sandbox = Sandbox::new();
    declare(&sandbox, "fake", json!({}));
    // Its own program prints its version and exits, so its run ends by itself.
    declare(&sandbox, "quick", json!({ "args": ["--version"] }));
    let _service = start_service(&sandbox, &[]);
    add_workspace(&sandbox);

    let user_stopped = start_idle(&sandbox, "fake");
    let user_stopped_id = id_of(&user_stopped);
    sandbox.json_ok("default", &["agent", "stop", &user_stopped_id, "--force"]);
    let user_stopped = eventually("the stopped run to exit", || {
        let shown = status(&sandbox, &user_stopped_id);
        (shown["execution"]["state"] == "exited").then_some(shown)
    });
    assert_eq!(exit_reason(&user_stopped), "killed", "{user_stopped}");

    let quick = sandbox.json_ok(
        "default",
        &["agent", "start", "quick", "--workspace", "main"],
    );
    let quick_id = id_of(&quick);
    let quick = eventually("the run to exit on its own", || {
        let shown = status(&sandbox, &quick_id);
        (shown["execution"]["state"] == "exited").then_some(shown)
    });
    assert_eq!(exit_reason(&quick), "exited", "{quick}");

    // The control is live when the service stops, so it is the one the next start resumes.
    let control = start_idle(&sandbox, "fake");
    let control_id = id_of(&control);
    stop_service(&sandbox);
    let _service = start_service(&sandbox, &[]);
    eventually("the control session to start again", || {
        let shown = status(&sandbox, &control_id);
        (shown["execution"]["state"] == "live" && shown["terminal_id"] != control["terminal_id"])
            .then_some(())
    });

    // The control was judged in the same start as these two, so their runs are still the ones they ended with.
    for (before, id) in [(&user_stopped, &user_stopped_id), (&quick, &quick_id)] {
        let shown = status(&sandbox, id);
        assert_eq!(shown["execution"], before["execution"], "{shown}");
        assert_eq!(shown["terminal_id"], before["terminal_id"], "{shown}");
    }
    sandbox.json_ok("default", &["agent", "stop", &control_id, "--force"]);
}

#[test]
fn a_resume_that_fails_is_not_tried_again_at_the_next_start() {
    let sandbox = Sandbox::new();
    declare(&sandbox, "fake", json!({}));
    let _service = start_service(&sandbox, &[]);
    add_workspace(&sandbox);
    let first = start_idle(&sandbox, "fake");
    let id = id_of(&first);
    stop_service(&sandbox);

    // The vendor CLI finds no conversation for the ref, so the resumed run exits at once with an error.
    let _service = start_service(&sandbox, &[("FAKE_AGENT_RESUME_MISSING", "1")]);
    let failed = eventually("the failed resume to exit", || {
        let shown = status(&sandbox, &id);
        (shown["execution"]["state"] == "exited" && shown["terminal_id"] != first["terminal_id"])
            .then_some(shown)
    });
    assert_eq!(exit_reason(&failed), "exited", "{failed}");
    assert_eq!(failed["execution"]["exit"]["code"], 1, "{failed}");

    // A control that the next start does resume shows that it judged this session too, and it was left alone.
    let control = start_idle(&sandbox, "fake");
    let control_id = id_of(&control);
    stop_service(&sandbox);
    let _service = start_service(&sandbox, &[]);
    eventually("the control session to start again", || {
        let shown = status(&sandbox, &control_id);
        (shown["execution"]["state"] == "live" && shown["terminal_id"] != control["terminal_id"])
            .then_some(())
    });
    let shown = status(&sandbox, &id);
    assert_eq!(shown["execution"], failed["execution"], "{shown}");
    assert_eq!(shown["terminal_id"], failed["terminal_id"], "{shown}");
    sandbox.json_ok("default", &["agent", "stop", &control_id, "--force"]);
}

#[test]
fn a_session_without_an_agent_ref_stays_exited_with_the_plain_reason() {
    let sandbox = Sandbox::new();
    declare(&sandbox, "fake", json!({}));
    // A resume form with no session ref: nothing ever records the ref the resume names.
    declare(&sandbox, "noref", json!({ "session_ref": null }));
    let _service = start_service(&sandbox, &[]);
    add_workspace(&sandbox);
    let plain = start_idle(&sandbox, "noref");
    let plain_id = id_of(&plain);
    assert!(plain["agent_ref"].is_null(), "{plain}");

    let control = start_idle(&sandbox, "fake");
    let control_id = id_of(&control);
    stop_service(&sandbox);
    let _service = start_service(&sandbox, &[]);
    eventually("the control session to start again", || {
        let shown = status(&sandbox, &control_id);
        (shown["execution"]["state"] == "live" && shown["terminal_id"] != control["terminal_id"])
            .then_some(())
    });

    let shown = status(&sandbox, &plain_id);
    assert_eq!(shown["execution"]["state"], "exited", "{shown}");
    assert_eq!(exit_reason(&shown), "service_stopped", "{shown}");
    assert_eq!(
        shown["resume"],
        json!({ "available": false, "code": "agent.resume_unavailable", "reason": NO_REF }),
        "{shown}"
    );
    assert!(!notes_of(&shown).contains(&NOTE.to_owned()), "{shown}");
    sandbox.json_ok("default", &["agent", "stop", &control_id, "--force"]);
}

fn free_port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .expect("bind a free port")
        .local_addr()
        .expect("the local address")
        .port()
}

fn start_listening_service(
    sandbox: &Sandbox,
    profile: &str,
    listen: &str,
    env: &[(&str, &str)],
) -> ChildGuard {
    sandbox.track(profile);
    let mut command = massorca_in(sandbox.home());
    command
        .args(["--profile", profile, "service", "run", "--listen", listen])
        .env("MASSORCA_TERMINAL_HOST", "embedded")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (name, value) in env {
        command.env(name, value);
    }
    let guard = ChildGuard::new(command.spawn().expect("the service starts"));
    eventually("the server listener", || {
        let outcome = sandbox.run(profile, &with_json(&["--no-autostart", "server", "status"]));
        outcome
            .get_output()
            .status
            .success()
            .then(|| single_document(&outcome))
            .filter(|doc| doc["result"]["network"]["listeners"][0]["state"] == "listening")
            .map(|_| ())
    });
    guard
}

fn prepare_project_with_secret(sandbox: &Sandbox, profile: &str) {
    let notes = sandbox.home().join("notes");
    fs::create_dir_all(&notes).unwrap();
    let added = sandbox.json_ok(profile, &["project", "add", path_text(&notes), "--folder"]);
    sandbox.json_ok(profile, &["workspace", "create", "notes", "main"]);
    let scope = format!("project:{}", added["id"].as_str().expect("a project id"));
    sandbox
        .run_with_input(
            profile,
            &["secret", "set", &scope, "PROJECT_TOKEN"],
            b"placeholder-auto-resume-7b31\n",
        )
        .success();
}

fn start_session(
    sandbox: &Sandbox,
    profile: &str,
    prefix: &[&str],
    kind: &str,
    prompt: Option<&str>,
) -> Value {
    let mut args = prefix.to_vec();
    args.extend(["agent", "start", kind, "--workspace", "main", "--read-only"]);
    if let Some(text) = prompt {
        args.extend(["--prompt", text]);
    }
    sandbox.json_ok(profile, &args)
}

fn assert_probe(
    sandbox: &Sandbox,
    profile: &str,
    prefix: &[&str],
    session: &Value,
    expected: &str,
) {
    let terminal = session["terminal_id"].as_str().unwrap();
    let needle = format!("fake-agent: env PROJECT_TOKEN {expected}");
    eventually(&needle, || {
        let mut args = prefix.to_vec();
        args.extend(["terminal", "screen", terminal]);
        let screen = sandbox.json_ok(profile, &args);
        screen["lines"]
            .as_array()
            .is_some_and(|lines| {
                lines
                    .iter()
                    .any(|line| line.as_str().map(str::trim) == Some(needle.as_str()))
            })
            .then_some(())
    });
}

fn wait_resumed(sandbox: &Sandbox, profile: &str, prefix: &[&str], old: &Value) -> Value {
    let id = id_of(old);
    let old_term = old["terminal_id"].as_str();
    eventually("session auto-resumes", || {
        let mut args = prefix.to_vec();
        args.extend(["agent", "status", &id]);
        let shown = sandbox.json_ok(profile, &args);
        let new_term = old_term.is_none_or(|t| shown["terminal_id"].as_str() != Some(t));
        (shown["execution"]["state"] == "live"
            && new_term
            && notes_of(&shown).contains(&NOTE.to_owned()))
        .then_some(shown)
    })
}

fn write_chat_probe_wrapper(dir: &Path, log_path: &Path) -> PathBuf {
    let fake_bin = env!("CARGO_BIN_EXE_massorca-fake-agent");
    let log = log_path.to_string_lossy();
    #[cfg(windows)]
    {
        let script = dir.join("wrap-chat-probe.cmd");
        let body = format!(
            "@echo off\r\nif defined PROJECT_TOKEN (\r\n  echo %* PROJECT_TOKEN=set>> \"{log}\"\r\n) else (\r\n  echo %* PROJECT_TOKEN=unset>> \"{log}\"\r\n)\r\n\"{fake_bin}\" %*\r\n"
        );
        fs::write(&script, body).expect("write wrapper");
        script
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("wrap-chat-probe.sh");
        let body = format!(
            "#!/bin/sh\nif [ -n \"${{PROJECT_TOKEN:-}}\" ]; then\n  echo \"$* PROJECT_TOKEN=set\" >> \"{log}\"\nelse\n  echo \"$* PROJECT_TOKEN=unset\" >> \"{log}\"\nfi\nexec \"{fake_bin}\" \"$@\"\n"
        );
        fs::write(&script, body).expect("write wrapper");
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();
        script
    }
}

#[test]
fn host_admin_non_admin_and_chat_auto_resume_respect_creator_vault_grant() {
    let server = Sandbox::new();
    let client = Sandbox::new();
    let dir_tmp = tempfile::tempdir().unwrap();
    let log_path = dir_tmp.path().join("chat-probe.log");
    let wrapper = write_chat_probe_wrapper(dir_tmp.path(), &log_path);
    declare_in(&server, "server", "fake", json!({}));
    declare_in(
        &server,
        "server",
        "fakechat",
        json!({ "program": [wrapper.to_string_lossy()], "prompt": { "mode": "none" }, "status": null }),
    );

    let listen = format!("localhost:{}", free_port());
    let env = [
        ("FAKE_AGENT_PROBE_ENV", "PROJECT_TOKEN"),
        ("MASSORCA_TEST_CHAT_KINDS", "fakechat"),
    ];
    let _guard = start_listening_service(&server, "server", &listen, &env);
    prepare_project_with_secret(&server, "server");
    let offer = server.json_ok("server", &["--no-autostart", "pair", "offer", "--standard"]);
    let mut pair_cmd = client.command("client");
    pair_cmd.args([
        "--json",
        "pair",
        "accept",
        "-",
        "--name",
        "srv",
        "--device-name",
        "laptop",
    ]);
    execute_with_stdin(&mut pair_cmd, offer["offer"].as_str().expect("an offer")).success();

    let srv = &["--host", "srv"];
    let mine = start_session(&client, "client", srv, "fake", None);
    let owned = start_session(&server, "server", &[], "fake", None);
    let admin_chat = start_session(&server, "server", &[], "fakechat", Some("hello"));
    let device_chat = start_session(&client, "client", srv, "fakechat", Some("hi"));

    assert!(
        mine["holds_secrets"].is_null() && mine["secrets_withheld"].is_string(),
        "{mine}"
    );
    assert_eq!(
        (&owned["holds_secrets"], &owned["secrets_withheld"]),
        (&json!(true), &Value::Null)
    );
    assert_eq!(
        (
            &admin_chat["run"],
            &admin_chat["holds_secrets"],
            &admin_chat["secrets_withheld"]
        ),
        (&json!("chat"), &json!(true), &Value::Null)
    );
    assert!(
        device_chat["holds_secrets"].is_null() && device_chat["secrets_withheld"].is_string(),
        "{device_chat}"
    );

    assert_probe(&client, "client", srv, &mine, "unset");
    assert_probe(&server, "server", &[], &owned, "set");
    let admin_chat_ref = admin_chat["agent_ref"].as_str().unwrap();
    let device_chat_ref = device_chat["agent_ref"].as_str().unwrap();
    eventually("initial chat runs logged", || {
        let log = fs::read_to_string(&log_path).unwrap_or_default();
        (log.contains(&format!("--session-id {admin_chat_ref} PROJECT_TOKEN=set"))
            && log.contains(&format!(
                "--session-id {device_chat_ref} PROJECT_TOKEN=unset"
            )))
        .then_some(())
    });

    server.run("server", &["service", "stop"]).success();
    server.wait_for_running("server", false);
    let _guard = start_listening_service(&server, "server", &listen, &env);

    let resumed_owned = wait_resumed(&server, "server", &[], &owned);
    assert_eq!(resumed_owned["holds_secrets"], true, "{resumed_owned}");
    assert_probe(&server, "server", &[], &resumed_owned, "set");

    let resumed_mine = wait_resumed(&client, "client", srv, &mine);
    assert!(resumed_mine["holds_secrets"].is_null(), "{resumed_mine}");
    assert_probe(&client, "client", srv, &resumed_mine, "unset");

    let resumed_admin_chat = wait_resumed(&server, "server", &[], &admin_chat);
    assert_eq!(
        (
            &resumed_admin_chat["run"],
            &resumed_admin_chat["holds_secrets"]
        ),
        (&json!("chat"), &json!(true))
    );
    let resumed_device_chat = wait_resumed(&client, "client", srv, &device_chat);
    assert_eq!(
        (
            &resumed_device_chat["run"],
            &resumed_device_chat["holds_secrets"]
        ),
        (&json!("chat"), &Value::Null)
    );

    eventually("resumed chat runs logged with creator vault grant", || {
        let log = fs::read_to_string(&log_path).unwrap_or_default();
        (log.contains(&format!("--resume {admin_chat_ref} PROJECT_TOKEN=set"))
            && log.contains(&format!("--resume {device_chat_ref} PROJECT_TOKEN=unset")))
        .then_some(())
    });

    for s in [&owned, &mine, &admin_chat, &device_chat] {
        server.json_ok("server", &["agent", "stop", &id_of(s), "--force"]);
    }
}

#[test]
fn delegated_session_started_by_agent_run_gets_no_vault_env_on_auto_resume() {
    let sandbox = Sandbox::new();
    declare(&sandbox, "fake", json!({}));
    let env = [
        ("FAKE_AGENT_PROBE_ENV", "PROJECT_TOKEN"),
        (
            "FAKE_AGENT_SHOW_ENV",
            "MASSORCA_AGENT_SESSION,MASSORCA_AGENT_TOKEN",
        ),
    ];
    let _service = start_service(&sandbox, &env);
    prepare_project_with_secret(&sandbox, "default");

    let parent = start_idle(&sandbox, "fake");
    let (parent_id, parent_term) = (id_of(&parent), parent["terminal_id"].as_str().unwrap());
    assert_probe(&sandbox, "default", &[], &parent, "set");
    let token = eventually("parent token on screen", || {
        let screen = sandbox.json_ok("default", &["terminal", "screen", parent_term]);
        let text: String = screen["lines"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let start =
            text.find("value MASSORCA_AGENT_TOKEN [")? + "value MASSORCA_AGENT_TOKEN [".len();
        Some(text[start..start + text[start..].find(']')?].to_owned())
    });

    let mut cmd = sandbox.command("default");
    cmd.env("MASSORCA_PROFILE", "default")
        .env("MASSORCA_AGENT_SESSION", &parent_id)
        .env("MASSORCA_AGENT_TOKEN", &token)
        .args(with_json(&[
            "agent",
            "delegate",
            "--prompt",
            "child task",
            "--read-only",
        ]));
    let doc = single_document(&execute(&mut cmd));
    assert_eq!(doc["ok"], true, "{doc}");
    let delegated = doc["result"].clone();
    let child_id = id_of(&delegated);
    assert_eq!(delegated["holds_secrets"], true, "{delegated}");
    assert!(delegated["secrets_withheld"].is_string(), "{delegated}");
    assert_probe(&sandbox, "default", &[], &delegated, "unset");

    stop_service(&sandbox);
    let _service = start_service(&sandbox, &env);

    let resumed_parent = wait_resumed(&sandbox, "default", &[], &parent);
    assert_probe(&sandbox, "default", &[], &resumed_parent, "set");

    let resumed_child = wait_resumed(&sandbox, "default", &[], &delegated);
    assert_eq!(resumed_child["holds_secrets"], true, "{resumed_child}");
    assert_probe(&sandbox, "default", &[], &resumed_child, "unset");

    sandbox.json_ok("default", &["agent", "stop", &child_id, "--force"]);
    sandbox.json_ok("default", &["agent", "stop", &parent_id, "--force"]);
}
