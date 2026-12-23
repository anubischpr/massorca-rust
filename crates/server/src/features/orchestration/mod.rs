//! Orchestration Runs, milestones, tasks, group messaging, decision gates, and artifacts
//! (`orchestration/1`, `orchestration/2`, `teamwork/1`, decisions 0190 & 0259).
//! Apart from the Bot Teams Board (`task.*`, decision 0072): no Board row is read or written here.

pub(super) mod commands;

mod artifacts;
mod dispatch;
mod gates;
pub(super) mod integrate;
mod messages;
mod milestones;
mod preamble;
mod rotate;
mod runs;
pub(super) mod supervisor;
mod tasks;

pub(crate) use supervisor::follow_teamwork;

use std::collections::{HashMap, HashSet};

use massorca_core_store::{
    OrchestrationArtifactRow, OrchestrationChange, OrchestrationDispatchRow, OrchestrationGateRow,
    OrchestrationMessageRow, OrchestrationMilestoneRow, OrchestrationOutcome,
    OrchestrationRequestRow, OrchestrationRunRow, OrchestrationTaskRow, Store, new_id, now_ms,
};
use massorca_protocol::methods::events::{ChangeEvent, TOPIC_ORCHESTRATION_CHANGED};
use massorca_protocol::methods::orchestration::{
    self, ArtifactKind, DispatchStatus, GateStatus, GateType, IntegrityMode, MAX_REQUEST_ID_LEN,
    MessageKind, MilestoneStatus, OrchestrationMode, OrchestrationRole, OrchestrationRun,
    PauseReason, RunArtifact, RunDispatch, RunGate, RunMessage, RunMilestone, RunPhase,
    RunSelector, RunTask, RunTaskStatus, TeamworkConfig,
};
use massorca_protocol::{ErrorBody, capabilities, codes};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::context::{AppState, Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::teams::{invalid, optional_text, store_error};
use crate::owner::Owner;
use crate::permission::{Permission, Principal, require_run_scope};
use crate::registry::RegistrationHandle;

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    let methods = &registries.methods;
    let cap1 = capabilities::ORCHESTRATION;
    let cap2 = capabilities::ORCHESTRATION_V2;
    let teamwork = capabilities::TEAMWORK;
    let (read, write) = (Permission::Read, Permission::Workspace);
    Ok(vec![
        registries.capabilities.register(cap1, Owner::Core)?,
        registries.capabilities.register(cap2, Owner::Core)?,
        registries.capabilities.register(teamwork, Owner::Core)?,
        methods.register(
            Owner::Core,
            orchestration::RUN_CREATE,
            cap1,
            write,
            runs::run_create,
        )?,
        methods.register(
            Owner::Core,
            orchestration::RUN_USE,
            cap1,
            write,
            runs::run_use,
        )?,
        methods.register(
            Owner::Core,
            orchestration::RUN_CURRENT,
            cap1,
            read,
            runs::run_current,
        )?,
        methods.register(
            Owner::Core,
            orchestration::RUN_LIST,
            cap1,
            read,
            runs::run_list,
        )?,
        methods.register(
            Owner::Core,
            orchestration::RUN_SHOW,
            cap1,
            read,
            runs::run_show,
        )?,
        methods.register(
            Owner::Core,
            orchestration::RUN_PHASE,
            teamwork,
            write,
            runs::run_phase,
        )?,
        methods.register(
            Owner::Core,
            orchestration::RUN_CONFIG,
            teamwork,
            write,
            runs::run_config,
        )?,
        methods.register(
            Owner::Core,
            orchestration::TASK_CREATE,
            cap1,
            write,
            tasks::task_create,
        )?,
        methods.register(
            Owner::Core,
            orchestration::TASK_LIST,
            cap1,
            read,
            tasks::task_list,
        )?,
        methods.register(
            Owner::Core,
            orchestration::TASK_UPDATE,
            cap1,
            write,
            tasks::task_update,
        )?,
        methods.register(
            Owner::Core,
            orchestration::MILESTONE_CREATE,
            cap2,
            write,
            milestones::milestone_create,
        )?,
        methods.register(
            Owner::Core,
            orchestration::MILESTONE_LIST,
            cap2,
            read,
            milestones::milestone_list,
        )?,
        methods.register(
            Owner::Core,
            orchestration::MILESTONE_UPDATE,
            cap2,
            write,
            milestones::milestone_update,
        )?,
        methods.register(
            Owner::Core,
            orchestration::MESSAGE_SEND,
            cap2,
            write,
            messages::message_send,
        )?,
        methods.register(
            Owner::Core,
            orchestration::MESSAGE_LIST,
            cap2,
            read,
            messages::message_list,
        )?,
        methods.register(
            Owner::Core,
            orchestration::MESSAGE_ACK,
            cap2,
            write,
            messages::message_ack,
        )?,
        methods.register(
            Owner::Core,
            orchestration::WORKER_DONE,
            cap2,
            write,
            messages::worker_done,
        )?,
        methods.register(Owner::Core, orchestration::ASK, cap2, write, gates::ask)?,
        methods.register(
            Owner::Core,
            orchestration::GATE_CREATE,
            cap2,
            write,
            gates::gate_create,
        )?,
        methods.register(
            Owner::Core,
            orchestration::GATE_LIST,
            cap2,
            read,
            gates::gate_list,
        )?,
        methods.register(
            Owner::Core,
            orchestration::GATE_RESOLVE,
            cap2,
            write,
            gates::gate_resolve,
        )?,
        methods.register(
            Owner::Core,
            orchestration::ARTIFACT_WRITE,
            cap2,
            write,
            artifacts::artifact_write,
        )?,
        methods.register(
            Owner::Core,
            orchestration::ARTIFACT_READ,
            cap2,
            read,
            artifacts::artifact_read,
        )?,
        methods.register(
            Owner::Core,
            orchestration::ARTIFACT_LIST,
            cap2,
            read,
            artifacts::artifact_list,
        )?,
        methods.register(
            Owner::Core,
            orchestration::DISPATCH,
            teamwork,
            write,
            dispatch::dispatch,
        )?,
        methods.register(
            Owner::Core,
            orchestration::DISPATCH_LIST,
            teamwork,
            read,
            dispatch::dispatch_list,
        )?,
        methods.register(
            Owner::Core,
            orchestration::ROTATE,
            teamwork,
            write,
            rotate::rotate,
        )?,
        methods.register(
            Owner::Core,
            orchestration::REQUEST_SHOW,
            cap1,
            read,
            runs::request_show,
        )?,
        methods.register(Owner::Core, orchestration::RESET, cap1, write, runs::reset)?,
    ])
}

/// Publishes `TOPIC_ORCHESTRATION_CHANGED` on `state.events`. Callers MUST invoke this strictly after the store
/// transaction has committed.
pub(super) fn publish_run_changed(state: &AppState, run_id: &str) {
    state.events.publish(ChangeEvent {
        topic: TOPIC_ORCHESTRATION_CHANGED.to_owned(),
        id: run_id.to_owned(),
    });
}

/// The caller's request id, or a fresh one; a blank or overlong id is refused.
pub(super) fn request_id_of(request_id: Option<String>) -> Result<String, ErrorBody> {
    match request_id {
        Some(id) if id.trim().is_empty() => Err(invalid("request id must not be empty")),
        Some(id) => capped(id, MAX_REQUEST_ID_LEN, "request id"),
        None => Ok(new_id()),
    }
}

pub(super) fn capped(text: String, max: usize, what: &str) -> Result<String, ErrorBody> {
    if text.chars().count() > max {
        return Err(invalid(format!("{what} is longer than {max} characters")));
    }
    Ok(text)
}

/// Looks up `terminal` on this host and returns its `(terminal_id, workspace_id)`.
pub(super) async fn lookup_terminal(
    ctx: &RequestCtx,
    terminal: Option<String>,
) -> Result<Option<(String, String)>, ErrorBody> {
    let Some(terminal) = optional_text(terminal) else {
        return Ok(None);
    };
    let Ok(info) = ctx.state.terminals.get_async(&terminal).await else {
        return Err(ErrorBody::new(
            codes::ORCHESTRATION_TERMINAL_UNKNOWN,
            format!("no terminal `{terminal}` on this host"),
        ));
    };
    Ok(Some((terminal, info.workspace_id)))
}

/// Whether `principal` may bind a terminal or session of `workspace` to a Run: an agent run only one in its scope.
pub(super) fn binding_scope(
    principal: &Principal,
    method: &str,
    workspace: &str,
    project: Option<&str>,
) -> Result<(), ErrorBody> {
    require_run_scope(principal, method, Some(workspace), project)
}

/// Enforces `require_run_scope` on a receipt's `run_id` for `Principal::Run`. Refuses host-wide (`run_id: None`) or
/// missing/deleted runs fail-closed.
pub(super) fn require_receipt_scope(
    store: &Store,
    principal: &Principal,
    method: &str,
    receipt: &OrchestrationRequestRow,
) -> Result<(), ErrorBody> {
    if principal.run().is_none() {
        return Ok(());
    }
    let row = receipt
        .run_id
        .as_deref()
        .and_then(|id| store.orchestration_run(id).ok().flatten());
    match row {
        Some(run) => require_run_scope(
            principal,
            method,
            run.base_workspace_id.as_deref(),
            run.project_id.as_deref(),
        ),
        None => require_run_scope(principal, method, None, None),
    }
}

/// The SHA-256 of a mutation's parameters in a fixed form, so a reused id with other parameters is told apart.
pub(super) fn params_hash(params: &Value) -> String {
    let digest = Sha256::digest(params.to_string().as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// One request id names one mutation: its receipt must carry the same method and parameters.
pub(super) fn same_request(
    receipt: OrchestrationRequestRow,
    request: &str,
    method: &str,
    hash: &str,
) -> Result<OrchestrationRequestRow, ErrorBody> {
    if receipt.method == method && receipt.params_hash == hash {
        return Ok(receipt);
    }
    let what = if receipt.method == method {
        "with other parameters".to_owned()
    } else {
        format!("by {}", receipt.method)
    };
    Err(ErrorBody {
        data: Some(json!({ "method": receipt.method })),
        ..ErrorBody::new(
            codes::ORCHESTRATION_REQUEST_REUSED,
            format!("request id `{request}` was used {what}"),
        )
    })
}

/// The receipt of an earlier call with this id, checked to be the same request; `None` for a new request.
pub(super) fn earlier(
    store: &Store,
    request: &str,
    method: &str,
    hash: &str,
) -> Result<Option<OrchestrationRequestRow>, ErrorBody> {
    store
        .orchestration_request(request)
        .map_err(store_error)?
        .map(|receipt| same_request(receipt, request, method, hash))
        .transpose()
}

/// Applies `change` once per request id; a call that raced this one with the same id gets its receipt.
pub(super) fn apply(
    store: &Store,
    request: &str,
    method: &str,
    hash: &str,
    change: OrchestrationChange,
) -> Result<(OrchestrationRequestRow, bool), ErrorBody> {
    match store
        .apply_orchestration_change(request, method, hash, change, now_ms())
        .map_err(store_error)?
    {
        OrchestrationOutcome::Applied(receipt) => Ok((receipt, false)),
        OrchestrationOutcome::Repeated(receipt) => {
            Ok((same_request(receipt, request, method, hash)?, true))
        }
        OrchestrationOutcome::RunNotFound(run) => Err(run_not_found(&run)),
        OrchestrationOutcome::TaskNotFound(task) => Err(task_not_found(&task)),
        OrchestrationOutcome::MilestoneNotFound(m) => Err(milestone_not_found(&m)),
        OrchestrationOutcome::DispatchNotFound(d) => Err(dispatch_not_found(&d)),
        OrchestrationOutcome::DispatchStale(d) => Err(dispatch_stale(&d)),
        OrchestrationOutcome::GateNotFound(g) => Err(gate_not_found(&g)),
        OrchestrationOutcome::GateAlreadyResolved(g) => Err(gate_resolved(&g)),
        OrchestrationOutcome::ArtifactNotFound(a) => Err(artifact_not_found(&a)),
        OrchestrationOutcome::MessageNotFound(m) => {
            Err(invalid(format!("no orchestration message `{m}` in run")))
        }
        OrchestrationOutcome::CircuitBroken(task) => Err(ErrorBody::new(
            codes::ORCHESTRATION_CIRCUIT_BROKEN,
            format!("task `{task}` is circuit-broken"),
        )),
        OrchestrationOutcome::InvalidTransition(msg) => {
            Err(ErrorBody::new(codes::ORCHESTRATION_INVALID_TRANSITION, msg))
        }
    }
}

pub(super) fn run_not_found(run: &str) -> ErrorBody {
    ErrorBody::new(
        codes::ORCHESTRATION_RUN_NOT_FOUND,
        format!("no orchestration run `{run}`"),
    )
}

pub(super) fn task_not_found(task: &str) -> ErrorBody {
    ErrorBody::new(
        codes::ORCHESTRATION_TASK_NOT_FOUND,
        format!("no orchestration task `{task}`"),
    )
}

pub(super) fn milestone_not_found(milestone: &str) -> ErrorBody {
    ErrorBody::new(
        codes::ORCHESTRATION_MILESTONE_NOT_FOUND,
        format!("no orchestration milestone `{milestone}`"),
    )
}

pub(super) fn dispatch_not_found(dispatch: &str) -> ErrorBody {
    ErrorBody::new(
        codes::ORCHESTRATION_DISPATCH_NOT_FOUND,
        format!("no orchestration dispatch `{dispatch}`"),
    )
}

pub(super) fn dispatch_stale(dispatch: &str) -> ErrorBody {
    ErrorBody::new(
        codes::ORCHESTRATION_DISPATCH_STALE,
        format!(
            "orchestration dispatch `{dispatch}` is already settled or owned by another session"
        ),
    )
}

pub(super) fn gate_not_found(gate: &str) -> ErrorBody {
    ErrorBody::new(
        codes::ORCHESTRATION_GATE_NOT_FOUND,
        format!("no orchestration gate `{gate}`"),
    )
}

pub(super) fn gate_resolved(gate: &str) -> ErrorBody {
    ErrorBody::new(
        codes::ORCHESTRATION_GATE_RESOLVED,
        format!("orchestration gate `{gate}` is already resolved"),
    )
}

pub(super) fn artifact_not_found(artifact: &str) -> ErrorBody {
    ErrorBody::new(
        codes::ORCHESTRATION_ARTIFACT_NOT_FOUND,
        format!("no orchestration artifact `{artifact}`"),
    )
}

pub(super) fn parse_json_vec(raw: &str) -> Vec<String> {
    serde_json::from_str(raw).unwrap_or_default()
}

pub(super) fn parse_config(raw: &str) -> Option<TeamworkConfig> {
    if raw.trim().is_empty() || raw.trim() == "{}" {
        return None;
    }
    serde_json::from_str(raw).ok()
}

pub(super) fn run_view(row: OrchestrationRunRow) -> OrchestrationRun {
    let mode = OrchestrationMode::parse(&row.mode);
    let config = parse_config(&row.config_json)
        .or_else(|| (mode == OrchestrationMode::Teamwork).then(TeamworkConfig::default));
    OrchestrationRun {
        id: row.id,
        title: row.title,
        origin_session_id: row.origin_session_id,
        project_id: row.project_id,
        base_workspace_id: row.base_workspace_id,
        mode: Some(mode),
        phase: Some(RunPhase::parse(&row.phase)),
        pause_reason: row.pause_reason.as_deref().map(PauseReason::parse),
        integrity_mode: Some(IntegrityMode::parse(&row.integrity_mode)),
        integration_branch: row.integration_branch,
        integration_workspace_id: row.integration_workspace_id,
        config,
        created_at_ms: row.created_at,
    }
}

pub(super) fn task_view(row: OrchestrationTaskRow) -> RunTask {
    RunTask {
        id: row.id,
        run_id: row.run_id,
        title: row.title,
        body: row.body,
        status: RunTaskStatus::parse(&row.status),
        milestone_id: row.milestone_id,
        role: Some(OrchestrationRole::parse(&row.role)),
        depends_on: parse_json_vec(&row.depends_on_json),
        owned_paths: parse_json_vec(&row.owned_paths_json),
        attempt_count: u32::try_from(row.attempt_count).unwrap_or(0),
        max_attempts: u32::try_from(row.max_attempts).unwrap_or(3),
        circuit_broken: row.circuit_broken,
        priority: i32::try_from(row.priority).unwrap_or(0),
        created_at_ms: row.created_at,
        updated_at_ms: row.updated_at,
    }
}

pub(super) fn milestone_view(row: OrchestrationMilestoneRow) -> RunMilestone {
    RunMilestone {
        id: row.id,
        run_id: row.run_id,
        seq: u32::try_from(row.seq).unwrap_or(0),
        title: row.title,
        goal: row.goal,
        status: MilestoneStatus::parse(&row.status),
        checkpoint_ref: row.checkpoint_ref,
        created_at_ms: row.created_at,
        updated_at_ms: row.updated_at,
    }
}

pub(super) fn dispatch_view(row: OrchestrationDispatchRow) -> RunDispatch {
    RunDispatch {
        id: row.id,
        run_id: row.run_id,
        task_id: row.task_id,
        role: OrchestrationRole::parse(&row.role),
        session_id: row.session_id,
        workspace_id: row.workspace_id,
        kind: row.kind,
        model: row.model,
        effort: row.effort,
        branch: row.branch,
        status: DispatchStatus::parse(&row.status),
        attempt: u32::try_from(row.attempt).unwrap_or(1),
        prompt_path: row.prompt_path,
        summary: row.summary,
        error: row.error,
        last_activity_at_ms: row.last_activity_at,
        started_at_ms: row.started_at,
        finished_at_ms: row.finished_at,
    }
}

pub(super) fn message_view(row: OrchestrationMessageRow) -> RunMessage {
    RunMessage {
        id: row.id,
        run_id: row.run_id,
        seq: row.seq,
        sender_dispatch_id: row.sender_dispatch_id,
        sender_role: row.sender_role,
        recipient: row.recipient,
        kind: MessageKind::parse(&row.kind),
        task_id: row.task_id,
        dispatch_id: row.dispatch_id,
        reply_to_id: row.reply_to_id,
        body: row.body,
        delivered_at_ms: row.delivered_at,
        read_at_ms: row.read_at,
        created_at_ms: row.created_at,
    }
}

pub(super) fn gate_view(row: OrchestrationGateRow) -> RunGate {
    RunGate {
        id: row.id,
        run_id: row.run_id,
        milestone_id: row.milestone_id,
        task_id: row.task_id,
        gate_type: GateType::parse(&row.gate_type),
        title: row.title,
        body: row.body,
        options: parse_json_vec(&row.options_json),
        status: GateStatus::parse(&row.status),
        decision: row.decision,
        resolved_by: row.resolved_by,
        created_at_ms: row.created_at,
        resolved_at_ms: row.resolved_at,
    }
}

pub(super) fn artifact_view(row: OrchestrationArtifactRow) -> RunArtifact {
    RunArtifact {
        id: row.id,
        run_id: row.run_id,
        milestone_id: row.milestone_id,
        task_id: row.task_id,
        dispatch_id: row.dispatch_id,
        kind: ArtifactKind::parse(&row.kind),
        name: row.name,
        content: row.content,
        created_at_ms: row.created_at,
        updated_at_ms: row.updated_at,
    }
}

pub(super) fn stored_run_row(store: &Store, run: &str) -> Result<OrchestrationRunRow, ErrorBody> {
    store
        .orchestration_run(run)
        .map_err(store_error)?
        .ok_or_else(|| run_not_found(run))
}

/// The Run a selector names: `run` by id, else the Run `terminal` or `session_id` is bound to.
pub(super) fn selected_run_row(
    store: &Store,
    selector: &RunSelector,
) -> Result<OrchestrationRunRow, ErrorBody> {
    if let Some(run) = optional_text(selector.run.clone()) {
        return stored_run_row(store, &run);
    }
    if let Some(terminal) = optional_text(selector.terminal.clone()) {
        return store
            .orchestration_bound_run(&terminal)
            .map_err(store_error)?
            .ok_or_else(|| {
                ErrorBody::new(
                    codes::ORCHESTRATION_NOT_BOUND,
                    format!("terminal `{terminal}` is bound to no orchestration run"),
                )
            });
    }
    if let Some(session_id) = optional_text(selector.session_id.clone()) {
        return store
            .orchestration_bound_run_by_session(&session_id)
            .map_err(store_error)?
            .ok_or_else(|| {
                ErrorBody::new(
                    codes::ORCHESTRATION_NOT_BOUND,
                    format!("session `{session_id}` is bound to no orchestration run"),
                )
            });
    }
    Err(ErrorBody::new(
        codes::ORCHESTRATION_NOT_BOUND,
        "no run named: pass a run id, or call from a terminal or session bound to a run",
    ))
}

pub(super) async fn check_selector_place_scope(
    ctx: &RequestCtx,
    selector: &RunSelector,
    method: &str,
) -> Result<(), ErrorBody> {
    check_selector_place_scope_with(&ctx.state, &ctx.principal, selector, method).await
}

pub(super) async fn check_selector_place_scope_with(
    state: &std::sync::Arc<AppState>,
    principal: &Principal,
    selector: &RunSelector,
    method: &str,
) -> Result<(), ErrorBody> {
    if principal.run().is_none() || optional_text(selector.run.clone()).is_some() {
        return Ok(());
    }
    let term_ws = if let Some(terminal) = optional_text(selector.terminal.clone()) {
        match state.terminals.get_async(&terminal).await {
            Ok(info) => Some(info.workspace_id),
            Err(_) => {
                require_run_scope(principal, method, None, None)?;
                None
            }
        }
    } else {
        None
    };
    let sess_sel = optional_text(selector.session_id.clone());
    let principal = principal.clone();
    let store = state.store.clone();
    let host_agents = state.agents.clone();
    let method = method.to_owned();
    let work = state.activity.enter();
    tokio::task::spawn_blocking(move || {
        let _work = work;
        if let Some(ws_id) = term_ws {
            let proj = workspace_project(&store, &ws_id)?;
            require_run_scope(&principal, &method, Some(&ws_id), proj.as_deref())?;
        }
        if let Some(ref sel) = sess_sel {
            let session = match host_agents.show(sel) {
                Ok(session) => session,
                Err(err) => {
                    require_run_scope(&principal, &method, None, None)?;
                    return Err(ErrorBody::from(err));
                }
            };
            let proj = workspace_project(&store, &session.workspace_id)?;
            require_run_scope(
                &principal,
                &method,
                Some(&session.workspace_id),
                proj.as_deref(),
            )?;
        }
        Ok(())
    })
    .await
    .map_err(|error| {
        ErrorBody::new(
            codes::INTERNAL,
            format!("the orchestration task failed: {error}"),
        )
    })?
}

pub(super) fn workspace_project(
    store: &Store,
    workspace_id: &str,
) -> Result<Option<String>, ErrorBody> {
    Ok(store
        .get_workspace(workspace_id)
        .map_err(store_error)?
        .map(|workspace| workspace.project_id))
}

/// Wakes any bound or live Orchestrator session(s) for `run_id` via `queue_internal_prompt`
/// (`internal = true`), swallowing `AGENT_QUEUE_UNAVAILABLE` (or non-live sessions) so the unread
/// inbox row remains durable while Teamwork notices stay hidden from user chat bubbles and the
/// visible `Queued (N)` drawer.
pub(super) async fn wake_orchestrator(
    state: &AppState,
    run_id: &str,
    text: &str,
    request_key: &str,
) -> bool {
    let single_line: String = text
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ↵ ");
    let single_line = single_line.replace('\0', "");
    if single_line.is_empty() {
        return false;
    }

    let store = state.store.clone();
    let agents = state.agents.clone();
    let run_id_owned = run_id.to_owned();
    let request_key = request_key.to_owned();

    tokio::task::spawn_blocking(move || {
        let mut sessions = Vec::new();
        let mut seen = HashSet::new();

        if let Ok(dispatches) = store.orchestration_live_dispatches(&run_id_owned) {
            for dispatch in dispatches {
                if dispatch.role == "orchestrator"
                    && let Some(sid) = dispatch.session_id
                    && seen.insert(sid.clone())
                {
                    sessions.push(sid);
                }
            }
        }

        if let Ok(bindings) = store.orchestration_run_bindings(&run_id_owned) {
            let live_sessions = agents.list(None).ok();
            for binding in bindings {
                if let Some(sid) = binding.session_id
                    && seen.insert(sid.clone())
                {
                    sessions.push(sid);
                }
                if let Some(tid) = binding.terminal_id
                    && let Some(ref listed) = live_sessions
                {
                    for s in listed {
                        if s.terminal_id.as_deref() == Some(tid.as_str())
                            && seen.insert(s.id.clone())
                        {
                            sessions.push(s.id.clone());
                        }
                    }
                }
            }
        }

        let mut woke = false;
        for (idx, sid) in sessions.into_iter().enumerate() {
            let req = format!("{request_key}:{idx}");
            match agents.queue_internal_prompt(&sid, &single_line, Some(&req)) {
                Ok(_) => woke = true,
                Err(err) if err.code == codes::AGENT_QUEUE_UNAVAILABLE => {
                    tracing::debug!(
                        run_id = %run_id_owned,
                        session_id = %sid,
                        "orchestrator kind lacks agent-queue/1; unread message persists in inbox"
                    );
                }
                Err(err) => {
                    tracing::debug!(
                        run_id = %run_id_owned,
                        session_id = %sid,
                        code = %err.code,
                        "orchestrator wake skipped; unread message persists in inbox"
                    );
                }
            }
        }
        woke
    })
    .await
    .unwrap_or(false)
}

/// Wakes live non-orchestrator worker dispatches named in `target_dispatch_ids` via
/// `wake_internal_live_or_queue` (`internal = true`, delivering directly mid-turn to actively
/// working chat sessions when supported and falling back to the internal queue otherwise), with
/// a final fallback to `Agents::prompt` for hookless terminal-only kinds (`AGENT_QUEUE_UNAVAILABLE`).
pub(super) async fn wake_dispatch_targets(
    state: &AppState,
    run_id: &str,
    target_dispatch_ids: &[String],
    text: &str,
    request_key: &str,
) -> usize {
    let single_line: String = text
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ↵ ");
    let single_line = single_line.replace('\0', "");
    if single_line.is_empty() || target_dispatch_ids.is_empty() {
        return 0;
    }

    let store = state.store.clone();
    let agents = state.agents.clone();
    let run_id_owned = run_id.to_owned();
    let targets: HashSet<String> = target_dispatch_ids.iter().cloned().collect();
    let request_key = request_key.to_owned();

    tokio::task::spawn_blocking(move || {
        let Ok(live) = store.orchestration_live_dispatches(&run_id_owned) else {
            return 0;
        };
        let mut sessions = Vec::new();
        let mut seen = HashSet::new();
        for dispatch in live {
            if dispatch.role == "orchestrator" || !targets.contains(&dispatch.id) {
                continue;
            }
            if let Some(sid) = dispatch.session_id
                && seen.insert(sid.clone())
            {
                sessions.push(sid);
            }
        }
        let mut delivered = 0usize;
        for (idx, sid) in sessions.into_iter().enumerate() {
            let req = format!("{request_key}:w{idx}");
            match agents.wake_internal_live_or_queue(&sid, &single_line, Some(&req)) {
                Ok(_) => delivered += 1,
                Err(err) if err.code == codes::AGENT_QUEUE_UNAVAILABLE => {
                    if agents.prompt(&sid, &single_line, false).is_ok() {
                        delivered += 1;
                    }
                }
                Err(err) => {
                    tracing::debug!(
                        run_id = %run_id_owned,
                        session_id = %sid,
                        code = %err.code,
                        "worker wake skipped; unread message persists in inbox"
                    );
                }
            }
        }
        delivered
    })
    .await
    .unwrap_or(0)
}

/// Purges queued internal `[Teamwork ` notices from every session bound to or dispatched by `run_id`.
/// Called whenever a Run pauses, completes, fails, or cancels so stale notices never drain afterward.
pub(super) async fn purge_run_teamwork_wakeups(state: &AppState, run_id: &str) -> usize {
    let store = state.store.clone();
    let agents = state.agents.clone();
    let run_id_owned = run_id.to_owned();

    tokio::task::spawn_blocking(move || {
        let mut sessions = Vec::new();
        let mut seen = HashSet::new();

        if let Ok(dispatches) = store.orchestration_dispatches(&run_id_owned, None, None) {
            for dispatch in dispatches {
                if let Some(sid) = dispatch.session_id
                    && seen.insert(sid.clone())
                {
                    sessions.push(sid);
                }
            }
        }

        if let Ok(bindings) = store.orchestration_run_bindings(&run_id_owned) {
            let live_sessions = agents.list(None).ok();
            for binding in bindings {
                if let Some(sid) = binding.session_id
                    && seen.insert(sid.clone())
                {
                    sessions.push(sid);
                }
                if let Some(tid) = binding.terminal_id
                    && let Some(ref listed) = live_sessions
                {
                    for s in listed {
                        if s.terminal_id.as_deref() == Some(tid.as_str())
                            && seen.insert(s.id.clone())
                        {
                            sessions.push(s.id.clone());
                        }
                    }
                }
            }
        }

        let mut purged = 0usize;
        for sid in sessions {
            if let Ok(removed) = agents.purge_teamwork_wakeups(&sid) {
                purged += removed;
            }
        }
        purged
    })
    .await
    .unwrap_or(0)
}

/// Stops a settled Teamwork worker session cleanly without ever cascading to siblings.
/// When `caller_session_id` matches `session_id`, defers stopping briefly so the worker's CLI receives
/// its RPC response cleanly.
pub(super) async fn stop_dispatch_session(
    state: &AppState,
    session_id: String,
    caller_session_id: Option<&str>,
) {
    let caller_is_target = caller_session_id == Some(session_id.as_str());
    let agents = state.agents.clone();
    if caller_is_target {
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            let _ = tokio::task::spawn_blocking(move || agents.stop(&session_id, false)).await;
        });
    } else {
        let _ = tokio::task::spawn_blocking(move || {
            let _ = agents.stop(&session_id, false);
        })
        .await;
    }
}

/// Counts live Teamwork dispatches not already accounted for by `agents.active_working_session_kinds()`
/// so neither starting/unlinked dispatches nor hookless/idle workers are undercounted, while live
/// sessions already counted by `Agents::active_working_kind_counts()` are never double-counted.
pub(super) fn effective_dispatch_loads(
    already_counted_sessions: &HashSet<String>,
    dispatches: &[OrchestrationDispatchRow],
) -> HashMap<String, usize> {
    let mut loads = HashMap::new();
    for dispatch in dispatches {
        if dispatch.role == "orchestrator" {
            continue;
        }
        let counted = dispatch
            .session_id
            .as_deref()
            .is_some_and(|sid| already_counted_sessions.contains(sid));
        if !counted {
            *loads.entry(dispatch.kind.clone()).or_insert(0) += 1;
        }
    }
    loads
}

/// Counts only live dispatches without a `session_id` yet so already-started
/// sessions are not double-counted alongside `Agents::active_working_kind_counts()`.
#[cfg(test)]
pub(super) fn unlinked_dispatch_loads(
    dispatches: &[OrchestrationDispatchRow],
) -> HashMap<String, usize> {
    let mut loads = HashMap::new();
    for dispatch in dispatches {
        if dispatch.session_id.is_none() {
            *loads.entry(dispatch.kind.clone()).or_insert(0) += 1;
        }
    }
    loads
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permission::tests::run_principal;

    fn sample_dispatch(id: &str, kind: &str, session_id: Option<&str>) -> OrchestrationDispatchRow {
        OrchestrationDispatchRow {
            id: id.to_owned(),
            run_id: "run-1".to_owned(),
            task_id: None,
            role: "worker".to_owned(),
            session_id: session_id.map(str::to_owned),
            workspace_id: None,
            kind: kind.to_owned(),
            model: None,
            effort: None,
            branch: None,
            status: "running".to_owned(),
            attempt: 1,
            prompt_path: "/tmp/PROMPT.md".to_owned(),
            summary: None,
            error: None,
            last_activity_at: Some(1_000),
            started_at: 1_000,
            finished_at: None,
        }
    }

    #[test]
    fn unlinked_dispatch_loads_skips_dispatches_with_sessions() {
        let dispatches = vec![
            sample_dispatch("d1", "codex", Some("sess-1")),
            sample_dispatch("d2", "codex", None),
            sample_dispatch("d3", "claude", Some("sess-2")),
            sample_dispatch("d4", "claude", None),
            sample_dispatch("d5", "claude", None),
        ];
        let loads = unlinked_dispatch_loads(&dispatches);
        assert_eq!(loads.get("codex"), Some(&1));
        assert_eq!(loads.get("claude"), Some(&2));
    }

    #[test]
    fn effective_dispatch_loads_counts_uncounted_linked_workers_without_double_counting() {
        let mut orch = sample_dispatch("d-orch", "antigravity", Some("sess-orch"));
        orch.role = "orchestrator".to_owned();
        let dispatches = vec![
            orch,
            // Linked and already counted in `already_counted_sessions` -> NOT double-counted.
            sample_dispatch("d-counted", "claude", Some("sess-claude-1")),
            // Linked but NOT in `already_counted_sessions` (e.g., hookless terminal) -> MUST count.
            sample_dispatch("d-hookless", "antigravity", Some("sess-agy-1")),
            // Starting / unlinked -> MUST count.
            sample_dispatch("d-unlinked", "antigravity", None),
        ];
        let counted = HashSet::from(["sess-claude-1".to_owned()]);
        let loads = effective_dispatch_loads(&counted, &dispatches);
        assert_eq!(loads.get("claude"), None);
        assert_eq!(loads.get("antigravity"), Some(&2));
    }

    #[test]
    fn a_coordinator_run_binds_only_terminals_of_its_own_project() {
        let run = run_principal();
        for method in [orchestration::RUN_CREATE, orchestration::RUN_USE] {
            assert!(
                binding_scope(&run, method, "ws-9", Some("proj-1")).is_ok(),
                "{method}"
            );
            let refused = binding_scope(&run, method, "ws-2", Some("proj-2")).unwrap_err();
            assert_eq!(refused.code, codes::PERMISSION_RUN_SCOPE);
            assert!(refused.message.starts_with(method), "{}", refused.message);
            assert!(binding_scope(&Principal::Owner, method, "ws-2", Some("proj-2")).is_ok());
        }
    }
}
