//! Integration tests for `agent.launch` (capability `agent-launch/1`, decision 0250):
//! workspace lookup/creation, mode resolution with non-silent fallback, delivery receipts,
//! `request_id` idempotency, and run-identity scoping (`permission.run_scope`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use massorca_client::{Client, ClientError, ConnectOptions};
use massorca_profile::Profile;
use massorca_protocol::methods::agents::{
    AgentLaunchParams, AgentLaunchReceipt, LaunchDeliveryStatus, LaunchMode, LaunchPlacementKind,
    LaunchWorkspaceCreate, RunAuth,
};
use massorca_protocol::methods::chat::RunType;
use massorca_protocol::methods::projects::{self, Project, ProjectAddParams, ProjectKind};
use massorca_protocol::methods::workspaces::{self, WorkspaceList, WorkspaceListParams};
use massorca_protocol::{PeerInfo, capabilities, codes};
use massorca_server::{RunningService, Service, ServiceConfig};
use serde_json::json;
use tempfile::TempDir;
use tokio::time::timeout;

const REPLY_WAIT: Duration = Duration::from_secs(30);
const SERVER_NAME: &str = "massorca-test";
const SERVER_VERSION: &str = "0.0.0-test";

struct TempHome {
    _temp: TempDir,
    path: PathBuf,
}

impl TempHome {
    fn path(&self) -> &Path {
        &self.path
    }
}

fn temp_home() -> TempHome {
    let temp = tempfile::tempdir().expect("temp dir");
    let path = temp.path().join("home");
    massorca_profile::create_home(&path).expect("private home");
    TempHome { _temp: temp, path }
}

fn profile(home: &Path, name: &str) -> Profile {
    Profile::resolve_with(Some(home.to_path_buf()), Some(name.to_owned()), |_| None)
        .expect("profile resolves")
}

async fn start(home: &Path, name: &str) -> RunningService {
    Service::start(ServiceConfig {
        profile: profile(home, name),
        server_name: SERVER_NAME.to_owned(),
        server_version: SERVER_VERSION.to_owned(),
    })
    .await
    .expect("service starts")
}

async fn stop(running: RunningService) {
    running.shutdown_handle().shutdown();
    timeout(REPLY_WAIT, running.wait())
        .await
        .expect("service stops in time")
        .expect("service stops cleanly");
}

async fn connect(home: &Path, name: &str) -> Client {
    timeout(
        REPLY_WAIT,
        Client::connect(
            &profile(home, name),
            ConnectOptions::new(PeerInfo {
                name: "agent-launch-test".to_owned(),
                version: "0.0.0-test".to_owned(),
            }),
        ),
    )
    .await
    .expect("connect in time")
    .expect("client connects")
}

fn remote_code(error: &ClientError) -> &str {
    match error {
        ClientError::Remote(error) => &error.code,
        other => panic!("expected remote error, got {other:?}"),
    }
}

fn write_tiny_kind(home: &Path, profile_name: &str) {
    let profile = profile(home, profile_name);
    let kinds_dir = profile.dir().join("agents").join("kinds");
    std::fs::create_dir_all(&kinds_dir).expect("kinds dir");
    let script_path = if cfg!(windows) {
        let p = home.join("tiny-agent.cmd");
        std::fs::write(&p, "@echo off\r\necho tiny-agent-ready\r\n").expect("write cmd fixture");
        p
    } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let p = home.join("tiny-agent.sh");
            std::fs::write(&p, "#!/bin/sh\necho tiny-agent-ready\n").expect("write sh fixture");
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755))
                .expect("chmod sh fixture");
            p
        }
        #[cfg(not(unix))]
        unreachable!()
    };
    let kind = json!({
        "id": "tiny",
        "name": "Tiny Agent",
        "program": [script_path.to_string_lossy()],
        "prompt": { "mode": "argv" }
    });
    std::fs::write(kinds_dir.join("tiny.json"), kind.to_string()).expect("write tiny.json");
}

async fn add_folder_project(client: &Client, dir: &Path) -> Project {
    std::fs::create_dir_all(dir).expect("create folder");
    client
        .call(
            projects::ADD,
            &ProjectAddParams {
                icon: None,
                path: dir.to_string_lossy().into_owned(),
                name: None,
                kind: Some(ProjectKind::Folder),
                workspaces_root: None,
            },
        )
        .await
        .expect("project added")
}

#[tokio::test]
async fn agent_launch_capability_is_offered_and_invalid_requests_create_no_workspace() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    assert!(client.has_capability(capabilities::AGENT_LAUNCH));

    let project = add_folder_project(&client, &home.path().join("notes")).await;

    let missing_kind = client
        .agent_launch(&AgentLaunchParams {
            kind: "no-such-kind".to_owned(),
            project: Some(project.id.clone()),
            create_workspace: Some(LaunchWorkspaceCreate {
                name: Some("orphan-check".to_owned()),
                ..Default::default()
            }),
            ..Default::default()
        })
        .await
        .expect_err("unknown kind is refused before creating a workspace");
    assert_eq!(remote_code(&missing_kind), codes::AGENT_KIND_NOT_FOUND);

    let chat_with_cols = client
        .agent_launch(&AgentLaunchParams {
            kind: "claude".to_owned(),
            project: Some(project.id.clone()),
            mode: LaunchMode::Chat,
            cols: Some(80),
            ..Default::default()
        })
        .await
        .expect_err("chat without fallback rejects terminal-only cols");
    assert_eq!(remote_code(&chat_with_cols), codes::REQUEST_INVALID_PARAMS);

    let listed: WorkspaceList = client
        .call(
            workspaces::LIST,
            &WorkspaceListParams {
                project: Some(project.id),
                include_archived: true,
                parent: None,
            },
        )
        .await
        .expect("list workspaces");
    assert!(
        listed.workspaces.is_empty(),
        "refused launches must leave no workspace behind: {listed:?}"
    );
    stop(running).await;
}

#[tokio::test]
async fn agent_launch_creates_reuses_falls_back_and_replays() {
    let home = temp_home();
    write_tiny_kind(home.path(), "default");
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_folder_project(&client, &home.path().join("notes")).await;

    // 1. Auto mode falls back to terminal when kind has no chat support, and creates workspace.
    let first = client
        .agent_launch(&AgentLaunchParams {
            kind: "tiny".to_owned(),
            project: Some(project.id.clone()),
            create_workspace: Some(LaunchWorkspaceCreate {
                name: Some("ws-one".to_owned()),
                ..Default::default()
            }),
            mode: LaunchMode::Auto,
            prompt: Some("hello tiny".to_owned()),
            request_id: Some("req-1".to_owned()),
            ..Default::default()
        })
        .await
        .expect("auto launch falls back cleanly");
    assert_eq!(first.placement.kind, LaunchPlacementKind::Created);
    assert_eq!(first.placement.workspace_name, "ws-one");
    assert_eq!(
        first.placement.project_id.as_deref(),
        Some(project.id.as_str())
    );
    assert!(!first.placement.reused);
    assert_eq!(first.mode.preferred, LaunchMode::Auto);
    assert_eq!(first.mode.actual, RunType::Terminal);
    assert!(first.mode.fallback);
    assert_eq!(first.mode.reason_code.as_deref(), Some("chat_unsupported"));
    assert_eq!(
        first.delivery.status,
        LaunchDeliveryStatus::HandedToTerminal
    );
    assert_eq!(first.delivery.bytes, Some(10));
    assert!(!first.replayed);
    assert!(!first.warnings.is_empty());

    // 2. Replay with the same request_id returns the original session without resending prompt.
    let replayed = client
        .agent_launch(&AgentLaunchParams {
            kind: "tiny".to_owned(),
            project: Some(project.id.clone()),
            mode: LaunchMode::Auto,
            prompt: Some("hello tiny".to_owned()),
            request_id: Some("req-1".to_owned()),
            ..Default::default()
        })
        .await
        .expect("replay succeeds");
    assert!(replayed.replayed);
    assert_eq!(replayed.session.id, first.session.id);
    assert_eq!(replayed.placement.kind, LaunchPlacementKind::Created);
    assert!(replayed.placement.reused);
    assert_eq!(replayed.delivery.status, LaunchDeliveryStatus::Unconfirmed);

    // 3. Strict chat mode without fallback fails with agent.chat_unsupported.
    let strict_chat = client
        .agent_launch(&AgentLaunchParams {
            kind: "tiny".to_owned(),
            workspace: Some(first.placement.workspace_id.clone()),
            mode: LaunchMode::Chat,
            fallback: false,
            read_only: true,
            ..Default::default()
        })
        .await
        .expect_err("strict chat fails on terminal-only kind");
    assert_eq!(remote_code(&strict_chat), codes::AGENT_CHAT_UNSUPPORTED);

    // 4. Find-or-create with create_if_missing reuses existing workspace by name in project.
    let reused = client
        .agent_launch(&AgentLaunchParams {
            kind: "tiny".to_owned(),
            project: Some(project.id.clone()),
            workspace: Some("ws-one".to_owned()),
            create_if_missing: true,
            read_only: true,
            ..Default::default()
        })
        .await
        .expect("existing workspace matched in project");
    assert_eq!(reused.placement.kind, LaunchPlacementKind::Existing);
    assert!(reused.placement.reused);
    assert_eq!(reused.placement.workspace_id, first.placement.workspace_id);

    let _ = client.agent_stop(&first.session.id, true).await;
    let _ = client.agent_stop(&reused.session.id, true).await;
    stop(running).await;
}

#[tokio::test]
async fn agent_launch_enforces_run_scope_when_called_with_run_auth() {
    let home = temp_home();
    write_tiny_kind(home.path(), "default");
    let running = start(home.path(), "default").await;
    let owner = connect(home.path(), "default").await;

    let proj1 = add_folder_project(&owner, &home.path().join("proj-1")).await;
    let proj2 = add_folder_project(&owner, &home.path().join("proj-2")).await;
    let ws1: massorca_protocol::methods::workspaces::Workspace = owner
        .call(
            workspaces::CREATE,
            &massorca_protocol::methods::workspaces::WorkspaceCreateParams {
                project: proj1.id.clone(),
                name: "ws-1".to_owned(),
                branch: None,
                base: None,
                existing_branch: false,
                refresh_base: false,
                path: None,
                request_id: None,
                no_setup: true,
                unique_name: false,
                name_generated: false,
                in_place: false,
                startup_agent: None,
            },
        )
        .await
        .expect("ws-1 created");
    let ws2: massorca_protocol::methods::workspaces::Workspace = owner
        .call(
            workspaces::CREATE,
            &massorca_protocol::methods::workspaces::WorkspaceCreateParams {
                project: proj2.id.clone(),
                name: "ws-2".to_owned(),
                branch: None,
                base: None,
                existing_branch: false,
                refresh_base: false,
                path: None,
                request_id: None,
                no_setup: true,
                unique_name: false,
                name_generated: false,
                in_place: false,
                startup_agent: None,
            },
        )
        .await
        .expect("ws-2 created");

    // Seed a live session with a known run token directly via core-agents? Wait: we only have `running` service,
    // so let's verify run_guard + RunAuth by starting a run that has a hook token in the profile run dir, or
    // starting a normal session and checking `run_guard` refusal when another run calls `agent.launch`.
    // In `core-agents`, `paths::run_dir(profile_dir, session_id)/hook-token` holds the live run's token.
    let parent: AgentLaunchReceipt = owner
        .agent_launch(&AgentLaunchParams {
            kind: "tiny".to_owned(),
            workspace: Some(ws1.id.clone()),
            ..Default::default()
        })
        .await
        .expect("parent starts");
    let token_path = profile(home.path(), "default")
        .dir()
        .join("agents")
        .join("runs")
        .join(&parent.session.id)
        .join("hook-token");
    let token = std::fs::read_to_string(&token_path).expect("hook token exists while live");

    let mut run_options = ConnectOptions::new(PeerInfo {
        name: "run-client".to_owned(),
        version: "0.0.0-test".to_owned(),
    });
    run_options.auth = Some(RunAuth::new(&parent.session.id, token.trim()).to_auth());
    let run_client = Client::connect(&profile(home.path(), "default"), run_options)
        .await
        .expect("run connects");

    // Inside project 1: allowed, and vault secrets are withheld.
    let sibling_dir = home.path().join("proj-1-sibling");
    std::fs::create_dir_all(&sibling_dir).expect("sibling dir");
    let in_scope = run_client
        .agent_launch(&AgentLaunchParams {
            kind: "tiny".to_owned(),
            project: Some(proj1.id.clone()),
            create_workspace: Some(LaunchWorkspaceCreate {
                name: Some("ws-sibling".to_owned()),
                path: Some(sibling_dir.to_string_lossy().into_owned()),
                ..Default::default()
            }),
            read_only: true,
            ..Default::default()
        })
        .await
        .expect("in-project launch from run succeeds");
    assert_eq!(in_scope.placement.kind, LaunchPlacementKind::Created);
    assert!(in_scope.session.secrets_withheld.is_some());

    // Outside project (ws-2): refused with permission.run_scope.
    let out_of_scope = run_client
        .agent_launch(&AgentLaunchParams {
            kind: "tiny".to_owned(),
            workspace: Some(ws2.id.clone()),
            ..Default::default()
        })
        .await
        .expect_err("cross-project launch from run is refused");
    assert_eq!(remote_code(&out_of_scope), codes::PERMISSION_RUN_SCOPE);

    // No-project launch from run: refused with permission.run_scope.
    let no_project = run_client
        .agent_launch(&AgentLaunchParams {
            kind: "tiny".to_owned(),
            env: BTreeMap::new(),
            ..Default::default()
        })
        .await
        .expect_err("no-project launch from run is refused");
    assert_eq!(remote_code(&no_project), codes::PERMISSION_RUN_SCOPE);

    let _ = owner.agent_stop(&parent.session.id, true).await;
    let _ = owner.agent_stop(&in_scope.session.id, true).await;
    stop(running).await;
}
