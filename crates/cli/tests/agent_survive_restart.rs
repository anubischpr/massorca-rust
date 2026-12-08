//! Agent sessions survive `massorca service restart` via the standalone terminal host
//! (decisions 0240, 0242), preserving `holds_secrets`, hook authentication, prompt delivery, and
//! exit watchers, while falling back cleanly to `host_lost` + `resume_after_restart` (preserving
//! `starts_as_admin` vault grants) if `terminal-host` dies while the service is down.

mod harness;

use std::fs;
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use harness::{
    ChildGuard, Sandbox, eventually, execute_with_stdin, kill, massorca_in, single_document,
    stdout_text, with_json,
};
use massorca_core_terminal::host::{connect_authenticated, read_manifest};
use massorca_profile::Profile;
use serde_json::{Value, json};

const AUTO_RESUME_NOTE: &str = "Resumed automatically after the service restarted.";

fn declare_in(sandbox: &Sandbox, profile: &str, kind: &str, extra: Value) {
    let dir = sandbox.profile_dir(profile).join("agents").join("kinds");
    sandbox.prepare_profile(profile);
    fs::create_dir_all(&dir).expect("create kinds directory");
    let mut declared = json!({
        "id": kind,
        "name": "Fake agent",
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
        "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
        "resume": ["--resume", "{ref}"],
        "status": {
            "mechanism": "env-command",
            "events": { "start": "idle", "prompt": "working", "stop": "done" },
            "result_field": "result"
        }
    });
    for (key, value) in extra.as_object().expect("an object") {
        if value.is_null() {
            declared.as_object_mut().expect("an object").remove(key);
        } else {
            declared[key] = value.clone();
        }
    }
    fs::write(dir.join(format!("{kind}.json")), declared.to_string()).expect("write kind");
}

fn path_text(path: &Path) -> &str {
    path.to_str().expect("UTF-8 path")
}

fn prepare_project_with_secret(sandbox: &Sandbox, profile: &str) {
    let notes = sandbox.home().join("notes");
    fs::create_dir_all(&notes).expect("create workspace folder");
    let added = sandbox.json_ok(profile, &["project", "add", path_text(&notes), "--folder"]);
    sandbox.json_ok(profile, &["workspace", "create", "notes", "main"]);
    let scope = format!("project:{}", added["id"].as_str().expect("project id"));
    sandbox
        .run_with_input(
            profile,
            &["secret", "set", &scope, "PROJECT_TOKEN"],
            b"placeholder-agent-survive-9f42\n",
        )
        .success();
}

fn start_service(
    sandbox: &Sandbox,
    profile: &str,
    extra_args: &[&str],
    env: &[(&str, &str)],
) -> ChildGuard {
    sandbox.track(profile);
    let mut command = massorca_in(sandbox.home());
    command
        .args(["--profile", profile, "service", "run"])
        .args(extra_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (name, value) in env {
        command.env(name, value);
    }
    let guard = ChildGuard::new(command.spawn().expect("service starts"));
    sandbox.wait_for_running(profile, true);
    guard
}

fn free_port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .expect("bind free port")
        .local_addr()
        .expect("local addr")
        .port()
}

fn start_listening_service(
    sandbox: &Sandbox,
    profile: &str,
    listen: &str,
    env: &[(&str, &str)],
) -> ChildGuard {
    let guard = start_service(sandbox, profile, &["--listen", listen], env);
    eventually("server listener", || {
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

fn profile_for(sandbox: &Sandbox, name: &str) -> Profile {
    Profile::resolve_with(
        Some(sandbox.home().to_path_buf()),
        Some(name.to_owned()),
        |_| None,
    )
    .expect("profile resolves")
}

fn wait_screen_line(
    sandbox: &Sandbox,
    profile: &str,
    prefix: &[&str],
    terminal: &str,
    needle: &str,
) {
    eventually(&format!("screen line {needle:?}"), || {
        let mut args = prefix.to_vec();
        args.extend(["terminal", "screen", terminal]);
        let screen = sandbox.json_ok(profile, &args);
        screen["lines"]
            .as_array()
            .is_some_and(|lines| {
                lines
                    .iter()
                    .any(|line| line.as_str().map(str::trim) == Some(needle))
            })
            .then_some(())
    });
}

fn wait_idle(sandbox: &Sandbox, profile: &str, prefix: &[&str], id: &str) -> Value {
    eventually("agent idle", || {
        let mut args = prefix.to_vec();
        args.extend(["agent", "status", id]);
        let shown = sandbox.json_ok(profile, &args);
        (shown["activity"]["state"] == "idle").then_some(shown)
    })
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
fn agent_session_survives_service_restart_with_same_terminal_hooks_and_secrets() {
    let sandbox = Sandbox::new();
    sandbox.set_env("FAKE_AGENT_PROBE_ENV", "PROJECT_TOKEN");
    declare_in(&sandbox, "default", "fake", json!({}));
    prepare_project_with_secret(&sandbox, "default");

    let service_before = sandbox.json_ok("default", &["service", "info"]);
    let started = sandbox.json_ok(
        "default",
        &["agent", "start", "fake", "--workspace", "main"],
    );
    let session_id = started["id"].as_str().expect("session id").to_owned();
    let tid = started["terminal_id"]
        .as_str()
        .expect("terminal id")
        .to_owned();
    assert_eq!(started["holds_secrets"], true, "{started}");

    let before = wait_idle(&sandbox, "default", &[], &session_id);
    assert_eq!(before["execution"]["state"], "live", "{before}");
    wait_screen_line(
        &sandbox,
        "default",
        &[],
        &tid,
        "fake-agent: env PROJECT_TOKEN set",
    );

    let profile = profile_for(&sandbox, "default");
    let manifest_before = read_manifest(&profile).expect("terminal-host manifest written");

    let service_after = sandbox.json_ok("default", &["service", "restart"]);
    assert_ne!(
        service_after["pid"], service_before["pid"],
        "service process must be replaced by restart"
    );

    let manifest_after = read_manifest(&profile).expect("terminal-host manifest still present");
    assert_eq!(manifest_after.pid, manifest_before.pid);
    assert_eq!(manifest_after.instance_id, manifest_before.instance_id);

    let reattached = sandbox.json_ok("default", &["agent", "status", &session_id]);
    assert_eq!(reattached["execution"]["state"], "live", "{reattached}");
    assert_eq!(reattached["terminal_id"], tid, "{reattached}");
    assert_eq!(reattached["holds_secrets"], true, "{reattached}");
    assert!(
        !notes_of(&reattached).contains(&AUTO_RESUME_NOTE.to_owned()),
        "reattached session must not be auto-resumed: {reattached}"
    );

    // Original screen output is preserved in the host.
    wait_screen_line(
        &sandbox,
        "default",
        &[],
        &tid,
        "fake-agent: env PROJECT_TOKEN set",
    );

    // Hook token and LiveRun survived restart: sending a prompt updates activity/result via agent hook.
    sandbox.json_ok(
        "default",
        &["agent", "prompt", &session_id, "after-restart"],
    );
    let done = eventually("hook done after restart", || {
        let shown = sandbox.json_ok("default", &["agent", "status", &session_id]);
        (shown["activity"]["state"] == "done" && shown["result"] == "done: after-restart")
            .then_some(shown)
    });
    assert_eq!(done["terminal_id"], tid, "{done}");
    wait_screen_line(
        &sandbox,
        "default",
        &[],
        &tid,
        "fake-agent: done after-restart",
    );

    // Exit watcher survived restart: letting the agent exit updates the session cleanly.
    sandbox.json_ok("default", &["agent", "prompt", &session_id, "exit"]);
    let exited = eventually("reattached agent exits cleanly", || {
        let shown = sandbox.json_ok("default", &["agent", "status", &session_id]);
        (shown["execution"]["state"] == "exited").then_some(shown)
    });
    assert_eq!(exited["execution"]["exit"]["reason"], "exited", "{exited}");
    assert_eq!(exited["execution"]["exit"]["code"], 0, "{exited}");

    // Idle terminal-host exits cleanly when the service stops.
    sandbox.json_ok("default", &["service", "stop"]);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    eventually("idle terminal-host exits after service stop", || {
        let disconnected = rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(2), connect_authenticated(&profile))
                .await
                .is_ok_and(|res| res.is_err())
        });
        disconnected.then_some(())
    });
}

#[test]
fn host_loss_while_service_is_down_records_host_lost_and_auto_resumes_preserving_vault_grants() {
    let server = Sandbox::new();
    let client = Sandbox::new();
    declare_in(&server, "server", "fake", json!({}));
    declare_in(
        &server,
        "server",
        "noref",
        json!({ "session_ref": null, "resume": null }),
    );

    let listen = format!("localhost:{}", free_port());
    let env = [("FAKE_AGENT_PROBE_ENV", "PROJECT_TOKEN")];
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
    execute_with_stdin(&mut pair_cmd, offer["offer"].as_str().expect("offer")).success();

    let srv = &["--host", "srv"];
    let admin = server.json_ok(
        "server",
        &[
            "agent",
            "start",
            "fake",
            "--workspace",
            "main",
            "--read-only",
        ],
    );
    let non_admin = client.json_ok(
        "client",
        &[
            "--host",
            "srv",
            "agent",
            "start",
            "fake",
            "--workspace",
            "main",
            "--read-only",
        ],
    );
    let noref = server.json_ok(
        "server",
        &[
            "agent",
            "start",
            "noref",
            "--workspace",
            "main",
            "--read-only",
        ],
    );

    let admin_id = admin["id"].as_str().expect("admin id").to_owned();
    let non_admin_id = non_admin["id"].as_str().expect("non-admin id").to_owned();
    let noref_id = noref["id"].as_str().expect("noref id").to_owned();

    wait_idle(&server, "server", &[], &admin_id);
    wait_idle(&client, "client", srv, &non_admin_id);
    wait_idle(&server, "server", &[], &noref_id);
    wait_screen_line(
        &server,
        "server",
        &[],
        admin["terminal_id"].as_str().unwrap(),
        "fake-agent: env PROJECT_TOKEN set",
    );
    wait_screen_line(
        &client,
        "client",
        srv,
        non_admin["terminal_id"].as_str().unwrap(),
        "fake-agent: env PROJECT_TOKEN unset",
    );

    let profile = profile_for(&server, "server");
    let host_manifest = read_manifest(&profile).expect("terminal-host manifest");

    // Stop the service, then kill only this sandbox's terminal-host PID while the service is down.
    server.run("server", &["service", "stop"]).success();
    server.wait_for_running("server", false);
    drop(_guard);
    kill(host_manifest.pid);

    // Restart the service: it detects host loss, marks non-resumable as `host_lost`, and
    // auto-resumes resumable sessions preserving I6-1's `starts_as_admin` vault grant rule.
    let _guard = start_listening_service(&server, "server", &listen, &env);

    let resumed_admin = eventually("admin session auto-resumes after host loss", || {
        let shown = server.json_ok("server", &["agent", "status", &admin_id]);
        (shown["execution"]["state"] == "live"
            && shown["terminal_id"] != admin["terminal_id"]
            && notes_of(&shown).contains(&AUTO_RESUME_NOTE.to_owned()))
        .then_some(shown)
    });
    assert_eq!(resumed_admin["holds_secrets"], true, "{resumed_admin}");
    wait_screen_line(
        &server,
        "server",
        &[],
        resumed_admin["terminal_id"].as_str().unwrap(),
        "fake-agent: env PROJECT_TOKEN set",
    );

    let resumed_non_admin = eventually("non-admin session auto-resumes after host loss", || {
        let shown = client.json_ok(
            "client",
            &["--host", "srv", "agent", "status", &non_admin_id],
        );
        (shown["execution"]["state"] == "live"
            && shown["terminal_id"] != non_admin["terminal_id"]
            && notes_of(&shown).contains(&AUTO_RESUME_NOTE.to_owned()))
        .then_some(shown)
    });
    assert!(
        resumed_non_admin["holds_secrets"].is_null(),
        "non-admin must not receive secrets after host_lost auto-resume: {resumed_non_admin}"
    );
    wait_screen_line(
        &client,
        "client",
        srv,
        resumed_non_admin["terminal_id"].as_str().unwrap(),
        "fake-agent: env PROJECT_TOKEN unset",
    );

    let noref_after = server.json_ok("server", &["agent", "status", &noref_id]);
    assert_eq!(noref_after["execution"]["state"], "exited", "{noref_after}");
    assert_eq!(
        noref_after["execution"]["exit"]["reason"], "host_lost",
        "{noref_after}"
    );
    let listed_text = stdout_text(&server.run("server", &["agent", "list"]).success());
    assert!(
        listed_text.contains("host lost"),
        "CLI listing should show host lost reason: {listed_text}"
    );

    server.json_ok("server", &["agent", "stop", &admin_id, "--force"]);
    server.json_ok("server", &["agent", "stop", &non_admin_id, "--force"]);
}
