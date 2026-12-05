//! A host whose service predates archive, pin and parent links (decisions 0187 and 0202): it offers none of
//! `workspace-archive/1`, `workspace-pin/1` or `workspace-lineage/1`, so the archive, pin, archived-listing, parent and
//! children calls are refused on the client with `CapabilityMissing`, and no such request reaches the host.

use std::path::Path;
use std::time::Duration;

use interprocess::local_socket::ListenerOptions;
use interprocess::local_socket::traits::tokio::Listener as _;
use massorca_client::{Client, ClientError, ConnectOptions};
use massorca_profile::{Profile, ensure_dir, local_socket_name};
use massorca_protocol::methods::workspaces::{
    WorkspaceListParams, WorkspaceRef, WorkspaceSetParentParams, WorkspaceUpdateParams,
};
use massorca_protocol::{
    Frame, MAX_FRAME_LEN_LOCAL, Message, PROTOCOL_VERSION, PeerInfo, capabilities, read_frame,
    write_frame,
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

/// A service from before the workspace archive and pin capabilities. It answers every request and returns the methods
/// it was asked for.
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
            capabilities: vec![capabilities::SERVICE.to_owned()],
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

fn missing(error: ClientError) -> String {
    match error {
        ClientError::CapabilityMissing { capability, .. } => capability,
        other => panic!("expected a missing capability, got {other:?}"),
    }
}

fn selector(workspace: &str) -> WorkspaceRef {
    WorkspaceRef {
        workspace: workspace.to_owned(),
    }
}

#[tokio::test]
async fn a_host_without_archive_or_pin_refuses_those_calls_before_sending() {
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

    let archive = client.workspace_archive(&selector("feature")).await;
    assert_eq!(
        missing(archive.expect_err("refused")),
        capabilities::WORKSPACE_ARCHIVE
    );
    let unarchive = client.workspace_unarchive(&selector("feature")).await;
    assert_eq!(
        missing(unarchive.expect_err("refused")),
        capabilities::WORKSPACE_ARCHIVE
    );
    let listed = client
        .workspace_list(&WorkspaceListParams {
            project: None,
            include_archived: true,
            parent: None,
        })
        .await;
    assert_eq!(
        missing(listed.expect_err("refused")),
        capabilities::WORKSPACE_ARCHIVE
    );
    let pin = client.workspace_pin(&selector("feature")).await;
    assert_eq!(
        missing(pin.expect_err("refused")),
        capabilities::WORKSPACE_PIN
    );
    let unpin = client.workspace_unpin(&selector("feature")).await;
    assert_eq!(
        missing(unpin.expect_err("refused")),
        capabilities::WORKSPACE_PIN
    );
    let set_parent = client
        .workspace_set_parent(&WorkspaceSetParentParams {
            workspace: "feature".to_owned(),
            parent: Some("base".to_owned()),
            no_parent: false,
        })
        .await;
    assert_eq!(
        missing(set_parent.expect_err("refused")),
        capabilities::WORKSPACE_LINEAGE
    );
    let children = client
        .workspace_list(&WorkspaceListParams {
            project: None,
            include_archived: false,
            parent: Some("base".to_owned()),
        })
        .await;
    assert_eq!(
        missing(children.expect_err("refused")),
        capabilities::WORKSPACE_LINEAGE
    );
    let row_name = client
        .workspace_update(&WorkspaceUpdateParams {
            workspace: "feature".to_owned(),
            name: None,
            comment: None,
            row_name: Some("Billing fix".to_owned()),
        })
        .await;
    assert_eq!(
        missing(row_name.expect_err("refused")),
        capabilities::WORKSPACE_ROW_NAME
    );

    let _: serde_json::Value = client
        .call("service.info", &())
        .await
        .expect("service.info");
    drop(client);
    let methods = timeout(Duration::from_secs(10), host)
        .await
        .expect("the stand-in ends")
        .expect("the stand-in task");
    assert_eq!(
        methods,
        ["service.info"],
        "no archive, pin or parent request reached the host"
    );
}
