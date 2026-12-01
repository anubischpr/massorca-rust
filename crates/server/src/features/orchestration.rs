//! Orchestration Runs (`orchestration.*`, capability `orchestration/1`, CLI-12, decision 0190): Runs, their tasks, the
//! coordinator terminals bound to them, and the request receipts that resolve a lost mutation response. Apart from the
//! Bot Teams Board (`task.*`, decision 0072): no Board row is read or written here.

pub(super) mod commands;
mod messages;
mod run_scope;

use run_scope::{require_run_bind, terminal_place};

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
    let mut handles = vec![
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
    ];
    handles.extend(messages::register(registries)?);
    Ok(handles)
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

/// A terminal the host knows, live or exited; a coordinator binds the terminal it runs in. An agent run binds only a
/// terminal of its own project (decision 0191).
fn known_terminal(
    ctx: &RequestCtx,
    terminal: Option<String>,
    method: &str,
) -> Result<Option<String>, ErrorBody> {
    let Some(terminal) = optional_text(terminal) else {
        return Ok(None);
    };
    let Ok(info) = ctx.state.terminals.get(&terminal) else {
        return Err(ErrorBody::new(
            codes::ORCHESTRATION_TERMINAL_UNKNOWN,
            format!("no terminal `{terminal}` on this host"),
        ));
    };
    if ctx.principal.run().is_some() {
        let project = ctx
            .state
            .store
            .get_workspace(&info.workspace_id)
            .map_err(store_error)?
            .map(|workspace| workspace.project_id);
        binding_scope(
            &ctx.principal,
            method,
            &info.workspace_id,
            project.as_deref(),
        )?;
    }
    Ok(Some(terminal))
}

/// Whether `principal` may bind a terminal of `workspace` to a Run: an agent run only one in its scope.
fn binding_scope(
    principal: &Principal,
    method: &str,
    workspace: &str,
    project: Option<&str>,
) -> Result<(), ErrorBody> {
    require_run_scope(principal, method, Some(workspace), project)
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
        OrchestrationOutcome::MessageNotFound(message) => Err(message_not_found(&message)),
    }
}

/// A run mutation's answer: the Run as it is now, or none when a reset removed it.
fn run_answer(
    store: &Store,
    request: String,
    receipt: &OrchestrationRequestRow,
    repeated: bool,
    terminal: Option<String>,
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

/// The terminal a run create bound, kept in its receipt.
fn bound_terminal(receipt: &OrchestrationRequestRow) -> Option<String> {
    Some(receipt.detail.clone()).filter(|bound| !bound.is_empty())
}

fn run_not_found(run: &str) -> ErrorBody {
    ErrorBody::new(
        codes::ORCHESTRATION_RUN_NOT_FOUND,
        format!("no orchestration run `{run}`"),
    )
}

fn message_not_found(message: &str) -> ErrorBody {
    ErrorBody::new(
        codes::ORCHESTRATION_MESSAGE_UNKNOWN,
        format!("no message `{message}` in this Run that you may read or answer"),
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

fn stored_run(store: &Store, run: &str) -> Result<OrchestrationRun, ErrorBody> {
    store
        .orchestration_run(run)
        .map_err(store_error)?
        .map(run_view)
        .ok_or_else(|| run_not_found(run))
}

/// The Run a selector names: `run` by id, else the Run `terminal` is bound to.
fn selected_run(store: &Store, selector: &RunSelector) -> Result<OrchestrationRun, ErrorBody> {
    if let Some(run) = optional_text(selector.run.clone()) {
        return stored_run(store, &run);
    }
    let Some(terminal) = optional_text(selector.terminal.clone()) else {
        return Err(ErrorBody::new(
            codes::ORCHESTRATION_NOT_BOUND,
            "no run named: pass a run id, or call from a terminal bound to a run",
        ));
    };
    store
        .orchestration_bound_run(&terminal)
        .map_err(store_error)?
        .map(run_view)
        .ok_or_else(|| {
            ErrorBody::new(
                codes::ORCHESTRATION_NOT_BOUND,
                format!("terminal `{terminal}` is bound to no orchestration run"),
            )
        })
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

async fn run_create(ctx: RequestCtx, params: RunCreateParams) -> Result<RunMutation, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let title = optional_text(params.title).unwrap_or_default();
    let title = capped(title, MAX_TITLE_LEN, "title")?;
    // The binding is who calls, not what is asked: a retry from elsewhere is the same request.
    let hash = params_hash(&json!({ "title": title }));
    let method = orchestration::RUN_CREATE;
    let (looked, looked_hash) = (request.clone(), hash.clone());
    let (principal, terminals) = (ctx.principal.clone(), ctx.state.terminals.clone());
    let named = optional_text(params.terminal.clone());
    let first = blocking(&ctx, move |store, _agents| {
        // An agent run's binding is checked before a replay answers (decision 0194, S1).
        require_run_bind(
            &principal,
            store,
            |terminal| terminal_place(store, &terminals, terminal),
            method,
            None,
            named.as_deref(),
        )?;
        let Some(receipt) = earlier(store, &looked, method, &looked_hash)? else {
            return Ok(None);
        };
        let terminal = bound_terminal(&receipt);
        run_answer(store, looked, &receipt, true, terminal).map(Some)
    })
    .await?;
    if let Some(repeated) = first {
        return Ok(repeated);
    }
    let terminal = known_terminal(&ctx, params.terminal, method)?;
    blocking(&ctx, move |store, _agents| {
        let now = now_ms();
        let run = OrchestrationRunRow {
            id: new_id(),
            title,
            created_at: now,
        };
        let change = OrchestrationChange::CreateRun { run, terminal };
        let (receipt, repeated) = apply(store, &request, method, &hash, change)?;
        let terminal = bound_terminal(&receipt);
        run_answer(store, request, &receipt, repeated, terminal)
    })
    .await
}

async fn run_use(ctx: RequestCtx, params: RunUseParams) -> Result<RunMutation, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let Some(terminal) = optional_text(Some(params.terminal)) else {
        return Err(invalid("terminal must not be empty"));
    };
    let hash = params_hash(&json!({ "run": params.run, "terminal": terminal }));
    let method = orchestration::RUN_USE;
    let (looked, looked_hash) = (request.clone(), hash.clone());
    let (principal, terminals) = (ctx.principal.clone(), ctx.state.terminals.clone());
    let (named_run, named_terminal) = (params.run.clone(), terminal.clone());
    let first = blocking(&ctx, move |store, _agents| {
        // An agent run's binding is checked before a replay answers (decision 0194, S1).
        if principal.run().is_some() {
            let target = stored_run(store, &named_run)?.id;
            require_run_bind(
                &principal,
                store,
                |place| terminal_place(store, &terminals, place),
                method,
                Some(&target),
                Some(&named_terminal),
            )?;
        }
        let Some(receipt) = earlier(store, &looked, method, &looked_hash)? else {
            return Ok(None);
        };
        let terminal = receipt.subject_id.clone();
        run_answer(store, looked, &receipt, true, terminal).map(Some)
    })
    .await?;
    if let Some(repeated) = first {
        return Ok(repeated);
    }
    let terminal = known_terminal(&ctx, Some(terminal), method)?.unwrap_or_default();
    blocking(&ctx, move |store, _agents| {
        let change = OrchestrationChange::UseRun {
            run_id: params.run,
            terminal,
        };
        let (receipt, repeated) = apply(store, &request, method, &hash, change)?;
        let terminal = receipt.subject_id.clone();
        run_answer(store, request, &receipt, repeated, terminal)
    })
    .await
}

async fn run_current(
    ctx: RequestCtx,
    params: RunCurrentParams,
) -> Result<OrchestrationRun, ErrorBody> {
    blocking(&ctx, move |store, _agents| {
        let selector = RunSelector {
            run: None,
            terminal: Some(params.terminal),
        };
        selected_run(store, &selector)
    })
    .await
}

async fn run_list(ctx: RequestCtx, _params: NoParams) -> Result<RunList, ErrorBody> {
    blocking(&ctx, |store, _agents| {
        let runs = store.orchestration_runs().map_err(store_error)?;
        Ok(RunList {
            runs: runs.into_iter().map(run_view).collect(),
        })
    })
    .await
}

async fn run_show(ctx: RequestCtx, params: RunRef) -> Result<RunDetails, ErrorBody> {
    blocking(&ctx, move |store, _agents| {
        let run = stored_run(store, &params.run)?;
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
    let hash = params_hash(&json!({
        "run": selector.run,
        "terminal": selector.terminal,
        "title": title,
        "body": body,
    }));
    let method = orchestration::TASK_CREATE;
    blocking(&ctx, move |store, _agents| {
        if let Some(receipt) = earlier(store, &request, method, &hash)? {
            return task_answer(store, request, &receipt, true);
        }
        let run = selected_run(store, &selector)?;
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
    blocking(&ctx, move |store, _agents| {
        let run = selected_run(store, &params.selector)?;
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
    blocking(&ctx, move |store, _agents| {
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
    blocking(&ctx, move |store, _agents| {
        let receipt = store
            .orchestration_request(&params.request_id)
            .map_err(store_error)?;
        Ok(match receipt {
            Some(row) => RequestReceipt {
                request_id: row.request_id,
                state: RequestState::Applied,
                method: Some(row.method),
                run_id: row.run_id,
                subject_id: row.subject_id,
                applied_at_ms: Some(row.created_at),
            },
            None => RequestReceipt {
                request_id: params.request_id,
                state: RequestState::Unknown,
                method: None,
                run_id: None,
                subject_id: None,
                applied_at_ms: None,
            },
        })
    })
    .await
}

async fn reset(ctx: RequestCtx, params: ResetParams) -> Result<ResetResult, ErrorBody> {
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
