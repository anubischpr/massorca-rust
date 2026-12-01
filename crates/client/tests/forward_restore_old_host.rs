//! Restoring saved forwards against a host whose service predates port forwards (decision 0138): each saved forward is
//! reported as failed with the missing capability, and nothing is bound on this computer for it. No forward request is
//! sent to that host.

use std::path::Path;
use std::time::Duration;

use interprocess::local_socket::ListenerOptions;
use interprocess::local_socket::traits::tokio::Listener as _;
use massorca_client::{
    Backoff, Client, ClientError, Connect, ConnectOptions, ForwardState, LiveHost, SavedForward,
    SavedForwards, restore_saved_forwards,
};
use massorca_profile::{Profile, ensure_dir, local_socket_name};
use massorca_protocol::{
    Frame, MAX_FRAME_LEN_LOCAL, Message, PROTOCOL_VERSION, PeerInfo, capabilities, read_frame,
    write_frame,
};
use serde_json::json;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::timeout;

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

/// A service from before `port-forward/1`: it answers every request, and returns the methods it was asked for.
async fn old_host(home: &Path) -> (Profile, JoinHandle<Vec<String>>) {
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
                name: "old-host".to_owned(),
                version: "0.0.0-test".to_owned(),
            },
            capabilities: vec![
                capabilities::SERVICE.to_owned(),
                capabilities::HOST.to_owned(),
                capabilities::BINARY_FRAMES.to_owned(),
            ],
            connection_id: "connection-1".to_owned(),
            max_frame_len: None,
        };
        write_frame(&mut stream, &Frame::Message(welcome), MAX_FRAME_LEN_LOCAL)
            .await
            .expect("the welcome is sent");
        let mut methods = Vec::new();
        while let Ok(Some(frame)) = read_frame(&mut stream, MAX_FRAME_LEN_LOCAL).await {
            if let Frame::Message(Message::Request { id, method, .. }) = frame {
                methods.push(method);
                let answer = Message::response_ok(id, json!({}));
                let _ =
                    write_frame(&mut stream, &Frame::Message(answer), MAX_FRAME_LEN_LOCAL).await;
            }
        }
        methods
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

#[tokio::test]
async fn an_old_host_reports_each_saved_forward_as_missing_the_capability_and_binds_nothing() {
    let home = tempfile::tempdir().expect("a temp home");
    let (profile, host) = old_host(home.path()).await;
    // A loopback port that nothing listens on, so the test can tell whether the restore bound it.
    let free = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("a port")
        .local_addr()
        .expect("its address")
        .port();
    let saved = SavedForward {
        local: free,
        remote: 3000,
    };
    let link = LiveHost::start(LocalDial(profile), Backoff::default());
    let (reports_sender, mut reports) = mpsc::unbounded_channel();
    let (stop_sender, stop) = oneshot::channel::<()>();
    let restore = tokio::spawn(async move {
        restore_saved_forwards(
            &link,
            "old",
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

    let failed = timeout(WAIT, async {
        loop {
            let report = reports.recv().await.expect("the restore reports");
            if matches!(report.state, ForwardState::Failed { .. }) {
                return report;
            }
        }
    })
    .await
    .expect("a failure is reported");

    assert_eq!(failed.host, "old");
    assert_eq!(failed.forward, Some(saved));
    assert!(
        matches!(&failed.state, ForwardState::Failed { code, .. } if code == "service.capability_missing"),
        "{failed:?}"
    );
    std::net::TcpListener::bind(("127.0.0.1", free)).expect("nothing was bound for it");

    let _ = stop_sender.send(());
    timeout(WAIT, restore)
        .await
        .expect("the restore stops")
        .expect("its task")
        .expect("it stops without an error");
    let methods = timeout(WAIT, host)
        .await
        .expect("the stand-in ends once the client leaves")
        .expect("the stand-in task");
    assert!(
        methods
            .iter()
            .all(|method| !method.starts_with("host.forward")),
        "no forward request reached the old host: {methods:?}"
    );
}
