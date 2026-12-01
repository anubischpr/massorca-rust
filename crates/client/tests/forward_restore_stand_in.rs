//! Restoring saved forwards against a host that offers port forwards but never answers `host.forward` (decision 0138). An
//! open then waits until its caller gives up, so a stop during the open must report each forward stopped and free its
//! local port; a refused saved entry is reported as invalid and never opened.

use std::net::{TcpListener as StdTcpListener, TcpStream as StdTcpStream};
use std::path::Path;
use std::time::Duration;

use interprocess::local_socket::ListenerOptions;
use interprocess::local_socket::traits::tokio::Listener as _;
use massorca_client::{
    Backoff, Client, ClientError, Connect, ConnectOptions, ForwardReport, ForwardState, LiveHost,
    RefusedForward, SavedForward, SavedForwards, restore_saved_forwards,
};
use massorca_profile::{Profile, ensure_dir, local_socket_name};
use massorca_protocol::{
    Frame, MAX_FRAME_LEN_LOCAL, Message, PROTOCOL_VERSION, PeerInfo, capabilities, read_frame,
    write_frame,
};
use serde_json::json;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

const WAIT: Duration = Duration::from_secs(10);

fn peer() -> PeerInfo {
    PeerInfo {
        name: "massorca-test-client".to_owned(),
        version: "0.0.0-test".to_owned(),
    }
}

fn profile(home: &Path) -> Profile {
    Profile::resolve_with(Some(home.to_path_buf()), Some("default".to_owned()), |_| {
        None
    })
    .expect("the profile resolves")
}

/// A service that offers port forwards and answers every request but `host.forward`, which it never answers.
async fn silent_forward_host(home: &Path) -> (Profile, JoinHandle<()>) {
    let profile = profile(home);
    ensure_dir(&profile).expect("the profile directory exists");
    let listener = ListenerOptions::new()
        .name(local_socket_name(&profile).expect("the socket name"))
        .create_tokio()
        .expect("the stand-in listens");
    let task = tokio::spawn(async move {
        let mut stream = listener.accept().await.expect("the client connects");
        let _hello = read_frame(&mut stream, MAX_FRAME_LEN_LOCAL)
            .await
            .expect("the hello arrives");
        let welcome = Message::Welcome {
            protocol: PROTOCOL_VERSION,
            server: PeerInfo {
                name: "silent-host".to_owned(),
                version: "0.0.0-test".to_owned(),
            },
            capabilities: vec![
                capabilities::SERVICE.to_owned(),
                capabilities::HOST.to_owned(),
                capabilities::BINARY_FRAMES.to_owned(),
                capabilities::PORT_FORWARD.to_owned(),
            ],
            connection_id: "connection-1".to_owned(),
            max_frame_len: None,
        };
        write_frame(&mut stream, &Frame::Message(welcome), MAX_FRAME_LEN_LOCAL)
            .await
            .expect("the welcome is sent");
        while let Ok(Some(frame)) = read_frame(&mut stream, MAX_FRAME_LEN_LOCAL).await {
            if let Frame::Message(Message::Request { id, method, .. }) = frame
                && method != "host.forward"
            {
                let answer = Message::response_ok(id, json!({}));
                let _ =
                    write_frame(&mut stream, &Frame::Message(answer), MAX_FRAME_LEN_LOCAL).await;
            }
        }
    });
    (profile, task)
}

/// Dials this computer's profile, the way a paired host is dialed in these tests.
struct LocalDial(Profile);

impl Connect for LocalDial {
    async fn connect(&mut self) -> Result<Client, ClientError> {
        Client::connect(&self.0, ConnectOptions::new(peer())).await
    }
}

/// A loopback port that nothing listens on when this returns.
fn free_port() -> u16 {
    StdTcpListener::bind("127.0.0.1:0")
        .expect("a port")
        .local_addr()
        .expect("its address")
        .port()
}

/// Waits until something listens on `port`, which is once an open has bound it.
async fn wait_until_listening(port: u16) {
    timeout(WAIT, async {
        while StdTcpStream::connect(("127.0.0.1", port)).is_err() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the forward binds its port");
}

/// The next report that `wanted` accepts.
async fn next_report(
    reports: &mut mpsc::UnboundedReceiver<ForwardReport>,
    wanted: impl Fn(&ForwardReport) -> bool,
) -> ForwardReport {
    timeout(WAIT, async {
        loop {
            let report = reports.recv().await.expect("the restore reports");
            if wanted(&report) {
                return report;
            }
        }
    })
    .await
    .expect("the report arrives")
}

#[tokio::test]
async fn a_stop_while_forwards_are_opening_reports_them_stopped_and_frees_their_ports() {
    let home = tempfile::tempdir().expect("a temp home");
    let (profile, host) = silent_forward_host(home.path()).await;
    let saved = SavedForward {
        local: free_port(),
        remote: 3000,
    };
    let link = LiveHost::start(LocalDial(profile), Backoff::default());
    let (reports_sender, mut reports) = mpsc::unbounded_channel();
    let (stop_sender, stop) = oneshot::channel::<()>();
    let restore = tokio::spawn(async move {
        restore_saved_forwards(
            &link,
            "silent",
            move || {
                Ok(SavedForwards {
                    valid: vec![saved],
                    refused: Vec::new(),
                })
            },
            move |report| {
                let _ = reports_sender.send(report.clone());
            },
            async {
                let _ = stop.await;
            },
        )
        .await
    });

    // The open has bound the port, and now waits for an answer that never comes.
    wait_until_listening(saved.local).await;
    let _ = stop_sender.send(());

    let stopped = next_report(&mut reports, |report| report.state == ForwardState::Stopped).await;
    assert_eq!(stopped.forward, Some(saved));
    timeout(WAIT, restore)
        .await
        .expect("the restore stops")
        .expect("its task")
        .expect("it stops without an error");
    StdTcpListener::bind(("127.0.0.1", saved.local)).expect("the port is free after the stop");
    host.abort();
}

#[tokio::test]
async fn a_refused_saved_entry_is_reported_as_invalid_and_never_opened() {
    let home = tempfile::tempdir().expect("a temp home");
    let (profile, host) = silent_forward_host(home.path()).await;
    let refused = RefusedForward {
        forward: SavedForward {
            local: 0,
            remote: 3000,
        },
        reason: "a saved forward needs a local port above 0".to_owned(),
    };
    let link = LiveHost::start(LocalDial(profile), Backoff::default());
    let (reports_sender, mut reports) = mpsc::unbounded_channel();
    let (stop_sender, stop) = oneshot::channel::<()>();
    let listed = refused.clone();
    let restore = tokio::spawn(async move {
        restore_saved_forwards(
            &link,
            "silent",
            move || {
                Ok(SavedForwards {
                    valid: Vec::new(),
                    refused: vec![listed.clone()],
                })
            },
            move |report| {
                let _ = reports_sender.send(report.clone());
            },
            async {
                let _ = stop.await;
            },
        )
        .await
    });

    let invalid = next_report(&mut reports, |report| {
        matches!(&report.state, ForwardState::Failed { code, .. } if code == "forward.invalid")
    })
    .await;
    assert_eq!(invalid.forward, Some(refused.forward));
    assert_eq!(
        invalid.state,
        ForwardState::Failed {
            code: "forward.invalid".to_owned(),
            message: refused.reason.clone(),
        }
    );
    let _ = stop_sender.send(());
    timeout(WAIT, restore)
        .await
        .expect("the restore stops")
        .expect("its task")
        .expect("it stops without an error");
    host.abort();
}
