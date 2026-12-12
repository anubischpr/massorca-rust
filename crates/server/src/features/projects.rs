//! `project.add`, `project.list`, `project.show`, `project.inspect`, `project.remove` and `project.set_base` (capability `projects/1`), `project.update` (capability `project-update/1`, with `project-icon-color/1` for a Lucide icon's colour and `project-icon-refresh/1` for `refresh_icon`) `project.init_git` (capability `project-init-git/1`) and `project.clone` (capability `project-clone/1`), over the workspace domain.

pub(super) mod commands;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use massorca_core_git::CLONE_TIMEOUT;
use massorca_core_workspace::Workspaces;
use massorca_protocol::methods::events::{
    TOPIC_PROJECT_ADDED, TOPIC_PROJECT_CHANGED, TOPIC_PROJECT_REMOVED, TOPIC_WORKSPACE_REMOVED,
    TOPIC_WORKSPACE_UPDATED,
};
use massorca_protocol::methods::projects::{
    self, Project, ProjectAddParams, ProjectCloneParams, ProjectComponentOverride,
    ProjectComponentOverrideList, ProjectComponentSetParams, ProjectFolder, ProjectFolderAddParams,
    ProjectFolderList, ProjectFolderRemoveParams, ProjectInspectParams, ProjectInspection,
    ProjectKind, ProjectList, ProjectRef, ProjectRemoveParams, ProjectSetBaseParams,
    ProjectUpdateParams,
};
use massorca_protocol::methods::terminals::TerminalState;
use massorca_protocol::methods::workspaces::{Workspace, WorkspaceState};
use massorca_protocol::{ErrorBody, capabilities, codes};

use crate::context::{AppState, Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::NoParams;
use crate::features::config::{PROJECTS_FETCH_OWNER_AVATAR, workspace_layout};
use crate::features::git::{git_runner, remote_error};
use crate::features::workspace_domain::{
    blocking, core_setting, for_mutation, publish, publish_in, shared,
};
use crate::owner::Owner;
use crate::owner_avatar::fetch_owner_avatar;
use crate::permission::{Permission, scope_project_list};
use crate::registry::RegistrationHandle;

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    Ok(vec![
        registries
            .capabilities
            .register(capabilities::PROJECTS, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            projects::ADD,
            capabilities::PROJECTS,
            Permission::Workspace,
            add,
        )?,
        registries.methods.register(
            Owner::Core,
            projects::LIST,
            capabilities::PROJECTS,
            Permission::Read,
            list,
        )?,
        registries.methods.register(
            Owner::Core,
            projects::SHOW,
            capabilities::PROJECTS,
            Permission::Read,
            show,
        )?,
        registries.methods.register(
            Owner::Core,
            projects::INSPECT,
            capabilities::PROJECTS,
            Permission::Read,
            inspect,
        )?,
        registries.methods.register(
            Owner::Core,
            projects::REMOVE,
            capabilities::PROJECTS,
            Permission::Workspace,
            remove,
        )?,
        registries.methods.register(
            Owner::Core,
            projects::SET_BASE,
            capabilities::PROJECTS,
            Permission::Workspace,
            set_base,
        )?,
        registries
            .capabilities
            .register(capabilities::PROJECT_UPDATE, Owner::Core)?,
        registries
            .capabilities
            .register(capabilities::PROJECT_ICON_COLOR, Owner::Core)?,
        registries
            .capabilities
            .register(capabilities::PROJECT_ICON_REFRESH, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            projects::UPDATE,
            capabilities::PROJECT_UPDATE,
            Permission::Workspace,
            update,
        )?,
        registries
            .capabilities
            .register(capabilities::PROJECT_INIT_GIT, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            projects::INIT_GIT,
            capabilities::PROJECT_INIT_GIT,
            Permission::Workspace,
            init_git,
        )?,
        registries
            .capabilities
            .register(capabilities::PROJECT_CLONE, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            projects::CLONE,
            capabilities::PROJECT_CLONE,
            Permission::Workspace,
            clone,
        )?,
        registries.methods.register(
            Owner::Core,
            projects::FOLDERS_LIST,
            capabilities::PROJECTS,
            Permission::Read,
            folders_list,
        )?,
        registries.methods.register(
            Owner::Core,
            projects::FOLDERS_ADD,
            capabilities::PROJECTS,
            Permission::Workspace,
            folders_add,
        )?,
        registries.methods.register(
            Owner::Core,
            projects::FOLDERS_REMOVE,
            capabilities::PROJECTS,
            Permission::Workspace,
            folders_remove,
        )?,
        registries.methods.register(
            Owner::Core,
            projects::COMPONENTS_LIST,
            capabilities::PROJECTS,
            Permission::Read,
            components_list,
        )?,
        registries.methods.register(
            Owner::Core,
            projects::COMPONENTS_SET,
            capabilities::PROJECTS,
            Permission::Workspace,
            components_set,
        )?,
    ])
}

async fn add(ctx: RequestCtx, params: ProjectAddParams) -> Result<Project, ErrorBody> {
    let layout = workspace_layout(&ctx).await?;
    let domain = for_mutation(&ctx).await?.with_layout(layout);
    let project = blocking(move || domain.add_project(params)).await?;
    publish(&ctx, TOPIC_PROJECT_ADDED, &project.id);
    fill_avatar_in_background(Arc::clone(&ctx.state), project.id.clone());
    Ok(project)
}

/// Fills a project's icon from its GitHub owner's avatar after `project.add` has answered, so the add waits for nothing
/// and a failed fetch leaves the project as it was (decision 0182).
fn fill_avatar_in_background(state: Arc<AppState>, project: String) {
    tokio::spawn(async move {
        if !avatar_fetch_enabled(&state).await {
            return;
        }
        let transport = Arc::clone(&state.avatar);
        let domain = Arc::clone(&state.workspaces);
        let filled = tokio::task::spawn_blocking(move || {
            let fetch = |owner: &str| fetch_owner_avatar(transport.as_ref(), owner);
            domain.fill_project_avatar(&project, &fetch)
        })
        .await;
        if let Ok(Ok(Some(filled))) = filled {
            publish_in(&state, TOPIC_PROJECT_CHANGED, &filled.id);
        }
    });
}

/// Whether `projects.fetch_owner_avatar` lets the service fetch an avatar; a setting that cannot be read lets none.
async fn avatar_fetch_enabled(state: &AppState) -> bool {
    core_setting(state, PROJECTS_FETCH_OWNER_AVATAR)
        .await
        .is_ok_and(|value| value.as_bool() != Some(false))
}

async fn list(ctx: RequestCtx, _params: NoParams) -> Result<ProjectList, ErrorBody> {
    let domain = shared(&ctx);
    let projects = blocking(move || domain.list_projects()).await?;
    // A run sees only its own project (decision 0191, G-d).
    Ok(scope_project_list(&ctx.principal, ProjectList { projects }))
}

async fn show(ctx: RequestCtx, params: ProjectRef) -> Result<Project, ErrorBody> {
    let domain = shared(&ctx);
    blocking(move || domain.show_project(&params.project)).await
}

async fn inspect(
    ctx: RequestCtx,
    params: ProjectInspectParams,
) -> Result<ProjectInspection, ErrorBody> {
    let domain = shared(&ctx);
    blocking(move || domain.inspect_project(&params.path)).await
}

async fn remove(ctx: RequestCtx, params: ProjectRemoveParams) -> Result<Project, ErrorBody> {
    let domain = Arc::new(for_mutation(&ctx).await?);
    if params.forget_workspaces {
        ensure_no_live_work(&ctx, Arc::clone(&domain), params.project.clone()).await?;
    }
    let forget = params.forget_workspaces;
    let removed = blocking(move || domain.remove_project(&params.project, forget)).await?;
    publish(&ctx, TOPIC_PROJECT_REMOVED, &removed.project.id);
    for workspace in &removed.workspaces {
        publish(&ctx, TOPIC_WORKSPACE_REMOVED, workspace);
    }
    // The children in other projects whose parent link the forgetting released (decision 0202).
    for child in &removed.released_children {
        publish(&ctx, TOPIC_WORKSPACE_UPDATED, child);
    }
    Ok(removed.project)
}

/// Refuses to forget a project while one of its workspaces has a live terminal or agent run, or is being removed:
/// forgetting the records would orphan those runs. Best effort: a terminal started after this check is not seen.
async fn ensure_no_live_work(
    ctx: &RequestCtx,
    domain: Arc<Workspaces>,
    project: String,
) -> Result<(), ErrorBody> {
    let state = Arc::clone(&ctx.state);
    tokio::task::spawn_blocking(move || {
        for workspace in domain.list_workspaces(Some(&project))? {
            if has_live_work(&state, &workspace)? {
                return Err(busy(&workspace));
            }
        }
        Ok(())
    })
    .await
    .unwrap_or_else(|error| {
        Err(ErrorBody::new(
            codes::INTERNAL,
            format!("the workspace task failed: {error}"),
        ))
    })
}

fn has_live_work(state: &AppState, workspace: &Workspace) -> Result<bool, ErrorBody> {
    if workspace.state == WorkspaceState::Removing {
        return Ok(true);
    }
    let live_terminal = state
        .terminals
        .list(Some(&workspace.id))
        .iter()
        .any(|terminal| terminal.exit.is_none());
    let live_run = state
        .agents
        .list(Some(&workspace.id))?
        .iter()
        .any(|session| session.execution.state != TerminalState::Exited);
    Ok(live_terminal || live_run)
}

fn busy(workspace: &Workspace) -> ErrorBody {
    ErrorBody::new(
        codes::WORKSPACE_BUSY,
        format!(
            "workspace {:?} has a live terminal or agent run, or is being removed; stop it first",
            workspace.name
        ),
    )
}

async fn set_base(ctx: RequestCtx, params: ProjectSetBaseParams) -> Result<Project, ErrorBody> {
    let domain = for_mutation(&ctx).await?;
    let project = blocking(move || domain.set_project_base(params)).await?;
    publish(&ctx, TOPIC_PROJECT_CHANGED, &project.id);
    Ok(project)
}

async fn update(ctx: RequestCtx, params: ProjectUpdateParams) -> Result<Project, ErrorBody> {
    let refresh = params.refresh_icon;
    let domain = Arc::new(for_mutation(&ctx).await?);
    let mut project = {
        let domain = Arc::clone(&domain);
        blocking(move || domain.update_project(params)).await?
    };
    if refresh {
        let project_id = project.id.clone();
        let enabled = avatar_fetch_enabled(&ctx.state).await;
        let transport = Arc::clone(&ctx.state.avatar);
        project = blocking(move || {
            let fetch = |owner: &str| fetch_owner_avatar(transport.as_ref(), owner);
            if enabled {
                domain.refresh_project_icon(&project_id, Some(&fetch))
            } else {
                domain.refresh_project_icon(&project_id, None)
            }
        })
        .await?;
    }
    publish(&ctx, TOPIC_PROJECT_CHANGED, &project.id);
    Ok(project)
}

async fn folders_list(ctx: RequestCtx, params: ProjectRef) -> Result<ProjectFolderList, ErrorBody> {
    let domain = shared(&ctx);
    blocking(move || domain.list_project_folders(&params.project)).await
}

async fn folders_add(
    ctx: RequestCtx,
    params: ProjectFolderAddParams,
) -> Result<ProjectFolder, ErrorBody> {
    let domain = for_mutation(&ctx).await?;
    let folder = blocking(move || domain.add_project_folder(params)).await?;
    ctx.state.skills.invalidate();
    publish(&ctx, TOPIC_PROJECT_CHANGED, &folder.project_id);
    Ok(folder)
}

async fn folders_remove(
    ctx: RequestCtx,
    params: ProjectFolderRemoveParams,
) -> Result<ProjectFolderList, ErrorBody> {
    let domain = for_mutation(&ctx).await?;
    let list = blocking(move || domain.remove_project_folder(params)).await?;
    ctx.state.skills.invalidate();
    publish(&ctx, TOPIC_PROJECT_CHANGED, &list.project);
    Ok(list)
}

async fn components_list(
    ctx: RequestCtx,
    params: ProjectRef,
) -> Result<ProjectComponentOverrideList, ErrorBody> {
    let domain = shared(&ctx);
    blocking(move || domain.list_project_components(&params.project)).await
}

async fn components_set(
    ctx: RequestCtx,
    params: ProjectComponentSetParams,
) -> Result<ProjectComponentOverride, ErrorBody> {
    let domain = for_mutation(&ctx).await?;
    let entry = blocking(move || domain.set_project_component(params)).await?;
    ctx.state.skills.invalidate();
    publish(&ctx, TOPIC_PROJECT_CHANGED, &entry.project_id);
    Ok(entry)
}

async fn init_git(ctx: RequestCtx, params: ProjectRef) -> Result<Project, ErrorBody> {
    let layout = workspace_layout(&ctx).await?;
    let domain = for_mutation(&ctx).await?.with_layout(layout);
    let project = blocking(move || domain.init_project_git(&params.project)).await?;
    publish(&ctx, TOPIC_PROJECT_CHANGED, &project.id);
    Ok(project)
}

/// Clones `url` into a new folder on the host, then registers it as `project.add` does (decision 0201). The request
/// waits for the clone, up to its ten-minute limit.
async fn clone(ctx: RequestCtx, params: ProjectCloneParams) -> Result<Project, ErrorBody> {
    let dest = PathBuf::from(&params.path);
    if !dest.is_absolute() {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            format!(
                "the clone destination must be an absolute path: {}",
                params.path
            ),
        ));
    }
    let layout = workspace_layout(&ctx).await?;
    let domain = Arc::new(for_mutation(&ctx).await?.with_layout(layout));
    // A clone can take minutes, so what `project.add` would refuse is refused first.
    if let Some(name) = params.name.clone().or_else(|| folder_name(&dest)) {
        let checks = Arc::clone(&domain);
        let icon = params.icon.clone();
        let root = params.workspaces_root.clone();
        blocking(move || checks.check_new_project(&name, icon.as_ref(), root.as_deref())).await?;
    }
    let git = git_runner(&ctx);
    let url = params.url.clone();
    let target = dest.clone();
    tokio::task::spawn_blocking(move || git.clone_repository(&url, &target, CLONE_TIMEOUT))
        .await
        .map_err(|error| {
            ErrorBody::new(codes::INTERNAL, format!("the clone task failed: {error}"))
        })?
        .map_err(remote_error)?;
    let add = ProjectAddParams {
        path: params.path,
        name: params.name,
        kind: Some(ProjectKind::Git),
        workspaces_root: params.workspaces_root,
        icon: params.icon,
    };
    let project = blocking(move || domain.add_project(add))
        .await
        .map_err(|error| kept_clone(error, &dest))?;
    publish(&ctx, TOPIC_PROJECT_ADDED, &project.id);
    fill_avatar_in_background(Arc::clone(&ctx.state), project.id.clone());
    Ok(project)
}

/// The name `project.add` gives a folder: its last component.
fn folder_name(dest: &Path) -> Option<String> {
    dest.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
}

/// A refused registration after a finished clone: the clone stays, so the caller can add it once the cause is fixed.
fn kept_clone(error: ErrorBody, dest: &Path) -> ErrorBody {
    let message = format!(
        "{}; the clone stays at {}, add it with project.add",
        error.message,
        dest.display()
    );
    ErrorBody { message, ..error }
}
