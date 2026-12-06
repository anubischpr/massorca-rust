//! Normal terminal lifecycle over the loopback `--listen` transport from a paired client.
//!
//! Each `massorca --host srv` invocation is a separate process and connection, so the steps below
//! also verify that the terminal survives across client disconnects and reconnects.

mod harness;

use std::net::TcpListener;
use std::process::Stdio;

use harness::{
    ChildGuard, Sandbox, eventually, execute_with_stdin, single_document, stdout_text, with_json,
};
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
/// The guard kills the service when the test ends, even when it fails.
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

/// Makes a pairing offer on the `server` profile, as its owner, with the extra options given.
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

/// Creates `<home>/notes`, registers it as a folder project over `--host <host>`, and creates workspace `main`.
/// Returns `(workspace_id, workspace_path)`.
fn create_remote_folder_workspace(
    server: &Sandbox,
    client: &Sandbox,
    host: &str,
) -> (String, String) {
    let notes = server.home().join("notes");
    std::fs::create_dir_all(&notes).expect("create project folder");
    let notes_text = notes.to_string_lossy().into_owned();
    client.json_ok(
        "client",
        &[
            "--host",
            host,
            "project",
            "add",
            notes_text.as_str(),
            "--folder",
        ],
    );
    let workspace = client.json_ok(
        "client",
        &["--host", host, "workspace", "create", "notes", "main"],
    );
    let id = workspace["id"].as_str().expect("workspace id").to_owned();
    let path = workspace["path"]
        .as_str()
        .expect("workspace path")
        .to_owned();
    (id, path)
}

/// Waits until `terminal screen` on `--host <host>` displays a line whose trimmed text equals `marker`.
fn wait_for_screen_marker(client: &Sandbox, host: &str, id: &str, marker: &str) -> String {
    eventually("the marker on the remote terminal screen", || {
        let text = stdout_text(
            &client
                .run("client", &["--host", host, "terminal", "screen", id])
                .success(),
        );
        text.lines()
            .any(|line| line.trim() == marker)
            .then_some(text)
    })
}

#[test]
fn paired_standard_client_drives_full_normal_terminal_lifecycle_over_loopback() {
    let server = Sandbox::new();
    let client = Sandbox::new();
    let _service = start_server(&server);
    accept_ok(
        &client,
        &pair_offer(&server, &["--standard"]),
        "srv",
        "laptop",
    );

    let (workspace_id, workspace_path) = create_remote_folder_workspace(&server, &client, "srv");

    let created = client.json_ok("client", &["--host", "srv", "terminal", "create", "main"]);
    let id = created["id"].as_str().expect("terminal id").to_owned();
    assert_eq!(created["state"], "live");
    assert_eq!(created["workspace_id"], workspace_id);
    assert_eq!(created["cwd"], workspace_path);
    assert!(
        created.get("holds_secrets").is_none(),
        "normal terminal omits holds_secrets: {created}"
    );
    assert!(
        created["shell"]
            .as_str()
            .is_some_and(|shell| !shell.is_empty()),
        "the default shell is named: {created}"
    );

    client
        .run(
            "client",
            &[
                "--host",
                "srv",
                "terminal",
                "send",
                &id,
                "echo",
                "network-terminal-marker",
            ],
        )
        .success();
    let screen = wait_for_screen_marker(&client, "srv", &id, "network-terminal-marker");
    assert!(screen.contains("network-terminal-marker"));

    let screen_json = client.json_ok("client", &["--host", "srv", "terminal", "screen", &id]);
    assert_eq!(screen_json["terminal"]["id"], id);
    assert!(
        screen_json["lines"]
            .as_array()
            .is_some_and(|lines| lines.iter().any(|line| line == "network-terminal-marker")),
        "the JSON screen holds the marker line: {screen_json}"
    );

    let resized = client.json_ok(
        "client",
        &[
            "--host", "srv", "terminal", "resize", &id, "--cols", "100", "--rows", "30",
        ],
    );
    assert_eq!(resized["cols"], 100);
    assert_eq!(resized["rows"], 30);

    // Separate CLI invocations open new connections to the listener; the terminal stays live across reconnects.
    let shown = client.json_ok("client", &["--host", "srv", "terminal", "show", &id]);
    assert_eq!(shown["state"], "live");
    assert_eq!(shown["cols"], 100);
    assert_eq!(shown["rows"], 30);

    let listed = client.json_ok(
        "client",
        &["--host", "srv", "terminal", "list", "--workspace", "main"],
    );
    assert_eq!(listed["terminals"].as_array().map(Vec::len), Some(1));
    assert_eq!(listed["terminals"][0]["id"], id);

    client
        .run(
            "client",
            &[
                "--host",
                "srv",
                "terminal",
                "send",
                &id,
                "echo",
                "network-terminal-reconnect",
            ],
        )
        .success();
    wait_for_screen_marker(&client, "srv", &id, "network-terminal-reconnect");

    client.json_ok(
        "client",
        &["--host", "srv", "terminal", "kill", &id, "--force"],
    );
    let exited = eventually("the killed remote terminal to exit", || {
        let shown = client.json_ok("client", &["--host", "srv", "terminal", "show", &id]);
        (shown["state"] == "exited").then_some(shown)
    });
    assert_eq!(exited["exit"]["reason"], "killed");

    let closed = client.json_ok("client", &["--host", "srv", "terminal", "close", &id]);
    assert_eq!(closed["id"], id);
    let missing = client
        .run(
            "client",
            &with_json(&["--host", "srv", "terminal", "show", &id]),
        )
        .code(1);
    assert_eq!(
        single_document(&missing)["error"]["code"],
        "terminal.not_found"
    );
    assert_eq!(
        client.json_ok(
            "client",
            &["--host", "srv", "terminal", "list", "--workspace", "main"]
        )["terminals"],
        json!([])
    );
}

#[test]
fn paired_admin_client_can_close_a_live_terminal_directly_over_loopback() {
    let server = Sandbox::new();
    let client = Sandbox::new();
    let _service = start_server(&server);
    accept_ok(&client, &pair_offer(&server, &["--admin"]), "adm", "desk");

    create_remote_folder_workspace(&server, &client, "adm");
    let created = client.json_ok("client", &["--host", "adm", "terminal", "create", "main"]);
    let id = created["id"].as_str().expect("terminal id").to_owned();
    assert_eq!(created["state"], "live");

    let closed = client.json_ok("client", &["--host", "adm", "terminal", "close", &id]);
    assert_eq!(closed["id"], id);
    let missing = client
        .run(
            "client",
            &with_json(&["--host", "adm", "terminal", "show", &id]),
        )
        .code(1);
    assert_eq!(
        single_document(&missing)["error"]["code"],
        "terminal.not_found"
    );
}
