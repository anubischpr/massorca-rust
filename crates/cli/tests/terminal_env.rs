//! `massorca terminal create --with-secrets`: opt-in vault environment injection (decision 0232).
//! Every secret value in this file is a placeholder.

mod harness;

use std::fs;
use std::net::{Ipv4Addr, TcpListener};
use std::process::Stdio;

use harness::{
    ChildGuard, Sandbox, eventually, execute_with_stdin, massorca_in, single_document, stdout_text,
    with_json,
};
use massorca_cli::error::CliError;
use massorca_client::ClientError;
use massorca_protocol::capabilities;
use serde_json::Value;

const SERVER: &str = "server";
const DEMO_VALUE: &str = "placeholder-demo-secret-7f2a";

fn free_port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .expect("bind a free port")
        .local_addr()
        .expect("the local address")
        .port()
}

fn folder_workspace(sandbox: &Sandbox, profile: &str) -> String {
    let notes = sandbox.home().join("notes");
    fs::create_dir_all(&notes).expect("create project folder");
    let added = sandbox.json_ok(
        profile,
        &[
            "project",
            "add",
            notes.to_str().expect("utf-8 path"),
            "--folder",
        ],
    );
    sandbox.json_ok(profile, &["workspace", "create", "notes", "main"]);
    added["id"].as_str().expect("project id").to_owned()
}

fn set_project_secret(sandbox: &Sandbox, profile: &str, project_id: &str, name: &str, value: &str) {
    let scope = format!("project:{project_id}");
    sandbox
        .run_with_input(
            profile,
            &["secret", "set", &scope, name],
            format!("{value}\n").as_bytes(),
        )
        .success();
}

fn send_probe(sandbox: &Sandbox, profile: &str, terminal_id: &str) {
    eventually("shell prompt ready", || {
        let screen = sandbox.json_ok(profile, &["terminal", "screen", terminal_id]);
        screen["lines"]
            .as_array()
            .is_some_and(|lines| {
                lines
                    .iter()
                    .any(|line| line.as_str().is_some_and(|text| !text.trim().is_empty()))
            })
            .then_some(())
    });
    #[cfg(windows)]
    let cmd = "echo ('PROBE:' + $env:DEMO_VAR + ':END')";
    #[cfg(not(windows))]
    let cmd = "printf 'PROBE:%s:END\\n' \"$DEMO_VAR\"";
    sandbox
        .run(profile, &["terminal", "send", terminal_id, cmd])
        .success();
}

fn wait_for_probe(sandbox: &Sandbox, profile: &str, terminal_id: &str, expected_line: &str) {
    eventually(&format!("`{expected_line}` on terminal screen"), || {
        let screen = sandbox.json_ok(profile, &["terminal", "screen", terminal_id]);
        screen["lines"]
            .as_array()
            .is_some_and(|lines| {
                lines
                    .iter()
                    .any(|line| line.as_str().map(str::trim) == Some(expected_line))
            })
            .then_some(())
    });
}

#[test]
fn terminal_create_with_secrets_injects_project_secret_and_plain_create_omits_it() {
    let sandbox = Sandbox::new();
    let project_id = folder_workspace(&sandbox, "default");
    set_project_secret(&sandbox, "default", &project_id, "DEMO_VAR", DEMO_VALUE);

    let secret_term = sandbox.json_ok("default", &["terminal", "create", "main", "--with-secrets"]);
    let secret_id = secret_term["id"].as_str().expect("terminal id").to_owned();
    assert_eq!(secret_term["holds_secrets"], true, "{secret_term}");

    let shown = stdout_text(
        &sandbox
            .run("default", &["terminal", "show", &secret_id])
            .success(),
    );
    assert!(shown.contains("holds secrets: yes"), "{shown}");

    send_probe(&sandbox, "default", &secret_id);
    wait_for_probe(
        &sandbox,
        "default",
        &secret_id,
        &format!("PROBE:{DEMO_VALUE}:END"),
    );

    let plain_term = sandbox.json_ok("default", &["terminal", "create", "main"]);
    let plain_id = plain_term["id"].as_str().expect("terminal id").to_owned();
    assert_eq!(plain_term["holds_secrets"], Value::Null, "{plain_term}");

    send_probe(&sandbox, "default", &plain_id);
    wait_for_probe(&sandbox, "default", &plain_id, "PROBE::END");
}

fn start_server(server: &Sandbox) -> ChildGuard {
    server.track(SERVER);
    let listen = format!("localhost:{}", free_port());
    let child = massorca_in(server.home())
        .args(["--profile", SERVER, "service", "run", "--listen", &listen])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("service starts");
    let guard = ChildGuard::new(child);
    eventually("server listener", || {
        let outcome = server.run(SERVER, &with_json(&["--no-autostart", "server", "status"]));
        if !outcome.get_output().status.success() {
            return None;
        }
        let doc = single_document(&outcome);
        (doc["result"]["network"]["listeners"][0]["state"] == "listening").then_some(())
    });
    guard
}

fn pair_standard(server: &Sandbox, client: &Sandbox) {
    let offer = server.json_ok(SERVER, &["--no-autostart", "pair", "offer", "--standard"]);
    let mut cmd = client.command("client");
    cmd.args([
        "--json",
        "pair",
        "accept",
        "-",
        "--name",
        "srv",
        "--device-name",
        "laptop",
    ]);
    execute_with_stdin(&mut cmd, offer["offer"].as_str().expect("offer")).success();
}

fn host_error(client: &Sandbox, args: &[&str]) -> Value {
    let mut full = vec!["--host", "srv"];
    full.extend_from_slice(args);
    let outcome = client.run("client", &with_json(&full)).failure();
    single_document(&outcome)["error"].clone()
}

#[test]
fn standard_device_cannot_create_with_secrets_or_access_marked_terminal() {
    let server = Sandbox::new();
    let client = Sandbox::new();
    let _guard = start_server(&server);
    let project_id = folder_workspace(&server, SERVER);
    set_project_secret(&server, SERVER, &project_id, "DEMO_VAR", DEMO_VALUE);
    pair_standard(&server, &client);

    let owner_term = server.json_ok(SERVER, &["terminal", "create", "main", "--with-secrets"]);
    let secret_id = owner_term["id"].as_str().expect("terminal id").to_owned();
    assert_eq!(owner_term["holds_secrets"], true);

    let refused_create = host_error(&client, &["terminal", "create", "main", "--with-secrets"]);
    assert_eq!(
        refused_create["code"], "permission.denied",
        "{refused_create}"
    );

    let refused_send = host_error(&client, &["terminal", "send", &secret_id, "echo", "hi"]);
    assert_eq!(refused_send["code"], "permission.denied", "{refused_send}");

    let refused_resize = host_error(
        &client,
        &[
            "terminal", "resize", &secret_id, "--cols", "90", "--rows", "30",
        ],
    );
    assert_eq!(
        refused_resize["code"], "permission.denied",
        "{refused_resize}"
    );

    let refused_screen = host_error(&client, &["terminal", "screen", &secret_id]);
    assert_eq!(
        refused_screen["code"], "permission.denied",
        "{refused_screen}"
    );

    let plain_on_device =
        client.json_ok("client", &["--host", "srv", "terminal", "create", "main"]);
    assert_eq!(plain_on_device["holds_secrets"], Value::Null);
}

#[test]
fn capability_missing_for_terminal_secrets_env_maps_to_cli_error() {
    let cli_error = CliError::from(ClientError::CapabilityMissing {
        what: "starting a terminal with vault secrets".to_owned(),
        capability: capabilities::TERMINAL_SECRETS_ENV.to_owned(),
    });
    assert_eq!(cli_error.code, "service.capability_missing");
    assert!(
        cli_error.message.contains("terminal-secrets-env/1"),
        "{}",
        cli_error.message
    );
}
