//! The run scope of the orchestration Run calls (decision 0191, 0194): which Runs an agent run may reach, and which
//! terminal is its own. Shared by the message calls and the Run calls that bind a terminal.

use massorca_core_store::Store;
use massorca_core_terminal::TerminalManager;
use massorca_protocol::{ErrorBody, codes};
use serde_json::json;

use crate::features::teams::store_error;
use massorca_core_agents::RunIdentity;

use crate::permission::{Principal, require_run_scope};

/// Who made a request, for its receipt: a receipt answers only the principal that made the request (decision 0194, S1).
pub(super) fn principal_key(principal: &Principal) -> String {
    if let Some(identity) = principal.run() {
        return format!("run:{}", identity.session);
    }
    match principal.device_id() {
        Some(device) => format!("device:{device}"),
        None => "owner".to_owned(),
    }
}

/// The terminal the agent run `session` runs in, if it has one.
pub(super) fn own_terminal(store: &Store, session: &str) -> Result<Option<String>, ErrorBody> {
    Ok(store
        .get_agent_session(session)
        .map_err(store_error)?
        .and_then(|row| row.terminal_id))
}

/// The Run the agent run's own terminal is bound to, if any.
pub(super) fn own_run_id(store: &Store, session: &str) -> Result<Option<String>, ErrorBody> {
    let Some(terminal) = own_terminal(store, session)? else {
        return Ok(None);
    };
    Ok(store
        .orchestration_bound_run(&terminal)
        .map_err(store_error)?
        .map(|run| run.id))
}

/// Refuses an agent run's binding of `terminal` (decision 0194, B1). `target` is the Run the binding joins, or none for a
/// Run the call creates. A run binds only its own terminal, never one bound to another Run, and never joins an existing
/// Run: the Run must pass the scope check, which the terminal and the Run's coordinator then keep. The owner is unchanged.
pub(super) fn require_run_bind(
    principal: &Principal,
    store: &Store,
    place_of: impl Fn(&str) -> Option<(String, Option<String>)>,
    method: &str,
    target: Option<&str>,
    terminal: Option<&str>,
) -> Result<(), ErrorBody> {
    let Some(identity) = principal.run() else {
        return Ok(());
    };
    let refuse = |why: String| bind_refusal(identity, method, target, why);
    match target {
        None => {
            let Some(terminal) = terminal else {
                return Ok(());
            };
            let own = own_terminal(store, &identity.session)?;
            if own.as_deref() != Some(terminal) {
                return Err(refuse(format!(
                    "may bind only its own terminal ({}), not terminal {terminal}",
                    own.as_deref().unwrap_or("none")
                )));
            }
        }
        Some(run) => require_run_in_scope(principal, &place_of, store, method, run)?,
    }
    if let Some(terminal) = terminal {
        let bound = store
            .orchestration_bound_run(terminal)
            .map_err(store_error)?;
        if let Some(bound) = bound.filter(|bound| Some(bound.id.as_str()) != target) {
            return Err(refuse(format!(
                "may not rebind terminal {terminal}, which is already bound to Run {}",
                bound.id
            )));
        }
    }
    if let Some(run) = target {
        return Err(refuse(format!(
            "may not bind its terminal to Run {run}, which it did not create"
        )));
    }
    Ok(())
}

/// The refusal of a binding, in the S6 shape: what the run did, and what it may do instead.
fn bind_refusal(
    identity: &RunIdentity,
    method: &str,
    target: Option<&str>,
    why: String,
) -> ErrorBody {
    let mut error = ErrorBody::new(
        codes::PERMISSION_RUN_SCOPE,
        format!(
            "{method} from agent run {} {why}; a run binds only its own terminal to a Run it creates, or ask the owner to do              this from their own client",
            identity.session
        ),
    );
    error.data = Some(json!({
        "session": identity.session,
        "workspace": identity.workspace,
        "project": identity.project,
        "workspace_only": identity.workspace_only,
        "requested_project": target,
    }));
    error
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
