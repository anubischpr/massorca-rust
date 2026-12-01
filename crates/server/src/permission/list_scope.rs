//! What an agent run's lists show (decision 0191, G-d): a run keeps only the items its scope permits, by the run guard's
//! own predicate, so a list and the guard cannot disagree. The owner's and devices' lists are unchanged.

use massorca_core_agents::RunIdentity;
use massorca_protocol::methods::projects::{Project, ProjectList};
use massorca_protocol::methods::workspaces::{UnregisteredWorktree, Workspace, WorkspaceList};

use super::Principal;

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
}
