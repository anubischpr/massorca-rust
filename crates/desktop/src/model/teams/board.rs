//! The Board's keyboard move (D-WS-30, BoardColumn): pick a card up, move it between columns and
//! places, then drop it or cancel. A drop changes the column only; the shell sends the call it asks for.

use super::filters::keeps;
use super::state::{TeamError, TeamsState};
use super::types::{BoardOwner, Column, Pick, Task, TaskId, TaskSwarmInfo};
use crate::model::shell::HostReach;
use crate::service::TeamRecord;
use massorca_protocol::methods::teams::{BoardCard as WireBoardCard, TeamCharacter};

/// One card of a Board column, as the page draws it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardView {
    pub id: TaskId,
    pub title: String,
    pub bot: Option<String>,
    /// The initial bot/worker that started this task when a different actor later took over or completed it.
    pub initial_bot: Option<String>,
    pub bot_character: Option<TeamCharacter>,
    /// Wire id of the team owning this card when it belongs to a linked team on a shared project.
    pub source_team_id: Option<String>,
    /// Display name of the linked team owning this card when it differs from the project owner.
    pub source_team_name: Option<String>,
    pub time: Option<String>,
    pub note: Option<String>,
    pub reach: HostReach,
    /// Why the bot on the card cannot run; the card says so. `None` when it can run.
    pub kind_unavailable: Option<&'static str>,
    /// The card is picked up for a move and drawn raised.
    pub lifted: bool,
    /// Linked Swarm mission task metadata (lane queue, ephemeral worker, bring-back status).
    pub swarm: Option<TaskSwarmInfo>,
}

impl TeamsState {
    /// Resolves `(team_id, team_name)` for a wire `BoardCard` across `owner_team` and `all_teams`.
    pub fn wire_card_team_meta(
        wire_card: &WireBoardCard,
        owner_team: &TeamRecord,
        all_teams: &[TeamRecord],
    ) -> (Option<String>, Option<String>) {
        if wire_card.team_id.is_some() || wire_card.team_name.is_some() {
            let resolved_name = wire_card.team_name.clone().or_else(|| {
                wire_card.team_id.as_deref().and_then(|id| {
                    if owner_team.team.id == id {
                        Some(owner_team.team.name.clone())
                    } else {
                        all_teams
                            .iter()
                            .find(|record| record.team.id == id)
                            .map(|record| record.team.name.clone())
                    }
                })
            });
            let resolved_id = wire_card.team_id.clone().or_else(|| {
                resolved_name.as_deref().and_then(|name| {
                    if owner_team.team.name.eq_ignore_ascii_case(name) {
                        Some(owner_team.team.id.clone())
                    } else {
                        all_teams
                            .iter()
                            .find(|record| record.team.name.eq_ignore_ascii_case(name))
                            .map(|record| record.team.id.clone())
                    }
                })
            });
            return (resolved_id, resolved_name);
        }
        if let Some(bot_id) = wire_card.bot_id.as_deref()
            && let Some(source) = owner_team
                .bots
                .iter()
                .any(|bot| bot.id == bot_id)
                .then_some(owner_team)
                .or_else(|| {
                    all_teams
                        .iter()
                        .find(|record| record.bots.iter().any(|bot| bot.id == bot_id))
                })
        {
            return (Some(source.team.id.clone()), Some(source.team.name.clone()));
        }
        if let Some(bot_name) = wire_card.bot.as_deref()
            && let Some(source) = owner_team
                .bots
                .iter()
                .any(|bot| bot.name.eq_ignore_ascii_case(bot_name))
                .then_some(owner_team)
                .or_else(|| {
                    all_teams.iter().find(|record| {
                        record
                            .bots
                            .iter()
                            .any(|bot| bot.name.eq_ignore_ascii_case(bot_name))
                    })
                })
        {
            return (Some(source.team.id.clone()), Some(source.team.name.clone()));
        }
        (None, None)
    }
}

/// One column of a Board and its cards, in the order they show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnView {
    pub column: Column,
    pub cards: Vec<CardView>,
}

/// A Board as the page draws it: its four columns, with a picked card already in its place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardView {
    pub columns: Vec<ColumnView>,
}

/// An arrow key, as the Board reads it while a card is picked up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickStep {
    Left,
    Right,
    Up,
    Down,
}

/// Where a card landed, for the announcement "Moved to Running, position 2 of 3."
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Landing {
    pub column: Column,
    /// Counted from 1 among the cards in the column.
    pub position: usize,
    pub total: usize,
}

impl Landing {
    pub fn announcement(self) -> String {
        format!(
            "Moved to {}, position {} of {}.",
            self.column.title(),
            self.position,
            self.total
        )
    }
}

impl TeamsState {
    /// Picks a card up. Only one card can be picked up at a time.
    pub fn pick_task(&mut self, board: BoardOwner, task: TaskId) -> Result<(), TeamError> {
        self.require_connected()?;
        self.set_notice(None);
        self.clear_highlighted_task();
        let tasks = self.tasks(board).ok_or(TeamError::Missing)?;
        let at = tasks
            .iter()
            .position(|item| item.id == task && self.shows(board, item.id))
            .ok_or(TeamError::Missing)?;
        let column = tasks[at].column;
        let index = tasks[..at]
            .iter()
            .filter(|item| item.column == column && self.shows(board, item.id))
            .count();
        self.set_pick(Some(Pick {
            board,
            task,
            column,
            index,
        }));
        Ok(())
    }

    /// Moves the picked card one step. Returns false at an edge or with nothing picked up.
    pub fn step_pick(&mut self, step: PickStep) -> bool {
        let Some(pick) = self.pick().cloned() else {
            return false;
        };
        let Some(tasks) = self.tasks(pick.board) else {
            return false;
        };
        let others = |column: Column| {
            tasks
                .iter()
                .filter(|item| {
                    item.column == column && item.id != pick.task && self.shows(pick.board, item.id)
                })
                .count()
        };
        let next = match step {
            PickStep::Left | PickStep::Right => {
                let column = match step {
                    PickStep::Left => pick.column.previous(),
                    _ => pick.column.next(),
                };
                column.map(|column| (column, pick.index.min(others(column))))
            }
            PickStep::Up => (pick.index > 0).then(|| (pick.column, pick.index - 1)),
            PickStep::Down => {
                let last = others(pick.column);
                (pick.index < last).then(|| (pick.column, pick.index + 1))
            }
        };
        let Some((column, index)) = next else {
            return false;
        };
        self.set_pick(Some(Pick {
            column,
            index,
            ..pick
        }));
        true
    }

    /// Drops the picked card where it stands and returns where it landed.
    pub fn drop_pick(&mut self) -> Result<Landing, TeamError> {
        let pick = self.pick().cloned().ok_or(TeamError::Missing)?;
        self.set_pick(None);
        let shown = self.shown_ids(pick.board);
        let tasks = self.tasks_mut(pick.board).ok_or(TeamError::Missing)?;
        let at = tasks
            .iter()
            .position(|item| item.id == pick.task)
            .ok_or(TeamError::Missing)?;
        let mut task = tasks.remove(at);
        task.column = pick.column;
        let places: Vec<usize> = tasks
            .iter()
            .enumerate()
            .filter(|(_, item)| item.column == pick.column && shown.contains(&item.id))
            .map(|(position, _)| position)
            .collect();
        let insert_at = places
            .get(pick.index)
            .copied()
            .or_else(|| places.last().map(|last| last + 1))
            .unwrap_or(tasks.len());
        tasks.insert(insert_at, task);
        Ok(Landing {
            column: pick.column,
            position: pick.index + 1,
            total: places.len() + 1,
        })
    }

    /// The Board as the page draws it. A picked card sits where the keys would drop it.
    pub fn board_view(&self, board: BoardOwner) -> Option<BoardView> {
        let team = match board {
            BoardOwner::Team(team) => self.team(team)?,
            BoardOwner::Project(team, project) => self
                .project_owner(team, project)
                .map(|(owner, _)| owner)
                .or_else(|| self.team(team))?,
        };
        let tasks = self.tasks(board)?;
        let pick = self.pick().filter(|pick| pick.board == board);
        let card = |task: &Task| {
            let resolved_bot = task.bot.and_then(|id| {
                team.bot(id).map(|bot| (team, bot)).or_else(|| {
                    self.teams()
                        .iter()
                        .find_map(|candidate| candidate.bot(id).map(|bot| (candidate, bot)))
                })
            });
            let bot = resolved_bot.map(|(_, bot)| bot.name.clone());
            let current_actor = bot
                .as_deref()
                .or_else(|| task.swarm.as_ref().and_then(|s| s.worker_name.as_deref()));
            let swarm_team = task.swarm.as_ref().and_then(|info| {
                std::iter::once(team)
                    .chain(self.teams().iter())
                    .find(|candidate| {
                        candidate.swarm.as_ref().is_some_and(|swarm| {
                            swarm.missions.iter().any(|m| m.id == info.mission_id)
                        })
                    })
            });
            let initial_bot = resolve_initial_bot(swarm_team.unwrap_or(team), task, current_actor);
            let source_team = resolved_bot
                .map(|(src, _)| src)
                .or(swarm_team)
                .filter(|src| src.id != team.id);
            let source_team_id = source_team.map(|src| {
                self.team_wire_key(src.id)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("t{}", src.id.0))
            });
            let source_team_name = source_team.map(|src| src.name.clone());
            CardView {
                id: task.id,
                title: task.title.clone(),
                bot,
                initial_bot,
                bot_character: resolved_bot.map(|(_, bot)| bot.character),
                source_team_id,
                source_team_name,
                time: task.time.clone(),
                note: task.note.clone(),
                reach: task.reach,
                kind_unavailable: resolved_bot.and_then(|(_, bot)| bot.kind_unavailable),
                lifted: pick.is_some_and(|pick| pick.task == task.id),
                swarm: task.swarm.clone(),
            }
        };
        let columns = Column::ALL
            .into_iter()
            .map(|column| {
                let mut cards: Vec<CardView> = tasks
                    .iter()
                    .filter(|task| {
                        task.column == column
                            && pick.is_none_or(|pick| pick.task != task.id)
                            && self.shows(board, task.id)
                    })
                    .map(card)
                    .collect();
                if let Some(pick) = pick.filter(|pick| pick.column == column)
                    && let Some(task) = tasks.iter().find(|task| task.id == pick.task)
                {
                    cards.insert(pick.index.min(cards.len()), card(task));
                }
                ColumnView { column, cards }
            })
            .collect();
        Some(BoardView { columns })
    }

    /// Whether the Board `board` draws the card: a team Board draws the cards its project filter keeps.
    fn shows(&self, board: BoardOwner, task: TaskId) -> bool {
        match board {
            BoardOwner::Team(team) => self
                .team(team)
                .is_some_and(|team| keeps(self.board_filter(team.id), team, task)),
            BoardOwner::Project(..) => true,
        }
    }

    /// The cards of a Board the page draws, in the order they are stored.
    fn shown_ids(&self, board: BoardOwner) -> Vec<TaskId> {
        self.tasks(board)
            .map(|tasks| {
                tasks
                    .iter()
                    .filter(|item| self.shows(board, item.id))
                    .map(|item| item.id)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Puts the picked card back without a change.
    pub fn cancel_pick(&mut self) {
        self.set_pick(None);
    }

    /// Returns the initial bot/worker name when `task` was originally assigned to a different actor
    /// than `current_actor`, or `None` when the same actor started and finished it.
    pub fn initial_bot_for_task(
        &self,
        team: super::types::TeamId,
        task: &Task,
        current_actor: Option<&str>,
    ) -> Option<String> {
        let owner = self.team(team)?;
        let swarm_team = task
            .swarm
            .as_ref()
            .and_then(|info| {
                std::iter::once(owner)
                    .chain(self.teams().iter())
                    .find(|candidate| {
                        candidate.swarm.as_ref().is_some_and(|swarm| {
                            swarm.missions.iter().any(|m| m.id == info.mission_id)
                        })
                    })
            })
            .unwrap_or(owner);
        resolve_initial_bot(swarm_team, task, current_actor)
    }
}

fn mission_task_actor<'a>(
    mt: &'a massorca_protocol::methods::teams::MissionTask,
    mission: &'a massorca_protocol::methods::teams::TeamMission,
    swarm: &'a massorca_protocol::methods::teams::TeamSwarmState,
) -> Option<&'a str> {
    mt.bot_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            mt.worker_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            mt.worker_id.as_deref().and_then(|wid| {
                mission
                    .workers
                    .iter()
                    .chain(swarm.active_workers.iter())
                    .find(|w| w.id == wid)
                    .map(|w| w.name.as_str())
            })
        })
}

fn resolve_initial_bot(
    team: &super::types::Team,
    task: &Task,
    current_actor: Option<&str>,
) -> Option<String> {
    let current = current_actor.map(str::trim).filter(|s| !s.is_empty())?;
    let swarm_info = task.swarm.as_ref()?;
    let swarm = team.swarm.as_ref()?;
    let mission = swarm
        .missions
        .iter()
        .find(|m| m.id == swarm_info.mission_id)?;
    let current_mt = mission
        .tasks
        .iter()
        .find(|mt| mt.id == swarm_info.mission_task_id)?;
    let (_, earliest_mt) = mission
        .tasks
        .iter()
        .enumerate()
        .filter(|(_, mt)| {
            mt.role == current_mt.role
                && mt.brief == current_mt.brief
                && mt.created_at_ms <= current_mt.created_at_ms
        })
        .min_by_key(|(idx, mt)| (mt.created_at_ms, *idx))?;
    let initial = mission_task_actor(earliest_mt, mission, swarm)?;
    if initial.eq_ignore_ascii_case(current) {
        return None;
    }
    Some(initial.to_owned())
}

#[cfg(test)]
mod tests {
    use super::super::filters::{ProjectFilter, desarrollo_with_project_card};
    use super::super::sample::SampleTeamsSource;
    use super::super::sample::TeamsSource;
    use super::super::types::{BotId, ProjectId, TeamId};
    use super::*;

    fn team() -> TeamId {
        TeamId(1)
    }

    fn running_titles(state: &TeamsState) -> Vec<String> {
        state.teams()[0]
            .tasks
            .iter()
            .filter(|task| task.column == Column::Running)
            .map(|task| task.title.clone())
            .collect()
    }

    #[test]
    fn a_picked_card_moves_between_columns_and_lands_where_the_keys_put_it() {
        let mut state = SampleTeamsSource.teams();
        // "Write release notes for oppm" is the only card in Open.
        state
            .pick_task(BoardOwner::Team(team()), TaskId(1))
            .unwrap();
        assert!(state.step_pick(PickStep::Right));
        assert_eq!(state.pick().unwrap().column, Column::Running);
        // Running holds three cards; the lifted one lands at the end of them.
        for _ in 0..3 {
            assert!(state.step_pick(PickStep::Down));
        }
        assert!(
            !state.step_pick(PickStep::Down),
            "the column ends at its last card"
        );
        let landing = state.drop_pick().unwrap();
        assert_eq!(landing.announcement(), "Moved to Running, position 4 of 4.");
        assert_eq!(
            running_titles(&state).last().map(String::as_str),
            Some("Write release notes for oppm")
        );
        assert!(state.pick().is_none());
    }

    #[test]
    fn moving_past_the_first_or_last_column_does_nothing() {
        let mut state = SampleTeamsSource.teams();
        state
            .pick_task(BoardOwner::Team(team()), TaskId(1))
            .unwrap();
        assert!(!state.step_pick(PickStep::Left));
        assert!(!state.step_pick(PickStep::Up));
        assert_eq!(state.pick().unwrap().column, Column::Open);
    }

    #[test]
    fn cancelling_a_pick_leaves_the_board_as_it_was() {
        let mut state = SampleTeamsSource.teams();
        let before = state.clone();
        state
            .pick_task(BoardOwner::Team(team()), TaskId(1))
            .unwrap();
        state.step_pick(PickStep::Right);
        state.cancel_pick();
        assert_eq!(state.teams(), before.teams());
        assert!(state.pick().is_none());
    }

    #[test]
    fn a_pick_needs_a_connected_service_and_an_existing_card() {
        let mut offline = TeamsState::unavailable();
        assert_eq!(
            offline.pick_task(BoardOwner::Team(team()), TaskId(1)),
            Err(TeamError::Unavailable)
        );
        let mut state = SampleTeamsSource.teams();
        assert_eq!(
            state.pick_task(BoardOwner::Team(team()), TaskId(999)),
            Err(TeamError::Missing)
        );
    }

    #[test]
    fn the_announcement_names_the_column_and_the_place() {
        let landing = Landing {
            column: Column::Running,
            position: 2,
            total: 3,
        };
        assert_eq!(landing.announcement(), "Moved to Running, position 2 of 3.");
    }

    #[test]
    fn the_board_view_draws_a_picked_card_in_the_place_the_keys_chose() {
        let mut state = SampleTeamsSource.teams();
        let board = BoardOwner::Team(team());
        let before = state.board_view(board).unwrap();
        assert_eq!(before.columns[0].cards.len(), 1);
        state.pick_task(board, TaskId(1)).unwrap();
        state.step_pick(PickStep::Right);
        let during = state.board_view(board).unwrap();
        assert!(
            during.columns[0].cards.is_empty(),
            "the source column keeps the others only"
        );
        let running = &during.columns[1].cards;
        assert_eq!(running.len(), 4);
        assert!(running[0].lifted && running[0].title == "Write release notes for oppm");
        assert_eq!(running[1].bot.as_deref(), Some("Mara"));
    }

    #[test]
    fn a_filtered_board_draws_and_picks_only_the_cards_its_filter_keeps() {
        let mut state = TeamsState::connected(Vec::new(), vec![desarrollo_with_project_card()]);
        let board = BoardOwner::Team(team());
        state
            .set_board_filter(team(), ProjectFilter::Project(ProjectId(1)))
            .unwrap();
        let drawn: usize = state
            .board_view(board)
            .unwrap()
            .columns
            .iter()
            .map(|column| column.cards.len())
            .sum();
        assert_eq!(drawn, 1, "only the project's card is drawn");
        assert_eq!(
            state.pick_task(board, TaskId(1)),
            Err(TeamError::Missing),
            "a card the filter hides cannot be picked up"
        );
        state.pick_task(board, TaskId(7)).unwrap();
        assert!(state.step_pick(PickStep::Right));
        assert_eq!(
            state.drop_pick().unwrap().announcement(),
            "Moved to Running, position 1 of 1."
        );
    }

    #[test]
    fn board_task_selection_persists_across_refresh_until_cleared_or_removed() {
        let mut state = SampleTeamsSource.teams();
        let board = BoardOwner::Team(team());
        assert_eq!(state.selected_board_task(board), None);
        assert_eq!(
            state.select_board_task(board, TaskId(999)),
            Err(TeamError::Missing)
        );
        state.select_board_task(board, TaskId(1)).unwrap();
        assert_eq!(state.selected_board_task(board), Some(TaskId(1)));
        assert_eq!(
            state.selected_board_task(BoardOwner::Project(team(), ProjectId(1))),
            None
        );

        let same_refresh = state.refreshed(SampleTeamsSource.teams());
        assert_eq!(same_refresh.selected_board_task(board), Some(TaskId(1)));

        let empty_refresh = state.refreshed(TeamsState::connected(Vec::new(), Vec::new()));
        assert_eq!(empty_refresh.selected_board_task(board), None);

        state.clear_board_task();
        assert_eq!(state.selected_board_task(board), None);
    }

    #[test]
    fn board_view_surfaces_initial_bot_only_when_different_from_completing_bot() {
        use super::super::types::{Bot, BotId, TaskSwarmInfo};
        use crate::model::shell::HostReach;
        use massorca_protocol::methods::teams::{
            MissionStatus, MissionTask, MissionTaskQueueState, MonitorState, TeamAccess,
            TeamLaneQueue, TeamMission, TeamSwarmConfig, TeamSwarmState,
        };

        let state = SampleTeamsSource.teams();
        let javier = BotId(10);
        let estrellita = BotId(11);
        let mut team_row = state.team(team()).unwrap().clone();
        team_row.bots.push(Bot {
            id: javier,
            name: "Javier".into(),
            role: "Backend".into(),
            kind: "codex".into(),
            model: None,
            effort: None,
            agent: None,
            kind_unavailable: None,
            skills: Vec::new(),
            character: TeamCharacter::Circle,
        });
        team_row.bots.push(Bot {
            id: estrellita,
            name: "Estrellita".into(),
            role: "Backend".into(),
            kind: "claude".into(),
            model: None,
            effort: None,
            agent: None,
            kind_unavailable: None,
            skills: Vec::new(),
            character: TeamCharacter::Diamond,
        });
        let mt_initial = MissionTask {
            id: "mt-1".into(),
            mission_id: "m-1".into(),
            team_id: "t1".into(),
            task_id: Some("k-1".into()),
            bot_id: Some("b-javier".into()),
            bot_name: Some("Javier".into()),
            worker_id: None,
            worker_name: None,
            worker_character: None,
            session_id: None,
            role: "Backend".into(),
            brief: "Fix auth".into(),
            read_only: false,
            queue_state: MissionTaskQueueState::Failed,
            queue_position: 1,
            workspace_id: None,
            branch: None,
            bring_back: None,
            created_at_ms: 100,
            updated_at_ms: 200,
        };
        let mt_retry = MissionTask {
            id: "mt-2".into(),
            mission_id: "m-1".into(),
            team_id: "t1".into(),
            task_id: Some("k-2".into()),
            bot_id: Some("b-estrellita".into()),
            bot_name: Some("Estrellita".into()),
            worker_id: None,
            worker_name: None,
            worker_character: None,
            session_id: None,
            role: "Backend".into(),
            brief: "Fix auth".into(),
            read_only: false,
            queue_state: MissionTaskQueueState::Done,
            queue_position: 2,
            workspace_id: None,
            branch: None,
            bring_back: None,
            created_at_ms: 300,
            updated_at_ms: 400,
        };
        let mt_same = MissionTask {
            id: "mt-3".into(),
            mission_id: "m-1".into(),
            team_id: "t1".into(),
            task_id: Some("k-3".into()),
            bot_id: Some("b-estrellita".into()),
            bot_name: Some("Estrellita".into()),
            worker_id: None,
            worker_name: None,
            worker_character: None,
            session_id: None,
            role: "Docs".into(),
            brief: "Write docs".into(),
            read_only: false,
            queue_state: MissionTaskQueueState::Done,
            queue_position: 3,
            workspace_id: None,
            branch: None,
            bring_back: None,
            created_at_ms: 500,
            updated_at_ms: 600,
        };
        team_row.swarm = Some(TeamSwarmState {
            team_id: "t1".into(),
            config: TeamSwarmConfig {
                team_id: "t1".into(),
                max_concurrent_workers: 5,
                updated_at_ms: 1,
            },
            system_roles: Vec::new(),
            monitor_state: MonitorState::Sleeping,
            missions: vec![TeamMission {
                id: "m-1".into(),
                team_id: "t1".into(),
                room_message_id: None,
                title: "Auth".into(),
                goal: "Fix auth".into(),
                status: MissionStatus::Active,
                coordinator_session_id: None,
                monitor_state: MonitorState::Sleeping,
                monitor_last_check_at_ms: None,
                tasks: vec![mt_initial, mt_retry, mt_same],
                workers: Vec::new(),
                created_at_ms: 100,
                updated_at_ms: 600,
                closed_at_ms: None,
            }],
            active_workers: Vec::new(),
            queue: TeamLaneQueue {
                capacity: 5,
                running_count: 0,
                queued_count: 0,
                running: Vec::new(),
                queued: Vec::new(),
            },
            room_senders: Vec::new(),
        });
        team_row.access = TeamAccess::Full;
        team_row.tasks = vec![
            Task {
                id: TaskId(20),
                title: "Fix auth".into(),
                column: Column::Done,
                bot: Some(estrellita),
                time: None,
                reach: HostReach::Connected,
                note: None,
                session_id: None,
                swarm: Some(TaskSwarmInfo {
                    mission_task_id: "mt-2".into(),
                    mission_id: "m-1".into(),
                    role: "Backend".into(),
                    read_only: false,
                    worker_id: None,
                    worker_name: None,
                    worker_character: None,
                    worker_status: None,
                    session_id: None,
                    queue_state: MissionTaskQueueState::Done,
                    queue_position: 2,
                    branch: None,
                    bring_back: None,
                }),
            },
            Task {
                id: TaskId(21),
                title: "Write docs".into(),
                column: Column::Done,
                bot: Some(estrellita),
                time: None,
                reach: HostReach::Connected,
                note: None,
                session_id: None,
                swarm: Some(TaskSwarmInfo {
                    mission_task_id: "mt-3".into(),
                    mission_id: "m-1".into(),
                    role: "Docs".into(),
                    read_only: false,
                    worker_id: None,
                    worker_name: None,
                    worker_character: None,
                    worker_status: None,
                    session_id: None,
                    queue_state: MissionTaskQueueState::Done,
                    queue_position: 3,
                    branch: None,
                    bring_back: None,
                }),
            },
        ];

        let state = TeamsState::connected(Vec::new(), vec![team_row]);
        let view = state.board_view(BoardOwner::Team(team())).unwrap();
        let done = &view.columns[3].cards;
        assert_eq!(done[0].bot.as_deref(), Some("Estrellita"));
        assert_eq!(done[0].initial_bot.as_deref(), Some("Javier"));
        assert_eq!(done[1].bot.as_deref(), Some("Estrellita"));
        assert_eq!(done[1].initial_bot, None);
    }

    #[test]
    fn picking_a_card_clears_board_highlight() {
        let mut state = SampleTeamsSource.teams();
        state.open_board_task(team(), "1".into());
        assert_eq!(state.highlighted_task(), Some("1"));
        state
            .pick_task(BoardOwner::Team(team()), TaskId(1))
            .unwrap();
        assert_eq!(state.highlighted_task(), None);
    }

    #[test]
    fn shared_project_board_view_resolves_linked_team_bots_and_source_team_meta() {
        use super::super::types::{Bot, Project, Team};
        use crate::service::fixtures::{base_board, base_board_card, team as wire_team};
        use massorca_protocol::methods::teams::{Board, BoardColumn, Bot as WireBot, TeamAccess};

        let owner_bot = Bot {
            id: BotId(10),
            name: "DevBot".into(),
            role: "Engineering".into(),
            kind: "claude".into(),
            model: None,
            effort: None,
            agent: None,
            kind_unavailable: None,
            skills: Vec::new(),
            character: TeamCharacter::Triangle,
        };
        let mkt_bot = Bot {
            id: BotId(20),
            name: "CopyBot".into(),
            role: "Copywriter".into(),
            kind: "claude".into(),
            model: None,
            effort: None,
            agent: None,
            kind_unavailable: None,
            skills: Vec::new(),
            character: TeamCharacter::Circle,
        };
        let duwest = Team {
            id: TeamId(1),
            name: "duwest".into(),
            character: TeamCharacter::Triangle,
            purpose: String::new(),
            host: "This PC".into(),
            reach: HostReach::Connected,
            bots: vec![owner_bot],
            lead: None,
            access: TeamAccess::Full,
            workspaces: false,
            tasks: Vec::new(),
            projects: vec![Project {
                id: ProjectId(100),
                name: "Launch".into(),
                goal: String::new(),
                brief: String::new(),
                owner_team_id: "t-duwest".into(),
                linked_team_ids: vec!["t-mkt".into()],
                archived: false,
                source_project: None,
                link: None,
                link_saved: true,
                code_source: None,
                tasks: vec![
                    Task {
                        id: TaskId(1),
                        title: "Owner task".into(),
                        column: Column::Open,
                        bot: Some(BotId(10)),
                        time: None,
                        reach: HostReach::Connected,
                        note: None,
                        session_id: None,
                        swarm: None,
                    },
                    Task {
                        id: TaskId(2),
                        title: "Marketing task".into(),
                        column: Column::Running,
                        bot: Some(BotId(20)),
                        time: None,
                        reach: HostReach::Connected,
                        note: None,
                        session_id: None,
                        swarm: None,
                    },
                ],
            }],
            routines: Vec::new(),
            addresses: Vec::new(),
            memory: Vec::new(),
            files: Vec::new(),
            swarm: None,
        };
        let marketing = Team {
            id: TeamId(2),
            name: "Marketing".into(),
            character: TeamCharacter::Circle,
            purpose: String::new(),
            host: "This PC".into(),
            reach: HostReach::Connected,
            bots: vec![mkt_bot],
            lead: None,
            access: TeamAccess::Full,
            workspaces: false,
            tasks: Vec::new(),
            projects: Vec::new(),
            routines: Vec::new(),
            addresses: Vec::new(),
            memory: Vec::new(),
            files: Vec::new(),
            swarm: None,
        };

        let mut state = TeamsState::connected(Vec::new(), vec![duwest, marketing]);
        let mut keys = std::collections::BTreeMap::new();
        keys.insert(TeamId(1), "t-duwest".into());
        keys.insert(TeamId(2), "t-mkt".into());
        state.set_team_keys(keys);

        let view = state
            .board_view(BoardOwner::Project(TeamId(1), ProjectId(100)))
            .expect("project board view");
        let owner_card = &view.columns[0].cards[0];
        assert_eq!(owner_card.bot.as_deref(), Some("DevBot"));
        assert_eq!(owner_card.source_team_id, None);
        assert_eq!(owner_card.source_team_name, None);

        let mkt_card = &view.columns[1].cards[0];
        assert_eq!(mkt_card.bot.as_deref(), Some("CopyBot"));
        assert_eq!(mkt_card.bot_character, Some(TeamCharacter::Circle));
        assert_eq!(mkt_card.source_team_id.as_deref(), Some("t-mkt"));
        assert_eq!(mkt_card.source_team_name.as_deref(), Some("Marketing"));

        // Verify wire_card_team_meta resolves Marketing from bot_id across all_teams.
        let mut owner_rec = wire_team("t-duwest", "duwest");
        owner_rec.board = Board {
            team_id: "t-duwest".into(),
            columns: Vec::<BoardColumn>::new(),
            ..base_board()
        };
        let mut mkt_rec = wire_team("t-mkt", "Marketing");
        mkt_rec.bots = vec![WireBot {
            id: "b-mkt".into(),
            team_id: "t-mkt".into(),
            name: "CopyBot".into(),
            job: "Copywriter".into(),
            kind: "claude".into(),
            model: None,
            effort: None,
            lead: false,
            created_at_ms: 1,
            skills: Vec::new(),
            character: TeamCharacter::Circle,
        }];
        let wire_card = WireBoardCard {
            id: "k-mkt".into(),
            title: "Marketing task".into(),
            bot_id: Some("b-mkt".into()),
            bot: Some("CopyBot".into()),
            ..base_board_card()
        };
        assert_eq!(
            TeamsState::wire_card_team_meta(&wire_card, &owner_rec, &[owner_rec.clone(), mkt_rec]),
            (Some("t-mkt".to_owned()), Some("Marketing".to_owned()))
        );
    }
}
