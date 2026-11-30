//! An agent run's identity and where it may act (decision 0191). A connection that proves a live run with its token acts
//! as that run; what it starts, opens or changes must lie in the run's scope: its project, or only its own workspace when
//! that project is a container shared by unrelated work (the conversations project, the Bot teams folder project).

use std::collections::BTreeSet;
use std::sync::Arc;

use massorca_protocol::codes;
use massorca_protocol::methods::workspaces::Workspace;
use serde_json::json;

use crate::kind::{KindDecl, PermissionModeDecl};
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
    pub(crate) fn check_caller_at(&self, workspace_id: &str) -> Result<(), AgentError> {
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
            Err(run.refusal("resuming a session", project.as_deref()))
        }
    }
}

/// Bypass flags a vendor CLI takes besides the ones a kind declares as its modes: Codex reads `--yolo` as its full-access
/// flag. A run may never pass them either.
const KNOWN_BYPASS_FLAGS: &[&str] = &[
    "--dangerously-skip-permissions",
    "--dangerously-bypass-approvals-and-sandbox",
    "--yolo",
];

impl Agents {
    /// Refuses a run's own launch arguments that pick a permission mode around `permission_mode` (decision 0191, 0083
    /// R1): any flag of any mode the kind declares, any flag of a bypass mode another kind declares, and the vendors'
    /// known bypass flags. Matched by flag name, so `--flag=value` counts too. The owner passes.
    pub(crate) fn check_caller_args(&self, kind: &str, args: &[String]) -> Result<(), AgentError> {
        let Some(run) = self.caller() else {
            return Ok(());
        };
        if args.is_empty() {
            return Ok(());
        }
        let catalog = crate::catalog::Catalog::load(self.kind_packages(), self.profile_dir());
        let own = catalog
            .find(kind)
            .and_then(crate::catalog::CatalogEntry::valid);
        let others = catalog
            .entries
            .iter()
            .filter_map(crate::catalog::CatalogEntry::valid);
        refuse_mode_args(run, &mode_flags(own, others), args)
    }
}

/// The flag part of an argument: `--flag` of `--flag=value`.
fn flag_name(arg: &str) -> &str {
    arg.split_once('=').map_or(arg, |(flag, _)| flag)
}

/// Every flag of `own`'s modes, every flag of the bypass modes of `all`, and [`KNOWN_BYPASS_FLAGS`].
fn mode_flags<'a>(
    own: Option<&'a KindDecl>,
    all: impl Iterator<Item = &'a KindDecl>,
) -> BTreeSet<String> {
    let mut flags: BTreeSet<String> = KNOWN_BYPASS_FLAGS
        .iter()
        .map(|flag| (*flag).to_owned())
        .collect();
    let mut add = |mode: &PermissionModeDecl| {
        for arg in mode.args.iter().filter(|arg| arg.starts_with('-')) {
            flags.insert(flag_name(arg).to_owned());
        }
    };
    if let Some(own) = own {
        own.permission_modes.iter().for_each(&mut add);
    }
    for decl in all {
        decl.permission_modes
            .iter()
            .filter(|mode| mode.bypass)
            .for_each(&mut add);
    }
    flags
}

fn refuse_mode_args(
    run: &RunIdentity,
    flags: &BTreeSet<String>,
    args: &[String],
) -> Result<(), AgentError> {
    match args.iter().find(|arg| flags.contains(flag_name(arg))) {
        Some(arg) => Err(AgentError::new(
            codes::AGENT_MODE_UNAVAILABLE,
            format!(
                "agent run {} cannot pass {} in its arguments: it picks a permission mode, and a bypass mode is the \
                 person's choice; leave it out and name a non-bypass mode with permission_mode, or ask the owner to \
                 start it from their own client",
                run.session,
                flag_name(arg)
            ),
        )),
        None => Ok(()),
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

#[cfg(test)]
mod tests {
    use super::*;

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
