//! The branch review of a session's workspace on a real service (SCM-07, A100). The bridge asks it when the list loads,
//! asks a workspace once more when a session first shows in it, and the store and the command keep the same answer.
//! The repository has no remote, so the service answers unsupported without reaching a provider. Throwaway profile only.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use massorca_desktop::model::hosted_review::ReviewGlyph;
use massorca_desktop::model::navigation::Mode;
use massorca_desktop::model::service_view::service_snapshot;
use massorca_desktop::model::sidebar::{SidebarContent, TreeRow, sidebar_content};
use massorca_desktop::service::{ServiceBridge, ServiceHandle, StoreState, connect_options};
use massorca_profile::Profile;
use massorca_protocol::methods::agents::AgentStartParams;
use massorca_protocol::methods::git::remotes::Provider;
use massorca_protocol::methods::hosted_review::HostedReviewForBranch;
use massorca_protocol::methods::projects::ProjectAddParams;
use massorca_protocol::methods::workspaces::{Workspace, WorkspaceCreateParams};
use massorca_server::{RunningService, Service, ServiceConfig};
use tempfile::TempDir;
use tokio::time::timeout;

/// A private home below a temporary folder, as sidebar_session_rows_bridge.rs makes it.
struct TempHome {
    _temp: TempDir,
    path: PathBuf,
}

fn temp_home() -> TempHome {
    let temp = tempfile::tempdir().expect("a temporary folder");
    let path = temp.path().join("home");
    massorca_profile::create_home(&path).expect("a private home");
    TempHome { _temp: temp, path }
}

const WAIT: Duration = Duration::from_secs(30);

fn profile(home: &Path) -> Profile {
    Profile::resolve_with(Some(home.to_path_buf()), Some("default".to_owned()), |_| {
        None
    })
    .expect("the profile resolves")
}

async fn start_service(home: &Path) -> RunningService {
    Service::start(ServiceConfig {
        profile: profile(home),
        server_name: "massorca-test".to_owned(),
        server_version: "0.0.0-test".to_owned(),
    })
    .await
    .expect("the service starts")
}

async fn stop_service(running: RunningService) {
    running.shutdown_handle().shutdown();
    timeout(WAIT, running.wait())
        .await
        .expect("the service stops in time")
        .expect("the service stops cleanly");
}

fn git(dir: &Path, args: &[&str]) {
    let output = massorca_process::command("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A repository with one commit and no remote, so its branch review is unsupported.
fn repo(dir: &Path) {
    std::fs::create_dir_all(dir).expect("the repository directory");
    git(dir, &["init", "-q"]);
    std::fs::write(dir.join("README.md"), "hello\n").expect("a readme");
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "initial"]);
}

/// Declares kind `fake`, which runs the platform shell (see agent_bridge.rs).
fn declare_fake_kind(home: &Path) {
    let dir = profile(home).dir().join("agents").join("kinds");
    std::fs::create_dir_all(&dir).expect("the kinds folder");
    let program = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    let kind = format!(r#"{{"id":"fake","name":"Fake agent","program":["{program}"]}}"#);
    std::fs::write(dir.join("fake.json"), kind).expect("the kind file");
}

async fn wait_connected(handle: &ServiceHandle) {
    timeout(WAIT, async {
        while !handle.connection().is_connected() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the service connects");
}

async fn add_workspace(handle: &ServiceHandle, repo_dir: &Path) -> Workspace {
    let project = handle
        .add_project(ProjectAddParams {
            path: repo_dir.display().to_string(),
            name: Some("demo".to_owned()),
            workspaces_root: repo_dir
                .parent()
                .map(|parent| parent.join("demo-worktrees").display().to_string()),
            ..base_project_add_params()
        })
        .await
        .expect("the project is added");
    handle
        .create_workspace(WorkspaceCreateParams {
            startup_agent: None,
            in_place: false,
            project: project.id,
            ..base_workspace_create_params()
        })
        .await
        .expect("the workspace is created")
}

async fn start_fake(handle: &ServiceHandle, workspace: &str) {
    handle
        .agent_start(AgentStartParams {
            account: None,
            workspace: Some(workspace.to_owned()),
            env: BTreeMap::new(),
            cols: Some(100),
            rows: Some(30),
            ..base_agent_start_params()
        })
        .await
        .expect("the session starts");
}

fn tree_of(state: &StoreState) -> Vec<TreeRow> {
    let snapshot = service_snapshot(state, Instant::now());
    let SidebarContent::Workspaces { tree, .. } = sidebar_content(&snapshot, Mode::Workspaces)
    else {
        panic!("workspaces content expected");
    };
    tree
}

/// The glyph of each session row in the tree, in tree order.
fn session_glyphs(tree: &[TreeRow]) -> Vec<Option<ReviewGlyph>> {
    tree.iter()
        .filter_map(|row| match row {
            TreeRow::Session { review, .. } => Some(review.clone()),
            _ => None,
        })
        .collect()
}

/// What the service answers for a repository without a remote: unsupported, with no provider.
fn unsupported() -> HostedReviewForBranch {
    HostedReviewForBranch::Unsupported {
        provider: Provider::Unknown,
    }
}

#[tokio::test]
async fn a_connect_asks_the_review_of_each_session_branch_and_the_command_gives_the_same_answer() {
    let home = temp_home();
    let repo_dir = home.path.with_file_name("repo");
    repo(&repo_dir);
    declare_fake_kind(&home.path);
    let service = start_service(&home.path).await;

    // A first connection creates the workspace and starts its session; the second one lists that session on connect.
    let first = ServiceBridge::start(profile(&home.path), connect_options(None))
        .expect("the bridge starts");
    let first_handle = first.handle();
    wait_connected(&first_handle).await;
    let workspace = add_workspace(&first_handle, &repo_dir).await;
    start_fake(&first_handle, &workspace.id).await;
    drop(first);

    let mut bridge = ServiceBridge::start(profile(&home.path), connect_options(None))
        .expect("the bridge starts");
    let handle = bridge.handle();
    let mut updates = bridge.take_updates().expect("the updates are there");
    let mut state = StoreState::default();
    timeout(WAIT, async {
        while !(state.hosted_review_offered && state.hosted_reviews.contains_key(&workspace.id)) {
            let update = updates.recv().await.expect("the bridge is alive");
            state.apply(update, Instant::now());
        }
    })
    .await
    .expect("the review of the session's branch answers on the load");

    assert_eq!(
        state
            .hosted_reviews
            .get(&workspace.id)
            .map(|read| &read.answer),
        Some(&unsupported())
    );
    assert_eq!(session_glyphs(&tree_of(&state)), vec![None]);
    assert_eq!(
        handle
            .hosted_review_for_branch(workspace.id.clone())
            .await
            .expect("the command answers for a known workspace"),
        unsupported()
    );
    assert!(
        handle
            .hosted_review_for_branch("no-such-workspace".to_owned())
            .await
            .is_err(),
        "an unknown workspace has no branch to ask about"
    );

    drop(bridge);
    stop_service(service).await;
}

#[tokio::test]
async fn a_session_started_after_the_connect_gets_its_branch_review() {
    let home = temp_home();
    let repo_dir = home.path.with_file_name("repo");
    repo(&repo_dir);
    declare_fake_kind(&home.path);
    let service = start_service(&home.path).await;

    let mut bridge = ServiceBridge::start(profile(&home.path), connect_options(None))
        .expect("the bridge starts");
    let handle = bridge.handle();
    let mut updates = bridge.take_updates().expect("the updates are there");
    wait_connected(&handle).await;
    let workspace = add_workspace(&handle, &repo_dir).await;
    start_fake(&handle, &workspace.id).await;

    // Its start reaches the store as an agent change, and that asks the review of its workspace the first time.
    let mut state = StoreState::default();
    timeout(WAIT, async {
        while !state.hosted_reviews.contains_key(&workspace.id) {
            let update = updates.recv().await.expect("the bridge is alive");
            state.apply(update, Instant::now());
        }
    })
    .await
    .expect("the review of the new session's branch answers");

    assert_eq!(
        state
            .hosted_reviews
            .get(&workspace.id)
            .map(|read| &read.answer),
        Some(&unsupported())
    );

    drop(bridge);
    stop_service(service).await;
}

fn base_agent_start_params() -> AgentStartParams {
    AgentStartParams {
        account: None,
        workspace: None,
        kind: "fake".to_owned(),
        prompt: None,
        args: Vec::new(),
        env: Default::default(),
        read_only: false,
        title: None,
        cols: None,
        rows: None,
        request_id: None,
        permission_mode: None,
        model: None,
        effort: None,
        fast: None,
    }
}

/// Every `WorkspaceCreateParams` field at its usual value; tests override the fields they vary.
fn base_workspace_create_params() -> WorkspaceCreateParams {
    WorkspaceCreateParams {
        startup_agent: None,
        project: String::new(),
        name: "main".to_owned(),
        branch: None,
        base: None,
        existing_branch: false,
        refresh_base: false,
        path: None,
        request_id: None,
        no_setup: false,
        unique_name: false,
        name_generated: false,
        in_place: false,
    }
}

/// Every `ProjectAddParams` field at its usual value; tests override the fields they vary.
fn base_project_add_params() -> ProjectAddParams {
    ProjectAddParams {
        path: String::new(),
        name: None,
        kind: None,
        workspaces_root: None,
        icon: None,
    }
}
