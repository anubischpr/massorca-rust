use std::time::Duration;

use massorca_core_store::{
    OrchestrationChange, OrchestrationGateRow, OrchestrationRequestRow, Store, new_id, now_ms,
};
use massorca_protocol::methods::events::TOPIC_ORCHESTRATION_CHANGED;
use massorca_protocol::methods::orchestration::{
    self, AskParams, AskResult, DEFAULT_ASK_TIMEOUT_MS, GateCreateParams, GateList, GateListParams,
    GateMutation, GateResolveParams, GateStatus, GateType, MAX_BODY_LEN, MAX_TITLE_LEN,
};
use massorca_protocol::{ErrorBody, codes};
use serde_json::json;
use tokio::time::Instant;

use crate::context::RequestCtx;
use crate::features::teams::{blocking, invalid, optional_text, store_error};
use crate::permission::require_run_scope;

use super::{
    apply, capped, check_selector_place_scope, earlier, gate_not_found, gate_view, params_hash,
    parse_config, publish_run_changed, request_id_of, require_receipt_scope, run_view,
    selected_run_row, stored_run_row, wake_orchestrator,
};

fn gate_answer(
    store: &Store,
    request: String,
    receipt: &OrchestrationRequestRow,
    repeated: bool,
) -> Result<GateMutation, ErrorBody> {
    let gate = store
        .orchestration_gate(receipt.subject_id.as_deref().unwrap_or_default())
        .map_err(store_error)?
        .map(gate_view);
    Ok(GateMutation {
        request_id: request,
        repeated,
        record_gone: gate.is_none(),
        gate,
    })
}

fn settable_gate_type(gate_type: GateType) -> Result<GateType, ErrorBody> {
    if gate_type == GateType::Unknown {
        let words: Vec<&str> = GateType::ALL.iter().map(|g| g.as_str()).collect();
        return Err(invalid(format!(
            "gate_type must be one of: {}",
            words.join(", ")
        )));
    }
    Ok(gate_type)
}

fn settable_gate_status(status: GateStatus) -> Result<GateStatus, ErrorBody> {
    if status == GateStatus::Unknown {
        let words: Vec<&str> = GateStatus::ALL.iter().map(|s| s.as_str()).collect();
        return Err(invalid(format!(
            "gate status must be one of: {}",
            words.join(", ")
        )));
    }
    Ok(status)
}

pub(super) async fn gate_create(
    ctx: RequestCtx,
    params: GateCreateParams,
) -> Result<GateMutation, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let gate_type = settable_gate_type(params.gate_type)?;
    let Some(title) = optional_text(Some(params.title)) else {
        return Err(invalid("title must not be empty"));
    };
    let title = capped(title, MAX_TITLE_LEN, "title")?;
    let body = capped(params.body.unwrap_or_default(), MAX_BODY_LEN, "body")?;
    let milestone_id = optional_text(params.milestone_id);
    let task_id = optional_text(params.task_id);
    let options = params.options;
    let pause_run = params.pause_run.unwrap_or(matches!(
        gate_type,
        GateType::PlanApproval | GateType::Escalation | GateType::MergeConflict
    ));

    let selector = params.selector;
    let hash = params_hash(&json!({
        "run": selector.run,
        "terminal": selector.terminal,
        "session_id": selector.session_id,
        "milestone_id": milestone_id,
        "task_id": task_id,
        "gate_type": gate_type.as_str(),
        "title": title,
        "body": body,
        "options": options,
        "pause_run": pause_run,
    }));
    let method = orchestration::GATE_CREATE;
    let principal = ctx.principal.clone();
    let (looked, looked_hash) = (request.clone(), hash.clone());
    let first = blocking(&ctx, move |store, _agents| {
        let Some(receipt) = earlier(store, &looked, method, &looked_hash)? else {
            return Ok(None);
        };
        require_receipt_scope(store, &principal, method, &receipt)?;
        gate_answer(store, looked, &receipt, true).map(Some)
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
        let row = OrchestrationGateRow {
            id: new_id(),
            run_id: run.id,
            milestone_id,
            task_id,
            gate_type: gate_type.as_str().to_owned(),
            title,
            body,
            options_json: serde_json::to_string(&options).unwrap_or_else(|_| "[]".to_owned()),
            status: GateStatus::Pending.as_str().to_owned(),
            decision: None,
            resolved_by: None,
            created_at: now_ms(),
            resolved_at: None,
        };
        let (receipt, repeated) = apply(
            store,
            &request,
            method,
            &hash,
            OrchestrationChange::CreateGate {
                gate: row,
                pause_run,
            },
        )?;
        gate_answer(store, request, &receipt, repeated)
    })
    .await?;

    if !mutation.repeated
        && let Some(ref gate) = mutation.gate
    {
        publish_run_changed(&ctx.state, &gate.run_id);
    }
    Ok(mutation)
}

pub(super) async fn gate_list(
    ctx: RequestCtx,
    params: GateListParams,
) -> Result<GateList, ErrorBody> {
    let status = params.status.map(settable_gate_status).transpose()?;
    let method = orchestration::GATE_LIST;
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
        let gates = store
            .orchestration_gates(&run.id, status.map(GateStatus::as_str))
            .map_err(store_error)?;
        Ok(GateList {
            run,
            gates: gates.into_iter().map(gate_view).collect(),
        })
    })
    .await
}

pub(super) async fn gate_resolve(
    ctx: RequestCtx,
    params: GateResolveParams,
) -> Result<GateMutation, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let status = settable_gate_status(params.status)?;
    if status == GateStatus::Pending {
        return Err(invalid(
            "gate status must be approved, rejected, resolved, or cancelled",
        ));
    }
    let decision = optional_text(params.decision)
        .map(|d| capped(d, MAX_BODY_LEN, "decision"))
        .transpose()?;
    let resolved_by = optional_text(params.resolved_by);
    let hash = params_hash(&json!({
        "gate": params.gate,
        "status": status.as_str(),
        "decision": decision,
        "resolved_by": resolved_by,
    }));
    let method = orchestration::GATE_RESOLVE;
    let principal = ctx.principal.clone();
    let mutation = blocking(&ctx, move |store, _agents| {
        if let Some(receipt) = earlier(store, &request, method, &hash)? {
            require_receipt_scope(store, &principal, method, &receipt)?;
            return gate_answer(store, request, &receipt, true);
        }
        let gate = store
            .orchestration_gate(&params.gate)
            .map_err(store_error)?
            .ok_or_else(|| gate_not_found(&params.gate))?;
        let run = stored_run_row(store, &gate.run_id)?;
        require_run_scope(
            &principal,
            method,
            run.base_workspace_id.as_deref(),
            run.project_id.as_deref(),
        )?;
        let change = OrchestrationChange::ResolveGate {
            gate_id: params.gate,
            status: status.as_str().to_owned(),
            decision,
            resolved_by,
        };
        let (receipt, repeated) = apply(store, &request, method, &hash, change)?;
        gate_answer(store, request, &receipt, repeated)
    })
    .await?;

    if !mutation.repeated
        && let Some(ref gate) = mutation.gate
    {
        publish_run_changed(&ctx.state, &gate.run_id);
    }
    Ok(mutation)
}

pub(super) async fn ask(ctx: RequestCtx, params: AskParams) -> Result<AskResult, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let Some(title) = optional_text(Some(params.title)) else {
        return Err(invalid("title must not be empty"));
    };
    let title = capped(title, MAX_TITLE_LEN, "title")?;
    let body = capped(params.body.unwrap_or_default(), MAX_BODY_LEN, "body")?;
    let milestone_id = optional_text(params.milestone_id);
    let task_id = optional_text(params.task_id);
    let options = params.options;
    let selector = params.selector;
    let hash = params_hash(&json!({
        "run": selector.run,
        "terminal": selector.terminal,
        "session_id": selector.session_id,
        "milestone_id": milestone_id,
        "task_id": task_id,
        "title": title,
        "body": body,
        "options": options,
    }));
    let method = orchestration::ASK;

    // Subscribe before creating the ask gate so an immediate resolution never races.
    let mut sub = ctx.state.events.subscribe();

    check_selector_place_scope(&ctx, &selector, method).await?;
    let principal = ctx.principal.clone();
    let title_for_wake = title.clone();
    let req = request.clone();
    let (gate, repeated, wait_timeout_ms) = blocking(&ctx, move |store, _agents| {
        if let Some(receipt) = earlier(store, &req, method, &hash)? {
            require_receipt_scope(store, &principal, method, &receipt)?;
            let gate = store
                .orchestration_gate(receipt.subject_id.as_deref().unwrap_or_default())
                .map_err(store_error)?
                .ok_or_else(|| gate_not_found(receipt.subject_id.as_deref().unwrap_or_default()))?;
            let run = stored_run_row(store, &gate.run_id)?;
            let cfg_timeout =
                parse_config(&run.config_json).map_or(DEFAULT_ASK_TIMEOUT_MS, |c| c.ask_timeout_ms);
            return Ok((
                gate_view(gate),
                true,
                params.timeout_ms.unwrap_or(cfg_timeout),
            ));
        }

        let run = selected_run_row(store, &selector)?;
        require_run_scope(
            &principal,
            method,
            run.base_workspace_id.as_deref(),
            run.project_id.as_deref(),
        )?;
        let cfg_timeout =
            parse_config(&run.config_json).map_or(DEFAULT_ASK_TIMEOUT_MS, |c| c.ask_timeout_ms);
        let row = OrchestrationGateRow {
            id: new_id(),
            run_id: run.id.clone(),
            milestone_id,
            task_id,
            gate_type: GateType::Ask.as_str().to_owned(),
            title,
            body,
            options_json: serde_json::to_string(&options).unwrap_or_else(|_| "[]".to_owned()),
            status: GateStatus::Pending.as_str().to_owned(),
            decision: None,
            resolved_by: None,
            created_at: now_ms(),
            resolved_at: None,
        };
        let (receipt, repeated) = apply(
            store,
            &req,
            method,
            &hash,
            OrchestrationChange::CreateGate {
                gate: row,
                pause_run: false,
            },
        )?;
        let gate = store
            .orchestration_gate(receipt.subject_id.as_deref().unwrap_or_default())
            .map_err(store_error)?
            .ok_or_else(|| gate_not_found(receipt.subject_id.as_deref().unwrap_or_default()))?;
        Ok((
            gate_view(gate),
            repeated,
            params.timeout_ms.unwrap_or(cfg_timeout),
        ))
    })
    .await?;

    if !repeated {
        publish_run_changed(&ctx.state, &gate.run_id);
        let wake_text = format!(
            "[Teamwork ask gate {gid} on run {rid}]: {title_for_wake}",
            gid = gate.id,
            rid = gate.run_id,
        );
        let _ = wake_orchestrator(
            &ctx.state,
            &gate.run_id,
            &wake_text,
            &format!("orch-ask:{}", gate.id),
        )
        .await;
    }

    let gate_id = gate.id.clone();
    let run_id = gate.run_id.clone();
    let deadline =
        Instant::now() + Duration::from_millis(u64::try_from(wait_timeout_ms.max(1)).unwrap_or(1));

    loop {
        let current = blocking(&ctx, {
            let gid = gate_id.clone();
            move |store, _agents| store.orchestration_gate(&gid).map_err(store_error)
        })
        .await?
        .ok_or_else(|| gate_not_found(&gate_id))?;

        if current.status != "pending" {
            let view = gate_view(current);
            if view.status == GateStatus::Cancelled {
                return Err(ErrorBody::new(
                    codes::ORCHESTRATION_INVALID_TRANSITION,
                    format!("ask gate `{gate_id}` was cancelled"),
                ));
            }
            return Ok(AskResult {
                request_id: request,
                repeated,
                decision: view.decision.clone(),
                gate: view,
            });
        }

        tokio::select! {
            () = ctx.state.shutdown.listener_closed() => {
                cancel_ask_gate(&ctx, &gate_id, &run_id, "service shutting down").await;
                return Err(ErrorBody::new(
                    codes::SERVICE_SHUTTING_DOWN,
                    "service shutting down while awaiting orchestration.ask",
                ));
            }
            () = tokio::time::sleep_until(deadline) => {
                cancel_ask_gate(&ctx, &gate_id, &run_id, "timed out").await;
                return Err(ErrorBody::new(
                    codes::ORCHESTRATION_INVALID_TRANSITION,
                    format!("orchestration.ask gate `{gate_id}` timed out after {wait_timeout_ms}ms"),
                ));
            }
            event = sub.next() => {
                match event {
                    Some(ev) if ev.topic == TOPIC_ORCHESTRATION_CHANGED && ev.id == run_id => {}
                    Some(_) => continue,
                    None => {
                        return Err(ErrorBody::new(
                            codes::INTERNAL,
                            "event bus closed while awaiting orchestration.ask",
                        ));
                    }
                }
            }
        }
    }
}

async fn cancel_ask_gate(ctx: &RequestCtx, gate_id: &str, run_id: &str, reason: &str) {
    let gid = gate_id.to_owned();
    let reason = reason.to_owned();
    let _ = blocking(ctx, move |store, _agents| {
        let _ = store.apply_orchestration_change(
            &format!("ask-cancel:{gid}:{}", new_id()),
            orchestration::GATE_RESOLVE,
            "",
            OrchestrationChange::ResolveGate {
                gate_id: gid,
                status: GateStatus::Cancelled.as_str().to_owned(),
                decision: Some(reason),
                resolved_by: Some("timeout".to_owned()),
            },
            now_ms(),
        );
        Ok(())
    })
    .await;
    publish_run_changed(&ctx.state, run_id);
}
