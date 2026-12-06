//! Plain terminals survive `massorca service restart` via the standalone terminal host (decision 0240),
//! preserving state, screen contents, metadata, and `holds_secrets` gating, while idle hosts exit on `service stop`.

mod harness;

use std::time::Duration;

use harness::{Sandbox, eventually, stdout_text};
use massorca_core_terminal::host::{connect_authenticated, read_manifest};
use massorca_profile::Profile;
use serde_json::Value;

fn setup_workspace(sandbox: &Sandbox) -> String {
    let notes = sandbox.home().join("notes");
    std::fs::create_dir_all(&notes).expect("create workspace folder");
    let notes_text = notes.to_string_lossy().into_owned();
    sandbox.json_ok(
        "default",
        &["project", "add", notes_text.as_str(), "--folder"],
    );
    let created = sandbox.json_ok("default", &["workspace", "create", "notes", "main"]);
    created["id"].as_str().expect("workspace id").to_owned()
}

fn wait_for_screen(sandbox: &Sandbox, terminal_id: &str, marker: &str) -> String {
    eventually(&format!("marker {marker:?} on screen"), || {
        let text = stdout_text(
            &sandbox
                .run("default", &["terminal", "screen", terminal_id])
                .success(),
        );
        text.lines()
            .any(|line| line.trim() == marker)
            .then_some(text)
    })
}

fn kill_and_wait_exited(sandbox: &Sandbox, terminal_id: &str) {
    sandbox.json_ok("default", &["terminal", "kill", terminal_id, "--force"]);
    eventually("killed terminal to exit", || {
        let shown = sandbox.json_ok("default", &["terminal", "show", terminal_id]);
        (shown["state"] == "exited").then_some(shown)
    });
}

fn profile_for(sandbox: &Sandbox, name: &str) -> Profile {
    Profile::resolve_with(
        Some(sandbox.home().to_path_buf()),
        Some(name.to_owned()),
        |_| None,
    )
    .expect("profile resolves")
}

#[test]
fn plain_terminal_survives_service_restart_and_idle_host_exits_on_stop() {
    let sandbox = Sandbox::new();
    let workspace_id = setup_workspace(&sandbox);

    let created = sandbox.json_ok(
        "default",
        &[
            "terminal",
            "create",
            "main",
            "--title",
            "alive-shell",
            "--cols",
            "100",
            "--rows",
            "30",
        ],
    );
    let tid = created["id"].as_str().expect("terminal id").to_owned();
    assert_eq!(created["state"], "live");

    let service_before = sandbox.json_ok("default", &["service", "info"]);
    assert!(
        service_before["capabilities"]
            .as_array()
            .is_some_and(|caps| caps.iter().any(|c| c == "terminal-host/1")),
        "service advertises terminal-host/1: {service_before}"
    );

    let profile = profile_for(&sandbox, "default");
    let manifest_before = read_manifest(&profile).expect("terminal-host manifest written");

    sandbox
        .run("default", &["terminal", "send", &tid, "echo", "ALIVE_5"])
        .success();
    let screen_before = wait_for_screen(&sandbox, &tid, "ALIVE_5");
    assert!(screen_before.contains("ALIVE_5"));

    let service_after = sandbox.json_ok("default", &["service", "restart"]);
    assert_ne!(
        service_after["pid"], service_before["pid"],
        "service process must be replaced by restart"
    );

    let manifest_after = read_manifest(&profile).expect("terminal-host manifest still present");
    assert_eq!(manifest_after.pid, manifest_before.pid);
    assert_eq!(manifest_after.instance_id, manifest_before.instance_id);

    let listed = sandbox.json_ok(
        "default",
        &["terminal", "list", "--workspace", &workspace_id],
    );
    let items = listed["terminals"].as_array().expect("terminals array");
    let item = items
        .iter()
        .find(|entry| entry["id"] == tid)
        .unwrap_or_else(|| panic!("missing {tid} after restart: {listed}"));
    assert_eq!(item["state"], "live");
    assert_eq!(item["workspace_id"], workspace_id);
    assert_eq!(item["title"], "alive-shell");
    assert_eq!(item["cols"], 100);
    assert_eq!(item["rows"], 30);

    let screen_after = wait_for_screen(&sandbox, &tid, "ALIVE_5");
    assert!(screen_after.contains("ALIVE_5"));

    sandbox
        .run("default", &["terminal", "send", &tid, "echo", "AFTER_5"])
        .success();
    let screen_typed = wait_for_screen(&sandbox, &tid, "AFTER_5");
    assert!(screen_typed.contains("AFTER_5"));

    kill_and_wait_exited(&sandbox, &tid);
    let stopped = sandbox.json_ok("default", &["service", "stop"]);
    assert_eq!(stopped["stopped"], true);

    // Idle terminal-host with 0 live terminals exits cleanly on service stop.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    eventually("idle terminal-host to exit after service stop", || {
        let disconnected = rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(2), connect_authenticated(&profile))
                .await
                .is_ok_and(|res| res.is_err())
        });
        disconnected.then_some(())
    });
}

#[test]
fn secret_terminal_preserves_holds_secrets_across_service_restart() {
    let sandbox = Sandbox::new();
    let _workspace_id = setup_workspace(&sandbox);

    sandbox
        .run_with_input(
            "default",
            &["secret", "set", "global", "ALIVE_SECRET"],
            b"placeholder-secret-value\n",
        )
        .success();

    let created = sandbox.json_ok("default", &["terminal", "create", "main", "--with-secrets"]);
    let tid = created["id"].as_str().expect("terminal id").to_owned();
    assert_eq!(created["holds_secrets"], true, "{created}");

    sandbox.json_ok("default", &["service", "restart"]);

    let shown: Value = sandbox.json_ok("default", &["terminal", "show", &tid]);
    assert_eq!(shown["state"], "live", "{shown}");
    assert_eq!(shown["holds_secrets"], true, "{shown}");

    let listed = sandbox.json_ok("default", &["terminal", "list", "--workspace", "main"]);
    let item = listed["terminals"]
        .as_array()
        .expect("terminals")
        .iter()
        .find(|entry| entry["id"] == tid)
        .unwrap_or_else(|| panic!("missing {tid} after restart: {listed}"));
    assert_eq!(item["holds_secrets"], true, "{item}");

    kill_and_wait_exited(&sandbox, &tid);
    sandbox.json_ok("default", &["service", "stop"]);
}
