//! The run guard (decision 0191): every request of an agent run passes here after the permission check. It refuses what
//! acts on the whole host, and a request whose params name a place outside the run's scope.

use std::sync::Arc;

use massorca_core_agents::RunIdentity;
use massorca_protocol::{ErrorBody, codes};
use serde_json::Value;

use super::{Principal, require_run_scope};
use crate::context::AppState;

/// How the run guard treats a method called by an agent run (decision 0191). Every core method at `workspace` permission
/// or above is listed in [`run_guard`]; a test fails when one is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunGuard {
    /// Scoped by the place its params name (`session`, `parent`, `child`, `terminal`, `workspace` or `project`); its
    /// handler or the agents core may check more.
    Scoped,
    /// Never for a run: a host-wide vault, pairing or device operation.
    Refused,
    /// Touches no workspace, session or terminal of another scope; the text says why.
    Open(&'static str),
}

/// Writes into a terminal: a run may write only into an agent run's terminal in its scope, never the owner's own shell.
const TERMINAL_WRITES: &[&str] = &["terminal.input", "terminal.attach"];

/// The run guard of a core method; `None` for one nobody classified (the test lists them). An unlisted method, such as an
/// extension's, is scoped by its params.
pub(crate) fn run_guard(method: &str) -> Option<RunGuard> {
    use RunGuard::{Open, Refused, Scoped};
    Some(match method {
        // Host-wide vault and device operations (decision 0191, D3 amended). `secret.request` stays open: decision 0071
        // binds it to the run's own token and quota.
        "secret.set" | "secret.link" | "secret.unlink" | "secret.remove" | "secret.decline"
        | "secret.reset_key" => Refused,
        "device.whoami" => Open("reads who the caller is"),
        method if method.starts_with("device.") || method.starts_with("pairing.") => Refused,
        method if HOST_WIDE.contains(&method) => Refused,
        "secret.request" => Open("bound to the run's own token and quota (decision 0071)"),
        method if SCOPED.contains(&method) => Scoped,
        method => {
            return OPEN
                .iter()
                .find(|(name, _)| *name == method)
                .map(|(_, why)| Open(why));
        }
    })
}

/// Methods whose params name the place they act on.
const SCOPED: &[&str] = &[
    // Sessions, by `session`, `parent` or `child`; a start or resume is also checked by the agents core.
    "agent.archive_session",
    "agent.bring_back",
    "agent.chat.approval.answer",
    "agent.chat.interrupt",
    "agent.chat.start",
    "agent.delegate",
    "agent.forget",
    "agent.fork",
    "agent.hook",
    "agent.mark_seen",
    "agent.prompt",
    "agent.queue",
    "agent.queue.edit",
    "agent.queue.remove",
    "agent.queue.resume",
    "agent.queue.send_now",
    "agent.release",
    "agent.rename",
    "agent.resume",
    "agent.retain",
    "agent.set_mode",
    "agent.set_options",
    "agent.start",
    "agent.stop",
    // Automations, by the project of the automation their handler reads.
    "automation.create",
    "automation.disable",
    "automation.enable",
    "automation.rm",
    "automation.run_now",
    "automation.update",
    // Git, by `workspace`.
    "git.abort",
    "git.branch_create",
    "git.branch_delete",
    "git.branch_rename",
    "git.branch_switch",
    "git.commit",
    "git.discard",
    "git.fetch",
    "git.pull",
    "git.push",
    "git.rebase_base",
    "git.stage",
    "git.unstage",
    // Orchestration bindings, by `terminal`.
    "orchestration.run_create",
    "orchestration.run_use",
    // Projects, by `project`.
    "project.init_git",
    "project.remove",
    "project.set_base",
    "project.update",
    // Skills placed into a workspace, by `workspace`.
    "skills.place",
    "skills.unplace",
    // Board tasks, by the task's session; a start also by the task's place.
    "task.done",
    "task.reopen",
    "task.rm",
    "task.start",
    "task.stop",
    "task.update",
    // Teams work that starts tasks now or later, checked by its handler against the team's places.
    "team.create",
    "team.delegate",
    "team.room_post",
    "team.routine_add",
    "team.routine_resume",
    "team.routine_run",
    "team.routine_update",
    "team.update",
    // Terminals, by `terminal` or `workspace`; writes only into an agent run's terminal.
    "terminal.attach",
    "terminal.close",
    "terminal.create",
    "terminal.input",
    "terminal.kill",
    "terminal.resize",
    // Workspaces, by `workspace` or `project`.
    "workspace.create",
    "workspace.remove",
    "workspace.rename",
    "workspace.stop_runs",
    "workspace.update",
];

/// Methods that act on the whole host, beyond any project: settings, extensions, accounts, the service itself.
const HOST_WIDE: &[&str] = &[
    "agent.accounts.activate",
    "agent.accounts.add",
    "agent.accounts.check",
    "agent.accounts.electron_import",
    "agent.accounts.electron_preview",
    "agent.accounts.import",
    "agent.accounts.remove",
    "agent.accounts.sign_in",
    "agent.credentials.import",
    "agent.credentials.remove",
    "agent.settings.clear",
    "agent.settings.get",
    "agent.settings.set",
    "config.reset",
    "config.set",
    "extensions.install",
    "extensions.program_reinstall",
    "extensions.program_update",
    "extensions.remove",
    "extensions.rollback",
    "extensions.set_enabled",
    "extensions.update",
    "host.forward",
    "host.forward_connect",
    "host.forward_stop",
    "host.update_begin",
    "host.update_chunk",
    "host.update_finish",
    "host.update_rollback",
    "marketplace.service.connect",
    "marketplace.service.disconnect",
    "project.add",
    "project.trust_script",
    "service.shutdown",
    "skills.agents",
    "skills.bundled.install",
    "skills.bundled.refresh",
    "team.rm",
];

/// Methods that touch nothing of another scope, with the reason.
const OPEN: &[(&str, &str)] = &[
    (
        "agent.generate_title",
        "a one-shot title of a prompt; no session, workspace or terminal",
    ),
    (
        "agent.models",
        "lists a kind's models; no session, workspace or terminal",
    ),
    (
        "orchestration.reset",
        "Runs and their tasks are records with no workspace; they start nothing",
    ),
    (
        "orchestration.task_create",
        "a Run's task is a record with no workspace; it starts nothing",
    ),
    (
        "orchestration.task_update",
        "a Run's task is a record with no workspace; it starts nothing",
    ),
    (
        "task.create",
        "a Board record; it starts nothing until task.start",
    ),
    (
        "team.bot_add",
        "a team record; its bot starts only through task.start, routines or the room",
    ),
    (
        "team.bot_rm",
        "a team record; its bot starts only through task.start, routines or the room",
    ),
    (
        "team.bot_update",
        "a team record; its bot starts only through task.start, routines or the room",
    ),
    (
        "team.inbox",
        "reads the bot messages of the run's own delegation",
    ),
    ("team.memory_add", "a team record; it starts nothing"),
    ("team.memory_rm", "a team record; it starts nothing"),
    (
        "team.message_reply",
        "a message between bots of a delegation; it starts nothing",
    ),
    (
        "team.message_send",
        "a message between bots of a delegation; it starts nothing",
    ),
    (
        "team.project_add",
        "a team record; a task in it starts only through task.start",
    ),
    ("team.project_rm", "a team record; it starts nothing"),
    (
        "team.project_update",
        "a team record; a task in it starts only through task.start",
    ),
    (
        "team.room_answer",
        "answers a card in the room; a start it causes passes the agents core",
    ),
    ("team.routine_pause", "pausing starts nothing"),
    ("team.routine_rm", "removing a routine starts nothing"),
];

/// The place a request names, read from its params in this order.
enum Place {
    Session(String),
    Task(String),
    Terminal(String),
    Workspace(String),
    Project(String),
}

fn place_of(params: &Value) -> Option<Place> {
    let text = |key: &str| {
        params
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .map(str::to_owned)
    };
    if let Some(session) = text("session")
        .or_else(|| text("parent"))
        .or_else(|| text("child"))
    {
        return Some(Place::Session(session));
    }
    if let Some(task) = text("task") {
        return Some(Place::Task(task));
    }
    if let Some(terminal) = text("terminal") {
        return Some(Place::Terminal(terminal));
    }
    if let Some(workspace) = text("workspace") {
        return Some(Place::Workspace(workspace));
    }
    text("project").map(Place::Project)
}

/// Where a place lies: its workspace and project, and for a terminal whether an agent run started it. `None` when it
/// does not resolve; the handler then reports what is missing.
struct Located {
    workspace: Option<String>,
    project: Option<String>,
    agent_terminal: bool,
}

fn locate(state: &AppState, place: &Place) -> Option<Located> {
    let project_of = |workspace: &str| {
        state
            .store
            .get_workspace(workspace)
            .ok()
            .flatten()
            .map(|row| row.project_id)
    };
    match place {
        Place::Session(selector) => {
            let workspace = state.agents.show(selector).ok()?.workspace_id;
            Some(Located {
                project: project_of(&workspace),
                workspace: Some(workspace),
                agent_terminal: false,
            })
        }
        // A Board task is where its session runs; one that never ran has no place yet, and task.start checks it.
        Place::Task(id) => {
            let session = state.store.get_task(id).ok()??.session_id?;
            let workspace = state.agents.show(&session).ok()?.workspace_id;
            Some(Located {
                project: project_of(&workspace),
                workspace: Some(workspace),
                agent_terminal: false,
            })
        }
        Place::Terminal(id) => {
            let workspace = state.terminals.get(id).ok()?.workspace_id;
            let agent_terminal = state.agents.list(Some(&workspace)).is_ok_and(|sessions| {
                sessions
                    .iter()
                    .any(|session| session.terminal_id.as_deref() == Some(id.as_str()))
            });
            Some(Located {
                project: project_of(&workspace),
                workspace: Some(workspace),
                agent_terminal,
            })
        }
        Place::Workspace(selector) => {
            let workspace = state.workspaces.show_workspace(selector).ok()?;
            Some(Located {
                workspace: Some(workspace.id),
                project: Some(workspace.project_id),
                agent_terminal: false,
            })
        }
        Place::Project(selector) => Some(Located {
            workspace: None,
            project: Some(state.workspaces.show_project(selector).ok()?.id),
            agent_terminal: false,
        }),
    }
}

/// The run guard (decision 0191): for an agent run's request, refuses a host-wide vault or device operation, and a
/// request whose params name a place outside the run's scope. Other principals pass untouched.
pub(crate) async fn guard_run(
    principal: &Principal,
    state: &Arc<AppState>,
    method: &str,
    params: &Value,
) -> Result<(), ErrorBody> {
    let Some(run) = principal.run() else {
        return Ok(());
    };
    match run_guard(method) {
        Some(RunGuard::Refused) => return Err(refused_for_run(run, method)),
        Some(RunGuard::Open(_)) => return Ok(()),
        Some(RunGuard::Scoped) | None => {}
    }
    let Some(place) = place_of(params) else {
        return Ok(());
    };
    let located = {
        let state = Arc::clone(state);
        tokio::task::spawn_blocking(move || locate(&state, &place))
            .await
            .map_err(|_| ErrorBody::new(codes::INTERNAL, "checking the run's scope failed"))?
    };
    let Some(located) = located else {
        return Ok(());
    };
    require_run_scope(
        principal,
        method,
        located.workspace.as_deref(),
        located.project.as_deref(),
    )?;
    if TERMINAL_WRITES.contains(&method) && !located.agent_terminal {
        return Err(ErrorBody::new(
            codes::PERMISSION_RUN_SCOPE,
            format!(
                "{method} from agent run {} may write only into an agent run's terminal in its scope, not into a \
                 shell terminal of the owner; start an agent with agent.start or agent.delegate and prompt it instead",
                run.session
            ),
        ));
    }
    Ok(())
}

fn refused_for_run(run: &RunIdentity, method: &str) -> ErrorBody {
    ErrorBody::new(
        codes::PERMISSION_RUN_SCOPE,
        format!(
            "{method} acts on the whole host (its vault, devices, settings, extensions, accounts or the service), \
             which an agent run may never do (agent run {}); ask the owner to do it from their own client, or ask for a \
             secret with `massorca secret request`",
            run.session
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permission::Permission;
    use crate::permission::tests::run_principal;

    #[test]
    fn a_request_names_its_place_by_session_terminal_workspace_then_project() {
        let place = |params: Value| match place_of(&params) {
            Some(Place::Session(id)) => format!("session {id}"),
            Some(Place::Task(id)) => format!("task {id}"),
            Some(Place::Terminal(id)) => format!("terminal {id}"),
            Some(Place::Workspace(id)) => format!("workspace {id}"),
            Some(Place::Project(id)) => format!("project {id}"),
            None => "none".to_owned(),
        };
        assert_eq!(
            place(serde_json::json!({ "session": "s", "workspace": "w" })),
            "session s"
        );
        assert_eq!(place(serde_json::json!({ "parent": "p" })), "session p");
        assert_eq!(place(serde_json::json!({ "child": "c" })), "session c");
        assert_eq!(
            place(serde_json::json!({ "terminal": "t", "workspace": "w" })),
            "terminal t"
        );
        assert_eq!(
            place(serde_json::json!({ "workspace": "w", "project": "p" })),
            "workspace w"
        );
        assert_eq!(place(serde_json::json!({ "project": "p" })), "project p");
        assert_eq!(place(serde_json::json!({ "workspace": " " })), "none");
        assert_eq!(place(serde_json::json!({})), "none");
    }

    #[test]
    fn host_wide_vault_and_device_operations_are_refused_and_a_secret_request_is_not() {
        for method in [
            "secret.set",
            "secret.link",
            "secret.unlink",
            "secret.remove",
            "secret.decline",
            "secret.reset_key",
            "device.revoke",
            "device.grant",
            "pairing.create",
        ] {
            assert_eq!(run_guard(method), Some(RunGuard::Refused), "{method}");
        }
        assert!(matches!(
            run_guard("secret.request"),
            Some(RunGuard::Open(_))
        ));
        let refused = refused_for_run(run_principal().run().unwrap(), "secret.reset_key");
        assert_eq!(refused.code, codes::PERMISSION_RUN_SCOPE);
        assert!(
            refused.message.contains("secret request"),
            "{}",
            refused.message
        );
    }

    /// Every core method a run could use to change something is classified: scoped by its params, refused, or open with
    /// a reason. A new creator that nobody classified fails here.
    #[test]
    fn every_core_method_at_workspace_permission_or_above_has_a_run_guard() {
        let registries = crate::context::Registries::default();
        let _handles = crate::features::register_core(&registries).expect("the core registers");
        let unclassified: Vec<String> = registries
            .methods
            .methods()
            .into_iter()
            .filter(|info| info.owner == crate::owner::Owner::Core)
            .filter(|info| info.permission != Permission::Read)
            .filter(|info| run_guard(&info.method).is_none())
            .map(|info| info.method)
            .collect();
        assert!(
            unclassified.is_empty(),
            "classify these for agent runs in run_guard: {unclassified:?}"
        );
    }
}
