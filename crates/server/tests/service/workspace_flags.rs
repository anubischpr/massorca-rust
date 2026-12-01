//! Archive and pin of workspaces over the wire (decision 0187): an archived workspace is left out of `workspace.list`
//! until the listing asks for archived ones, and a pin is stored and orders nothing.

use massorca_protocol::codes;
use massorca_protocol::methods::workspaces::{
    self, Workspace, WorkspaceList, WorkspaceListParams, WorkspaceRef,
};

use super::common::{connect, remote_code, start, stop, temp_home};
use super::workspaces::{add_repo_project, create_params, git_repo};

fn selector(workspace: &str) -> WorkspaceRef {
    WorkspaceRef {
        workspace: workspace.to_owned(),
    }
}

/// The workspaces of `project`, with the archived ones when `include_archived` asks for them.
async fn listed(
    client: &massorca_client::Client,
    project: &str,
    include_archived: bool,
) -> Vec<Workspace> {
    let list: WorkspaceList = client
        .call(
            workspaces::LIST,
            &WorkspaceListParams {
                project: Some(project.to_owned()),
                include_archived,
                parent: None,
            },
        )
        .await
        .expect("list");
    list.workspaces
}

/// The names of `workspaces`, sorted, so a test does not depend on the order of creation.
fn sorted_names(workspaces: &[Workspace]) -> Vec<&str> {
    let mut names: Vec<&str> = workspaces
        .iter()
        .map(|workspace| workspace.name.as_str())
        .collect();
    names.sort_unstable();
    names
}

#[tokio::test(flavor = "multi_thread")]
async fn archive_hides_a_workspace_until_the_listing_asks_for_archived_ones() {
    let home = temp_home();
    let repo = home.path().join("app");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_repo_project(&client, home.path(), &repo).await;
    for name in ["kept", "old"] {
        let _: Workspace = client
            .call(workspaces::CREATE, &create_params(&project.name, name))
            .await
            .expect("create");
    }

    let archived: Workspace = client
        .call(workspaces::ARCHIVE, &selector("old"))
        .await
        .expect("archive");
    assert!(archived.archived);
    assert!(!archived.pinned);
    let plain = listed(&client, &project.id, false).await;
    assert_eq!(sorted_names(&plain), ["kept"]);
    let everything = listed(&client, &project.id, true).await;
    assert_eq!(sorted_names(&everything), ["kept", "old"]);
    let shown: Workspace = client
        .call(workspaces::SHOW, &selector("old"))
        .await
        .expect("show an archived workspace");
    assert!(shown.archived);

    let unarchived: Workspace = client
        .call(workspaces::UNARCHIVE, &selector("old"))
        .await
        .expect("unarchive");
    assert!(!unarchived.archived);
    let back = listed(&client, &project.id, false).await;
    assert_eq!(sorted_names(&back), ["kept", "old"]);
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pin_and_unpin_set_the_pin_flag_and_nothing_else() {
    let home = temp_home();
    let repo = home.path().join("app");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_repo_project(&client, home.path(), &repo).await;
    let created: Workspace = client
        .call(workspaces::CREATE, &create_params(&project.name, "feature"))
        .await
        .expect("create");

    let pinned: Workspace = client
        .call(workspaces::PIN, &selector("feature"))
        .await
        .expect("pin");
    assert!(pinned.pinned);
    assert!(!pinned.archived);
    assert_eq!(pinned.id, created.id);
    let listing = listed(&client, &project.id, false).await;
    assert_eq!(listing.len(), 1);
    assert!(listing[0].pinned);

    let unpinned: Workspace = client
        .call(workspaces::UNPIN, &selector("feature"))
        .await
        .expect("unpin");
    assert!(!unpinned.pinned);
    assert_eq!(
        unpinned,
        Workspace {
            pinned: false,
            ..pinned.clone()
        }
    );
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn repeating_an_archive_succeeds_and_changes_nothing() {
    let home = temp_home();
    let repo = home.path().join("app");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_repo_project(&client, home.path(), &repo).await;
    let _: Workspace = client
        .call(workspaces::CREATE, &create_params(&project.name, "feature"))
        .await
        .expect("create");

    let first: Workspace = client
        .call(workspaces::ARCHIVE, &selector("feature"))
        .await
        .expect("archive");
    let again: Workspace = client
        .call(workspaces::ARCHIVE, &selector("feature"))
        .await
        .expect("archive again");
    assert!(again.archived);
    assert_eq!(again, first);
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_flag_method_refuses_an_unknown_workspace() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    for method in [
        workspaces::ARCHIVE,
        workspaces::UNARCHIVE,
        workspaces::PIN,
        workspaces::UNPIN,
    ] {
        let refused = client
            .call::<_, Workspace>(method, &selector("no-such-workspace"))
            .await
            .expect_err("an unknown workspace");
        assert_eq!(
            remote_code(&refused),
            codes::WORKSPACE_NOT_FOUND,
            "{method}"
        );
    }
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_workspace_keeps_its_wire_shape_in_the_listing() {
    let home = temp_home();
    let repo = home.path().join("app");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_repo_project(&client, home.path(), &repo).await;
    let _: Workspace = client
        .call(workspaces::CREATE, &create_params(&project.name, "plain"))
        .await
        .expect("create");

    let list: WorkspaceList = client
        .call(
            workspaces::LIST,
            &WorkspaceListParams {
                project: None,
                include_archived: false,
                parent: None,
            },
        )
        .await
        .expect("list");
    let wire = serde_json::to_value(&list.workspaces[0]).expect("serializes");
    assert!(wire.get("archived").is_none(), "{wire}");
    assert!(wire.get("pinned").is_none(), "{wire}");
    stop(running).await;
}
