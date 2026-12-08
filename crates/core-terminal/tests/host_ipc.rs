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

#[cfg(unix)]
#[tokio::test]
async fn unix_host_publishes_0600_socket_replaces_stale_and_cleans_up_on_shutdown() {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    use std::os::unix::net::UnixListener;

    let dir = tempfile::TempDir::new().expect("tempdir");
    let home = dir.path().join("h");
    create_home(&home).expect("home");
    let profile = Profile::resolve_with(Some(home), Some("unix-sock".into()), |_| None).expect("p");
    massorca_profile::ensure_dir(&profile).expect("dir");

    // Pre-populate a dead stale socket (simulating SIGKILL crash without cleanup).
    let sock_path = massorca_core_terminal::host::socket_path(&profile);
    let stale_listener = UnixListener::bind(&sock_path).expect("bind stale");
    drop(stale_listener);
    assert!(sock_path.exists());

    let cfg = ManagerConfig::new(EnvSnapshot::current(), "0.1.0");
    let host = start_host(profile.clone(), cfg)
        .await
        .expect("start_host replaces dead stale socket");

    let meta = std::fs::symlink_metadata(&sock_path).expect("socket lstat");
    assert!(!meta.file_type().is_symlink());
    assert!(meta.file_type().is_socket());
    assert_eq!(meta.mode() & 0o777, 0o600);
    assert_eq!(meta.uid(), massorca_profile::current_uid());

    let leftover_temp = std::fs::read_dir(profile.dir())
        .expect("read profile dir")
        .filter_map(Result::ok)
        .any(|entry| entry.file_name().to_string_lossy().starts_with(".p"));
    assert!(!leftover_temp, "no temporary .p* socket may linger");

    let mut c = connect_authenticated(&profile).await.expect("connect");
    let empty = send_request(&mut c, "shutdown_if_empty")
        .await
        .expect("shutdown_if_empty");
    assert_eq!(empty["shutting_down"], true);
    drop(c);
    tokio::time::timeout(Duration::from_secs(5), host.wait())
        .await
        .expect("wait")
        .expect("ok");

    assert!(
        std::fs::symlink_metadata(&sock_path).is_err(),
        "canonical socket must be cleaned up on clean host shutdown"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn unix_host_refuses_symlink_at_socket_path() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let home = dir.path().join("h");
    create_home(&home).expect("home");
    let profile = Profile::resolve_with(Some(home), Some("unix-sym".into()), |_| None).expect("p");
    massorca_profile::ensure_dir(&profile).expect("dir");

    let decoy = dir.path().join("decoy.sock");
    let sock_path = massorca_core_terminal::host::socket_path(&profile);
    std::os::unix::fs::symlink(&decoy, &sock_path).expect("create symlink");

    let cfg = ManagerConfig::new(EnvSnapshot::current(), "0.1.0");
    let err = start_host(profile.clone(), cfg)
        .await
        .expect_err("start_host must refuse symlink");
    assert!(matches!(err, HostError::Io(ref io) if io.kind() == std::io::ErrorKind::InvalidData));

    let conn_err = connect_authenticated(&profile)
        .await
        .expect_err("connect_authenticated must refuse symlink");
    assert_eq!(conn_err.kind(), std::io::ErrorKind::InvalidData);
}

#[cfg(unix)]
#[tokio::test]
async fn unix_host_relocates_socket_to_private_tmp_when_profile_dir_is_long() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    let dir = tempfile::TempDir::new().expect("tempdir");
    let deep = dir.path().join("long-segment-".repeat(10)).join("h");
    std::fs::create_dir_all(&deep).expect("mkdir deep");
    create_home(&deep).expect("home");
    let profile = Profile::resolve_with(Some(deep), Some("long-prof".into()), |_| None).expect("p");
    assert!(
        profile
            .dir()
            .join("terminal-host.sock")
            .as_os_str()
            .as_bytes()
            .len()
            >= 104
    );

    let sock_path = massorca_core_terminal::host::socket_path(&profile);
    assert_ne!(sock_path.parent(), Some(profile.dir()));
    assert!(sock_path.as_os_str().as_bytes().len() < 104);

    let cfg = ManagerConfig::new(EnvSnapshot::current(), "0.1.0");
    let host = start_host(profile.clone(), cfg)
        .await
        .expect("start_host succeeds with long profile path");

    let parent_meta = std::fs::symlink_metadata(sock_path.parent().expect("parent")).expect("dir");
    assert!(!parent_meta.file_type().is_symlink());
    assert!(parent_meta.is_dir());
    assert_eq!(parent_meta.mode() & 0o777, 0o700);
    assert_eq!(parent_meta.uid(), massorca_profile::current_uid());

    let sock_meta = std::fs::symlink_metadata(&sock_path).expect("sock");
    assert!(sock_meta.file_type().is_socket());
    assert_eq!(sock_meta.mode() & 0o777, 0o600);

    let mut c = connect_authenticated(&profile).await.expect("connect");
    let empty = send_request(&mut c, "shutdown_if_empty")
        .await
        .expect("shutdown_if_empty");
    assert_eq!(empty["shutting_down"], true);
    drop(c);
    tokio::time::timeout(Duration::from_secs(5), host.wait())
        .await
        .expect("wait")
        .expect("ok");
    assert!(std::fs::symlink_metadata(&sock_path).is_err());
}
