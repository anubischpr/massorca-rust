//! `skills.delete_preview`, `skills.delete`, and `skills.trash.{list,restore,purge}` (`skills-delete/1`, SKL-14).
//! All methods require host administration and are refused to agent runs (decision 0191).

use massorca_core_extensions::skills::{
    self as core, DeleteBlockReason, DeleteStatus, SkillDeleteError, SkillSourceKind, TrashStore,
};
use massorca_protocol::methods::skill_delete::{self as wire};
use massorca_protocol::methods::skills::SkillSourceKind as WireSourceKind;
use massorca_protocol::{ErrorBody, capabilities, codes};
use serde_json::json;

use crate::commands::{CommandDescriptor, command, no_args};
use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::skills::discovery_request;
use crate::owner::Owner;
use crate::permission::Permission;
use crate::registry::RegistrationHandle;

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    let cap = capabilities::SKILLS_DELETE;
    Ok(vec![
        registries.capabilities.register(cap, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            wire::PREVIEW,
            cap,
            Permission::HostAdmin,
            preview,
        )?,
        registries.methods.register(
            Owner::Core,
            wire::DELETE,
            cap,
            Permission::HostAdmin,
            delete,
        )?,
        registries.methods.register(
            Owner::Core,
            wire::TRASH_LIST,
            cap,
            Permission::HostAdmin,
            trash_list,
        )?,
        registries.methods.register(
            Owner::Core,
            wire::TRASH_RESTORE,
            cap,
            Permission::HostAdmin,
            trash_restore,
        )?,
        registries.methods.register(
            Owner::Core,
            wire::TRASH_PURGE,
            cap,
            Permission::HostAdmin,
            trash_purge,
        )?,
    ])
}

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    let ids_schema = json!({ "type": "object", "required": ["skill_ids"], "properties": { "skill_ids": { "type": "array", "items": { "type": "string" } } } });
    vec![
        command(
            "skills.delete-preview",
            "Preview safe deletion of discovered local skills",
            wire::PREVIEW,
            ids_schema,
        ),
        command(
            "skills.delete",
            "Move eligible local skills into profile trash using a preview guard token",
            wire::DELETE,
            json!({ "type": "object", "required": ["skill_ids", "guard_token"], "properties": { "skill_ids": { "type": "array", "items": { "type": "string" } }, "guard_token": { "type": "string" } } }),
        ),
        command(
            "skills.trash.list",
            "List deleted skills currently kept in profile trash",
            wire::TRASH_LIST,
            no_args(),
        ),
        command(
            "skills.trash.restore",
            "Restore a deleted skill from profile trash back to its original root",
            wire::TRASH_RESTORE,
            json!({ "type": "object", "required": ["trash_id"], "properties": { "trash_id": { "type": "string" } } }),
        ),
        command(
            "skills.trash.purge",
            "Permanently delete trashed skills manually",
            wire::TRASH_PURGE,
            json!({ "type": "object", "properties": { "trash_ids": { "type": "array", "items": { "type": "string" } }, "all": { "type": "boolean" } } }),
        ),
    ]
}

async fn preview(
    ctx: RequestCtx,
    params: wire::SkillsDeletePreviewParams,
) -> Result<wire::SkillsDeletePreviewResult, ErrorBody> {
    let request = discovery_request(&ctx, Vec::new()).await?;
    let plan = run(move || core::preview_delete(&request, &params.skill_ids)).await?;
    Ok(wire::SkillsDeletePreviewResult {
        entries: plan
            .entries
            .into_iter()
            .map(|e| wire::SkillDeletePlanEntry {
                skill_id: e.skill_id,
                name: e.name,
                source_kind: e.source_kind.map(wire_source_kind),
                path: e.directory_path.map(|p| p.to_string_lossy().into_owned()),
                eligible: e.block_reason.is_none(),
                block_reason: e.block_reason.map(wire_block_reason),
            })
            .collect(),
        guard_token: plan.guard_token,
    })
}

async fn delete(
    ctx: RequestCtx,
    params: wire::SkillsDeleteParams,
) -> Result<wire::SkillsDeleteResult, ErrorBody> {
    let request = discovery_request(&ctx, Vec::new()).await?;
    let store = trash_store(&ctx);
    let entries =
        run(move || core::execute_delete(&request, &store, &params.skill_ids, &params.guard_token))
            .await?;
    ctx.state.skills.invalidate();
    Ok(wire::SkillsDeleteResult {
        entries: entries
            .into_iter()
            .map(|e| wire::SkillDeleteEntryResult {
                skill_id: e.skill_id,
                name: e.name,
                status: match e.status {
                    DeleteStatus::Deleted => wire::SkillDeleteStatus::Deleted,
                    DeleteStatus::Skipped => wire::SkillDeleteStatus::Skipped,
                    DeleteStatus::Failed => wire::SkillDeleteStatus::Failed,
                },
                trash_id: e.trash_id,
                block_reason: e.block_reason.map(wire_block_reason),
                error: e.error,
            })
            .collect(),
    })
}

async fn trash_list(
    ctx: RequestCtx,
    _: wire::SkillsTrashListParams,
) -> Result<wire::SkillsTrashListResult, ErrorBody> {
    let store = trash_store(&ctx);
    let entries = run(move || core::list_trash(&store)).await?;
    Ok(wire::SkillsTrashListResult {
        entries: entries
            .into_iter()
            .map(|e| {
                let source_kind = wire_source_kind(e.kind());
                wire::SkillTrashEntry {
                    trash_id: e.trash_id,
                    skill_id: e.skill_id,
                    name: e.name,
                    source_kind,
                    source_label: e.source_label,
                    original_path: e.original_path.to_string_lossy().into_owned(),
                    deleted_at: e.deleted_at_ms,
                }
            })
            .collect(),
    })
}

async fn trash_restore(
    ctx: RequestCtx,
    params: wire::SkillsTrashRestoreParams,
) -> Result<wire::SkillsTrashRestoreResult, ErrorBody> {
    let request = discovery_request(&ctx, Vec::new()).await?;
    let allowed = core::allowed_delete_roots(&request);
    let store = trash_store(&ctx);
    let r = run(move || core::restore_trash(&store, &allowed, &params.trash_id)).await?;
    ctx.state.skills.invalidate();
    Ok(wire::SkillsTrashRestoreResult {
        trash_id: r.trash_id,
        name: r.name,
        restored_path: r.original_path.to_string_lossy().into_owned(),
    })
}

async fn trash_purge(
    ctx: RequestCtx,
    params: wire::SkillsTrashPurgeParams,
) -> Result<wire::SkillsTrashPurgeResult, ErrorBody> {
    let store = trash_store(&ctx);
    let (purged_ids, failed) =
        run(move || core::purge_trash(&store, &params.trash_ids, params.all)).await?;
    Ok(wire::SkillsTrashPurgeResult {
        purged_ids,
        failed: failed
            .into_iter()
            .map(|(trash_id, error)| wire::SkillTrashPurgeFailure { trash_id, error })
            .collect(),
    })
}

fn trash_store(ctx: &RequestCtx) -> TrashStore {
    TrashStore::in_profile(ctx.state.profile.dir())
}

async fn run<T: Send + 'static>(
    call: impl FnOnce() -> Result<T, SkillDeleteError> + Send + 'static,
) -> Result<T, ErrorBody> {
    match tokio::task::spawn_blocking(call).await {
        Ok(Ok(val)) => Ok(val),
        Ok(Err(err)) => Err(map_error(err)),
        Err(_) => Err(ErrorBody::new(
            codes::INTERNAL,
            "skill deletion task failed",
        )),
    }
}

fn map_error(err: SkillDeleteError) -> ErrorBody {
    let msg = err.to_string();
    let code = match &err {
        SkillDeleteError::InvalidInput(_) => codes::REQUEST_INVALID_PARAMS,
        SkillDeleteError::BatchLimitExceeded { .. } | SkillDeleteError::UnsafeTarget(_) => {
            codes::SKILL_DELETE_UNSAFE
        }
        SkillDeleteError::GuardMismatch => codes::SKILL_DELETE_GUARD_MISMATCH,
        SkillDeleteError::Busy => codes::SKILL_DELETE_BUSY,
        SkillDeleteError::TrashNotFound(_) => codes::SKILL_TRASH_NOT_FOUND,
        SkillDeleteError::RestoreConflict(_) => codes::SKILL_TRASH_RESTORE_CONFLICT,
        SkillDeleteError::InvalidRecord(_) => codes::SKILL_RECORD_INVALID,
        SkillDeleteError::Io { .. } | SkillDeleteError::Store(_) => codes::INTERNAL,
    };
    ErrorBody::new(code, msg)
}

fn wire_source_kind(kind: SkillSourceKind) -> WireSourceKind {
    match kind {
        SkillSourceKind::Home => WireSourceKind::Home,
        SkillSourceKind::Repo => WireSourceKind::Repo,
        SkillSourceKind::Bundled => WireSourceKind::Bundled,
        SkillSourceKind::Plugin => WireSourceKind::Plugin,
    }
}

fn wire_block_reason(reason: DeleteBlockReason) -> wire::SkillDeleteBlockReason {
    match reason {
        DeleteBlockReason::NotFound => wire::SkillDeleteBlockReason::NotFound,
        DeleteBlockReason::Bundled => wire::SkillDeleteBlockReason::Bundled,
        DeleteBlockReason::Plugin => wire::SkillDeleteBlockReason::Plugin,
        DeleteBlockReason::Symlink => wire::SkillDeleteBlockReason::Symlink,
        DeleteBlockReason::OutsideRoots => wire::SkillDeleteBlockReason::OutsideRoots,
        DeleteBlockReason::Unreadable => wire::SkillDeleteBlockReason::Unreadable,
    }
}
