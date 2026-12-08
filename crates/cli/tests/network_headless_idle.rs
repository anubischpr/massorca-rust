//! Proof that `massorca service run --listen` keeps its routine timer running while headless and idle
//! with zero connected clients (TERM-26).

mod harness;

use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{SystemTime, UNIX_EPOCH};

use harness::{ChildGuard, Sandbox, eventually, execute_with_stdin, single_document, with_json};
use massorca_core_store::Store;
use serde_json::{Value, json};

/// A local port that nothing listens on, found by binding port 0 and releasing it.
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("a free local port")
        .local_addr()
        .expect("the local address")
        .port()
}

/// Starts the `server` profile listening on loopback `127.0.0.1:<port>`, and returns once its listener is up.
/// The guard stops the service when the test ends, even on failure.
fn start_server(server: &Sandbox) -> ChildGuard {
    let listen = format!("127.0.0.1:{}", free_port());
    let guard = server.spawn_service_with(
        "server",
        &["--listen", listen.as_str()],
        Stdio::null(),
        Stdio::null(),
    );
    eventually("the server listener", || {
        let outcome = server.run(
            "server",
            &with_json(&["--no-autostart", "server", "status"]),
        );
        if !outcome.get_output().status.success() {
            return None;
        }
        let document = single_document(&outcome);
        (document["result"]["network"]["listeners"][0]["state"] == "listening").then_some(())
    });
    guard
}

/// Makes a pairing offer on the `server` profile, as its owner.
fn pair_offer(server: &Sandbox, extra: &[&str]) -> String {
    let mut args = vec!["--no-autostart", "pair", "offer"];
    args.extend_from_slice(extra);
    let result = server.json_ok("server", &args);
    result["offer"]
        .as_str()
        .expect("the offer is a string")
        .to_owned()
}

/// Pairs the `client` profile with the server of `offer`, storing it as host `name` for device `device`.
fn accept_ok(client: &Sandbox, offer: &str, name: &str, device: &str) -> Value {
    let mut command = client.command("client");
    command.args([
        "--json",
        "pair",
        "accept",
        "-",
        "--name",
        name,
        "--device-name",
        device,
    ]);
    let outcome = execute_with_stdin(&mut command, offer).success();
    single_document(&outcome)["result"].clone()
}

/// Writes a fast wrapper script that touches `marker` on disk and runs `massorca-fake-agent`,
/// so the test observes routine execution without polling the server over loopback while idle.
fn write_marker_wrapper(dir: &Path, marker: &Path) -> PathBuf {
    fs::create_dir_all(dir).expect("create wrapper directory");
    let fake_bin = env!("CARGO_BIN_EXE_massorca-fake-agent");
    let marker = marker.to_string_lossy();
    #[cfg(windows)]
    {
        let script = dir.join("fake-routine-agent.cmd");
        let body = format!(
            "@echo off\r\necho fired> \"{marker}\"\r\n\"{fake_bin}\" \"routine fired\"\r\n"
        );
        fs::write(&script, body).expect("write fake routine agent wrapper");
        script
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;

        let script = dir.join("fake-routine-agent.sh");
        let body = format!(
            "#!/bin/sh\necho fired > \"{marker}\"\nexec \"{fake_bin}\" \"routine fired\"\n"
        );
        fs::write(&script, body).expect("write fake routine agent wrapper");
        let mut perms = fs::metadata(&script)
            .expect("read wrapper metadata")
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).expect("make wrapper executable");
        script
    }
}

/// Declares kind `fake` in `profile`, backed by `wrapper` and reporting status via `env-command`.
fn declare_fake_with_marker(sandbox: &Sandbox, profile: &str, wrapper: &Path) {
    sandbox.prepare_profile(profile);
    let kind = json!({
        "id": "fake",
        "name": "Fake agent",
        "program": [wrapper.to_string_lossy()],
        "prompt": { "mode": "argv" },
        "status": {
            "mechanism": "env-command",
            "events": {
                "start": "idle", "prompt": "working", "ask": "waiting",
                "stop": "done", "fail": "done:failure"
            },
            "result_field": "result"
        }
    });
    let dir = sandbox.profile_dir(profile).join("agents").join("kinds");
    fs::create_dir_all(&dir).expect("create the kinds directory");
    fs::write(dir.join("fake.json"), kind.to_string()).expect("write a kind file");
}

fn now_ms() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("the clock is after the epoch")
            .as_millis(),
    )
    .expect("the time fits")
}

#[test]
fn headless_server_fires_due_routine_while_idle_with_no_clients() {
    let server = Sandbox::new();
    let client = Sandbox::new();
    let marker = server.home().join("routine-fired.marker");
    let wrapper = write_marker_wrapper(&server.home().join("bin"), &marker);
    declare_fake_with_marker(&server, "server", &wrapper);

    let _service = start_server(&server);
    accept_ok(&client, &pair_offer(&server, &[]), "srv", "laptop");

    let ws_root = server.home().join("ws");
    let ws_root_text = ws_root.to_string_lossy().into_owned();
    client.json_ok(
        "client",
        &[
            "--host",
            "srv",
            "config",
            "set",
            "workspaces.default_root",
            ws_root_text.as_str(),
        ],
    );
    client.json_ok(
        "client",
        &[
            "--host",
            "srv",
            "team",
            "create",
            "alpha",
            "--purpose",
            "Headless idle routine check",
        ],
    );
    client.json_ok(
        "client",
        &[
            "--host",
            "srv",
            "team",
            "bot",
            "add",
            "alpha",
            "mara",
            "--agent",
            "fake",
            "--job",
            "Runs scheduled checks",
        ],
    );
    let routine = client.json_ok(
        "client",
        &[
            "--host",
            "srv",
            "team",
            "routine",
            "add",
            "alpha",
            "morning",
            "--bot",
            "mara",
            "--prompt",
            "Check the build",
            "--time",
            "09:00",
            "--cadence",
            "daily",
            "--zone",
            "UTC",
        ],
    );
    let routine_id = routine["id"]
        .as_str()
        .expect("routine id is a string")
        .to_owned();

    assert!(!marker.exists(), "routine has not fired yet");
    let initial_runs = client.json_ok(
        "client",
        &[
            "--host", "srv", "team", "routine", "runs", "alpha", "morning",
        ],
    );
    assert_eq!(initial_runs["runs"], json!([]), "{initial_runs}");

    // All CLI clients have exited (0 connected clients). Make the routine due in the server's
    // WAL store so the next 30s routine-timer tick fires while the server is completely idle.
    let store =
        Store::open(server.profile_dir("server").join("store.sqlite3")).expect("open server store");
    let current = store
        .get_routine(&routine_id)
        .expect("read routine")
        .expect("routine exists");
    let mut due = current.clone();
    due.next_run_at = Some(now_ms() - 1_000);
    assert!(
        store
            .update_routine_if(&current, &due)
            .expect("update routine next_run_at"),
        "routine next_run_at updated"
    );
    drop(store);

    // Wait strictly on the local marker file so zero client requests touch the server while idle.
    eventually(
        "the routine timer to fire while the headless server is idle",
        || marker.exists().then_some(()),
    );

    let remote_status = client.json_ok("client", &["--host", "srv", "server", "status"]);
    assert_eq!(
        remote_status["network"]["listeners"][0]["state"], "listening",
        "{remote_status}"
    );

    let run = eventually("the scheduled routine run to be recorded", || {
        let runs = client.json_ok(
            "client",
            &[
                "--host", "srv", "team", "routine", "runs", "alpha", "morning",
            ],
        );
        runs["runs"].get(0).cloned()
    });
    assert!(run["error_code"].is_null(), "unexpected error_code: {run}");
    assert!(run["error"].is_null(), "unexpected error: {run}");
    let task_id = run["task_id"]
        .as_str()
        .expect("routine run created a task")
        .to_owned();

    let (task, session_id) = eventually("the routine task to link its agent session", || {
        let task = client.json_ok("client", &["--host", "srv", "task", "show", &task_id]);
        let session_id = task["session_id"].as_str().map(str::to_owned)?;
        Some((task, session_id))
    });
    assert_eq!(task["title"], "morning", "{task}");

    let agent = client.json_ok(
        "client",
        &[
            "--host",
            "srv",
            "agent",
            "status",
            &session_id,
            "--until",
            "done",
            "--timeout",
            "30",
        ],
    );
    assert_eq!(agent["kind"], "fake", "{agent}");

    client.json_ok(
        "client",
        &["--host", "srv", "agent", "stop", &session_id, "--force"],
    );
}
