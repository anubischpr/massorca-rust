//! Bridge integration tests for the Tasks page service calls against a real Service.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use massorca_client::{Client, ConnectOptions};
use massorca_desktop::service::{
    ServiceBridge, ServiceHandle, StoreState, StoreUpdate, connect_options,
};
use massorca_profile::Profile;
use massorca_protocol::PeerInfo;
use massorca_protocol::methods::orchestration::{
    RunCreateParams, RunSelector, RunTaskCreateParams,
};
use massorca_protocol::methods::tasks::{TaskCreateParams, TaskListParams};
use massorca_protocol::methods::teams::TeamCreateParams;
use massorca_server::{RunningService, Service, ServiceConfig};
use tempfile::TempDir;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(30);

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
    let temp = tempfile::tempdir().expect("a temporary folder");
    let path = temp.path().join("home");
    massorca_profile::create_home(&path).expect("a private home");
    TempHome { _temp: temp, path }
}

fn profile(home: &Path) -> Profile {
    Profile::resolve_with(Some(home.to_path_buf()), Some("default".to_owned()), |_| {
        None
    })
    .expect("the profile resolves")
}

async fn start_service(home: &Path) -> RunningService {
    Service::start(ServiceConfig {
        profile: profile(home),
        server_name: "massorca-tasks-test".to_owned(),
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

async fn client_of(home: &Path) -> Client {
    Client::connect(
        &profile(home),
        ConnectOptions::new(PeerInfo {
            name: "massorca-tasks-test-client".to_owned(),
            version: "0.0.0-test".to_owned(),
        }),
    )
    .await
    .expect("a client connects")
}

fn bridge_for(home: &Path) -> (ServiceBridge, ServiceHandle, UnboundedReceiver<StoreUpdate>) {
    let mut bridge =
        ServiceBridge::start(profile(home), connect_options(None)).expect("the bridge starts");
    let updates = bridge.take_updates().expect("the updates are there");
    let handle = bridge.handle();
    (bridge, handle, updates)
}

async fn until_connected(updates: &mut UnboundedReceiver<StoreUpdate>, state: &mut StoreState) {
    let deadline = Instant::now() + WAIT;
    while state.teams.is_none() {
        let remain = deadline
            .checked_duration_since(Instant::now())
            .expect("bridge connects and reads teams in time");
        let update = timeout(remain, updates.recv())
            .await
            .expect("update arrives in time")
            .expect("updates channel stays open");
        state.apply(update, Instant::now());
    }
}

#[tokio::test]
async fn tasks_bridge_lists_and_creates_bot_team_tasks_and_reads_orchestration_runs() {
    let home = temp_home();
    let service = start_service(home.path()).await;
    let (_bridge, handle, mut updates) = bridge_for(home.path());
    let mut state = StoreState::default();
    until_connected(&mut updates, &mut state).await;

    let client = client_of(home.path()).await;
    let team = client
        .team_create(&TeamCreateParams {
            name: "Core".to_owned(),
            purpose: Some("Tasks bridge test".to_owned()),
            character: None,
            access: None,
            workspaces: None,
        })
        .await
        .expect("team_create succeeds");

    // 1. Create and list Bot Team tasks through ServiceHandle.
    let created = handle
        .create_task(TaskCreateParams {
            team: team.id.clone(),
            title: "Verify Tasks bridge".to_owned(),
            body: Some("Check task.create + task.list roundtrip".to_owned()),
            bot: None,
            project: None,
            origin: None,
        })
        .await
        .expect("ServiceHandle::create_task succeeds");
    assert_eq!(created.title, "Verify Tasks bridge");
    assert_eq!(created.team_id, team.id);

    let listed = handle
        .tasks_list(TaskListParams::default())
        .await
        .expect("ServiceHandle::tasks_list succeeds");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, created.id);

    // 2. Create an orchestration Run + RunTask via Client, then load it via ServiceHandle.
    let run_mut = client
        .orchestration_run_create(&RunCreateParams {
            title: Some("Release Readiness".to_owned()),
            terminal: None,
            request_id: Some("req-run-1".to_owned()),
        })
        .await
        .expect("orchestration.run_create succeeds");
    let run = run_mut.run.expect("run was created");

    let _task_mut = client
        .orchestration_task_create(&RunTaskCreateParams {
            selector: RunSelector {
                run: Some(run.id.clone()),
                terminal: None,
            },
            title: "Verify Windows CI".to_owned(),
            body: None,
            request_id: Some("req-task-1".to_owned()),
        })
        .await
        .expect("orchestration.task_create succeeds");

    let runs = handle
        .orchestration_runs_with_tasks()
        .await
        .expect("ServiceHandle::orchestration_runs_with_tasks succeeds");
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].run.title, "Release Readiness");
    assert_eq!(runs[0].tasks.len(), 1);
    assert_eq!(runs[0].tasks[0].title, "Verify Windows CI");

    // 3. Query hosted_review.provider_status through ServiceHandle.
    let providers = handle
        .hosted_provider_status()
        .await
        .expect("ServiceHandle::hosted_provider_status succeeds");
    assert!(!providers.is_empty());

    stop_service(service).await;
}
