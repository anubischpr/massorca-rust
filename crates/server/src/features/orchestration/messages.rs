use std::collections::HashSet;

use massorca_core_agents::Agents;
use massorca_core_store::{
    OrchestrationChange, OrchestrationDispatchRow, OrchestrationGateRow, OrchestrationMessageRow,
    OrchestrationRequestRow, ProjectKind, Store, new_id, now_ms,
};
use massorca_protocol::ErrorBody;
use massorca_protocol::methods::agents::ActivityState;
use massorca_protocol::methods::orchestration::{
    self, GateStatus, GateType, MAX_BODY_LEN, MessageAckParams, MessageAckResult, MessageKind,
    MessageList, MessageListParams, MessageSendParams, MessageSendResult, OrchestrationRole,
    RunMessage, WorkerDoneParams, WorkerDoneResult,
};
use serde_json::json;

use crate::context::RequestCtx;
use crate::features::teams::{blocking, invalid, optional_text, store_error};
use crate::permission::require_run_scope;

use super::{
    apply, capped, check_selector_place_scope, dispatch_not_found, dispatch_view, earlier,
    gate_view, message_view, params_hash, publish_run_changed, request_id_of,
    require_receipt_scope, run_view, selected_run_row, stop_dispatch_session, stored_run_row,
    task_view, wake_dispatch_targets, wake_orchestrator,
};

fn settable_message_kind(kind: MessageKind) -> Result<MessageKind, ErrorBody> {
    if kind == MessageKind::Unknown {
        let words: Vec<&str> = MessageKind::ALL.iter().map(|k| k.as_str()).collect();
        return Err(invalid(format!(
            "message kind must be one of: {}",
            words.join(", ")
        )));
    }
    Ok(kind)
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

fn resolve_recipients(
    recipient: &str,
    live: &[OrchestrationDispatchRow],
    agents: &Agents,
) -> Result<(Vec<String>, bool), ErrorBody> {
    let mut targets = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |target: String| {
        if seen.insert(target.clone()) {
            targets.push(target);
        }
    };
    let mut wakes_orchestrator = false;

    match recipient {
        "orchestrator" => {
            push("orchestrator".to_owned());
            wakes_orchestrator = true;
        }
        "user" => {
            push("user".to_owned());
        }
        "@all" => {
            push("orchestrator".to_owned());
            wakes_orchestrator = true;
            for d in live {
                if d.role != "orchestrator" {
                    push(d.id.clone());
                }
            }
        }
        "@idle" => {
            for d in live {
                let Some(ref sid) = d.session_id else {
                    continue;
                };
                if let Ok(session) = agents.show(sid)
                    && let Some(activity) = session.activity
                    && matches!(activity.state, ActivityState::Idle | ActivityState::Done)
                {
                    if d.role == "orchestrator" {
                        wakes_orchestrator = true;
                    }
                    push(d.id.clone());
                }
            }
        }
        r if r.starts_with("@role:") => {
            let role_word = &r["@role:".len()..];
            let role = settable_role(OrchestrationRole::parse(role_word))?;
            if role == OrchestrationRole::Orchestrator {
                push("orchestrator".to_owned());
                wakes_orchestrator = true;
            } else {
                for d in live {
                    if d.role == role.as_str() {
                        push(d.id.clone());
                    }
                }
            }
        }
        r if r.starts_with("@kind:") => {
            let kind = r["@kind:".len()..].trim();
            if kind.is_empty() {
                return Err(invalid("@kind: selector must name a kind"));
            }
            for d in live {
                if d.kind == kind {
                    if d.role == "orchestrator" {
                        wakes_orchestrator = true;
                    }
                    push(d.id.clone());
                }
            }
        }
        r if r.starts_with("@worktree:") => {
            let ws = r["@worktree:".len()..].trim();
            if ws.is_empty() {
                return Err(invalid("@worktree: selector must name a workspace id"));
            }
            for d in live {
                if d.workspace_id.as_deref() == Some(ws) {
                    if d.role == "orchestrator" {
                        wakes_orchestrator = true;
                    }
                    push(d.id.clone());
                }
            }
        }
        r if r.starts_with('@') => {
            return Err(invalid(format!(
                "unknown group address `{r}`; expected @all, @idle, @role:<role>, @kind:<kind>, or @worktree:<id>"
            )));
        }
        exact => {
            if live
                .iter()
                .any(|d| d.id == exact && d.role == "orchestrator")
            {
                wakes_orchestrator = true;
            }
            push(exact.to_owned());
        }
    }

    Ok((targets, wakes_orchestrator))
}

fn messages_from_receipt(
    store: &Store,
    receipt: &OrchestrationRequestRow,
) -> Result<Vec<RunMessage>, ErrorBody> {
    let ids: Vec<String> = serde_json::from_str(&receipt.detail).unwrap_or_default();
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(row) = store.orchestration_message(&id).map_err(store_error)? {
            out.push(message_view(row));
        }
    }
    Ok(out)
}

pub(super) async fn message_send(
    ctx: RequestCtx,
    params: MessageSendParams,
) -> Result<MessageSendResult, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let Some(recipient) = optional_text(Some(params.recipient)) else {
        return Err(invalid("recipient must not be empty"));
    };
    let Some(body) = optional_text(Some(params.body)) else {
        return Err(invalid("body must not be empty"));
    };
    let body = capped(body, MAX_BODY_LEN, "body")?;
    let kind = params
        .kind
        .map(settable_message_kind)
        .transpose()?
        .unwrap_or(MessageKind::Chat);
    let sender_role = params
        .sender_role
        .map(settable_role)
        .transpose()?
        .unwrap_or(OrchestrationRole::Worker);
    let sender_dispatch_id = optional_text(params.sender_dispatch_id);
    let task_id = optional_text(params.task_id);
    let dispatch_id = optional_text(params.dispatch_id);
    let reply_to_id = optional_text(params.reply_to_id);
    let selector = params.selector;

    let hash = params_hash(&json!({
        "run": selector.run,
        "terminal": selector.terminal,
        "session_id": selector.session_id,
        "recipient": recipient,
        "kind": kind.as_str(),
        "sender_role": sender_role.as_str(),
        "sender_dispatch_id": sender_dispatch_id,
        "task_id": task_id,
        "dispatch_id": dispatch_id,
        "reply_to_id": reply_to_id,
        "body": body,
    }));
    let method = orchestration::MESSAGE_SEND;
    let principal = ctx.principal.clone();
    let (looked, looked_hash) = (request.clone(), hash.clone());
    let first = blocking(&ctx, move |store, _agents| {
        let Some(receipt) = earlier(store, &looked, method, &looked_hash)? else {
            return Ok(None);
        };
        require_receipt_scope(store, &principal, method, &receipt)?;
        let messages = messages_from_receipt(store, &receipt)?;
        let recipients = messages.iter().map(|m| m.recipient.clone()).collect();
        Ok(Some(MessageSendResult {
            request_id: looked,
            repeated: true,
            messages,
            recipients,
            woke_orchestrator: false,
        }))
    })
    .await?;
    if let Some(repeated) = first {
        return Ok(repeated);
    }

    check_selector_place_scope(&ctx, &selector, method).await?;
    let principal = ctx.principal.clone();
    let host_agents = ctx.state.agents.clone();
    let body_for_wake = body.clone();
    let (run_id, mut result, should_wake) = blocking(&ctx, move |store, _agents| {
        let run = selected_run_row(store, &selector)?;
        require_run_scope(
            &principal,
            method,
            run.base_workspace_id.as_deref(),
            run.project_id.as_deref(),
        )?;
        let live = store
            .orchestration_live_dispatches(&run.id)
            .map_err(store_error)?;
        let (targets, wakes_orchestrator) = resolve_recipients(&recipient, &live, &host_agents)?;
        let now = now_ms();
        let rows: Vec<OrchestrationMessageRow> = targets
            .iter()
            .map(|target| OrchestrationMessageRow {
                id: new_id(),
                run_id: run.id.clone(),
                seq: 0,
                sender_dispatch_id: sender_dispatch_id.clone(),
                sender_role: sender_role.as_str().to_owned(),
                recipient: target.clone(),
                kind: kind.as_str().to_owned(),
                task_id: task_id.clone(),
                dispatch_id: dispatch_id.clone(),
                reply_to_id: reply_to_id.clone(),
                body: body.clone(),
                delivered_at: Some(now),
                read_at: None,
                created_at: now,
            })
            .collect();

        let (receipt, repeated) = apply(
            store,
            &request,
            method,
            &hash,
            OrchestrationChange::SendMessages {
                run_id: run.id.clone(),
                messages: rows,
            },
        )?;
        let messages = messages_from_receipt(store, &receipt)?;
        let recipients = messages.iter().map(|m| m.recipient.clone()).collect();
        let res = MessageSendResult {
            request_id: request,
            repeated,
            messages,
            recipients,
            woke_orchestrator: false,
        };
        Ok((run.id, res, wakes_orchestrator && !repeated))
    })
    .await?;

    if !result.repeated {
        publish_run_changed(&ctx.state, &run_id);
        let wake_text = format!(
            "[Teamwork {kind} for run {run_id} from {role}]: {body_for_wake}",
            kind = kind.as_str(),
            role = sender_role.as_str(),
        );
        if should_wake {
            result.woke_orchestrator = wake_orchestrator(
                &ctx.state,
                &run_id,
                &wake_text,
                &format!("orch-msg:{}", result.request_id),
            )
            .await;
        }
        let worker_targets: Vec<String> = result
            .recipients
            .iter()
            .filter(|r| r.as_str() != "orchestrator" && r.as_str() != "user")
            .cloned()
            .collect();
        if !worker_targets.is_empty() {
            let _ = wake_dispatch_targets(
                &ctx.state,
                &run_id,
                &worker_targets,
                &wake_text,
                &format!("orch-msg:{}", result.request_id),
            )
            .await;
        }
    }
    Ok(result)
}

pub(super) async fn message_list(
    ctx: RequestCtx,
    params: MessageListParams,
) -> Result<MessageList, ErrorBody> {
    let method = orchestration::MESSAGE_LIST;
    check_selector_place_scope(&ctx, &params.selector, method).await?;
    let principal = ctx.principal.clone();
    let recipient = optional_text(params.recipient);
    blocking(&ctx, move |store, _agents| {
        let row = selected_run_row(store, &params.selector)?;
        require_run_scope(
            &principal,
            method,
            row.base_workspace_id.as_deref(),
            row.project_id.as_deref(),
        )?;
        let run = run_view(row);
        let rows = store
            .orchestration_messages(
                &run.id,
                recipient.as_deref(),
                params.since_seq,
                params.unread_only,
                params.limit,
            )
            .map_err(store_error)?;
        Ok(MessageList {
            run,
            messages: rows.into_iter().map(message_view).collect(),
        })
    })
    .await
}

pub(super) async fn message_ack(
    ctx: RequestCtx,
    params: MessageAckParams,
) -> Result<MessageAckResult, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let recipient = optional_text(params.recipient);
    if recipient.is_none() && params.message_ids.is_empty() && params.up_to_seq.is_none() {
        return Err(invalid(
            "pass recipient, message_ids, or up_to_seq to acknowledge messages",
        ));
    }
    let hash = params_hash(&json!({
        "run": params.selector.run,
        "terminal": params.selector.terminal,
        "session_id": params.selector.session_id,
        "recipient": recipient,
        "message_ids": params.message_ids,
        "up_to_seq": params.up_to_seq,
    }));
    let method = orchestration::MESSAGE_ACK;
    let principal = ctx.principal.clone();
    let (looked, looked_hash) = (request.clone(), hash.clone());
    let first = blocking(&ctx, move |store, _agents| {
        let Some(receipt) = earlier(store, &looked, method, &looked_hash)? else {
            return Ok(None);
        };
        require_receipt_scope(store, &principal, method, &receipt)?;
        let acked = receipt.detail.parse::<u64>().unwrap_or(0);
        Ok(Some(MessageAckResult {
            request_id: looked,
            repeated: true,
            acked,
        }))
    })
    .await?;
    if let Some(repeated) = first {
        return Ok(repeated);
    }

    check_selector_place_scope(&ctx, &params.selector, method).await?;
    let principal = ctx.principal.clone();
    let (run_id, result) = blocking(&ctx, move |store, _agents| {
        let run = selected_run_row(store, &params.selector)?;
        require_run_scope(
            &principal,
            method,
            run.base_workspace_id.as_deref(),
            run.project_id.as_deref(),
        )?;
        let (receipt, repeated) = apply(
            store,
            &request,
            method,
            &hash,
            OrchestrationChange::AckMessages {
                run_id: run.id.clone(),
                recipient,
                message_ids: params.message_ids,
                up_to_seq: params.up_to_seq,
            },
        )?;
        let acked = receipt.detail.parse::<u64>().unwrap_or(0);
        Ok((
            run.id,
            MessageAckResult {
                request_id: request,
                repeated,
                acked,
            },
        ))
    })
    .await?;

    if !result.repeated {
        publish_run_changed(&ctx.state, &run_id);
    }
    Ok(result)
}

#[derive(Debug, Default, serde::Deserialize)]
struct WorkerDoneOutcome {
    #[serde(default)]
    dispatch_id: Option<String>,
    #[serde(default)]
    task_id: Option<String>,
    #[serde(default)]
    gate_id: Option<String>,
    #[serde(default)]
    attempt_count: Option<i64>,
}

fn worker_done_result(
    store: &Store,
    request_id: String,
    repeated: bool,
    receipt: &OrchestrationRequestRow,
) -> Result<(WorkerDoneResult, WorkerDoneOutcome), ErrorBody> {
    let outcome: WorkerDoneOutcome = serde_json::from_str(&receipt.detail).unwrap_or_default();
    let dispatch = outcome
        .dispatch_id
        .as_deref()
        .and_then(|id| store.orchestration_dispatch(id).ok().flatten())
        .map(dispatch_view);
    let task = outcome
        .task_id
        .as_deref()
        .and_then(|id| store.orchestration_task(id).ok().flatten())
        .map(task_view);
    let gate = outcome
        .gate_id
        .as_deref()
        .and_then(|id| store.orchestration_gate(id).ok().flatten())
        .map(gate_view);
    Ok((
        WorkerDoneResult {
            request_id,
            repeated,
            dispatch,
            task,
            gate,
        },
        outcome,
    ))
}

pub(super) async fn worker_done(
    ctx: RequestCtx,
    params: WorkerDoneParams,
) -> Result<WorkerDoneResult, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let dispatch_id_param = optional_text(params.dispatch_id);
    let session_param =
        optional_text(params.session_id).or_else(|| ctx.principal.run().map(|r| r.session.clone()));
    let summary = optional_text(params.summary)
        .map(|s| capped(s, MAX_BODY_LEN, "summary"))
        .transpose()?;
    let error_text = optional_text(params.error)
        .map(|s| capped(s, MAX_BODY_LEN, "error"))
        .transpose()?;

    let hash = params_hash(&json!({
        "dispatch_id": dispatch_id_param,
        "session_id": session_param,
        "success": params.success,
        "summary": summary,
        "error": error_text,
    }));
    let method = orchestration::WORKER_DONE;
    let principal = ctx.principal.clone();
    let (looked, looked_hash) = (request.clone(), hash.clone());
    let first = blocking(&ctx, move |store, _agents| {
        let Some(receipt) = earlier(store, &looked, method, &looked_hash)? else {
            return Ok(None);
        };
        require_receipt_scope(store, &principal, method, &receipt)?;
        worker_done_result(store, looked, true, &receipt).map(|(res, _)| Some(res))
    })
    .await?;
    if let Some(repeated) = first {
        return Ok(repeated);
    }

    let principal = ctx.principal.clone();
    let profile_dir = ctx.state.profile.dir().to_path_buf();
    let (run_id, outcome_msg, outcome_attempts, requires_integration, result) =
        blocking(&ctx, move |store, _agents| {
            let dispatch = match dispatch_id_param {
                Some(ref id) => store
                    .orchestration_dispatch(id)
                    .map_err(store_error)?
                    .ok_or_else(|| dispatch_not_found(id))?,
                None => {
                    let Some(ref sid) = session_param else {
                        return Err(invalid(
                            "pass dispatch_id or call from a dispatched agent session",
                        ));
                    };
                    store
                        .orchestration_dispatch_by_session(sid)
                        .map_err(store_error)?
                        .ok_or_else(|| dispatch_not_found(sid))?
                }
            };
            let run = stored_run_row(store, &dispatch.run_id)?;
            require_run_scope(
                &principal,
                method,
                run.base_workspace_id.as_deref(),
                run.project_id.as_deref(),
            )?;

            let dispatch_role = OrchestrationRole::parse(&dispatch.role);
            let has_worker_branch = dispatch
                .branch
                .as_deref()
                .map(str::trim)
                .is_some_and(|b| !b.is_empty());
            let is_git_project = run.project_id.as_deref().is_some_and(|pid| {
                store
                    .get_project(pid)
                    .ok()
                    .flatten()
                    .is_some_and(|p| p.kind == ProjectKind::Git)
            });
            let ws_exists = dispatch
                .workspace_id
                .as_deref()
                .is_some_and(|ws| store.get_workspace(ws).ok().flatten().is_some());
            let requires_integration = params.success
                && run.mode == "teamwork"
                && !dispatch_role.is_read_only()
                && dispatch_role != OrchestrationRole::Orchestrator
                && has_worker_branch
                && is_git_project
                && run.base_workspace_id.is_some()
                && ws_exists
                && dispatch.branch != run.integration_branch;

            let expected_session_id = principal.run().map(|r| r.session.clone());
            let now = now_ms();
            let body = if params.success {
                summary
                    .clone()
                    .unwrap_or_else(|| format!("dispatch `{}` completed", dispatch.id))
            } else {
                error_text
                    .clone()
                    .or_else(|| summary.clone())
                    .unwrap_or_else(|| format!("dispatch `{}` failed", dispatch.id))
            };
            let escalation_gate = (!params.success).then(|| OrchestrationGateRow {
                id: new_id(),
                run_id: run.id.clone(),
                milestone_id: None,
                task_id: dispatch.task_id.clone(),
                gate_type: GateType::Escalation.as_str().to_owned(),
                // Store fills `"Task failed {next_attempt} consecutive attempts"` atomically from `task.attempt_count`.
                title: String::new(),
                body: body.clone(),
                options_json: serde_json::to_string(&["retry", "skip", "abort"])
                    .unwrap_or_else(|_| "[]".to_owned()),
                status: GateStatus::Pending.as_str().to_owned(),
                decision: None,
                resolved_by: None,
                created_at: now,
                resolved_at: None,
            });
            let message = OrchestrationMessageRow {
                id: new_id(),
                run_id: run.id.clone(),
                seq: 0,
                sender_dispatch_id: Some(dispatch.id.clone()),
                sender_role: dispatch.role.clone(),
                recipient: "orchestrator".to_owned(),
                kind: MessageKind::WorkerDone.as_str().to_owned(),
                task_id: dispatch.task_id.clone(),
                dispatch_id: Some(dispatch.id.clone()),
                reply_to_id: None,
                body: body.clone(),
                delivered_at: Some(now),
                read_at: None,
                created_at: now,
            };

            let change = OrchestrationChange::WorkerDone {
                dispatch_id: dispatch.id.clone(),
                expected_session_id,
                success: params.success,
                summary,
                error: error_text,
                escalation_gate,
                message: Some(message),
            };
            let (receipt, repeated) = apply(store, &request, method, &hash, change)?;
            if !repeated {
                let _ = store.orchestration_ack_recipient_messages(&run.id, &dispatch.id);
                if !params.success
                    && let Some(ref tid) = dispatch.task_id
                {
                    super::preamble::record_task_retry_context(&profile_dir, store, &run.id, tid);
                }
            }
            let (res, outcome) = worker_done_result(store, request, repeated, &receipt)?;
            Ok((
                run.id,
                body,
                outcome.attempt_count,
                requires_integration,
                res,
            ))
        })
        .await?;

    if !result.repeated {
        publish_run_changed(&ctx.state, &run_id);
        if !requires_integration {
            let attempt_suffix = match (params.success, outcome_attempts) {
                (false, Some(n)) => format!(" (attempt {n})"),
                _ => String::new(),
            };
            let wake_text = format!(
                "[Teamwork worker_done ({status}{attempt_suffix}) for run {run_id}]: {outcome_msg}",
                status = if params.success {
                    "completed"
                } else {
                    "failed"
                }
            );
            let _ = wake_orchestrator(
                &ctx.state,
                &run_id,
                &wake_text,
                &format!("orch-wd:{}", result.request_id),
            )
            .await;
        }
        if let Some(ref settled_dispatch) = result.dispatch
            && settled_dispatch.role != OrchestrationRole::Orchestrator
            && let Some(ref sid) = settled_dispatch.session_id
        {
            let caller_sid = ctx.principal.run().map(|r| r.session.as_str());
            stop_dispatch_session(&ctx.state, sid.clone(), caller_sid).await;
        }
    }
    Ok(result)
}
