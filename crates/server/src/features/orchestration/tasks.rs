use massorca_core_store::{
    OrchestrationChange, OrchestrationRequestRow, OrchestrationTaskRow, Store, new_id, now_ms,
};
use massorca_protocol::ErrorBody;
use massorca_protocol::methods::orchestration::{
    self, CIRCUIT_BREAK_FAILURES, MAX_BODY_LEN, MAX_TITLE_LEN, OrchestrationRole,
    RunTaskCreateParams, RunTaskList, RunTaskListParams, RunTaskMutation, RunTaskStatus,
    RunTaskUpdateParams,
};
use serde_json::json;

use crate::context::RequestCtx;
use crate::features::teams::{blocking, invalid, optional_text, store_error};
use crate::permission::require_run_scope;

use super::{
    apply, capped, check_selector_place_scope, earlier, params_hash, publish_run_changed,
    request_id_of, require_receipt_scope, run_view, selected_run_row, stored_run_row,
    task_not_found, task_view,
};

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

fn settable_role(role: OrchestrationRole) -> Result<OrchestrationRole, ErrorBody> {
    if role == OrchestrationRole::Unknown {
        let words: Vec<&str> = OrchestrationRole::ALL.iter().map(|r| r.as_str()).collect();
        return Err(invalid(format!(
            "role must be one of: {}",
            words.join(", ")
        )));
    }
    Ok(role)
}

pub(super) async fn task_create(
    ctx: RequestCtx,
    params: RunTaskCreateParams,
) -> Result<RunTaskMutation, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let Some(title) = optional_text(Some(params.title)) else {
        return Err(invalid("title must not be empty"));
    };
    let title = capped(title, MAX_TITLE_LEN, "title")?;
    let body = capped(params.body.unwrap_or_default(), MAX_BODY_LEN, "body")?;
    let milestone_id = optional_text(params.milestone_id);
    let role = params
        .role
        .map(settable_role)
        .transpose()?
        .unwrap_or(OrchestrationRole::Worker);
    let max_attempts = params.max_attempts.unwrap_or(CIRCUIT_BREAK_FAILURES).max(1);
    let priority = params.priority.unwrap_or(0);
    let depends_on = params.depends_on;
    let owned_paths = super::dispatch::normalize_owned_paths(&params.owned_paths)?;

    let selector = params.selector;
    let mut hash_obj = serde_json::Map::from_iter([
        ("run".to_owned(), json!(selector.run)),
        ("terminal".to_owned(), json!(selector.terminal)),
        ("title".to_owned(), json!(title)),
        ("body".to_owned(), json!(body)),
    ]);
    if let Some(ref sid) = selector.session_id {
        hash_obj.insert("session_id".to_owned(), json!(sid));
    }
    if let Some(ref mid) = milestone_id {
        hash_obj.insert("milestone_id".to_owned(), json!(mid));
    }
    if params.role.is_some() {
        hash_obj.insert("role".to_owned(), json!(role.as_str()));
    }
    if !depends_on.is_empty() {
        hash_obj.insert("depends_on".to_owned(), json!(depends_on));
    }
    if !owned_paths.is_empty() {
        hash_obj.insert("owned_paths".to_owned(), json!(owned_paths));
    }
    if params.max_attempts.is_some() {
        hash_obj.insert("max_attempts".to_owned(), json!(max_attempts));
    }
    if params.priority.is_some() {
        hash_obj.insert("priority".to_owned(), json!(priority));
    }
    let hash = params_hash(&serde_json::Value::Object(hash_obj));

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
    let mutation = blocking(&ctx, move |store, _agents| {
        let run = selected_run_row(store, &selector)?;
        require_run_scope(
            &principal,
            method,
            run.base_workspace_id.as_deref(),
            run.project_id.as_deref(),
        )?;
        let now = now_ms();
        let initial_status = if depends_on.is_empty() && run.mode == "teamwork" {
            RunTaskStatus::Ready
        } else {
            RunTaskStatus::Pending
        };
        let row = OrchestrationTaskRow {
            id: new_id(),
            run_id: run.id,
            milestone_id,
            role: role.as_str().to_owned(),
            title,
            body,
            status: initial_status.as_str().to_owned(),
            depends_on_json: serde_json::to_string(&depends_on).unwrap_or_else(|_| "[]".to_owned()),
            owned_paths_json: serde_json::to_string(&owned_paths)
                .unwrap_or_else(|_| "[]".to_owned()),
            attempt_count: 0,
            max_attempts: i64::from(max_attempts),
            circuit_broken: false,
            priority: i64::from(priority),
            created_at: now,
            updated_at: now,
        };
        let (receipt, repeated) = apply(
            store,
            &request,
            method,
            &hash,
            OrchestrationChange::CreateTask(row),
        )?;
        task_answer(store, request, &receipt, repeated)
    })
    .await?;

    if !mutation.repeated
        && let Some(ref task) = mutation.task
    {
        publish_run_changed(&ctx.state, &task.run_id);
    }
    Ok(mutation)
}

pub(super) async fn task_list(
    ctx: RequestCtx,
    params: RunTaskListParams,
) -> Result<RunTaskList, ErrorBody> {
    let status = params.status.map(settable).transpose()?;
    let milestone_id = optional_text(params.milestone_id);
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
        let tasks = if milestone_id.is_some() {
            store.orchestration_tasks_filtered(
                &run.id,
                status.map(RunTaskStatus::as_str),
                milestone_id.as_deref(),
            )
        } else {
            store.orchestration_tasks(&run.id, status.map(RunTaskStatus::as_str))
        }
        .map_err(store_error)?;
        Ok(RunTaskList {
            run,
            tasks: tasks.into_iter().map(task_view).collect(),
        })
    })
    .await
}

pub(super) async fn task_update(
    ctx: RequestCtx,
    params: RunTaskUpdateParams,
) -> Result<RunTaskMutation, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let status = settable(params.status)?;
    let hash = params_hash(&json!({ "task": params.task, "status": status.as_str() }));
    let method = orchestration::TASK_UPDATE;
    let principal = ctx.principal.clone();
    let mutation = blocking(&ctx, move |store, _agents| {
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
    .await?;

    if !mutation.repeated
        && let Some(ref task) = mutation.task
    {
        publish_run_changed(&ctx.state, &task.run_id);
    }
    Ok(mutation)
}
