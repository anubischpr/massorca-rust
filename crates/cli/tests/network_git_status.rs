//! Remote `service info` and `service tools` git status over the loopback `--listen` transport.

mod harness;

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use harness::{
    ChildGuard, Sandbox, eventually, execute_with_stdin, massorca_in, single_document, with_json,
};
use massorca_process::test_executable::write_executable;
use serde_json::Value;

/// A local port that nothing listens on, found by binding port 0 and releasing it.
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("a free local port")
        .local_addr()
        .expect("the local address")
        .port()
}

/// Writes a stand-in `git` script at `path` whose body runs when the service probes `git --version`.
fn write_stand_in_git(path: &Path, body: &str) {
    if cfg!(windows) {
        std::fs::write(path, format!("@echo off\r\n{body}\r\n")).expect("write the stand-in git");
    } else {
        write_executable(path, &format!("#!/bin/sh\n{body}\n"));
    }
}

/// Path to a stand-in `git` inside `dir`.
fn stand_in_git_path(dir: &Path) -> PathBuf {
    if cfg!(windows) {
        dir.join("git.cmd")
    } else {
        dir.join("git")
    }
}

/// Starts the `server` profile listening on `127.0.0.1:<port>` with `MASSORCA_GIT` set to `git_binary`.
/// The guard kills the service by PID when the test ends, even when it fails.
fn start_server_with_git(server: &Sandbox, git_binary: &Path) -> ChildGuard {
    server.prepare_profile("server");
    server.track("server");
    let listen = format!("127.0.0.1:{}", free_port());
    let mut command = massorca_in(server.home());
    command
        .env("MASSORCA_GIT", git_binary)
        .args([
            "--profile",
            "server",
            "service",
            "run",
            "--listen",
            listen.as_str(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let guard = ChildGuard::new(command.spawn().expect("the server process starts"));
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

/// Finds the `git` entry inside `service tools --json` output.
fn find_git_tool(tools: &Value) -> Value {
    tools["tools"]
        .as_array()
        .expect("tools is an array")
        .iter()
        .find(|tool| tool["id"] == "git")
        .unwrap_or_else(|| panic!("git tool missing from {tools}"))
        .clone()
}

#[test]
fn paired_standard_device_reads_present_git_and_refreshes_tools_over_loopback() {
    let dir = tempfile::tempdir().expect("temp dir");
    let git_path = stand_in_git_path(dir.path());
    write_stand_in_git(&git_path, "echo git version 2.45.1");

    let server = Sandbox::new();
    let client = Sandbox::new();
    let _service = start_server_with_git(&server, &git_path);
    accept_ok(
        &client,
        &pair_offer(&server, &["--standard"]),
        "srv",
        "laptop",
    );

    let info = client.json_ok("client", &["--host", "srv", "service", "info"]);
    assert_eq!(info["git"]["state"], "present");
    assert_eq!(info["git"]["version"], "2.45.1");

    let tools = client.json_ok("client", &["--host", "srv", "service", "tools"]);
    let git = find_git_tool(&tools);
    assert_eq!(git["kind"], "vcs");
    assert_eq!(git["state"], "present");
    assert_eq!(git["version"], "2.45.1");

    // Update the stand-in script: without --refresh the server returns its cached tool list,
    // and with --refresh it re-probes the host's git binary.
    write_stand_in_git(&git_path, "echo git version 2.46.0");

    let cached = client.json_ok("client", &["--host", "srv", "service", "tools"]);
    assert_eq!(find_git_tool(&cached)["version"], "2.45.1");

    let refreshed = client.json_ok(
        "client",
        &["--host", "srv", "service", "tools", "--refresh"],
    );
    let refreshed_git = find_git_tool(&refreshed);
    assert_eq!(refreshed_git["state"], "present");
    assert_eq!(refreshed_git["version"], "2.46.0");
}

#[test]
fn paired_device_reports_missing_git_over_loopback() {
    let dir = tempfile::tempdir().expect("temp dir");
    let missing_git = dir.path().join("no-such-git");

    let server = Sandbox::new();
    let client = Sandbox::new();
    let _service = start_server_with_git(&server, &missing_git);
    accept_ok(
        &client,
        &pair_offer(&server, &["--standard"]),
        "srv",
        "laptop",
    );

    let info = client.json_ok("client", &["--host", "srv", "service", "info"]);
    assert_eq!(info["git"]["state"], "missing");

    let tools = client.json_ok("client", &["--host", "srv", "service", "tools"]);
    let git = find_git_tool(&tools);
    assert_eq!(git["state"], "missing");
    assert!(git.get("version").is_none() || git["version"].is_null());
}

#[test]
fn paired_admin_device_reports_too_old_git_over_loopback() {
    let dir = tempfile::tempdir().expect("temp dir");
    let git_path = stand_in_git_path(dir.path());
    write_stand_in_git(&git_path, "echo git version 2.24.0");

    let server = Sandbox::new();
    let client = Sandbox::new();
    let _service = start_server_with_git(&server, &git_path);
    accept_ok(&client, &pair_offer(&server, &["--admin"]), "srv", "desk");

    let info = client.json_ok("client", &["--host", "srv", "service", "info"]);
    assert_eq!(info["git"]["state"], "too_old");
    assert_eq!(info["git"]["version"], "2.24.0");
    assert_eq!(info["git"]["required"], "2.25.0");

    let tools = client.json_ok("client", &["--host", "srv", "service", "tools"]);
    let git = find_git_tool(&tools);
    assert_eq!(git["state"], "too_old");
    assert_eq!(git["version"], "2.24.0");
}

#[test]
fn paired_device_reports_unknown_git_over_loopback() {
    let dir = tempfile::tempdir().expect("temp dir");
    let git_path = stand_in_git_path(dir.path());
    write_stand_in_git(&git_path, "echo not-a-git-version");

    let server = Sandbox::new();
    let client = Sandbox::new();
    let _service = start_server_with_git(&server, &git_path);
    accept_ok(
        &client,
        &pair_offer(&server, &["--standard"]),
        "srv",
        "laptop",
    );

    let info = client.json_ok("client", &["--host", "srv", "service", "info"]);
    assert_eq!(info["git"]["state"], "unknown");
    assert!(
        info["git"]["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty()),
        "unknown git should explain why: {info}"
    );

    let tools = client.json_ok("client", &["--host", "srv", "service", "tools"]);
    let git = find_git_tool(&tools);
    assert_eq!(git["state"], "unknown");
}
