//! Integration tests for the standalone Terminal Host IPC server, token auth, and manifest.

use std::time::Duration;

use interprocess::local_socket::{Name, tokio::Stream, traits::tokio::Stream as _};
use massorca_core_terminal::host::{
    HOST_PROTOCOL_NAME, HostError, connect_authenticated, local_socket_name, read_manifest,
    read_token, send_request, start_host,
};
use massorca_core_terminal::pty::PtySize;
use massorca_core_terminal::shell::EnvSnapshot;
use massorca_core_terminal::{CreateSpec, ManagerConfig};
use massorca_profile::{LocalStream, Profile, create_home};
use massorca_protocol::{
    Auth, MAX_FRAME_LEN_LOCAL, Message, PeerInfo, ProtocolRange, read_message, write_message,
};
use serde_json::json;

async fn assert_rejected(name: &Name<'_>, msg: Message, code: &str) {
    let raw = LocalStream::new(Stream::connect(name.clone()).await.expect("connect"));
    let mut io = raw.get();
    write_message(&mut io, &msg, MAX_FRAME_LEN_LOCAL)
        .await
        .expect("write");
    let frame = read_message(&mut io, MAX_FRAME_LEN_LOCAL)
        .await
        .expect("read");
    let Some(Message::Rejected { error, .. }) = frame else {
        panic!("expected Rejected")
    };
    assert_eq!(error.code, code);
    assert!(
        read_message(&mut io, MAX_FRAME_LEN_LOCAL)
            .await
            .expect("eof")
            .is_none()
    );
}

#[tokio::test]
async fn host_auth_lock_and_shutdown_if_empty() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let home = dir.path().join("h");
    create_home(&home).expect("home");
    let profile = Profile::resolve_with(Some(home), Some("work".into()), |_| None).expect("p");
    let cfg = ManagerConfig::new(EnvSnapshot::current(), "0.1.0");
    let host = start_host(profile.clone(), cfg.clone())
        .await
        .expect("starts");
    assert_eq!(
        read_manifest(&profile).expect("manifest").protocol,
        HOST_PROTOCOL_NAME
    );
    assert_eq!(read_token(&profile).expect("token").as_str().len(), 64);
    assert!(matches!(
        start_host(profile.clone(), cfg).await,
        Err(HostError::AlreadyRunning)
    ));

    let name = local_socket_name(&profile).expect("socket");
    let req = Message::Request {
        id: 1,
        method: "ping".into(),
        params: json!({}),
    };
    let cli = PeerInfo {
        name: "t".into(),
        version: "1".into(),
    };
    let auth = Some(Auth::from(json!({ "token": "wrong" })));
    let bad = Message::Hello {
        protocol: ProtocolRange { min: 1, max: 1 },
        client: cli,
        capabilities: vec![],
        auth,
    };
    assert_rejected(&name, req, "protocol.handshake").await;
    assert_rejected(&name, bad, "auth.unauthorized").await;

    let mut c = connect_authenticated(&profile).await.expect("auth");
    assert_eq!(
        send_request(&mut c, "ping").await.expect("ping")["pid"],
        std::process::id()
    );
    let spec = CreateSpec {
        workspace_id: "ws-1".into(),
        cwd: dir.path().into(),
        shell: None,
        env: Default::default(),
        size: PtySize { cols: 80, rows: 24 },
        title: None,
        request_id: None,
        holds_secrets: false,
    };
    let term = host.manager.create(spec).expect("create");
    let busy = send_request(&mut c, "shutdown_if_empty")
        .await
        .expect("busy");
    assert_eq!(busy["shutting_down"], false);
    host.manager.close(&term.id).expect("close");
    let empty = send_request(&mut c, "shutdown_if_empty")
        .await
        .expect("empty");
    assert_eq!(empty["shutting_down"], true);
    drop(c);
    tokio::time::timeout(Duration::from_secs(5), host.wait())
        .await
        .expect("wait")
        .expect("ok");
}
