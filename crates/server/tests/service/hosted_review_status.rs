//! `hosted_review.provider_status` over the wire (decision 0188). The shared setup points the service at missing `gh`
//! and `glab` programs, so the real tools are never reached; the CLI tests run fake ones in a separate service process.

use massorca_protocol::methods::git::remotes::Provider;
use massorca_protocol::methods::hosted_review::{
    self, HostedReviewProgram, HostedReviewProviderStatusParams,
};
use massorca_protocol::{capabilities, codes};
use serde_json::Value;

use super::common::{connect, remote_code, start, stop, temp_home};
use super::git_fixture::GitService;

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

/// A folder workspace has no remote, so the rows keep the default order instead of refusing. The shared service setup
/// points `MASSORCA_GH` and `MASSORCA_GLAB` at missing programs, so both rows are `missing`.
#[tokio::test]
async fn a_folder_workspace_answers_in_the_default_order() {
    let service = GitService::start().await;
    let folder = service.folder_workspace().await;

    let list = service
        .client
        .hosted_review_provider_status(&HostedReviewProviderStatusParams {
            workspace: Some(folder.id.clone()),
        })
        .await
        .expect("a folder workspace answers");

    let providers: Vec<Provider> = list.providers.iter().map(|row| row.provider).collect();
    assert_eq!(providers, [Provider::Github, Provider::Gitlab]);
    for row in &list.providers {
        assert_eq!(row.program, HostedReviewProgram::Missing, "{row:?}");
    }
    service.stop().await;
}
