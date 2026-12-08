//! The desktop bridge's hosted-review caller against a real service and a stand-in `gh` script
//! (decisions 0186, 0189, 0200). One test only: it sets `MASSORCA_GH` before starting the service so
//! no real `gh` or network endpoint is ever reached.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use massorca_desktop::model::navigation::Mode;
use massorca_desktop::model::service_view::service_snapshot;
use massorca_desktop::model::sidebar::{SidebarContent, TreeRow, sidebar_content};
use massorca_desktop::service::{
    ServiceBridge, ServiceHandle, StoreState, StoreUpdate, connect_options,
};
use massorca_profile::Profile;
use massorca_protocol::methods::agents::{AgentSession, AgentStartParams};
use massorca_protocol::methods::git::remotes::Provider;
use massorca_protocol::methods::hosted_review::{
    HostedReviewChecks, HostedReviewForBranch, HostedReviewStaleReason, HostedReviewState,
};
use massorca_protocol::methods::projects::ProjectAddParams;
use massorca_protocol::methods::workspaces::{Workspace, WorkspaceCreateParams};
use massorca_server::{RunningService, Service, ServiceConfig};
use tempfile::TempDir;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(30);
const GITHUB_REMOTE: &str = "https://github.com/acme/widgets.git";
const OPEN_FAILING: &str = r#"[{"number":7,"title":"Add sidebar status","state":"OPEN","isDraft":false,"url":"https://github.com/acme/widgets/pull/7","statusCheckRollup":[{"__typename":"CheckRun","name":"ci","status":"COMPLETED","conclusion":"FAILURE"}]}]"#;
const OPEN_PASSING: &str = r#"[{"number":7,"title":"Add sidebar status","state":"OPEN","isDraft":false,"url":"https://github.com/acme/widgets/pull/7","statusCheckRollup":[{"__typename":"CheckRun","name":"ci","status":"COMPLETED","conclusion":"SUCCESS"}]}]"#;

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

fn profile(home: &Path) -> Profile {
    Profile::resolve_with(Some(home.to_path_buf()), Some("default".to_owned()), |_| {
        None
    })
    .expect("the profile resolves")
}

#[allow(unsafe_code)]
fn set_stand_in_gh(program: &Path) {
    // SAFETY: this binary holds a single test and sets MASSORCA_GH before spawning the service or any threads.
    unsafe { std::env::set_var("MASSORCA_GH", program) };
}

fn write_stand_in_gh(dir: &Path, list_json: &str) -> PathBuf {
    std::fs::write(dir.join("list.json"), list_json).expect("write list.json");
    if cfg!(windows) {
        let binary = dir.join("gh.cmd");
        let script = "@echo off\r\n\
            if \"%~1 %~2\"==\"pr list\" goto :pr_list\r\n\
            if \"%~1 %~2\"==\"api rate_limit\" goto :rate_limit\r\n\
            exit /b 1\r\n\
            :pr_list\r\n\
            if exist \"%~dp0rate_limit.flag\" goto :rate_limited\r\n\
            type \"%~dp0list.json\"\r\n\
            exit /b 0\r\n\
            :rate_limited\r\n\
            echo API rate limit exceeded 1>&2\r\n\
            exit /b 1\r\n\
            :rate_limit\r\n\
            echo {\"resources\":{\"core\":{\"limit\":5000,\"remaining\":0,\"reset\":4102444800}}}\r\n\
            exit /b 0\r\n";
        std::fs::write(&binary, script).expect("write gh.cmd");
        binary
    } else {
        let binary = dir.join("gh");
        let script = "#!/bin/sh\n\
            DIR=$(dirname \"$0\")\n\
            case \"$1 $2\" in\n\
              'pr list')\n\
                if [ -f \"$DIR/rate_limit.flag\" ]; then echo 'API rate limit exceeded' >&2; exit 1; fi\n\
                cat \"$DIR/list.json\"; exit 0 ;;\n\
              'api rate_limit')\n\
                echo '{\"resources\":{\"core\":{\"limit\":5000,\"remaining\":0,\"reset\":4102444800}}}'; exit 0 ;;\n\
            esac\n\
            exit 1\n";
        std::fs::write(&binary, script).expect("write gh");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755))
                .expect("chmod gh");
        }
        binary
    }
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
    std::fs::create_dir_all(dir).expect("repo dir");
    git(dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("README.md"), "hello\n").expect("readme");
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "initial"]);
    git(dir, &["remote", "add", "origin", GITHUB_REMOTE]);
}

fn declare_fake_kind(home: &Path) {
    let dir = profile(home).dir().join("agents").join("kinds");
    std::fs::create_dir_all(&dir).expect("kinds dir");
    let program = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
    let kind = format!(r#"{{"id":"fake","name":"Fake agent","program":["{program}"]}}"#);
    std::fs::write(dir.join("fake.json"), kind).expect("kind file");
}

async fn start_service(home: &Path) -> RunningService {
    Service::start(ServiceConfig {
        profile: profile(home),
        server_name: "massorca-test".to_owned(),
        server_version: "0.0.0-test".to_owned(),
    })
    .await
    .expect("service starts")
}

async fn stop_service(running: RunningService) {
    running.shutdown_handle().shutdown();
    timeout(WAIT, running.wait())
        .await
        .expect("service stops in time")
        .expect("service stops cleanly");
}

async fn pump_until(
    updates: &mut UnboundedReceiver<StoreUpdate>,
    state: &mut StoreState,
    mut predicate: impl FnMut(&StoreState) -> bool,
) {
    timeout(WAIT, async {
        while !predicate(state) {
            let update = updates.recv().await.expect("bridge alive");
            state.apply(update, Instant::now());
        }
    })
    .await
    .expect("condition reached in time");
}

fn session_review(
    state: &StoreState,
    session_id: &str,
) -> Option<massorca_desktop::model::shell::SidebarReview> {
    let snapshot = service_snapshot(state, Instant::now());
    let SidebarContent::Workspaces { tree, .. } = sidebar_content(&snapshot, Mode::Workspaces)
    else {
        panic!("workspaces sidebar expected");
    };
    tree.into_iter().find_map(|row| match row {
        TreeRow::Session { id, review, .. } if id == session_id => review,
        _ => None,
    })
}

async fn create_workspace(handle: &ServiceHandle, project_id: &str, name: &str) -> Workspace {
    handle
        .create_workspace(WorkspaceCreateParams {
            project: project_id.to_owned(),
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
            in_place: false,
            startup_agent: None,
        })
        .await
        .expect("workspace created")
}

async fn start_session(handle: &ServiceHandle, workspace_id: &str) -> AgentSession {
    handle
        .agent_start(AgentStartParams {
            workspace: Some(workspace_id.to_owned()),
            cols: Some(80),
            rows: Some(24),
            ..base_agent_start_params()
        })
        .await
        .expect("session started")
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
        trust_vendor_home: None,
    }
}

#[tokio::test]
async fn bridge_folds_mock_hosted_review_updates_and_stale_state_into_sidebar_rows() {
    let home = temp_home();
    let gh_dir = home.path.with_file_name("fake-gh");
    std::fs::create_dir_all(&gh_dir).expect("fake gh dir");
    let gh = write_stand_in_gh(&gh_dir, OPEN_FAILING);
    set_stand_in_gh(&gh);

    let repo_dir = home.path.with_file_name("repo");
    repo(&repo_dir);
    declare_fake_kind(&home.path);

    let service = start_service(&home.path).await;
    let mut bridge =
        ServiceBridge::start(profile(&home.path), connect_options(None)).expect("bridge starts");
    let handle = bridge.handle();
    let mut updates = bridge.take_updates().expect("updates available");

    timeout(WAIT, async {
        while !handle.connection().is_connected() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("bridge connects");

    let mut state = StoreState::default();
    pump_until(&mut updates, &mut state, |s| {
        s.loaded && s.hosted_review_offered && s.hosted_review_refresh
    })
    .await;

    let project = handle
        .add_project(ProjectAddParams {
            path: repo_dir.display().to_string(),
            name: Some("widgets".to_owned()),
            kind: None,
            workspaces_root: repo_dir
                .parent()
                .map(|p| p.join("wt").display().to_string()),
            icon: None,
        })
        .await
        .expect("project added");
    let workspace = create_workspace(&handle, &project.id, "feat-review").await;
    let session = start_session(&handle, &workspace.id).await;
    pump_until(&mut updates, &mut state, |s| {
        s.agents.iter().any(|a| a.id == session.id)
    })
    .await;

    // Decision 0200 queue accepts the active workspace.
    let queued = handle
        .hosted_review_enqueue_refresh(&workspace.id, true)
        .await
        .expect("enqueue_refresh succeeds");
    assert!(queued.queued);
    assert!(queued.waiting >= 1);

    // Refresh now triggers `hosted_review.changed`, which the bridge reads into StoreState.
    let first = handle
        .hosted_review_refresh_now(&workspace.id)
        .await
        .expect("refresh_now succeeds");
    assert!(matches!(
        first,
        HostedReviewForBranch::Review {
            provider: Provider::Github,
            stale: None,
            ..
        }
    ));
    pump_until(&mut updates, &mut state, |s| {
        session_review(s, &session.id)
            .is_some_and(|r| r.number == 7 && r.checks == HostedReviewChecks::Failing)
    })
    .await;
    let review = session_review(&state, &session.id).expect("review on session row");
    assert_eq!(review.state, HostedReviewState::Open);
    assert_eq!(review.url, "https://github.com/acme/widgets/pull/7");
    assert!(review.stale.is_none());

    // Passing CI update arrives through `hosted_review.changed` as well.
    std::fs::write(gh_dir.join("list.json"), OPEN_PASSING).expect("update list.json");
    let _ = handle
        .hosted_review_refresh_now(&workspace.id)
        .await
        .expect("second refresh_now succeeds");
    pump_until(&mut updates, &mut state, |s| {
        session_review(s, &session.id).is_some_and(|r| r.checks == HostedReviewChecks::Passing)
    })
    .await;

    // Rate limit keeps the last known review marked stale and surfaces on the sidebar row.
    std::fs::write(gh_dir.join("rate_limit.flag"), "1").expect("set rate_limit flag");
    let stale_answer = handle
        .hosted_review_refresh_now(&workspace.id)
        .await
        .expect("rate-limited refresh returns stale answer");
    assert!(
        matches!(
            &stale_answer,
            HostedReviewForBranch::Review {
                stale: Some(st),
                ..
            } if st.reason == HostedReviewStaleReason::RateLimited
        ),
        "expected RateLimited stale answer, got {stale_answer:?}"
    );
    pump_until(&mut updates, &mut state, |s| {
        session_review(s, &session.id).is_some_and(|r| {
            r.stale
                .as_ref()
                .is_some_and(|st| st.reason == HostedReviewStaleReason::RateLimited)
        })
    })
    .await;

    drop(bridge);
    stop_service(service).await;
}
