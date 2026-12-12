//! What an agent run reads of the sessions (decision 0191, G-d). Each test drives the function the handler calls, on a
//! real store-backed service, so removing the scope line from that function fails the test.

use std::path::PathBuf;
use std::sync::Arc;

use massorca_core_agents::{
    Agents, AgentsConfig, BuiltInPackages, RunIdentity, SearchEnv, VendorSearch,
};
use massorca_core_git::Git;
use massorca_core_store::{
    AgentSessionRow, ProjectKind, ProjectRow, RunMode, Store, WorkspaceKind, WorkspaceRow,
    WorkspaceState, now_ms,
};
use massorca_core_terminal::shell::EnvSnapshot;
use massorca_core_terminal::{ManagerConfig, TerminalBackend, TerminalManager};
use massorca_core_workspace::Workspaces;
use massorca_protocol::codes;
use massorca_protocol::methods::agents::{AgentDelegateParams, AgentSession, AgentWatchEvent};

use super::{
    Selection, changed_event, check_run_worktree_pick, session_list, session_tree,
    snapshot_after_lag,
};
use crate::permission::Principal;
use crate::permission::tests::run_principal;

/// Projects `proj-1` (workspaces `ws-1`, `ws-2`) and `proj-2` (workspace `ws-3`). Session `s-1` in `ws-1` is the root;
/// `s-2` (in `ws-2`) and `s-3` (in `ws-1`) are its children; `s-5` (in `ws-3`) is another child of it.
struct Fixture {
    agents: Agents,
    store: Store,
    _profile: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let store = Store::open_in_memory().unwrap();
    for project in ["proj-1", "proj-2"] {
        store
            .insert_project(&ProjectRow {
                id: project.to_owned(),
                kind: ProjectKind::Folder,
                path: format!("/p/{project}"),
                path_key: format!("/p/{project}"),
                name: project.to_owned(),
                workspaces_root: format!("/p/{project}-ws"),
                added_at: now_ms(),
                base_ref: None,
                icon: None,
            })
            .unwrap();
    }
    for (workspace, project) in [("ws-1", "proj-1"), ("ws-2", "proj-1"), ("ws-3", "proj-2")] {
        store
            .insert_workspace(&WorkspaceRow {
                in_place: false,
                id: workspace.to_owned(),
                project_id: project.to_owned(),
                kind: WorkspaceKind::Folder,
                name: workspace.to_owned(),
                path: format!("/w/{workspace}"),
                path_key: format!("/w/{workspace}"),
                branch: None,
                base_ref: None,
                created_branch: false,
                state: WorkspaceState::Ready,
                request_id: None,
                created_at: now_ms(),
                comment: None,
                name_generated: false,
            })
            .unwrap();
    }
    for (id, workspace, parent, created) in [
        ("s-1", "ws-1", None, 1),
        ("s-2", "ws-2", Some("s-1"), 2),
        ("s-3", "ws-1", Some("s-1"), 3),
        ("s-5", "ws-3", Some("s-1"), 4),
    ] {
        store
            .insert_agent_session(&AgentSessionRow {
                id: id.to_owned(),
                kind: "claude".to_owned(),
                workspace_id: workspace.to_owned(),
                parent_id: parent.map(str::to_owned),
                title: None,
                read_only: false,
                agent_ref: None,
                terminal_id: None,
                request_id: None,
                created_at: created,
                exit: None,
                activity: None,
                result: None,
                brought_back_at: None,
                holds_secrets: false,
                mode: RunMode::default(),
                pending_permission_mode: None,
                retained: false,
                released_at: None,
                unlisted: false,
                side_question_of: None,
            })
            .unwrap();
    }
    let shared = store.clone();
    let profile = tempfile::tempdir().unwrap();
    let workspaces = Arc::new(Workspaces::new(
        store.clone(),
        Git::with_binary("git"),
        profile.path().join("workspaces"),
    ));
    let agents = Agents::new(AgentsConfig {
        store,
        terminals: TerminalBackend::Embedded(TerminalManager::new(ManagerConfig::new(
            EnvSnapshot::current(),
            "test",
        ))),
        workspaces,
        profile_dir: profile.path().to_path_buf(),
        massorca_bin: PathBuf::from("massorca"),
        conversations_default: profile.path().join("Conversations"),
        env_provider: None,
        kind_packages: Arc::new(BuiltInPackages),
        vendor_env: None,
        vendor_search: VendorSearch::fixed(SearchEnv::current()),
        kind_settings: None,
    });
    Fixture {
        agents,
        store: shared,
        _profile: profile,
    }
}

/// The owner's service, as seen by a run of `session` in `workspace` of `project`.
fn as_run(
    fixture: &Fixture,
    session: &str,
    workspace: &str,
    project: &str,
    workspace_only: bool,
) -> Agents {
    fixture.agents.for_caller(Some(Arc::new(RunIdentity {
        session: session.to_owned(),
        workspace: workspace.to_owned(),
        project: project.to_owned(),
        workspace_only,
    })))
}

fn sorted_ids(sessions: &[AgentSession]) -> Vec<&str> {
    let mut ids: Vec<&str> = sessions.iter().map(|session| session.id.as_str()).collect();
    ids.sort_unstable();
    ids
}

#[test]
fn a_workspace_only_run_cannot_read_a_tree_whose_root_lies_outside_its_scope() {
    let fixture = fixture();
    // S-2 in ws-2 is a child of s-1 in ws-1, which a conversation run may not see.
    let run = as_run(&fixture, "s-2", "ws-2", "proj-1", true);
    let error = session_tree(&run, "s-2").unwrap_err();
    assert_eq!(error.code, codes::PERMISSION_RUN_SCOPE);
}

#[test]
fn a_project_run_reads_only_the_children_of_its_root_that_lie_in_its_scope() {
    let fixture = fixture();
    let run = as_run(&fixture, "s-1", "ws-1", "proj-1", false);
    let tree = session_tree(&run, "s-1").unwrap();
    assert_eq!(tree.root.id, "s-1");
    // s-5 is a child of s-1 in proj-2, outside the run's project.
    assert_eq!(sorted_ids(&tree.children), vec!["s-2", "s-3"]);
}

#[test]
fn the_owner_reads_the_whole_tree() {
    let fixture = fixture();
    let tree = session_tree(&fixture.agents, "s-2").unwrap();
    assert_eq!(tree.root.id, "s-1");
    assert_eq!(sorted_ids(&tree.children), vec!["s-2", "s-3", "s-5"]);
}

/// A watch over every session, which the run's scope narrows.
fn every_session() -> Selection {
    Selection {
        workspace_id: None,
        session_id: None,
    }
}

#[test]
fn agent_list_shows_a_run_only_the_sessions_its_scope_permits() {
    let fixture = fixture();
    let project_run = as_run(&fixture, "s-1", "ws-1", "proj-1", false);
    let listed = session_list(&project_run, None, false).unwrap();
    assert_eq!(sorted_ids(&listed), vec!["s-1", "s-2", "s-3"]);
    let conversation = as_run(&fixture, "s-2", "ws-2", "proj-1", true);
    let listed = session_list(&conversation, None, false).unwrap();
    assert_eq!(sorted_ids(&listed), vec!["s-2"]);
    let listed = session_list(&fixture.agents, None, false).unwrap();
    assert_eq!(sorted_ids(&listed), vec!["s-1", "s-2", "s-3", "s-5"]);
}

#[test]
fn a_watch_snapshot_holds_only_the_sessions_the_run_may_see() {
    let fixture = fixture();
    let conversation = as_run(&fixture, "s-2", "ws-2", "proj-1", true);
    let AgentWatchEvent::Snapshot { sessions } = every_session().snapshot(&conversation).unwrap()
    else {
        panic!("a watch opens with a snapshot");
    };
    assert_eq!(sorted_ids(&sessions), vec!["s-2"]);
}

#[tokio::test]
async fn a_watch_snapshot_after_a_lag_holds_only_the_sessions_the_run_may_see() {
    let fixture = fixture();
    let conversation = as_run(&fixture, "s-2", "ws-2", "proj-1", true);
    let Some(AgentWatchEvent::Snapshot { sessions }) =
        snapshot_after_lag(&every_session(), &conversation).await
    else {
        panic!("a lagged watch is sent a snapshot");
    };
    assert_eq!(sorted_ids(&sessions), vec!["s-2"]);
}

#[tokio::test]
async fn a_changed_session_reaches_a_watch_only_when_its_run_may_see_it() {
    let fixture = fixture();
    let conversation = as_run(&fixture, "s-2", "ws-2", "proj-1", true);
    let outside = Box::new(fixture.agents.show("s-3").unwrap());
    assert!(
        changed_event(&every_session(), &conversation, outside)
            .await
            .is_none()
    );
    let own = Box::new(fixture.agents.show("s-2").unwrap());
    let Some(AgentWatchEvent::Changed { session }) =
        changed_event(&every_session(), &conversation, own).await
    else {
        panic!("a change to its own session reaches the run");
    };
    assert_eq!(session.id, "s-2");
    let owner_sees = Box::new(fixture.agents.show("s-5").unwrap());
    assert!(
        changed_event(&every_session(), &fixture.agents, owner_sees)
            .await
            .is_some()
    );
}

/// A run's writing pick of `parent`'s workspace (decision 0195).
fn pick_of(parent: &str) -> AgentDelegateParams {
    AgentDelegateParams {
        parent: parent.to_owned(),
        prompt: "change the tests".to_owned(),
        kind: None,
        name: None,
        title: None,
        read_only: false,
        same_workspace: true,
        token: None,
        request_id: None,
        permission_mode: None,
        model: None,
        effort: None,
        fast: None,
        auto: false,
        unlisted: false,
    }
}

/// Parent `s-wt` works in a worktree (`ws-wt`) and parent `s-1` in a plain folder (`ws-1`): the pick is checked against the
/// kind of the parent's workspace, as the handler checks it (decision 0195).
#[test]
fn a_run_pick_is_refused_for_a_worktree_parent_and_allowed_for_a_folder_parent() {
    let fixture = fixture();
    fixture
        .store
        .insert_workspace(&WorkspaceRow {
            in_place: false,
            id: "ws-wt".to_owned(),
            project_id: "proj-1".to_owned(),
            kind: WorkspaceKind::Worktree,
            name: "ws-wt".to_owned(),
            path: "/w/ws-wt".to_owned(),
            path_key: "/w/ws-wt".to_owned(),
            branch: Some("feature".to_owned()),
            base_ref: None,
            created_branch: true,
            state: WorkspaceState::Ready,
            request_id: None,
            created_at: now_ms(),
            comment: None,
            name_generated: false,
        })
        .unwrap();
    fixture
        .store
        .insert_agent_session(&AgentSessionRow {
            id: "s-wt".to_owned(),
            kind: "claude".to_owned(),
            workspace_id: "ws-wt".to_owned(),
            parent_id: None,
            title: None,
            read_only: false,
            agent_ref: None,
            terminal_id: None,
            request_id: None,
            created_at: 5,
            exit: None,
            activity: None,
            result: None,
            brought_back_at: None,
            holds_secrets: false,
            mode: RunMode::default(),
            pending_permission_mode: None,
            retained: false,
            released_at: None,
            unlisted: false,
            side_question_of: None,
        })
        .unwrap();
    let run = run_principal();
    let check = |principal: &Principal, parent: &str| {
        check_run_worktree_pick(&fixture.agents, &fixture.store, principal, &pick_of(parent))
    };

    let refused = check(&run, "s-wt").expect_err("a worktree parent refuses the run's pick");
    assert_eq!(refused.code, codes::PERMISSION_RUN_SCOPE);
    assert_eq!(check(&run, "s-1"), Ok(()));
    assert_eq!(check(&Principal::Owner, "s-wt"), Ok(()));
}
