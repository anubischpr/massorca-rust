//! The agent sessions of a host as the app reads them: the list of a host or of one workspace, one session by its id, the
//! verdict an ended session reads, and what a host that has stopped answers (screens M-SE-02 and M-SE-03). Each test runs
//! against a real in-process service, as routines.rs does.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::{app, offer, owner, start, stop, temp_home};
use massorca_client_ffi::{Host, MassOrca};
use massorca_profile::Profile;
use massorca_protocol::methods::agents::AgentStartParams;
use massorca_protocol::methods::projects::{self, Project, ProjectAddParams, ProjectKind};
use massorca_protocol::methods::workspaces::{self, Workspace, WorkspaceCreateParams};
use serde_json::json;
use tokio::runtime::Runtime;

/// The kinds folder of the server under `home`: the profile the service reads its agent kinds from.
fn kinds_dir(home: &Path) -> std::path::PathBuf {
    Profile::resolve_with(Some(home.to_path_buf()), Some("server".to_owned()), |_| {
        None
    })
    .expect("the profile resolves")
    .dir()
    .join("agents")
    .join("kinds")
}

/// Declares a kind that runs the platform shell with no prompt, so its session stays live until it is stopped.
fn declare_shell_kind(home: &Path) {
    let dir = kinds_dir(home);
    std::fs::create_dir_all(&dir).expect("the kinds folder");
    let program = if cfg!(windows) { "cmd" } else { "sh" };
    let kind = json!({
        "id": "shell",
        "name": "Shell",
        "icon": "bot",
        "program": [program],
        "prompt": { "mode": "argv" },
        "status": { "mechanism": "env-command", "events": { "stop": "done" } }
    });
    std::fs::write(dir.join("shell.json"), kind.to_string()).expect("the kind file");
}

/// A folder project and its workspace in `home`, made by its owner. Returns the workspace id.
async fn folder_workspace(home: &Path) -> String {
    let folder = home.join("folder");
    std::fs::create_dir_all(&folder).expect("a folder");
    let client = owner(home).await;
    let project: Project = client
        .call(
            projects::ADD,
            &ProjectAddParams {
                path: folder.to_str().expect("a UTF-8 path").to_owned(),
                name: Some("folder".to_owned()),
                kind: Some(ProjectKind::Folder),
                icon: None,
                workspaces_root: Some(home.join("ws-folder").to_str().expect("UTF-8").to_owned()),
            },
        )
        .await
        .expect("the folder project");
    let workspace: Workspace = client
        .call(
            workspaces::CREATE,
            &WorkspaceCreateParams {
                in_place: false,
                project: project.id,
                name: "folder".to_owned(),
                branch: None,
                base: None,
                existing_branch: false,
                refresh_base: false,
                no_setup: false,
                unique_name: false,
                path: None,
                request_id: None,
                name_generated: false,
                startup_agent: None,
            },
        )
        .await
        .expect("the folder workspace");
    workspace.id
}

/// A shell session in `workspace`, started by its owner. Returns its id and its terminal's id.
async fn shell_session(home: &Path, workspace: &str) -> (String, String) {
    let params: AgentStartParams = serde_json::from_value(json!({
        "workspace": workspace,
        "kind": "shell",
        "title": "build the shell",
    }))
    .expect("start params");
    let session = owner(home)
        .await
        .agent_start(&params)
        .await
        .expect("a shell session");
    (session.id, session.terminal_id.expect("a terminal"))
}

/// The app, paired with the host under `home` as `office` and connected. The app is returned too: a host needs its runtime.
fn paired_host(test: &Runtime, home: &Path) -> (Arc<MassOrca>, Arc<Host>) {
    let massorca = app();
    let text = test.block_on(offer(home));
    test.block_on(massorca.pair(text, "office".into()))
        .expect("paired");
    let host = test
        .block_on(massorca.connect("office".into()))
        .expect("connected");
    (massorca, host)
}

#[test]
fn a_phone_lists_a_hosts_agent_sessions_with_their_verdict_and_terminal() {
    let (_temp, home) = temp_home();
    let test = Runtime::new().unwrap();
    let running = test.block_on(start(&home, 0));
    declare_shell_kind(&home);
    let workspace = test.block_on(folder_workspace(&home));
    let (session, terminal) = test.block_on(shell_session(&home, &workspace));
    let (_massorca, host) = paired_host(&test, &home);

    let listed = test
        .block_on(host.agent_sessions(None))
        .expect("the sessions");
    assert_eq!(listed.len(), 1, "{listed:?}");
    let shown = &listed[0];
    assert_eq!(shown.id, session);
    assert_eq!(shown.kind, "shell");
    assert_eq!(shown.workspace_id, workspace);
    assert_eq!(shown.execution_state, "live");
    assert_eq!(shown.terminal_id.as_deref(), Some(terminal.as_str()));
    assert!(shown.created_at_ms > 0, "{shown:?}");

    let in_workspace = test
        .block_on(host.agent_sessions(Some(workspace.clone())))
        .expect("the sessions of the workspace");
    assert_eq!(in_workspace.len(), 1, "{in_workspace:?}");
    test.block_on(stop(running));
}

#[test]
fn a_phone_reads_one_session_by_its_id_and_a_missing_one_is_named_by_its_code() {
    let (_temp, home) = temp_home();
    let test = Runtime::new().unwrap();
    let running = test.block_on(start(&home, 0));
    declare_shell_kind(&home);
    let workspace = test.block_on(folder_workspace(&home));
    let (session, terminal) = test.block_on(shell_session(&home, &workspace));
    let (_massorca, host) = paired_host(&test, &home);

    let read = test
        .block_on(host.agent_session(session.clone()))
        .expect("the session");
    assert_eq!(read.id, session);
    assert_eq!(read.execution_state, "live");
    assert_eq!(read.terminal_id.as_deref(), Some(terminal.as_str()));

    let missing = test
        .block_on(host.agent_session("00000000-0000-7000-8000-000000000000".to_owned()))
        .expect_err("no such session");
    assert_eq!(missing.code(), "agent.not_found", "{missing:?}");
    test.block_on(stop(running));
}

#[test]
fn an_ended_session_reads_as_exited_and_is_never_read_as_live() {
    let (_temp, home) = temp_home();
    let test = Runtime::new().unwrap();
    let running = test.block_on(start(&home, 0));
    declare_shell_kind(&home);
    let workspace = test.block_on(folder_workspace(&home));
    let (session, _terminal) = test.block_on(shell_session(&home, &workspace));
    let (_massorca, host) = paired_host(&test, &home);

    test.block_on(async {
        owner(&home)
            .await
            .agent_stop(&session, true)
            .await
            .expect("the session is stopped");
    });
    let ended = test.block_on(async {
        for _ in 0..300 {
            let read = host
                .agent_session(session.clone())
                .await
                .expect("the session");
            if read.execution_state != "live" {
                return read;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the stopped session still reads as live");
    });
    assert_eq!(ended.execution_state, "exited", "{ended:?}");
    test.block_on(stop(running));
}

#[test]
fn a_host_that_has_stopped_is_unreachable_for_its_sessions() {
    let (_temp, home) = temp_home();
    let test = Runtime::new().unwrap();
    let running = test.block_on(start(&home, 0));
    let (_massorca, host) = paired_host(&test, &home);
    test.block_on(stop(running));

    let error = test
        .block_on(host.agent_sessions(None))
        .expect_err("the host is gone");
    assert_eq!(error.code(), "unreachable", "{error:?}");
    assert!(error.is_transient(), "{error:?}");
}
