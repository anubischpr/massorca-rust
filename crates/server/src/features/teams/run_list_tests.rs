//! What an agent run reads of Bot Teams (decision 0191, G-d), through the functions the handlers call with the request's
//! agents handle, which carries the caller: `team.list`, `team.show`, `task.list`, `team.board`, `team.project_list`,
//! and the reads of a team's own records (bots, memory, room, routines, delegations).

use std::path::Path;
use std::sync::Arc;

use massorca_core_agents::RunIdentity;
use massorca_core_git::Git;
use massorca_core_store::{AgentSessionRow, RunMode, TeamProjectRow, new_id, now_ms};
use massorca_core_workspace::Workspaces;
use massorca_protocol::codes;
use massorca_protocol::methods::tasks::TaskListParams;
use massorca_protocol::methods::team_room::{
    TeamRoomListParams, TeamRoomMentionsParams, TeamRoomResolveParams,
};
use massorca_protocol::methods::teams::{
    BoardParams, RoutineRunsParams, TeamMemoryListParams, TeamRef,
};

use super::scope_tests::{board, task};
use super::*;
use crate::features::teams::task_start::run_scope_tests::agents_over;

/// The owner's agents handle, or the handle of a run of `session` in `workspace` of `project`.
struct Callers {
    owner: Agents,
}

impl Callers {
    fn new(store: &Store, root: &Path) -> Self {
        Self {
            owner: agents_over(store, root),
        }
    }

    fn run(&self, session: &str, workspace: &str, project: &str, workspace_only: bool) -> Agents {
        self.owner.for_caller(Some(Arc::new(RunIdentity {
            session: session.to_owned(),
            workspace: workspace.to_owned(),
            project: project.to_owned(),
            workspace_only,
        })))
    }

    /// A run of project `app`, which team a links.
    fn app_run(&self) -> Agents {
        self.run("app-run", "app-wt", "app", false)
    }

    /// A run in team a's folder that is no task's session: place-only reads.
    fn folder_run(&self) -> Agents {
        self.run("folder-run", "folder-a", "bot-teams", true)
    }

    /// A run of a project no team uses.
    fn stranger(&self) -> Agents {
        self.run("stranger", "x-wt", "x", false)
    }
}

/// A session of the agents core running in `workspace`.
fn session_in(store: &Store, workspace: &str) -> String {
    let session = AgentSessionRow {
        id: new_id(),
        kind: "fake".to_owned(),
        workspace_id: workspace.to_owned(),
        parent_id: None,
        title: None,
        read_only: false,
        agent_ref: None,
        terminal_id: None,
        request_id: None,
        created_at: 1,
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
    };
    store.insert_agent_session(&session).unwrap();
    session.id
}

/// Team a's project `notes` links no project, so it runs in team a's folder; `linked` runs in project `app`.
fn team_project(store: &Store, id: &str, team: &str, source: Option<&str>) {
    store
        .insert_team_project(&TeamProjectRow {
            id: id.to_owned(),
            team_id: team.to_owned(),
            name: id.to_owned(),
            goal: String::new(),
            brief: String::new(),
            created_at: now_ms(),
            source_project_id: source.map(str::to_owned),
            code_source: None,
            archived_at: None,
        })
        .unwrap();
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

fn team_ids(store: &Store, agents: &Agents) -> Vec<String> {
    sorted(
        team::list_teams(store, agents)
            .unwrap()
            .teams
            .into_iter()
            .map(|team| team.id)
            .collect(),
    )
}

fn task_ids(store: &Store, agents: &Agents, team: Option<&str>) -> Vec<String> {
    sorted(
        task::list_tasks(
            store,
            agents,
            TaskListParams {
                team: team.map(str::to_owned),
                project: None,
                bot: None,
                column: None,
            },
        )
        .unwrap()
        .tasks
        .into_iter()
        .map(|task| task.id)
        .collect(),
    )
}

fn card_ids(store: &Store, agents: &Agents, team: &str) -> Vec<String> {
    sorted(
        board::board_of(
            store,
            agents,
            BoardParams {
                team: team.to_owned(),
                project: None,
            },
        )
        .unwrap()
        .columns
        .into_iter()
        .flat_map(|column| column.cards)
        .map(|card| card.id)
        .collect(),
    )
}

fn project_ids(store: &Store, agents: &Agents, workspaces: &Workspaces, team: &str) -> Vec<String> {
    sorted(
        team_project::list_projects(
            store,
            agents,
            workspaces,
            &TeamRef {
                team: team.to_owned(),
            },
        )
        .unwrap()
        .projects
        .into_iter()
        .map(|project| project.id)
        .collect(),
    )
}

fn workspaces_over(store: &Store, root: &Path) -> Workspaces {
    Workspaces::new(
        store.clone(),
        Git::with_binary("git"),
        root.join("workspaces"),
    )
}

#[test]
fn a_run_lists_only_the_teams_with_a_place_in_its_scope() {
    let store = board();
    let root = tempfile::tempdir().unwrap();
    let callers = Callers::new(&store, root.path());
    assert_eq!(team_ids(&store, &callers.app_run()), vec!["a"]);
    assert_eq!(team_ids(&store, &callers.folder_run()), vec!["a"]);
    assert!(team_ids(&store, &callers.stranger()).is_empty());
    assert_eq!(team_ids(&store, &callers.owner), vec!["a", "b"]);
}

#[test]
fn a_run_is_refused_a_team_with_no_place_in_its_scope() {
    let store = board();
    let root = tempfile::tempdir().unwrap();
    let callers = Callers::new(&store, root.path());
    let show = |agents: &Agents, team: &str| {
        team::show_team(
            &store,
            agents,
            &TeamRef {
                team: team.to_owned(),
            },
        )
    };
    for agents in [callers.app_run(), callers.folder_run()] {
        assert!(show(&agents, "a").is_ok());
        assert_eq!(
            show(&agents, "b").unwrap_err().code,
            codes::PERMISSION_RUN_SCOPE
        );
    }
    assert!(show(&callers.owner, "b").is_ok());
}

/// Tasks: `linked` runs in project app, `folder` in team a's folder, `moved` was started in app's worktree though it
/// names no project, and `other` belongs to team b.
#[test]
fn a_run_lists_only_the_tasks_whose_place_is_in_its_scope() {
    let store = board();
    let root = tempfile::tempdir().unwrap();
    let callers = Callers::new(&store, root.path());
    let linked = task(&store, "a", Some("linked"), None).id;
    let folder = task(&store, "a", None, None).id;
    let moved = task(&store, "a", None, Some(&session_in(&store, "app-wt"))).id;
    let other = task(&store, "b", None, None).id;

    assert_eq!(
        task_ids(&store, &callers.app_run(), None),
        sorted(vec![linked.clone(), moved.clone()])
    );
    assert_eq!(
        task_ids(&store, &callers.folder_run(), None),
        vec![folder.clone()]
    );
    assert!(task_ids(&store, &callers.app_run(), Some("b")).is_empty());
    assert_eq!(
        task_ids(&store, &callers.owner, None),
        sorted(vec![linked, folder, moved, other])
    );
}

#[test]
fn a_run_sees_only_the_board_cards_whose_place_is_in_its_scope() {
    let store = board();
    let root = tempfile::tempdir().unwrap();
    let callers = Callers::new(&store, root.path());
    let linked = task(&store, "a", Some("linked"), None).id;
    let folder = task(&store, "a", None, None).id;
    let other = task(&store, "b", None, None).id;

    assert_eq!(
        card_ids(&store, &callers.app_run(), "a"),
        vec![linked.clone()]
    );
    assert_eq!(
        card_ids(&store, &callers.folder_run(), "a"),
        vec![folder.clone()]
    );
    assert!(card_ids(&store, &callers.folder_run(), "b").is_empty());
    assert_eq!(card_ids(&store, &callers.owner, "b"), vec![other]);
    assert_eq!(
        card_ids(&store, &callers.owner, "a"),
        sorted(vec![linked, folder])
    );
}

#[test]
fn a_run_lists_only_the_team_projects_whose_place_is_in_its_scope() {
    let store = board();
    team_project(&store, "notes", "a", None);
    let root = tempfile::tempdir().unwrap();
    let callers = Callers::new(&store, root.path());
    let workspaces = workspaces_over(&store, root.path());
    assert_eq!(
        project_ids(&store, &callers.app_run(), &workspaces, "a"),
        vec!["linked"]
    );
    assert_eq!(
        project_ids(&store, &callers.folder_run(), &workspaces, "a"),
        vec!["notes"]
    );
    assert_eq!(
        project_ids(&store, &callers.owner, &workspaces, "a"),
        vec!["linked", "notes"]
    );
}

/// S1: a coordinator in team a's folder, itself the session of a task of team a, reads team a's task and team project
/// linked to project app, though app is outside its scope; team b's task and project in the same project app stay
/// hidden, and a run that is no task's session keeps place-only reads.
#[test]
fn a_coordinator_reads_its_own_teams_tasks_and_projects_and_no_other_teams() {
    let store = board();
    team_project(&store, "b-app", "b", Some("app"));
    let root = tempfile::tempdir().unwrap();
    let callers = Callers::new(&store, root.path());
    let workspaces = workspaces_over(&store, root.path());
    let own = task(&store, "a", None, Some("coordinator")).id;
    let linked = task(&store, "a", Some("linked"), None).id;
    let other_team = task(&store, "b", Some("b-app"), None).id;
    let coordinator = callers.run("coordinator", "folder-a", "bot-teams", true);

    assert_eq!(
        task_ids(&store, &coordinator, None),
        sorted(vec![own.clone(), linked.clone()])
    );
    assert_eq!(
        card_ids(&store, &coordinator, "a"),
        sorted(vec![own.clone(), linked.clone()])
    );
    assert!(card_ids(&store, &coordinator, "b").is_empty());
    assert_eq!(
        project_ids(&store, &coordinator, &workspaces, "a"),
        vec!["linked"]
    );
    assert!(project_ids(&store, &coordinator, &workspaces, "b").is_empty());
    // A run that is no task's session, in the same folder, reads by place only: the folder's task, not the linked one.
    assert_eq!(task_ids(&store, &callers.folder_run(), None), vec![own]);
    assert!(!task_ids(&store, &callers.owner, None).is_empty());
    assert!(task_ids(&store, &callers.owner, None).contains(&other_team));
}

/// A read of a team's own records over a fresh `board()` store: refused for a run of a project no place of team a lies
/// in, and never refused by scope for the owner or a run with a team a place in its scope.
macro_rules! team_read_test {
    ($name:ident, |$store:ident, $agents:ident, $root:ident| $body:expr) => {
        #[test]
        fn $name() {
            let $store = board();
            let $root = tempfile::tempdir().unwrap();
            let callers = Callers::new(&$store, $root.path());
            let _ = $root.path();
            assert_eq!(
                {
                    let $agents = callers.stranger();
                    $body.unwrap_err().code
                },
                codes::PERMISSION_RUN_SCOPE
            );
            for $agents in [
                callers.owner.clone(),
                callers.app_run(),
                callers.folder_run(),
            ] {
                if let Err(error) = $body {
                    assert_ne!(error.code, codes::PERMISSION_RUN_SCOPE, "{}", error.message);
                }
            }
        }
    };
}

team_read_test!(
    team_bot_list_is_scoped_to_the_runs_teams,
    |store, agents, root| {
        bot::list_bots(
            &store,
            &agents,
            &TeamRef {
                team: "a".to_owned(),
            },
        )
    }
);

team_read_test!(
    team_memory_list_is_scoped_to_the_runs_teams,
    |store, agents, root| {
        memory::list_lines(
            &store,
            &agents,
            &TeamMemoryListParams {
                team: "a".to_owned(),
                bot: None,
            },
        )
    }
);

team_read_test!(
    team_room_list_is_scoped_to_the_runs_teams,
    |store, agents, root| {
        room::room_list(
            &store,
            &agents,
            &TeamRoomListParams {
                team: "a".to_owned(),
                limit: None,
            },
        )
    }
);

team_read_test!(
    team_room_mentions_is_scoped_to_the_runs_teams,
    |store, agents, root| {
        room_mention::mentions_of(
            &store,
            &agents,
            &workspaces_over(&store, root.path()),
            &TeamRoomMentionsParams {
                team: "a".to_owned(),
                query: String::new(),
                limit: None,
            },
        )
    }
);

team_read_test!(
    team_room_resolve_is_scoped_to_the_runs_teams,
    |store, agents, root| {
        room_mention::resolved_line(
            &store,
            &agents,
            &workspaces_over(&store, root.path()),
            &TeamRoomResolveParams {
                team: "a".to_owned(),
                text: "hello".to_owned(),
            },
        )
    }
);

team_read_test!(
    team_routine_list_is_scoped_to_the_runs_teams,
    |store, agents, root| {
        routines::list_routines(
            &store,
            &agents,
            &TeamRef {
                team: "a".to_owned(),
            },
            &routines::HostZone::read(),
        )
    }
);

team_read_test!(
    team_routine_runs_is_scoped_to_the_runs_teams,
    |store, agents, root| {
        routines::list_routine_runs(
            &store,
            &agents,
            &RoutineRunsParams {
                team: "a".to_owned(),
                routine: "none".to_owned(),
                limit: None,
            },
        )
    }
);

team_read_test!(
    team_delegation_list_is_scoped_to_the_runs_teams,
    |store, agents, root| { team_delegate::delegation_list(&store, &agents, "a") }
);

/// N2: a workspace the store no longer has is out of every scope, even for a workspace-only run whose own workspace id
/// it is: a folder place and a started task's workspace both fail closed.
#[test]
fn a_workspace_the_store_no_longer_has_is_in_no_scope() {
    let store = board();
    let ghost = RunIdentity {
        session: "ghost-run".to_owned(),
        workspace: "ghost".to_owned(),
        project: "bot-teams".to_owned(),
        workspace_only: true,
    };
    assert!(
        !run_lists::place_permitted(
            &store,
            &ghost,
            &crate::permission::BoardPlace::Folder(Some("ghost".to_owned()))
        )
        .unwrap()
    );
    assert!(!run_lists::workspace_permitted(&store, &ghost, "ghost").unwrap());
    // The same run's own folder, while the store has it, is in scope.
    let folder = RunIdentity {
        workspace: "folder-a".to_owned(),
        ..ghost
    };
    assert!(run_lists::workspace_permitted(&store, &folder, "folder-a").unwrap());
}

/// A Board task of `team` not yet stored, for a delegation.
fn unstored_task(team: &str) -> massorca_core_store::TaskRow {
    massorca_core_store::TaskRow {
        id: new_id(),
        team_id: team.to_owned(),
        project_id: None,
        bot_id: None,
        title: format!("child of {team}"),
        body: String::new(),
        origin: massorca_core_store::TaskOrigin::Cli,
        session_id: None,
        outcome: None,
        error: None,
        error_code: None,
        workspace_id: None,
        branch: None,
        created_at: now_ms(),
        updated_at: now_ms(),
    }
}

/// B2: a team a task the owner delegated into team b and into team a. A coordinator of team a reads the team a child
/// in `team.delegation_list` and `team.delegation_tree`, never the team b child; the owner reads both.
#[test]
fn a_run_reads_only_the_delegated_children_it_may_read() {
    let store = board();
    let root = tempfile::tempdir().unwrap();
    let callers = Callers::new(&store, root.path());
    task(&store, "a", None, Some("coordinator"));
    let parent = task(&store, "a", Some("linked"), None).id;
    let own_child = unstored_task("a");
    let cross_child = unstored_task("b");
    for child in [&own_child, &cross_child] {
        store
            .insert_delegated_task(child, &parent, false, None, now_ms())
            .unwrap();
    }
    let coordinator = callers.run("coordinator", "folder-a", "bot-teams", true);
    let listed = |agents: &Agents| {
        sorted(
            team_delegate::delegation_list(&store, agents, "a")
                .unwrap()
                .links
                .into_iter()
                .map(|link| link.child.id)
                .collect(),
        )
    };
    let tree = |agents: &Agents| {
        sorted(
            team_delegate::delegation_tree(&store, agents, &parent)
                .unwrap()
                .children
                .into_iter()
                .map(|child| child.task.id)
                .collect(),
        )
    };

    assert_eq!(listed(&coordinator), vec![own_child.id.clone()]);
    assert_eq!(tree(&coordinator), vec![own_child.id.clone()]);
    let both = sorted(vec![own_child.id, cross_child.id]);
    assert_eq!(listed(&callers.owner), both);
    assert_eq!(tree(&callers.owner), both);
}

/// N4: only a task with no outcome yet makes its run a member: once the coordinator's task finished, its run reads team
/// a's linked task by place alone, which hides it.
#[test]
fn a_finished_task_grants_no_membership() {
    let store = board();
    let root = tempfile::tempdir().unwrap();
    let callers = Callers::new(&store, root.path());
    let own = task(&store, "a", None, Some("coordinator")).id;
    let linked = task(&store, "a", Some("linked"), None).id;
    let coordinator = callers.run("coordinator", "folder-a", "bot-teams", true);
    assert!(task_ids(&store, &coordinator, None).contains(&linked));

    assert!(
        store
            .set_task_outcome(
                &own,
                massorca_core_store::TaskOutcome::Success,
                Some("coordinator"),
                now_ms()
            )
            .unwrap()
    );
    assert_eq!(task_ids(&store, &coordinator, None), vec![own]);
    let identity = coordinator.caller().unwrap();
    assert_eq!(
        crate::permission::run_own_team(&store, identity).unwrap(),
        None
    );
}

/// S4: a coordinator of team a shows its team project linked to project app, outside its scope, without that project's
/// name or kind; the owner sees them. The team project's own code source stays.
#[test]
fn a_run_sees_no_details_of_a_linked_project_outside_its_scope() {
    let store = board();
    let mut coded = store.get_team_project("linked").unwrap().unwrap();
    coded.code_source = Some("existing_repository".to_owned());
    assert!(store.update_team_project(&coded).unwrap());
    let root = tempfile::tempdir().unwrap();
    let callers = Callers::new(&store, root.path());
    let workspaces = workspaces_over(&store, root.path());
    task(&store, "a", None, Some("coordinator"));
    let coordinator = callers.run("coordinator", "folder-a", "bot-teams", true);
    let show = |agents: &Agents| {
        team_project::show_project(
            &store,
            agents,
            &workspaces,
            &massorca_protocol::methods::teams::TeamProjectShowParams {
                team: "a".to_owned(),
                project: "linked".to_owned(),
            },
        )
        .unwrap()
    };
    let listed = |agents: &Agents| {
        team_project::list_projects(
            &store,
            agents,
            &workspaces,
            &TeamRef {
                team: "a".to_owned(),
            },
        )
        .unwrap()
        .projects
    };

    let owner = show(&callers.owner);
    assert_eq!(owner.source_project_name.as_deref(), Some("app"));
    assert!(owner.source_kind.is_some() && owner.code_source.is_some());
    for seen in [show(&coordinator), listed(&coordinator).remove(0)] {
        assert_eq!(seen.source_project.as_deref(), Some("app"));
        assert_eq!(seen.source_project_name, None);
        assert_eq!(seen.source_kind, None);
        // The code source is the team project's own, not the linked project's, so it stays.
        assert_eq!(seen.code_source, owner.code_source);
    }
    // A run of project app reads the details of its own project.
    assert_eq!(
        show(&callers.app_run()).source_project_name.as_deref(),
        Some("app")
    );
}

/// `team.project_rm` from a run removes only a project whose place (its linked project, else its team's folder) lies in
/// its scope, as `team.project_update` (decision 0191, D3): another team's project, or one linked outside the scope, is
/// refused and still exists. The owner removes any.
#[test]
fn a_run_removes_only_a_team_project_whose_place_is_in_its_scope() {
    let root = tempfile::tempdir().unwrap();
    let store = board();
    team_project(&store, "notes", "a", None);
    team_project(&store, "b-notes", "b", None);
    let callers = Callers::new(&store, root.path());
    let workspaces = workspaces_over(&store, root.path());
    let principal = |agents: &Agents| match agents.caller() {
        Some(run) => crate::permission::Principal::Run(Arc::new(run.clone())),
        None => crate::permission::Principal::Owner,
    };
    let remove = |agents: &Agents, team: &str, project: &str| {
        team_project::remove_project(
            &store,
            agents,
            &principal(agents),
            &workspaces,
            massorca_protocol::methods::teams::TeamProjectRemoveParams {
                team: team.to_owned(),
                project: project.to_owned(),
            },
        )
        .map(|(project, _tasks)| project)
    };
    let exists = |id: &str| store.get_team_project(id).unwrap().is_some();
    let folder = callers.folder_run();

    for (team, project) in [("b", "b-notes"), ("a", "linked")] {
        assert_eq!(
            remove(&folder, team, project).unwrap_err().code,
            codes::PERMISSION_RUN_SCOPE,
            "{project}"
        );
        assert!(exists(project), "{project} must still exist");
    }
    assert_eq!(remove(&folder, "a", "notes").unwrap().id, "notes");
    assert!(!exists("notes"));
    // A run of project app removes the team project linked to app; the owner removes another team's.
    assert_eq!(
        remove(&callers.app_run(), "a", "linked").unwrap().id,
        "linked"
    );
    assert_eq!(
        remove(&callers.owner, "b", "b-notes").unwrap().id,
        "b-notes"
    );
    assert!(!exists("linked") && !exists("b-notes"));
}
