//! `team.bot_list`, `team.bot_add`, `team.bot_update` and `team.bot_rm` (capability `teams/1`, decision 0072).

use massorca_core_agents::Agents;
use massorca_core_store::{BotRow, Store, new_id, now_ms};
use massorca_protocol::methods::events::{TOPIC_TASK_CHANGED, TOPIC_TEAM_CHANGED};
use massorca_protocol::methods::tasks::Column;
use massorca_protocol::methods::teams::{
    self, Bot, BotAddParams, BotList, BotRemoveParams, BotUpdateParams, MAX_BOT_SKILLS,
    TeamCharacter, TeamRef,
};
use massorca_protocol::{ErrorBody, capabilities, codes};

use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::workspace_domain::publish;
use crate::owner::Owner;
use crate::permission::{Permission, Principal};
use crate::registry::RegistrationHandle;

use super::task_state;
use super::{blocking, invalid, non_blank, optional_text, selectors, store_error};

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    let methods = &registries.methods;
    Ok(vec![
        methods.register(
            Owner::Core,
            teams::BOT_LIST,
            capabilities::TEAMS,
            Permission::Read,
            list,
        )?,
        methods.register(
            Owner::Core,
            teams::BOT_ADD,
            capabilities::TEAMS,
            Permission::Workspace,
            add,
        )?,
        methods.register(
            Owner::Core,
            teams::BOT_UPDATE,
            capabilities::TEAMS,
            Permission::Workspace,
            update,
        )?,
        methods.register(
            Owner::Core,
            teams::BOT_REMOVE,
            capabilities::TEAMS,
            Permission::Workspace,
            remove,
        )?,
    ])
}

async fn list(ctx: RequestCtx, params: TeamRef) -> Result<BotList, ErrorBody> {
    blocking(&ctx, move |store, agents| list_bots(store, agents, &params)).await
}

/// `team.bot_list` for the caller of `agents`: a run reads only a team with a place in its scope (decision 0191, G-d).
pub(super) fn list_bots(
    store: &Store,
    agents: &Agents,
    params: &TeamRef,
) -> Result<BotList, ErrorBody> {
    let team = super::run_lists::visible_team(store, agents, teams::BOT_LIST, &params.team)?;
    let rows = store.list_bots(&team.id).map_err(store_error)?;
    let mut skills = store.team_bot_skills(&team.id).map_err(store_error)?;
    let mut characters = store.team_bot_characters(&team.id).map_err(store_error)?;
    Ok(BotList {
        bots: rows
            .iter()
            .map(|row| {
                let character = characters
                    .remove(&row.id)
                    .map(|name| super::team::character_of(&name))
                    .unwrap_or_default();
                bot_view(row, skills.remove(&row.id).unwrap_or_default(), character)
            })
            .collect(),
    })
}

async fn add(ctx: RequestCtx, params: BotAddParams) -> Result<Bot, ErrorBody> {
    let principal = ctx.principal.clone();
    let bot = blocking(&ctx, move |store, _agents| {
        add_bot(store, &principal, params)
    })
    .await?;
    publish(&ctx, TOPIC_TEAM_CHANGED, &bot.team_id);
    Ok(bot)
}

async fn update(ctx: RequestCtx, params: BotUpdateParams) -> Result<Bot, ErrorBody> {
    let principal = ctx.principal.clone();
    let bot = blocking(&ctx, move |store, _agents| {
        update_bot(store, &principal, params)
    })
    .await?;
    publish(&ctx, TOPIC_TEAM_CHANGED, &bot.team_id);
    Ok(bot)
}

/// Removes a bot. The tasks it was linked to keep no bot, and each one is published as changed.
async fn remove(ctx: RequestCtx, params: BotRemoveParams) -> Result<Bot, ErrorBody> {
    let principal = ctx.principal.clone();
    let (bot, tasks) = blocking(&ctx, move |store, agents| {
        remove_bot(store, agents, &principal, params)
    })
    .await?;
    publish(&ctx, TOPIC_TEAM_CHANGED, &bot.team_id);
    for id in &tasks {
        publish(&ctx, TOPIC_TASK_CHANGED, id);
    }
    Ok(bot)
}

/// Adds a bot. Its team starts it later in every place it uses, so an agent run adds one only to a team in its scope
/// (decision 0191, B1).
pub(super) fn add_bot(
    store: &Store,
    principal: &Principal,
    params: BotAddParams,
) -> Result<Bot, ErrorBody> {
    let team = selectors::team(store, &params.team)?;
    super::require_team_in_scope(store, principal, teams::BOT_ADD, &team)?;
    let name = non_blank(&params.name, "the bot name")?;
    if super::swarm::is_reserved_role_name(&name) {
        return Err(ErrorBody::new(
            codes::TEAM_SYSTEM_ROLE_FIXED,
            "Coordinator and Monitor are fixed system roles and cannot be added as user bots",
        ));
    }
    let skills = skill_names(params.skills)?;
    let character = match params.character {
        Some(character) => super::team::character_name(character)?.to_owned(),
        None => default_bot_character(store, &team.id)?.to_owned(),
    };
    let row = BotRow {
        id: new_id(),
        team_id: team.id.clone(),
        name,
        job: non_blank(&params.job, "the bot's job")?,
        kind: non_blank(&params.kind, "the agent kind")?,
        model: optional_text(params.model),
        effort: optional_text(params.effort),
        lead: params.lead,
        created_at: now_ms(),
    };
    store
        .insert_bot_with_details(&row, &skills, &character)
        .map_err(store_error)?;
    Ok(bot_view(
        &row,
        skills,
        super::team::character_of(&character),
    ))
}

/// Changes a bot. Its team starts that bot later in every place it uses, so an agent run changes only a bot of a team in
/// its scope (decision 0191, G-c).
pub(super) fn update_bot(
    store: &Store,
    principal: &Principal,
    params: BotUpdateParams,
) -> Result<Bot, ErrorBody> {
    let team = selectors::team(store, &params.team)?;
    // What the bot is called, runs as or does changes every place its team uses: the room starts a bot by its name
    // (decision 0191, G-c).
    let launch = params.name.is_some()
        || params.job.is_some()
        || params.kind.is_some()
        || params.model.is_some()
        || params.effort.is_some()
        || params.lead.is_some()
        || params.skills.is_some();
    if launch {
        super::require_team_in_scope(store, principal, teams::BOT_UPDATE, &team)?;
    }
    let mut row = selectors::bot(store, &team, &params.bot)?;
    let skills = params.skills.map(skill_names).transpose()?;
    let next_character = params
        .character
        .map(super::team::character_name)
        .transpose()?;
    if let Some(name) = params.name {
        let name = non_blank(&name, "the bot name")?;
        if super::swarm::is_reserved_role_name(&name) {
            return Err(ErrorBody::new(
                codes::TEAM_SYSTEM_ROLE_FIXED,
                "Coordinator and Monitor are fixed system roles and cannot be used as a user bot name",
            ));
        }
        row.name = name;
    }
    if let Some(job) = params.job {
        row.job = non_blank(&job, "the bot's job")?;
    }
    if let Some(kind) = params.kind {
        row.kind = non_blank(&kind, "the agent kind")?;
    }
    if let Some(model) = params.model {
        row.model = optional_text(Some(model));
    }
    if let Some(effort) = params.effort {
        row.effort = optional_text(Some(effort));
    }
    if let Some(lead) = params.lead {
        row.lead = lead;
    }
    if !store.update_bot(&row).map_err(store_error)? {
        return Err(ErrorBody::new(
            codes::INTERNAL,
            "the bot was removed by another call",
        ));
    }
    let character = match next_character {
        Some(name) => {
            store
                .set_bot_character(&row.id, name)
                .map_err(store_error)?;
            super::team::character_of(name)
        }
        None => store
            .bot_character(&row.id)
            .map_err(store_error)?
            .map(|name| super::team::character_of(&name))
            .unwrap_or_default(),
    };
    let skills = match skills {
        Some(skills) => {
            store
                .set_bot_skills(&row.id, &skills)
                .map_err(store_error)?;
            skills
        }
        None => store.bot_skills(&row.id).map_err(store_error)?,
    };
    Ok(bot_view(&row, skills, character))
}

/// Refused while the bot owns open tasks, unless `unassign` is given. Returns the bot and the ids of its linked tasks.
/// An agent run removes a bot only of a team in its scope, as it adds one (decision 0191, B1).
pub(super) fn remove_bot(
    store: &Store,
    agents: &Agents,
    principal: &Principal,
    params: BotRemoveParams,
) -> Result<(Bot, Vec<String>), ErrorBody> {
    let team = selectors::team(store, &params.team)?;
    super::require_team_in_scope(store, principal, teams::BOT_REMOVE, &team)?;
    let row = match selectors::bot(store, &team, &params.bot) {
        Ok(row) => row,
        Err(err) if super::swarm::is_system_role_selector(&team.id, &params.bot) => {
            let _ = err;
            return Err(ErrorBody::new(
                codes::TEAM_SYSTEM_ROLE_FIXED,
                "Coordinator and Monitor are fixed system roles and cannot be removed",
            ));
        }
        Err(err) => return Err(err),
    };
    let skills = store.bot_skills(&row.id).map_err(store_error)?;
    let character = store
        .bot_character(&row.id)
        .map_err(store_error)?
        .map(|name| super::team::character_of(&name))
        .unwrap_or_default();
    let linked = store.list_tasks_of_bot(&row.id).map_err(store_error)?;
    let mut open = 0;
    for task in &linked {
        let session = task_state::load(agents, task)?;
        if task_state::standing(task, &session).column != Column::Done {
            open += 1;
        }
    }
    if open > 0 && !params.unassign {
        return Err(ErrorBody::new(
            codes::BOT_HAS_TASKS,
            format!(
                "bot {} owns {open} open task(s); unassign them to remove it",
                row.name
            ),
        ));
    }
    if !store.delete_bot(&row.id).map_err(store_error)? {
        return Err(ErrorBody::new(
            codes::INTERNAL,
            "the bot was removed by another call",
        ));
    }
    let tasks = linked.into_iter().map(|task| task.id).collect();
    Ok((bot_view(&row, skills, character), tasks))
}

/// The skill names as given, trimmed, without blanks or repeats; more than [`MAX_BOT_SKILLS`] is refused.
fn skill_names(given: Vec<String>) -> Result<Vec<String>, ErrorBody> {
    let mut names: Vec<String> = Vec::new();
    for name in given {
        let name = name.trim();
        if !name.is_empty() && !names.iter().any(|kept| kept == name) {
            names.push(name.to_owned());
        }
    }
    if names.len() > MAX_BOT_SKILLS {
        return Err(invalid(format!(
            "a bot takes at most {MAX_BOT_SKILLS} skills; {} were given",
            names.len()
        )));
    }
    Ok(names)
}

/// Picks the first unused character in `team_id` among the six characters, or cycles by bot count when all are used.
fn default_bot_character(store: &Store, team_id: &str) -> Result<&'static str, ErrorBody> {
    let existing = store.team_bot_characters(team_id).map_err(store_error)?;
    let used: Vec<TeamCharacter> = existing
        .values()
        .map(|name| super::team::character_of(name))
        .collect();
    let chosen = TeamCharacter::ALL
        .iter()
        .copied()
        .find(|candidate| !used.contains(candidate))
        .unwrap_or_else(|| TeamCharacter::ALL[existing.len() % TeamCharacter::ALL.len()]);
    super::team::character_name(chosen)
}

fn bot_view(row: &BotRow, skills: Vec<String>, character: TeamCharacter) -> Bot {
    Bot {
        id: row.id.clone(),
        team_id: row.team_id.clone(),
        name: row.name.clone(),
        job: row.job.clone(),
        kind: row.kind.clone(),
        model: row.model.clone(),
        effort: row.effort.clone(),
        lead: row.lead,
        created_at_ms: row.created_at,
        skills,
        character,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::teams::task_start::run_scope_tests::agents_over;
    use crate::features::teams::team::{create_team, show_team, update_team};
    use massorca_protocol::methods::teams::{TeamCreateParams, TeamUpdateParams};

    #[test]
    fn bot_character_persists_in_sqlite_and_stays_isolated_from_team_character() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("in-memory store");
        let agents = agents_over(&store, dir.path());

        let created_team = create_team(
            &store,
            &Principal::Owner,
            TeamCreateParams {
                name: "Platform".into(),
                purpose: None,
                character: Some(TeamCharacter::Square),
                access: None,
                workspaces: None,
            },
        )
        .expect("create team");
        assert_eq!(created_team.character, TeamCharacter::Square);

        let added = add_bot(
            &store,
            &Principal::Owner,
            BotAddParams {
                team: created_team.id.clone(),
                name: "Nora".into(),
                job: "Reviews".into(),
                kind: "claude".into(),
                model: None,
                effort: None,
                lead: false,
                skills: Vec::new(),
                character: Some(TeamCharacter::Hexagon),
            },
        )
        .expect("add bot");
        assert_eq!(added.character, TeamCharacter::Hexagon);

        // Updating only character persists in SQLite and is returned by update_bot & list_bots.
        let updated = update_bot(
            &store,
            &Principal::Owner,
            BotUpdateParams {
                team: created_team.id.clone(),
                bot: added.id.clone(),
                name: None,
                job: None,
                kind: None,
                model: None,
                effort: None,
                lead: None,
                skills: None,
                character: Some(TeamCharacter::Diamond),
            },
        )
        .expect("update bot character");
        assert_eq!(updated.character, TeamCharacter::Diamond);

        // Updating another bot field with character=None keeps the saved character.
        let renamed = update_bot(
            &store,
            &Principal::Owner,
            BotUpdateParams {
                team: created_team.id.clone(),
                bot: added.id.clone(),
                name: Some("Lucia".into()),
                job: None,
                kind: None,
                model: None,
                effort: None,
                lead: None,
                skills: None,
                character: None,
            },
        )
        .expect("rename bot");
        assert_eq!(renamed.character, TeamCharacter::Diamond);

        // Changing team.character never overwrites user bots' characters.
        let updated_team = update_team(
            &store,
            &Principal::Owner,
            TeamUpdateParams {
                team: created_team.id.clone(),
                name: None,
                purpose: None,
                character: Some(TeamCharacter::Blob),
                access: None,
                workspaces: None,
            },
        )
        .expect("update team character");
        assert_eq!(updated_team.character, TeamCharacter::Blob);

        let team_after = show_team(
            &store,
            &agents,
            &TeamRef {
                team: created_team.id.clone(),
            },
        )
        .expect("show team");
        assert_eq!(team_after.character, TeamCharacter::Blob);

        let listed = list_bots(
            &store,
            &agents,
            &TeamRef {
                team: created_team.id,
            },
        )
        .expect("list bots");
        assert_eq!(listed.bots.len(), 1);
        assert_eq!(listed.bots[0].name, "Lucia");
        assert_eq!(listed.bots[0].character, TeamCharacter::Diamond);
    }
}
