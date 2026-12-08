//! Prototype capture catalog and persistent element annotations (`prototype.list`, `prototype.get`,
//! `prototype.annotate`), offered with `prototypes/1` (PROTO-02, WS-41, decision 0255).

pub(super) mod commands;

use std::collections::HashMap;
use std::path::Path;

use massorca_core_files::prototypes::{
    AnnotateSetInput, DirectionRecord, PinMutationKind, PrototypeContractError,
    PrototypeFileCategory, PrototypePinRecord, PrototypeSetRecord, annotate_prototype_set,
    read_prototype_set, scan_workspace_prototypes, validate_request_id,
};
use massorca_core_store::now_ms;
use massorca_protocol::methods::events::{ChangeEvent, TOPIC_PROTOTYPES_CHANGED};
use massorca_protocol::methods::prototypes::{
    self, PrototypeAnnotateParams, PrototypeAnnotateResult, PrototypeAnnotationAction,
    PrototypeCapturedFile, PrototypeDirectionSummary, PrototypeDirectionVersion, PrototypeFileKind,
    PrototypeGetParams, PrototypeList, PrototypeListParams, PrototypePin, PrototypeSet,
    PrototypeSetSummary,
};
use massorca_protocol::methods::workspaces::Workspace;
use massorca_protocol::{ErrorBody, capabilities, codes};

use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::workspace_domain::{blocking, shared};
use crate::owner::Owner;
use crate::permission::{Permission, require_run_scope};
use crate::registry::RegistrationHandle;

const MAX_CATALOG_SETS: usize = 512;

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    Ok(vec![
        registries
            .capabilities
            .register(capabilities::PROTOTYPES, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            prototypes::LIST,
            capabilities::PROTOTYPES,
            Permission::Read,
            list,
        )?,
        registries.methods.register(
            Owner::Core,
            prototypes::GET,
            capabilities::PROTOTYPES,
            Permission::Read,
            get,
        )?,
        registries.methods.register(
            Owner::Core,
            prototypes::ANNOTATE,
            capabilities::PROTOTYPES,
            Permission::Workspace,
            annotate,
        )?,
    ])
}

async fn list(ctx: RequestCtx, params: PrototypeListParams) -> Result<PrototypeList, ErrorBody> {
    let (workspaces, projects) =
        workspaces_in_scope(&ctx, prototypes::LIST, params.workspace, params.project).await?;
    let agent_filter = params
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let include_archived = params.include_archived;

    let scanned = tokio::task::spawn_blocking(move || {
        let mut results: Vec<(Workspace, PrototypeSetRecord)> = Vec::new();
        let mut truncated = false;
        for ws in workspaces {
            let scan =
                scan_workspace_prototypes(Path::new(&ws.path)).map_err(map_contract_error)?;
            if scan.truncated {
                truncated = true;
            }
            for set in scan.sets {
                results.push((ws.clone(), set));
            }
        }
        Ok::<_, ErrorBody>((results, truncated))
    })
    .await
    .map_err(|err| ErrorBody::new(codes::INTERNAL, format!("prototype scan failed: {err}")))??;

    let (records, mut truncated) = scanned;
    let mut summaries = Vec::new();
    for (ws, mut record) in records {
        fill_session_agent(&ctx, &mut record);
        if let Some(ref wanted_agent) = agent_filter {
            let matches = record
                .agent
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(wanted_agent));
            if !matches {
                continue;
            }
        }
        if !include_archived && record.archived {
            continue;
        }
        summaries.push(to_summary(&ws, &projects, &record));
    }

    summaries.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| b.id.cmp(&a.id))
            .then_with(|| a.workspace_id.cmp(&b.workspace_id))
    });
    if summaries.len() > MAX_CATALOG_SETS {
        summaries.truncate(MAX_CATALOG_SETS);
        truncated = true;
    }

    let active_count =
        u32::try_from(summaries.iter().filter(|s| !s.archived).count()).unwrap_or(u32::MAX);

    Ok(PrototypeList {
        sets: summaries,
        active_count,
        truncated,
    })
}

async fn get(ctx: RequestCtx, params: PrototypeGetParams) -> Result<PrototypeSet, ErrorBody> {
    let id = validate_request_id(&params.id)
        .map_err(map_contract_error)?
        .to_owned();
    let (workspace, projects) =
        resolve_set_workspace(&ctx, prototypes::GET, &id, params.workspace).await?;
    let include_html = params.include_html;
    let ws_path = workspace.path.clone();

    let mut record = tokio::task::spawn_blocking(move || {
        read_prototype_set(Path::new(&ws_path), &id, include_html).map_err(map_contract_error)
    })
    .await
    .map_err(|err| ErrorBody::new(codes::INTERNAL, format!("prototype read failed: {err}")))??;

    fill_session_agent(&ctx, &mut record);
    Ok(to_full_set(&workspace, &projects, record))
}

async fn annotate(
    ctx: RequestCtx,
    params: PrototypeAnnotateParams,
) -> Result<PrototypeAnnotateResult, ErrorBody> {
    let id = validate_request_id(&params.id)
        .map_err(map_contract_error)?
        .to_owned();
    let action = match params.action {
        PrototypeAnnotationAction::Upsert => PinMutationKind::Upsert,
        PrototypeAnnotationAction::Delete => PinMutationKind::Delete,
        PrototypeAnnotationAction::Unknown => {
            return Err(ErrorBody::new(
                codes::REQUEST_INVALID_PARAMS,
                "unsupported annotation action; expected `upsert` or `delete`",
            ));
        }
    };

    let (workspace, _) =
        resolve_set_workspace(&ctx, prototypes::ANNOTATE, &id, params.workspace).await?;
    let ws_path = workspace.path.clone();
    let input = AnnotateSetInput {
        id: id.clone(),
        action,
        pin_id: params.pin_id,
        direction: params.direction,
        version: params.version,
        selector: params.selector,
        element_kind: params.element_kind,
        label: params.label,
        note: params.note,
        edits: params.edits,
        replace_edits: params.replace_edits,
        viewport: params.viewport,
        x: params.x,
        y: params.y,
        attachment: params.attachment,
        now_ms: now_ms(),
    };

    let outcome = tokio::task::spawn_blocking(move || {
        annotate_prototype_set(Path::new(&ws_path), input).map_err(map_contract_error)
    })
    .await
    .map_err(|err| {
        ErrorBody::new(codes::INTERNAL, format!("prototype annotate failed: {err}"))
    })??;

    ctx.state.events.publish(ChangeEvent {
        topic: TOPIC_PROTOTYPES_CHANGED.to_owned(),
        id: workspace.id.clone(),
    });

    Ok(PrototypeAnnotateResult {
        id,
        workspace_id: workspace.id,
        action: params.action,
        pin: Some(to_protocol_pin(&outcome.pin)),
        pins: outcome.pins.iter().map(to_protocol_pin).collect(),
    })
}

async fn workspaces_in_scope(
    ctx: &RequestCtx,
    method: &str,
    workspace_selector: Option<String>,
    project_selector: Option<String>,
) -> Result<(Vec<Workspace>, HashMap<String, String>), ErrorBody> {
    let domain = shared(ctx);
    let projects_list = {
        let domain = domain.clone();
        blocking(move || domain.list_projects()).await?
    };
    let projects: HashMap<String, String> =
        projects_list.into_iter().map(|p| (p.id, p.name)).collect();

    let project_id = match project_selector {
        Some(sel) => {
            let domain = domain.clone();
            let resolved = blocking(move || domain.show_project(&sel)).await?;
            require_run_scope(&ctx.principal, method, None, Some(&resolved.id))?;
            Some(resolved.id)
        }
        None => None,
    };

    if let Some(ws_sel) = workspace_selector {
        let workspace = blocking(move || domain.show_workspace(&ws_sel)).await?;
        require_run_scope(
            &ctx.principal,
            method,
            Some(&workspace.id),
            Some(&workspace.project_id),
        )?;
        if let Some(ref pid) = project_id
            && workspace.project_id != *pid
        {
            return Ok((Vec::new(), projects));
        }
        return Ok((vec![workspace], projects));
    }

    let pid_filter = project_id.clone();
    let all = blocking(move || domain.list_workspaces(pid_filter.as_deref())).await?;
    let mut allowed = Vec::with_capacity(all.len());
    for ws in all {
        if require_run_scope(&ctx.principal, method, Some(&ws.id), Some(&ws.project_id)).is_ok() {
            allowed.push(ws);
        }
    }
    Ok((allowed, projects))
}

async fn resolve_set_workspace(
    ctx: &RequestCtx,
    method: &str,
    id: &str,
    workspace_selector: Option<String>,
) -> Result<(Workspace, HashMap<String, String>), ErrorBody> {
    let (workspaces, projects) =
        workspaces_in_scope(ctx, method, workspace_selector.clone(), None).await?;
    if workspace_selector.is_some() {
        let workspace = workspaces.into_iter().next().ok_or_else(|| {
            ErrorBody::new(
                codes::PROTOTYPE_NOT_FOUND,
                format!("no prototype set with id `{id}`"),
            )
        })?;
        return Ok((workspace, projects));
    }

    let set_id = id.to_owned();
    let matches = tokio::task::spawn_blocking(move || {
        let mut found = Vec::new();
        for ws in workspaces {
            match read_prototype_set(Path::new(&ws.path), &set_id, false) {
                Ok(_) => found.push(ws),
                Err(PrototypeContractError::NotFound { .. }) => {}
                Err(err) => return Err(map_contract_error(err)),
            }
        }
        Ok::<_, ErrorBody>(found)
    })
    .await
    .map_err(|err| ErrorBody::new(codes::INTERNAL, format!("prototype lookup failed: {err}")))??;

    match matches.len() {
        0 => Err(ErrorBody::new(
            codes::PROTOTYPE_NOT_FOUND,
            format!("no prototype set with id `{id}`"),
        )),
        1 => Ok((matches.into_iter().next().expect("one match"), projects)),
        _ => {
            let names: Vec<String> = matches
                .iter()
                .map(|ws| format!("{} ({})", ws.name, ws.id))
                .collect();
            Err(ErrorBody::new(
                codes::SELECTOR_AMBIGUOUS,
                format!(
                    "prototype set `{id}` exists in multiple workspaces ({}); pass `workspace` to disambiguate",
                    names.join(", ")
                ),
            ))
        }
    }
}

fn fill_session_agent(ctx: &RequestCtx, record: &mut PrototypeSetRecord) {
    if record.agent.is_some() {
        return;
    }
    if let Some(ref session_id) = record.session_id
        && let Ok(session) = ctx.state.agents.show(session_id)
    {
        record.agent = Some(session.kind);
    }
}

fn to_summary(
    ws: &Workspace,
    projects: &HashMap<String, String>,
    record: &PrototypeSetRecord,
) -> PrototypeSetSummary {
    let project_id = record
        .project_id
        .clone()
        .or_else(|| Some(ws.project_id.clone()));
    let project_name = record.project_name.clone().or_else(|| {
        project_id
            .as_deref()
            .and_then(|pid| projects.get(pid).cloned())
    });

    PrototypeSetSummary {
        id: record.id.clone(),
        workspace_id: ws.id.clone(),
        workspace_name: Some(ws.name.clone()),
        project_id,
        project_name,
        title: record.title.clone(),
        prompt: record.prompt.clone(),
        agent: record.agent.clone(),
        session_id: record.session_id.clone(),
        main_direction: record.main_direction.clone(),
        direction_count: u32::try_from(record.directions.len()).unwrap_or(u32::MAX),
        directions: record.directions.iter().map(to_direction_summary).collect(),
        pin_count: u32::try_from(record.pins.len()).unwrap_or(u32::MAX),
        file_count: u32::try_from(record.captured_files.len()).unwrap_or(u32::MAX),
        archived: record.archived,
        design_system_mode: record.design_system_mode.clone(),
        design_system_version: record.design_system_version,
        folder: record.folder.clone(),
        created_at_ms: record.created_at_ms,
        updated_at_ms: record.updated_at_ms,
    }
}

fn to_full_set(
    ws: &Workspace,
    projects: &HashMap<String, String>,
    record: PrototypeSetRecord,
) -> PrototypeSet {
    let summary = to_summary(ws, projects, &record);
    let captured_files = record
        .captured_files
        .into_iter()
        .map(|f| PrototypeCapturedFile {
            path: f.path,
            workspace_path: f.workspace_path,
            kind: match f.kind {
                PrototypeFileCategory::Html => PrototypeFileKind::Html,
                PrototypeFileCategory::Manifest => PrototypeFileKind::Manifest,
                PrototypeFileCategory::Directions => PrototypeFileKind::Directions,
                PrototypeFileCategory::Annotations => PrototypeFileKind::Annotations,
                PrototypeFileCategory::MergePlan => PrototypeFileKind::MergePlan,
                PrototypeFileCategory::Attachment => PrototypeFileKind::Attachment,
                PrototypeFileCategory::Other => PrototypeFileKind::Other,
            },
            size_bytes: f.size_bytes,
        })
        .collect();
    let pins = record.pins.iter().map(to_protocol_pin).collect();
    PrototypeSet {
        set: summary,
        captured_files,
        pins,
        has_merge_plan: record.has_merge_plan,
        direction_html: record.direction_html,
    }
}

fn to_direction_summary(dir: &DirectionRecord) -> PrototypeDirectionSummary {
    PrototypeDirectionSummary {
        letter: dir.letter.clone(),
        name: dir.name.clone(),
        tradeoff: dir.tradeoff.clone(),
        file: dir.file.clone(),
        latest_version: dir.latest_version,
        versions: dir
            .versions
            .iter()
            .map(|v| PrototypeDirectionVersion {
                version: v.version,
                file: v.file.clone(),
                size_bytes: v.size_bytes,
            })
            .collect(),
        starred: dir.starred,
        is_main: dir.is_main,
    }
}

fn to_protocol_pin(pin: &PrototypePinRecord) -> PrototypePin {
    PrototypePin {
        id: pin.id.clone(),
        direction: pin.direction.clone(),
        version: pin.version,
        selector: pin.selector.clone(),
        element_kind: pin.element_kind.clone(),
        label: pin.label.clone(),
        note: pin.note.clone(),
        edits: pin.edits.clone(),
        viewport: pin.viewport.clone(),
        x: pin.x,
        y: pin.y,
        attachment: pin.attachment.clone(),
        created_at_ms: pin.created_at_ms,
        updated_at_ms: pin.updated_at_ms,
    }
}

fn map_contract_error(err: PrototypeContractError) -> ErrorBody {
    match err {
        PrototypeContractError::NotFound { .. } => {
            ErrorBody::new(codes::PROTOTYPE_NOT_FOUND, err.to_string())
        }
        PrototypeContractError::PinNotFound { .. } => {
            ErrorBody::new(codes::PROTOTYPE_PIN_NOT_FOUND, err.to_string())
        }
        PrototypeContractError::InvalidManifest { .. } => {
            ErrorBody::new(codes::PROTOTYPE_INVALID_MANIFEST, err.to_string())
        }
        PrototypeContractError::InvalidPath { .. }
        | PrototypeContractError::InvalidParams { .. } => {
            ErrorBody::new(codes::REQUEST_INVALID_PARAMS, err.to_string())
        }
        PrototypeContractError::OutsideWorkspace { .. } => {
            ErrorBody::new(codes::FILE_OUTSIDE_WORKSPACE, err.to_string())
        }
        PrototypeContractError::GitFolder { .. } => {
            ErrorBody::new(codes::FILE_GIT_FOLDER, err.to_string())
        }
        PrototypeContractError::Io { .. } => {
            ErrorBody::new(codes::FILE_UNREADABLE, err.to_string())
        }
    }
}
