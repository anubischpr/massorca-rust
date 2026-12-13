use massorca_core_store::{
    OrchestrationArtifactRow, OrchestrationChange, OrchestrationRequestRow, Store, new_id, now_ms,
};
use massorca_protocol::ErrorBody;
use massorca_protocol::methods::orchestration::{
    self, ArtifactKind, ArtifactList, ArtifactListParams, ArtifactMutation, ArtifactReadParams,
    ArtifactWriteParams, MAX_BODY_LEN, MAX_TITLE_LEN, RunArtifact,
};
use serde_json::json;

use crate::context::RequestCtx;
use crate::features::teams::{blocking, invalid, optional_text, store_error};
use crate::permission::require_run_scope;

use super::{
    apply, artifact_not_found, artifact_view, capped, check_selector_place_scope, earlier,
    params_hash, publish_run_changed, request_id_of, require_receipt_scope, run_view,
    selected_run_row, stored_run_row,
};

fn artifact_answer(
    store: &Store,
    request: String,
    receipt: &OrchestrationRequestRow,
    repeated: bool,
) -> Result<ArtifactMutation, ErrorBody> {
    let artifact = store
        .orchestration_artifact(receipt.subject_id.as_deref().unwrap_or_default())
        .map_err(store_error)?
        .map(artifact_view);
    Ok(ArtifactMutation {
        request_id: request,
        repeated,
        record_gone: artifact.is_none(),
        artifact,
    })
}

fn settable_artifact_kind(kind: ArtifactKind) -> Result<ArtifactKind, ErrorBody> {
    if kind == ArtifactKind::Unknown {
        let words: Vec<&str> = ArtifactKind::ALL.iter().map(|k| k.as_str()).collect();
        return Err(invalid(format!(
            "artifact kind must be one of: {}",
            words.join(", ")
        )));
    }
    Ok(kind)
}

pub(super) async fn artifact_write(
    ctx: RequestCtx,
    params: ArtifactWriteParams,
) -> Result<ArtifactMutation, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let kind = settable_artifact_kind(params.kind)?;
    let Some(name) = optional_text(Some(params.name)) else {
        return Err(invalid("artifact name must not be empty"));
    };
    let name = capped(name, MAX_TITLE_LEN, "name")?;
    let content = capped(params.content, MAX_BODY_LEN, "content")?;
    let milestone_id = optional_text(params.milestone_id);
    let task_id = optional_text(params.task_id);
    let dispatch_id = optional_text(params.dispatch_id);
    let selector = params.selector;

    let hash = params_hash(&json!({
        "run": selector.run,
        "terminal": selector.terminal,
        "session_id": selector.session_id,
        "milestone_id": milestone_id,
        "task_id": task_id,
        "dispatch_id": dispatch_id,
        "kind": kind.as_str(),
        "name": name,
        "content": content,
    }));
    let method = orchestration::ARTIFACT_WRITE;
    let principal = ctx.principal.clone();
    let (looked, looked_hash) = (request.clone(), hash.clone());
    let first = blocking(&ctx, move |store, _agents| {
        let Some(receipt) = earlier(store, &looked, method, &looked_hash)? else {
            return Ok(None);
        };
        require_receipt_scope(store, &principal, method, &receipt)?;
        artifact_answer(store, looked, &receipt, true).map(Some)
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
        let row = OrchestrationArtifactRow {
            id: new_id(),
            run_id: run.id,
            milestone_id,
            task_id,
            dispatch_id,
            kind: kind.as_str().to_owned(),
            name,
            content,
            created_at: now,
            updated_at: now,
        };
        let (receipt, repeated) = apply(
            store,
            &request,
            method,
            &hash,
            OrchestrationChange::UpsertArtifact(row),
        )?;
        artifact_answer(store, request, &receipt, repeated)
    })
    .await?;

    if !mutation.repeated
        && let Some(ref artifact) = mutation.artifact
    {
        publish_run_changed(&ctx.state, &artifact.run_id);
    }
    Ok(mutation)
}

pub(super) async fn artifact_read(
    ctx: RequestCtx,
    params: ArtifactReadParams,
) -> Result<RunArtifact, ErrorBody> {
    let method = orchestration::ARTIFACT_READ;
    if let Some(artifact_id) = optional_text(params.artifact) {
        let principal = ctx.principal.clone();
        return blocking(&ctx, move |store, _agents| {
            let row = store
                .orchestration_artifact(&artifact_id)
                .map_err(store_error)?
                .ok_or_else(|| artifact_not_found(&artifact_id))?;
            let run = stored_run_row(store, &row.run_id)?;
            require_run_scope(
                &principal,
                method,
                run.base_workspace_id.as_deref(),
                run.project_id.as_deref(),
            )?;
            Ok(artifact_view(row))
        })
        .await;
    }

    let Some(kind) = params.kind else {
        return Err(invalid("pass artifact id, or kind and name"));
    };
    let kind = settable_artifact_kind(kind)?;
    let Some(name) = optional_text(params.name) else {
        return Err(invalid("pass artifact id, or kind and name"));
    };
    check_selector_place_scope(&ctx, &params.selector, method).await?;
    let principal = ctx.principal.clone();
    blocking(&ctx, move |store, _agents| {
        let run = selected_run_row(store, &params.selector)?;
        require_run_scope(
            &principal,
            method,
            run.base_workspace_id.as_deref(),
            run.project_id.as_deref(),
        )?;
        let row = store
            .orchestration_artifact_by_name(&run.id, kind.as_str(), &name)
            .map_err(store_error)?
            .ok_or_else(|| artifact_not_found(&format!("{}:{name}", kind.as_str())))?;
        Ok(artifact_view(row))
    })
    .await
}

pub(super) async fn artifact_list(
    ctx: RequestCtx,
    params: ArtifactListParams,
) -> Result<ArtifactList, ErrorBody> {
    let kind = params.kind.map(settable_artifact_kind).transpose()?;
    let milestone_id = optional_text(params.milestone_id);
    let method = orchestration::ARTIFACT_LIST;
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
        let rows = store
            .orchestration_artifacts(
                &run.id,
                kind.map(ArtifactKind::as_str),
                milestone_id.as_deref(),
            )
            .map_err(store_error)?;
        Ok(ArtifactList {
            run,
            artifacts: rows.into_iter().map(artifact_view).collect(),
        })
    })
    .await
}
