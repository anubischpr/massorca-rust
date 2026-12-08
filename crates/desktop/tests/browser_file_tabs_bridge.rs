//! Browser tabs, file/diff tabs, and worktree localhost preview URLs through the desktop
//! `ServiceBridge` against a real service in a temporary profile (BRW-07, CLI-15, CLI-09).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use massorca_client::{Client, ConnectOptions};
use massorca_desktop::model::work_panel::{
    TerminalSelection, WorkPanelTab, WorkTabId, active_service_browser_tab_id,
    active_service_file_tab_id, site_security, terminal_strip, work_panel_strip_with_files,
    workspace_browser_tabs, workspace_file_tabs,
};
use massorca_desktop::service::{
    ServiceBridge, ServiceHandle, StoreState, StoreUpdate, connect_options,
};
use massorca_profile::Profile;
use massorca_protocol::PeerInfo;
use massorca_protocol::methods::browser::{
    BrowserCloseParams, BrowserOpenParams, BrowserSwitchParams,
};
use massorca_protocol::methods::files::{
    FileDiffTabParams, FileDiffTarget, FileOpenParams, FileReadParams, FileTabKind,
};
use massorca_protocol::methods::git::diff::{DiffTarget, GitDiffFileParams};
use massorca_protocol::methods::projects::ProjectAddParams;
use massorca_protocol::methods::workspaces::WorkspaceCreateParams;
use massorca_server::{RunningService, Service, ServiceConfig};
use massorca_ui::components::browser_chrome::SiteSecurity;
use tempfile::TempDir;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::timeout;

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

fn repo(dir: &Path) {
    std::fs::create_dir_all(dir).expect("the repository directory");
    git(dir, &["init", "-q"]);
    std::fs::write(dir.join("README.md"), "hello\n").expect("a readme");
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "initial"]);
}

async fn external_client(home: &Path) -> Client {
    Client::connect(
        &profile(home),
        ConnectOptions::new(PeerInfo {
            name: "massorca-cli-sim".to_owned(),
            version: "0.0.0-test".to_owned(),
        }),
    )
    .await
    .expect("external client connects")
}

fn bridge_for(home: &Path) -> (ServiceBridge, ServiceHandle, UnboundedReceiver<StoreUpdate>) {
    let mut bridge =
        ServiceBridge::start(profile(home), connect_options(None)).expect("the bridge starts");
    let updates = bridge.take_updates().expect("the updates are there");
    let handle = bridge.handle();
    (bridge, handle, updates)
}

async fn until(
    updates: &mut UnboundedReceiver<StoreUpdate>,
    state: &mut StoreState,
    what: &str,
    done: impl Fn(&StoreState) -> bool,
) {
    let folded = timeout(WAIT, async {
        while !done(state) {
            let update = updates.recv().await.expect("the bridge is alive");
            state.apply(update, Instant::now());
        }
    })
    .await;
    assert!(folded.is_ok(), "timed out waiting for {what}: {state:?}");
}

#[tokio::test]
async fn browser_tabs_and_worktree_preview_sync_through_bridge_into_work_panel_model() {
    let home = temp_home();
    let repo_dir = home.path().join("demo");
    repo(&repo_dir);
    let service = start_service(home.path()).await;
    let cli = external_client(home.path()).await;

    let project = cli
        .project_add(&ProjectAddParams {
            path: repo_dir.display().to_string(),
            name: Some("demo".to_owned()),
            workspaces_root: Some(home.path().join("worktrees").display().to_string()),
            kind: None,
            icon: None,
        })
        .await
        .expect("project added");
    let workspace = cli
        .workspace_create(&WorkspaceCreateParams {
            project: project.id.clone(),
            name: "feature".to_owned(),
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
            in_place: false,
        })
        .await
        .expect("workspace created");

    let (_bridge, handle, mut updates) = bridge_for(home.path());
    let mut state = StoreState::default();
    until(&mut updates, &mut state, "connected and loaded", |s| {
        s.connection.is_connected() && s.loaded && s.browser_tabs_offered && s.file_tabs_offered
    })
    .await;

    // 1. External client opens a worktree localhost preview tab (BRW-07).
    let preview = cli
        .browser_open(&BrowserOpenParams {
            workspace: workspace.id.clone(),
            url: None,
            title: Some("Web Preview".to_owned()),
            preview: true,
            port: Some(5173),
            activate: true,
        })
        .await
        .expect("preview browser tab opens");
    assert_eq!(
        preview.preview_host.as_deref(),
        Some("feature.orca.localhost")
    );
    assert_eq!(preview.url, "http://feature.orca.localhost:5173/");

    until(
        &mut updates,
        &mut state,
        "preview tab synced via event",
        |s| active_service_browser_tab_id(s, &workspace.id) == Some(preview.id.as_str()),
    )
    .await;

    let browsers = workspace_browser_tabs(&state, &workspace.id);
    assert_eq!(browsers.len(), 1);
    assert!(browsers[0].preview);
    assert_eq!(
        browsers[0].preview_badge_text().as_deref(),
        Some("feature.orca.localhost")
    );
    assert_eq!(
        browsers[0].target_url.as_deref(),
        Some("http://localhost:5173/")
    );
    assert_eq!(site_security(&browsers[0].url), SiteSecurity::Local);

    // 2. Open a second browser tab via ServiceHandle and switch active tab back and forth.
    let docs = handle
        .browser_open(BrowserOpenParams {
            workspace: workspace.id.clone(),
            url: Some("https://example.com/docs".to_owned()),
            title: Some("Docs".to_owned()),
            preview: false,
            port: None,
            activate: false,
        })
        .await
        .expect("second browser tab opens");

    until(&mut updates, &mut state, "second tab listed", |s| {
        workspace_browser_tabs(s, &workspace.id).len() == 2
    })
    .await;
    assert_eq!(
        active_service_browser_tab_id(&state, &workspace.id),
        Some(preview.id.as_str())
    );

    cli.browser_switch(&BrowserSwitchParams {
        tab: docs.id.clone(),
        workspace: Some(workspace.id.clone()),
    })
    .await
    .expect("switch succeeds");
    until(&mut updates, &mut state, "switch reflected in store", |s| {
        active_service_browser_tab_id(s, &workspace.id) == Some(docs.id.as_str())
    })
    .await;

    let strip = work_panel_strip_with_files(
        &terminal_strip(&state, &workspace.id, &TerminalSelection::default()),
        &workspace_browser_tabs(&state, &workspace.id),
        &[],
        Some(&WorkTabId::Browser(docs.id.clone())),
    );
    assert_eq!(strip.selected, Some(1));
    assert!(matches!(&strip.tabs[1], WorkPanelTab::Browser(t) if t.id == docs.id));

    // 3. Close the active tab; the remaining preview tab becomes active again.
    handle
        .browser_close(BrowserCloseParams {
            tab: docs.id.clone(),
            workspace: Some(workspace.id.clone()),
        })
        .await
        .expect("close succeeds");
    until(&mut updates, &mut state, "close reflected in store", |s| {
        let tabs = workspace_browser_tabs(s, &workspace.id);
        tabs.len() == 1
            && active_service_browser_tab_id(s, &workspace.id) == Some(preview.id.as_str())
    })
    .await;

    stop_service(service).await;
}

#[tokio::test]
async fn file_open_html_preview_and_file_diff_sync_through_bridge_into_work_panel_model() {
    let home = temp_home();
    let repo_dir = home.path().join("demo");
    repo(&repo_dir);
    let service = start_service(home.path()).await;
    let cli = external_client(home.path()).await;

    let project = cli
        .project_add(&ProjectAddParams {
            path: repo_dir.display().to_string(),
            name: Some("demo".to_owned()),
            workspaces_root: Some(home.path().join("worktrees").display().to_string()),
            kind: None,
            icon: None,
        })
        .await
        .expect("project added");
    let workspace = cli
        .workspace_create(&WorkspaceCreateParams {
            project: project.id.clone(),
            name: "files-wt".to_owned(),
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
            in_place: false,
        })
        .await
        .expect("workspace created");

    let ws_path = PathBuf::from(&workspace.path);
    std::fs::create_dir_all(ws_path.join("out")).expect("out dir");
    std::fs::write(ws_path.join("out").join("report.html"), "<h1>Hi</h1>\n").expect("write html");
    std::fs::write(ws_path.join("README.md"), "updated\n").expect("modify readme");
    git(&ws_path, &["add", "README.md"]);

    let (_bridge, handle, mut updates) = bridge_for(home.path());
    let mut state = StoreState::default();
    until(&mut updates, &mut state, "connected and loaded", |s| {
        s.connection.is_connected() && s.loaded && s.browser_tabs_offered && s.file_tabs_offered
    })
    .await;

    // `file.open --preview --focus` on an HTML file opens both the file tab and a linked browser tab.
    let html_tab = cli
        .file_open(&FileOpenParams {
            workspace: workspace.id.clone(),
            path: "out/report.html".to_owned(),
            preview: true,
            focus: true,
        })
        .await
        .expect("file.open html preview succeeds");
    let linked_btab = html_tab
        .browser_tab_id
        .clone()
        .expect("linked browser tab id");

    until(&mut updates, &mut state, "html preview tabs synced", |s| {
        active_service_file_tab_id(s, &workspace.id) == Some(html_tab.id.as_str())
            && active_service_browser_tab_id(s, &workspace.id) == Some(linked_btab.as_str())
    })
    .await;

    let browsers = workspace_browser_tabs(&state, &workspace.id);
    assert_eq!(browsers.len(), 1);
    assert!(browsers[0].preview);
    assert_eq!(browsers[0].source_path.as_deref(), Some("out/report.html"));

    // Verify file content can be read through the desktop ServiceHandle.
    let read = handle
        .file_read(FileReadParams {
            workspace: workspace.id.clone(),
            path: "out/report.html".to_owned(),
            offset: None,
            length: None,
        })
        .await
        .expect("file.read succeeds");
    assert_eq!(read.decoded().as_deref(), Some(b"<h1>Hi</h1>\n".as_slice()));

    // `file.diff` staged + preview + focus syncs into Work panel model and loads diff patch.
    let diff_tab = cli
        .file_diff(&FileDiffTabParams {
            workspace: workspace.id.clone(),
            path: "README.md".to_owned(),
            staged: true,
            head: false,
            from: None,
            to: None,
            preview: true,
            focus: true,
        })
        .await
        .expect("file.diff succeeds");

    until(&mut updates, &mut state, "diff tab synced", |s| {
        active_service_file_tab_id(s, &workspace.id) == Some(diff_tab.id.as_str())
    })
    .await;

    let files = workspace_file_tabs(&state, &workspace.id);
    assert_eq!(files.len(), 2);
    let diff_model = files
        .iter()
        .find(|t| t.id == diff_tab.id)
        .expect("diff tab present");
    assert_eq!(diff_model.kind, FileTabKind::Diff);
    assert!(diff_model.preview);
    assert_eq!(diff_model.diff_target, Some(FileDiffTarget::Staged));
    assert_eq!(diff_model.git_diff_target(), Some(DiffTarget::Staged));

    let git_diff = handle
        .git_diff_file(GitDiffFileParams {
            workspace: workspace.id.clone(),
            target: diff_model.git_diff_target().expect("mapped diff target"),
            path: diff_model.path.clone(),
            original_path: None,
            max_bytes: None,
        })
        .await
        .expect("git.diff_file succeeds");
    assert!(
        git_diff
            .patch
            .as_deref()
            .is_some_and(|p| p.contains("+updated")),
        "expected staged diff patch, got {:?}",
        git_diff.patch
    );

    let strip = work_panel_strip_with_files(
        &terminal_strip(&state, &workspace.id, &TerminalSelection::default()),
        &browsers,
        &files,
        Some(&WorkTabId::File(diff_tab.id.clone())),
    );
    assert_eq!(strip.tabs.len(), 3);
    assert_eq!(strip.selected, Some(2));
    assert!(matches!(&strip.tabs[2], WorkPanelTab::File(t) if t.id == diff_tab.id));

    stop_service(service).await;
}
