//! `team.create`, `team.list`, `team.show`, `team.update` and `team.rm` (capability `teams/1`, decision 0072).

use massorca_core_agents::Agents;
use massorca_core_store::{Store, TeamRow, new_id, now_ms};
use massorca_protocol::methods::events::{
    TOPIC_TASK_CHANGED, TOPIC_TEAM_CHANGED, TOPIC_TEAM_SWARM_CHANGED,
};
use massorca_protocol::methods::teams::{
    self, Team, TeamAccess, TeamCharacter, TeamCreateParams, TeamList, TeamRef, TeamRemoveParams,
    TeamUpdateParams,
};
use massorca_protocol::{ErrorBody, capabilities, codes};

use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::NoParams;
use crate::features::agent_redaction::is_host_admin;
use crate::features::workspace_domain::publish;
use crate::owner::Owner;
use crate::permission::{Permission, Principal};
use crate::registry::RegistrationHandle;

use super::room_route::team_route_key;
use super::run_lists;
use super::task;
use super::{blocking, invalid, non_blank, optional_text, selectors, store_error};

/// The six shapes a team or bot can take, with the name each one has in the store.
const CHARACTERS: [(TeamCharacter, &str); 6] = [
    (TeamCharacter::Square, "square"),
    (TeamCharacter::Circle, "circle"),
    (TeamCharacter::Triangle, "triangle"),
    (TeamCharacter::Hexagon, "hexagon"),
    (TeamCharacter::Diamond, "diamond"),
    (TeamCharacter::Blob, "blob"),
];

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    let methods = &registries.methods;
    Ok(vec![
        methods.register(
            Owner::Core,
            teams::CREATE,
            capabilities::TEAMS,
            Permission::Workspace,
            create,
        )?,
        methods.register(
            Owner::Core,
            teams::LIST,
            capabilities::TEAMS,
            Permission::Read,
            list,
        )?,
        methods.register(
            Owner::Core,
            teams::SHOW,
            capabilities::TEAMS,
            Permission::Read,
            show,
        )?,
        methods.register(
            Owner::Core,
            teams::UPDATE,
            capabilities::TEAMS,
            Permission::Workspace,
            update,
        )?,
        methods.register(
            Owner::Core,
            teams::REMOVE,
            capabilities::TEAMS,
            Permission::Workspace,
            remove,
        )?,
    ])
}

async fn create(ctx: RequestCtx, mut params: TeamCreateParams) -> Result<Team, ErrorBody> {
    // Only a host-admin caller, never an agent run, makes a full-access team; another caller's team defaults to
    // `default`.
    params.access = Some(match params.access {
        None if !is_host_admin(&ctx) || ctx.principal.run().is_some() => TeamAccess::Default,
        access => checked_access(&ctx, access.unwrap_or_default())?,
    });
    let principal = ctx.principal.clone();
    let team = blocking(&ctx, move |store, _agents| {
        create_team(store, &principal, params)
    })
    .await?;
    publish(&ctx, TOPIC_TEAM_CHANGED, &team.id);
    Ok(team)
}

async fn list(ctx: RequestCtx, _params: NoParams) -> Result<TeamList, ErrorBody> {
    blocking(&ctx, list_teams).await
}

async fn show(ctx: RequestCtx, params: TeamRef) -> Result<Team, ErrorBody> {
    blocking(&ctx, move |store, agents| show_team(store, agents, &params)).await
}

/// `team.list` for the caller of `agents`: an agent run sees the teams with a place in its scope (decision 0191, G-d).
pub(super) fn list_teams(store: &Store, agents: &Agents) -> Result<TeamList, ErrorBody> {
    let rows = store.list_teams().map_err(store_error)?;
    let mut rows = run_lists::teams_in_scope(store, agents, rows)?;
    for row in &mut rows {
        resolve_team_character(store, row)?;
    }
    Ok(TeamList {
        teams: rows.iter().map(team_view).collect(),
    })
}

/// `team.show`: an agent run is refused a team with no place in its scope (decision 0191, G-d, fail closed). The
/// team's view lists nothing, so there is nothing to trim.
pub(super) fn show_team(
    store: &Store,
    agents: &Agents,
    params: &TeamRef,
) -> Result<Team, ErrorBody> {
    let mut row = run_lists::visible_team(store, agents, teams::SHOW, &params.team)?;
    resolve_team_character(store, &mut row)?;
    Ok(team_view(&row))
}

async fn update(ctx: RequestCtx, params: TeamUpdateParams) -> Result<Team, ErrorBody> {
    if let Some(access) = params.access {
        checked_access(&ctx, access)?;
    }
    let sync_swarm = params.character.is_some();
    let principal = ctx.principal.clone();
    let team = blocking(&ctx, move |store, _agents| {
        update_team(store, &principal, params)
    })
    .await?;
    publish(&ctx, TOPIC_TEAM_CHANGED, &team.id);
    if sync_swarm {
        publish(&ctx, TOPIC_TEAM_SWARM_CHANGED, &team.id);
    }
    Ok(team)
}

/// Removes the team with its bots, projects and tasks. Each removed task is published as changed.
async fn remove(ctx: RequestCtx, params: TeamRemoveParams) -> Result<Team, ErrorBody> {
    let (team, tasks) = blocking(&ctx, move |store, agents| {
        remove_team(store, agents, params)
    })
    .await?;
    publish(&ctx, TOPIC_TEAM_CHANGED, &team.id);
    for id in &tasks {
        publish(&ctx, TOPIC_TASK_CHANGED, id);
    }
    Ok(team)
}

/// Makes a team. Refused for an agent run (decision 0191, G-i): the owner addresses a team by its name, so a run never
/// makes one, which could take a name the owner means for another.
pub(super) fn create_team(
    store: &Store,
    principal: &Principal,
    params: TeamCreateParams,
) -> Result<Team, ErrorBody> {
    if let Some(run) = principal.run() {
        let mut refusal = run.refusal(teams::CREATE, None);
        refusal.message = format!(
            "team.create from agent run {} is refused: the owner addresses a team by its name, so a run never makes \
             one; delegate to your own team with team delegate, or ask the owner to create it from their own client",
            run.session
        );
        return Err(refusal.into());
    }
    let name = non_blank(&params.name, "the team name")?;
    refuse_name_taken_ignoring_case(store, None, &name)?;
    let explicit_character = params.character.map(character_name).transpose()?;
    let row = TeamRow {
        id: new_id(),
        name,
        purpose: optional_text(params.purpose).unwrap_or_default(),
        character: explicit_character.unwrap_or("hexagon").to_owned(),
        access: access_name(params.access.unwrap_or_default())?.to_owned(),
        workspaces: params.workspaces.unwrap_or(false),
        created_at: now_ms(),
    };
    store.insert_team(&row).map_err(store_error)?;
    super::swarm::ensure_defaults(store, &row.id, row.created_at)?;
    if let Some(character) = explicit_character {
        super::swarm::sync_coordinator_character(store, &row.id, character, row.created_at)?;
    }
    Ok(team_view(&row))
}

/// Changes a team. A run changes what the room router reads (the name, the purpose) or where work runs (the workspaces
/// flag) only for a team whose every place is in its scope (decision 0191, G-i), as a bot's rename: a run never changes
/// where an owner's room line goes elsewhere.
pub(super) fn update_team(
    store: &Store,
    principal: &Principal,
    params: TeamUpdateParams,
) -> Result<Team, ErrorBody> {
    let mut row = selectors::team(store, &params.team)?;
    if params.name.is_some() || params.purpose.is_some() || params.workspaces.is_some() {
        super::require_team_in_scope(store, principal, teams::UPDATE, &row)?;
    }
    if let Some(name) = params.name {
        row.name = non_blank(&name, "the team name")?;
        refuse_name_taken_ignoring_case(store, Some(&row.id), &row.name)?;
    }
    if let Some(purpose) = params.purpose {
        row.purpose = purpose.trim().to_owned();
    }
    let sync_character = params.character.map(character_name).transpose()?;
    if let Some(character) = sync_character {
        row.character = character.to_owned();
    } else {
        resolve_team_character(store, &mut row)?;
    }
    if let Some(access) = params.access {
        row.access = access_name(access)?.to_owned();
    }
    if let Some(workspaces) = params.workspaces {
        row.workspaces = workspaces;
    }
    if !store.update_team(&row).map_err(store_error)? {
        return Err(removed_meanwhile("team"));
    }
    if let Some(character) = sync_character {
        super::swarm::sync_coordinator_character(store, &row.id, character, now_ms())?;
    }
    Ok(team_view(&row))
}

/// Refuses `name` when another team's name reads the same to the room router ([`team_route_key`]: no surrounding
/// quotes, dots, stars or spaces, no ASCII case), since such a name would take the other team's `@team:` lines
/// (decision 0191, G-i). `own` is the team being renamed.
fn refuse_name_taken_ignoring_case(
    store: &Store,
    own: Option<&str>,
    name: &str,
) -> Result<(), ErrorBody> {
    let key = team_route_key(name);
    let teams = store.list_teams().map_err(store_error)?;
    match teams
        .iter()
        .find(|team| Some(team.id.as_str()) != own && team_route_key(&team.name) == key)
    {
        Some(taken) => Err(ErrorBody::new(
            codes::TEAM_NAME_IN_USE,
            format!(
                "another team has this name: {} reads the same in the room, ignoring case, quotes, dots and \
                 stars; choose another name",
                taken.name
            ),
        )),
        None => Ok(()),
    }
}

/// Refused while a task of the team runs, unless `force` is given. Returns the team and the ids of its removed tasks.
fn remove_team(
    store: &Store,
    agents: &Agents,
    params: TeamRemoveParams,
) -> Result<(Team, Vec<String>), ErrorBody> {
    let row = selectors::team(store, &params.team)?;
    let tasks = store.list_tasks(Some(&row.id)).map_err(store_error)?;
    if !params.force && task::any_running(agents, &tasks)? {
        return Err(ErrorBody::new(
            codes::TASK_RUNNING,
            format!(
                "team {} has a running task; stop it or remove the team with force",
                row.name
            ),
        ));
    }
    if !store.delete_team(&row.id).map_err(store_error)? {
        return Err(removed_meanwhile("team"));
    }
    let removed_tasks = tasks.into_iter().map(|task| task.id).collect();
    Ok((team_view(&row), removed_tasks))
}

fn removed_meanwhile(what: &str) -> ErrorBody {
    ErrorBody::new(
        codes::INTERNAL,
        format!("the {what} was removed by another call"),
    )
}

/// The store name of a shape. A shape from a newer peer is refused.
pub(super) fn character_name(character: TeamCharacter) -> Result<&'static str, ErrorBody> {
    CHARACTERS
        .iter()
        .find(|(known, _)| *known == character)
        .map(|(_, name)| *name)
        .ok_or_else(|| invalid("the team character is not one of the six shapes"))
}

pub(super) fn character_of(name: &str) -> TeamCharacter {
    if name == "star" {
        return TeamCharacter::Blob;
    }
    CHARACTERS
        .iter()
        .find(|(_, known)| *known == name)
        .map_or(TeamCharacter::Unknown, |(character, _)| *character)
}

/// Refuses full access to a caller below host-admin scope: a full-access team's bots skip permission prompts, and runs
/// of routines a host-admin set up also hold vault secrets (decisions 0071 and 0083).
fn checked_access(ctx: &RequestCtx, access: TeamAccess) -> Result<TeamAccess, ErrorBody> {
    full_access_by(&ctx.principal, access, is_host_admin(ctx))
}

/// [`checked_access`] for `principal`. An agent run holds host-admin, yet never chooses full access, which is a bypass
/// mode for every bot of the team (decision 0191, 0083 R1).
fn full_access_by(
    principal: &Principal,
    access: TeamAccess,
    host_admin: bool,
) -> Result<TeamAccess, ErrorBody> {
    if access == TeamAccess::Full
        && let Some(run) = principal.run()
    {
        return Err(ErrorBody::new(
            codes::AGENT_MODE_UNAVAILABLE,
            format!(
                "agent run {} cannot give a team full access, which runs its bots in bypass mode; use --access default, \
                 or ask the owner to choose full access from their own client",
                run.session
            ),
        ));
    }
    if access == TeamAccess::Full && !host_admin {
        return Err(ErrorBody::new(
            codes::PERMISSION_DENIED,
            "full team access needs a host-admin caller, because the team's bots then run without asking for permission; use --access default, or ask the host's owner",
        ));
    }
    Ok(access)
}

/// The store name of an access mode.
fn access_name(access: TeamAccess) -> Result<&'static str, ErrorBody> {
    match access {
        TeamAccess::Full => Ok(ACCESS_FULL),
        TeamAccess::Default => Ok("default"),
        TeamAccess::Unknown => Err(invalid("the team access is not a known mode")),
    }
}

/// The store name of full access: bots run in their kind's bypass mode.
pub(super) const ACCESS_FULL: &str = "full";

fn access_of(name: &str) -> TeamAccess {
    match name {
        ACCESS_FULL => TeamAccess::Full,
        "default" => TeamAccess::Default,
        _ => TeamAccess::Unknown,
    }
}

/// Resolves a team's character from its Coordinator role when present, syncing a diverged
/// `teams.character` row in SQLite so reads and updates always return the Coordinator's character.
fn resolve_team_character(store: &Store, row: &mut TeamRow) -> Result<(), ErrorBody> {
    if let Some(coord) = store
        .get_team_system_role(&row.id, "coordinator")
        .map_err(store_error)?
        && let Ok(canonical) = character_name(character_of(&coord.character))
        && row.character != canonical
    {
        row.character = canonical.to_owned();
        store.update_team(row).map_err(store_error)?;
    }
    Ok(())
}

fn team_view(row: &TeamRow) -> Team {
    Team {
        id: row.id.clone(),
        name: row.name.clone(),
        purpose: row.purpose.clone(),
        character: character_of(&row.character),
        access: access_of(&row.access),
        workspaces: row.workspaces,
        created_at_ms: row.created_at,
    }
}

#[cfg(test)]
mod run_tests {
    use super::*;
    use crate::permission::tests::run_principal;

    #[test]
    fn an_agent_run_never_gives_a_team_full_access() {
        let refused = full_access_by(&run_principal(), TeamAccess::Full, true).unwrap_err();
        assert_eq!(refused.code, codes::AGENT_MODE_UNAVAILABLE);
        assert!(
            refused.message.contains("--access default"),
            "{}",
            refused.message
        );
        assert_eq!(
            full_access_by(&run_principal(), TeamAccess::Default, true),
            Ok(TeamAccess::Default)
        );
        // The owner's own client may; a device below host-admin may not, as before.
        assert_eq!(
            full_access_by(&Principal::Owner, TeamAccess::Full, true),
            Ok(TeamAccess::Full)
        );
        assert!(full_access_by(&Principal::Owner, TeamAccess::Full, false).is_err());
    }
}
