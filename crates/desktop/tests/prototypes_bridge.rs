//! Bridge integration tests for `prototypes/1` (`prototype.list`, `prototype.get`,
//! `prototypes.changed`, and `service_snapshot` / sidebar counts) against a real Service.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use massorca_client::{Client, ConnectOptions};
use massorca_desktop::model::navigation::{Mode, Page};
use massorca_desktop::model::service_view::service_snapshot;
use massorca_desktop::model::sidebar::{SidebarContent, sidebar_content};
use massorca_desktop::service::{
    ServiceBridge, ServiceHandle, StoreState, StoreUpdate, connect_options,
};
use massorca_profile::Profile;
use massorca_protocol::PeerInfo;
use massorca_protocol::methods::projects::ProjectAddParams;
use massorca_protocol::methods::prototypes::{
    PrototypeAnnotateParams, PrototypeAnnotationAction, PrototypeGetParams, PrototypeListParams,
};
use massorca_protocol::methods::workspaces::WorkspaceCreateParams;
use massorca_server::{RunningService, Service, ServiceConfig};
use serde_json::json;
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
        server_name: "massorca-prototypes-test".to_owned(),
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
            name: "massorca-prototypes-test-client".to_owned(),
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

fn init_repo(dir: &Path) {
    fs::create_dir_all(dir).expect("the repository directory");
    git(dir, &["init", "-q"]);
    fs::write(dir.join("README.md"), "hello\n").expect("a readme");
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "initial"]);
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dir");
    }
    fs::write(path, content).expect("write file");
}

async fn wait_for(
    updates: &mut UnboundedReceiver<StoreUpdate>,
    state: &mut StoreState,
    mut pred: impl FnMut(&StoreState) -> bool,
) {
    let deadline = Instant::now() + WAIT;
    while !pred(state) {
        let remain = deadline
            .checked_duration_since(Instant::now())
            .expect("expected store state in time");
        let update = timeout(remain, updates.recv())
            .await
            .expect("update arrives in time")
            .expect("updates channel stays open");
        state.apply(update, Instant::now());
    }
}

#[tokio::test]
async fn prototypes_bridge_syncs_sidebar_count_sets_detail_and_change_events() {
    let home = temp_home();
    let repo_dir = home.path().join("repo-alpha");
    init_repo(&repo_dir);

    let service = start_service(home.path()).await;
    let client = client_of(home.path()).await;

    let project = client
        .project_add(&ProjectAddParams {
            path: repo_dir.to_string_lossy().into_owned(),
            name: Some("Alpha".to_owned()),
            workspaces_root: Some(home.path().join("worktrees").to_string_lossy().into_owned()),
            kind: None,
            icon: None,
        })
        .await
        .expect("project_add succeeds");
    let workspace = client
        .workspace_create(&WorkspaceCreateParams {
            project: project.id.clone(),
            name: "proto-ws".to_owned(),
            branch: None,
            base: None,
            existing_branch: false,
            refresh_base: false,
            path: None,
            request_id: None,
            no_setup: true,
            unique_name: false,
            name_generated: false,
            startup_agent: None,
            in_place: true,
        })
        .await
        .expect("workspace_create succeeds");

    // Seed one active prototype set (2 directions) and one archived set inside the workspace.
    let ws_path = PathBuf::from(&workspace.path);
    let active_dir = ws_path.join("prototypes/20261208-010000-set001");
    write_file(
        &active_dir.join("request.json"),
        &json!({
            "title": "Pricing Page",
            "prompt": "Compare two pricing layouts",
            "agent": "claude",
            "created_at_ms": 1_000,
            "main_direction": "B",
            "starred_directions": ["A"],
            "design_system_version": 2
        })
        .to_string(),
    );
    write_file(
        &active_dir.join("directions.json"),
        &json!({
            "A": { "name": "Compact Cards", "tradeoff": "Fits above the fold" },
            "B": { "name": "Comparison Table", "tradeoff": "Easier feature scan" }
        })
        .to_string(),
    );
    write_file(
        &active_dir.join("A.html"),
        "<html><head><title>Compact</title></head><body><h1>Tier A</h1></body></html>",
    );
    write_file(
        &active_dir.join("B.html"),
        "<html><head><title>Table</title></head><body><h1>Tier B</h1></body></html>",
    );

    let archived_dir = ws_path.join("prototypes/20261207-010000-arch01");
    write_file(
        &archived_dir.join("request.json"),
        &json!({
            "title": "Archived Set",
            "agent": "codex",
            "archived": true,
            "created_at_ms": 500
        })
        .to_string(),
    );
    write_file(
        &archived_dir.join("A.html"),
        "<html><body>Archived</body></html>",
    );

    // Connect the desktop bridge and wait for initial prototypes sync.
    let (_bridge, handle, mut updates) = bridge_for(home.path());
    let mut state = StoreState::default();
    wait_for(&mut updates, &mut state, |s| {
        s.connection.is_connected()
            && s.loaded
            && s.prototypes_offered
            && !s.prototypes.sets.is_empty()
    })
    .await;

    assert_eq!(state.prototypes.active_count, 1);
    assert_eq!(state.prototypes.sets.len(), 2);

    // WS-41: service_snapshot & sidebar_content reflect real active_count (1) and Page::Prototypes.
    let now = Instant::now();
    let snapshot = service_snapshot(&state, now);
    assert_eq!(snapshot.prototypes, 1);
    let SidebarContent::Workspaces { nav, .. } = sidebar_content(&snapshot, Mode::Workspaces)
    else {
        panic!("expected Workspaces sidebar");
    };
    assert_eq!(nav[0].label, "Prototypes");
    assert_eq!(nav[0].count, Some(1));
    assert_eq!(nav[0].page, Some(Page::Prototypes));

    // ServiceHandle::prototype_list and prototype_get round-trip.
    let listed = handle
        .prototype_list(PrototypeListParams {
            include_archived: true,
            ..Default::default()
        })
        .await
        .expect("ServiceHandle::prototype_list succeeds");
    assert_eq!(listed.active_count, 1);
    assert_eq!(listed.sets.len(), 2);

    let detail = handle
        .prototype_get(PrototypeGetParams {
            id: "20261208-010000-set001".to_owned(),
            workspace: Some(workspace.id.clone()),
            include_html: true,
        })
        .await
        .expect("ServiceHandle::prototype_get succeeds");
    assert_eq!(detail.set.title, "Pricing Page");
    assert_eq!(detail.set.design_system_version, Some(2));
    assert!(detail.direction_html.contains_key("A"));
    assert!(detail.direction_html.contains_key("B"));

    // Annotate via external client -> bridge receives `prototypes.changed` and refreshes StoreState.
    client
        .prototype_annotate(&PrototypeAnnotateParams {
            id: "20261208-010000-set001".to_owned(),
            workspace: Some(workspace.id.clone()),
            action: PrototypeAnnotationAction::Upsert,
            direction: Some("B".to_owned()),
            selector: Some("button.cta".to_owned()),
            note: Some("Increase contrast".to_owned()),
            ..Default::default()
        })
        .await
        .expect("prototype_annotate succeeds");

    wait_for(&mut updates, &mut state, |s| {
        s.prototypes
            .sets
            .iter()
            .any(|set| set.id == "20261208-010000-set001" && set.pin_count == 1)
    })
    .await;

    stop_service(service).await;
}

#[tokio::test]
async fn prototypes_bridge_round_trips_pin_create_update_and_delete() {
    let home = temp_home();
    let repo_dir = home.path().join("repo-pins");
    init_repo(&repo_dir);

    let service = start_service(home.path()).await;
    let client = client_of(home.path()).await;

    let project = client
        .project_add(&ProjectAddParams {
            path: repo_dir.to_string_lossy().into_owned(),
            name: Some("Pins".to_owned()),
            workspaces_root: Some(home.path().join("worktrees").to_string_lossy().into_owned()),
            kind: None,
            icon: None,
        })
        .await
        .expect("project_add succeeds");
    let workspace = client
        .workspace_create(&WorkspaceCreateParams {
            project: project.id.clone(),
            name: "pins-ws".to_owned(),
            branch: None,
            base: None,
            existing_branch: false,
            refresh_base: false,
            path: None,
            request_id: None,
            no_setup: true,
            unique_name: false,
            name_generated: false,
            startup_agent: None,
            in_place: true,
        })
        .await
        .expect("workspace_create succeeds");

    let ws_path = PathBuf::from(&workspace.path);
    let set_dir = ws_path.join("prototypes/20261208-030000-pins01");
    write_file(
        &set_dir.join("request.json"),
        &json!({
            "title": "Checkout Pins",
            "agent": "claude",
            "created_at_ms": 2_000,
            "main_direction": "A"
        })
        .to_string(),
    );
    write_file(
        &set_dir.join("A.html"),
        "<html><body><button class=\"cta\">Checkout</button></body></html>",
    );

    let (_bridge, handle, mut updates) = bridge_for(home.path());
    let mut state = StoreState::default();
    wait_for(&mut updates, &mut state, |s| {
        s.connection.is_connected()
            && s.loaded
            && s.prototypes_offered
            && s.prototypes
                .sets
                .iter()
                .any(|set| set.id == "20261208-030000-pins01")
    })
    .await;

    // 1. Create pin via ServiceHandle::prototype_annotate.
    let created = handle
        .prototype_annotate(PrototypeAnnotateParams {
            id: "20261208-030000-pins01".to_owned(),
            workspace: Some(workspace.id.clone()),
            action: PrototypeAnnotationAction::Upsert,
            direction: Some("A".to_owned()),
            version: Some(1),
            selector: Some("button.cta".to_owned()),
            element_kind: Some("button".to_owned()),
            label: Some("Checkout".to_owned()),
            note: Some("Use brand blue".to_owned()),
            edits: BTreeMap::from([
                ("fill".to_owned(), "#1d4ed8".to_owned()),
                ("radius".to_owned(), "8px".to_owned()),
            ]),
            replace_edits: true,
            viewport: Some("phone".to_owned()),
            x: Some(0.5),
            y: Some(0.75),
            ..Default::default()
        })
        .await
        .expect("create pin via bridge succeeds");
    let created_pin = created.pin.expect("created pin returned");
    assert_eq!(created_pin.id, "pin-1");
    assert_eq!(created_pin.viewport.as_deref(), Some("phone"));
    assert_eq!(created_pin.x, Some(0.5));
    assert_eq!(created_pin.y, Some(0.75));
    assert_eq!(created.pins.len(), 1);

    wait_for(&mut updates, &mut state, |s| {
        s.prototypes
            .sets
            .iter()
            .any(|set| set.id == "20261208-030000-pins01" && set.pin_count == 1)
    })
    .await;

    // 2. Update pin with replace_edits=true -> drops `radius` and updates `fill` and `note`.
    let updated = handle
        .prototype_annotate(PrototypeAnnotateParams {
            id: "20261208-030000-pins01".to_owned(),
            workspace: Some(workspace.id.clone()),
            action: PrototypeAnnotationAction::Upsert,
            pin_id: Some("pin-1".to_owned()),
            direction: Some("A".to_owned()),
            selector: Some("button.cta".to_owned()),
            note: Some("Updated contrast".to_owned()),
            edits: BTreeMap::from([("fill".to_owned(), "#2563eb".to_owned())]),
            replace_edits: true,
            viewport: Some("desktop".to_owned()),
            x: Some(0.4),
            y: Some(0.6),
            ..Default::default()
        })
        .await
        .expect("update pin via bridge succeeds");
    let updated_pin = updated.pin.expect("updated pin returned");
    assert_eq!(updated_pin.note.as_deref(), Some("Updated contrast"));
    assert_eq!(updated_pin.viewport.as_deref(), Some("desktop"));
    assert_eq!(updated_pin.edits.len(), 1);
    assert_eq!(
        updated_pin.edits.get("fill").map(String::as_str),
        Some("#2563eb")
    );

    let detail = handle
        .prototype_get(PrototypeGetParams {
            id: "20261208-030000-pins01".to_owned(),
            workspace: Some(workspace.id.clone()),
            include_html: true,
        })
        .await
        .expect("prototype_get returns persisted pin");
    assert_eq!(detail.pins.len(), 1);
    assert_eq!(detail.pins[0].note.as_deref(), Some("Updated contrast"));

    // 3. Delete pin via ServiceHandle::prototype_annotate and verify StoreState resyncs to 0.
    let deleted = handle
        .prototype_annotate(PrototypeAnnotateParams {
            id: "20261208-030000-pins01".to_owned(),
            workspace: Some(workspace.id.clone()),
            action: PrototypeAnnotationAction::Delete,
            pin_id: Some("pin-1".to_owned()),
            ..Default::default()
        })
        .await
        .expect("delete pin via bridge succeeds");
    assert!(deleted.pins.is_empty());

    wait_for(&mut updates, &mut state, |s| {
        s.prototypes
            .sets
            .iter()
            .any(|set| set.id == "20261208-030000-pins01" && set.pin_count == 0)
    })
    .await;

    stop_service(service).await;
}
