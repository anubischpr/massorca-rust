//! `massorca host saved-forward` through the real binary (REM-16, decision 0138): a throwaway server profile listens on
//! localhost, a client profile pairs with it as host `srv`, and a loopback echo server stands in for the program on the
//! host. Nothing reaches a real host.

mod harness;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Stdio;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use harness::{ChildGuard, Sandbox, eventually, execute_with_stdin, single_document, with_json};
use serde_json::Value;

/// Long enough for a service restart and the reconnect backoff that follows it.
const WAIT: Duration = Duration::from_secs(60);

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("a port")
        .local_addr()
        .expect("its address")
        .port()
}

/// A loopback echo server on a free port: the program a saved forward reaches on the host.
fn echo_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = listener.local_addr().expect("its address").port();
    thread::spawn(move || {
        for socket in listener.incoming().map_while(Result::ok) {
            thread::spawn(move || {
                let mut socket = socket;
                let mut buffer = [0_u8; 1024];
                while let Ok(read @ 1..) = socket.read(&mut buffer) {
                    if socket.write_all(&buffer[..read]).is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

fn listening(server: &Sandbox) -> bool {
    let outcome = server.run(
        "server",
        &with_json(&["--no-autostart", "server", "status"]),
    );
    outcome.get_output().status.success()
        && single_document(&outcome)["result"]["network"]["listeners"][0]["state"] == "listening"
}

/// The service of profile `server`, listening on `listen`, started and waited for.
fn spawn_server(server: &Sandbox, listen: &str) -> ChildGuard {
    let service = server.spawn_service_with(
        "server",
        &["--listen", listen],
        Stdio::null(),
        Stdio::null(),
    );
    eventually("the server listener", || listening(server).then_some(()));
    service
}

/// A server profile listening on localhost, and a client profile paired with it as host `srv`.
struct Pair {
    server: Sandbox,
    client: Sandbox,
    listen: String,
}

impl Pair {
    fn start() -> (Self, ChildGuard) {
        let server = Sandbox::new();
        let listen = format!("localhost:{}", free_port());
        let service = spawn_server(&server, &listen);
        let offer = server.json_ok("server", &["--no-autostart", "pair", "offer"])["offer"]
            .as_str()
            .expect("the offer")
            .to_owned();
        let client = Sandbox::new();
        let mut accept = client.command("client");
        accept.args([
            "--json",
            "pair",
            "accept",
            "-",
            "--name",
            "srv",
            "--device-name",
            "laptop",
        ]);
        execute_with_stdin(&mut accept, &offer).success();
        (
            Self {
                server,
                client,
                listen,
            },
            service,
        )
    }

    fn add(&self, local: u16, remote: u16) -> Value {
        let (local, remote) = (local.to_string(), remote.to_string());
        self.client.json_ok(
            "client",
            &[
                "host",
                "saved-forward",
                "add",
                "srv",
                "--local",
                &local,
                "--remote",
                &remote,
            ],
        )
    }

    fn saved(&self) -> Value {
        self.client
            .json_ok("client", &["host", "saved-forward", "ls", "srv"])
    }
}

/// A running `host saved-forward restore`, whose JSON state reports arrive on a channel.
struct Restore {
    _child: ChildGuard,
    reports: mpsc::Receiver<Value>,
}

impl Restore {
    fn start(client: &Sandbox, name: &str) -> Self {
        let mut command = client.command("client");
        command
            .args(["--json", "host", "saved-forward", "restore", name])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().expect("the restore starts");
        let stdout = child.stdout.take().expect("its stdout is piped");
        let (sender, reports) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(document) = serde_json::from_str::<Value>(&line) {
                    let _ = sender.send(document["result"].clone());
                }
            }
        });
        Self {
            _child: ChildGuard::new(child),
            reports,
        }
    }

    /// The next report for local port `local` in state `state`, or a panic when none comes in time.
    fn wait_for(&self, local: u16, state: &str) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let report = self
                .reports
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("no {state} report for local port {local}"));
            if report["local"] == local && report["state"] == state {
                return report;
            }
        }
    }

    /// The next report that `matches` accepts, or a panic when none comes in time.
    fn wait_until(&self, what: &str, matches: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let report = self
                .reports
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("no report of {what}"));
            if matches(&report) {
                return report;
            }
        }
    }
}

/// Sends `text` to local port `local` and expects the same bytes back: the forward carried them to the echo server.
fn assert_echoes(local: u16) {
    let mut socket = TcpStream::connect(("127.0.0.1", local)).expect("the forward listens");
    socket.set_read_timeout(Some(WAIT)).expect("a read timeout");
    socket.write_all(b"ping").expect("written");
    let mut echo = [0_u8; 4];
    socket.read_exact(&mut echo).expect("echoed");
    assert_eq!(&echo, b"ping");
}

#[test]
fn saved_forwards_are_listed_per_host_and_removed_by_their_local_port() {
    let (pair, _service) = Pair::start();
    let local = free_port();

    let added = pair.add(local, 3000);
    assert_eq!(added["host"], "srv");
    assert_eq!(added["forward"]["local"], local);
    assert_eq!(added["forward"]["remote"], 3000);
    assert_eq!(pair.saved()["forwards"][0]["local"], local);

    let taken = pair.client.run(
        "client",
        &[
            "--json",
            "host",
            "saved-forward",
            "add",
            "srv",
            "--local",
            &local.to_string(),
            "--remote",
            "8080",
        ],
    );
    assert_eq!(
        single_document(&taken.failure())["error"]["code"],
        "forward.exists"
    );

    pair.client.json_ok(
        "client",
        &[
            "host",
            "saved-forward",
            "rm",
            "srv",
            "--local",
            &local.to_string(),
        ],
    );
    assert!(
        pair.saved()["forwards"]
            .as_array()
            .expect("a list")
            .is_empty()
    );
}

#[test]
fn restore_opens_each_saved_forward_and_carries_its_bytes() {
    let (pair, _service) = Pair::start();
    let remote = echo_server();
    let local = free_port();
    pair.add(local, remote);

    let restore = Restore::start(&pair.client, "srv");

    let report = restore.wait_for(local, "active");
    assert_eq!(report["host"], "srv");
    assert_eq!(report["remote"], remote);
    assert_echoes(local);
}

#[test]
fn restore_reports_a_port_in_use_and_keeps_the_forward_saved() {
    let (pair, _service) = Pair::start();
    let remote = echo_server();
    let held = TcpListener::bind("127.0.0.1:0").expect("a port held by another program");
    let local = held.local_addr().expect("its address").port();
    pair.add(local, remote);

    let restore = Restore::start(&pair.client, "srv");

    restore.wait_for(local, "port_in_use");
    assert_eq!(pair.saved()["forwards"][0]["local"], local);
    drop(held);
}

#[test]
fn restore_keeps_its_forwards_when_the_saved_file_cannot_be_read_again() {
    let (pair, mut service) = Pair::start();
    let remote = echo_server();
    let local = free_port();
    pair.add(local, remote);
    let restore = Restore::start(&pair.client, "srv");
    restore.wait_for(local, "active");
    assert_echoes(local);

    let saved_file = pair
        .client
        .profile_dir("client")
        .join("hosts")
        .join("srv")
        .join("forwards.json");
    std::fs::write(&saved_file, b"not a saved forwards file").expect("the file is overwritten");
    service.kill_now();
    restore.wait_for(local, "waiting");
    let _service = spawn_server(&pair.server, &pair.listen);

    let unreadable = restore.wait_until("an unreadable saved list", |report| {
        report["code"] == "forward.saved_unreadable"
    });
    assert_eq!(unreadable["state"], "failed");
    assert!(unreadable.get("local").is_none(), "{unreadable}");
    restore.wait_for(local, "active");
    assert_echoes(local);
}

#[test]
fn restore_reopens_a_saved_forward_after_the_host_connects_again() {
    let (pair, mut service) = Pair::start();
    let remote = echo_server();
    let local = free_port();
    pair.add(local, remote);
    let restore = Restore::start(&pair.client, "srv");
    restore.wait_for(local, "active");

    service.kill_now();
    restore.wait_for(local, "waiting");
    let _service = spawn_server(&pair.server, &pair.listen);

    restore.wait_for(local, "active");
    assert_echoes(local);
}

#[test]
fn removing_a_host_removes_the_forwards_saved_for_it() {
    let (pair, _service) = Pair::start();
    pair.add(free_port(), 3000);

    pair.client
        .json_ok("client", &["host", "remove", "srv", "--keep-device"]);

    assert!(
        !pair
            .client
            .profile_dir("client")
            .join("hosts")
            .join("srv")
            .exists()
    );
    let refused = pair
        .client
        .run("client", &["--json", "host", "saved-forward", "ls", "srv"]);
    assert_eq!(
        single_document(&refused.failure())["error"]["code"],
        "host.not_found"
    );
}
