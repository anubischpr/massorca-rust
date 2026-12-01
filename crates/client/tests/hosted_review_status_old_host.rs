//! A host whose service predates the provider sign-in status (decision 0188) and the request budget (decision 0189): it
//! offers neither `hosted-review-status/1` nor `hosted-review-pacing/1`, so both calls are refused on the client with
//! `CapabilityMissing`, and neither request reaches the host.

use std::path::Path;
use std::time::Duration;

use interprocess::local_socket::ListenerOptions;
use interprocess::local_socket::traits::tokio::Listener as _;
use massorca_client::{Client, ClientError, ConnectOptions};
use massorca_profile::{Profile, ensure_dir, local_socket_name};
use massorca_protocol::methods::hosted_review::{
    HostedReviewProviderStatusParams, HostedReviewRateLimitParams, HostedReviewWorkspaceParams,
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

/// A service with `hosted-review/1` but not `hosted-review-status/1`. It answers every request and returns the methods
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
            capabilities: vec![
                capabilities::SERVICE.to_owned(),
                capabilities::HOSTED_REVIEW.to_owned(),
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

#[tokio::test]
async fn a_host_without_the_status_capability_refuses_the_call_before_sending() {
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

    let refused = client
        .hosted_review_provider_status(&HostedReviewProviderStatusParams::default())
        .await
        .expect_err("refused");
    match refused {
        ClientError::CapabilityMissing { capability, .. } => {
            assert_eq!(capability, capabilities::HOSTED_REVIEW_STATUS);
        }
        other => panic!("expected a missing capability, got {other:?}"),
    }
    let refused = client
        .hosted_review_rate_limit(&HostedReviewRateLimitParams::default())
        .await
        .expect_err("refused");
    match refused {
        ClientError::CapabilityMissing { capability, .. } => {
            assert_eq!(capability, capabilities::HOSTED_REVIEW_PACING);
        }
        other => panic!("expected a missing capability, got {other:?}"),
    }
    let refused = client
        .hosted_review_refresh_now(&HostedReviewWorkspaceParams {
            workspace: "ws-1".to_owned(),
        })
        .await
        .expect_err("refused");
    match refused {
        ClientError::CapabilityMissing { capability, .. } => {
            assert_eq!(capability, capabilities::HOSTED_REVIEW_REFRESH);
        }
        other => panic!("expected a missing capability, got {other:?}"),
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
    assert_eq!(
        methods,
        ["service.info"],
        "no status or budget request reached the host"
    );
}
