//! Live chat session delegation and sidebar nesting through the real service bridge:
//! starts a live Claude chat session, runs `massorca agent delegate` from inside the chat
//! process environment, and verifies the child session nests under the parent in the sidebar.
//!
//! One test only: it sets a process variable the service reads (`MASSORCA_TEST_VERSION_PROBE_ALLOW`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use massorca_desktop::model::navigation::Mode;
use massorca_desktop::model::service_view::service_snapshot;
use massorca_desktop::model::sidebar::{SidebarContent, TreeRow, sidebar_content};
use massorca_desktop::service::{ServiceBridge, StoreState, connect_options};
use massorca_profile::Profile;
use massorca_protocol::methods::agents::AgentStartParams;
use massorca_protocol::methods::projects::ProjectAddParams;
use massorca_protocol::methods::workspaces::WorkspaceCreateParams;
use massorca_server::{RunningService, Service, ServiceConfig};
use serde_json::json;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(30);
const PROBE_ALLOW: &str = "MASSORCA_TEST_VERSION_PROBE_ALLOW";

fn fake_agent() -> PathBuf {
    let exe = std::env::current_exe().expect("the test's own path");
    let profile_dir = exe
        .parent()
        .and_then(Path::parent)
        .expect("the profile folder of the test binary");
    let name = format!("massorca-fake-agent{}", std::env::consts::EXE_SUFFIX);
    let path = profile_dir.join("examples").join(name);
    assert!(
        path.is_file(),
        "build the fake agent first: cargo build -p massorca-desktop --examples ({})",
        path.display()
    );
    path
}

fn massorca_cli() -> PathBuf {
    let exe = std::env::current_exe().expect("the test's own path");
    let profile_dir = exe
        .parent()
        .and_then(Path::parent)
        .expect("the profile folder of the test binary");
    let name = format!("massorca{}", std::env::consts::EXE_SUFFIX);
    let path = profile_dir.join(name);
    assert!(
        path.is_file(),
        "build the CLI binary first: cargo build -p massorca-cli ({})",
        path.display()
    );
    path
}

#[expect(
    unsafe_code,
    reason = "sets process env once in a single-test binary before starting the service"
)]
fn allow_probing(program: &Path) {
    // SAFETY: this binary holds one test and runs before starting the service or bridge.
    unsafe { std::env::set_var(PROBE_ALLOW, program) };
}

fn profile(home: &Path) -> Profile {
    Profile::resolve_with(Some(home.to_path_buf()), Some("default".to_owned()), |_| {
        None
    })
    .expect("the profile resolves")
}

fn declare_kinds(home: &Path, fake: &Path) {
    let dir = profile(home).dir().join("agents").join("kinds");
    std::fs::create_dir_all(&dir).expect("the kinds folder");
    let claude = json!({
        "id": "fakeclaude",
        "name": "Fake Claude",
        "program": [fake],
        "prompt": { "mode": "none" },
        "session_ref": { "assign": ["--session-id", "{ref}"] },
        "resume": ["--resume", "{ref}"],
        "chat": { "adapter": "claude-stream-json", "min_version": "2.1.258", "max_major": 2 }
    });
    std::fs::write(dir.join("fakeclaude.json"), claude.to_string()).expect("write fakeclaude");
    let child = json!({
        "id": "fakechild",
        "name": "Fake Child",
        "program": [fake],
        "prompt": { "mode": "argv" },
        "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" }
    });
    std::fs::write(dir.join("fakechild.json"), child.to_string()).expect("write fakechild");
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

fn tree_of(state: &StoreState) -> Vec<TreeRow> {
    let snapshot = service_snapshot(state, Instant::now());
    let SidebarContent::Workspaces { tree, .. } = sidebar_content(&snapshot, Mode::Workspaces)
    else {
        panic!("expected the workspaces sidebar tree");
    };
    tree
}

#[tokio::test]
async fn delegating_from_a_live_chat_session_nests_the_child_under_the_parent_in_the_sidebar() {
    let fake = fake_agent();
    let cli = massorca_cli();
    allow_probing(&fake);

    let temp = tempfile::tempdir().expect("temp dir");
    let home = temp.path().join("home");
    massorca_profile::create_home(&home).expect("private home");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("repo dir");
    git(&repo_dir, &["init", "-b", "main"]);
    git(&repo_dir, &["commit", "--allow-empty", "-m", "init"]);
    declare_kinds(&home, &fake);

    let script = temp.path().join("claude-script.jsonl");
    let steps = [
        json!({ "await": "user" }),
        json!({ "type": "system", "subtype": "init", "claude_code_version": "2.1.330", "session_id": "s-test" }),
        json!({
            "id": "delegate-step",
            "run_massorca": [
                "--json",
                "agent",
                "delegate",
                "--from",
                "$MASSORCA_AGENT_SESSION",
                "--kind",
                "fakechild",
                "--read-only",
                "--title",
                "Nested Child",
                "--prompt",
                "inspect"
            ]
        }),
        json!({ "type": "result", "subtype": "success", "is_error": false, "result": "done", "session_id": "s-test" }),
    ];
    let script_text: String = steps.iter().map(|s| format!("{s}\n")).collect();
    std::fs::write(&script, script_text).expect("write script");

    let mut env: BTreeMap<String, String> = BTreeMap::new();
    env.insert(
        "FAKE_CLAUDE_SCRIPT".to_owned(),
        script.to_string_lossy().into_owned(),
    );
    env.insert(
        "MASSORCA_BIN".to_owned(),
        cli.to_string_lossy().into_owned(),
    );
    env.insert(
        "MASSORCA_HOME".to_owned(),
        home.to_string_lossy().into_owned(),
    );
    env.insert("MASSORCA_PROFILE".to_owned(), "default".to_owned());

    let service: RunningService = Service::start(ServiceConfig {
        profile: profile(&home),
        server_name: "massorca-test".to_owned(),
        server_version: "0.0.0-test".to_owned(),
    })
    .await
    .expect("service starts");

    let mut bridge =
        ServiceBridge::start(profile(&home), connect_options(None)).expect("the bridge starts");
    let handle = bridge.handle();
    let mut updates = bridge.take_updates().expect("updates receiver");
    timeout(WAIT, async {
        while !handle.connection().is_connected() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("bridge connects");

    let project = handle
        .add_project(ProjectAddParams {
            path: repo_dir.to_string_lossy().into_owned(),
            name: None,
            kind: None,
            workspaces_root: None,
            icon: None,
        })
        .await
        .expect("project added");
    let workspace = handle
        .create_workspace(WorkspaceCreateParams {
            startup_agent: None,
            project: project.id,
            name: "feature".to_owned(),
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
        })
        .await
        .expect("workspace created");

    let parent = handle
        .agent_chat_start(AgentStartParams {
            account: None,
            workspace: Some(workspace.id),
            kind: "fakeclaude".to_owned(),
            prompt: Some("delegate".to_owned()),
            args: Vec::new(),
            env,
            read_only: false,
            title: Some("Parent Chat".to_owned()),
            cols: None,
            rows: None,
            request_id: None,
            permission_mode: None,
            model: None,
            effort: None,
            fast: None,
            trust_vendor_home: None,
            unlisted: false,
            side_question_of: None,
            wire_prompt: None,
        })
        .await
        .expect("parent chat starts");

    let mut state = StoreState::default();
    let child_id = timeout(WAIT, async {
        loop {
            if let Some(child) = state
                .agents
                .iter()
                .find(|s| s.parent_id.as_deref() == Some(parent.id.as_str()))
            {
                return child.id.clone();
            }
            let update = updates.recv().await.expect("bridge alive");
            state.apply(update, Instant::now());
        }
    })
    .await
    .expect("delegated child appears in store");

    let rows: Vec<(String, usize, String)> = tree_of(&state)
        .into_iter()
        .filter_map(|row| match row {
            TreeRow::Session {
                id, depth, title, ..
            } => Some((id, depth, title)),
            _ => None,
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            (parent.id.clone(), 0, "Parent Chat".to_owned()),
            (child_id, 1, "Nested Child".to_owned()),
        ],
        "child session must nest under its parent chat session in the sidebar"
    );

    let _ = handle.agent_stop(&parent.id).await;
    drop(bridge);
    service.shutdown_handle().shutdown();
    timeout(WAIT, service.wait())
        .await
        .expect("service stops in time")
        .expect("service stops cleanly");
}
