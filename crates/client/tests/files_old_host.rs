//! A host whose service predates workspace files (decisions 0136, 0185): it offers no `files/1` or `file-search/1`, so
//! `file.list`, `file.read` and `file.search` are refused on the client with `CapabilityMissing`, and no request
//! reaches the host.

use std::path::Path;
use std::time::Duration;

use interprocess::local_socket::ListenerOptions;
use interprocess::local_socket::traits::tokio::Listener as _;
use massorca_client::{Client, ClientError, ConnectOptions};
use massorca_profile::{Profile, ensure_dir, local_socket_name};
use massorca_protocol::methods::files::{
    FileListParams, FileReadParams, FileReadRecordedParams, FileSearchParams,
};
use massorca_protocol::{
    ErrorBody, Frame, MAX_FRAME_LEN_LOCAL, Message, PROTOCOL_VERSION, PeerInfo, capabilities,
    codes, read_frame, write_frame,
};
use serde_json::json;
use tokio::task::JoinHandle;
use tokio::time::timeout;

fn profile(home: &Path) -> Profile {
    Profile::resolve_with(Some(home.to_path_buf()), Some("default".to_owned()), |_| {
        None
    })
    .expect("the profile resolves")
}

/// A service from before `files/1`. It answers every request and returns the methods it was asked for once the client
/// leaves.
async fn old_host(home: &Path) -> (Profile, JoinHandle<Vec<String>>) {
    host_offering(home, &[], false).await
}

/// A stand-in that offers `offered` capabilities. With `refuse_methods` it answers every request with `method.not_found`,
/// as a host whose build lacks the method does.
async fn host_offering(
    home: &Path,
    offered: &[&str],
    refuse_methods: bool,
) -> (Profile, JoinHandle<Vec<String>>) {
    let offered: Vec<String> = offered.iter().map(|name| (*name).to_owned()).collect();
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
            capabilities: [
                capabilities::SERVICE.to_owned(),
                capabilities::HOST.to_owned(),
                capabilities::BINARY_FRAMES.to_owned(),
            ]
            .into_iter()
            .chain(offered)
            .collect(),
            connection_id: "connection-1".to_owned(),
            max_frame_len: None,
        };
        write_frame(&mut stream, &Frame::Message(welcome), MAX_FRAME_LEN_LOCAL)
            .await
            .expect("the welcome is sent");
        let mut methods = Vec::new();
        while let Ok(Some(frame)) = read_frame(&mut stream, MAX_FRAME_LEN_LOCAL).await {
            if let Frame::Message(Message::Request { id, method, .. }) = frame {
                let refused = refuse_methods && method != "service.info";
                methods.push(method);
                let answer = if refused {
                    Message::response_err(
                        id,
                        ErrorBody::new(codes::METHOD_NOT_FOUND, "no such method"),
                    )
                } else {
                    Message::response_ok(id, json!({}))
                };
                let _ =
                    write_frame(&mut stream, &Frame::Message(answer), MAX_FRAME_LEN_LOCAL).await;
            }
        }
        methods
    });
    (profile, task)
}

#[tokio::test]
async fn a_host_without_files_refuses_list_and_read_before_sending() {
    let home = tempfile::tempdir().expect("a temp home");
    let (profile, host) = old_host(home.path()).await;
    let client = Client::connect(
        &profile,
        ConnectOptions::new(PeerInfo {
            name: "massorca-test-client".to_owned(),
            version: "0.0.0-test".to_owned(),
        }),
    )
    .await
    .expect("the client connects");

    let listed = client
        .file_list(&FileListParams {
            workspace: "w".to_owned(),
            project: None,
            path: None,
            limit: None,
        })
        .await;
    let read = client
        .file_read(&FileReadParams {
            workspace: "w".to_owned(),
            project: None,
            path: "a.txt".to_owned(),
            offset: None,
            length: None,
        })
        .await;
    let searched = client
        .file_search(&FileSearchParams {
            workspace: "w".to_owned(),
            project: None,
            query: "main".to_owned(),
            limit: None,
        })
        .await;
    for (refused, expected) in [
        (listed.map(|_| ()), capabilities::FILES),
        (read.map(|_| ()), capabilities::FILES),
        (searched.map(|_| ()), capabilities::FILE_SEARCH),
    ] {
        match refused {
            Err(ClientError::CapabilityMissing { capability, .. }) => {
                assert_eq!(capability, expected);
            }
            other => panic!("expected a missing capability, got {other:?}"),
        }
    }
    let _: serde_json::Value = client
        .call("service.info", &())
        .await
        .expect("service.info");
    drop(client);
    let methods = timeout(Duration::from_secs(10), host)
        .await
        .expect("the stand-in ends")
        .expect("the stand-in task");
    assert_eq!(methods, ["service.info"]);
}

async fn connect_client(profile: &Profile) -> Client {
    Client::connect(
        profile,
        ConnectOptions::new(PeerInfo {
            name: "massorca-test-client".to_owned(),
            version: "0.0.0-test".to_owned(),
        }),
    )
    .await
    .expect("the client connects")
}

fn recorded_params() -> FileReadRecordedParams {
    FileReadRecordedParams {
        session: "chat-1".to_owned(),
        path: "/work/out.html".to_owned(),
    }
}

#[tokio::test]
async fn a_host_without_recorded_reads_is_refused_before_sending_and_told_to_update() {
    let home = tempfile::tempdir().expect("a temp home");
    let (profile, host) = old_host(home.path()).await;
    let client = connect_client(&profile).await;

    let read = client.file_read_recorded(&recorded_params()).await;
    assert!(
        matches!(read, Err(ClientError::HostTooOld { ref what }) if what == "file.read_recorded"),
        "expected the host to be too old, got {read:?}"
    );
    let message = read.expect_err("refused").to_string();
    assert!(message.contains("update the host"), "{message}");
    drop(client);
    let methods = timeout(Duration::from_secs(10), host)
        .await
        .expect("the stand-in ends")
        .expect("the stand-in task");
    assert!(methods.is_empty(), "nothing may be sent, got {methods:?}");
}

#[tokio::test]
async fn a_host_whose_build_lacks_the_method_is_told_to_update() {
    let home = tempfile::tempdir().expect("a temp home");
    let (profile, host) = host_offering(
        home.path(),
        &[capabilities::FILES, capabilities::FILES_RECORDED],
        true,
    )
    .await;
    let client = connect_client(&profile).await;

    let read = client.file_read_recorded(&recorded_params()).await;
    assert!(
        matches!(read, Err(ClientError::HostTooOld { .. })),
        "method.not_found must read as an old host, got {read:?}"
    );
    drop(client);
    let methods = timeout(Duration::from_secs(10), host)
        .await
        .expect("the stand-in ends")
        .expect("the stand-in task");
    assert_eq!(methods, ["file.read_recorded"]);
}
