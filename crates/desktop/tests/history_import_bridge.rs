//! Local conversation history through the desktop bridge, against a real service in an
//! isolated child process (decisions 0157, 0246). The child's home is a temporary folder so the
//! real user home and real MassOrca profile are never read or modified.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use massorca_desktop::service::{
    ServiceBridge, ServiceHandle, StoreState, StoreUpdate, connect_options,
};
use massorca_profile::Profile;
use massorca_protocol::methods::chat::RunType;
use massorca_protocol::methods::history::{
    HistoryImportParams, HistoryListParams, HistoryShowParams, Role,
};
use massorca_protocol::methods::projects::{ProjectAddParams, ProjectKind};
use massorca_protocol::methods::workspaces::WorkspaceCreateParams;
use massorca_server::{Service, ServiceConfig};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(60);
const SERVE_HOME: &str = "MASSORCA_HISTORY_BRIDGE_SERVE_HOME";
const VENDOR_ENV: [&str; 3] = ["CLAUDE_CONFIG_DIR", "CODEX_HOME", "PI_CODING_AGENT_DIR"];
const CLAUDE_SESSION: &str = "0195c0de-0000-7000-8000-0000000001a1";
const AGY_CONVERSATION: &str = "0195c0de-0000-7000-8000-0000000001a2";
const AGY_IDE_CONVERSATION: &str = "0195c0de-0000-7000-8000-0000000001a3";

fn profile(home: &Path) -> Profile {
    Profile::resolve_with(Some(home.to_path_buf()), Some("default".to_owned()), |_| {
        None
    })
    .expect("the profile resolves")
}

/// Child service process with isolated HOME/USERPROFILE.
#[tokio::test]
#[ignore = "the service the bridge test starts in a child process"]
async fn serve_until_the_parent_lets_go() {
    let Some(home) = std::env::var_os(SERVE_HOME).map(PathBuf::from) else {
        return;
    };
    let running = Service::start(ServiceConfig {
        profile: profile(&home),
        server_name: "massorca-test".to_owned(),
        server_version: "0.0.0-test".to_owned(),
    })
    .await
    .expect("the service starts");
    fs::write(home.join("serving"), "").expect("the ready marker");
    let _ = tokio::task::spawn_blocking(|| {
        std::io::Read::read_to_end(&mut std::io::stdin(), &mut Vec::new())
    })
    .await;
    running.shutdown_handle().shutdown();
    let _ = timeout(WAIT, running.wait()).await;
}

fn write_lines(path: &Path, lines: &[Value]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(path, text).unwrap();
}

fn fake_user_home(root: &Path) -> PathBuf {
    let user = root.join("user");
    for known in [["AppData", "Roaming"], ["AppData", "Local"]] {
        fs::create_dir_all(user.join(known[0]).join(known[1])).expect("a known folder");
    }
    let claude_log = user
        .join(".claude")
        .join("projects/-work-app")
        .join(format!("{CLAUDE_SESSION}.jsonl"));
    write_lines(
        &claude_log,
        &[
            json!({
                "type": "user",
                "cwd": "/work/app",
                "timestamp": "2026-11-27T10:00:00Z",
                "message": { "role": "user", "content": "Build history modal" }
            }),
            json!({
                "type": "assistant",
                "timestamp": "2026-11-27T10:01:00Z",
                "message": {
                    "role": "assistant",
                    "content": [{ "type": "text", "text": "Implemented the history modal." }]
                }
            }),
        ],
    );
    let agy_log = user.join(".gemini/antigravity-cli/history.jsonl");
    write_lines(
        &agy_log,
        &[json!({
            "conversationId": AGY_CONVERSATION,
            "workspace": "/work/app",
            "title": "Antigravity ref session",
            "timestamp": "2026-11-27T10:05:00Z"
        })],
    );
    let agy_ide_dir = user.join(".gemini/antigravity");
    massorca_core_agents::history::write_antigravity_summaries_db_fixture(
        &agy_ide_dir,
        &[massorca_core_agents::history::AntigravitySummaryFixture {
            conversation_id: AGY_IDE_CONVERSATION,
            title: "PeruLaunch Local Admin",
            preview: "PeruLaunch Local Admin",
            step_count: 42,
            last_modified_time: "2026-12-12 05:43:10.760748+00:00",
            workspace_uris: r#"["file:///d%3A/projects/perulaunch"]"#,
            last_user_input_time: "2026-12-12 05:30:00+00:00",
            parent_conversation_id: "",
            nesting_depth: 0,
        }],
    );
    let transcript = agy_ide_dir
        .join("brain")
        .join(AGY_IDE_CONVERSATION)
        .join(".system_generated/logs/transcript.jsonl");
    write_lines(
        &transcript,
        &[
            json!({
                "step_index": 0,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "created_at": "2026-12-12T05:30:00Z",
                "content": "<USER_REQUEST>\nDeploy local PeruLaunch admin\n</USER_REQUEST>"
            }),
            json!({
                "step_index": 1,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "created_at": "2026-12-12T05:31:00Z",
                "content": "Admin stack started successfully."
            }),
        ],
    );
    user
}

fn spawn_service(profile_home: &Path, user: &Path) -> Child {
    let mut command = massorca_process::command(std::env::current_exe().expect("the test binary"));
    command
        .args(["--exact", "serve_until_the_parent_lets_go", "--ignored"])
        .env(SERVE_HOME, profile_home)
        .env("HOME", user)
        .env("USERPROFILE", user)
        .env("APPDATA", user.join("AppData").join("Roaming"))
        .env("LOCALAPPDATA", user.join("AppData").join("Local"))
        .env("MASSORCA_SKILL_HOME", user)
        .env("CLAUDE_CONFIG_DIR", user.join(".claude"))
        .env("CODEX_HOME", user.join(".codex"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for name in VENDOR_ENV {
        if name == "PI_CODING_AGENT_DIR" {
            command.env_remove(name);
        }
    }
    command.spawn().expect("the service child starts")
}

async fn serving(profile_home: &Path) {
    let marker = profile_home.join("serving");
    let started = Instant::now();
    while !marker.exists() {
        assert!(
            started.elapsed() < WAIT,
            "the service child did not start in time"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn fold_until(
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
async fn history_capabilities_list_show_and_idempotent_import_flow_through_the_bridge() {
    let root: TempDir = tempfile::tempdir().expect("a temporary folder");
    let user = fake_user_home(root.path());
    let profile_home = root.path().join("home");
    massorca_profile::create_home(&profile_home).expect("a private home");
    let repo = root.path().join("project");
    fs::create_dir_all(&repo).expect("a folder project");

    let mut service = spawn_service(&profile_home, &user);
    serving(&profile_home).await;

    let mut bridge = ServiceBridge::start(profile(&profile_home), connect_options(None))
        .expect("the bridge starts");
    let mut updates = bridge.take_updates().expect("the updates are there");
    let handle: ServiceHandle = bridge.handle();
    let mut state = StoreState::default();

    fold_until(&mut updates, &mut state, "connect and capabilities", |s| {
        s.connection.is_connected() && s.loaded && s.history_offered && s.history_import_offered
    })
    .await;

    let project = handle
        .add_project(ProjectAddParams {
            path: repo.to_string_lossy().into_owned(),
            kind: Some(ProjectKind::Folder),
            name: Some("demo".to_owned()),
            workspaces_root: None,
            icon: None,
        })
        .await
        .expect("project added");
    let workspace = handle
        .create_workspace(WorkspaceCreateParams {
            project: project.id.clone(),
            name: "main".to_owned(),
            branch: None,
            base: None,
            existing_branch: false,
            refresh_base: false,
            path: None,
            request_id: None,
            no_setup: false,
            startup_agent: None,
            unique_name: false,
            name_generated: false,
            in_place: false,
        })
        .await
        .expect("workspace created");

    let list = handle
        .history_list(HistoryListParams::default())
        .await
        .expect("history.list succeeds");
    assert_eq!(list.conversations.len(), 3, "{list:?}");

    let claude_conv = list
        .conversations
        .iter()
        .find(|conv| conv.kind == "claude")
        .expect("claude conversation listed");
    let agy_conv = list
        .conversations
        .iter()
        .find(|conv| conv.id.ends_with(AGY_CONVERSATION))
        .expect("antigravity cli conversation listed");
    let agy_ide_conv = list
        .conversations
        .iter()
        .find(|conv| conv.id.ends_with(AGY_IDE_CONVERSATION))
        .expect("antigravity IDE conversation listed");
    assert_eq!(
        agy_ide_conv.title.as_deref(),
        Some("PeruLaunch Local Admin")
    );
    assert_eq!(
        agy_ide_conv.project.as_deref(),
        Some(r"D:\projects\perulaunch")
    );

    let agy_shown = handle
        .history_show(HistoryShowParams {
            id: agy_ide_conv.id.clone(),
            offset: None,
            limit: Some(50),
        })
        .await
        .expect("antigravity IDE history.show succeeds");
    assert_eq!(agy_shown.messages.len(), 2);
    assert_eq!(agy_shown.messages[0].role, Role::User);
    assert_eq!(agy_shown.messages[0].text, "Deploy local PeruLaunch admin");
    assert_eq!(agy_shown.messages[1].role, Role::Assistant);
    assert_eq!(
        agy_shown.messages[1].text,
        "Admin stack started successfully."
    );

    let shown = handle
        .history_show(HistoryShowParams {
            id: claude_conv.id.clone(),
            offset: None,
            limit: Some(50),
        })
        .await
        .expect("history.show succeeds");
    assert_eq!(shown.messages.len(), 2);
    assert_eq!(shown.messages[0].role, Role::User);
    assert_eq!(shown.messages[0].text, "Build history modal");

    let imported = handle
        .history_import(HistoryImportParams {
            id: claude_conv.id.clone(),
            workspace: workspace.id.clone(),
            title: Some("Imported Claude Session".to_owned()),
        })
        .await
        .expect("claude import succeeds");
    assert!(!imported.already_imported);
    assert_eq!(imported.imported_messages, 2);
    assert_eq!(imported.session.run, RunType::Chat);
    assert_eq!(
        imported.session.title.as_deref(),
        Some("Imported Claude Session")
    );

    fold_until(&mut updates, &mut state, "imported session in store", |s| {
        s.agents.iter().any(|a| a.id == imported.session.id)
    })
    .await;

    // Re-importing the same conversation into the same workspace is idempotent and never duplicates.
    let reimported = handle
        .history_import(HistoryImportParams {
            id: claude_conv.id.clone(),
            workspace: workspace.id.clone(),
            title: None,
        })
        .await
        .expect("idempotent re-import succeeds");
    assert!(reimported.already_imported);
    assert_eq!(reimported.session.id, imported.session.id);

    let agy_imported = handle
        .history_import(HistoryImportParams {
            id: agy_conv.id.clone(),
            workspace: workspace.id.clone(),
            title: None,
        })
        .await
        .expect("antigravity reference import succeeds");
    assert!(!agy_imported.already_imported);
    assert_eq!(agy_imported.imported_messages, 0);
    assert_eq!(agy_imported.session.run, RunType::Terminal);
    assert_eq!(
        agy_imported.session.agent_ref.as_deref(),
        Some(AGY_CONVERSATION)
    );

    let agy_ide_imported = handle
        .history_import(HistoryImportParams {
            id: agy_ide_conv.id.clone(),
            workspace: workspace.id.clone(),
            title: None,
        })
        .await
        .expect("antigravity IDE reference import succeeds");
    assert!(!agy_ide_imported.already_imported);
    assert_eq!(agy_ide_imported.imported_messages, 0);
    assert_eq!(agy_ide_imported.session.run, RunType::Terminal);
    assert_eq!(
        agy_ide_imported.session.agent_ref.as_deref(),
        Some(AGY_IDE_CONVERSATION)
    );
    assert_eq!(
        agy_ide_imported.session.title.as_deref(),
        Some("PeruLaunch Local Admin")
    );

    fold_until(
        &mut updates,
        &mut state,
        "antigravity sessions in store",
        |s| {
            s.agents.iter().any(|a| a.id == agy_imported.session.id)
                && s.agents.iter().any(|a| a.id == agy_ide_imported.session.id)
        },
    )
    .await;
    assert_eq!(
        state
            .agents
            .iter()
            .filter(|a| a.id == imported.session.id)
            .count(),
        1,
        "re-importing must not duplicate sessions in StoreState"
    );
    assert_eq!(state.agents.len(), 3);

    drop(bridge);
    drop(service.stdin.take());
    let stopped = service.wait();
    assert!(stopped.is_ok(), "the service child stops once let go");
}
