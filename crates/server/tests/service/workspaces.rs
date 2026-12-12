//! Workspaces over the wire: create, list, show and remove for worktrees and folders, their events in order,
//! and their refusals.

use std::path::Path;
use std::time::Duration;

use massorca_client::Subscription;
use massorca_protocol::methods::events::{
    ChangeEvent, TOPIC_WORKSPACE_CREATED, TOPIC_WORKSPACE_REMOVED, TOPIC_WORKSPACE_REMOVING,
    TOPIC_WORKSPACE_UPDATED,
};
use massorca_protocol::methods::projects::{
    self, Project, ProjectAddParams, ProjectKind, ProjectRemoveParams,
};
use massorca_protocol::methods::workspaces::{
    self, Workspace, WorkspaceCreateParams, WorkspaceKind, WorkspaceList, WorkspaceListParams,
    WorkspaceRef, WorkspaceRemoveParams, WorkspaceRemoved, WorkspaceRenameParams, WorkspaceState,
    WorkspaceUpdateParams,
};
use massorca_protocol::{capabilities, codes};
use tokio::time::timeout;

use massorca_core_store::{
    AgentSessionRow, RunExit, RunExitReason, RunMode, Store, new_id, now_ms,
};

use super::common::{connect, profile, remote_code, start, stop, temp_home};

pub(super) fn git_repo(dir: &Path) {
    std::fs::create_dir_all(dir).expect("create repository dir");
    git(dir, &["init", "-q"]);
    std::fs::write(dir.join("README.md"), "hello\n").expect("write readme");
    git(dir, &["add", "README.md"]);
    git(dir, &["commit", "-q", "-m", "initial"]);
}

pub(super) fn git(dir: &Path, args: &[&str]) {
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

pub(super) fn create_params(project: &str, name: &str) -> WorkspaceCreateParams {
    WorkspaceCreateParams {
        startup_agent: None,
        in_place: false,
        project: project.to_owned(),
        name: name.to_owned(),
        branch: None,
        base: None,
        existing_branch: false,
        refresh_base: false,
        path: None,
        request_id: None,
        no_setup: false,
        unique_name: false,
        name_generated: false,
    }
}

pub(super) fn remove_params(workspace: &str, force: bool) -> WorkspaceRemoveParams {
    WorkspaceRemoveParams {
        workspace: workspace.to_owned(),
        force,
        discard_ignored: false,
        forget_orphan: false,
        with_children: false,
        allow_failed_archive: false,
    }
}

pub(super) async fn next_event(events: &mut Subscription) -> ChangeEvent {
    timeout(Duration::from_secs(10), events.next_as::<ChangeEvent>())
        .await
        .expect("the event arrives")
        .expect("stream open")
        .expect("event decodes")
}

/// A git project at `repo` whose workspaces go under `<home>/ws`.
pub(super) async fn add_repo_project(
    client: &massorca_client::Client,
    home: &Path,
    repo: &Path,
) -> Project {
    client
        .call(
            projects::ADD,
            &ProjectAddParams {
                icon: None,
                path: repo.to_str().expect("utf-8").to_owned(),
                name: None,
                kind: None,
                workspaces_root: Some(home.join("ws").to_str().expect("utf-8").to_owned()),
            },
        )
        .await
        .expect("add project")
}

#[tokio::test]
async fn a_worktree_is_created_listed_shown_and_removed_with_its_events_in_order() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_repo_project(&client, home.path(), &repo).await;
    let mut events = client.subscribe_events().await.expect("subscribe");

    let created: Workspace = client
        .call(workspaces::CREATE, &create_params(&project.name, "feature"))
        .await
        .expect("create");
    assert_eq!(created.kind, WorkspaceKind::Worktree);
    assert!(Path::new(&created.path).is_dir());
    assert_eq!(
        next_event(&mut events).await,
        ChangeEvent {
            topic: TOPIC_WORKSPACE_CREATED.to_owned(),
            id: created.id.clone()
        }
    );

    let list: WorkspaceList = client
        .call(
            workspaces::LIST,
            &WorkspaceListParams {
                project: Some(project.id.clone()),
                include_archived: false,
                parent: None,
            },
        )
        .await
        .expect("list");
    assert_eq!(list.workspaces, vec![created.clone()]);
    let shown: Workspace = client
        .call(
            workspaces::SHOW,
            &WorkspaceRef {
                workspace: "feature".to_owned(),
            },
        )
        .await
        .expect("show by name");
    assert_eq!(shown, created);

    let removed: WorkspaceRemoved = client
        .call(workspaces::REMOVE, &remove_params(&created.id, false))
        .await
        .expect("remove");
    assert!(removed.branch_deleted);
    assert!(!removed.directory_kept);
    assert_eq!(
        next_event(&mut events).await,
        ChangeEvent {
            topic: TOPIC_WORKSPACE_REMOVING.to_owned(),
            id: created.id.clone()
        }
    );
    assert_eq!(
        next_event(&mut events).await,
        ChangeEvent {
            topic: TOPIC_WORKSPACE_REMOVED.to_owned(),
            id: created.id.clone()
        }
    );
    assert!(!Path::new(&created.path).exists());
    stop(running).await;
}

/// The full id of `HEAD` in `dir`.
fn head_of(dir: &Path) -> String {
    let output = massorca_process::command("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(dir)
        .output()
        .expect("spawn git");
    String::from_utf8(output.stdout)
        .expect("utf-8")
        .trim()
        .to_owned()
}

/// Pushes one commit to the branch `origin` holds, from a second clone of it.
fn push_new_commit(home: &Path, origin: &Path) {
    let other = home.join("other");
    git(
        home,
        &[
            "clone",
            "-q",
            origin.to_str().expect("utf-8"),
            other.to_str().expect("utf-8"),
        ],
    );
    std::fs::write(other.join("next.txt"), "next\n").expect("write file");
    git(&other, &["add", "next.txt"]);
    git(&other, &["commit", "-q", "-m", "next"]);
    git(&other, &["push", "-q", "origin", "HEAD"]);
}

#[tokio::test]
async fn a_refresh_base_create_starts_from_the_remote_branch_and_a_plain_one_from_the_local_copy() {
    let home = temp_home();
    let seed = home.path().join("seed");
    git_repo(&seed);
    let origin = home.path().join("origin.git");
    git(
        home.path(),
        &[
            "clone",
            "-q",
            "--bare",
            seed.to_str().expect("utf-8"),
            origin.to_str().expect("utf-8"),
        ],
    );
    let repo = home.path().join("repo");
    git(
        home.path(),
        &[
            "clone",
            "-q",
            origin.to_str().expect("utf-8"),
            repo.to_str().expect("utf-8"),
        ],
    );
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_repo_project(&client, home.path(), &repo).await;
    let local = head_of(&repo);
    push_new_commit(home.path(), &origin);
    let remote = head_of(&origin);

    let plain: Workspace = client
        .call(workspaces::CREATE, &create_params(&project.name, "plain"))
        .await
        .expect("plain create");
    assert_eq!(head_of(Path::new(&plain.path)), local);

    let mut refresh = create_params(&project.name, "fresh");
    refresh.refresh_base = true;
    let fresh: Workspace = client
        .call(workspaces::CREATE, &refresh)
        .await
        .expect("refreshing create");
    assert_eq!(head_of(Path::new(&fresh.path)), remote);
    stop(running).await;
}

#[tokio::test]
async fn unique_name_moves_a_taken_name_on_and_a_typed_name_alone_is_still_refused() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    assert!(client.has_capability(capabilities::WORKSPACE_UNIQUE_NAME));
    let project = add_repo_project(&client, home.path(), &repo).await;
    let first: Workspace = client
        .call(workspaces::CREATE, &create_params(&project.name, "explore"))
        .await
        .expect("first create");

    let refused = client
        .call::<_, Workspace>(workspaces::CREATE, &create_params(&project.name, "explore"))
        .await
        .expect_err("a typed name alone is refused");
    assert_eq!(remote_code(&refused), codes::WORKSPACE_NAME_TAKEN);

    let mut unique = create_params(&project.name, "explore");
    unique.unique_name = true;
    let second: Workspace = client
        .call(workspaces::CREATE, &unique)
        .await
        .expect("unique create");
    assert_eq!(first.name, "explore");
    assert_eq!(second.name, "explore-2");
    assert_eq!(second.branch.as_deref(), Some("explore-2"));
    stop(running).await;
}

#[tokio::test]
async fn rename_replaces_a_generated_name_and_its_branch_and_publishes_workspace_updated() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    assert!(client.has_capability(capabilities::WORKSPACE_RENAME));
    let project = add_repo_project(&client, home.path(), &repo).await;
    let typed: Workspace = client
        .call(workspaces::CREATE, &create_params(&project.name, "typed"))
        .await
        .expect("typed create");
    let generated: Workspace = client
        .call(workspaces::CREATE, &create_params(&project.name, ""))
        .await
        .expect("generated create");
    assert!(generated.name_generated);
    let mut events = client.subscribe_events().await.expect("subscribe");
    let rename = |workspace: &str| WorkspaceRenameParams {
        workspace: workspace.to_owned(),
        name: "fix-login".to_owned(),
        from_generated: true,
        expected_branch: None,
    };

    let refused = client
        .call::<_, Workspace>(workspaces::RENAME, &rename(&typed.id))
        .await
        .expect_err("a typed name is never renamed");
    assert_eq!(remote_code(&refused), codes::WORKSPACE_NAME_NOT_GENERATED);

    let renamed: Workspace = client
        .call(workspaces::RENAME, &rename(&generated.id))
        .await
        .expect("rename");
    assert_eq!(renamed.name, "fix-login");
    assert_eq!(renamed.branch.as_deref(), Some("fix-login"));
    assert_eq!(renamed.path, generated.path);
    let event = timeout(Duration::from_secs(5), events.next_as::<ChangeEvent>())
        .await
        .expect("the event arrives")
        .expect("stream open")
        .expect("event decodes");
    assert_eq!(
        event,
        ChangeEvent {
            topic: TOPIC_WORKSPACE_UPDATED.to_owned(),
            id: generated.id.clone()
        }
    );
    stop(running).await;
}

#[tokio::test]
async fn a_locked_worktree_reports_its_lock_reason_in_list_and_show() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_repo_project(&client, home.path(), &repo).await;
    let created: Workspace = client
        .call(workspaces::CREATE, &create_params(&project.name, "usb"))
        .await
        .expect("create");
    git(
        &repo,
        &[
            "worktree",
            "lock",
            "--reason",
            "on a usb disk",
            created.path.as_str(),
        ],
    );

    let list: WorkspaceList = client
        .call(
            workspaces::LIST,
            &WorkspaceListParams {
                project: Some(project.id.clone()),
                include_archived: false,
                parent: None,
            },
        )
        .await
        .expect("list");
    assert_eq!(list.workspaces[0].locked.as_deref(), Some("on a usb disk"));
    let shown: Workspace = client
        .call(
            workspaces::SHOW,
            &WorkspaceRef {
                workspace: "usb".to_owned(),
            },
        )
        .await
        .expect("show");
    assert_eq!(shown.locked.as_deref(), Some("on a usb disk"));
    stop(running).await;
}

#[tokio::test]
async fn a_folder_workspace_is_forgotten_on_removal_and_its_directory_stays() {
    let home = temp_home();
    let folder = home.path().join("notes");
    std::fs::create_dir_all(&folder).expect("create folder");
    std::fs::write(folder.join("notes.txt"), "keep").expect("write notes");
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project: Project = client
        .call(
            projects::ADD,
            &ProjectAddParams {
                icon: None,
                path: folder.to_str().expect("utf-8").to_owned(),
                name: None,
                kind: Some(ProjectKind::Folder),
                workspaces_root: None,
            },
        )
        .await
        .expect("add folder project");
    let created: Workspace = client
        .call(workspaces::CREATE, &create_params(&project.name, "main"))
        .await
        .expect("create folder workspace");
    assert_eq!(created.kind, WorkspaceKind::Folder);

    let removed: WorkspaceRemoved = client
        .call(workspaces::REMOVE, &remove_params("main", false))
        .await
        .expect("remove");

    assert!(removed.directory_kept);
    assert!(folder.join("notes.txt").is_file());
    let gone = client
        .call::<_, Workspace>(
            workspaces::SHOW,
            &WorkspaceRef {
                workspace: "main".to_owned(),
            },
        )
        .await
        .expect_err("forgotten");
    assert_eq!(remote_code(&gone), codes::WORKSPACE_NOT_FOUND);
    stop(running).await;
}

#[tokio::test]
async fn a_dirty_worktree_is_refused_and_a_project_with_workspaces_cannot_be_removed() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_repo_project(&client, home.path(), &repo).await;
    let created: Workspace = client
        .call(workspaces::CREATE, &create_params(&project.name, "dirty"))
        .await
        .expect("create");
    std::fs::write(Path::new(&created.path).join("scratch.txt"), "work").expect("write change");

    let refused = client
        .call::<_, WorkspaceRemoved>(workspaces::REMOVE, &remove_params("dirty", false))
        .await
        .expect_err("dirty");
    assert_eq!(remote_code(&refused), codes::WORKSPACE_DIRTY);
    let after_refusal: Workspace = client
        .call(
            workspaces::SHOW,
            &WorkspaceRef {
                workspace: created.id.clone(),
            },
        )
        .await
        .expect("show after refusal");
    assert_eq!(after_refusal.state, WorkspaceState::Ready);

    let blocked = client
        .call::<_, Project>(
            projects::REMOVE,
            &ProjectRemoveParams {
                project: project.id.clone(),
                forget_workspaces: false,
            },
        )
        .await
        .expect_err("project with workspaces");
    assert_eq!(remote_code(&blocked), codes::PROJECT_HAS_WORKSPACES);

    let forced: WorkspaceRemoved = client
        .call(workspaces::REMOVE, &remove_params(&created.id, true))
        .await
        .expect("forced removal");
    assert!(!forced.directory_kept);
    assert!(!Path::new(&created.path).exists());
    stop(running).await;
}

#[tokio::test]
async fn ignored_files_refuse_removal_over_the_wire_until_discard_ignored_is_sent() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo);
    std::fs::write(
        repo.join(".gitignore"),
        "*.env
",
    )
    .expect("write ignore rules");
    git(&repo, &["add", ".gitignore"]);
    git(&repo, &["commit", "-q", "-m", "ignore env files"]);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_repo_project(&client, home.path(), &repo).await;
    let created: Workspace = client
        .call(workspaces::CREATE, &create_params(&project.name, "ignored"))
        .await
        .expect("create");
    std::fs::write(Path::new(&created.path).join("secrets.env"), "key").expect("write ignored");

    let refused = client
        .call::<_, WorkspaceRemoved>(workspaces::REMOVE, &remove_params("ignored", true))
        .await
        .expect_err("ignored files");
    assert_eq!(remote_code(&refused), codes::WORKSPACE_IGNORED_FILES);

    let removed: WorkspaceRemoved = client
        .call(
            workspaces::REMOVE,
            &WorkspaceRemoveParams {
                workspace: "ignored".to_owned(),
                force: true,
                discard_ignored: true,
                forget_orphan: false,
                with_children: false,
                allow_failed_archive: false,
            },
        )
        .await
        .expect("removal with discard_ignored");
    assert!(!removed.directory_kept);
    assert!(!Path::new(&created.path).exists());
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_workspace_stops_its_terminals_first() {
    use massorca_protocol::methods::terminals::{
        self, Terminal, TerminalCreateParams, TerminalList, TerminalListParams, TerminalState,
    };

    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_repo_project(&client, home.path(), &repo).await;
    let created: Workspace = client
        .call(workspaces::CREATE, &create_params(&project.name, "busy"))
        .await
        .expect("create");
    let terminal: Terminal = client
        .call(
            terminals::CREATE,
            &TerminalCreateParams {
                workspace: created.id.clone(),
                shell: None,
                cwd: None,
                env: std::collections::BTreeMap::new(),
                cols: None,
                rows: None,
                title: None,
                request_id: None,
                include_secrets: false,
            },
        )
        .await
        .expect("a terminal starts in the workspace");
    assert_eq!(terminal.state, TerminalState::Live);

    let _: WorkspaceRemoved = client
        .call(workspaces::REMOVE, &remove_params(&created.id, false))
        .await
        .expect("the removal stops the terminal, then removes the worktree");
    assert!(!Path::new(&created.path).exists());
    let listed: TerminalList = client
        .call(terminals::LIST, &TerminalListParams { workspace: None })
        .await
        .expect("list");
    assert!(
        listed
            .terminals
            .iter()
            .all(|listed| listed.id != terminal.id),
        "the stopped terminal and its output are forgotten with the workspace: {listed:?}"
    );
    stop(running).await;
}

/// An ended session of `workspace`, written to the store directly, released with archived output `text`.
fn released_session(store: &Store, workspace: &str, text: &str) -> String {
    let row = AgentSessionRow {
        id: new_id(),
        kind: "fake".to_owned(),
        workspace_id: workspace.to_owned(),
        parent_id: None,
        title: None,
        read_only: true,
        agent_ref: None,
        terminal_id: None,
        request_id: None,
        created_at: now_ms(),
        exit: Some(RunExit {
            code: Some(0),
            signal: None,
            reason: RunExitReason::Exited,
            at: now_ms(),
        }),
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
    };
    store.insert_agent_session(&row).expect("session");
    assert!(
        store
            .release_agent_session(&row.id, text, false, now_ms())
            .expect("the release is recorded")
    );
    row.id
}

#[tokio::test]
async fn removing_a_workspace_deletes_the_archived_output_of_its_sessions_only() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let project = add_repo_project(&client, home.path(), &repo).await;
    let mut ids = Vec::new();
    for name in ["gone", "kept"] {
        let created: Workspace = client
            .call(workspaces::CREATE, &create_params(&project.name, name))
            .await
            .expect("create");
        ids.push(created.id);
    }
    let store = Store::open(profile(home.path(), "default").store_path()).expect("the store");
    let gone = released_session(&store, &ids[0], "output of the removed workspace");
    let kept = released_session(&store, &ids[1], "output of the other workspace");

    let _: WorkspaceRemoved = client
        .call(workspaces::REMOVE, &remove_params(&ids[0], false))
        .await
        .expect("remove");

    assert!(
        store
            .get_agent_session_archive(&gone)
            .expect("read")
            .is_none(),
        "the removed workspace's archived output is deleted"
    );
    assert!(
        store.get_agent_session(&gone).expect("read").is_none(),
        "its session rows go with the workspace row"
    );
    let other = store
        .get_agent_session_archive(&kept)
        .expect("read")
        .expect("the other workspace's archive stays");
    assert_eq!(other.text, "output of the other workspace");
    stop(running).await;
}

#[tokio::test]
async fn current_names_the_workspace_that_holds_a_directory_and_refuses_one_outside_all() {
    use massorca_protocol::methods::workspaces::WorkspaceCurrentParams;

    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    assert!(
        client
            .welcome()
            .capabilities
            .iter()
            .any(|name| name == massorca_protocol::capabilities::WORKSPACE_CURRENT),
        "the service offers workspace-current/1"
    );
    let project = add_repo_project(&client, home.path(), &repo).await;
    let created: Workspace = client
        .call(workspaces::CREATE, &create_params(&project.name, "deep"))
        .await
        .expect("create");
    let inside = Path::new(&created.path).join("src");
    std::fs::create_dir_all(&inside).expect("create subdirectory");

    let found: Workspace = client
        .call(
            workspaces::CURRENT,
            &WorkspaceCurrentParams {
                path: inside.to_str().expect("utf-8").to_owned(),
            },
        )
        .await
        .expect("the subdirectory is inside the worktree");
    assert_eq!(found.id, created.id);

    let outside = home.path().join("elsewhere");
    std::fs::create_dir_all(&outside).expect("create directory");
    let refused = client
        .call::<_, Workspace>(
            workspaces::CURRENT,
            &WorkspaceCurrentParams {
                path: outside.to_str().expect("utf-8").to_owned(),
            },
        )
        .await;
    assert_eq!(
        remote_code(&refused.expect_err("outside")),
        codes::WORKSPACE_NOT_FOUND
    );
    stop(running).await;
}

#[tokio::test]
async fn an_in_place_workspace_is_the_project_checkout_and_removing_it_only_forgets_it() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo);
    git(&repo, &["checkout", "-q", "-b", "main"]);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    assert!(
        client
            .welcome()
            .capabilities
            .iter()
            .any(|name| name == capabilities::WORKSPACE_IN_PLACE),
        "the service offers workspace-in-place/1"
    );
    let project = add_repo_project(&client, home.path(), &repo).await;
    let mut events = client.subscribe_events().await.expect("subscribe");
    let mut params = create_params(&project.name, "");
    params.in_place = true;

    let created = client
        .workspace_create(&params)
        .await
        .expect("create in place");
    assert!(created.in_place);
    assert_eq!(created.kind, WorkspaceKind::Worktree);
    assert_eq!(created.branch.as_deref(), Some("main"));
    assert!(created.setup.is_none(), "no worktree, so no setup script");
    assert_eq!(
        next_event(&mut events).await,
        ChangeEvent {
            topic: TOPIC_WORKSPACE_CREATED.to_owned(),
            id: created.id.clone()
        }
    );
    let again = client
        .workspace_create(&params)
        .await
        .expect("a repeat returns the same workspace");
    assert_eq!(again.id, created.id);
    assert_eq!(next_event(&mut events).await.topic, TOPIC_WORKSPACE_CREATED);

    let mut with_branch = params.clone();
    with_branch.branch = Some("topic".to_owned());
    let refused = client.workspace_create(&with_branch).await;
    assert_eq!(
        remote_code(&refused.expect_err("refused")),
        codes::REQUEST_INVALID_PARAMS
    );

    let removed: WorkspaceRemoved = client
        .call(workspaces::REMOVE, &remove_params(&created.id, false))
        .await
        .expect("remove");
    assert!(removed.directory_kept);
    assert!(!removed.branch_deleted);
    assert!(repo.join("README.md").is_file());
    assert_eq!(
        next_event(&mut events).await.topic,
        TOPIC_WORKSPACE_REMOVING
    );
    assert_eq!(next_event(&mut events).await.topic, TOPIC_WORKSPACE_REMOVED);
    stop(running).await;
}

#[tokio::test]
async fn workspace_update_sets_publishes_persists_and_clears_row_name() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo);
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    assert!(client.has_capability(capabilities::WORKSPACE_ROW_NAME));
    let project = add_repo_project(&client, home.path(), &repo).await;
    let created: Workspace = client
        .call(workspaces::CREATE, &create_params(&project.name, "feature"))
        .await
        .expect("create");
    let mut events = client.subscribe_events().await.expect("subscribe");

    let updated = client
        .workspace_update(&WorkspaceUpdateParams {
            workspace: created.id.clone(),
            name: None,
            comment: None,
            row_name: Some("  Billing fix  ".to_owned()),
        })
        .await
        .expect("set row_name");
    assert_eq!(updated.row_name.as_deref(), Some("Billing fix"));
    assert_eq!(updated.name, "feature");
    assert_eq!(
        next_event(&mut events).await,
        ChangeEvent {
            topic: TOPIC_WORKSPACE_UPDATED.to_owned(),
            id: created.id.clone(),
        }
    );

    let bad = client
        .workspace_update(&WorkspaceUpdateParams {
            workspace: created.id.clone(),
            name: None,
            comment: None,
            row_name: Some("line1\nline2".to_owned()),
        })
        .await
        .expect_err("newline rejected");
    assert_eq!(remote_code(&bad), codes::REQUEST_INVALID_PARAMS);

    drop(events);
    drop(client);
    stop(running).await;

    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let shown = client
        .workspace_show(&WorkspaceRef {
            workspace: created.id.clone(),
        })
        .await
        .expect("show after restart");
    assert_eq!(shown.row_name.as_deref(), Some("Billing fix"));
    let listed = client
        .workspace_list(&WorkspaceListParams {
            project: Some(project.id.clone()),
            include_archived: false,
            parent: None,
        })
        .await
        .expect("list after restart");
    assert_eq!(
        listed.workspaces[0].row_name.as_deref(),
        Some("Billing fix")
    );

    let cleared = client
        .workspace_update(&WorkspaceUpdateParams {
            workspace: created.id.clone(),
            name: None,
            comment: None,
            row_name: Some(String::new()),
        })
        .await
        .expect("clear row_name");
    assert_eq!(cleared.row_name, None);
    stop(running).await;
}
