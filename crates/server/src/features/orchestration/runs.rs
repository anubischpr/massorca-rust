use std::sync::Arc;

use massorca_core_store::{
    OrchestrationChange, OrchestrationRequestRow, OrchestrationResetScope, OrchestrationRunRow,
    new_id, now_ms,
};
use massorca_protocol::methods::orchestration::{
    self, IntegrityMode, MAX_TITLE_LEN, OrchestrationMode, OrchestrationRun, PauseReason,
    RequestReceipt, RequestShowParams, RequestState, ResetCounts, ResetParams, ResetResult,
    ResetScope, RunConfigParams, RunCreateParams, RunCurrentParams, RunDetails, RunList,
    RunMutation, RunPhase, RunPhaseParams, RunRef, RunSelector, RunUseParams, TeamworkConfig,
};
use massorca_protocol::{ErrorBody, codes};
use serde_json::{Value, json};

use crate::context::RequestCtx;
use crate::features::NoParams;
use crate::features::teams::{blocking, invalid, optional_text, store_error};
use crate::permission::require_run_scope;

use super::{
    apply, artifact_view, binding_scope, capped, dispatch_view, earlier, gate_view,
    lookup_terminal, milestone_view, params_hash, publish_run_changed, request_id_of,
    require_receipt_scope, run_view, selected_run_row, stored_run_row, task_view,
    workspace_project,
};

fn run_answer(
    store: &massorca_core_store::Store,
    request: String,
    receipt: &OrchestrationRequestRow,
    repeated: bool,
    terminal: Option<String>,
    session_id: Option<String>,
) -> Result<RunMutation, ErrorBody> {
    let run = store
        .orchestration_run(receipt.run_id.as_deref().unwrap_or_default())
        .map_err(store_error)?
        .map(run_view);
    Ok(RunMutation {
        request_id: request,
        repeated,
        record_gone: run.is_none(),
        run,
        terminal,
        session_id,
    })
}

fn bound_terminal(receipt: &OrchestrationRequestRow) -> Option<String> {
    Some(receipt.detail.clone()).filter(|bound| !bound.is_empty())
}

fn bound_session_from_use(receipt: &OrchestrationRequestRow) -> Option<String> {
    if receipt.detail.is_empty() {
        receipt.subject_id.clone()
    } else {
        None
    }
}

pub(super) async fn run_create(
    ctx: RequestCtx,
    params: RunCreateParams,
) -> Result<RunMutation, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let title = optional_text(params.title).unwrap_or_default();
    let title = capped(title, MAX_TITLE_LEN, "title")?;
    let project_param = optional_text(params.project);
    let workspace_param = optional_text(params.workspace);
    let session_param = optional_text(params.session_id);
    let mode = params.mode.unwrap_or(OrchestrationMode::Manual);
    if mode == OrchestrationMode::Unknown {
        return Err(invalid("mode must be one of: manual, teamwork"));
    }
    let integrity_mode = params.integrity_mode.unwrap_or(IntegrityMode::Balanced);
    if integrity_mode == IntegrityMode::Unknown {
        return Err(invalid(
            "integrity_mode must be one of: fast, balanced, strict",
        ));
    }
    let config = params.config;
    let auto_dispatch = params.auto_dispatch;

    // Keep exact v1 params hash when no v2/scope fields are supplied.
    let mut hash_obj = serde_json::Map::from_iter([("title".to_owned(), json!(title))]);
    if let Some(project) = &project_param {
        hash_obj.insert("project".to_owned(), json!(project));
    }
    if let Some(workspace) = &workspace_param {
        hash_obj.insert("workspace".to_owned(), json!(workspace));
    }
    if mode != OrchestrationMode::Manual {
        hash_obj.insert("mode".to_owned(), json!(mode.as_str()));
    }
    if params.integrity_mode.is_some() {
        hash_obj.insert("integrity_mode".to_owned(), json!(integrity_mode.as_str()));
    }
    if let Some(cfg) = &config {
        hash_obj.insert("config".to_owned(), json!(cfg));
    }
    if let Some(auto_dispatch) = auto_dispatch {
        hash_obj.insert("auto_dispatch".to_owned(), json!(auto_dispatch));
    }
    let hash = params_hash(&Value::Object(hash_obj));
    let method = orchestration::RUN_CREATE;

    let (looked, looked_hash) = (request.clone(), hash.clone());
    let principal = ctx.principal.clone();
    let first = blocking(&ctx, move |store, _agents| {
        let Some(receipt) = earlier(store, &looked, method, &looked_hash)? else {
            return Ok(None);
        };
        require_receipt_scope(store, &principal, method, &receipt)?;
        let terminal = bound_terminal(&receipt);
        run_answer(store, looked, &receipt, true, terminal, None).map(Some)
    })
    .await?;
    if let Some(repeated) = first {
        return Ok(repeated);
    }

    let term_resolved = lookup_terminal(&ctx, params.terminal).await?;
    let principal = ctx.principal.clone();
    let workspaces = Arc::clone(&ctx.state.workspaces);
    let host_agents = ctx.state.agents.clone();
    let mutation = blocking(&ctx, move |store, _agents| {
        let mut resolved_project: Option<String> = None;
        let mut merge_project = |candidate: Option<String>| -> Result<(), ErrorBody> {
            if let Some(proj) = candidate {
                if let Some(existing) = &resolved_project {
                    if existing != &proj {
                        return Err(invalid(
                            "terminal, session_id, workspace, and project must belong to the same project",
                        ));
                    }
                } else {
                    resolved_project = Some(proj);
                }
            }
            Ok(())
        };

        let explicit_ws = match workspace_param {
            Some(sel) => {
                let ws = workspaces.show_workspace(&sel).map_err(ErrorBody::from)?;
                require_run_scope(&principal, method, Some(&ws.id), Some(&ws.project_id))?;
                merge_project(Some(ws.project_id.clone()))?;
                Some(ws)
            }
            None => None,
        };

        if let Some(sel) = project_param {
            let proj = workspaces.show_project(&sel).map_err(ErrorBody::from)?;
            require_run_scope(
                &principal,
                method,
                explicit_ws.as_ref().map(|ws| ws.id.as_str()),
                Some(&proj.id),
            )?;
            merge_project(Some(proj.id))?;
        }

        let (terminal, term_ws) = match term_resolved {
            Some((term_id, ws_id)) => {
                let term_proj = workspace_project(store, &ws_id)?;
                binding_scope(&principal, method, &ws_id, term_proj.as_deref())?;
                merge_project(term_proj)?;
                (Some(term_id), Some(ws_id))
            }
            None => (None, None),
        };

        let (session_id, sess_ws) = match session_param {
            Some(sel) => {
                let session = host_agents.show(&sel).map_err(ErrorBody::from)?;
                let sess_proj = workspace_project(store, &session.workspace_id)?;
                binding_scope(&principal, method, &session.workspace_id, sess_proj.as_deref())?;
                merge_project(sess_proj)?;
                (Some(session.id), Some(session.workspace_id))
            }
            None => (None, None),
        };

        let base_workspace_id = explicit_ws.map(|ws| ws.id).or(term_ws).or(sess_ws);
        require_run_scope(
            &principal,
            method,
            base_workspace_id.as_deref(),
            resolved_project.as_deref(),
        )?;

        if mode == OrchestrationMode::Teamwork
            && (resolved_project.is_none() || base_workspace_id.is_none())
        {
            return Err(invalid(
                "teamwork runs require a project and workspace (pass workspace, terminal, or session_id)",
            ));
        }

        let phase = if mode == OrchestrationMode::Teamwork {
            RunPhase::Planning
        } else {
            RunPhase::Running
        };
        let config_json = match config {
            Some(mut cfg) => {
                cfg.max_parallel = cfg.clamped_max_parallel();
                if let Some(auto_dispatch) = auto_dispatch {
                    cfg.auto_dispatch = auto_dispatch;
                }
                serde_json::to_string(&cfg).unwrap_or_else(|_| "{}".to_owned())
            }
            None => {
                if mode == OrchestrationMode::Teamwork || auto_dispatch.is_some() {
                    let mut cfg = TeamworkConfig::default();
                    if let Some(auto_dispatch) = auto_dispatch {
                        cfg.auto_dispatch = auto_dispatch;
                    }
                    serde_json::to_string(&cfg).unwrap_or_else(|_| "{}".to_owned())
                } else {
                    "{}".to_owned()
                }
            }
        };

        let now = now_ms();
        let run = OrchestrationRunRow {
            id: new_id(),
            title,
            project_id: resolved_project,
            base_workspace_id,
            origin_session_id: None,
            mode: mode.as_str().to_owned(),
            phase: phase.as_str().to_owned(),
            pause_reason: None,
            integrity_mode: integrity_mode.as_str().to_owned(),
            integration_branch: None,
            integration_workspace_id: None,
            config_json,
            created_at: now,
        };
        let change = OrchestrationChange::CreateRun {
            run,
            terminal,
            session_id: session_id.clone(),
        };
        let (receipt, repeated) = apply(store, &request, method, &hash, change)?;
        let terminal = bound_terminal(&receipt);
        run_answer(store, request, &receipt, repeated, terminal, session_id)
    })
    .await?;

    if !mutation.repeated
        && let Some(ref run) = mutation.run
    {
        publish_run_changed(&ctx.state, &run.id);
    }
    Ok(mutation)
}

pub(super) async fn run_use(
    ctx: RequestCtx,
    params: RunUseParams,
) -> Result<RunMutation, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let terminal_param = optional_text(params.terminal);
    let session_param = optional_text(params.session_id);
    if terminal_param.is_none() && session_param.is_none() {
        return Err(invalid("either terminal or session_id must not be empty"));
    }
    let hash = match (&terminal_param, &session_param) {
        (Some(terminal), None) => params_hash(&json!({ "run": params.run, "terminal": terminal })),
        _ => params_hash(&json!({
            "run": params.run,
            "terminal": terminal_param,
            "session_id": session_param,
        })),
    };
    let method = orchestration::RUN_USE;
    let (looked, looked_hash) = (request.clone(), hash.clone());
    let principal = ctx.principal.clone();
    let first = blocking(&ctx, move |store, _agents| {
        let Some(receipt) = earlier(store, &looked, method, &looked_hash)? else {
            return Ok(None);
        };
        require_receipt_scope(store, &principal, method, &receipt)?;
        let terminal = bound_terminal(&receipt);
        let session_id = bound_session_from_use(&receipt);
        run_answer(store, looked, &receipt, true, terminal, session_id).map(Some)
    })
    .await?;
    if let Some(repeated) = first {
        return Ok(repeated);
    }

    let term_resolved = lookup_terminal(&ctx, terminal_param).await?;
    let principal = ctx.principal.clone();
    let host_agents = ctx.state.agents.clone();
    let mutation = blocking(&ctx, move |store, _agents| {
        let terminal = match term_resolved {
            Some((term_id, ws_id)) => {
                let term_proj = workspace_project(store, &ws_id)?;
                binding_scope(&principal, method, &ws_id, term_proj.as_deref())?;
                Some(term_id)
            }
            None => None,
        };
        let session_id = match session_param {
            Some(sel) => {
                let session = host_agents.show(&sel).map_err(ErrorBody::from)?;
                let sess_proj = workspace_project(store, &session.workspace_id)?;
                binding_scope(
                    &principal,
                    method,
                    &session.workspace_id,
                    sess_proj.as_deref(),
                )?;
                Some(session.id)
            }
            None => None,
        };

        let target_run = stored_run_row(store, &params.run)?;
        require_run_scope(
            &principal,
            method,
            target_run.base_workspace_id.as_deref(),
            target_run.project_id.as_deref(),
        )?;

        let change = OrchestrationChange::UseRun {
            run_id: params.run,
            terminal,
            session_id: session_id.clone(),
        };
        let (receipt, repeated) = apply(store, &request, method, &hash, change)?;
        let terminal = bound_terminal(&receipt);
        let session_id = session_id.or_else(|| bound_session_from_use(&receipt));
        run_answer(store, request, &receipt, repeated, terminal, session_id)
    })
    .await?;

    if !mutation.repeated
        && let Some(ref run) = mutation.run
    {
        publish_run_changed(&ctx.state, &run.id);
    }
    Ok(mutation)
}

pub(super) async fn run_current(
    ctx: RequestCtx,
    params: RunCurrentParams,
) -> Result<OrchestrationRun, ErrorBody> {
    let terminal_param = optional_text(params.terminal);
    let session_param = optional_text(params.session_id);
    if terminal_param.is_none() && session_param.is_none() {
        return Err(ErrorBody::new(
            codes::ORCHESTRATION_NOT_BOUND,
            "pass terminal or session_id to look up the bound orchestration run",
        ));
    }

    let method = orchestration::RUN_CURRENT;
    let term_ws = if ctx.principal.run().is_some() {
        if let Some(ref terminal) = terminal_param {
            match ctx.state.terminals.get_async(terminal).await {
                Ok(info) => Some(info.workspace_id),
                Err(_) => {
                    require_run_scope(&ctx.principal, method, None, None)?;
                    None
                }
            }
        } else {
            None
        }
    } else {
        None
    };

    let principal = ctx.principal.clone();
    let host_agents = ctx.state.agents.clone();
    blocking(&ctx, move |store, _agents| {
        if principal.run().is_some() {
            if let Some(ws_id) = term_ws {
                let proj = workspace_project(store, &ws_id)?;
                require_run_scope(&principal, method, Some(&ws_id), proj.as_deref())?;
            }
            if let Some(ref sess_sel) = session_param {
                let session = match host_agents.show(sess_sel) {
                    Ok(session) => session,
                    Err(err) => {
                        require_run_scope(&principal, method, None, None)?;
                        return Err(ErrorBody::from(err));
                    }
                };
                let proj = workspace_project(store, &session.workspace_id)?;
                require_run_scope(
                    &principal,
                    method,
                    Some(&session.workspace_id),
                    proj.as_deref(),
                )?;
            }
        }
        let selector = RunSelector {
            run: None,
            terminal: terminal_param,
            session_id: session_param,
        };
        let row = selected_run_row(store, &selector)?;
        require_run_scope(
            &principal,
            method,
            row.base_workspace_id.as_deref(),
            row.project_id.as_deref(),
        )?;
        Ok(run_view(row))
    })
    .await
}

pub(super) async fn run_list(ctx: RequestCtx, _params: NoParams) -> Result<RunList, ErrorBody> {
    let principal = ctx.principal.clone();
    blocking(&ctx, move |store, _agents| {
        let mut runs = store.orchestration_runs().map_err(store_error)?;
        if let Some(run_id) = principal.run() {
            runs.retain(|row| {
                run_id.permits(row.base_workspace_id.as_deref(), row.project_id.as_deref())
            });
        }
        Ok(RunList {
            runs: runs.into_iter().map(run_view).collect(),
        })
    })
    .await
}

pub(super) async fn run_show(ctx: RequestCtx, params: RunRef) -> Result<RunDetails, ErrorBody> {
    let principal = ctx.principal.clone();
    blocking(&ctx, move |store, _agents| {
        let row = stored_run_row(store, &params.run)?;
        require_run_scope(
            &principal,
            orchestration::RUN_SHOW,
            row.base_workspace_id.as_deref(),
            row.project_id.as_deref(),
        )?;
        let run = run_view(row);
        let tasks = store
            .orchestration_tasks(&run.id, None)
            .map_err(store_error)?;
        let terminals = store
            .orchestration_run_terminals(&run.id)
            .map_err(store_error)?;
        let milestones = store
            .orchestration_milestones(&run.id, None)
            .map_err(store_error)?;
        let dispatches = store
            .orchestration_dispatches(&run.id, None, None)
            .map_err(store_error)?;
        let gates = store
            .orchestration_gates(&run.id, None)
            .map_err(store_error)?;
        let artifacts = store
            .orchestration_artifacts(&run.id, None, None)
            .map_err(store_error)?;
        let unread_messages = if matches!(
            run.phase,
            Some(RunPhase::Completed | RunPhase::Cancelled | RunPhase::Failed)
        ) {
            0
        } else {
            let mut settled_recipients = std::collections::HashSet::new();
            for d in &dispatches {
                if !matches!(d.status.as_str(), "starting" | "running") {
                    settled_recipients.insert(d.id.as_str());
                    if let Some(ref sid) = d.session_id {
                        settled_recipients.insert(sid.as_str());
                    }
                }
            }
            for d in &dispatches {
                if matches!(d.status.as_str(), "starting" | "running") {
                    settled_recipients.remove(d.id.as_str());
                    if let Some(ref sid) = d.session_id {
                        settled_recipients.remove(sid.as_str());
                    }
                }
            }
            let unread = store
                .orchestration_messages(&run.id, None, None, true, None)
                .map_err(store_error)?;
            unread
                .into_iter()
                .filter(|m| !settled_recipients.contains(m.recipient.as_str()))
                .count() as u64
        };
        Ok(RunDetails {
            run,
            tasks: tasks.into_iter().map(task_view).collect(),
            terminals,
            milestones: milestones.into_iter().map(milestone_view).collect(),
            dispatches: dispatches.into_iter().map(dispatch_view).collect(),
            gates: gates.into_iter().map(gate_view).collect(),
            artifacts: artifacts.into_iter().map(artifact_view).collect(),
            unread_messages,
        })
    })
    .await
}

pub(super) async fn run_phase(
    ctx: RequestCtx,
    params: RunPhaseParams,
) -> Result<RunMutation, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    if params.phase == RunPhase::Unknown {
        return Err(invalid("phase is not a valid RunPhase"));
    }
    if params.pause_reason == Some(PauseReason::Unknown) {
        return Err(invalid("pause_reason is not a valid PauseReason"));
    }
    let pause_reason = match params.phase {
        RunPhase::Paused => Some(params.pause_reason.unwrap_or(PauseReason::User)),
        _ => None,
    };
    let clear_pause_reason = params.phase != RunPhase::Paused;
    let hash = params_hash(&json!({
        "run": params.selector.run,
        "terminal": params.selector.terminal,
        "session_id": params.selector.session_id,
        "phase": params.phase.as_str(),
        "pause_reason": pause_reason.map(PauseReason::as_str),
    }));
    let method = orchestration::RUN_PHASE;
    let principal = ctx.principal.clone();
    let (looked, looked_hash) = (request.clone(), hash.clone());
    let first = blocking(&ctx, move |store, _agents| {
        let Some(receipt) = earlier(store, &looked, method, &looked_hash)? else {
            return Ok(None);
        };
        require_receipt_scope(store, &principal, method, &receipt)?;
        run_answer(store, looked, &receipt, true, None, None).map(Some)
    })
    .await?;
    if let Some(repeated) = first {
        return Ok(repeated);
    }

    super::check_selector_place_scope(&ctx, &params.selector, method).await?;
    let principal = ctx.principal.clone();
    let mutation = blocking(&ctx, move |store, _agents| {
        let row = selected_run_row(store, &params.selector)?;
        require_run_scope(
            &principal,
            method,
            row.base_workspace_id.as_deref(),
            row.project_id.as_deref(),
        )?;
        let current = RunPhase::parse(&row.phase);
        if matches!(
            current,
            RunPhase::Completed | RunPhase::Failed | RunPhase::Cancelled
        ) && current != params.phase
        {
            return Err(ErrorBody::new(
                codes::ORCHESTRATION_INVALID_TRANSITION,
                format!(
                    "cannot transition run `{}` from terminal phase `{}` to `{}`",
                    row.id,
                    current.as_str(),
                    params.phase.as_str()
                ),
            ));
        }
        let run_id_for_ack = row.id.clone();
        let change = OrchestrationChange::UpdateRunPhase {
            run_id: row.id,
            phase: params.phase.as_str().to_owned(),
            pause_reason: pause_reason.map(|r| r.as_str().to_owned()),
            clear_pause_reason,
            integration_branch: None,
            integration_workspace_id: None,
        };
        let (receipt, repeated) = apply(store, &request, method, &hash, change)?;
        if !repeated
            && matches!(
                params.phase,
                RunPhase::Completed | RunPhase::Cancelled | RunPhase::Failed
            )
        {
            let _ = store.orchestration_ack_all_run_messages(&run_id_for_ack);
        }
        run_answer(store, request, &receipt, repeated, None, None)
    })
    .await?;

    if !mutation.repeated
        && let Some(ref run) = mutation.run
    {
        if params.phase == RunPhase::Cancelled {
            let run_id_cancel = run.id.clone();
            let live_worker_sessions: Vec<String> = blocking(&ctx, move |store, _agents| {
                let live = store
                    .orchestration_live_dispatches(&run_id_cancel)
                    .map_err(store_error)?;
                let now = now_ms();
                let mut sessions = Vec::new();
                for dispatch in live {
                    if dispatch.role == "orchestrator" {
                        continue;
                    }
                    let _ = store.apply_orchestration_change(
                        &format!("teamwork:cancel-disp:{}:{}", dispatch.id, new_id()),
                        orchestration::DISPATCH,
                        "",
                        OrchestrationChange::UpdateDispatch {
                            dispatch_id: dispatch.id.clone(),
                            status: Some("cancelled".to_owned()),
                            session_id: None,
                            workspace_id: None,
                            branch: None,
                            prompt_path: None,
                            summary: None,
                            error: Some("run cancelled".to_owned()),
                            last_activity_at: Some(now),
                            finished_at: Some(now),
                        },
                        now,
                    );
                    if let Some(sid) = dispatch.session_id {
                        sessions.push(sid);
                    }
                }
                Ok(sessions)
            })
            .await
            .unwrap_or_default();
            let caller_sid = ctx.principal.run().map(|r| r.session.as_str());
            for sid in live_worker_sessions {
                super::stop_dispatch_session(&ctx.state, sid, caller_sid).await;
            }
        }
        if matches!(
            params.phase,
            RunPhase::Paused | RunPhase::Completed | RunPhase::Cancelled | RunPhase::Failed
        ) {
            let _ = super::purge_run_teamwork_wakeups(&ctx.state, &run.id).await;
        }
        if matches!(params.phase, RunPhase::Completed | RunPhase::Cancelled) {
            super::integrate::sweep_run_worker_worktrees(&ctx.state, &run.id).await;
        }
        publish_run_changed(&ctx.state, &run.id);
    }
    Ok(mutation)
}

fn validate_teamwork_config(
    cfg: &massorca_protocol::methods::orchestration::TeamworkConfig,
) -> Result<(), ErrorBody> {
    if cfg.max_parallel == 0 {
        return Err(invalid("max_parallel must be at least 1"));
    }
    if cfg.stall_threshold_ms <= 0 {
        return Err(invalid("stall_threshold_ms must be positive"));
    }
    if cfg.ask_timeout_ms <= 0 {
        return Err(invalid("ask_timeout_ms must be positive"));
    }
    if !cfg.quota_pause_pct.is_finite() || !(1.0..=100.0).contains(&cfg.quota_pause_pct) {
        return Err(invalid("quota_pause_pct must be between 1 and 100"));
    }
    if !cfg.quota_resume_pct.is_finite() || !(0.0..=100.0).contains(&cfg.quota_resume_pct) {
        return Err(invalid("quota_resume_pct must be between 0 and 100"));
    }
    if cfg.quota_resume_pct > cfg.quota_pause_pct {
        return Err(invalid("quota_resume_pct must not exceed quota_pause_pct"));
    }
    Ok(())
}

pub(super) async fn run_config(
    ctx: RequestCtx,
    params: RunConfigParams,
) -> Result<RunMutation, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    if let Some(max_parallel) = params.max_parallel
        && max_parallel == 0
    {
        return Err(invalid("max_parallel must be at least 1"));
    }
    if let Some(stall) = params.stall_threshold_ms
        && stall <= 0
    {
        return Err(invalid("stall_threshold_ms must be positive"));
    }
    if let Some(ask) = params.ask_timeout_ms
        && ask <= 0
    {
        return Err(invalid("ask_timeout_ms must be positive"));
    }
    if let Some(pct) = params.quota_pause_pct
        && (!pct.is_finite() || !(1.0..=100.0).contains(&pct))
    {
        return Err(invalid("quota_pause_pct must be between 1 and 100"));
    }
    if let Some(pct) = params.quota_resume_pct
        && (!pct.is_finite() || !(0.0..=100.0).contains(&pct))
    {
        return Err(invalid("quota_resume_pct must be between 0 and 100"));
    }
    if let Some(ref full_cfg) = params.config {
        validate_teamwork_config(full_cfg)?;
    }
    let has_any_change = params.config.is_some()
        || params.max_parallel.is_some()
        || params.stall_threshold_ms.is_some()
        || params.ask_timeout_ms.is_some()
        || params.quota_pause_pct.is_some()
        || params.quota_resume_pct.is_some()
        || params.verification_command.is_some()
        || params.clear_verification_command
        || params.auto_dispatch.is_some();
    if !has_any_change {
        return Err(invalid(
            "pass at least one config field (e.g. verification_command, max_parallel, auto_dispatch, or config)",
        ));
    }

    let hash = params_hash(&json!({
        "run": params.selector.run,
        "terminal": params.selector.terminal,
        "session_id": params.selector.session_id,
        "config": params.config,
        "max_parallel": params.max_parallel,
        "stall_threshold_ms": params.stall_threshold_ms,
        "ask_timeout_ms": params.ask_timeout_ms,
        "quota_pause_pct": params.quota_pause_pct,
        "quota_resume_pct": params.quota_resume_pct,
        "verification_command": params.verification_command,
        "clear_verification_command": params.clear_verification_command,
        "auto_dispatch": params.auto_dispatch,
    }));
    let method = orchestration::RUN_CONFIG;
    let principal = ctx.principal.clone();
    let (looked, looked_hash) = (request.clone(), hash.clone());
    let first = blocking(&ctx, move |store, _agents| {
        let Some(receipt) = earlier(store, &looked, method, &looked_hash)? else {
            return Ok(None);
        };
        require_receipt_scope(store, &principal, method, &receipt)?;
        run_answer(store, looked, &receipt, true, None, None).map(Some)
    })
    .await?;
    if let Some(repeated) = first {
        return Ok(repeated);
    }

    super::check_selector_place_scope(&ctx, &params.selector, method).await?;
    let principal = ctx.principal.clone();
    let mutation = blocking(&ctx, move |store, _agents| {
        let row = selected_run_row(store, &params.selector)?;
        require_run_scope(
            &principal,
            method,
            row.base_workspace_id.as_deref(),
            row.project_id.as_deref(),
        )?;
        let mut cfg = params
            .config
            .unwrap_or_else(|| super::parse_config(&row.config_json).unwrap_or_default());
        if let Some(max_parallel) = params.max_parallel {
            if max_parallel == 0 {
                return Err(invalid("max_parallel must be at least 1"));
            }
            cfg.max_parallel = max_parallel;
        }
        if let Some(stall) = params.stall_threshold_ms {
            cfg.stall_threshold_ms = stall;
        }
        if let Some(ask) = params.ask_timeout_ms {
            cfg.ask_timeout_ms = ask;
        }
        if let Some(pause_pct) = params.quota_pause_pct {
            cfg.quota_pause_pct = pause_pct;
        }
        if let Some(resume_pct) = params.quota_resume_pct {
            cfg.quota_resume_pct = resume_pct;
        }
        if params.clear_verification_command {
            cfg.verification_command = None;
        } else if let Some(cmd) = params.verification_command {
            let trimmed = cmd.trim();
            cfg.verification_command = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        }
        if let Some(auto_dispatch) = params.auto_dispatch {
            cfg.auto_dispatch = auto_dispatch;
        }
        validate_teamwork_config(&cfg)?;
        cfg.max_parallel = cfg.clamped_max_parallel();
        let config_json = serde_json::to_string(&cfg).unwrap_or_else(|_| "{}".to_owned());
        let change = OrchestrationChange::UpdateRunConfig {
            run_id: row.id,
            config_json,
        };
        let (receipt, repeated) = apply(store, &request, method, &hash, change)?;
        run_answer(store, request, &receipt, repeated, None, None)
    })
    .await?;

    if !mutation.repeated
        && let Some(ref run) = mutation.run
    {
        publish_run_changed(&ctx.state, &run.id);
    }
    Ok(mutation)
}

pub(super) async fn request_show(
    ctx: RequestCtx,
    params: RequestShowParams,
) -> Result<RequestReceipt, ErrorBody> {
    let principal = ctx.principal.clone();
    blocking(&ctx, move |store, _agents| {
        let receipt = store
            .orchestration_request(&params.request_id)
            .map_err(store_error)?;
        match receipt {
            Some(row) => {
                require_receipt_scope(store, &principal, orchestration::REQUEST_SHOW, &row)?;
                Ok(RequestReceipt {
                    request_id: row.request_id,
                    state: RequestState::Applied,
                    method: Some(row.method),
                    run_id: row.run_id,
                    subject_id: row.subject_id,
                    applied_at_ms: Some(row.created_at),
                })
            }
            None => Ok(RequestReceipt {
                request_id: params.request_id,
                state: RequestState::Unknown,
                method: None,
                run_id: None,
                subject_id: None,
                applied_at_ms: None,
            }),
        }
    })
    .await
}

pub(super) async fn reset(ctx: RequestCtx, params: ResetParams) -> Result<ResetResult, ErrorBody> {
    require_run_scope(&ctx.principal, orchestration::RESET, None, None)?;
    let request = request_id_of(params.request_id)?;
    let scope = match params.scope {
        ResetScope::All => OrchestrationResetScope::All,
        ResetScope::Tasks => OrchestrationResetScope::Tasks,
        ResetScope::Messages => OrchestrationResetScope::Messages,
        ResetScope::Unknown => return Err(invalid("scope must be one of: all, tasks, messages")),
    };
    let hash = params_hash(&json!({ "scope": params.scope }));
    blocking(&ctx, move |store, _agents| {
        let change = OrchestrationChange::Reset(scope);
        let (receipt, repeated) = apply(store, &request, orchestration::RESET, &hash, change)?;
        let detail: Value = serde_json::from_str(&receipt.detail).unwrap_or(Value::Null);
        let count = |name: &str| detail[name].as_u64().unwrap_or(0);
        let scope = serde_json::from_value(detail["scope"].clone()).unwrap_or(params.scope);
        Ok(ResetResult {
            request_id: request,
            repeated,
            scope,
            cleared: ResetCounts {
                runs: count("runs"),
                tasks: count("tasks"),
                messages: count("messages"),
            },
        })
    })
    .await
}
