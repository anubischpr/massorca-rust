//! `task.dispatch` (capability `task-dispatch/1`, decision 0252): dispatches a Board task to an existing live
//! supervised terminal (or session), or spawns a new supervised worker terminal for the task while keeping the
//! three-failure circuit breaker (`task.circuit_broken`) and run-identity scope intact.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use massorca_core_agents::{Agents, SecretGrant, launch as core_launch};
use massorca_core_store::{
    BotRow, Store, TASK_START_REQUEST_PREFIX, TASK_WORKTREE_REQUEST_PREFIX,
    TaskOrigin as StoredOrigin, TaskOutcome, TaskRow, TeamProjectRow, TeamRow, new_id, now_ms,
};
use massorca_core_workspace::{DomainError, Workspaces};
use massorca_protocol::methods::agents::{ActivityState, AgentSession, AgentStartParams, Outcome};
use massorca_protocol::methods::events::{
    ChangeEvent, TOPIC_PROJECT_ADDED, TOPIC_TASK_CHANGED, TOPIC_WORKSPACE_CREATED,
};
use massorca_protocol::methods::projects::{ProjectAddParams, ProjectKind};
use massorca_protocol::methods::tasks::{
    self, CardState, Column, DispatchTargetKind, Task, TaskDispatchParams, TaskDispatchResult,
    TaskOrigin,
};
use massorca_protocol::methods::terminals::TerminalState;
use massorca_protocol::methods::workspaces::{Workspace, WorkspaceCreateParams};
use massorca_protocol::{ErrorBody, capabilities, codes};
use serde_json::json;

use crate::commands::{CommandDescriptor, command};
use crate::context::{AppState, Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::agents::secret_grant;
use crate::features::teams::{
    blocking, invalid, non_blank, observed_outcome, optional_text, require_task_place_in_scope,
    start_gate, store_error, worktree_name,
};
use crate::features::workspace_domain::for_mutation;
use crate::owner::Owner;
use crate::permission::{Permission, Principal, authorize, require_run_scope};
use crate::registry::RegistrationHandle;
use crate::server_terminals::ServerTerminals;

const TEAMS_FOLDER: &str = "bot-teams";
const TEAMS_PROJECT_NAME: &str = "Bot teams";
const ACCESS_FULL: &str = "full";
const CIRCUIT_BREAK_FAILURES: u32 = 3;
const DISPATCH_REQUEST_PREFIX: &str = "task.dispatch:";
const MAX_CACHED_DISPATCHES: usize = 256;

#[derive(Clone)]
struct CachedDispatch {
    task_id: String,
    target_key: String,
    result: TaskDispatchResult,
}

#[derive(Default)]
struct DispatchCache {
    order: VecDeque<String>,
    entries: HashMap<String, CachedDispatch>,
}

static DISPATCH_CACHE: OnceLock<Mutex<DispatchCache>> = OnceLock::new();

fn dispatch_cache() -> &'static Mutex<DispatchCache> {
    DISPATCH_CACHE.get_or_init(|| Mutex::new(DispatchCache::default()))
}

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    Ok(vec![
        registries
            .capabilities
            .register(capabilities::TASK_DISPATCH, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            tasks::DISPATCH,
            capabilities::TASK_DISPATCH,
            Permission::Workspace,
            dispatch,
        )?,
    ])
}

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![command(
        "task.dispatch",
        "Dispatch a Board task to an existing supervised terminal or spawn a new worker terminal",
        tasks::DISPATCH,
        json!({
            "type": "object",
            "required": ["task"],
            "properties": {
                "task": { "type": "string" },
                "terminal": { "type": "string" },
                "session": { "type": "string" },
                "kind": { "type": "string" },
                "model": { "type": "string" },
                "effort": { "type": "string" },
                "permission_mode": { "type": "string" },
                "preamble": { "type": "string" },
                "force": { "type": "boolean" },
                "dry_run": { "type": "boolean" },
                "request_id": { "type": "string" }
            }
        }),
    )]
}

#[derive(Default)]
struct Changes {
    project: Option<String>,
    workspace: Option<String>,
    task: Option<String>,
}

fn publish_changes(state: &AppState, changes: &Changes) {
    let items = [
        (TOPIC_PROJECT_ADDED, &changes.project),
        (TOPIC_WORKSPACE_CREATED, &changes.workspace),
        (TOPIC_TASK_CHANGED, &changes.task),
    ];
    for (topic, id) in items {
        if let Some(id) = id {
            state.events.publish(ChangeEvent {
                topic: topic.to_owned(),
                id: id.clone(),
            });
        }
    }
}

async fn dispatch(
    ctx: RequestCtx,
    params: TaskDispatchParams,
) -> Result<TaskDispatchResult, ErrorBody> {
    let workspaces = for_mutation(&ctx).await?;
    let grant = secret_grant(&ctx);
    let principal = ctx.principal.clone();
    let terminals = ctx.state.terminals.clone();
    let (changes, result) = blocking(&ctx, move |store, agents| {
        let mut changes = Changes::default();
        let result = dispatch_checked(
            store,
            agents,
            &terminals,
            &workspaces,
            &principal,
            params,
            grant,
            &mut changes,
        );
        Ok((changes, result))
    })
    .await?;
    publish_changes(&ctx.state, &changes);
    result
}

#[allow(clippy::too_many_arguments)]
fn dispatch_checked(
    store: &Store,
    agents: &Agents,
    terminals: &ServerTerminals,
    workspaces: &Workspaces,
    principal: &Principal,
    params: TaskDispatchParams,
    grant: SecretGrant,
    changes: &mut Changes,
) -> Result<TaskDispatchResult, ErrorBody> {
    let params = validate_params(params)?;
    let _gate = start_gate();
    let row = get_task(store, &params.task)?;
    require_task_place_in_scope(store, principal, tasks::DISPATCH, &row)?;

    if row.outcome.is_some() {
        return Err(ErrorBody::new(
            codes::TASK_STARTED,
            format!(
                "task {} was already finished; reopen it to dispatch it again",
                row.id
            ),
        ));
    }
    if store.task_start_failures(&row.id).map_err(store_error)? >= CIRCUIT_BREAK_FAILURES {
        return Err(ErrorBody::new(
            codes::TASK_CIRCUIT_BROKEN,
            row.error.clone().unwrap_or_else(|| {
                format!("Circuit broken: task {} failed to start too often", row.id)
            }),
        ));
    }

    if params.terminal.is_some() || params.session.is_some() {
        dispatch_existing(
            store, agents, terminals, workspaces, principal, &row, &params, changes,
        )
    } else {
        dispatch_spawned(
            store, agents, workspaces, principal, &row, &params, grant, changes,
        )
    }
}

fn validate_params(mut params: TaskDispatchParams) -> Result<TaskDispatchParams, ErrorBody> {
    params.task = non_blank(&params.task, "the task id")?;
    params.terminal = optional_text(params.terminal);
    params.session = optional_text(params.session);
    params.kind = optional_text(params.kind);
    params.model = optional_text(params.model);
    params.effort = optional_text(params.effort);
    params.permission_mode = optional_text(params.permission_mode);
    params.preamble = optional_text(params.preamble);
    if let Some(req) = params.request_id.take() {
        let trimmed = non_blank(&req, "request_id")?;
        if trimmed.starts_with(TASK_START_REQUEST_PREFIX)
            || trimmed.starts_with(TASK_WORKTREE_REQUEST_PREFIX)
        {
            return Err(ErrorBody::new(
                codes::WORKSPACE_REQUEST_ID_RESERVED,
                format!("request_id {trimmed:?} uses a reserved task prefix"),
            ));
        }
        params.request_id = Some(trimmed);
    }
    if params.terminal.is_some() && params.session.is_some() {
        return Err(invalid("cannot specify both terminal and session"));
    }
    if (params.terminal.is_some() || params.session.is_some())
        && (params.kind.is_some()
            || params.model.is_some()
            || params.effort.is_some()
            || params.permission_mode.is_some())
    {
        return Err(invalid(
            "kind, model, effort, and permission_mode apply only when spawning a new supervised terminal",
        ));
    }
    if let Some(preamble) = &params.preamble {
        core_launch::check_prompt(preamble)
            .map_err(|error| ErrorBody::from(massorca_core_agents::AgentError::from(error)))?;
    }
    Ok(params)
}

#[allow(clippy::too_many_arguments)]
fn dispatch_existing(
    store: &Store,
    agents: &Agents,
    terminals: &ServerTerminals,
    workspaces: &Workspaces,
    principal: &Principal,
    row: &TaskRow,
    params: &TaskDispatchParams,
    changes: &mut Changes,
) -> Result<TaskDispatchResult, ErrorBody> {
    let target_key = format!(
        "existing:{}:{}",
        params.terminal.as_deref().unwrap_or(""),
        params.session.as_deref().unwrap_or("")
    );
    if !params.dry_run
        && let Some(req_id) = params.request_id.as_deref()
        && let Some(cached) = replay_cached(store, agents, &row.id, &target_key, req_id)?
    {
        return Ok(cached);
    }

    let session = match resolve_existing_session(agents, terminals, params) {
        Ok(session) => session,
        Err(error) => {
            if params.dry_run || row.session_id.is_some() {
                return Err(error);
            }
            return Err(record_failure(store, row, error, changes)?);
        }
    };

    if session.holds_secrets {
        if principal.run().is_some() {
            return Err(ErrorBody::new(
                codes::PERMISSION_DENIED,
                format!(
                    "agent run cannot dispatch to supervised terminal {} because it holds vault secrets",
                    session.id
                ),
            ));
        }
        authorize(principal, Permission::HostAdmin)?;
    }
    if principal.run().is_some() {
        let project = workspaces
            .show_workspace(&session.workspace_id)
            .ok()
            .map(|ws| ws.project_id);
        require_run_scope(
            principal,
            tasks::DISPATCH,
            Some(&session.workspace_id),
            project.as_deref(),
        )?;
    }

    let is_redispatch = match row.session_id.as_deref() {
        Some(linked) if linked == session.id => true,
        Some(linked) => {
            return Err(ErrorBody::new(
                codes::TASK_STARTED,
                format!(
                    "task {} is already linked to session {linked}; reopen it before dispatching elsewhere",
                    row.id
                ),
            ));
        }
        None => {
            if let Some(other) = store
                .find_task_by_session(&session.id)
                .map_err(store_error)?
                && other.id != row.id
            {
                return Err(ErrorBody::new(
                    codes::AGENT_BUSY,
                    format!(
                        "session {} is already assigned to task {}",
                        session.id, other.id
                    ),
                ));
            }
            false
        }
    };

    let team = get_team(store, &row.team_id)?;
    let bot = match row.bot_id.as_deref() {
        Some(bot_id) => Some(get_bot(store, &team, bot_id)?),
        None => None,
    };
    let project = match row.project_id.as_deref() {
        Some(id) => store.get_team_project(id).map_err(store_error)?,
        None => None,
    };
    let workspace = workspaces.show_workspace(&session.workspace_id).ok();
    let branch = workspace.as_ref().and_then(|ws| ws.branch.as_deref());
    let prompt_text = render_existing_prompt(
        &team,
        bot.as_ref(),
        row,
        project.as_ref(),
        &session,
        params.preamble.as_deref(),
        is_redispatch,
    );
    core_launch::check_prompt(&prompt_text)
        .map_err(|error| ErrorBody::from(massorca_core_agents::AgentError::from(error)))?;

    let mut warnings = Vec::new();
    if let Some(project_ref) = &project
        && let Some(source) = &project_ref.source_project_id
        && workspace
            .as_ref()
            .is_some_and(|ws| ws.project_id != *source)
    {
        warnings.push(format!(
            "supervised session {} runs in workspace {} outside linked project {}",
            session.id, session.workspace_id, source
        ));
    }

    if params.dry_run {
        let shown = load_session(agents, row)?;
        return Ok(TaskDispatchResult {
            task: view_of(row, &shown),
            target: DispatchTargetKind::ExistingTerminal,
            terminal_id: session.terminal_id.clone(),
            session_id: Some(session.id.clone()),
            workspace_id: Some(session.workspace_id.clone()),
            prompt: prompt_text,
            dry_run: true,
            replayed: false,
            warnings,
        });
    }

    if let Err(error) = agents
        .system_prompt(&session.id, &prompt_text, params.force)
        .map_err(ErrorBody::from)
    {
        if is_redispatch {
            return Err(error);
        }
        return Err(record_failure(store, row, error, changes)?);
    }

    store
        .set_task_place(&row.id, &session.workspace_id, branch, now_ms())
        .map_err(store_error)?;
    if !is_redispatch
        && !store
            .link_task_session(&row.id, &session.id, now_ms())
            .map_err(store_error)?
    {
        return Err(ErrorBody::new(
            codes::TASK_STARTED,
            format!("task {} was started or finished concurrently", row.id),
        ));
    }
    changes.task = Some(row.id.clone());

    let current = get_task(store, &row.id)?;
    let shown = load_session(agents, &current)?;
    let result = TaskDispatchResult {
        task: view_of(&current, &shown),
        target: DispatchTargetKind::ExistingTerminal,
        terminal_id: session.terminal_id,
        session_id: Some(session.id),
        workspace_id: Some(session.workspace_id),
        prompt: prompt_text,
        dry_run: false,
        replayed: false,
        warnings,
    };
    if let Some(req_id) = params.request_id.as_deref() {
        remember_dispatch(&row.id, &target_key, req_id, &result);
    }
    Ok(result)
}

#[allow(clippy::too_many_arguments)]
fn dispatch_spawned(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    principal: &Principal,
    row: &TaskRow,
    params: &TaskDispatchParams,
    grant: SecretGrant,
    changes: &mut Changes,
) -> Result<TaskDispatchResult, ErrorBody> {
    let target_key = format!(
        "spawn:{}:{}:{}:{}",
        params.kind.as_deref().unwrap_or(""),
        params.model.as_deref().unwrap_or(""),
        params.effort.as_deref().unwrap_or(""),
        params.permission_mode.as_deref().unwrap_or("")
    );
    if !params.dry_run
        && let Some(req_id) = params.request_id.as_deref()
    {
        if let Some(cached) = replay_cached(store, agents, &row.id, &target_key, req_id)? {
            return Ok(cached);
        }
        let spawn_req = spawn_request_id(&row.id, req_id);
        if let Some(existing) = store
            .find_agent_session_by_request_id(&spawn_req)
            .map_err(store_error)?
        {
            let _ = store.link_task_session(&row.id, &existing.id, now_ms());
            let current = get_task(store, &row.id)?;
            let shown = load_session(agents, &current)?;
            return Ok(TaskDispatchResult {
                task: view_of(&current, &shown),
                target: DispatchTargetKind::SpawnedTerminal,
                terminal_id: existing.terminal_id,
                session_id: Some(existing.id),
                workspace_id: Some(existing.workspace_id),
                prompt: String::new(),
                dry_run: false,
                replayed: true,
                warnings: Vec::new(),
            });
        }
    }

    if row.session_id.is_some() {
        return Err(ErrorBody::new(
            codes::TASK_STARTED,
            format!(
                "task {} was already started; reopen it to dispatch it again",
                row.id
            ),
        ));
    }

    let team = get_team(store, &row.team_id)?;
    let bot = match row.bot_id.as_deref() {
        Some(bot_id) => Some(get_bot(store, &team, bot_id)?),
        None => None,
    };
    let kind = match (&params.kind, &bot) {
        (Some(kind), _) => kind.clone(),
        (None, Some(bot)) => bot.kind.clone(),
        (None, None) => {
            return Err(ErrorBody::new(
                codes::TASK_NO_BOT,
                format!(
                    "task {} has no bot; assign one or pass --agent before dispatching",
                    row.id
                ),
            ));
        }
    };

    if let Some(requested_mode) = params.permission_mode.as_deref() {
        agents
            .refuse_requested_bypass(&kind, Some(requested_mode))
            .map_err(ErrorBody::from)?;
    }

    let (model, effort) = resolve_options(agents, &kind, bot.as_ref(), params);
    let permission_mode = resolve_permission_mode(agents, principal, &team, &kind, params);
    let project = match row.project_id.as_deref() {
        Some(id) => store.get_team_project(id).map_err(store_error)?,
        None => None,
    };

    if params.dry_run {
        let preview_prompt = render_spawn_prompt(
            &team,
            bot.as_ref(),
            row,
            project.as_ref(),
            None,
            params.preamble.as_deref(),
        );
        core_launch::check_prompt(&preview_prompt)
            .map_err(|error| ErrorBody::from(massorca_core_agents::AgentError::from(error)))?;
        let existing_workspace = store.team_workspace(&team.id).map_err(store_error)?;
        return Ok(TaskDispatchResult {
            task: view_of(row, &Session::Unstarted),
            target: DispatchTargetKind::SpawnedTerminal,
            terminal_id: None,
            session_id: None,
            workspace_id: existing_workspace,
            prompt: preview_prompt,
            dry_run: true,
            replayed: false,
            warnings: Vec::new(),
        });
    }

    let attempt = store
        .begin_task_start_attempt(&row.id, &new_id())
        .map_err(store_error)?
        .ok_or_else(removed)?;
    let place = match prepare(store, workspaces, &team, row, &attempt, changes) {
        Ok(place) => place,
        Err(error) => {
            store
                .end_task_start_attempt(&row.id, &attempt)
                .map_err(store_error)?;
            return Err(record_failure(store, row, error, changes)?);
        }
    };
    store
        .set_task_place(
            &row.id,
            &place.workspace.id,
            place.branch().map(String::as_str),
            now_ms(),
        )
        .map_err(store_error)?;
    changes.task = Some(row.id.clone());

    let prompt_text = render_spawn_prompt(
        &team,
        bot.as_ref(),
        row,
        project.as_ref(),
        place.branch().map(String::as_str),
        params.preamble.as_deref(),
    );
    if let Err(error) = core_launch::check_prompt(&prompt_text)
        .map_err(|error| ErrorBody::from(massorca_core_agents::AgentError::from(error)))
    {
        store
            .end_task_start_attempt(&row.id, &attempt)
            .map_err(store_error)?;
        return Err(record_failure(store, row, error, changes)?);
    }

    let request = match params.request_id.as_deref() {
        Some(req_id) => spawn_request_id(&row.id, req_id),
        None => format!("{DISPATCH_REQUEST_PREFIX}{}:{attempt}", row.id),
    };
    let start_params = AgentStartParams {
        account: None,
        workspace: Some(place.workspace.id.clone()),
        kind,
        prompt: Some(prompt_text.clone()),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        read_only: false,
        title: Some(row.title.clone()),
        cols: None,
        rows: None,
        request_id: Some(request.clone()),
        permission_mode,
        model,
        fast: None,
        effort,
        trust_vendor_home: None,
    };

    let session = match agents.start(start_params, grant) {
        Ok(session) => session,
        Err(error) => {
            return Err(after_failed_spawn(
                store,
                agents,
                row,
                &attempt,
                &request,
                ErrorBody::from(error),
                changes,
            )?);
        }
    };

    if !store
        .link_task_session(&row.id, &session.id, now_ms())
        .map_err(store_error)?
    {
        let _ = agents.stop(&session.id, true);
        let _ = store.end_task_start_attempt(&row.id, &attempt);
        let conflict = ErrorBody::new(
            codes::TASK_STARTED,
            format!("task {} was started or finished concurrently", row.id),
        );
        return Err(record_failure(store, row, conflict, changes)?);
    }
    changes.task = Some(row.id.clone());

    let mut current = get_task(store, &row.id)?;
    let mut shown = load_session(agents, &current)?;
    if let Session::Known(known) = &shown
        && let Some(outcome) = observed_outcome(known)
        && store
            .latch_task_outcome(&current.id, &known.id, outcome, now_ms())
            .map_err(store_error)?
    {
        current = get_task(store, &current.id)?;
        shown = load_session(agents, &current)?;
    }

    let result = TaskDispatchResult {
        task: view_of(&current, &shown),
        target: DispatchTargetKind::SpawnedTerminal,
        terminal_id: session.terminal_id,
        session_id: Some(session.id),
        workspace_id: Some(place.workspace.id),
        prompt: prompt_text,
        dry_run: false,
        replayed: false,
        warnings: Vec::new(),
    };
    if let Some(req_id) = params.request_id.as_deref() {
        remember_dispatch(&row.id, &target_key, req_id, &result);
    }
    Ok(result)
}

fn resolve_existing_session(
    agents: &Agents,
    terminals: &ServerTerminals,
    params: &TaskDispatchParams,
) -> Result<AgentSession, ErrorBody> {
    if let Some(session_id) = params.session.as_deref() {
        let session = agents.show(session_id).map_err(ErrorBody::from)?;
        if session.execution.state == TerminalState::Exited {
            return Err(ErrorBody::new(
                codes::AGENT_NOT_LIVE,
                format!("supervised session {} has exited", session.id),
            ));
        }
        return Ok(session);
    }

    let terminal_id = params
        .terminal
        .as_deref()
        .ok_or_else(|| invalid("missing terminal or session selector"))?;
    let sessions = agents.list(None).map_err(ErrorBody::from)?;
    let mut exited_match = None;
    for session in sessions {
        if session.terminal_id.as_deref() == Some(terminal_id) {
            if session.execution.state != TerminalState::Exited {
                return Ok(session);
            }
            exited_match = Some(session);
        }
    }
    if let Some(exited) = exited_match {
        return Err(ErrorBody::new(
            codes::AGENT_NOT_LIVE,
            format!(
                "supervised terminal {terminal_id} (session {}) has exited",
                exited.id
            ),
        ));
    }
    if terminals.get(terminal_id).is_ok() {
        return Err(ErrorBody::new(
            codes::AGENT_NOT_LIVE,
            format!(
                "terminal {terminal_id} is not a supervised agent terminal; start an agent with `massorca agent start` or omit --terminal"
            ),
        ));
    }
    Err(ErrorBody::new(
        codes::TERMINAL_NOT_FOUND,
        format!("no terminal {terminal_id:?}"),
    ))
}

fn spawn_request_id(task_id: &str, request_id: &str) -> String {
    format!("{DISPATCH_REQUEST_PREFIX}{task_id}:{request_id}")
}

fn replay_cached(
    store: &Store,
    agents: &Agents,
    task_id: &str,
    target_key: &str,
    request_id: &str,
) -> Result<Option<TaskDispatchResult>, ErrorBody> {
    let cached = {
        let guard = dispatch_cache()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        guard.entries.get(request_id).cloned()
    };
    let Some(cached) = cached else {
        return Ok(None);
    };
    if cached.task_id != task_id || cached.target_key != target_key {
        return Err(invalid(format!(
            "request_id {request_id:?} was already used for another dispatch"
        )));
    }
    let current = get_task(store, task_id)?;
    let shown = load_session(agents, &current)?;
    let mut result = cached.result;
    result.task = view_of(&current, &shown);
    result.replayed = true;
    Ok(Some(result))
}

fn remember_dispatch(
    task_id: &str,
    target_key: &str,
    request_id: &str,
    result: &TaskDispatchResult,
) {
    let mut guard = dispatch_cache()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if !guard.entries.contains_key(request_id) {
        if guard.order.len() >= MAX_CACHED_DISPATCHES
            && let Some(oldest) = guard.order.pop_front()
        {
            guard.entries.remove(&oldest);
        }
        guard.order.push_back(request_id.to_owned());
    }
    guard.entries.insert(
        request_id.to_owned(),
        CachedDispatch {
            task_id: task_id.to_owned(),
            target_key: target_key.to_owned(),
            result: result.clone(),
        },
    );
}

fn resolve_options(
    agents: &Agents,
    kind: &str,
    bot: Option<&BotRow>,
    params: &TaskDispatchParams,
) -> (Option<String>, Option<String>) {
    if params.model.is_some() || params.effort.is_some() {
        return (
            params
                .model
                .clone()
                .or_else(|| bot.and_then(|bot| bot.model.clone())),
            params
                .effort
                .clone()
                .or_else(|| bot.and_then(|bot| bot.effort.clone())),
        );
    }
    let Some(bot) = bot else {
        return (None, None);
    };
    let declared = agents
        .kinds()
        .kinds
        .into_iter()
        .find(|candidate| candidate.id == kind);
    let Some(declared) = declared else {
        return (None, None);
    };
    let model = bot.model.as_deref().and_then(|id| {
        declared
            .model
            .as_ref()?
            .choices
            .iter()
            .find(|choice| choice.id == id)
            .map(|choice| (choice.id.clone(), choice.efforts.clone()))
    });
    let effort = bot.effort.as_deref().and_then(|level| {
        if bot.model.is_some() && model.is_none() {
            return None;
        }
        let offered = declared
            .effort
            .as_ref()?
            .levels
            .iter()
            .any(|candidate| candidate.id == level);
        if !offered {
            return None;
        }
        if let Some((_, Some(accepted))) = &model
            && !accepted.iter().any(|candidate| candidate == level)
        {
            return None;
        }
        Some(level.to_owned())
    });
    (model.map(|(id, _)| id), effort)
}

fn resolve_permission_mode(
    agents: &Agents,
    principal: &Principal,
    team: &TeamRow,
    kind: &str,
    params: &TaskDispatchParams,
) -> Option<String> {
    if let Some(mode) = params.permission_mode.as_ref() {
        return Some(mode.clone());
    }
    if principal.run().is_some() || team.access != ACCESS_FULL {
        return None;
    }
    agents.startable_bypass_mode(kind)
}

/// Single-line dispatch instructions for existing supervised terminals so both plain-paste and
/// bracketed-paste terminal kinds receive the entire dispatch in one prompt submission.
fn render_existing_prompt(
    team: &TeamRow,
    bot: Option<&BotRow>,
    task: &TaskRow,
    project: Option<&TeamProjectRow>,
    session: &AgentSession,
    preamble: Option<&str>,
    is_redispatch: bool,
) -> String {
    let worker = bot.map_or_else(
        || format!("supervised worker {}", session.id),
        |bot| format!("bot {} ({})", bot.name, bot.job),
    );
    let mut parts = vec![format!(
        "[task.dispatch task={} team={} session={}] You are {} in team {}.",
        task.id,
        collapse_ws(&team.name),
        session.id,
        collapse_ws(&worker),
        collapse_ws(&team.name)
    )];
    if let Some(preamble) = preamble {
        parts.push(format!("Preamble: {}", collapse_ws(preamble)));
    }
    parts.push(format!("Task: {}", collapse_ws(&task.title)));
    if !task.body.trim().is_empty() {
        parts.push(format!("Details: {}", collapse_ws(&task.body)));
    }
    if let Some(project) = project {
        let mut proj = format!("Project: {}", collapse_ws(&project.name));
        if !project.goal.trim().is_empty() {
            proj.push_str(&format!(" (Goal: {})", collapse_ws(&project.goal)));
        }
        parts.push(proj);
    }
    parts.push(format!(
        "Return: report completion via hooks or `massorca task show {}`.",
        task.id
    ));
    if is_redispatch {
        parts.push(
            "Redispatch: keep this supervised terminal open and wait for the next message."
                .to_owned(),
        );
    } else {
        parts.push(
            "Keep this supervised terminal open when done so follow-up tasks can be dispatched."
                .to_owned(),
        );
    }
    parts.join(" | ")
}

fn render_spawn_prompt(
    team: &TeamRow,
    bot: Option<&BotRow>,
    task: &TaskRow,
    project: Option<&TeamProjectRow>,
    branch: Option<&str>,
    preamble: Option<&str>,
) -> String {
    let mut text = String::new();
    if let Some(preamble) = preamble {
        text.push_str(preamble.trim());
        text.push_str("\n\n");
    }
    match bot {
        Some(bot) => text.push_str(&format!(
            "You are {}, a bot in the team {}.\nYour job: {}\n",
            bot.name, team.name, bot.job
        )),
        None => text.push_str(&format!(
            "You are a supervised worker in the team {}.\n",
            team.name
        )),
    }
    if !team.purpose.is_empty() {
        text.push_str(&format!("The team's purpose: {}\n", team.purpose));
    }
    text.push_str(&format!("\nTask ID: {}\nTask: {}\n", task.id, task.title));
    if !task.body.is_empty() {
        text.push_str(&format!("\n{}\n", task.body));
    }
    if let Some(project) = project {
        let brief = project.brief.trim();
        let read = if brief.is_empty() {
            ""
        } else {
            " Read its brief before you start."
        };
        text.push_str(&format!(
            "\nThis task is part of the project \"{}\".{read}\n",
            project.name
        ));
        if !project.goal.trim().is_empty() {
            text.push_str(&format!("Goal: {}\n", project.goal.trim()));
        }
        if !brief.is_empty() {
            text.push_str(&format!("\nBrief:\n{brief}\n"));
        }
    }
    if let Some(branch) = branch {
        text.push_str(&format!(
            "\nYou work in your own git worktree on the branch {branch}. Commit your work on this branch; the owner merges it.\n"
        ));
    }
    text.push_str(&format!(
        "\nReturn path: report completion or failure with your stop hook; inspect state with `massorca task show {}`.\n",
        task.id
    ));
    text
}

fn collapse_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

struct Place {
    workspace: Workspace,
    own_worktree: bool,
}

impl Place {
    fn branch(&self) -> Option<&String> {
        self.workspace.branch.as_ref().filter(|_| self.own_worktree)
    }
}

fn prepare(
    store: &Store,
    workspaces: &Workspaces,
    team: &TeamRow,
    task: &TaskRow,
    attempt: &str,
    changes: &mut Changes,
) -> Result<Place, ErrorBody> {
    if let Some((parent_id, true)) = store
        .task_delegation_parent(&task.id)
        .map_err(store_error)?
        && let Ok(parent) = get_task(store, &parent_id)
        && let Some(ws_id) = parent.workspace_id
        && let Ok(workspace) = workspaces.show_workspace(&ws_id)
    {
        return Ok(Place {
            workspace,
            own_worktree: false,
        });
    }
    if let Some(place) = linked_place(store, workspaces, task, attempt, changes)? {
        return Ok(place);
    }
    Ok(Place {
        workspace: team_folder(store, workspaces, team, changes)?,
        own_worktree: false,
    })
}

fn linked_place(
    store: &Store,
    workspaces: &Workspaces,
    task: &TaskRow,
    attempt: &str,
    changes: &mut Changes,
) -> Result<Option<Place>, ErrorBody> {
    let Some(project_id) = task.project_id.as_deref() else {
        return Ok(None);
    };
    let Some(source) = store
        .get_team_project(project_id)
        .map_err(store_error)?
        .and_then(|project| project.source_project_id)
    else {
        return Ok(None);
    };
    let Some(project) = unless_missing(workspaces.show_project(&source), codes::PROJECT_NOT_FOUND)?
    else {
        return Ok(None);
    };
    let place = match project.kind {
        ProjectKind::Git => {
            let workspace = workspaces.create_workspace(WorkspaceCreateParams {
                startup_agent: None,
                in_place: false,
                project: project.id,
                name: worktree_name(&task.title, attempt),
                branch: None,
                base: None,
                existing_branch: false,
                refresh_base: false,
                path: None,
                request_id: Some(format!(
                    "{TASK_WORKTREE_REQUEST_PREFIX}{}:{attempt}",
                    task.id
                )),
                no_setup: false,
                unique_name: false,
                name_generated: false,
            })?;
            changes.workspace = Some(workspace.id.clone());
            Place {
                workspace,
                own_worktree: true,
            }
        }
        ProjectKind::Folder => Place {
            workspace: linked_folder(workspaces, &project.id, &project.path, changes)?,
            own_worktree: false,
        },
        ProjectKind::Unknown => return Ok(None),
    };
    Ok(Some(place))
}

fn linked_folder(
    workspaces: &Workspaces,
    project: &str,
    path: &str,
    changes: &mut Changes,
) -> Result<Workspace, ErrorBody> {
    let found = workspaces
        .list_workspaces(Some(project))?
        .into_iter()
        .find(|workspace| workspace.path == path);
    let workspace = match found {
        Some(workspace) => workspace,
        None => {
            let workspace = workspaces.create_workspace(WorkspaceCreateParams {
                startup_agent: None,
                in_place: false,
                project: project.to_owned(),
                name: TEAMS_FOLDER.to_owned(),
                branch: None,
                base: None,
                existing_branch: false,
                refresh_base: false,
                path: None,
                request_id: Some(format!("team.linked_folder:{project}")),
                no_setup: false,
                unique_name: false,
                name_generated: false,
            })?;
            changes.workspace = Some(workspace.id.clone());
            workspace
        }
    };
    workspaces.share_writers(&workspace.id)?;
    Ok(workspace)
}

fn team_folder(
    store: &Store,
    workspaces: &Workspaces,
    team: &TeamRow,
    changes: &mut Changes,
) -> Result<Workspace, ErrorBody> {
    if let Some(id) = store.team_workspace(&team.id).map_err(store_error)?
        && let Some(workspace) =
            unless_missing(workspaces.show_workspace(&id), codes::WORKSPACE_NOT_FOUND)?
    {
        workspaces.share_writers(&workspace.id)?;
        return Ok(workspace);
    }
    let root = workspaces.default_root().join(TEAMS_FOLDER);
    let folder = root.join(&team.id);
    let found = unless_missing(
        workspaces.show_project(&path_text(&root)?),
        codes::PROJECT_NOT_FOUND,
    )?;
    if let Some(project) = found
        .as_ref()
        .filter(|project| project.kind != ProjectKind::Folder)
    {
        return Err(ErrorBody::new(
            codes::TEAM_FOLDER_TAKEN,
            format!(
                "{} is already added as project {}, which is not a folder project; remove that project to run team tasks",
                root.display(),
                project.name
            ),
        ));
    }
    std::fs::create_dir_all(&folder).map_err(|error| {
        ErrorBody::new(
            codes::INTERNAL,
            format!(
                "cannot create the team folder {}: {error}",
                folder.display()
            ),
        )
    })?;
    let project = match found {
        Some(project) => project,
        None => {
            let project = workspaces.add_project(ProjectAddParams {
                icon: None,
                path: path_text(&root)?,
                name: Some(TEAMS_PROJECT_NAME.to_owned()),
                kind: Some(ProjectKind::Folder),
                workspaces_root: None,
            })?;
            changes.project = Some(project.id.clone());
            project
        }
    };
    let workspace = workspaces.create_workspace(WorkspaceCreateParams {
        startup_agent: None,
        in_place: false,
        project: project.id,
        name: team.id.clone(),
        branch: None,
        base: None,
        existing_branch: false,
        refresh_base: false,
        path: Some(path_text(&folder)?),
        request_id: Some(format!("team.folder:{}", team.id)),
        no_setup: false,
        unique_name: false,
        name_generated: false,
    })?;
    workspaces.share_writers(&workspace.id)?;
    store
        .set_team_workspace(&team.id, &workspace.id)
        .map_err(store_error)?;
    changes.workspace = Some(workspace.id.clone());
    Ok(workspace)
}

fn after_failed_spawn(
    store: &Store,
    agents: &Agents,
    row: &TaskRow,
    attempt: &str,
    request: &str,
    error: ErrorBody,
    changes: &mut Changes,
) -> Result<ErrorBody, ErrorBody> {
    match store.find_agent_session_by_request_id(request) {
        Ok(Some(spawned)) => match agents.stop(&spawned.id, true) {
            Ok(_) => {
                store
                    .end_task_start_attempt(&row.id, attempt)
                    .map_err(store_error)?;
                record_failure(store, row, error, changes)
            }
            Err(stop_error) => {
                let combined = ErrorBody::new(
                    &error.code,
                    format!(
                        "{}; its agent session {} could not be stopped: {}",
                        error.message, spawned.id, stop_error.message
                    ),
                );
                record_failure(store, row, combined, changes)
            }
        },
        Ok(None) => {
            store
                .end_task_start_attempt(&row.id, attempt)
                .map_err(store_error)?;
            record_failure(store, row, error, changes)
        }
        Err(_) => record_failure(store, row, error, changes),
    }
}

fn record_failure(
    store: &Store,
    row: &TaskRow,
    error: ErrorBody,
    changes: &mut Changes,
) -> Result<ErrorBody, ErrorBody> {
    let failures = store.task_start_failures(&row.id).map_err(store_error)?;
    let error = if failures + 1 >= CIRCUIT_BREAK_FAILURES {
        ErrorBody::new(
            codes::TASK_CIRCUIT_BROKEN,
            format!("Circuit broken: {}", error.message),
        )
    } else {
        error
    };
    if store
        .set_task_start_error(&row.id, &error.code, &error.message, now_ms())
        .map_err(store_error)?
    {
        changes.task = Some(row.id.clone());
    }
    Ok(error)
}

fn unless_missing<T>(found: Result<T, DomainError>, missing: &str) -> Result<Option<T>, ErrorBody> {
    match found {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.code() == missing => Ok(None),
        Err(error) => Err(ErrorBody::from(error)),
    }
}

fn path_text(path: &Path) -> Result<String, ErrorBody> {
    path.to_str().map(str::to_owned).ok_or_else(|| {
        ErrorBody::new(
            codes::INTERNAL,
            format!(
                "the team folder path is not valid Unicode: {}",
                path.display()
            ),
        )
    })
}

fn get_task(store: &Store, selector: &str) -> Result<TaskRow, ErrorBody> {
    store
        .get_task(selector)
        .map_err(store_error)?
        .ok_or_else(|| ErrorBody::new(codes::TASK_NOT_FOUND, format!("no task {selector:?}")))
}

fn get_team(store: &Store, selector: &str) -> Result<TeamRow, ErrorBody> {
    if let Some(row) = store.get_team(selector).map_err(store_error)? {
        return Ok(row);
    }
    store
        .find_team_by_name(selector)
        .map_err(store_error)?
        .ok_or_else(|| ErrorBody::new(codes::TEAM_NOT_FOUND, format!("no team named {selector:?}")))
}

fn get_bot(store: &Store, team: &TeamRow, selector: &str) -> Result<BotRow, ErrorBody> {
    if let Some(row) = store.get_bot(selector).map_err(store_error)?
        && row.team_id == team.id
    {
        return Ok(row);
    }
    store
        .find_bot_by_name(&team.id, selector)
        .map_err(store_error)?
        .ok_or_else(|| {
            ErrorBody::new(
                codes::BOT_NOT_FOUND,
                format!("team {} has no bot {selector:?}", team.name),
            )
        })
}

fn removed() -> ErrorBody {
    ErrorBody::new(
        codes::TASK_NOT_FOUND,
        "the task was removed by another call",
    )
}

enum Session {
    Unstarted,
    Forgotten,
    Known(Box<AgentSession>),
}

fn load_session(agents: &Agents, task: &TaskRow) -> Result<Session, ErrorBody> {
    let Some(session_id) = task.session_id.as_deref() else {
        return Ok(Session::Unstarted);
    };
    match agents.show(session_id) {
        Ok(session) => Ok(Session::Known(Box::new(session))),
        Err(error) if error.code == codes::AGENT_NOT_FOUND => Ok(Session::Forgotten),
        Err(error) => Err(ErrorBody::from(error)),
    }
}

fn view_of(row: &TaskRow, session: &Session) -> Task {
    let (column, state, last_known) = standing(row, session);
    Task {
        id: row.id.clone(),
        team_id: row.team_id.clone(),
        project_id: row.project_id.clone(),
        bot_id: row.bot_id.clone(),
        title: row.title.clone(),
        body: row.body.clone(),
        origin: match row.origin {
            StoredOrigin::Room => TaskOrigin::Room,
            StoredOrigin::Cli => TaskOrigin::Cli,
        },
        session_id: row.session_id.clone(),
        outcome: row.outcome.map(outcome_of),
        error: row.error.clone(),
        error_code: row.error_code.clone(),
        workspace_id: row.workspace_id.clone(),
        branch: row.branch.clone(),
        column,
        state,
        last_known,
        created_at_ms: row.created_at,
        updated_at_ms: row.updated_at,
    }
}

fn standing(row: &TaskRow, session: &Session) -> (Column, CardState, bool) {
    if let Some(outcome) = row.outcome {
        return of_outcome(outcome_of(outcome));
    }
    match session {
        Session::Unstarted => (Column::Open, CardState::NotStarted, false),
        Session::Forgotten => (Column::Waiting, CardState::Stopped, false),
        Session::Known(session) => {
            if let Some(activity) = &session.activity
                && activity.state == ActivityState::Done
            {
                return of_outcome(activity.outcome.unwrap_or(Outcome::Unknown));
            }
            if session.execution.state == TerminalState::Exited {
                return (Column::Waiting, CardState::Stopped, false);
            }
            let last_known = session.execution.state == TerminalState::Unverifiable;
            let (state, column) = match session.activity.as_ref().map(|activity| activity.state) {
                None | Some(ActivityState::Working) => (CardState::Working, Column::Running),
                Some(ActivityState::Waiting | ActivityState::Idle) => {
                    (CardState::Waiting, Column::Waiting)
                }
                Some(ActivityState::Done | ActivityState::Unknown) => {
                    (CardState::Unknown, Column::Running)
                }
            };
            (column, state, last_known)
        }
    }
}

fn of_outcome(outcome: Outcome) -> (Column, CardState, bool) {
    match outcome {
        Outcome::Success => (Column::Done, CardState::Done, false),
        Outcome::Failure => (Column::Waiting, CardState::Stuck, false),
        Outcome::Cancelled | Outcome::Interrupted => (Column::Waiting, CardState::Stopped, false),
        Outcome::Unknown => (Column::Running, CardState::Unknown, false),
    }
}

fn outcome_of(outcome: TaskOutcome) -> Outcome {
    match outcome {
        TaskOutcome::Success => Outcome::Success,
        TaskOutcome::Failure => Outcome::Failure,
        TaskOutcome::Cancelled => Outcome::Cancelled,
        TaskOutcome::Interrupted => Outcome::Interrupted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_terminal_prompt_is_single_line_and_includes_redispatch_guidance() {
        let team = TeamRow {
            id: "t1".to_owned(),
            name: "alpha".to_owned(),
            purpose: String::new(),
            character: "triangle".to_owned(),
            access: "full".to_owned(),
            workspaces: false,
            created_at: 1,
        };
        let bot = BotRow {
            id: "b1".to_owned(),
            team_id: "t1".to_owned(),
            name: "mara".to_owned(),
            job: "writes\nparsers".to_owned(),
            kind: "fake".to_owned(),
            model: None,
            effort: None,
            lead: false,
            created_at: 1,
        };
        let task = TaskRow {
            id: "task-1".to_owned(),
            team_id: "t1".to_owned(),
            project_id: None,
            bot_id: Some("b1".to_owned()),
            title: "Parse\nheaders".to_owned(),
            body: "line 1\nline 2".to_owned(),
            origin: StoredOrigin::Cli,
            session_id: None,
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            created_at: 1,
            updated_at: 1,
        };
        let session = AgentSession {
            id: "sess-1".to_owned(),
            kind: "fake".to_owned(),
            workspace_id: "ws-1".to_owned(),
            created_at_ms: 1,
            execution: massorca_protocol::methods::agents::Execution {
                state: TerminalState::Live,
                exit: None,
            },
            ..Default::default()
        };

        let first = render_existing_prompt(
            &team,
            Some(&bot),
            &task,
            None,
            &session,
            Some("keep tests\ngreen"),
            false,
        );
        assert!(!first.contains('\n') && !first.contains('\r'), "{first}");
        assert!(first.contains("task=task-1"), "{first}");
        assert!(first.contains("Preamble: keep tests green"), "{first}");
        assert!(first.contains("massorca task show task-1"), "{first}");
        assert!(
            first.contains("Keep this supervised terminal open"),
            "{first}"
        );

        let redispatch =
            render_existing_prompt(&team, Some(&bot), &task, None, &session, None, true);
        assert!(!redispatch.contains('\n'), "{redispatch}");
        assert!(
            redispatch.contains("Redispatch: keep this supervised terminal open"),
            "{redispatch}"
        );
    }
}
