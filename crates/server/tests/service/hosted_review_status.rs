//! `hosted_review.provider_status` over the wire (decision 0188). These tests never reach `gh` or `glab`.
// A server test that reaches the tools belongs in the CLI tests: only a separate service process can set MASSORCA_GH and MASSORCA_GLAB safely.

use massorca_protocol::methods::hosted_review::{self, HostedReviewProviderStatusParams};
use massorca_protocol::{capabilities, codes};
use serde_json::Value;

use super::common::{connect, remote_code, start, stop, temp_home};

#[tokio::test]
async fn the_service_offers_the_status_capability() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    assert!(client.has_capability(capabilities::HOSTED_REVIEW_STATUS));

    drop(client);
    stop(running).await;
}

#[tokio::test]
async fn an_unknown_workspace_is_refused_before_any_tool_runs() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    let error = client
        .call::<_, Value>(
            hosted_review::PROVIDER_STATUS,
            &HostedReviewProviderStatusParams {
                workspace: Some("no-such-workspace".to_owned()),
            },
        )
        .await
        .expect_err("no such workspace");

    assert_eq!(remote_code(&error), codes::WORKSPACE_NOT_FOUND);
    drop(client);
    stop(running).await;
}
