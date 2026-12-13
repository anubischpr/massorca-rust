use massorca_core_store::{
    OrchestrationChange, OrchestrationMilestoneRow, OrchestrationRequestRow, Store, new_id, now_ms,
};
use massorca_protocol::ErrorBody;
use massorca_protocol::methods::orchestration::{
    self, MAX_BODY_LEN, MAX_TITLE_LEN, MilestoneCreateParams, MilestoneList, MilestoneListParams,
    MilestoneMutation, MilestoneStatus, MilestoneUpdateParams,
};
use serde_json::json;

use crate::context::RequestCtx;
use crate::features::teams::{blocking, invalid, optional_text, store_error};
use crate::permission::require_run_scope;

use super::{
    apply, capped, check_selector_place_scope, earlier, milestone_not_found, milestone_view,
    params_hash, publish_run_changed, request_id_of, require_receipt_scope, run_view,
    selected_run_row, stored_run_row,
};

fn milestone_answer(
    store: &Store,
    request: String,
    receipt: &OrchestrationRequestRow,
    repeated: bool,
) -> Result<MilestoneMutation, ErrorBody> {
    let milestone = store
        .orchestration_milestone(receipt.subject_id.as_deref().unwrap_or_default())
        .map_err(store_error)?
        .map(milestone_view);
    Ok(MilestoneMutation {
        request_id: request,
        repeated,
        record_gone: milestone.is_none(),
        milestone,
    })
}

fn settable_milestone_status(status: MilestoneStatus) -> Result<MilestoneStatus, ErrorBody> {
    if status == MilestoneStatus::Unknown {
        let words: Vec<&str> = MilestoneStatus::ALL.iter().map(|s| s.as_str()).collect();
        return Err(invalid(format!(
            "milestone status must be one of: {}",
            words.join(", ")
        )));
    }
    Ok(status)
}

pub(super) async fn milestone_create(
    ctx: RequestCtx,
    params: MilestoneCreateParams,
) -> Result<MilestoneMutation, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let Some(title) = optional_text(Some(params.title)) else {
        return Err(invalid("title must not be empty"));
    };
    let title = capped(title, MAX_TITLE_LEN, "title")?;
    let goal = capped(params.goal.unwrap_or_default(), MAX_BODY_LEN, "goal")?;
    let selector = params.selector;
    let hash = params_hash(&json!({
        "run": selector.run,
        "terminal": selector.terminal,
        "session_id": selector.session_id,
        "title": title,
        "goal": goal,
        "seq": params.seq,
    }));
    let method = orchestration::MILESTONE_CREATE;
    let principal = ctx.principal.clone();
    let (looked, looked_hash) = (request.clone(), hash.clone());
    let first = blocking(&ctx, move |store, _agents| {
        let Some(receipt) = earlier(store, &looked, method, &looked_hash)? else {
            return Ok(None);
        };
        require_receipt_scope(store, &principal, method, &receipt)?;
        milestone_answer(store, looked, &receipt, true).map(Some)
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
        let row = OrchestrationMilestoneRow {
            id: new_id(),
            run_id: run.id,
            seq: params.seq.map(i64::from).unwrap_or(0),
            title,
            goal,
            status: MilestoneStatus::Pending.as_str().to_owned(),
            checkpoint_ref: None,
            created_at: now,
            updated_at: now,
        };
        let (receipt, repeated) = apply(
            store,
            &request,
            method,
            &hash,
            OrchestrationChange::CreateMilestone(row),
        )?;
        milestone_answer(store, request, &receipt, repeated)
    })
    .await?;

    if !mutation.repeated
        && let Some(ref milestone) = mutation.milestone
    {
        publish_run_changed(&ctx.state, &milestone.run_id);
    }
    Ok(mutation)
}

pub(super) async fn milestone_list(
    ctx: RequestCtx,
    params: MilestoneListParams,
) -> Result<MilestoneList, ErrorBody> {
    let status = params.status.map(settable_milestone_status).transpose()?;
    let method = orchestration::MILESTONE_LIST;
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
        let milestones = store
            .orchestration_milestones(&run.id, status.map(MilestoneStatus::as_str))
            .map_err(store_error)?;
        Ok(MilestoneList {
            run,
            milestones: milestones.into_iter().map(milestone_view).collect(),
        })
    })
    .await
}

pub(super) async fn milestone_update(
    ctx: RequestCtx,
    params: MilestoneUpdateParams,
) -> Result<MilestoneMutation, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let status = params.status.map(settable_milestone_status).transpose()?;
    let checkpoint_ref = optional_text(params.checkpoint_ref);
    if status.is_none() && checkpoint_ref.is_none() {
        return Err(invalid("pass status or checkpoint_ref to update"));
    }
    let hash = params_hash(&json!({
        "milestone": params.milestone,
        "status": status.map(MilestoneStatus::as_str),
        "checkpoint_ref": checkpoint_ref,
    }));
    let method = orchestration::MILESTONE_UPDATE;
    let principal = ctx.principal.clone();
    let mutation = blocking(&ctx, move |store, _agents| {
        if let Some(receipt) = earlier(store, &request, method, &hash)? {
            require_receipt_scope(store, &principal, method, &receipt)?;
            return milestone_answer(store, request, &receipt, true);
        }
        let milestone = store
            .orchestration_milestone(&params.milestone)
            .map_err(store_error)?
            .ok_or_else(|| milestone_not_found(&params.milestone))?;
        let run = stored_run_row(store, &milestone.run_id)?;
        require_run_scope(
            &principal,
            method,
            run.base_workspace_id.as_deref(),
            run.project_id.as_deref(),
        )?;
        let change = OrchestrationChange::UpdateMilestoneStatus {
            milestone_id: params.milestone,
            status: status.map(|s| s.as_str().to_owned()),
            checkpoint_ref,
        };
        let (receipt, repeated) = apply(store, &request, method, &hash, change)?;
        milestone_answer(store, request, &receipt, repeated)
    })
    .await?;

    if !mutation.repeated
        && let Some(ref milestone) = mutation.milestone
    {
        publish_run_changed(&ctx.state, &milestone.run_id);
    }
    Ok(mutation)
}
