//! `team.board`: a team's Board, its tasks in four columns, each card in its column (capability `teams/1`, decision 0072).

use std::collections::HashMap;

use massorca_core_agents::Agents;
use massorca_core_store::{BotRow, Store};
use massorca_protocol::methods::tasks::Column;
use massorca_protocol::methods::teams::{self, Board, BoardCard, BoardColumn, BoardParams};
use massorca_protocol::{ErrorBody, capabilities};

use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::owner::Owner;
use crate::permission::Permission;
use crate::registry::RegistrationHandle;

use super::task_state;
use super::{blocking, selectors, store_error};

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    Ok(vec![registries.methods.register(
        Owner::Core,
        teams::BOARD,
        capabilities::TEAMS,
        Permission::Read,
        board,
    )?])
}

async fn board(ctx: RequestCtx, params: BoardParams) -> Result<Board, ErrorBody> {
    blocking(&ctx, move |store, agents| board_of(store, agents, params)).await
}

/// The Board of one team, or of one of its projects: every column, in order, with its cards oldest first. An agent run,
/// the caller of `agents`, sees its own team's cards and those whose place is in its scope (decision 0191, G-d).
pub(super) fn board_of(
    store: &Store,
    agents: &Agents,
    params: BoardParams,
) -> Result<Board, ErrorBody> {
    let team = selectors::team(store, &params.team)?;
    let project = params
        .project
        .as_deref()
        .map(|selector| selectors::team_project(store, &team, selector))
        .transpose()?;
    let rows = match &project {
        Some(project) => store
            .list_tasks_of_project(&project.id)
            .map_err(store_error)?,
        None => store.list_tasks(Some(&team.id)).map_err(store_error)?,
    };
    let rows = super::run_lists::tasks_in_scope(store, agents, rows)?;
    let team_names: HashMap<String, String> = match &project {
        Some(_) => store
            .list_teams()
            .map_err(store_error)?
            .into_iter()
            .map(|row| (row.id, row.name))
            .collect(),
        None => HashMap::from([(team.id.clone(), team.name.clone())]),
    };
    let mut team_ids: Vec<String> = match &project {
        Some(project) => {
            let mut ids = vec![project.team_id.clone()];
            ids.extend(
                store
                    .list_project_linked_team_ids(&project.id)
                    .map_err(store_error)?,
            );
            if !ids.contains(&team.id) {
                ids.push(team.id.clone());
            }
            for row in &rows {
                if !ids.contains(&row.team_id) {
                    ids.push(row.team_id.clone());
                }
            }
            ids
        }
        None => vec![team.id.clone()],
    };
    team_ids.sort();
    team_ids.dedup();
    let mut bots_by_team: HashMap<String, Vec<BotRow>> = HashMap::with_capacity(team_ids.len());
    for id in team_ids {
        let bots = store.list_bots(&id).map_err(store_error)?;
        bots_by_team.insert(id, bots);
    }

    let mut columns: Vec<BoardColumn> = Column::ALL
        .into_iter()
        .map(|column| BoardColumn {
            column,
            cards: Vec::new(),
        })
        .collect();
    for row in rows {
        if project
            .as_ref()
            .is_some_and(|project| row.project_id.as_deref() != Some(project.id.as_str()))
        {
            continue;
        }
        let standing = task_state::standing(&row, &task_state::load(agents, &row)?);
        let bot = row.bot_id.as_ref().and_then(|id| {
            bots_by_team
                .get(&row.team_id)
                .and_then(|bots| bots.iter().find(|bot| &bot.id == id))
        });
        let card = BoardCard {
            id: row.id.clone(),
            title: row.title.clone(),
            team_id: Some(row.team_id.clone()),
            team_name: team_names.get(&row.team_id).cloned(),
            bot: bot.map(|bot| bot.name.clone()),
            bot_id: row.bot_id.clone(),
            state: standing.state,
            last_known: standing.last_known,
            error: row.error.clone(),
            error_code: row.error_code.clone(),
            session_id: row.session_id.clone(),
            workspace_id: row.workspace_id.clone(),
            branch: row.branch.clone(),
            at_ms: row.updated_at,
        };
        if let Some(column) = columns
            .iter_mut()
            .find(|column| column.column == standing.column)
        {
            column.cards.push(card);
        }
    }
    Ok(Board {
        team_id: team.id.clone(),
        project_id: project.map(|project| project.id),
        columns,
    })
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::tasks::CardState;

    use super::*;
    use crate::features::teams::scope_tests;
    use crate::features::teams::task_start::run_scope_tests::agents_over;

    #[test]
    fn a_failed_start_stays_not_started_in_the_first_column_with_its_error() {
        let store = scope_tests::board();
        let root = tempfile::tempdir().unwrap();
        let agents = agents_over(&store, root.path());
        let row = scope_tests::task(&store, "a", None, None);
        store
            .set_task_start_error(
                &row.id,
                "agent.not_installed",
                "The agent is not installed.",
                1,
            )
            .unwrap();

        let shown = board_of(
            &store,
            &agents,
            BoardParams {
                team: "a".to_owned(),
                project: None,
            },
        )
        .unwrap();
        let open = &shown.columns[0];
        assert_eq!(open.column, Column::Open);
        let card = open
            .cards
            .iter()
            .find(|card| card.id == row.id)
            .expect("the failed start is in the first column");
        assert_eq!(card.state, CardState::NotStarted);
        assert_eq!(card.error.as_deref(), Some("The agent is not installed."));
        assert_eq!(card.error_code.as_deref(), Some("agent.not_installed"));
        assert!(
            shown.columns[1..]
                .iter()
                .all(|column| column.cards.iter().all(|card| card.id != row.id))
        );
    }

    #[test]
    fn board_of_populates_card_session_id_from_task_row() {
        let store = scope_tests::board();
        let root = tempfile::tempdir().unwrap();
        let agents = agents_over(&store, root.path());
        let row = scope_tests::task(&store, "a", None, None);
        assert!(
            store
                .link_task_session(&row.id, "sess-board-1", 10)
                .unwrap()
        );

        let shown = board_of(
            &store,
            &agents,
            BoardParams {
                team: "a".to_owned(),
                project: None,
            },
        )
        .unwrap();
        let card = shown
            .columns
            .iter()
            .flat_map(|col| col.cards.iter())
            .find(|card| card.id == row.id)
            .expect("task card present on board");
        assert_eq!(card.session_id.as_deref(), Some("sess-board-1"));
    }
}
