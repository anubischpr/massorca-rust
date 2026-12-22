//! The run guard (decision 0191): every request of an agent run passes here after the permission check. It refuses what
//! acts on the whole host, and a request whose params name a place outside the run's scope.

use std::sync::Arc;

use massorca_core_agents::RunIdentity;
use massorca_core_store::Store;
use massorca_protocol::{ErrorBody, codes};
use serde_json::Value;

use super::board_place::{board_place, run_own_team, team_id_of, team_project_place};
use super::{Permission, Principal, require_run_scope};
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
    /// Its place is read from a record or the agents core, so its handler checks the run's scope; the text says where.
    Handler(&'static str),
}

/// Writes into a terminal: a run may write only into an agent run's terminal in its scope, never the owner's own shell.
const TERMINAL_WRITES: &[&str] = &["terminal.input", "terminal.attach"];

/// The run guard of a core method; `None` for one nobody classified (the test lists them). An unlisted method, such as an
/// extension's, is scoped by its params, and refused for a run when it names no place.
pub(crate) fn run_guard(method: &str) -> Option<RunGuard> {
    use RunGuard::{Handler, Open, Refused, Scoped};
    Some(match method {
        // Host-wide vault and device operations (decision 0191, D3 amended). `secret.request` stays open: decision 0071
        // binds it to the run's own token and quota.
        "secret.set" | "secret.link" | "secret.unlink" | "secret.remove" | "secret.decline"
        | "secret.reset_key" => Refused,
        "device.whoami" => Open("reads who the caller is"),
        method if method.starts_with("device.") || method.starts_with("pairing.") => Refused,
        method if HOST_WIDE.contains(&method) => Refused,
        "secret.request" => Open("bound to the run's own token and quota (decision 0071)"),
        method if SCOPED.contains(&method) || READS.contains(&method) => Scoped,
        method => {
            if let Some((_, where_)) = HANDLER.iter().find(|(name, _)| *name == method) {
                return Some(Handler(where_));
            }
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
    // Files, by `workspace`.
    "file.complete",
    "file.write",
    // Git, by `workspace`.
    "git.abort",
    "git.branch_create",
    "git.branch_delete",
    "git.branch_rename",
    "git.branch_switch",
    "git.commit",
    "git.commit_message",
    "git.discard",
    "git.fetch",
    "git.pull",
    "git.push",
    "git.rebase_base",
    "git.stage",
    "git.unstage",
    // Hosted reviews (pull or merge requests), by `workspace`.
    "hosted_review.create",
    // Projects, by `project`.
    "project.init_git",
    "project.remove",
    "project.set_base",
    "project.update",
    // Skills placed into a workspace, by `workspace_id`; a global placement names none and is refused.
    "skills.place",
    "skills.unplace",
    // Teams delegation, by the run's own `session`.
    "team.delegate",
    // Terminals, by `terminal` or `workspace`; writes only into an agent run's terminal.
    "terminal.attach",
    "terminal.close",
    "terminal.create",
    "terminal.input",
    "terminal.kill",
    "terminal.ref_add",
    "terminal.ref_remove",
    "terminal.resize",
    // Workspaces, by `workspace` or `project`.
    "workspace.archive",
    "workspace.create",
    "workspace.pin",
    "workspace.remove",
    "workspace.rename",
    "workspace.set_parent",
    "workspace.stop_runs",
    "workspace.unarchive",
    "workspace.unpin",
    "workspace.update",
];

/// Read methods: they pass for a run when they name no place, and are scoped by every place they name. What the
/// lists show a run is in decision 0191.
const READS: &[&str] = &[
    "agent.accounts.import_candidates",
    "agent.accounts.list",
    "agent.archive",
    "agent.chat.history",
    "agent.chat.subscribe",
    "agent.credentials.show",
    "agent.forget_preview",
    "agent.kinds",
    "agent.list",
    "agent.queue.list",
    "agent.show",
    "agent.tree",
    "agent.watch",
    "automation.list",
    "automation.runs",
    "automation.show",
    "browser.inspect",
    "browser.tabs",
    "calendar.occurrences",
    "commands.describe",
    "config.get",
    "config.list",
    "events.subscribe",
    "extensions.asset",
    "extensions.catalogue",
    "extensions.get",
    "extensions.inspect",
    "extensions.list",
    "extensions.log",
    "extensions.points",
    "extensions.program_reinstall_review",
    "extensions.program_update_review",
    "extensions.program_updates.check",
    "extensions.settings.get",
    "file.list",
    "file.read",
    "file.read_recorded",
    "file.search",
    "git.branches",
    "git.diff",
    "git.diff_file",
    "git.file_content",
    "git.log",
    "git.remotes",
    "git.status",
    "git.watch",
    "host.forwards",
    "hosted_review.creation_eligibility",
    "hosted_review.enqueue_refresh",
    "hosted_review.for_branch",
    "hosted_review.provider_status",
    "hosted_review.rate_limit",
    "hosted_review.refresh_now",
    "host.memory",
    "host.ports",
    "marketplace.catalog.audit",
    "marketplace.service.status",
    "network.status",
    "project.components.list",
    "project.folders.list",
    "project.github_account.get",
    "project.inspect",
    "project.list",
    "project.scripts",
    "project.show",
    "secret.list",
    "secret.requests",
    "secret.status",
    "service.info",
    "service.tools",
    "skills.bundled.list",
    "skills.discover",
    "skills.managed",
    "skills.place-preview",
    "task.list",
    "task.show",
    "team.board",
    "team.bot_list",
    "team.delegation_list",
    "team.delegation_tree",
    "team.list",
    "team.memory_list",
    "team.mission_list",
    "team.mission_show",
    "team.project_list",
    "team.project_show",
    "team.room_list",
    "team.room_mentions",
    "team.room_resolve",
    "team.routine_list",
    "team.routine_runs",
    "team.show",
    "team.swarm_show",
    "team.swarm_worker_list",
    "team.system_role_list",
    "terminal.list",
    "terminal.show",
    "terminal.wait",
    "usage.list",
    "usage.refresh",
    "workspace.check",
    "workspace.current",
    "workspace.list",
    "workspace.show",
    "workspace.swarm.get",
    "workspace.swarm.read",
    "workspace.swarm.status",
    "workspace.swarm.task.list",
    "workspace.swarm.thread.list",
];

/// Methods whose handler or the agents core checks the run's scope, with where.
const HANDLER: &[(&str, &str)] = &[
    (
        "agent.chat.start",
        "the agents core checks the workspace of the chat's start",
    ),
    (
        "automation.create",
        "the handler checks the automation's project",
    ),
    (
        "automation.disable",
        "the handler checks the automation's project",
    ),
    (
        "automation.enable",
        "the handler checks the automation's project",
    ),
    (
        "automation.rm",
        "the handler checks the automation's project",
    ),
    (
        "automation.run_now",
        "the handler checks the automation's project",
    ),
    (
        "automation.update",
        "the handler checks the automation's old and new project",
    ),
    (
        "orchestration.artifact_list",
        "the handler checks the resolved run via require_run_scope",
    ),
    (
        "orchestration.artifact_read",
        "the handler resolves the artifact's run and checks it via require_run_scope",
    ),
    (
        "orchestration.artifact_write",
        "the handler checks the resolved run via require_run_scope",
    ),
    (
        "orchestration.ask",
        "the handler checks the resolved run via require_run_scope",
    ),
    (
        "orchestration.dispatch",
        "the handler checks the resolved run via require_run_scope and enforces path-overlap and read-only lock",
    ),
    (
        "orchestration.dispatch_list",
        "the handler checks the resolved run via require_run_scope",
    ),
    (
        "orchestration.gate_create",
        "the handler checks the resolved run via require_run_scope",
    ),
    (
        "orchestration.gate_list",
        "the handler checks the resolved run via require_run_scope",
    ),
    (
        "orchestration.gate_resolve",
        "the handler resolves the gate's run and checks it via require_run_scope",
    ),
    (
        "orchestration.message_ack",
        "the handler checks the resolved run via require_run_scope",
    ),
    (
        "orchestration.message_list",
        "the handler checks the resolved run via require_run_scope",
    ),
    (
        "orchestration.message_send",
        "the handler checks the resolved run via require_run_scope",
    ),
    (
        "orchestration.milestone_create",
        "the handler checks the resolved run via require_run_scope",
    ),
    (
        "orchestration.milestone_list",
        "the handler checks the resolved run via require_run_scope",
    ),
    (
        "orchestration.milestone_update",
        "the handler resolves the milestone's run and checks it via require_run_scope",
    ),
    (
        "orchestration.request_show",
        "the handler checks the receipt's run via require_run_scope and refuses host-wide reset receipts for runs",
    ),
    (
        "orchestration.rotate",
        "the handler checks the resolved run via require_run_scope",
    ),
    (
        "orchestration.run_config",
        "the handler checks the resolved run via require_run_scope",
    ),
    (
        "orchestration.run_create",
        "the handler resolves project/workspace from params, terminal, or session_id and checks require_run_scope",
    ),
    (
        "orchestration.run_current",
        "the handler checks the terminal/session_id and bound run via require_run_scope",
    ),
    (
        "orchestration.run_list",
        "the handler filters returned runs via RunIdentity::permits",
    ),
    (
        "orchestration.run_phase",
        "the handler checks the resolved run via require_run_scope",
    ),
    (
        "orchestration.run_show",
        "the handler checks the run via require_run_scope",
    ),
    (
        "orchestration.run_use",
        "the handler checks both the target run and the terminal/session_id via require_run_scope",
    ),
    (
        "orchestration.task_create",
        "the handler checks the resolved run via require_run_scope",
    ),
    (
        "orchestration.task_list",
        "the handler checks the resolved run via require_run_scope",
    ),
    (
        "orchestration.task_update",
        "the handler resolves the task's run and checks it via require_run_scope",
    ),
    (
        "orchestration.worker_done",
        "the handler checks the dispatch's run via require_run_scope and enforces dispatch session fencing",
    ),
    (
        "task.done",
        "the handler checks the task's team and project (require_task_in_scope)",
    ),
    (
        "task.reopen",
        "the handler checks the task's team and project (require_task_in_scope)",
    ),
    (
        "task.rm",
        "the handler checks the task's team and project (require_task_in_scope)",
    ),
    (
        "task.start",
        "the handler checks the task's team and project (require_task_in_scope)",
    ),
    (
        "task.stop",
        "the handler checks where the task's session runs, else where the task runs (require_task_run_in_scope)",
    ),
    (
        "task.update",
        "the handler checks the task's team and project (require_task_in_scope)",
    ),
    (
        "team.bot_add",
        "the handler checks every place the team uses (require_team_in_scope)",
    ),
    (
        "team.bot_rm",
        "the handler checks every place the team uses (require_team_in_scope)",
    ),
    (
        "team.bot_update",
        "the handler checks every place the team uses (require_team_in_scope)",
    ),
    (
        "team.create",
        "the handler refuses a run: the owner addresses a team by its name (G-i)",
    ),
    (
        "team.project_add",
        "the handler checks every place the team uses and the project it links",
    ),
    (
        "team.project_archive",
        "the handler checks where the project runs, as team.project_update (D3)",
    ),
    (
        "team.project_link_team",
        "the handler checks every place the teams use and the project it links",
    ),
    (
        "team.project_rm",
        "the handler checks where the project runs, as team.project_update (D3)",
    ),
    (
        "team.project_unlink_team",
        "the handler checks every place the teams use and the project it links",
    ),
    (
        "team.project_update",
        "the handler checks every place the team uses and the project it links",
    ),
    (
        "team.room_post",
        "the handler checks every place the team uses for a person's line",
    ),
    (
        "team.routine_add",
        "the handler checks every place the team uses",
    ),
    (
        "team.routine_resume",
        "the handler checks every place the team uses",
    ),
    (
        "team.routine_run",
        "the handler checks every place the team uses",
    ),
    (
        "team.routine_update",
        "the handler checks every place the team uses",
    ),
    (
        "team.update",
        "the handler refuses full access and checks a name, purpose or workspaces change by every place the team uses (G-i)",
    ),
    (
        "team.swarm_config_update",
        "the handler checks every place the team uses (require_team_in_scope)",
    ),
    (
        "team.system_role_update",
        "the handler checks every place the team uses (require_team_in_scope)",
    ),
    (
        "team.mission_cancel",
        "the handler checks every place the team uses (require_team_in_scope)",
    ),
    (
        "team.swarm_bring_back",
        "the handler checks every place the team uses (require_team_in_scope)",
    ),
    (
        "team.swarm_escalate",
        "verified by bot_run session + agent_token inside the caller's own team",
    ),
    (
        "workspace.swarm.add",
        "the handler resolves the mission through scoped agents_for(&ctx) and require_admin_for_session",
    ),
    (
        "workspace.swarm.close",
        "the handler resolves the mission through scoped agents_for(&ctx) and require_admin_for_session",
    ),
    (
        "workspace.swarm.init",
        "the handler enforces require_admin_for_session and scoped agents.show on coordinator_session_id",
    ),
    (
        "workspace.swarm.kill",
        "the handler resolves the mission through scoped agents_for(&ctx) and require_admin_for_session",
    ),
    (
        "workspace.swarm.model",
        "the handler resolves the mission through scoped agents_for(&ctx) and require_admin_for_session",
    ),
    (
        "workspace.swarm.post",
        "the handler resolves the mission through scoped agents_for(&ctx) (ensure_mission_visible)",
    ),
    (
        "workspace.swarm.task.create",
        "the handler resolves the mission through scoped agents_for(&ctx) and require_admin_for_session",
    ),
    (
        "workspace.swarm.task.update",
        "the handler resolves the mission through scoped agents_for(&ctx) and require_admin_for_session",
    ),
    (
        "workspace.swarm.thread.create",
        "the handler resolves the mission through scoped agents_for(&ctx) and require_admin_for_session",
    ),
    (
        "workspace.swarm.thread.update",
        "the handler resolves the mission through scoped agents_for(&ctx) and require_admin_for_session",
    ),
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
    "browser.host.register",
    "browser.host.reply",
    "browser.host.subscribe",
    "config.reset",
    "config.set",
    "extensions.git_cancel",
    "extensions.git_inspect",
    "extensions.git_install_extension",
    "extensions.git_install_skills",
    "extensions.install",
    "extensions.program_reinstall",
    "extensions.program_update",
    "extensions.remove",
    "extensions.rollback",
    "extensions.set_enabled",
    "extensions.settings.set",
    "extensions.update",
    // The host user's own Claude Code and Codex conversations (decisions 0157, 0246).
    "history.import",
    "history.list",
    "history.show",
    "host.forward",
    "host.forward_connect",
    "host.forward_stop",
    "host.update_begin",
    "host.update_chunk",
    "host.update_finish",
    "host.update_rollback",
    "marketplace.service.connect",
    "marketplace.service.disconnect",
    "marketplace.service.gh_accounts",
    // The repositories of one host `gh` account (decision 0262).
    "marketplace.service.gh_repos",
    "marketplace.service.gh_switch",
    "orchestration.reset",
    "project.add",
    "project.clone",
    "project.components.set",
    "project.folders.add",
    "project.folders.remove",
    // Picks which host `gh` sign-in a project acts as (decision 0262).
    "project.github_account.set",
    "project.trust_script",
    "service.shutdown",
    "skills.agents",
    "skills.bundled.install",
    "skills.bundled.refresh",
    "skills.delete",
    "skills.delete_preview",
    "skills.trash.list",
    "skills.trash.purge",
    "skills.trash.restore",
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
        "browser.eval",
        "evaluates JavaScript in the user's open MassOrca Desktop embedded browser tab",
    ),
    (
        "browser.navigate",
        "navigates the user's open MassOrca Desktop embedded browser tab",
    ),
    (
        "task.create",
        "a Board record; it starts nothing until task.start",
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
        "team.room_answer",
        "answers a card in the room; a start it causes passes the agents core",
    ),
    ("team.routine_pause", "pausing starts nothing"),
    ("team.routine_rm", "removing a routine starts nothing"),
];

/// A place a request names, by the key its params give it under.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    Session(String),
    Task(String),
    Terminal(String),
    Workspace(String),
    Project(String),
    /// A team's project, named by a Board read's `team` and `project` (G-g).
    TeamProject {
        team: String,
        project: String,
    },
}

/// Board reads whose `project` names a project of the `team` they name, not a Workspaces project (decision 0191, G-g).
const TEAM_PROJECT_KEYED: &[&str] = &["task.list", "team.board", "team.project_show"];

/// Builds a place from a params value.
type PlaceOf = fn(String) -> Place;

/// The params keys that name a place, with the kind of place each names.
const PLACE_KEYS: &[(&str, PlaceOf)] = &[
    ("session", Place::Session),
    ("parent", Place::Session),
    ("child", Place::Session),
    ("task", Place::Task),
    ("terminal", Place::Terminal),
    ("workspace", Place::Workspace),
    ("workspace_id", Place::Workspace),
    ("project", Place::Project),
];

/// Methods whose `parent` names a workspace, not a session: a workspace's parent link (decision 0202) and the children
/// filter of `workspace.list`. Elsewhere `parent` is `agent.delegate`'s session.
const WORKSPACE_PARENT_KEYED: &[&str] = &["workspace.list", "workspace.set_parent"];

/// Every place a request of `method` names, one per key it sends (decision 0191): a caller cannot hide a second place
/// behind its own session. A Board read's `project` is a project of the team it names.
fn places_of(method: &str, params: &Value) -> Vec<Place> {
    let text = |key: &str| {
        params
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .map(str::to_owned)
    };
    PLACE_KEYS
        .iter()
        .filter_map(|(key, place)| {
            let named = text(key)?;
            Some(match *key {
                "project" if TEAM_PROJECT_KEYED.contains(&method) => Place::TeamProject {
                    team: text("team").unwrap_or_default(),
                    project: named,
                },
                "parent" if WORKSPACE_PARENT_KEYED.contains(&method) => Place::Workspace(named),
                _ => place(named),
            })
        })
        .collect()
}

/// Where a place lies: its workspace and project, and for a terminal whether an agent run started it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Located {
    workspace: Option<String>,
    project: Option<String>,
    agent_terminal: bool,
}

/// Where `place` lies on this host; `None` when it does not resolve.
fn locate(state: &AppState, place: &Place) -> Option<Located> {
    let project_of = |workspace: &str| {
        state
            .store
            .get_workspace(workspace)
            .ok()
            .flatten()
            .map(|row| row.project_id)
    };
    let in_workspace = |workspace: String, agent_terminal: bool| Located {
        project: project_of(&workspace),
        workspace: Some(workspace),
        agent_terminal,
    };
    match place {
        Place::Session(selector) => Some(in_workspace(
            state.agents.show(selector).ok()?.workspace_id,
            false,
        )),
        // A Board task is where its session runs; one that never ran is where its team runs it (G-g).
        Place::Task(id) => {
            let started = state.store.get_task(id).ok()??.session_id;
            match started.and_then(|session| state.agents.show(&session).ok()) {
                Some(session) => Some(in_workspace(session.workspace_id, false)),
                None => board_located(&state.store, place),
            }
        }
        Place::TeamProject { .. } => board_located(&state.store, place),
        Place::Terminal(id) => {
            let workspace = state.terminals.get(id).ok()?.workspace_id;
            let agent_terminal = state.agents.list(Some(&workspace)).is_ok_and(|sessions| {
                sessions
                    .iter()
                    .any(|session| session.terminal_id.as_deref() == Some(id.as_str()))
            });
            Some(in_workspace(workspace, agent_terminal))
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

/// Where an unstarted Board task or a team's project runs, through its team ([`board_place`]); `None` when it does not
/// resolve, or the team has no folder yet.
fn board_located(store: &Store, place: &Place) -> Option<Located> {
    let board = match place {
        Place::Task(id) => {
            let task = store.get_task(id).ok()??;
            board_place(store, &task.team_id, task.project_id.as_deref()).ok()?
        }
        Place::TeamProject { team, project } => team_project_place(store, team, project).ok()??,
        _ => return None,
    };
    match board.scope() {
        (None, None) => None,
        (workspace, project) => Some(Located {
            workspace: workspace.map(str::to_owned),
            project: project.map(str::to_owned),
            agent_terminal: false,
        }),
    }
}

/// The run guard (decision 0191): for an agent run's request, refuses a host-wide operation, and a request whose params
/// name a place outside the run's scope. Other principals pass untouched.
pub(crate) async fn guard_run(
    principal: &Principal,
    state: &Arc<AppState>,
    method: &str,
    permission: Permission,
    params: &Value,
) -> Result<(), ErrorBody> {
    if principal.run().is_none() {
        return Ok(());
    }
    let (principal, state, method, params) = (
        principal.clone(),
        Arc::clone(state),
        method.to_owned(),
        params.clone(),
    );
    tokio::task::spawn_blocking(move || {
        guard_with_member(
            &principal,
            &method,
            permission,
            &params,
            |place| locate(&state, place),
            |place| own_team_place(&state.store, &principal, place),
        )
    })
    .await
    .unwrap_or_else(|_| {
        Err(ErrorBody::new(
            codes::INTERNAL,
            "checking the run's scope failed",
        ))
    })
}

/// Board reads a run may make of its own team's tasks and team projects wherever they run (decision 0191, S1): reads
/// match what it may already change.
const MEMBER_READS: &[&str] = &["task.list", "task.show", "team.board", "team.project_show"];

/// The team a Board place belongs to: a task's team, or the team of a team project a Board read names; `None` when it
/// does not resolve.
fn board_team(store: &Store, place: &Place) -> Option<String> {
    match place {
        Place::Task(id) => Some(store.get_task(id).ok()??.team_id),
        Place::TeamProject { team, project } => {
            team_project_place(store, team, project).ok()??;
            team_id_of(store, team).ok()?
        }
        _ => None,
    }
}

/// Whether `place` belongs to the team of the Board task whose session the run is (S1), by the Board write rule's
/// membership lookup ([`run_own_team`]). Never another team's.
fn own_team_place(store: &Store, principal: &Principal, place: &Place) -> bool {
    let (Some(run), Some(team)) = (principal.run(), board_team(store, place)) else {
        return false;
    };
    run_own_team(store, run).ok().flatten().as_deref() == Some(team.as_str())
}

/// [`guard_run`] with the places found by `locate`, and no Board membership.
#[cfg(test)]
fn guard_with(
    principal: &Principal,
    method: &str,
    permission: Permission,
    params: &Value,
    locate: impl Fn(&Place) -> Option<Located>,
) -> Result<(), ErrorBody> {
    guard_with_member(principal, method, permission, params, locate, |_| false)
}

/// [`guard_run`] with the places found by `locate`. For a scoped method a run's request must name a place, every place
/// it names must resolve, and each must lie in its scope; a write into a terminal must reach an agent run's terminal. A
/// Board read ([`MEMBER_READS`]) of a place `own_team` says is the run's own team passes wherever it runs (S1).
fn guard_with_member(
    principal: &Principal,
    method: &str,
    permission: Permission,
    params: &Value,
    locate: impl Fn(&Place) -> Option<Located>,
    own_team: impl Fn(&Place) -> bool,
) -> Result<(), ErrorBody> {
    let Some(run) = principal.run() else {
        return Ok(());
    };
    match run_guard(method) {
        Some(RunGuard::Refused) => return Err(refused_for_run(run, method)),
        Some(RunGuard::Open(_) | RunGuard::Handler(_)) => return Ok(()),
        Some(RunGuard::Scoped) | None => {}
    }
    let places = places_of(method, params);
    if places.is_empty() {
        // A read that names no place, such as a list, passes; a scoped method fails closed (G-a).
        if permission == Permission::Read {
            return Ok(());
        }
        return Err(no_place(run, method));
    }
    for place in &places {
        if MEMBER_READS.contains(&method) && own_team(place) {
            continue;
        }
        let Some(located) = locate(place) else {
            return Err(no_place(run, method));
        };
        require_run_scope(
            principal,
            method,
            located.workspace.as_deref(),
            located.project.as_deref(),
        )?;
        if TERMINAL_WRITES.contains(&method)
            && matches!(place, Place::Terminal(_))
            && !located.agent_terminal
        {
            return Err(ErrorBody::new(
                codes::PERMISSION_RUN_SCOPE,
                format!(
                    "{method} from agent run {} may write only into an agent run's terminal in its scope, not into a \
                     shell terminal of the owner; start an agent with agent.start or agent.delegate and prompt it instead",
                    run.session
                ),
            ));
        }
    }
    Ok(())
}

/// A run's request that names no place, or one that does not resolve, fails closed (decision 0191).
fn no_place(run: &RunIdentity, method: &str) -> ErrorBody {
    ErrorBody::new(
        codes::PERMISSION_RUN_SCOPE,
        format!(
            "{method} from agent run {} must name a session, task, terminal, workspace or project that exists in its \
             scope (workspace {}, project {}); name one of those, or ask the owner to do this from their own client",
            run.session, run.workspace, run.project
        ),
    )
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
mod board_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permission::Permission;
    use crate::permission::tests::run_principal;

    /// A fake host: workspaces `ws-1` (the run's own) and `ws-9` in `proj-1`, `ws-2` in `proj-2`; session `own` runs in
    /// `ws-1` and `other` in `ws-2`; terminal `agent-term` is an agent run's in `ws-9`, `shell` the owner's in `ws-1`,
    /// and `far-shell` the owner's in `ws-2`.
    fn host(place: &Place) -> Option<Located> {
        let at = |workspace: &str, project: &str, agent_terminal: bool| Located {
            workspace: Some(workspace.to_owned()),
            project: Some(project.to_owned()),
            agent_terminal,
        };
        match place {
            Place::Session(id) if id == "own" => Some(at("ws-1", "proj-1", false)),
            Place::Session(id) if id == "other" => Some(at("ws-2", "proj-2", false)),
            Place::Terminal(id) if id == "agent-term" => Some(at("ws-9", "proj-1", true)),
            Place::Terminal(id) if id == "shell" => Some(at("ws-1", "proj-1", false)),
            Place::Terminal(id) if id == "far-shell" => Some(at("ws-2", "proj-2", false)),
            Place::Workspace(id) if id == "ws-1" || id == "ws-9" => Some(at(id, "proj-1", false)),
            Place::Workspace(id) if id == "ws-2" => Some(at("ws-2", "proj-2", false)),
            Place::Project(id) if id == "proj-1" || id == "proj-2" => Some(Located {
                workspace: None,
                project: Some(id.clone()),
                agent_terminal: false,
            }),
            _ => None,
        }
    }

    fn guard(method: &str, params: Value) -> Result<(), ErrorBody> {
        guard_with(
            &run_principal(),
            method,
            Permission::Workspace,
            &params,
            host,
        )
    }

    fn refused(method: &str, params: Value) -> ErrorBody {
        guard(method, params).expect_err("refused")
    }

    #[test]
    fn a_request_names_every_place_it_sends() {
        let params = serde_json::json!({
            "session": "s", "child": "c", "task": "t", "terminal": "r", "workspace": "w", "workspace_id": "i",
            "project": "p", "team": "not a place", "workspace_name": 1
        });
        assert_eq!(
            places_of("agent.prompt", &params),
            [
                Place::Session("s".to_owned()),
                Place::Session("c".to_owned()),
                Place::Task("t".to_owned()),
                Place::Terminal("r".to_owned()),
                Place::Workspace("w".to_owned()),
                Place::Workspace("i".to_owned()),
                Place::Project("p".to_owned()),
            ]
        );
        assert!(places_of("agent.prompt", &serde_json::json!({ "workspace": " " })).is_empty());
    }

    #[test]
    fn a_place_outside_the_run_scope_is_refused_through_locate() {
        assert!(
            guard(
                "terminal.create",
                serde_json::json!({ "workspace": "ws-9" })
            )
            .is_ok()
        );
        let error = refused(
            "terminal.create",
            serde_json::json!({ "workspace": "ws-2" }),
        );
        assert_eq!(error.code, codes::PERMISSION_RUN_SCOPE);
        assert!(error.message.contains("proj-2"), "{}", error.message);
        // The owner is never checked.
        assert!(
            guard_with(
                &Principal::Owner,
                "terminal.create",
                Permission::Workspace,
                &serde_json::json!({ "workspace": "ws-2" }),
                host
            )
            .is_ok()
        );
    }

    #[test]
    fn a_run_prompts_and_removes_only_in_its_scope() {
        assert!(
            guard(
                "agent.prompt",
                serde_json::json!({ "session": "own", "text": "go" })
            )
            .is_ok()
        );
        assert_eq!(
            refused(
                "agent.prompt",
                serde_json::json!({ "session": "other", "text": "go" })
            )
            .code,
            codes::PERMISSION_RUN_SCOPE
        );
        assert!(
            guard(
                "workspace.remove",
                serde_json::json!({ "workspace": "ws-9" })
            )
            .is_ok()
        );
        assert_eq!(
            refused(
                "workspace.remove",
                serde_json::json!({ "workspace": "ws-2" })
            )
            .code,
            codes::PERMISSION_RUN_SCOPE
        );
    }

    #[test]
    fn a_run_writes_only_into_an_agent_terminal_in_its_scope() {
        for method in ["terminal.input", "terminal.attach"] {
            assert!(
                guard(method, serde_json::json!({ "terminal": "agent-term" })).is_ok(),
                "{method}"
            );
            let shell = refused(method, serde_json::json!({ "terminal": "shell" }));
            assert_eq!(shell.code, codes::PERMISSION_RUN_SCOPE, "{method}");
            assert!(
                shell.message.contains("shell terminal of the owner"),
                "{}",
                shell.message
            );
            assert!(
                guard(method, serde_json::json!({ "terminal": "far-shell" })).is_err(),
                "{method}"
            );
        }
        // Other terminal calls in scope may reach a shell; out of scope they may not.
        assert!(guard("terminal.kill", serde_json::json!({ "terminal": "shell" })).is_ok());
        assert!(
            guard(
                "terminal.kill",
                serde_json::json!({ "terminal": "far-shell" })
            )
            .is_err()
        );
    }

    #[test]
    fn a_run_references_terminals_only_when_both_workspaces_are_in_scope() {
        for method in ["terminal.ref_add", "terminal.ref_remove"] {
            // Both ws-9 (target) and shell/ws-1 (source) are in proj-1 -> allowed.
            assert!(
                guard(
                    method,
                    serde_json::json!({ "workspace": "ws-9", "terminal": "shell" })
                )
                .is_ok(),
                "{method}"
            );
            // Target workspace in proj-2 -> refused.
            assert_eq!(
                refused(
                    method,
                    serde_json::json!({ "workspace": "ws-2", "terminal": "shell" })
                )
                .code,
                codes::PERMISSION_RUN_SCOPE,
                "{method}"
            );
            // Source terminal in proj-2 -> refused even when target workspace is in proj-1.
            assert_eq!(
                refused(
                    method,
                    serde_json::json!({ "workspace": "ws-1", "terminal": "far-shell" })
                )
                .code,
                codes::PERMISSION_RUN_SCOPE,
                "{method}"
            );
            // Missing terminal -> fails closed.
            assert_eq!(
                refused(
                    method,
                    serde_json::json!({ "workspace": "ws-1", "terminal": "missing" })
                )
                .code,
                codes::PERMISSION_RUN_SCOPE,
                "{method}"
            );
        }
    }

    #[test]
    fn a_missing_or_unresolved_place_fails_closed() {
        let missing = refused("agent.start", serde_json::json!({ "kind": "claude" }));
        assert_eq!(missing.code, codes::PERMISSION_RUN_SCOPE);
        assert!(missing.message.contains("must name"), "{}", missing.message);
        assert_eq!(
            refused(
                "workspace.remove",
                serde_json::json!({ "workspace": "gone" })
            )
            .code,
            codes::PERMISSION_RUN_SCOPE
        );
        // An extension's method is refused too when it names no place.
        assert!(guard("ext.tool.run", serde_json::json!({})).is_err());
        // A method its handler checks, and an open one, need no place here.
        assert!(
            guard(
                "automation.run_now",
                serde_json::json!({ "automation": "nightly" })
            )
            .is_ok()
        );
        assert!(guard("task.create", serde_json::json!({ "team": "builders" })).is_ok());
    }

    /// A run's reads pass when they name no place, and are scoped when they do (decision 0191): its lists keep working.
    #[test]
    fn a_run_reads_lists_and_its_reads_naming_a_place_are_scoped() {
        let read = |method: &str, params: Value| {
            guard_with(&run_principal(), method, Permission::Read, &params, host)
        };
        for (method, params) in [
            ("agent.list", serde_json::json!({})),
            ("workspace.list", serde_json::json!({})),
            ("project.list", serde_json::json!({})),
            ("task.list", serde_json::json!({ "team": "builders" })),
            ("team.show", serde_json::json!({ "team": "builders" })),
            ("secret.status", serde_json::json!({})),
            ("secret.list", serde_json::json!({ "scope": "project:app" })),
            ("secret.requests", serde_json::json!({ "all": true })),
        ] {
            assert!(read(method, params).is_ok(), "{method}");
        }
        assert!(read("agent.list", serde_json::json!({ "workspace": "ws-9" })).is_ok());
        assert_eq!(
            read("agent.list", serde_json::json!({ "workspace": "ws-2" }))
                .unwrap_err()
                .code,
            codes::PERMISSION_RUN_SCOPE
        );
        assert!(
            read(
                "terminal.show",
                serde_json::json!({ "terminal": "far-shell" })
            )
            .is_err()
        );
        assert!(read("workspace.show", serde_json::json!({ "workspace": "gone" })).is_err());
        // A scoped method that names no place still fails closed (G-a).
        assert!(guard("workspace.remove", serde_json::json!({})).is_err());
    }

    #[test]
    fn every_place_a_request_sends_is_checked_not_only_the_first() {
        let error = refused(
            "agent.prompt",
            serde_json::json!({ "session": "own", "workspace": "ws-2", "text": "go" }),
        );
        assert_eq!(error.code, codes::PERMISSION_RUN_SCOPE);
        assert!(
            guard(
                "agent.prompt",
                serde_json::json!({ "session": "own", "workspace": "ws-9" })
            )
            .is_ok()
        );
    }

    #[test]
    fn a_run_links_a_parent_and_lists_children_only_within_its_scope() {
        // For these methods `parent` names a workspace, so the parent is checked like the child (decision 0202).
        assert!(
            guard(
                "workspace.set_parent",
                serde_json::json!({ "workspace": "ws-1", "parent": "ws-9" })
            )
            .is_ok()
        );
        for params in [
            serde_json::json!({ "workspace": "ws-1", "parent": "ws-2" }),
            serde_json::json!({ "workspace": "ws-2", "parent": "ws-1" }),
        ] {
            assert_eq!(
                refused("workspace.set_parent", params).code,
                codes::PERMISSION_RUN_SCOPE
            );
        }
        assert!(
            guard(
                "workspace.set_parent",
                serde_json::json!({ "workspace": "ws-9", "no_parent": true })
            )
            .is_ok()
        );
        let read = |params: Value| {
            guard_with(
                &run_principal(),
                "workspace.list",
                Permission::Read,
                &params,
                host,
            )
        };
        assert!(read(serde_json::json!({ "parent": "ws-9" })).is_ok());
        assert_eq!(
            read(serde_json::json!({ "parent": "ws-2" }))
                .unwrap_err()
                .code,
            codes::PERMISSION_RUN_SCOPE
        );
        assert_eq!(
            places_of(
                "workspace.set_parent",
                &serde_json::json!({ "workspace": "ws-1", "parent": "ws-9" })
            ),
            [
                Place::Workspace("ws-9".to_owned()),
                Place::Workspace("ws-1".to_owned()),
            ]
        );
        // Elsewhere `parent` still names a session, as `agent.delegate`'s does.
        assert_eq!(
            places_of("agent.delegate", &serde_json::json!({ "parent": "own" })),
            [Place::Session("own".to_owned())]
        );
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

    /// A run cannot add a project, by registering a folder or by cloning one onto the host (decision 0201).
    #[test]
    fn a_run_cannot_add_or_clone_a_project() {
        for method in ["project.add", "project.clone"] {
            assert_eq!(run_guard(method), Some(RunGuard::Refused), "{method}");
        }
    }

    /// Team records a team starts work from later are checked by their handlers, not open (decision 0191, G-c).
    #[test]
    fn team_records_that_start_work_later_are_checked_by_their_handlers() {
        for method in [
            "team.bot_add",
            "team.bot_rm",
            "team.bot_update",
            "team.project_add",
            "team.project_rm",
            "team.project_update",
            "task.stop",
        ] {
            assert!(
                matches!(run_guard(method), Some(RunGuard::Handler(_))),
                "{method}"
            );
        }
    }

    /// G4: orchestration.reset is host-wide (refused for runs) and every other orchestration.* method is Handler-checked.
    #[test]
    fn orchestration_reset_is_refused_and_other_orchestration_methods_are_handler_checked() {
        assert_eq!(
            run_guard("orchestration.reset"),
            Some(RunGuard::Refused),
            "orchestration.reset must be HOST_WIDE"
        );
        let err = refused("orchestration.reset", serde_json::json!({ "scope": "all" }));
        assert_eq!(err.code, codes::PERMISSION_RUN_SCOPE);

        for method in [
            "orchestration.run_create",
            "orchestration.run_use",
            "orchestration.run_current",
            "orchestration.run_list",
            "orchestration.run_show",
            "orchestration.run_phase",
            "orchestration.run_config",
            "orchestration.milestone_create",
            "orchestration.milestone_list",
            "orchestration.milestone_update",
            "orchestration.task_create",
            "orchestration.task_list",
            "orchestration.task_update",
            "orchestration.message_send",
            "orchestration.message_list",
            "orchestration.message_ack",
            "orchestration.worker_done",
            "orchestration.ask",
            "orchestration.gate_create",
            "orchestration.gate_list",
            "orchestration.gate_resolve",
            "orchestration.artifact_write",
            "orchestration.artifact_read",
            "orchestration.artifact_list",
            "orchestration.dispatch",
            "orchestration.dispatch_list",
            "orchestration.rotate",
            "orchestration.request_show",
        ] {
            assert!(
                matches!(run_guard(method), Some(RunGuard::Handler(_))),
                "{method} must be Handler-checked"
            );
        }
    }

    /// Every core method, reads included, is classified: scoped by its params, checked by its handler, refused, or open
    /// with a reason. A new method that nobody classified fails here, so none is refused or left open by accident.
    #[test]
    fn every_core_method_has_a_run_guard() {
        let registries = crate::context::Registries::default();
        let _handles = crate::features::register_core(&registries).expect("the core registers");
        let unclassified: Vec<String> = registries
            .methods
            .methods()
            .into_iter()
            .filter(|info| info.owner == crate::owner::Owner::Core)
            .filter(|info| run_guard(&info.method).is_none())
            .map(|info| info.method)
            .collect();
        assert!(
            unclassified.is_empty(),
            "every core method needs a decision for agent runs (decision 0191). Add each of {unclassified:?} to one              list in crates/server/src/permission/run_guard.rs, e.g. `\"{first}\",` in SCOPED when its params name              the place it acts on (session, workspace, project, terminal, task), in READS for a read, in HOST_WIDE              when a run must never call it, or `(\"{first}\", \"<handler that checks it>\"),` in HANDLER or              `(\"{first}\", \"<why any run may call it>\"),` in OPEN",
            first = unclassified.first().map_or("", String::as_str),
        );
    }
}
