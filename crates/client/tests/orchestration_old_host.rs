//! A host whose service predates orchestration Runs (decision 0190, CLI-03): it offers no `orchestration/1`, so every
//! orchestration call is refused on the client with `CapabilityMissing`, and no orchestration request reaches the host.

use std::path::Path;
use std::time::Duration;

use interprocess::local_socket::ListenerOptions;
use interprocess::local_socket::traits::tokio::Listener as _;
use massorca_client::{Client, ClientError, ConnectOptions};
use massorca_profile::{Profile, ensure_dir, local_socket_name};
use massorca_protocol::methods::orchestration::{
    RequestShowParams, ResetParams, ResetScope, RunCreateParams, RunTaskStatus, RunTaskUpdateParams,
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

/// A service from before `orchestration/1`. It answers every request and returns the methods it was asked for.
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

#[tokio::test]
async fn a_host_without_orchestration_refuses_every_call_before_sending() {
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

    let create = client
        .orchestration_run_create(&RunCreateParams::default())
        .await;
    assert_eq!(
        missing(create.expect_err("refused")),
        capabilities::ORCHESTRATION
    );
    let update = RunTaskUpdateParams {
        task: "t".to_owned(),
        status: RunTaskStatus::Ready,
        request_id: Some("r".to_owned()),
    };
    let update = client.orchestration_task_update(&update).await;
    assert_eq!(
        missing(update.expect_err("refused")),
        capabilities::ORCHESTRATION
    );
    let reset = ResetParams {
        scope: ResetScope::All,
        request_id: None,
    };
    let reset = client.orchestration_reset(&reset).await;
    assert_eq!(
        missing(reset.expect_err("refused")),
        capabilities::ORCHESTRATION
    );
    let show = RequestShowParams {
        request_id: "r".to_owned(),
    };
    let show = client.orchestration_request_show(&show).await;
    assert_eq!(
        missing(show.expect_err("refused")),
        capabilities::ORCHESTRATION
    );
    assert_eq!(
        missing(client.orchestration_run_list().await.expect_err("refused")),
        capabilities::ORCHESTRATION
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
        "no orchestration request reached the host"
    );
}
