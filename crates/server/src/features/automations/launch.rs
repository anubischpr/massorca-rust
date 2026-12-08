//! Starts an automation run's agent (decision 0125): the automation's prompt and agent, through the same agent start a
//! task uses, in the place its destination names (decision 0127). By default a git project runs in one worktree kept for
//! the automation, made on its first run, and a folder project runs in its folder. The run gets no vault secrets and the
//! agent's default permission mode.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use massorca_core_agents::history::UsualHomes;
use massorca_core_agents::{Agents, SecretGrant};
use massorca_core_store::{AutomationRow, AutomationRunRow, Store, destination, now_ms};
use massorca_core_workspace::Workspaces;
use massorca_protocol::methods::agents::AgentStartParams;
use massorca_protocol::methods::projects::{Project, ProjectKind};
use massorca_protocol::methods::workspaces::{Workspace, WorkspaceCreateParams};
use massorca_protocol::{ErrorBody, codes};

use super::completion::settle_session;
use super::launch_options::{
    Previous, check_add_dirs, check_extra_args, previous_session, split_effort, stored_args,
};
use super::ownership::still_runnable;
use crate::features::teams::{store_error, worktree_name};

/// Why a run receives no vault secrets: an automation records no host-admin creator.
const WITHHELD: &str =
    "vault secrets do not go to automation runs: an automation records no host-admin creator";
/// The request id of a run's agent start is this and the run id, so a retry, or the sweep at start, finds its session.
pub(super) const RUN_REQUEST_PREFIX: &str = "automation.run:";
/// The name of a folder project's workspace when the project has none at its own path.
const FOLDER_WORKSPACE: &str = "automations";
/// The sentence of a run whose reused session another run holds in progress.
const BUSY: &str =
    "The session this automation reuses is still running another run, so the run did not start.";
/// Serializes this process's dispatches: choosing the session a run reuses or falls back from and claiming it are one
/// step, so two runs never both fall back or both start on one session (AUTO-06).
static DISPATCH: Mutex<()> = Mutex::new(());

/// What a run asks of the agent service: `Agents` in the service, a stand-in in tests.
pub(super) trait RunAgents {
    /// The session an earlier run of `automation` left, as reuse judges it (AUTO-06).
    fn previous(&self, store: &Store, automation: &AutomationRow) -> Result<Previous, ErrorBody>;
    fn prompt(&self, session: &str, text: &str) -> Result<(), ErrorBody>;
    /// Starts a fresh session; returns its id.
    fn start(&self, params: AgentStartParams) -> Result<String, ErrorBody>;
}

impl RunAgents for Agents {
    fn previous(&self, store: &Store, automation: &AutomationRow) -> Result<Previous, ErrorBody> {
        previous_session(store, self, automation)
    }

    fn prompt(&self, session: &str, text: &str) -> Result<(), ErrorBody> {
        Agents::prompt(self, session, text, false)?;
        Ok(())
    }

    fn start(&self, params: AgentStartParams) -> Result<String, ErrorBody> {
        Ok(Agents::start(self, params, SecretGrant::Withhold(WITHHELD))?.id)
    }
}

/// Starts the agent of a stored dispatching run and records what happened on it: dispatched with its session, or failed
/// with the reason. It never fails its caller. Returns the workspace it made, if any, so the caller can announce it.
/// `revision` is the owner's revision the run was recorded at: an owner changed since starts nothing (AUTO-08).
pub(super) fn dispatch(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    usual_homes: &UsualHomes,
    automation: &AutomationRow,
    run: &AutomationRunRow,
    revision: i64,
) -> Option<String> {
    let _serial = DISPATCH.lock().unwrap_or_else(PoisonError::into_inner);
    let dispatched = dispatch_with(store, agents, workspaces, automation, run, revision);
    // A Done that landed before the run named its session would never reach the listener otherwise.
    if let Some(session) = &dispatched.session
        && let Ok(view) = agents.show(session)
        && let Err(error) = settle_session(store, agents, usual_homes, &view)
    {
        tracing::warn!(code = %error.code, "a run that ended at once could not be settled: {}", error.message);
    }
    dispatched.made
}

/// What one dispatch did: the session it started or prompted, and the workspace it made, kept when the run failed after.
pub(super) struct Dispatched {
    pub(super) session: Option<String>,
    pub(super) made: Option<String>,
}

/// `dispatch` without its lock and its settle, over any [`RunAgents`].
pub(super) fn dispatch_with(
    store: &Store,
    agents: &dyn RunAgents,
    workspaces: &Workspaces,
    automation: &AutomationRow,
    run: &AutomationRunRow,
    revision: i64,
) -> Dispatched {
    let mut placed = None;
    let started = start(
        store,
        agents,
        workspaces,
        automation,
        run,
        revision,
        &mut placed,
    );
    let workspace = placed.as_ref().map(|(id, _)| id.clone());
    // A workspace made for a run that then failed stays, and is announced: removing work is riskier than showing it.
    let made = placed.and_then(|(id, made)| made.then_some(id));
    match started {
        Ok(session) => {
            let workspace = workspace.unwrap_or_default();
            record(|| {
                store.mark_automation_run_dispatched(&run.id, &session, &workspace, now_ms())
            });
            Dispatched {
                session: Some(session),
                made,
            }
        }
        Err(error) => {
            record(|| {
                store.fail_automation_run_in(
                    &run.id,
                    &error.code,
                    &error.message,
                    workspace.as_deref(),
                    now_ms(),
                )
            });
            Dispatched {
                session: None,
                made,
            }
        }
    }
}

/// Writes a run's state, trying once more when the write fails. A run still dispatching is failed at the next service
/// start, so its state never lives only in the log.
fn record(mut write: impl FnMut() -> Result<bool, massorca_core_store::StoreError>) {
    for attempt in 1..=2 {
        match write() {
            Ok(_) => return,
            Err(error) => {
                tracing::warn!(
                    attempt,
                    "an automation run's state could not be saved: {error}"
                );
            }
        }
    }
}

/// The session of the started or prompted agent. `placed` gets the run's workspace, and whether this call made it, as
/// soon as it is placed, so a run that fails after keeps it.
fn start(
    store: &Store,
    agents: &dyn RunAgents,
    workspaces: &Workspaces,
    automation: &AutomationRow,
    run: &AutomationRunRow,
    revision: i64,
    placed: &mut Option<(String, bool)>,
) -> Result<String, ErrorBody> {
    // Before a workspace is made, and again right before the agent is asked for anything.
    still_runnable(store, &automation.id, revision)?;
    let project_id = automation.project_id.as_deref().ok_or_else(|| {
        ErrorBody::new(
            codes::AUTOMATION_NO_PROJECT,
            "the automation has no project",
        )
    })?;
    let project = workspaces.show_project(project_id)?;
    let (workspace, made) = place(workspaces, automation, &project, run)?;
    *placed = Some((workspace.id.clone(), made));
    // Reuse submits the prompt to a live previous session. One that has ended starts a fresh session here, recorded on
    // the run before the start (AUTO-06).
    let fallback = match agents.previous(store, automation)? {
        Previous::Live(session) => {
            // The run is claimed before its prompt is typed, so a stop in between is settled at the next start (AUTO-06).
            let intent = Intent {
                session: Some(&session),
                workspace_id: &workspace.id,
                reuse_baseline_ms: Some(now_ms()),
                fallback: None,
            };
            claim(store, run, &automation.id, revision, intent)?;
            agents.prompt(&session, &automation.prompt)?;
            return Ok(session);
        }
        previous => previous.fallback().map(str::to_owned),
    };
    let (args, effort) = launch_args(automation, &workspace, &project)?;
    let intent = Intent {
        session: None,
        workspace_id: &workspace.id,
        reuse_baseline_ms: None,
        fallback: fallback.as_deref(),
    };
    claim(store, run, &automation.id, revision, intent)?;
    agents.start(start_params(automation, &workspace.id, run, args, effort))
}

/// What a run records it is about to do (AUTO-06).
struct Intent<'a> {
    /// The session it reuses.
    session: Option<&'a str>,
    workspace_id: &'a str,
    reuse_baseline_ms: Option<i64>,
    /// The session a fresh run starts after.
    fallback: Option<&'a str>,
}

/// Records what a run is about to do while it is still dispatching, through the store's claim (AUTO-06), and only while
/// the automation is still owned at the run's `revision` (AUTO-08): the claim checks the owner as part of its write. A
/// claim refused for its owner fails with the owner or orphan code; one that does not find the run dispatching was settled
/// meanwhile. Either way nothing starts.
fn claim(
    store: &Store,
    run: &AutomationRunRow,
    automation_id: &str,
    revision: i64,
    intent: Intent<'_>,
) -> Result<(), ErrorBody> {
    let claimed = store
        .claim_automation_run_at_revision(
            &run.id,
            intent.session,
            intent.workspace_id,
            intent.reuse_baseline_ms,
            intent.fallback,
            revision,
        )
        .map_err(store_error)?;
    if !claimed {
        still_runnable(store, automation_id, revision)?;
    }
    match (claimed, intent.session) {
        (true, _) => Ok(()),
        // Another run holds the reused session in progress, so this run must not start on it (AUTO-06).
        (false, Some(_)) => Err(ErrorBody::new(codes::AGENT_BUSY, BUSY)),
        (false, None) => Err(ErrorBody::new(
            codes::INTERNAL,
            "the run was settled before its agent started",
        )),
    }
}

/// The extra arguments a fresh run starts its agent with, checked again at start: a value stored before a rule changed is
/// refused here, and `--add-dir` must name a folder inside the run's workspace or the project (AUTO-06).
fn launch_args(
    automation: &AutomationRow,
    workspace: &Workspace,
    project: &Project,
) -> Result<(Vec<String>, Option<String>), ErrorBody> {
    let args = stored_args(automation.extra_args.as_deref());
    check_extra_args(&automation.agent_kind, &args)?;
    check_add_dirs(&args, Path::new(&workspace.path), Path::new(&project.path))?;
    Ok(split_effort(&args))
}

/// The request a run's agent start sends: the automation's prompt and agent, with its extra arguments after the agent's own.
fn start_params(
    automation: &AutomationRow,
    workspace_id: &str,
    run: &AutomationRunRow,
    args: Vec<String>,
    effort: Option<String>,
) -> AgentStartParams {
    AgentStartParams {
        workspace: Some(workspace_id.to_owned()),
        kind: automation.agent_kind.clone(),
        prompt: Some(automation.prompt.clone()),
        args,
        env: BTreeMap::new(),
        read_only: false,
        title: Some(automation.name.clone()),
        cols: None,
        rows: None,
        // A retry of this run finds its session instead of starting a second one.
        request_id: Some(format!("{RUN_REQUEST_PREFIX}{}", run.id)),
        permission_mode: None,
        model: None,
        fast: None,
        effort,
        account: None,
        trust_vendor_home: None,
    }
}

/// Where the automation's runs work, and whether this call made it: its destination's workspace, a worktree made for
/// this run, or the project's own place.
fn place(
    workspaces: &Workspaces,
    automation: &AutomationRow,
    project: &Project,
    run: &AutomationRunRow,
) -> Result<(Workspace, bool), ErrorBody> {
    match automation.destination.as_str() {
        destination::EXISTING_WORKSPACE => {
            let id = automation
                .destination_workspace_id
                .as_deref()
                .unwrap_or_default();
            Ok((workspaces.show_workspace(id)?, false))
        }
        destination::PROJECT_WORKTREE_PER_RUN => run_worktree(workspaces, automation, project, run),
        _ => project_place(workspaces, automation, project),
    }
}

/// A new worktree for one run, titled with the automation's name and started from its base branch when it has one. Its
/// request id is the run's, so a retry finds the worktree the first try made.
fn run_worktree(
    workspaces: &Workspaces,
    automation: &AutomationRow,
    project: &Project,
    run: &AutomationRunRow,
) -> Result<(Workspace, bool), ErrorBody> {
    let created = workspaces.create_workspace_once(WorkspaceCreateParams {
        startup_agent: None,
        project: project.id.clone(),
        name: automation.name.clone(),
        branch: None,
        base: automation.base_branch.clone(),
        existing_branch: false,
        refresh_base: false,
        path: None,
        request_id: Some(format!("automation.run-worktree:{}", run.id)),
        no_setup: false,
        unique_name: true,
        name_generated: false,
        in_place: false,
    })?;
    Ok((created.workspace, !created.repeated))
}

/// The project's own place (decision 0125): one worktree kept for the automation, or the folder's workspace.
fn project_place(
    workspaces: &Workspaces,
    automation: &AutomationRow,
    project: &Project,
) -> Result<(Workspace, bool), ErrorBody> {
    match project.kind {
        ProjectKind::Git => {
            let created = workspaces.create_workspace_once(WorkspaceCreateParams {
                startup_agent: None,
                project: project.id.clone(),
                name: worktree_name(&automation.name, &id_tail(&automation.id)),
                branch: None,
                base: None,
                existing_branch: false,
                refresh_base: false,
                path: None,
                request_id: Some(format!("automation.worktree:{}", automation.id)),
                no_setup: false,
                unique_name: false,
                name_generated: false,
                in_place: false,
            })?;
            Ok((created.workspace, !created.repeated))
        }
        ProjectKind::Folder => folder(workspaces, project),
        ProjectKind::Unknown => Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            format!(
                "project {} is of a kind this host cannot run in",
                project.name
            ),
        )),
    }
}

/// The random end of an automation's id: a worktree name keeps six characters of it, so two automations with one
/// name get two worktrees.
fn id_tail(automation_id: &str) -> String {
    let alnum: Vec<char> = automation_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    alnum[alnum.len().saturating_sub(6)..].iter().collect()
}

/// A folder project's workspace at the project's own path, made when it has none; shared by several writers.
fn folder(workspaces: &Workspaces, project: &Project) -> Result<(Workspace, bool), ErrorBody> {
    let found = workspaces
        .list_workspaces(Some(&project.id))?
        .into_iter()
        .find(|workspace| workspace.path == project.path);
    let (workspace, made) = match found {
        Some(workspace) => (workspace, false),
        None => {
            let created = workspaces.create_workspace_once(WorkspaceCreateParams {
                startup_agent: None,
                project: project.id.clone(),
                name: FOLDER_WORKSPACE.to_owned(),
                branch: None,
                base: None,
                existing_branch: false,
                refresh_base: false,
                path: None,
                request_id: Some(format!("automation.folder:{}", project.id)),
                no_setup: false,
                unique_name: true,
                name_generated: false,
                in_place: false,
            })?;
            (created.workspace, !created.repeated)
        }
    };
    workspaces.share_writers(&workspace.id)?;
    Ok((workspace, made))
}

#[cfg(test)]
#[path = "dispatch_tests.rs"]
mod dispatch_tests;

#[cfg(test)]
mod tests {
    use massorca_core_store::{AutomationRow, AutomationRunRow, Store, new_id, run_state};
    use massorca_protocol::codes;

    use super::{Intent, claim, id_tail, split_effort, start_params, stored_args};
    use crate::features::teams::worktree_name;

    #[test]
    fn the_worktree_is_named_after_the_automation_and_the_end_of_its_id() {
        let tail = id_tail("0192f3a4-7b1c-7e2d-9f00-1a2b3c4d5e6f");
        assert_eq!(tail, "4d5e6f");
        assert_eq!(worktree_name("Morning PRs", &tail), "morning-prs-4d5e6f");
    }

    #[test]
    fn the_stored_extra_arguments_reach_the_agent_start() {
        let automation = AutomationRow {
            agent_kind: "claude".to_owned(),
            extra_args: Some(r#"["--model","sonnet","--effort=high"]"#.to_owned()),
            ..AutomationRow::default()
        };
        let run = AutomationRunRow {
            id: "run-1".to_owned(),
            ..AutomationRunRow::default()
        };
        let (args, effort) = split_effort(&stored_args(automation.extra_args.as_deref()));
        let params = start_params(&automation, "ws-1", &run, args, effort);
        // The level goes to the start, which applies the kind's declared effort (codex: `-c model_reasoning_effort=<level>`).
        assert_eq!(params.args, ["--model", "sonnet"]);
        assert_eq!(params.effort.as_deref(), Some("high"));
        assert_eq!(params.workspace.as_deref(), Some("ws-1"));
        assert_eq!(params.request_id.as_deref(), Some("automation.run:run-1"));
    }

    #[test]
    fn a_reused_session_another_run_holds_refuses_the_claim_as_busy() {
        let store = Store::open_in_memory().expect("in-memory store opens");
        let automation = AutomationRow {
            id: new_id(),
            name: "Morning PRs".to_owned(),
            prompt: "Summarise the open pull requests".to_owned(),
            agent_kind: "claude".to_owned(),
            cadence: "daily".to_owned(),
            time: "09:00".to_owned(),
            enabled: true,
            destination: massorca_core_store::destination::PROJECT_DEFAULT.to_owned(),
            created_at: 1,
            updated_at: 1,
            ..AutomationRow::default()
        };
        store.insert_automation(&automation).unwrap();
        let dispatching = |scheduled_for: i64| AutomationRunRow {
            id: new_id(),
            automation_id: automation.id.clone(),
            trigger: "manual".to_owned(),
            scheduled_for,
            occurrences: 1,
            state: run_state::DISPATCHING.to_owned(),
            created_at: scheduled_for,
            ..AutomationRunRow::default()
        };
        let mut held = dispatching(1);
        store.insert_automation_run(&mut held, None).unwrap();
        let mut second = dispatching(2);
        store.insert_automation_run(&mut second, None).unwrap();
        claim(
            &store,
            &held,
            &automation.id,
            1,
            Intent {
                session: Some("s1"),
                workspace_id: "w1",
                reuse_baseline_ms: Some(10),
                fallback: None,
            },
        )
        .unwrap();

        let error = claim(
            &store,
            &second,
            &automation.id,
            1,
            Intent {
                session: Some("s1"),
                workspace_id: "w1",
                reuse_baseline_ms: Some(11),
                fallback: None,
            },
        )
        .unwrap_err();
        assert_eq!(error.code, codes::AGENT_BUSY);
        // A fresh start claims no session, so the held one does not stop it.
        claim(
            &store,
            &second,
            &automation.id,
            1,
            Intent {
                session: None,
                workspace_id: "w1",
                reuse_baseline_ms: None,
                fallback: Some("s1"),
            },
        )
        .unwrap();
    }
}
