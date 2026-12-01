//! `workspace.create` with a `startup_agent` (decision 0175): the workspace is created first, the agent is started in it,
//! and a start that is refused leaves the workspace in place and says why. A request the service can refuse before it
//! creates anything creates nothing.

use std::path::Path;

use massorca_client::{Client, ClientError};
use massorca_protocol::codes;
use massorca_protocol::methods::agents::MAX_PROMPT_BYTES;
use massorca_protocol::methods::projects::{self, Project, ProjectAddParams, ProjectKind};
use massorca_protocol::methods::workspaces::{
    self, StartupAgentOutcome, Workspace, WorkspaceCreateParams, WorkspaceKind, WorkspaceList,
    WorkspaceListParams, WorkspaceRef, WorkspaceStartupAgent,
};

use super::common::{connect, remote_code, start, stop, temp_home};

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
        .expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_repo(dir: &Path) {
    std::fs::create_dir_all(dir).expect("create repository dir");
    git(dir, &["init", "-q"]);
    std::fs::write(dir.join("README.md"), "hello\n").expect("write readme");
    git(dir, &["add", "README.md"]);
    git(dir, &["commit", "-q", "-m", "initial"]);
}

/// Registers `dir` as a project of `kind` (a folder, or a git project detected from the directory). A git project's
/// worktrees go under `home`, never under the user's default workspaces root.
async fn add_project(
    client: &Client,
    home: &Path,
    dir: &Path,
    kind: Option<ProjectKind>,
) -> Project {
    let folder = matches!(kind, Some(ProjectKind::Folder));
    if folder {
        std::fs::create_dir_all(dir).expect("create the folder");
    }
    client
        .call(
            projects::ADD,
            &ProjectAddParams {
                icon: None,
                path: dir.to_str().expect("utf-8").to_owned(),
                name: None,
                kind,
                workspaces_root: (!folder)
                    .then(|| home.join("ws").to_str().expect("utf-8").to_owned()),
            },
        )
        .await
        .expect("the project is added")
}

fn create(
    project: &str,
    name: &str,
    agent: Option<WorkspaceStartupAgent>,
) -> WorkspaceCreateParams {
    WorkspaceCreateParams {
        in_place: false,
        project: project.to_owned(),
        name: name.to_owned(),
        branch: None,
        base: None,
        existing_branch: false,
        refresh_base: false,
        path: None,
        request_id: None,
        no_setup: true,
        unique_name: false,
        name_generated: false,
        startup_agent: agent,
    }
}

fn agent(kind: &str) -> WorkspaceStartupAgent {
    WorkspaceStartupAgent {
        kind: kind.to_owned(),
        prompt: None,
        chat: false,
        account: None,
        model: None,
        permission_mode: None,
        effort: None,
        fast: None,
    }
}

#[tokio::test]
async fn a_refused_start_keeps_the_workspace_and_says_why() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_project(
        &client,
        home.path(),
        &home.path().join("notes"),
        Some(ProjectKind::Folder),
    )
    .await;

    let created: Workspace = client
        .call(
            workspaces::CREATE,
            &create(&project.id, "notes-ws", Some(agent("no-such-kind"))),
        )
        .await
        .expect("the workspace is created even though its agent does not start");
    match &created.startup_agent {
        Some(StartupAgentOutcome::NotStarted { code, message }) => {
            assert_eq!(code, codes::AGENT_KIND_NOT_FOUND);
            assert!(message.contains("no-such-kind"), "{message}");
        }
        other => panic!("expected the start to be refused, got {other:?}"),
    }
    let shown: Workspace = client
        .call(
            workspaces::SHOW,
            &WorkspaceRef {
                workspace: created.id.clone(),
            },
        )
        .await
        .expect("the workspace still exists");
    assert_eq!(shown.name, "notes-ws");
    stop(running).await;
}

#[tokio::test]
async fn a_worktree_create_reports_its_startup_agent_as_well() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let repo = home.path().join("repo");
    git_repo(&repo);
    let project = add_project(&client, home.path(), &repo, None).await;

    let mut params = create(&project.id, "feat-ws", Some(agent("no-such-kind")));
    params.branch = Some("feat-ws".to_owned());
    let created: Workspace = client
        .call(workspaces::CREATE, &params)
        .await
        .expect("the worktree is created");
    assert_eq!(created.kind, WorkspaceKind::Worktree);
    assert!(
        matches!(
            created.startup_agent,
            Some(StartupAgentOutcome::NotStarted { .. })
        ),
        "{:?}",
        created.startup_agent
    );
    stop(running).await;
}

#[tokio::test]
async fn a_refused_request_creates_nothing() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_project(
        &client,
        home.path(),
        &home.path().join("notes"),
        Some(ProjectKind::Folder),
    )
    .await;

    let blank: Result<Workspace, ClientError> = client
        .call(
            workspaces::CREATE,
            &create(&project.id, "blank", Some(agent(""))),
        )
        .await;
    assert_eq!(
        remote_code(&blank.expect_err("a blank kind is refused")),
        codes::REQUEST_INVALID_PARAMS
    );

    let mut long = agent("no-such-kind");
    long.prompt = Some("x".repeat(MAX_PROMPT_BYTES + 1));
    let oversized: Result<Workspace, ClientError> = client
        .call(workspaces::CREATE, &create(&project.id, "long", Some(long)))
        .await;
    assert_eq!(
        remote_code(&oversized.expect_err("an oversized prompt is refused")),
        codes::AGENT_PROMPT_INVALID
    );

    let listed: WorkspaceList = client
        .call(
            workspaces::LIST,
            &WorkspaceListParams {
                project: None,
                include_archived: false,
                parent: None,
            },
        )
        .await
        .expect("the workspaces are listed");
    assert!(listed.workspaces.is_empty(), "{:?}", listed.workspaces);
    stop(running).await;
}

#[tokio::test]
async fn a_create_without_a_startup_agent_carries_no_startup_field() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_project(
        &client,
        home.path(),
        &home.path().join("notes"),
        Some(ProjectKind::Folder),
    )
    .await;

    let created: Workspace = client
        .call(workspaces::CREATE, &create(&project.id, "plain", None))
        .await
        .expect("the workspace is created");
    assert_eq!(created.startup_agent, None);
    let wire = serde_json::to_value(&created).expect("encodes");
    assert!(wire.get("startup_agent").is_none(), "{wire}");
    stop(running).await;
}
