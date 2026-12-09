//! `team.project_list`, `team.project_add`, `team.project_update` and `team.project_rm` (capability `teams/1`, decision 0072).

use massorca_core_agents::Agents;
use massorca_core_store::{Store, TeamProjectRow, TeamRow, new_id, now_ms};
use massorca_core_workspace::Workspaces;
use massorca_protocol::methods::events::{TOPIC_TASK_CHANGED, TOPIC_TEAM_CHANGED};
use massorca_protocol::methods::projects::Project as WorkspaceProject;
use massorca_protocol::methods::teams::{
    self, CodeSource, TeamProject, TeamProjectAddParams, TeamProjectArchiveParams,
    TeamProjectLinkParams, TeamProjectList, TeamProjectRemoveParams, TeamProjectShowParams,
    TeamProjectUpdateParams, TeamRef,
};
use massorca_protocol::{ErrorBody, capabilities, codes};

use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::workspace_domain::{publish, shared};
use crate::owner::Owner;
use crate::permission::{Permission, Principal, linked_place};
use crate::registry::RegistrationHandle;

use super::{blocking, invalid, non_blank, optional_text, selectors, store_error};

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    let methods = &registries.methods;
    Ok(vec![
        methods.register(
            Owner::Core,
            teams::PROJECT_LIST,
            capabilities::TEAMS,
            Permission::Read,
            list,
        )?,
        methods.register(
            Owner::Core,
            teams::PROJECT_ADD,
            capabilities::TEAMS,
            Permission::Workspace,
            add,
        )?,
        methods.register(
            Owner::Core,
            teams::PROJECT_UPDATE,
            capabilities::TEAMS,
            Permission::Workspace,
            update,
        )?,
        methods.register(
            Owner::Core,
            teams::PROJECT_REMOVE,
            capabilities::TEAMS,
            Permission::Workspace,
            remove,
        )?,
        methods.register(
            Owner::Core,
            teams::PROJECT_SHOW,
            capabilities::TEAMS,
            Permission::Read,
            show,
        )?,
        methods.register(
            Owner::Core,
            teams::PROJECT_LINK_TEAM,
            capabilities::TEAMS,
            Permission::Workspace,
            link_team,
        )?,
        methods.register(
            Owner::Core,
            teams::PROJECT_UNLINK_TEAM,
            capabilities::TEAMS,
            Permission::Workspace,
            unlink_team,
        )?,
        methods.register(
            Owner::Core,
            teams::PROJECT_ARCHIVE,
            capabilities::TEAMS,
            Permission::Workspace,
            archive,
        )?,
    ])
}

async fn list(ctx: RequestCtx, params: TeamRef) -> Result<TeamProjectList, ErrorBody> {
    let workspaces = shared(&ctx);
    blocking(&ctx, move |store, agents| {
        list_projects(store, agents, &workspaces, &params)
    })
    .await
}

/// `team.project_list` for the caller of `agents`: an agent run sees its own team's projects and those whose place is
/// in its scope (decision 0191, G-d), as the run guard reads `team.project_show`.
pub(super) fn list_projects(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    params: &TeamRef,
) -> Result<TeamProjectList, ErrorBody> {
    let team = selectors::team(store, &params.team)?;
    let rows = store.list_team_projects(&team.id).map_err(store_error)?;
    let rows = super::run_lists::team_projects_in_scope(store, agents, rows)?;
    let linked = workspace_projects(workspaces)?;
    let projects = rows
        .iter()
        .map(|row| project_for_caller(store, agents, row, &linked))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(TeamProjectList { projects })
}

/// `team.project_show`: one project of a team, by id or exact name. Reads need no Workspaces.
async fn show(ctx: RequestCtx, params: TeamProjectShowParams) -> Result<TeamProject, ErrorBody> {
    let workspaces = shared(&ctx);
    blocking(&ctx, move |store, agents| {
        show_project(store, agents, &workspaces, &params)
    })
    .await
}

/// `team.project_show` for the caller of `agents`; a run sees no details of a linked project outside its scope (S4).
pub(super) fn show_project(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    params: &TeamProjectShowParams,
) -> Result<TeamProject, ErrorBody> {
    let team = selectors::team(store, &params.team)?;
    let row = selectors::team_project(store, &team, &params.project)?;
    project_for_caller(store, agents, &row, &workspace_projects(workspaces)?)
}

async fn add(ctx: RequestCtx, params: TeamProjectAddParams) -> Result<TeamProject, ErrorBody> {
    let workspaces = shared(&ctx);
    let principal = ctx.principal.clone();
    let project = blocking(&ctx, move |store, _agents| {
        add_project(store, &workspaces, &principal, params)
    })
    .await?;
    publish(&ctx, TOPIC_TEAM_CHANGED, &project.team_id);
    Ok(project)
}

async fn update(
    ctx: RequestCtx,
    params: TeamProjectUpdateParams,
) -> Result<TeamProject, ErrorBody> {
    let workspaces = shared(&ctx);
    let principal = ctx.principal.clone();
    let project = blocking(&ctx, move |store, _agents| {
        update_project(store, &workspaces, &principal, params)
    })
    .await?;
    publish(&ctx, TOPIC_TEAM_CHANGED, &project.team_id);
    for linked in &project.linked_team_ids {
        publish(&ctx, TOPIC_TEAM_CHANGED, linked);
    }
    Ok(project)
}

/// Removes a project. Its tasks stay on the Board without it, and each one is published as changed.
async fn remove(
    ctx: RequestCtx,
    params: TeamProjectRemoveParams,
) -> Result<TeamProject, ErrorBody> {
    let workspaces = shared(&ctx);
    let principal = ctx.principal.clone();
    let (project, tasks) = blocking(&ctx, move |store, agents| {
        remove_project(store, agents, &principal, &workspaces, params)
    })
    .await?;
    publish(&ctx, TOPIC_TEAM_CHANGED, &project.team_id);
    for linked in &project.linked_team_ids {
        publish(&ctx, TOPIC_TEAM_CHANGED, linked);
    }
    for id in &tasks {
        publish(&ctx, TOPIC_TASK_CHANGED, id);
    }
    Ok(project)
}

async fn link_team(
    ctx: RequestCtx,
    params: TeamProjectLinkParams,
) -> Result<TeamProject, ErrorBody> {
    let workspaces = shared(&ctx);
    let principal = ctx.principal.clone();
    let (project, target_id) = blocking(&ctx, move |store, _agents| {
        link_project_team(store, &workspaces, &principal, params)
    })
    .await?;
    publish(&ctx, TOPIC_TEAM_CHANGED, &project.team_id);
    publish(&ctx, TOPIC_TEAM_CHANGED, &target_id);
    Ok(project)
}

async fn unlink_team(
    ctx: RequestCtx,
    params: TeamProjectLinkParams,
) -> Result<TeamProject, ErrorBody> {
    let workspaces = shared(&ctx);
    let principal = ctx.principal.clone();
    let (project, target_id) = blocking(&ctx, move |store, _agents| {
        unlink_project_team(store, &workspaces, &principal, params)
    })
    .await?;
    publish(&ctx, TOPIC_TEAM_CHANGED, &project.team_id);
    publish(&ctx, TOPIC_TEAM_CHANGED, &target_id);
    Ok(project)
}

async fn archive(
    ctx: RequestCtx,
    params: TeamProjectArchiveParams,
) -> Result<TeamProject, ErrorBody> {
    let workspaces = shared(&ctx);
    let principal = ctx.principal.clone();
    let project = blocking(&ctx, move |store, _agents| {
        archive_project(store, &workspaces, &principal, params)
    })
    .await?;
    publish(&ctx, TOPIC_TEAM_CHANGED, &project.team_id);
    for linked in &project.linked_team_ids {
        publish(&ctx, TOPIC_TEAM_CHANGED, linked);
    }
    Ok(project)
}

/// Adds a project to a team. The team starts its tasks later where the project runs (its linked Workspaces project,
/// else the team's folder), so an agent run adds one only where that place is in its scope (decision 0191, G-c).
pub(super) fn add_project(
    store: &Store,
    workspaces: &Workspaces,
    principal: &Principal,
    params: TeamProjectAddParams,
) -> Result<TeamProject, ErrorBody> {
    let team = selectors::team(store, &params.team)?;
    let code_source = code_source_name(&team, params.code_source)?;
    let source_project_id = source_project_id(workspaces, &team, params.source_project)?;
    runs_in_scope(
        store,
        principal,
        teams::PROJECT_ADD,
        &team.id,
        source_project_id.clone(),
    )?;
    one_code_source(source_project_id.as_deref(), code_source.as_deref())?;
    let row = TeamProjectRow {
        id: new_id(),
        team_id: team.id.clone(),
        name: non_blank(&params.name, "the project name")?,
        goal: params.goal.unwrap_or_default().trim().to_owned(),
        brief: params.brief.unwrap_or_default(),
        created_at: now_ms(),
        source_project_id,
        code_source,
        archived_at: None,
    };
    store.insert_team_project(&row).map_err(store_error)?;
    project_view(store, &row, &workspace_projects(workspaces)?)
}

/// Changes a team's project, under the rule of [`add_project`] where it runs both before and after the change: a run
/// cannot edit a project that runs outside its scope, nor repoint one there.
pub(super) fn update_project(
    store: &Store,
    workspaces: &Workspaces,
    principal: &Principal,
    params: TeamProjectUpdateParams,
) -> Result<TeamProject, ErrorBody> {
    let team = selectors::team(store, &params.team)?;
    let mut row = selectors::team_project(store, &team, &params.project)?;
    runs_in_scope(
        store,
        principal,
        teams::PROJECT_UPDATE,
        &row.team_id,
        row.source_project_id.clone(),
    )?;
    if let Some(name) = params.name {
        row.name = non_blank(&name, "the project name")?;
    }
    if let Some(goal) = params.goal {
        row.goal = goal.trim().to_owned();
    }
    if let Some(brief) = params.brief {
        row.brief = brief;
    }
    let code_given = params.source_project.is_some() || params.code_source.is_some();
    if let Some(source) = params.source_project {
        row.source_project_id = source_project_id(workspaces, &team, Some(source))?;
        runs_in_scope(
            store,
            principal,
            teams::PROJECT_UPDATE,
            &row.team_id,
            row.source_project_id.clone(),
        )?;
    }
    if params.code_source.is_some() {
        row.code_source = code_source_name(&team, params.code_source)?;
    }
    if code_given {
        one_code_source(row.source_project_id.as_deref(), row.code_source.as_deref())?;
    }
    if !store.update_team_project(&row).map_err(store_error)? {
        return Err(ErrorBody::new(
            codes::INTERNAL,
            "the project was removed by another call",
        ));
    }
    project_view(store, &row, &workspace_projects(workspaces)?)
}

/// `team.project_rm` for the caller of `agents`; the view it returns is the one `team.project_show` gives that caller. A
/// run removes only a project whose place lies in its scope, as [`update_project`] checks (decision 0191, D3).
pub(super) fn remove_project(
    store: &Store,
    agents: &Agents,
    principal: &Principal,
    workspaces: &Workspaces,
    params: TeamProjectRemoveParams,
) -> Result<(TeamProject, Vec<String>), ErrorBody> {
    let team = selectors::team(store, &params.team)?;
    let row = selectors::team_project(store, &team, &params.project)?;
    runs_in_scope(
        store,
        principal,
        teams::PROJECT_REMOVE,
        &row.team_id,
        row.source_project_id.clone(),
    )?;
    let linked_projects = workspace_projects(workspaces)?;
    let linked = store.list_tasks_of_project(&row.id).map_err(store_error)?;
    let view = project_for_caller(store, agents, &row, &linked_projects)?;
    if !store.delete_team_project(&row.id).map_err(store_error)? {
        return Err(ErrorBody::new(
            codes::INTERNAL,
            "the project was removed by another call",
        ));
    }
    let tasks = linked.into_iter().map(|task| task.id).collect();
    Ok((view, tasks))
}

/// Links another team (`target_team`) to an existing project without transferring ownership.
pub(super) fn link_project_team(
    store: &Store,
    workspaces: &Workspaces,
    principal: &Principal,
    params: TeamProjectLinkParams,
) -> Result<(TeamProject, String), ErrorBody> {
    let team = selectors::team(store, &params.team)?;
    let row = selectors::team_project(store, &team, &params.project)?;
    let target = selectors::team(store, &params.target_team)?;
    if target.id == row.team_id {
        return Err(invalid("the owner team already owns this project"));
    }
    runs_in_scope(
        store,
        principal,
        teams::PROJECT_LINK_TEAM,
        &row.team_id,
        row.source_project_id.clone(),
    )?;
    runs_in_scope(store, principal, teams::PROJECT_LINK_TEAM, &target.id, None)?;
    store
        .link_team_to_project(&row.id, &target.id, now_ms())
        .map_err(store_error)?;
    let view = project_view(store, &row, &workspace_projects(workspaces)?)?;
    Ok((view, target.id))
}

/// Unlinks a linked team (`target_team`) from a project; the owning team cannot be unlinked.
pub(super) fn unlink_project_team(
    store: &Store,
    workspaces: &Workspaces,
    principal: &Principal,
    params: TeamProjectLinkParams,
) -> Result<(TeamProject, String), ErrorBody> {
    let team = selectors::team(store, &params.team)?;
    let row = selectors::team_project(store, &team, &params.project)?;
    let target = selectors::team(store, &params.target_team)?;
    if target.id == row.team_id {
        return Err(invalid("cannot unlink the owner team from its project"));
    }
    runs_in_scope(
        store,
        principal,
        teams::PROJECT_UNLINK_TEAM,
        &row.team_id,
        row.source_project_id.clone(),
    )?;
    runs_in_scope(
        store,
        principal,
        teams::PROJECT_UNLINK_TEAM,
        &target.id,
        None,
    )?;
    store
        .unlink_team_from_project(&row.id, &target.id)
        .map_err(store_error)?;
    let view = project_view(store, &row, &workspace_projects(workspaces)?)?;
    Ok((view, target.id))
}

/// Archives or unarchives a team project.
pub(super) fn archive_project(
    store: &Store,
    workspaces: &Workspaces,
    principal: &Principal,
    params: TeamProjectArchiveParams,
) -> Result<TeamProject, ErrorBody> {
    let team = selectors::team(store, &params.team)?;
    let mut row = selectors::team_project(store, &team, &params.project)?;
    runs_in_scope(
        store,
        principal,
        teams::PROJECT_ARCHIVE,
        &row.team_id,
        row.source_project_id.clone(),
    )?;
    row.archived_at = params.archived.then(now_ms);
    if !store.update_team_project(&row).map_err(store_error)? {
        return Err(ErrorBody::new(
            codes::INTERNAL,
            "the project was removed by another call",
        ));
    }
    project_view(store, &row, &workspace_projects(workspaces)?)
}

/// The stored name of a recorded code source. Only a team with Workspaces on records one; clearing needs none.
fn code_source_name(
    team: &TeamRow,
    source: Option<CodeSource>,
) -> Result<Option<String>, ErrorBody> {
    let name = match source {
        None | Some(CodeSource::None) => return Ok(None),
        Some(CodeSource::ExistingRepository) => CODE_SOURCE_EXISTING,
        Some(CodeSource::NewFolderWithGit) => CODE_SOURCE_NEW_FOLDER,
        Some(CodeSource::Unknown) => return Err(invalid("the code source is not a known kind")),
    };
    require_workspaces(team, "record a code source")?;
    Ok(Some(name.to_owned()))
}

/// Connecting a project to code needs the team's Workspaces option (decision 0120, pv96); it gates nothing else.
fn require_workspaces(team: &TeamRow, action: &str) -> Result<(), ErrorBody> {
    if team.workspaces {
        return Ok(());
    }
    Err(ErrorBody::new(
        codes::TEAM_WORKSPACES_OFF,
        format!(
            "team {} has Workspaces off, so it cannot {action}; turn it on with: massorca team update TEAM --workspaces true",
            team.name
        ),
    ))
}

const CODE_SOURCE_EXISTING: &str = "existing_repository";
const CODE_SOURCE_NEW_FOLDER: &str = "new_folder_with_git";

fn code_source_of(name: &str) -> CodeSource {
    match name {
        CODE_SOURCE_EXISTING => CodeSource::ExistingRepository,
        CODE_SOURCE_NEW_FOLDER => CodeSource::NewFolderWithGit,
        _ => CodeSource::Unknown,
    }
}

/// The Workspaces project `selector` names by id, exact name or path; a blank selector links none, which a team with
/// Workspaces off may still do.
fn source_project_id(
    workspaces: &Workspaces,
    team: &TeamRow,
    selector: Option<String>,
) -> Result<Option<String>, ErrorBody> {
    match optional_text(selector) {
        Some(selector) => {
            require_workspaces(team, "link a Workspaces project")?;
            Ok(Some(workspaces.show_project(&selector)?.id))
        }
        None => Ok(None),
    }
}

/// Refuses an agent run a team project of `team_id` linked to `source` (or to none) that runs outside its scope
/// (decision 0191, G-c). Other principals pass.
fn runs_in_scope(
    store: &Store,
    principal: &Principal,
    method: &str,
    team_id: &str,
    source: Option<String>,
) -> Result<(), ErrorBody> {
    if principal.run().is_none() {
        return Ok(());
    }
    let place = linked_place(store, team_id, source).map_err(store_error)?;
    super::require_board_place_in_scope(principal, method, &place)
}

/// A project has one code source: a linked Workspaces project or a new folder with git, never both (decision 0126).
fn one_code_source(linked: Option<&str>, code_source: Option<&str>) -> Result<(), ErrorBody> {
    if linked.is_some() && code_source == Some(CODE_SOURCE_NEW_FOLDER) {
        return Err(invalid(
            "a project has one code source: link a Workspaces project or record a new folder with git, not both",
        ));
    }
    Ok(())
}

fn workspace_projects(workspaces: &Workspaces) -> Result<Vec<WorkspaceProject>, ErrorBody> {
    Ok(workspaces.list_projects()?)
}

/// The wire view of a project as the caller of `agents` may read it (decision 0191, S4): a run reads its own team's
/// projects wherever they are linked, so for a linked project outside its scope that project's name and kind are left
/// empty. Its id stays, as on the team project row, and so does the team project's own code source.
fn project_for_caller(
    store: &Store,
    agents: &Agents,
    row: &TeamProjectRow,
    linked: &[WorkspaceProject],
) -> Result<TeamProject, ErrorBody> {
    let mut view = project_view(store, row, linked)?;
    if let Some(source) = row.source_project_id.as_deref()
        && !super::run_lists::linked_project_readable(agents, source)
    {
        view.source_project_name = None;
        view.source_kind = None;
    }
    Ok(view)
}

/// The wire view of a project. Its linked project's name and kind come from `linked` while that project exists.
fn project_view(
    store: &Store,
    row: &TeamProjectRow,
    linked: &[WorkspaceProject],
) -> Result<TeamProject, ErrorBody> {
    let source = row
        .source_project_id
        .as_deref()
        .and_then(|id| linked.iter().find(|project| project.id == id));
    let linked_team_ids = store
        .list_project_linked_team_ids(&row.id)
        .map_err(store_error)?
        .into_iter()
        .filter(|id| id != &row.team_id)
        .collect();
    Ok(TeamProject {
        id: row.id.clone(),
        team_id: row.team_id.clone(),
        owner_team_id: row.team_id.clone(),
        linked_team_ids,
        archived: row.archived_at.is_some(),
        name: row.name.clone(),
        goal: row.goal.clone(),
        brief: row.brief.clone(),
        created_at_ms: row.created_at,
        source_project: row.source_project_id.clone(),
        source_project_name: source.map(|project| project.name.clone()),
        source_kind: source.map(|project| project.kind),
        code_source: row.code_source.as_deref().map(code_source_of),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::teams::task_start::run_scope_tests::agents_over;
    use crate::features::teams::team::create_team;
    use massorca_core_git::Git;
    use massorca_protocol::methods::projects::ProjectAddParams;
    use massorca_protocol::methods::teams::TeamCreateParams;

    #[test]
    fn source_project_persists_lists_and_can_be_changed_or_unlinked() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo_a = dir.path().join("alpha");
        let repo_b = dir.path().join("beta");
        let ws_root = dir.path().join("workspaces");
        std::fs::create_dir_all(&repo_a).unwrap();
        std::fs::create_dir_all(&repo_b).unwrap();
        std::fs::create_dir_all(&ws_root).unwrap();

        let store = Store::open_in_memory().expect("in-memory store");
        let workspaces = Workspaces::new(store.clone(), Git::from_env(), ws_root.clone());
        let agents = agents_over(&store, dir.path());

        let ws_a = workspaces
            .add_project(ProjectAddParams {
                path: repo_a.to_string_lossy().into_owned(),
                name: Some("alpha".into()),
                kind: None,
                workspaces_root: Some(ws_root.to_string_lossy().into_owned()),
                icon: None,
            })
            .expect("add workspace project a");
        let ws_b = workspaces
            .add_project(ProjectAddParams {
                path: repo_b.to_string_lossy().into_owned(),
                name: Some("beta".into()),
                kind: None,
                workspaces_root: Some(ws_root.to_string_lossy().into_owned()),
                icon: None,
            })
            .expect("add workspace project b");

        let team = create_team(
            &store,
            &Principal::Owner,
            TeamCreateParams {
                name: "Platform".into(),
                purpose: None,
                character: None,
                access: None,
                workspaces: Some(true),
            },
        )
        .expect("create team");

        let added = add_project(
            &store,
            &workspaces,
            &Principal::Owner,
            TeamProjectAddParams {
                team: team.id.clone(),
                name: "Checkout".into(),
                goal: None,
                brief: None,
                source_project: Some(ws_a.id.clone()),
                code_source: Some(CodeSource::ExistingRepository),
            },
        )
        .expect("add project with source_project");
        assert_eq!(added.source_project.as_deref(), Some(ws_a.id.as_str()));
        assert_eq!(added.source_project_name.as_deref(), Some("alpha"));
        assert_eq!(added.code_source, Some(CodeSource::ExistingRepository));

        let listed = list_projects(
            &store,
            &agents,
            &workspaces,
            &TeamRef {
                team: team.id.clone(),
            },
        )
        .expect("list projects");
        assert_eq!(
            listed.projects[0].source_project.as_deref(),
            Some(ws_a.id.as_str())
        );
        assert_eq!(
            listed.projects[0].source_project_name.as_deref(),
            Some("alpha")
        );

        let relinked = update_project(
            &store,
            &workspaces,
            &Principal::Owner,
            TeamProjectUpdateParams {
                team: team.id.clone(),
                project: added.id.clone(),
                name: None,
                goal: None,
                brief: None,
                source_project: Some(ws_b.id.clone()),
                code_source: None,
            },
        )
        .expect("relink source_project");
        assert_eq!(relinked.source_project.as_deref(), Some(ws_b.id.as_str()));
        assert_eq!(relinked.source_project_name.as_deref(), Some("beta"));

        let unlinked = update_project(
            &store,
            &workspaces,
            &Principal::Owner,
            TeamProjectUpdateParams {
                team: team.id.clone(),
                project: added.id.clone(),
                name: None,
                goal: None,
                brief: None,
                source_project: Some(String::new()),
                code_source: None,
            },
        )
        .expect("unlink source_project");
        assert_eq!(unlinked.source_project, None);
        assert_eq!(unlinked.source_project_name, None);
    }

    #[test]
    fn linked_teams_list_unlink_and_archive() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ws_root = dir.path().join("workspaces");
        std::fs::create_dir_all(&ws_root).unwrap();

        let store = Store::open_in_memory().expect("in-memory store");
        let workspaces = Workspaces::new(store.clone(), Git::from_env(), ws_root);
        let agents = agents_over(&store, dir.path());

        let owner_team = create_team(
            &store,
            &Principal::Owner,
            TeamCreateParams {
                name: "Core".into(),
                purpose: None,
                character: None,
                access: None,
                workspaces: Some(false),
            },
        )
        .expect("owner team");
        let linked_team = create_team(
            &store,
            &Principal::Owner,
            TeamCreateParams {
                name: "Mobile".into(),
                purpose: None,
                character: None,
                access: None,
                workspaces: Some(false),
            },
        )
        .expect("linked team");

        let created = add_project(
            &store,
            &workspaces,
            &Principal::Owner,
            TeamProjectAddParams {
                team: owner_team.id.clone(),
                name: "Auth".into(),
                goal: Some("Shared auth".into()),
                brief: None,
                source_project: None,
                code_source: None,
            },
        )
        .expect("add project");
        assert_eq!(created.owner_team_id, owner_team.id);
        assert!(created.linked_team_ids.is_empty());
        assert!(!created.archived);

        let (after_link, target_id) = link_project_team(
            &store,
            &workspaces,
            &Principal::Owner,
            TeamProjectLinkParams {
                team: owner_team.id.clone(),
                project: created.id.clone(),
                target_team: linked_team.id.clone(),
            },
        )
        .expect("link team");
        assert_eq!(target_id, linked_team.id);
        assert_eq!(after_link.owner_team_id, owner_team.id);
        assert_eq!(after_link.linked_team_ids, vec![linked_team.id.clone()]);

        // Linked team sees the project in its own project list and can show it by name.
        let linked_list = list_projects(
            &store,
            &agents,
            &workspaces,
            &TeamRef {
                team: linked_team.id.clone(),
            },
        )
        .expect("list projects for linked team");
        assert_eq!(linked_list.projects.len(), 1);
        assert_eq!(linked_list.projects[0].id, created.id);
        assert_eq!(linked_list.projects[0].owner_team_id, owner_team.id);
        assert_eq!(
            linked_list.projects[0].linked_team_ids,
            vec![linked_team.id.clone()]
        );

        let shown_from_linked = show_project(
            &store,
            &agents,
            &workspaces,
            &TeamProjectShowParams {
                team: linked_team.id.clone(),
                project: "Auth".into(),
            },
        )
        .expect("show linked project by name");
        assert_eq!(shown_from_linked.id, created.id);

        // Unlinking the owner team is refused.
        let owner_unlink_err = unlink_project_team(
            &store,
            &workspaces,
            &Principal::Owner,
            TeamProjectLinkParams {
                team: owner_team.id.clone(),
                project: created.id.clone(),
                target_team: owner_team.id.clone(),
            },
        )
        .expect_err("owner cannot be unlinked");
        assert_eq!(owner_unlink_err.code, codes::REQUEST_INVALID_PARAMS);

        // Archiving and unarchiving updates `archived` cleanly.
        let archived = archive_project(
            &store,
            &workspaces,
            &Principal::Owner,
            TeamProjectArchiveParams {
                team: owner_team.id.clone(),
                project: created.id.clone(),
                archived: true,
            },
        )
        .expect("archive");
        assert!(archived.archived);

        let unarchived = archive_project(
            &store,
            &workspaces,
            &Principal::Owner,
            TeamProjectArchiveParams {
                team: owner_team.id.clone(),
                project: created.id.clone(),
                archived: false,
            },
        )
        .expect("unarchive");
        assert!(!unarchived.archived);

        // Unlinking the linked team removes only the link; the owner still keeps the project.
        let (after_unlink, _) = unlink_project_team(
            &store,
            &workspaces,
            &Principal::Owner,
            TeamProjectLinkParams {
                team: owner_team.id.clone(),
                project: created.id.clone(),
                target_team: linked_team.id.clone(),
            },
        )
        .expect("unlink linked team");
        assert!(after_unlink.linked_team_ids.is_empty());

        let linked_after = list_projects(
            &store,
            &agents,
            &workspaces,
            &TeamRef {
                team: linked_team.id,
            },
        )
        .expect("linked team list after unlink");
        assert!(linked_after.projects.is_empty());

        let owner_after = list_projects(
            &store,
            &agents,
            &workspaces,
            &TeamRef {
                team: owner_team.id,
            },
        )
        .expect("owner team list after unlink");
        assert_eq!(owner_after.projects.len(), 1);
    }
}
