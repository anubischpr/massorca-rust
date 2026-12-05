//! What an agent run's lists show (decision 0191, G-d): a run keeps only the items its scope permits, by the run guard's
//! own predicate, so a list and the guard cannot disagree. The owner's and devices' lists are unchanged.

use massorca_core_agents::RunIdentity;
use massorca_core_store::{AutomationRow, Store};
use massorca_protocol::methods::projects::{Project, ProjectList};
use massorca_protocol::methods::terminals::{Terminal, TerminalList, TerminalReference};
use massorca_protocol::methods::workspaces::{UnregisteredWorktree, Workspace, WorkspaceList};

use super::{Permission, Principal};

/// The `workspace.list` reply the principal may see (decision 0191, G-d): the handler's answer, scoped.
pub(crate) fn scope_workspace_list(principal: &Principal, list: WorkspaceList) -> WorkspaceList {
    WorkspaceList {
        workspaces: workspaces_in_scope(principal, list.workspaces),
        unregistered: unregistered_in_scope(principal, list.unregistered),
    }
}

/// The `project.list` reply the principal may see (decision 0191, G-d): the handler's answer, scoped.
pub(crate) fn scope_project_list(principal: &Principal, list: ProjectList) -> ProjectList {
    ProjectList {
        projects: projects_in_scope(principal, list.projects),
    }
}

/// The workspaces a principal's `workspace.list` shows: a run's own project's, or only its own workspace's.
pub(crate) fn workspaces_in_scope(
    principal: &Principal,
    workspaces: Vec<Workspace>,
) -> Vec<Workspace> {
    retain_in_scope(principal, workspaces, |run, workspace| {
        run.permits(Some(&workspace.id), Some(&workspace.project_id))
    })
}

/// The projects a principal's `project.list` shows: a run's own project only. A workspace-only run sees none, since the
/// guard refuses it every project read (its scope is one workspace, not a project).
pub(crate) fn projects_in_scope(principal: &Principal, projects: Vec<Project>) -> Vec<Project> {
    retain_in_scope(principal, projects, |run, project| {
        run.permits(None, Some(&project.id))
    })
}

/// The unregistered worktrees a principal's `workspace.list` shows, by the project each belongs to.
pub(crate) fn unregistered_in_scope(
    principal: &Principal,
    worktrees: Vec<UnregisteredWorktree>,
) -> Vec<UnregisteredWorktree> {
    retain_in_scope(principal, worktrees, |run, worktree| {
        run.permits(None, Some(&worktree.project_id))
    })
}

/// The `terminal.list` reply the principal may see (decision 0191, G-d; decision 0231):
/// - An agent run sees only terminals and references whose workspaces lie in its scope.
/// - Non-HostAdmin callers (e.g. standard paired devices) do not see referenced terminals marked `holds_secrets`.
pub(crate) fn scope_terminal_list(
    principal: &Principal,
    store: &Store,
    list: TerminalList,
) -> TerminalList {
    let terminals = retain_in_scope(principal, list.terminals, |run, terminal: &Terminal| {
        workspace_in_scope(store, run, &terminal.workspace_id)
    });
    let allow_secret_refs = principal.holds(Permission::HostAdmin);
    let visible_refs: Vec<TerminalReference> = list
        .references
        .into_iter()
        .filter(|reference| allow_secret_refs || !reference.terminal.holds_secrets)
        .collect();
    let references = retain_in_scope(
        principal,
        visible_refs,
        |run, reference: &TerminalReference| {
            workspace_in_scope(store, run, &reference.terminal.workspace_id)
                && workspace_in_scope(store, run, &reference.referenced_from)
        },
    );
    TerminalList {
        terminals,
        references,
    }
}

/// A workspace the store no longer has is in no scope, a workspace-only run's included (fail closed).
fn workspace_in_scope(store: &Store, run: &RunIdentity, workspace_id: &str) -> bool {
    store
        .get_workspace(workspace_id)
        .ok()
        .flatten()
        .is_some_and(|row| run.permits(Some(workspace_id), Some(&row.project_id)))
}

/// The automations a principal's `automation.list` shows: a run's own project's, as the automation handlers check a
/// write. An automation whose project was removed is in no scope, and a workspace-only run sees none.
pub(crate) fn automations_in_scope(
    principal: &Principal,
    automations: Vec<AutomationRow>,
) -> Vec<AutomationRow> {
    retain_in_scope(principal, automations, |run, automation| {
        run.permits(None, automation.project_id.as_deref())
    })
}

/// Keeps the items `permits` allows the principal's run; the owner's and devices' lists pass untouched.
fn retain_in_scope<T>(
    principal: &Principal,
    items: Vec<T>,
    permits: impl Fn(&RunIdentity, &T) -> bool,
) -> Vec<T> {
    match principal.run() {
        Some(run) => items
            .into_iter()
            .filter(|item| permits(run.as_ref(), item))
            .collect(),
        None => items,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use massorca_core_agents::RunIdentity;
    use massorca_protocol::methods::projects::ProjectKind;
    use massorca_protocol::methods::workspaces::{WorkspaceKind, WorkspaceState};

    use super::*;
    use crate::permission::tests::{contained_run_principal, run_principal};

    fn workspace(id: &str, project: &str) -> Workspace {
        Workspace {
            id: id.to_owned(),
            project_id: project.to_owned(),
            kind: WorkspaceKind::Worktree,
            name: id.to_owned(),
            path: format!("/w/{id}"),
            branch: None,
            base_ref: None,
            created_branch: false,
            state: WorkspaceState::Ready,
            missing: false,
            created_at_ms: 0,
            locked: None,
            prunable: None,
            base_refresh: None,
            comment: None,
            row_name: None,
            setup: None,
            name_generated: false,
            in_place: false,
            archived: false,
            pinned: false,
            parent: None,
            startup_agent: None,
        }
    }

    fn project(id: &str) -> Project {
        Project {
            id: id.to_owned(),
            kind: ProjectKind::Git,
            path: format!("/p/{id}"),
            name: id.to_owned(),
            workspaces_root: format!("/p/{id}-ws"),
            added_at_ms: 0,
            base_ref: None,
            icon: None,
            remote_owner: None,
        }
    }

    fn unregistered(project: &str, path: &str) -> UnregisteredWorktree {
        UnregisteredWorktree {
            project_id: project.to_owned(),
            path: path.to_owned(),
            branch: None,
            locked: None,
            prunable: None,
        }
    }

    fn ids(workspaces: &[Workspace]) -> Vec<&str> {
        workspaces
            .iter()
            .map(|workspace| workspace.id.as_str())
            .collect()
    }

    /// The workspaces `workspace.list` shows the principal, through the function the handler calls.
    fn scoped_workspaces(principal: &Principal, workspaces: Vec<Workspace>) -> Vec<Workspace> {
        scope_workspace_list(
            principal,
            WorkspaceList {
                workspaces,
                unregistered: Vec::new(),
            },
        )
        .workspaces
    }

    /// The unregistered worktrees `workspace.list` shows the principal.
    fn scoped_unregistered(
        principal: &Principal,
        worktrees: Vec<UnregisteredWorktree>,
    ) -> Vec<UnregisteredWorktree> {
        scope_workspace_list(
            principal,
            WorkspaceList {
                workspaces: Vec::new(),
                unregistered: worktrees,
            },
        )
        .unregistered
    }

    /// The projects `project.list` shows the principal, through the function the handler calls.
    fn scoped_projects(principal: &Principal, projects: Vec<Project>) -> Vec<Project> {
        scope_project_list(principal, ProjectList { projects }).projects
    }

    fn workspaces() -> Vec<Workspace> {
        vec![
            workspace("ws-1", "proj-1"),
            workspace("ws-2", "proj-1"),
            workspace("ws-3", "proj-2"),
        ]
    }

    #[test]
    fn a_project_run_lists_only_the_workspaces_of_its_project() {
        let kept = scoped_workspaces(&run_principal(), workspaces());
        assert_eq!(ids(&kept), vec!["ws-1", "ws-2"]);
    }

    #[test]
    fn a_project_run_lists_only_its_own_project() {
        let kept = scoped_projects(&run_principal(), vec![project("proj-1"), project("proj-2")]);
        assert_eq!(
            kept.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            vec!["proj-1"]
        );
    }

    #[test]
    fn a_project_run_lists_only_the_unregistered_worktrees_of_its_project() {
        let kept = scoped_unregistered(
            &run_principal(),
            vec![
                unregistered("proj-1", "/w/stray-a"),
                unregistered("proj-2", "/w/stray-b"),
            ],
        );
        assert_eq!(
            kept.iter().map(|u| u.path.as_str()).collect::<Vec<_>>(),
            vec!["/w/stray-a"]
        );
    }

    #[test]
    fn a_workspace_only_run_lists_only_its_own_workspace() {
        let kept = scoped_workspaces(&contained_run_principal(), workspaces());
        assert_eq!(ids(&kept), vec!["ws-1"]);
    }

    #[test]
    fn a_workspace_only_run_lists_no_project_and_no_unregistered_worktree() {
        let principal = contained_run_principal();
        assert!(scoped_projects(&principal, vec![project("proj-1")]).is_empty());
        assert!(
            scoped_unregistered(&principal, vec![unregistered("proj-1", "/w/stray")]).is_empty()
        );
    }

    #[test]
    fn the_owner_lists_every_workspace_project_and_unregistered_worktree() {
        let owner = Principal::Owner;
        assert_eq!(ids(&scoped_workspaces(&owner, workspaces())).len(), 3);
        assert_eq!(
            scoped_projects(&owner, vec![project("proj-1"), project("proj-2")]).len(),
            2
        );
        assert_eq!(
            scoped_unregistered(
                &owner,
                vec![unregistered("proj-1", "/a"), unregistered("proj-2", "/b")]
            )
            .len(),
            2
        );
    }

    #[test]
    fn the_scope_of_a_run_is_the_guard_predicate() {
        // The same identity the guard checks: a workspace of another project is refused for the run.
        let run = Arc::new(RunIdentity {
            session: "run-1".to_owned(),
            workspace: "ws-1".to_owned(),
            project: "proj-1".to_owned(),
            workspace_only: false,
        });
        assert!(!run.permits(Some("ws-3"), Some("proj-2")));
        let kept = scoped_workspaces(&Principal::Run(run), workspaces());
        assert_eq!(ids(&kept), vec!["ws-1", "ws-2"]);
    }

    fn terminal(id: &str, workspace: &str) -> Terminal {
        Terminal {
            id: id.to_owned(),
            workspace_id: workspace.to_owned(),
            state: massorca_protocol::methods::terminals::TerminalState::Live,
            title: None,
            cols: 80,
            rows: 24,
            pid: None,
            shell: "sh".to_owned(),
            cwd: format!("/w/{workspace}"),
            created_at_ms: 0,
            exit: None,
            holds_secrets: false,
            git_credential_guard: false,
        }
    }

    /// A store with workspaces ws-1 and ws-2 of proj-1 and ws-3 of proj-2.
    fn store_with_workspaces() -> Store {
        use massorca_core_store::{
            ProjectKind as StoredProjectKind, ProjectRow, WorkspaceKind as StoredKind,
            WorkspaceRow, WorkspaceState as StoredState,
        };
        let store = Store::open_in_memory().unwrap();
        for project in ["proj-1", "proj-2"] {
            store
                .insert_project(&ProjectRow {
                    id: project.to_owned(),
                    kind: StoredProjectKind::Folder,
                    path: format!("/p/{project}"),
                    path_key: format!("/p/{project}"),
                    name: project.to_owned(),
                    workspaces_root: format!("/p/{project}-ws"),
                    added_at: 0,
                    base_ref: None,
                    icon: None,
                })
                .unwrap();
        }
        for (id, project) in [("ws-1", "proj-1"), ("ws-2", "proj-1"), ("ws-3", "proj-2")] {
            store
                .insert_workspace(&WorkspaceRow {
                    in_place: false,
                    id: id.to_owned(),
                    project_id: project.to_owned(),
                    kind: StoredKind::Folder,
                    name: id.to_owned(),
                    path: format!("/w/{id}"),
                    path_key: format!("/w/{id}"),
                    branch: None,
                    base_ref: None,
                    created_branch: false,
                    state: StoredState::Ready,
                    request_id: None,
                    created_at: 0,
                    comment: None,
                    name_generated: false,
                })
                .unwrap();
        }
        store
    }

    /// The terminals `terminal.list` shows the principal, through the function the handler calls.
    fn scoped_terminals(principal: &Principal, store: &Store) -> Vec<String> {
        let terminals = vec![
            terminal("t-1", "ws-1"),
            terminal("t-2", "ws-2"),
            terminal("t-3", "ws-3"),
            terminal("t-gone", "ws-removed"),
        ];
        scope_terminal_list(
            principal,
            store,
            TerminalList {
                terminals,
                references: Vec::new(),
            },
        )
        .terminals
        .into_iter()
        .map(|terminal| terminal.id)
        .collect()
    }

    #[test]
    fn non_host_admin_and_out_of_scope_references_are_filtered_in_terminal_list() {
        use crate::permission::Scopes;

        let store = store_with_workspaces();
        let mut secret_term = terminal("t-secret", "ws-2");
        secret_term.holds_secrets = true;
        let plain_same_proj = terminal("t-plain", "ws-2");
        let other_proj = terminal("t-other", "ws-3");

        let list = || TerminalList {
            terminals: Vec::new(),
            references: vec![
                TerminalReference {
                    terminal: secret_term.clone(),
                    referenced_from: "ws-2".to_owned(),
                },
                TerminalReference {
                    terminal: plain_same_proj.clone(),
                    referenced_from: "ws-2".to_owned(),
                },
                TerminalReference {
                    terminal: other_proj.clone(),
                    referenced_from: "ws-3".to_owned(),
                },
            ],
        };
        let ids_of = |principal: &Principal| -> Vec<String> {
            scope_terminal_list(principal, &store, list())
                .references
                .into_iter()
                .map(|r| r.terminal.id)
                .collect()
        };

        let standard = Principal::Device {
            id: Arc::from("std"),
            scopes: Scopes::STANDARD,
        };
        let admin = Principal::Device {
            id: Arc::from("adm"),
            scopes: Scopes::ADMIN,
        };

        assert_eq!(ids_of(&standard), vec!["t-plain", "t-other"]);
        assert_eq!(ids_of(&admin), vec!["t-secret", "t-plain", "t-other"]);
        assert_eq!(
            ids_of(&Principal::Owner),
            vec!["t-secret", "t-plain", "t-other"]
        );
        assert_eq!(ids_of(&run_principal()), vec!["t-secret", "t-plain"]);
        assert!(ids_of(&contained_run_principal()).is_empty());
    }

    #[test]
    fn a_run_lists_only_the_terminals_of_its_scope() {
        // A workspace the store no longer has is out of scope even when its id is the run's own (N2).
        let gone = Store::open_in_memory().unwrap();
        assert!(scoped_terminals(&contained_run_principal(), &gone).is_empty());
        let store = store_with_workspaces();
        assert_eq!(
            scoped_terminals(&run_principal(), &store),
            vec!["t-1", "t-2"]
        );
        assert_eq!(
            scoped_terminals(&contained_run_principal(), &store),
            vec!["t-1"]
        );
        assert_eq!(scoped_terminals(&Principal::Owner, &store).len(), 4);
    }
}
