use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use massorca_core_store::{
    OrchestrationArtifactRow, OrchestrationChange, OrchestrationDispatchRow, new_id, now_ms,
};
use massorca_protocol::methods::agents::AgentStartParams;
use massorca_protocol::methods::orchestration::{
    self, ArtifactKind, DispatchStatus, OrchestrationRole, RotateParams, RotateResult,
};
use massorca_protocol::{ErrorBody, codes};
use serde_json::{Value, json};

use crate::context::RequestCtx;
use crate::features::agent_routing;
use crate::features::teams::{blocking, invalid, optional_text, store_error};
use crate::features::usage;
use crate::permission::require_run_scope;

use super::{
    apply, artifact_view, check_selector_place_scope, dispatch_view, earlier, params_hash,
    preamble, publish_run_changed, request_id_of, require_receipt_scope, run_view,
    selected_run_row,
};

struct PreparedRotation {
    run: massorca_core_store::OrchestrationRunRow,
    base_ws_id: String,
    kind: String,
    model: Option<String>,
    effort: Option<String>,
    permission_mode: Option<String>,
    _reservation: Option<agent_routing::KindReservation>,
    old_dispatch_id: Option<String>,
    old_session_id: Option<String>,
    old_terminal_id: Option<String>,
    handoff_artifact: OrchestrationArtifactRow,
    handoff_name: String,
    rotation_prompt: String,
    new_dispatch_id: String,
}

pub(super) async fn rotate(
    ctx: RequestCtx,
    params: RotateParams,
) -> Result<RotateResult, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let selector = params.selector.clone();
    let summary = optional_text(params.summary);
    let next_steps = optional_text(params.next_steps);
    let explicit_kind = optional_text(params.kind);
    let explicit_model = optional_text(params.model);
    let explicit_effort = optional_text(params.effort);

    let mut hash_obj = serde_json::Map::from_iter([
        ("run".to_owned(), json!(selector.run)),
        ("terminal".to_owned(), json!(selector.terminal)),
        ("session_id".to_owned(), json!(selector.session_id)),
    ]);
    if let Some(ref s) = summary {
        hash_obj.insert("summary".to_owned(), json!(s));
    }
    if let Some(ref n) = next_steps {
        hash_obj.insert("next_steps".to_owned(), json!(n));
    }
    if let Some(ref k) = explicit_kind {
        hash_obj.insert("kind".to_owned(), json!(k));
    }
    if let Some(ref m) = explicit_model {
        hash_obj.insert("model".to_owned(), json!(m));
    }
    if let Some(ref e) = explicit_effort {
        hash_obj.insert("effort".to_owned(), json!(e));
    }
    let hash = params_hash(&Value::Object(hash_obj));
    let method = orchestration::ROTATE;

    check_selector_place_scope(&ctx, &selector, method).await?;

    let principal = ctx.principal.clone();
    let req_check = request.clone();
    let hash_check = hash.clone();
    let repeated_res = blocking(&ctx, move |store, _agents| {
        let Some(receipt) = earlier(store, &req_check, method, &hash_check)? else {
            return Ok(None);
        };
        require_receipt_scope(store, &principal, method, &receipt)?;
        let detail: Value = serde_json::from_str(&receipt.detail).unwrap_or(Value::Null);
        let run_id = receipt.run_id.as_deref().unwrap_or_default();
        let run = super::stored_run_row(store, run_id)?;
        let handoff_artifact = detail["handoff_id"]
            .as_str()
            .and_then(|id| store.orchestration_artifact(id).ok().flatten())
            .map(artifact_view);
        let previous_dispatch_id = detail["old_dispatch_id"].as_str().map(str::to_owned);
        let new_dispatch_id = detail["new_dispatch_id"]
            .as_str()
            .or(receipt.subject_id.as_deref())
            .unwrap_or_default();
        let new_dispatch = store
            .orchestration_dispatch(new_dispatch_id)
            .map_err(store_error)?
            .ok_or_else(|| super::dispatch_not_found(new_dispatch_id))?;
        Ok(Some(RotateResult {
            request_id: req_check,
            repeated: true,
            run: run_view(run),
            handoff_artifact,
            previous_dispatch_id,
            new_dispatch: dispatch_view(new_dispatch),
        }))
    })
    .await?;
    if let Some(res) = repeated_res {
        return Ok(res);
    }

    let principal = ctx.principal.clone();
    let is_auto_kind = explicit_kind
        .as_deref()
        .is_none_or(|k| k.eq_ignore_ascii_case("auto"));
    if is_auto_kind {
        usage::refresh_missing_or_stale(&ctx.state, Duration::from_secs(3)).await;
    }
    let snapshots = ctx.state.usage.cached_snapshots(now_ms());
    let prepared = blocking(&ctx, move |store, agents| {
        let run = selected_run_row(store, &selector)?;
        require_run_scope(
            &principal,
            method,
            run.base_workspace_id.as_deref(),
            run.project_id.as_deref(),
        )?;
        if matches!(run.phase.as_str(), "completed" | "failed" | "cancelled") {
            return Err(ErrorBody::new(
                codes::ORCHESTRATION_INVALID_TRANSITION,
                format!(
                    "cannot rotate orchestrator for run `{}` in terminal phase `{}`",
                    run.id, run.phase
                ),
            ));
        }
        let base_ws_id = run
            .base_workspace_id
            .clone()
            .ok_or_else(|| invalid("orchestration.rotate requires base_workspace_id on run"))?;

        let live_dispatches = store
            .orchestration_live_dispatches(&run.id)
            .map_err(store_error)?;
        let old_orch_dispatch = live_dispatches
            .iter()
            .rev()
            .find(|d| d.role == "orchestrator" && d.session_id.is_some())
            .or_else(|| {
                live_dispatches
                    .iter()
                    .rev()
                    .find(|d| d.role == "orchestrator")
            })
            .cloned();
        let old_dispatch_id = old_orch_dispatch.as_ref().map(|d| d.id.clone());

        let bindings = store
            .orchestration_run_bindings(&run.id)
            .map_err(store_error)?;
        let old_session_id = old_orch_dispatch
            .as_ref()
            .and_then(|d| d.session_id.clone())
            .or_else(|| bindings.iter().rev().find_map(|b| b.session_id.clone()))
            .or_else(|| {
                let live_sessions = agents.list(None).ok()?;
                bindings.iter().rev().find_map(|b| {
                    let tid = b.terminal_id.as_deref()?;
                    live_sessions
                        .iter()
                        .find(|s| s.terminal_id.as_deref() == Some(tid))
                        .map(|s| s.id.clone())
                })
            });
        let old_session_info = old_session_id
            .as_deref()
            .and_then(|sid| agents.show(sid).ok());
        let old_terminal_id = old_session_info
            .as_ref()
            .and_then(|s| s.terminal_id.clone());
        let old_session_kind = old_session_info.map(|s| s.kind);
        let old_dispatch_kind = old_orch_dispatch.as_ref().map(|d| d.kind.clone());
        let fallback_kind = old_dispatch_kind.or(old_session_kind);

        let brief = summary.as_deref().unwrap_or(&run.title);
        let (kind, model, effort, reservation) = match explicit_kind {
            Some(kind_name) if !kind_name.eq_ignore_ascii_case("auto") => {
                let _ = agents.kinds();
                agents.declared_kind(&kind_name).map_err(ErrorBody::from)?;
                let (model, effort) = agent_routing::select_teamwork_model_and_effort(
                    agents,
                    &kind_name,
                    None,
                    OrchestrationRole::Orchestrator.as_str(),
                    brief,
                    false,
                    explicit_model.as_deref(),
                    explicit_effort.as_deref(),
                );
                (kind_name, model, effort, None)
            }
            _ => {
                let already_counted: HashSet<String> =
                    agents.active_working_session_kinds().into_keys().collect();
                let batch_loads =
                    super::effective_dispatch_loads(&already_counted, &live_dispatches);
                let routed = agent_routing::route_teamwork_worker(
                    agents,
                    store,
                    run.project_id.as_deref(),
                    OrchestrationRole::Orchestrator.as_str(),
                    brief,
                    false,
                    fallback_kind.as_deref(),
                    explicit_model.as_deref(),
                    explicit_effort.as_deref(),
                    &snapshots,
                    now_ms(),
                    &batch_loads,
                    &[],
                    true,
                )?;
                (
                    routed.kind,
                    routed.model,
                    routed.effort,
                    routed._reservation,
                )
            }
        };
        let permission_mode = old_session_id
            .as_deref()
            .and_then(|sid| agents.inherit_permission_mode_for(sid, &kind, false));

        let existing_handoffs = store
            .orchestration_artifacts(&run.id, Some(ArtifactKind::Handoff.as_str()), None)
            .map_err(store_error)?;
        let seq = existing_handoffs.len() + 1;
        let handoff_name = format!("rotation-{seq}");
        let handoff_id = new_id();
        let new_dispatch_id = new_id();

        let milestones = store
            .orchestration_milestones(&run.id, None)
            .map_err(store_error)?;
        let tasks = store
            .orchestration_tasks(&run.id, None)
            .map_err(store_error)?;
        let open_gates = store
            .orchestration_gates(&run.id, Some("pending"))
            .map_err(store_error)?;

        let handoff_markdown = preamble::render_handoff_markdown(
            &run,
            seq,
            summary.as_deref(),
            next_steps.as_deref(),
            &milestones,
            &tasks,
            &live_dispatches,
            &open_gates,
        );
        let rotation_prompt = preamble::render_rotation_prompt(
            &run,
            &new_dispatch_id,
            &handoff_id,
            &handoff_name,
            &handoff_markdown,
        );
        let now = now_ms();
        let handoff_artifact = OrchestrationArtifactRow {
            id: handoff_id,
            run_id: run.id.clone(),
            milestone_id: None,
            task_id: None,
            dispatch_id: old_dispatch_id.clone(),
            kind: ArtifactKind::Handoff.as_str().to_owned(),
            name: handoff_name.clone(),
            content: handoff_markdown,
            created_at: now,
            updated_at: now,
        };

        Ok(PreparedRotation {
            run,
            base_ws_id,
            kind,
            model,
            effort,
            permission_mode,
            _reservation: reservation,
            old_dispatch_id,
            old_session_id,
            old_terminal_id,
            handoff_artifact,
            handoff_name,
            rotation_prompt,
            new_dispatch_id,
        })
    })
    .await?;

    let _rotation_reservation = prepared._reservation;
    let prompt_path = preamble::prompt_path(
        ctx.state.profile.dir(),
        &prepared.run.id,
        &prepared.new_dispatch_id,
    );
    let pointer_prompt = preamble::build_pointer_prompt(
        &prompt_path,
        None,
        &prepared.run.id,
        &prepared.new_dispatch_id,
        OrchestrationRole::Orchestrator,
    )?;
    preamble::write_atomic(&prompt_path, &prepared.rotation_prompt)?;

    let grant = crate::features::agents::secret_grant(&ctx);
    let mut teamwork_env = BTreeMap::new();
    teamwork_env.insert("MASSORCA_RUN_ID".to_owned(), prepared.run.id.clone());
    teamwork_env.insert(
        "MASSORCA_DISPATCH_ID".to_owned(),
        prepared.new_dispatch_id.clone(),
    );
    teamwork_env.insert(
        "MASSORCA_ROLE".to_owned(),
        OrchestrationRole::Orchestrator.as_str().to_owned(),
    );
    let start_params = AgentStartParams {
        account: None,
        kind: prepared.kind.clone(),
        workspace: Some(prepared.base_ws_id.clone()),
        prompt: Some(pointer_prompt),
        args: Vec::new(),
        env: BTreeMap::new(),
        read_only: false,
        cols: None,
        rows: None,
        permission_mode: prepared.permission_mode.clone(),
        model: prepared.model.clone(),
        effort: prepared.effort.clone(),
        fast: None,
        trust_vendor_home: None,
        unlisted: true,
        side_question_of: None,
        wire_prompt: None,
        title: Some(format!("[orchestrator] {}", prepared.run.title)),
        request_id: Some(format!("teamwork:rotate:{}", prepared.new_dispatch_id)),
    };

    let new_session = blocking(&ctx, move |_store, agents| {
        agents
            .start_teamwork_session(start_params, teamwork_env, grant, false)
            .map_err(ErrorBody::from)
    })
    .await?;

    let now = now_ms();
    let new_dispatch_row = OrchestrationDispatchRow {
        id: prepared.new_dispatch_id.clone(),
        run_id: prepared.run.id.clone(),
        task_id: None,
        role: OrchestrationRole::Orchestrator.as_str().to_owned(),
        session_id: Some(new_session.id.clone()),
        workspace_id: Some(prepared.base_ws_id),
        kind: prepared.kind,
        model: prepared.model,
        effort: prepared.effort,
        branch: None,
        status: DispatchStatus::Running.as_str().to_owned(),
        attempt: 1,
        prompt_path: preamble::display_prompt_path(&prompt_path),
        summary: None,
        error: None,
        last_activity_at: Some(now),
        started_at: now,
        finished_at: None,
    };

    let req_apply = request.clone();
    let hash_apply = hash.clone();
    let run_id_apply = prepared.run.id.clone();
    let handoff_apply = prepared.handoff_artifact.clone();
    let handoff_name_apply = prepared.handoff_name.clone();
    let old_dispatch_apply = prepared.old_dispatch_id.clone();
    let old_session_apply = prepared.old_session_id.clone();
    let old_terminal_apply = prepared.old_terminal_id.clone();
    let new_session_id = new_session.id.clone();
    let new_terminal_id = new_session.terminal_id.clone();
    let apply_res = blocking(&ctx, move |store, _agents| {
        apply(
            store,
            &req_apply,
            method,
            &hash_apply,
            OrchestrationChange::RotateOrchestrator {
                run_id: run_id_apply.clone(),
                handoff: handoff_apply,
                old_dispatch_id: old_dispatch_apply,
                old_session_id: old_session_apply,
                old_terminal_id: old_terminal_apply,
                new_dispatch: new_dispatch_row,
                new_session_id,
                new_terminal_id,
            },
        )?;
        let run = super::stored_run_row(store, &run_id_apply)?;
        let handoff = store
            .orchestration_artifact_by_name(
                &run_id_apply,
                ArtifactKind::Handoff.as_str(),
                &handoff_name_apply,
            )
            .map_err(store_error)?
            .map(artifact_view);
        let new_disp = store
            .orchestration_dispatch(&prepared.new_dispatch_id)
            .map_err(store_error)?
            .ok_or_else(|| super::dispatch_not_found(&prepared.new_dispatch_id))?;
        Ok((run, handoff, new_disp))
    })
    .await;
    let (stored_run, stored_handoff, stored_dispatch) = match apply_res {
        Ok(res) => res,
        Err(err) => {
            let stop_sid = new_session.id;
            let _ = blocking(&ctx, move |_store, agents| {
                let _ = agents.stop(&stop_sid, true);
                Ok(())
            })
            .await;
            return Err(err);
        }
    };

    if let Some(old_sid) = prepared.old_session_id {
        let caller_is_old = ctx.principal.run().is_some_and(|r| r.session == old_sid);
        if caller_is_old {
            // Defer stopping the calling Orchestrator slightly so the CLI receives this RPC response cleanly.
            let agents = ctx.state.agents.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                let _ = tokio::task::spawn_blocking(move || agents.stop(&old_sid, false)).await;
            });
        } else {
            let _ = blocking(&ctx, move |_store, agents| {
                let _ = agents.stop(&old_sid, false);
                Ok(())
            })
            .await;
        }
    }

    publish_run_changed(&ctx.state, &stored_run.id);

    Ok(RotateResult {
        request_id: request,
        repeated: false,
        run: run_view(stored_run),
        handoff_artifact: stored_handoff,
        previous_dispatch_id: prepared.old_dispatch_id,
        new_dispatch: dispatch_view(stored_dispatch),
    })
}
