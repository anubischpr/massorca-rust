//! Orchestration Runs (`orchestration.*`, capability `orchestration/1`, CLI-12, decision 0190): Runs, their tasks, the
//! coordinator terminals or sessions bound to them, and the request receipts that resolve a lost mutation response.
//! Apart from the Bot Teams Board (`task.*`, decision 0072): no Board row is read or written here.

pub(super) mod commands;

use std::sync::Arc;

use massorca_core_store::{
    OrchestrationChange, OrchestrationOutcome, OrchestrationRequestRow, OrchestrationResetScope,
    OrchestrationRunRow, OrchestrationTaskRow, Store, new_id, now_ms,
};
use massorca_protocol::methods::orchestration::{
    self, MAX_BODY_LEN, MAX_REQUEST_ID_LEN, MAX_TITLE_LEN, OrchestrationRun, RequestReceipt,
    RequestShowParams, RequestState, ResetCounts, ResetParams, ResetResult, ResetScope,
    RunCreateParams, RunCurrentParams, RunDetails, RunList, RunMutation, RunRef, RunSelector,
    RunTask, RunTaskCreateParams, RunTaskList, RunTaskListParams, RunTaskMutation, RunTaskStatus,
    RunTaskUpdateParams, RunUseParams,
};
use massorca_protocol::{ErrorBody, capabilities, codes};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::NoParams;
use crate::features::teams::{blocking, invalid, optional_text, store_error};
use crate::owner::Owner;
use crate::permission::{Permission, Principal, require_run_scope};
use crate::registry::RegistrationHandle;

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    let methods = &registries.methods;
    let cap = capabilities::ORCHESTRATION;
    let (read, write) = (Permission::Read, Permission::Workspace);
    Ok(vec![
        registries.capabilities.register(cap, Owner::Core)?,
        methods.register(
            Owner::Core,
            orchestration::RUN_CREATE,
            cap,
            write,
            run_create,
        )?,
        methods.register(Owner::Core, orchestration::RUN_USE, cap, write, run_use)?,
        methods.register(
            Owner::Core,
            orchestration::RUN_CURRENT,
            cap,
            read,
            run_current,
        )?,
        methods.register(Owner::Core, orchestration::RUN_LIST, cap, read, run_list)?,
        methods.register(Owner::Core, orchestration::RUN_SHOW, cap, read, run_show)?,
        methods.register(
            Owner::Core,
            orchestration::TASK_CREATE,
            cap,
            write,
            task_create,
        )?,
        methods.register(Owner::Core, orchestration::TASK_LIST, cap, read, task_list)?,
        methods.register(
            Owner::Core,
            orchestration::TASK_UPDATE,
            cap,
            write,
            task_update,
        )?,
        methods.register(
            Owner::Core,
            orchestration::REQUEST_SHOW,
            cap,
            read,
            request_show,
        )?,
        methods.register(Owner::Core, orchestration::RESET, cap, write, reset)?,
    ])
}

/// The caller's request id, or a fresh one; a blank or overlong id is refused.
fn request_id_of(request_id: Option<String>) -> Result<String, ErrorBody> {
    match request_id {
        Some(id) if id.trim().is_empty() => Err(invalid("request id must not be empty")),
        Some(id) => capped(id, MAX_REQUEST_ID_LEN, "request id"),
        None => Ok(new_id()),
    }
}

fn capped(text: String, max: usize, what: &str) -> Result<String, ErrorBody> {
    if text.chars().count() > max {
        return Err(invalid(format!("{what} is longer than {max} characters")));
    }
    Ok(text)
}

/// Looks up `terminal` on this host and returns its `(terminal_id, workspace_id)`.
async fn lookup_terminal(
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
fn binding_scope(
    principal: &Principal,
    method: &str,
    workspace: &str,
    project: Option<&str>,
) -> Result<(), ErrorBody> {
    require_run_scope(principal, method, Some(workspace), project)
}

/// Enforces `require_run_scope` on a receipt's `run_id` for `Principal::Run`. Refuses host-wide (`run_id: None`) or
/// missing/deleted runs fail-closed.
fn require_receipt_scope(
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
fn params_hash(params: &Value) -> String {
    let digest = Sha256::digest(params.to_string().as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// One request id names one mutation: its receipt must carry the same method and parameters.
fn same_request(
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

/// The receipt of an earlier call with this id, checked to be the same request; `None` for a new request. It is read
/// before anything else, so a retry answers even when what the first call checked has gone since.
fn earlier(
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
fn apply(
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
    }
}

/// A run mutation's answer: the Run as it is now, or none when a reset removed it.
fn run_answer(
    store: &Store,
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

/// A task mutation's answer: the task as it is now, or none when a reset removed it.
fn task_answer(
    store: &Store,
    request: String,
    receipt: &OrchestrationRequestRow,
    repeated: bool,
) -> Result<RunTaskMutation, ErrorBody> {
    let task = store
        .orchestration_task(receipt.subject_id.as_deref().unwrap_or_default())
        .map_err(store_error)?
        .map(task_view);
    Ok(RunTaskMutation {
        request_id: request,
        repeated,
        record_gone: task.is_none(),
        task,
    })
}

/// The terminal a run create or run use bound, kept in its receipt.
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

fn run_not_found(run: &str) -> ErrorBody {
    ErrorBody::new(
        codes::ORCHESTRATION_RUN_NOT_FOUND,
        format!("no orchestration run `{run}`"),
    )
}

fn task_not_found(task: &str) -> ErrorBody {
    ErrorBody::new(
        codes::ORCHESTRATION_TASK_NOT_FOUND,
        format!("no orchestration task `{task}`"),
    )
}

fn run_view(row: OrchestrationRunRow) -> OrchestrationRun {
    OrchestrationRun {
        id: row.id,
        title: row.title,
        project_id: row.project_id,
        base_workspace_id: row.base_workspace_id,
        created_at_ms: row.created_at,
    }
}

fn task_view(row: OrchestrationTaskRow) -> RunTask {
    RunTask {
        id: row.id,
        run_id: row.run_id,
        title: row.title,
        body: row.body,
        status: RunTaskStatus::parse(&row.status),
        created_at_ms: row.created_at,
        updated_at_ms: row.updated_at,
    }
}

fn stored_run_row(store: &Store, run: &str) -> Result<OrchestrationRunRow, ErrorBody> {
    store
        .orchestration_run(run)
        .map_err(store_error)?
        .ok_or_else(|| run_not_found(run))
}

/// The Run a selector names: `run` by id, else the Run `terminal` or `session_id` is bound to.
fn selected_run_row(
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

/// A status a caller may set: one of the six, never a newer peer's word this build does not know.
fn settable(status: RunTaskStatus) -> Result<RunTaskStatus, ErrorBody> {
    if status == RunTaskStatus::Unknown {
        let words: Vec<&str> = RunTaskStatus::ALL.iter().map(|s| s.as_str()).collect();
        return Err(invalid(format!(
            "status must be one of: {}",
            words.join(", ")
        )));
    }
    Ok(status)
}

fn workspace_project(store: &Store, workspace_id: &str) -> Result<Option<String>, ErrorBody> {
    Ok(store
        .get_workspace(workspace_id)
        .map_err(store_error)?
        .map(|workspace| workspace.project_id))
}

async fn run_create(ctx: RequestCtx, params: RunCreateParams) -> Result<RunMutation, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let title = optional_text(params.title).unwrap_or_default();
    let title = capped(title, MAX_TITLE_LEN, "title")?;
    let project_param = optional_text(params.project);
    let workspace_param = optional_text(params.workspace);
    let session_param = optional_text(params.session_id);

    // The binding is who calls, not what is asked: a retry from elsewhere is the same request.
    let mut hash_obj = serde_json::Map::from_iter([("title".to_owned(), json!(title))]);
    if let Some(project) = &project_param {
        hash_obj.insert("project".to_owned(), json!(project));
    }
    if let Some(workspace) = &workspace_param {
        hash_obj.insert("workspace".to_owned(), json!(workspace));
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
    blocking(&ctx, move |store, _agents| {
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

        let now = now_ms();
        let run = OrchestrationRunRow {
            id: new_id(),
            title,
            project_id: resolved_project,
            base_workspace_id,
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
    .await
}

async fn run_use(ctx: RequestCtx, params: RunUseParams) -> Result<RunMutation, ErrorBody> {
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
    blocking(&ctx, move |store, _agents| {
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
    .await
}

async fn run_current(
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
                let Ok(session) = host_agents.show(sess_sel) else {
                    return Err(require_run_scope(&principal, method, None, None).unwrap_err());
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

async fn run_list(ctx: RequestCtx, _params: NoParams) -> Result<RunList, ErrorBody> {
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

async fn run_show(ctx: RequestCtx, params: RunRef) -> Result<RunDetails, ErrorBody> {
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
        Ok(RunDetails {
            run,
            tasks: tasks.into_iter().map(task_view).collect(),
            terminals,
        })
    })
    .await
}

async fn check_selector_place_scope(
    ctx: &RequestCtx,
    selector: &RunSelector,
    method: &str,
) -> Result<(), ErrorBody> {
    if ctx.principal.run().is_none() || optional_text(selector.run.clone()).is_some() {
        return Ok(());
    }
    let term_ws = if let Some(terminal) = optional_text(selector.terminal.clone()) {
        match ctx.state.terminals.get_async(&terminal).await {
            Ok(info) => Some(info.workspace_id),
            Err(_) => {
                require_run_scope(&ctx.principal, method, None, None)?;
                None
            }
        }
    } else {
        None
    };
    let sess_sel = optional_text(selector.session_id.clone());
    let principal = ctx.principal.clone();
    let host_agents = ctx.state.agents.clone();
    let method = method.to_owned();
    blocking(ctx, move |store, _agents| {
        if let Some(ws_id) = term_ws {
            let proj = workspace_project(store, &ws_id)?;
            require_run_scope(&principal, &method, Some(&ws_id), proj.as_deref())?;
        }
        if let Some(ref sel) = sess_sel {
            let Ok(session) = host_agents.show(sel) else {
                return Err(require_run_scope(&principal, &method, None, None).unwrap_err());
            };
            let proj = workspace_project(store, &session.workspace_id)?;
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
}

async fn task_create(
    ctx: RequestCtx,
    params: RunTaskCreateParams,
) -> Result<RunTaskMutation, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let Some(title) = optional_text(Some(params.title)) else {
        return Err(invalid("title must not be empty"));
    };
    let title = capped(title, MAX_TITLE_LEN, "title")?;
    let body = capped(params.body.unwrap_or_default(), MAX_BODY_LEN, "body")?;
    let selector = params.selector;
    let hash = if selector.session_id.is_none() {
        params_hash(&json!({
            "run": selector.run,
            "terminal": selector.terminal,
            "title": title,
            "body": body,
        }))
    } else {
        params_hash(&json!({
            "run": selector.run,
            "terminal": selector.terminal,
            "session_id": selector.session_id,
            "title": title,
            "body": body,
        }))
    };
    let method = orchestration::TASK_CREATE;
    let principal = ctx.principal.clone();
    let (looked, looked_hash) = (request.clone(), hash.clone());
    let first = blocking(&ctx, move |store, _agents| {
        let Some(receipt) = earlier(store, &looked, method, &looked_hash)? else {
            return Ok(None);
        };
        require_receipt_scope(store, &principal, method, &receipt)?;
        task_answer(store, looked, &receipt, true).map(Some)
    })
    .await?;
    if let Some(repeated) = first {
        return Ok(repeated);
    }

    check_selector_place_scope(&ctx, &selector, method).await?;
    let principal = ctx.principal.clone();
    blocking(&ctx, move |store, _agents| {
        let run = selected_run_row(store, &selector)?;
        require_run_scope(
            &principal,
            method,
            run.base_workspace_id.as_deref(),
            run.project_id.as_deref(),
        )?;
        let now = now_ms();
        let change = OrchestrationChange::CreateTask(OrchestrationTaskRow {
            id: new_id(),
            run_id: run.id,
            title,
            body,
            status: RunTaskStatus::Pending.as_str().to_owned(),
            created_at: now,
            updated_at: now,
        });
        let (receipt, repeated) = apply(store, &request, method, &hash, change)?;
        task_answer(store, request, &receipt, repeated)
    })
    .await
}

async fn task_list(ctx: RequestCtx, params: RunTaskListParams) -> Result<RunTaskList, ErrorBody> {
    let status = params.status.map(settable).transpose()?;
    let method = orchestration::TASK_LIST;
    check_selector_place_scope(&ctx, &params.selector, method).await?;
    let principal = ctx.principal.clone();
    blocking(&ctx, move |store, _agents| {
        let row = selected_run_row(store, &params.selector)?;
        require_run_scope(
            &principal,
            method,
            row.base_workspace_id.as_deref(),
            row.project_id.as_deref(),
        )?;
        let run = run_view(row);
        let tasks = store
            .orchestration_tasks(&run.id, status.map(RunTaskStatus::as_str))
            .map_err(store_error)?;
        Ok(RunTaskList {
            run,
            tasks: tasks.into_iter().map(task_view).collect(),
        })
    })
    .await
}

async fn task_update(
    ctx: RequestCtx,
    params: RunTaskUpdateParams,
) -> Result<RunTaskMutation, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let status = settable(params.status)?;
    let hash = params_hash(&json!({ "task": params.task, "status": status.as_str() }));
    let method = orchestration::TASK_UPDATE;
    let principal = ctx.principal.clone();
    blocking(&ctx, move |store, _agents| {
        if let Some(receipt) = earlier(store, &request, method, &hash)? {
            require_receipt_scope(store, &principal, method, &receipt)?;
            return task_answer(store, request, &receipt, true);
        }
        let task = store
            .orchestration_task(&params.task)
            .map_err(store_error)?
            .ok_or_else(|| task_not_found(&params.task))?;
        let run = stored_run_row(store, &task.run_id)?;
        require_run_scope(
            &principal,
            method,
            run.base_workspace_id.as_deref(),
            run.project_id.as_deref(),
        )?;
        let change = OrchestrationChange::UpdateTaskStatus {
            task_id: params.task,
            status: status.as_str().to_owned(),
        };
        let (receipt, repeated) = apply(store, &request, method, &hash, change)?;
        task_answer(store, request, &receipt, repeated)
    })
    .await
}

async fn request_show(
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

async fn reset(ctx: RequestCtx, params: ResetParams) -> Result<ResetResult, ErrorBody> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permission::tests::run_principal;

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
