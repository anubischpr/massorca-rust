//! An agent run's identity and where it may act (decision 0191). A connection that proves a live run with its token acts
//! as that run; what it starts, opens or changes must lie in the run's scope: its project, or only its own workspace when
//! that project is a container shared by unrelated work (the conversations project, the Bot teams folder project).

use std::collections::BTreeMap;
use std::sync::Arc;

use massorca_protocol::codes;
use massorca_protocol::methods::agents::AgentSession;
use massorca_protocol::methods::workspaces::Workspace;
use serde_json::json;

use crate::catalog::Catalog;
use crate::kind::KindDecl;
use crate::provided_env::{kind_allows_run_env, kind_env_names, run_refuses_env_name};
use crate::sessions::{AgentError, Agents};

/// The live run a connection proved with its token (decision 0191).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunIdentity {
    pub session: String,
    pub workspace: String,
    pub project: String,
    /// The project is a shared container, so the run's scope is its own workspace only.
    pub workspace_only: bool,
}

impl RunIdentity {
    /// Whether the run may act in `workspace` of `project`. `None` names no workspace (a new conversation) or no project
    /// (an automation whose project was removed), which is outside every scope.
    pub fn permits(&self, workspace: Option<&str>, project: Option<&str>) -> bool {
        if self.workspace_only {
            workspace == Some(self.workspace.as_str())
        } else {
            project == Some(self.project.as_str())
        }
    }

    /// The refusal for `action` outside the run's scope. It names what the run may use instead, so an agent does not
    /// retry blindly.
    pub fn refusal(&self, action: &str, requested: Option<&str>) -> AgentError {
        let target = requested.map_or_else(
            || "a place outside it".to_owned(),
            |project| format!("project {project}"),
        );
        let (scope, instead) = if self.workspace_only {
            (
                format!(
                    "its own workspace {}, since its project is shared with other conversations or teams",
                    self.workspace
                ),
                format!("use workspace {}", self.workspace),
            )
        } else {
            (
                format!("its own project {}", self.project),
                format!(
                    "use your own workspace {} or another workspace of project {}",
                    self.workspace, self.project
                ),
            )
        };
        let mut error = AgentError::new(
            codes::PERMISSION_RUN_SCOPE,
            format!(
                "{action} from agent run {} may act only in {scope}, not in {target}; {instead}, or ask the owner to do \
                 this from their own client",
                self.session
            ),
        );
        error.data = Some(json!({
            "session": self.session,
            "workspace": self.workspace,
            "project": self.project,
            "workspace_only": self.workspace_only,
            "requested_project": requested,
        }));
        error
    }
}

impl Agents {
    /// Who a connection that carries `session` and `token` acts as: that run, its workspace and the workspace's project.
    /// `None` unless `token` is the run token of a live run of `session`. A run in a conversation or a team folder is
    /// scoped to that workspace, since its project holds every other conversation or team.
    pub fn run_identity(
        &self,
        session: &str,
        token: &str,
    ) -> Result<Option<RunIdentity>, AgentError> {
        if !self.run_token_matches(session, token) {
            return Ok(None);
        }
        let store = self.store();
        let Some(row) = store.get_agent_session(session)? else {
            return Ok(None);
        };
        let Some(workspace) = store.get_workspace(&row.workspace_id)? else {
            return Ok(None);
        };
        Ok(Some(RunIdentity {
            workspace_only: self.is_shared_container(&workspace.id, &workspace.project_id)?,
            session: row.id,
            workspace: workspace.id,
            project: workspace.project_id,
        }))
    }

    /// Whether `workspace` lies in a project shared by unrelated work: the hidden conversations project (decision 0094),
    /// or a team's folder in the Bot teams folder project (decision 0072).
    fn is_shared_container(&self, workspace: &str, project: &str) -> Result<bool, AgentError> {
        let store = self.store();
        if store.get_listed_project(project)?.is_none() {
            return Ok(true);
        }
        for team in store.list_teams()? {
            if store.team_workspace(&team.id)?.as_deref() == Some(workspace) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// This service as `run` sees it: every start and resume through the handle stays in the run's scope.
    #[must_use]
    pub fn for_caller(&self, run: Option<Arc<RunIdentity>>) -> Self {
        let mut scoped = self.clone();
        scoped.caller = run;
        scoped
    }

    /// The run this handle acts for; `None` for the owner.
    pub fn caller(&self) -> Option<&RunIdentity> {
        self.caller.as_deref()
    }

    /// The check every start passes first (decision 0191): a run's start lies in its scope. A start with no workspace
    /// makes a new conversation, which is outside every run's scope. The owner passes.
    pub(crate) fn check_caller_scope(
        &self,
        workspace: Option<&Workspace>,
    ) -> Result<(), AgentError> {
        let Some(run) = self.caller() else {
            return Ok(());
        };
        let (id, project) = workspace.map_or((None, None), |workspace| {
            (
                Some(workspace.id.as_str()),
                Some(workspace.project_id.as_str()),
            )
        });
        if run.permits(id, project) {
            Ok(())
        } else {
            Err(run.refusal("starting a session", project))
        }
    }

    /// Refuses a bypass mode of `kind` that a run asks for itself (decision 0083, R1): a bypass mode is the person's
    /// choice. A mode the service derives from the owner's own settings, such as a team's access, is not the run's
    /// request and does not pass here. The owner passes.
    pub fn refuse_requested_bypass(
        &self,
        kind: &str,
        mode: Option<&str>,
    ) -> Result<(), AgentError> {
        let (Some(run), Some(_)) = (self.caller(), mode) else {
            return Ok(());
        };
        let decl =
            crate::credentials::declared_kind(self.profile_dir(), self.kind_packages(), kind)?;
        refuse_run_bypass(run, &decl, mode)
    }

    /// [`Self::refuse_requested_bypass`] for a resume or fork of session `session`, whose kind it keeps.
    pub fn refuse_requested_bypass_of(
        &self,
        session: &str,
        mode: Option<&str>,
    ) -> Result<(), AgentError> {
        if self.caller().is_none() || mode.is_none() {
            return Ok(());
        }
        let kind = self.show(session)?.kind;
        self.refuse_requested_bypass(&kind, mode)
    }

    /// The check every resume passes: the session's workspace `workspace_id` lies in the run's scope. Read only for a run.
    pub(crate) fn check_caller_at(
        &self,
        workspace_id: &str,
        action: &str,
    ) -> Result<(), AgentError> {
        let Some(run) = self.caller() else {
            return Ok(());
        };
        let project = self
            .store()
            .get_workspace(workspace_id)?
            .map(|row| row.project_id);
        if run.permits(Some(workspace_id), project.as_deref()) {
            Ok(())
        } else {
            Err(run.refusal(action, project.as_deref()))
        }
    }
}

impl Agents {
    /// Refuses every launch argument a run passes itself (decision 0191, 0083 R1): any of them could pick a model, an
    /// effort or a permission mode around the typed options, which are checked. The owner passes.
    pub(crate) fn check_caller_args(&self, args: &[String]) -> Result<(), AgentError> {
        match self.caller() {
            Some(run) if !args.is_empty() => Err(AgentError::new(
                codes::REQUEST_INVALID_PARAMS,
                format!(
                    "agent run {} cannot pass launch arguments of its own; choose the model with --model, the effort with --effort and the mode with --permission-mode (permission_mode), a mode that is not a bypass mode, and drop the arguments after --, or ask the owner to start it from their own client",
                    run.session
                ),
            )),
            _ => Ok(()),
        }
    }

    /// Refuses a variable a run sets in its own start's env for `kind` unless the kind lists it in `run_env` (decision
    /// 0191, G-h): an allowlist. The floor stays inside it: no name that redirects a home, a credential, a vendor endpoint
    /// or config, names the run, or that any declared kind names, so a run cannot point one kind's CLI at another kind's
    /// home either. An unknown or invalid kind allows none. The owner passes.
    pub(crate) fn check_caller_env(
        &self,
        kind: &str,
        env: &BTreeMap<String, String>,
    ) -> Result<(), AgentError> {
        let Some(run) = self.caller() else {
            return Ok(());
        };
        if env.is_empty() {
            return Ok(());
        }
        let catalog = Catalog::load(self.kind_packages(), self.profile_dir());
        let decl = catalog.find(kind).and_then(|entry| entry.valid());
        let declared: Vec<&str> = catalog
            .entries
            .iter()
            .filter_map(|entry| entry.valid())
            .flat_map(kind_env_names)
            .collect();
        let Some(name) = env.keys().find(|name| {
            !kind_allows_run_env(decl, name) || run_refuses_env_name(name, declared.iter().copied())
        }) else {
            return Ok(());
        };
        let allowed = decl.map(|decl| decl.run_env.as_slice()).unwrap_or_default();
        let lets = if allowed.is_empty() {
            format!("kind {kind} lets an agent run set no variable, so leave --env out")
        } else {
            format!(
                "kind {kind} lets an agent run set only {}",
                allowed.join(", ")
            )
        };
        Err(AgentError::new(
            codes::REQUEST_INVALID_PARAMS,
            format!(
                concat!(
                    "agent run {} cannot set {} in its env: {}; a run never redirects a home, a credential, a vendor ",
                    "endpoint or config, or sets a MASSORCA_ variable, and the run gets the profile's own; ask the owner ",
                    "to start it from their own client"
                ),
                run.session, name, lets
            ),
        ))
    }
}

/// Refuses a bypass permission mode a run asks for (decision 0083, R1, as delegation already refuses it): a bypass mode is
/// the person's choice, made from their own client.
pub(crate) fn refuse_run_bypass(
    run: &RunIdentity,
    decl: &KindDecl,
    mode: Option<&str>,
) -> Result<(), AgentError> {
    match mode {
        Some(mode)
            if decl
                .permission_mode(mode)
                .is_some_and(|declared| declared.bypass) =>
        {
            Err(AgentError::new(
                codes::AGENT_MODE_UNAVAILABLE,
                format!(
                    "agent run {} cannot choose bypass mode {mode}; a bypass mode must be chosen by the person, from their \
                     own client",
                    run.session
                ),
            ))
        }
        _ => Ok(()),
    }
}

/// The items of `items` that `run` may see, each by its workspace; `project_of` gives that workspace's project (decision
/// 0191, G-d). It is the guard's predicate, so a list and the guard agree.
pub fn in_run_scope<T>(
    run: &RunIdentity,
    items: Vec<T>,
    workspace_of: impl Fn(&T) -> &str,
    mut project_of: impl FnMut(&str) -> Result<Option<String>, AgentError>,
) -> Result<Vec<T>, AgentError> {
    let mut projects: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut kept = Vec::with_capacity(items.len());
    for item in items {
        let workspace = workspace_of(&item).to_owned();
        if !projects.contains_key(&workspace) {
            let project = project_of(&workspace)?;
            projects.insert(workspace.clone(), project);
        }
        let project = projects.get(&workspace).and_then(|found| found.as_deref());
        if run.permits(Some(&workspace), project) {
            kept.push(item);
        }
    }
    Ok(kept)
}

impl Agents {
    /// The sessions the caller may see in a list or a watch (decision 0191, G-d): the owner sees all, and a run sees the
    /// sessions whose workspace its scope permits, by the guard's own predicate.
    pub fn visible_to_caller(
        &self,
        sessions: Vec<AgentSession>,
    ) -> Result<Vec<AgentSession>, AgentError> {
        let Some(run) = self.caller() else {
            return Ok(sessions);
        };
        in_run_scope(
            run,
            sessions,
            |session| session.workspace_id.as_str(),
            |workspace| {
                Ok(self
                    .store()
                    .get_workspace(workspace)?
                    .map(|row| row.project_id))
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ws-1` and `ws-2` lie in `proj-1`, `ws-3` in `proj-2`; `ws-gone` has no row.
    fn project_of(workspace: &str) -> Result<Option<String>, AgentError> {
        Ok(match workspace {
            "ws-1" | "ws-2" => Some("proj-1".to_owned()),
            "ws-3" => Some("proj-2".to_owned()),
            _ => None,
        })
    }

    /// Sessions `s-1`..`s-3` in `ws-1`..`ws-3`, and `s-gone` in a workspace with no row.
    fn sessions() -> Vec<(String, String)> {
        [
            ("s-1", "ws-1"),
            ("s-2", "ws-2"),
            ("s-3", "ws-3"),
            ("s-gone", "ws-gone"),
        ]
        .map(|(session, workspace)| (session.to_owned(), workspace.to_owned()))
        .into()
    }

    fn names(items: &[(String, String)]) -> Vec<&str> {
        items.iter().map(|(session, _)| session.as_str()).collect()
    }

    #[test]
    fn a_project_run_lists_only_the_sessions_of_its_project() {
        let kept =
            in_run_scope(&run(false), sessions(), |item| item.1.as_str(), project_of).unwrap();
        assert_eq!(names(&kept), vec!["s-1", "s-2"]);
    }

    #[test]
    fn a_workspace_only_run_lists_only_the_sessions_of_its_workspace() {
        let kept =
            in_run_scope(&run(true), sessions(), |item| item.1.as_str(), project_of).unwrap();
        assert_eq!(names(&kept), vec!["s-1"]);
    }

    fn run(workspace_only: bool) -> RunIdentity {
        RunIdentity {
            session: "run-1".to_owned(),
            workspace: "ws-1".to_owned(),
            project: "proj-1".to_owned(),
            workspace_only,
        }
    }

    #[test]
    fn a_project_run_acts_anywhere_in_its_project_and_nowhere_else() {
        let run = run(false);
        // A git worktree and a plain folder workspace of the project are both inside.
        assert!(run.permits(Some("ws-1"), Some("proj-1")));
        assert!(run.permits(Some("ws-sibling"), Some("proj-1")));
        assert!(run.permits(None, Some("proj-1")));
        assert!(!run.permits(Some("ws-x"), Some("proj-2")));
        assert!(!run.permits(None, None));
    }

    #[test]
    fn a_run_in_a_shared_container_acts_only_in_its_own_workspace() {
        // A conversation, or a team folder of the Bot teams project.
        let run = run(true);
        assert!(run.permits(Some("ws-1"), Some("proj-1")));
        assert!(!run.permits(Some("ws-other-conversation"), Some("proj-1")));
        assert!(!run.permits(None, Some("proj-1")));
    }

    #[test]
    fn the_refusal_names_the_run_scope_and_what_to_do_instead() {
        let project = run(false).refusal("agent.start", Some("proj-2"));
        assert_eq!(project.code, codes::PERMISSION_RUN_SCOPE);
        assert!(
            project.message.contains("project proj-2"),
            "{}",
            project.message
        );
        assert!(
            project.message.contains("workspace ws-1"),
            "{}",
            project.message
        );
        assert!(project.message.contains("owner"), "{}", project.message);

        let shared = run(true).refusal("agent.start", Some("proj-1"));
        assert!(
            shared.message.contains("its own workspace ws-1"),
            "{}",
            shared.message
        );
        assert!(shared.message.contains("shared"), "{}", shared.message);
    }
}
