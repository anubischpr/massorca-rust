//! The run scope of the orchestration Run calls (decision 0191, 0194): which Runs an agent run may reach, and which
//! terminal is its own. Shared by the message calls and the Run calls that bind a terminal.

use massorca_core_store::Store;
use massorca_core_terminal::TerminalManager;
use massorca_protocol::{ErrorBody, codes};
use serde_json::json;

use crate::features::teams::store_error;
use crate::permission::{Principal, require_run_scope};

/// The Run the agent run's own terminal is bound to, if any.
pub(super) fn own_run_id(store: &Store, session: &str) -> Result<Option<String>, ErrorBody> {
    let Some(row) = store.get_agent_session(session).map_err(store_error)? else {
        return Ok(None);
    };
    let Some(terminal) = row.terminal_id else {
        return Ok(None);
    };
    Ok(store
        .orchestration_bound_run(&terminal)
        .map_err(store_error)?
        .map(|run| run.id))
}

/// A run may use only a Run whose every bound terminal lies in its scope (decision 0191). A Run with no terminal, or with
/// a terminal this host no longer knows, is outside every scope: its workspace cannot be checked.
pub(super) fn require_run_in_scope(
    principal: &Principal,
    place_of: impl Fn(&str) -> Option<(String, Option<String>)>,
    store: &Store,
    method: &str,
    run_id: &str,
) -> Result<(), ErrorBody> {
    let Some(identity) = principal.run() else {
        return Ok(());
    };
    let bound = store
        .orchestration_run_terminals(run_id)
        .map_err(store_error)?;
    let outside = |why: &str| {
        let mut error = ErrorBody::new(
            codes::PERMISSION_RUN_SCOPE,
            format!(
                "{method} from agent run {} may use only a Run whose terminals are in its scope (project {}, or workspace {} \
                 when its project is shared); Run {run_id} {why}; use a Run bound to a terminal of your own project, or ask \
                 the owner to do this from their own client",
                identity.session, identity.project, identity.workspace
            ),
        );
        error.data = Some(json!({
            "session": identity.session,
            "workspace": identity.workspace,
            "project": identity.project,
            "workspace_only": identity.workspace_only,
            "requested_project": null,
        }));
        error
    };
    if bound.is_empty() {
        return Err(outside("is bound to no terminal"));
    }
    for terminal in bound {
        let Some((workspace, project)) = place_of(&terminal) else {
            return Err(outside("has a terminal this host no longer knows"));
        };
        require_run_scope(principal, method, Some(&workspace), project.as_deref())?;
    }
    Ok(())
}

/// The workspace and project of a terminal this host knows; a terminal it no longer knows has none (fail closed).
pub(super) fn terminal_place(
    store: &Store,
    terminals: &TerminalManager,
    terminal: &str,
) -> Option<(String, Option<String>)> {
    let info = terminals.get(terminal).ok()?;
    let project = store
        .get_workspace(&info.workspace_id)
        .ok()?
        .map(|workspace| workspace.project_id);
    Some((info.workspace_id, project))
}
