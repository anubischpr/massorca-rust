//! Parent links between workspaces over the wire (decision 0202): `workspace.set_parent` sets and clears a link and
//! publishes `workspace.updated`; `workspace.list` lists the children of one workspace; a self-parent, a loop, an unknown
//! workspace and a request that names neither or both of `parent` and `no_parent` are refused and change nothing.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use massorca_protocol::methods::events::{
    ChangeEvent, TOPIC_WORKSPACE_REMOVED, TOPIC_WORKSPACE_UPDATED,
};
use massorca_protocol::methods::projects::{
    self, Project, ProjectAddParams, ProjectKind, ProjectRemoveParams,
};
use massorca_protocol::methods::workspaces::{
    self, LinkOrigin, Workspace, WorkspaceKind, WorkspaceList, WorkspaceListParams,
    WorkspaceParent, WorkspaceRef, WorkspaceRemoved, WorkspaceSetParentParams,
};
use massorca_protocol::{capabilities, codes};
use tokio::time::timeout;

use super::common::{connect, remote_code, start, stop, temp_home};
use super::workspaces::{add_repo_project, create_params, git_repo, next_event, remove_params};

fn selector(workspace: &str) -> WorkspaceRef {
    WorkspaceRef {
        workspace: workspace.to_owned(),
    }
}

fn set_parent(workspace: &str, parent: &str) -> WorkspaceSetParentParams {
    WorkspaceSetParentParams {
        workspace: workspace.to_owned(),
        parent: Some(parent.to_owned()),
        no_parent: false,
    }
}

fn clear_parent(workspace: &str) -> WorkspaceSetParentParams {
    WorkspaceSetParentParams {
        workspace: workspace.to_owned(),
        parent: None,
        no_parent: true,
    }
}

/// The names of the children of `parent`, sorted, so a test does not depend on the order of creation.
async fn children_of(client: &massorca_client::Client, parent: &str) -> Vec<String> {
    let list: WorkspaceList = client
        .call(
            workspaces::LIST,
            &WorkspaceListParams {
                project: None,
                include_archived: false,
                parent: Some(parent.to_owned()),
            },
        )
        .await
        .expect("list the children");
    let mut names: Vec<String> = list
        .workspaces
        .into_iter()
        .map(|workspace| workspace.name)
        .collect();
    names.sort();
    names
}

/// Registers `folder` as a folder project named after its directory.
async fn add_folder_project(client: &massorca_client::Client, folder: &Path) -> Project {
    std::fs::create_dir_all(folder).expect("create folder");
    client
        .call(
            projects::ADD,
            &ProjectAddParams {
                icon: None,
                path: folder.to_str().expect("utf-8").to_owned(),
                name: None,
                kind: Some(ProjectKind::Folder),
                workspaces_root: None,
            },
        )
        .await
        .expect("add folder project")
}

#[tokio::test]
async fn set_parent_links_a_child_publishes_it_and_clearing_removes_the_link() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    assert!(client.has_capability(capabilities::WORKSPACE_LINEAGE));
    let project = add_repo_project(&client, home.path(), &repo).await;
    let base: Workspace = client
        .call(workspaces::CREATE, &create_params(&project.name, "base"))
        .await
        .expect("create base");
    let kid: Workspace = client
        .call(workspaces::CREATE, &create_params(&project.name, "kid"))
        .await
        .expect("create kid");
    let mut events = client.subscribe_events().await.expect("subscribe");

    let linked: Workspace = client
        .call(workspaces::SET_PARENT, &set_parent("kid", "base"))
        .await
        .expect("link");

    let expected = WorkspaceParent {
        id: base.id.clone(),
        origin: LinkOrigin::Manual,
    };
    assert_eq!(linked.parent, Some(expected.clone()));
    let shown: Workspace = client
        .call(workspaces::SHOW, &selector("kid"))
        .await
        .expect("show");
    assert_eq!(shown.parent, Some(expected));
    assert_eq!(children_of(&client, "base").await, ["kid"]);
    assert_eq!(
        next_event(&mut events).await,
        ChangeEvent {
            topic: TOPIC_WORKSPACE_UPDATED.to_owned(),
            id: kid.id.clone()
        }
    );

    let cleared: Workspace = client
        .call(workspaces::SET_PARENT, &clear_parent("kid"))
        .await
        .expect("clear");

    assert_eq!(cleared.parent, None);
    assert!(children_of(&client, "base").await.is_empty());
    stop(running).await;
}

#[tokio::test]
async fn a_self_parent_a_loop_an_unknown_workspace_and_a_malformed_request_are_refused() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_repo_project(&client, home.path(), &repo).await;
    for name in ["a", "b", "c"] {
        let _: Workspace = client
            .call(workspaces::CREATE, &create_params(&project.name, name))
            .await
            .expect("create");
    }
    let _: Workspace = client
        .call(workspaces::SET_PARENT, &set_parent("b", "a"))
        .await
        .expect("b under a");
    let _: Workspace = client
        .call(workspaces::SET_PARENT, &set_parent("c", "b"))
        .await
        .expect("c under b");

    let self_parent = client
        .call::<_, Workspace>(workspaces::SET_PARENT, &set_parent("a", "a"))
        .await
        .expect_err("a self-parent is refused");
    assert_eq!(remote_code(&self_parent), codes::WORKSPACE_PARENT_CYCLE);
    let loop_refused = client
        .call::<_, Workspace>(workspaces::SET_PARENT, &set_parent("a", "c"))
        .await
        .expect_err("a loop is refused");
    assert_eq!(remote_code(&loop_refused), codes::WORKSPACE_PARENT_CYCLE);
    let unknown = client
        .call::<_, Workspace>(workspaces::SET_PARENT, &set_parent("a", "nowhere"))
        .await
        .expect_err("an unknown parent is refused");
    assert_eq!(remote_code(&unknown), codes::WORKSPACE_NOT_FOUND);
    let both = WorkspaceSetParentParams {
        workspace: "a".to_owned(),
        parent: Some("b".to_owned()),
        no_parent: true,
    };
    let both_refused = client
        .call::<_, Workspace>(workspaces::SET_PARENT, &both)
        .await
        .expect_err("parent and no_parent together are refused");
    assert_eq!(remote_code(&both_refused), codes::REQUEST_INVALID_PARAMS);
    let neither = WorkspaceSetParentParams {
        workspace: "a".to_owned(),
        parent: None,
        no_parent: false,
    };
    let neither_refused = client
        .call::<_, Workspace>(workspaces::SET_PARENT, &neither)
        .await
        .expect_err("neither is refused");
    assert_eq!(remote_code(&neither_refused), codes::REQUEST_INVALID_PARAMS);

    let a: Workspace = client
        .call(workspaces::SHOW, &selector("a"))
        .await
        .expect("show a");
    assert_eq!(a.parent, None, "a refused request changes nothing");
    assert_eq!(children_of(&client, "a").await, ["b"]);
    stop(running).await;
}

#[tokio::test]
async fn removing_a_parent_leaves_its_child_without_a_link() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_repo_project(&client, home.path(), &repo).await;
    for name in ["base", "kid"] {
        let _: Workspace = client
            .call(workspaces::CREATE, &create_params(&project.name, name))
            .await
            .expect("create");
    }
    let _: Workspace = client
        .call(workspaces::SET_PARENT, &set_parent("kid", "base"))
        .await
        .expect("link");

    let removed: WorkspaceRemoved = client
        .call(workspaces::REMOVE, &remove_params("base", false))
        .await
        .expect("remove the parent");

    assert_eq!(removed.workspace.name, "base");
    let kid: Workspace = client
        .call(workspaces::SHOW, &selector("kid"))
        .await
        .expect("the child stays");
    assert_eq!(kid.parent, None);
    stop(running).await;
}

#[tokio::test]
async fn a_folder_workspace_can_be_a_parent_and_a_child() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_repo_project(&client, home.path(), &repo).await;
    let folder = add_folder_project(&client, &home.path().join("notes")).await;
    for name in ["lead", "feature"] {
        let _: Workspace = client
            .call(workspaces::CREATE, &create_params(&project.name, name))
            .await
            .expect("create a worktree");
    }
    let notes: Workspace = client
        .call(workspaces::CREATE, &create_params(&folder.name, "main"))
        .await
        .expect("create the folder workspace");
    assert_eq!(notes.kind, WorkspaceKind::Folder);

    let under_folder: Workspace = client
        .call(workspaces::SET_PARENT, &set_parent("feature", "main"))
        .await
        .expect("a folder is a parent");
    assert_eq!(
        under_folder.parent.map(|parent| parent.id),
        Some(notes.id.clone())
    );
    let folder_under: Workspace = client
        .call(workspaces::SET_PARENT, &set_parent("main", "lead"))
        .await
        .expect("a folder is a child");
    assert_eq!(folder_under.kind, WorkspaceKind::Folder);
    assert_eq!(children_of(&client, "main").await, ["feature"]);
    stop(running).await;
}

#[tokio::test]
async fn removing_a_parent_publishes_workspace_updated_once_for_each_child_it_releases() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_repo_project(&client, home.path(), &repo).await;
    let mut ids = BTreeMap::new();
    for name in ["base", "first", "second", "other"] {
        let created: Workspace = client
            .call(workspaces::CREATE, &create_params(&project.name, name))
            .await
            .expect("create");
        ids.insert(name, created.id);
    }
    for child in ["first", "second"] {
        let _: Workspace = client
            .call(workspaces::SET_PARENT, &set_parent(child, "base"))
            .await
            .expect("link");
    }
    let mut events = client.subscribe_events().await.expect("subscribe");

    let _: WorkspaceRemoved = client
        .call(workspaces::REMOVE, &remove_params("base", false))
        .await
        .expect("remove the parent");

    // REMOVING and REMOVED for the parent, and one UPDATED for each child it released: four events, then nothing.
    let mut seen = Vec::new();
    for _ in 0..4 {
        seen.push(next_event(&mut events).await);
    }
    let stray = timeout(Duration::from_millis(500), events.next_as::<ChangeEvent>()).await;
    assert!(stray.is_err(), "an event beyond the four: {stray:?}");
    let mut updated: Vec<&str> = seen
        .iter()
        .filter(|event| event.topic == TOPIC_WORKSPACE_UPDATED)
        .map(|event| event.id.as_str())
        .collect();
    updated.sort_unstable();
    let mut children = [ids["first"].as_str(), ids["second"].as_str()];
    children.sort_unstable();
    assert_eq!(
        updated, children,
        "one UPDATED per child, none for the unrelated workspace"
    );
    assert!(
        seen.iter()
            .any(|event| event.topic == TOPIC_WORKSPACE_REMOVED && event.id == ids["base"])
    );
    stop(running).await;
}

#[tokio::test]
async fn forgetting_a_project_publishes_workspace_updated_for_the_children_it_releases() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_repo_project(&client, home.path(), &repo).await;
    let notes = add_folder_project(&client, &home.path().join("notes")).await;
    let _: Workspace = client
        .call(workspaces::CREATE, &create_params(&project.name, "base"))
        .await
        .expect("create base");
    let main: Workspace = client
        .call(workspaces::CREATE, &create_params(&notes.name, "main"))
        .await
        .expect("create main");
    let _: Workspace = client
        .call(workspaces::SET_PARENT, &set_parent("main", "base"))
        .await
        .expect("link");
    let mut events = client.subscribe_events().await.expect("subscribe");

    let _: Project = client
        .call(
            projects::REMOVE,
            &ProjectRemoveParams {
                project: project.name.clone(),
                forget_workspaces: true,
            },
        )
        .await
        .expect("forget the project");

    // The project, the workspace it forgot, and the child it released: three events, then nothing.
    let mut seen = Vec::new();
    for _ in 0..3 {
        seen.push(next_event(&mut events).await);
    }
    let stray = timeout(Duration::from_millis(500), events.next_as::<ChangeEvent>()).await;
    assert!(stray.is_err(), "an event beyond the three: {stray:?}");
    let updated: Vec<&str> = seen
        .iter()
        .filter(|event| event.topic == TOPIC_WORKSPACE_UPDATED)
        .map(|event| event.id.as_str())
        .collect();
    assert_eq!(updated, [main.id.as_str()]);
    stop(running).await;
}
