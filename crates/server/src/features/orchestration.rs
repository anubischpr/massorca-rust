//! Orchestration Runs (`orchestration.*`, capability `orchestration/1`, CLI-12, decision 0190): Runs, their tasks, the
//! coordinator terminals bound to them, and the request receipts that resolve a lost mutation response. Apart from the
//! Bot Teams Board (`task.*`, decision 0072): no Board row is read or written here.

use massorca_core_store::{
    OrchestrationChange, OrchestrationOutcome, OrchestrationRequestRow, OrchestrationResetScope,
    OrchestrationRunRow, OrchestrationTaskRow, Store, new_id, now_ms,
};
use massorca_protocol::methods::orchestration::{
    self, OrchestrationRun, RequestReceipt, RequestShowParams, RequestState, ResetCounts,
    ResetParams, ResetResult, ResetScope, RunCreateParams, RunCurrentParams, RunDetails, RunList,
    RunMutation, RunRef, RunSelector, RunTask, RunTaskCreateParams, RunTaskList, RunTaskListParams,
    RunTaskMutation, RunTaskStatus, RunTaskUpdateParams, RunUseParams,
};
use massorca_protocol::{ErrorBody, capabilities, codes};
use serde_json::{Value, json};

use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::NoParams;
use crate::features::teams::{blocking, invalid, optional_text, store_error};
use crate::owner::Owner;
use crate::permission::Permission;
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

/// The caller's request id, or a fresh one; a blank id is refused, as `workspace.create` refuses it.
fn request_id_of(request_id: Option<String>) -> Result<String, ErrorBody> {
    match request_id {
        Some(id) if id.trim().is_empty() => Err(invalid("request id must not be empty")),
        Some(id) => Ok(id),
        None => Ok(new_id()),
    }
}

/// A terminal the host knows, live or exited; a coordinator binds the terminal it runs in.
fn known_terminal(ctx: &RequestCtx, terminal: Option<String>) -> Result<Option<String>, ErrorBody> {
    let Some(terminal) = optional_text(terminal) else {
        return Ok(None);
    };
    if ctx.state.terminals.get(&terminal).is_err() {
        return Err(ErrorBody::new(
            codes::ORCHESTRATION_TERMINAL_UNKNOWN,
            format!("no terminal `{terminal}` on this host"),
        ));
    }
    Ok(Some(terminal))
}

/// Applies `change` once per request id. A repeated id of another method is refused, so one id names one mutation.
fn apply(
    store: &Store,
    request: &str,
    method: &str,
    change: OrchestrationChange,
) -> Result<(OrchestrationRequestRow, bool), ErrorBody> {
    match store
        .apply_orchestration_change(request, method, change, now_ms())
        .map_err(store_error)?
    {
        OrchestrationOutcome::Applied(receipt) => Ok((receipt, false)),
        OrchestrationOutcome::Repeated(receipt) if receipt.method == method => Ok((receipt, true)),
        OrchestrationOutcome::Repeated(receipt) => Err(ErrorBody {
            data: Some(json!({ "method": receipt.method })),
            ..ErrorBody::new(
                codes::ORCHESTRATION_REQUEST_REUSED,
                format!("request id `{request}` was used by {}", receipt.method),
            )
        }),
        OrchestrationOutcome::RunNotFound(run) => Err(run_not_found(&run)),
        OrchestrationOutcome::TaskNotFound(task) => Err(task_not_found(&task)),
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

fn stored_task(store: &Store, task: &str) -> Result<RunTask, ErrorBody> {
    store
        .orchestration_task(task)
        .map_err(store_error)?
        .map(task_view)
        .ok_or_else(|| task_not_found(task))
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
    let terminal = known_terminal(&ctx, params.terminal)?;
    let title = optional_text(params.title).unwrap_or_default();
    blocking(&ctx, move |store, _agents| {
        let id = new_id();
        let now = now_ms();
        let change = OrchestrationChange::CreateRun {
            run: OrchestrationRunRow {
                id,
                title,
                created_at: now,
            },
            terminal: terminal.clone(),
        };
        let (receipt, repeated) = apply(store, &request, orchestration::RUN_CREATE, change)?;
        let run = stored_run(store, receipt.subject_id.as_deref().unwrap_or_default())?;
        Ok(RunMutation {
            request_id: request,
            repeated,
            run,
            terminal,
        })
    })
    .await
}

async fn run_use(ctx: RequestCtx, params: RunUseParams) -> Result<RunMutation, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let Some(terminal) = known_terminal(&ctx, Some(params.terminal))? else {
        return Err(invalid("terminal must not be empty"));
    };
    blocking(&ctx, move |store, _agents| {
        let change = OrchestrationChange::UseRun {
            run_id: params.run,
            terminal,
        };
        let (receipt, repeated) = apply(store, &request, orchestration::RUN_USE, change)?;
        let run = stored_run(store, receipt.run_id.as_deref().unwrap_or_default())?;
        Ok(RunMutation {
            request_id: request,
            repeated,
            run,
            terminal: receipt.subject_id,
        })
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
    blocking(&ctx, move |store, _agents| {
        let run = selected_run(store, &params.selector)?;
        let now = now_ms();
        let change = OrchestrationChange::CreateTask(OrchestrationTaskRow {
            id: new_id(),
            run_id: run.id,
            title,
            body: params.body.unwrap_or_default(),
            status: RunTaskStatus::Pending.as_str().to_owned(),
            created_at: now,
            updated_at: now,
        });
        let (receipt, repeated) = apply(store, &request, orchestration::TASK_CREATE, change)?;
        let task = stored_task(store, receipt.subject_id.as_deref().unwrap_or_default())?;
        Ok(RunTaskMutation {
            request_id: request,
            repeated,
            task,
        })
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
    blocking(&ctx, move |store, _agents| {
        let change = OrchestrationChange::UpdateTaskStatus {
            task_id: params.task,
            status: status.as_str().to_owned(),
        };
        let (receipt, repeated) = apply(store, &request, orchestration::TASK_UPDATE, change)?;
        let task = stored_task(store, receipt.subject_id.as_deref().unwrap_or_default())?;
        Ok(RunTaskMutation {
            request_id: request,
            repeated,
            task,
        })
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
    blocking(&ctx, move |store, _agents| {
        let change = OrchestrationChange::Reset(scope);
        let (receipt, repeated) = apply(store, &request, orchestration::RESET, change)?;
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
