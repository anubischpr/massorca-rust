//! The Bot Teams a service read reports, as the Teams pages draw them: the teams of the connected service,
//! their bots and Boards. The pages key on numbers; `TeamIds` gives each protocol id its number.

use massorca_protocol::methods::agents::AgentKind;
use massorca_protocol::methods::tasks::Column as WireColumn;
use massorca_protocol::methods::teams::{
    Board, Bot as WireBot, MissionTask, MissionTaskQueueState, Routine as WireRoutine,
    RoutineCadence, RoutineWeekday as WireWeekday, SwarmWorkerStatus, TeamSwarmState,
};

use std::collections::BTreeMap;

use super::state::TeamsState;
use super::types::{
    Bot, BotId, Cadence, Column, HostChoice, Project, ProjectId, Routine, RoutineId, Task, TaskId,
    TaskSwarmInfo, Team, TeamId, Weekday, swarm_to_team_character,
};
use crate::model::agent_kinds::kind_unavailable_reason;
use crate::model::shell::{Agent, HostReach};
use crate::service::{ProjectRecord, TeamIds, TeamRecord, TeamSwarms};

/// The teams a read named, on one host. A record or card whose id `ids` does not number is left out. `kinds`
/// are the service's agent kinds, which say whether a bot's kind runs here.
pub fn live_teams(
    ids: &TeamIds,
    host: &str,
    records: &[TeamRecord],
    kinds: &[AgentKind],
) -> TeamsState {
    live_teams_with_swarm(ids, host, records, kinds, None, false)
}

/// Like [`live_teams`], also attaching per-team Swarm Mode snapshots when available.
pub fn live_teams_with_swarm(
    ids: &TeamIds,
    host: &str,
    records: &[TeamRecord],
    kinds: &[AgentKind],
    swarms: Option<&TeamSwarms>,
    swarm_offered: bool,
) -> TeamsState {
    let hosts = vec![HostChoice {
        name: host.to_owned(),
        reach: HostReach::Connected,
    }];
    let mut team_keys = BTreeMap::new();
    let teams: Vec<Team> = records
        .iter()
        .filter_map(|record| {
            let team = live_team(ids, host, record, kinds, swarms)?;
            team_keys.insert(team.id, record.team.id.clone());
            Some(team)
        })
        .collect();
    let mut state = TeamsState::connected(hosts, teams);
    state.set_team_keys(team_keys);
    state.set_swarm_offered(swarm_offered);
    state
}

fn live_team(
    ids: &TeamIds,
    host: &str,
    record: &TeamRecord,
    kinds: &[AgentKind],
    swarms: Option<&TeamSwarms>,
) -> Option<Team> {
    let swarm = swarms
        .and_then(|map| map.get(&record.team.id))
        .and_then(|read| read.state.as_ref().ok());
    let bots: Vec<Bot> = record
        .bots
        .iter()
        .filter_map(|bot| live_bot(ids, bot, kinds))
        .collect();
    let lead = record
        .bots
        .iter()
        .find(|bot| bot.lead)
        .and_then(|bot| ids.get(&bot.id))
        .map(BotId);
    let team_scope = [record.team.id.as_str()];
    Some(Team {
        id: TeamId(ids.get(&record.team.id)?),
        name: record.team.name.clone(),
        character: record.team.character,
        purpose: record.team.purpose.clone(),
        host: host.to_owned(),
        reach: HostReach::Connected,
        bots,
        lead,
        access: record.team.access,
        workspaces: record.team.workspaces,
        tasks: live_tasks(ids, &record.board, &team_scope, swarms),
        projects: record
            .projects
            .iter()
            .filter(|project| {
                let owner = if project.project.owner_team_id.is_empty() {
                    project.project.team_id.as_str()
                } else {
                    project.project.owner_team_id.as_str()
                };
                owner == record.team.id
            })
            .filter_map(|project| live_project(ids, project, swarms))
            .collect(),
        routines: record
            .routines
            .iter()
            .filter_map(|routine| live_routine(ids, host, routine))
            .collect(),
        addresses: Vec::new(),
        memory: Vec::new(),
        files: Vec::new(),
        swarm: swarm.cloned(),
    })
}

/// A bot of a team's roster as the page draws it; `None` when the service's id for it is not numbered.
fn live_bot(ids: &TeamIds, bot: &WireBot, kinds: &[AgentKind]) -> Option<Bot> {
    Some(Bot {
        id: BotId(ids.get(&bot.id)?),
        name: bot.name.clone(),
        role: bot.job.clone(),
        agent: agent_of_kind(&bot.kind),
        kind: bot.kind.clone(),
        model: bot.model.clone(),
        effort: bot.effort.clone(),
        kind_unavailable: kind_unavailable_reason(kinds, &bot.kind),
        skills: bot.skills.clone(),
        character: bot.character,
    })
}

/// A routine of a team as the page draws it; `None` when its id is not numbered or its schedule is unknown here.
fn live_routine(ids: &TeamIds, host: &str, routine: &WireRoutine) -> Option<Routine> {
    Some(Routine {
        id: RoutineId(ids.get(&routine.id)?),
        name: routine.name.clone(),
        instruction: routine.prompt.clone(),
        cadence: cadence_of(routine)?,
        time: routine.time.clone(),
        bot: routine
            .bot_id
            .as_deref()
            .and_then(|bot| ids.get(bot))
            .map(BotId),
        host: host.to_owned(),
        enabled: !routine.paused,
        last_run: None,
        run_date: routine.run_date.clone(),
        next_run_at_ms: routine.next_run_at_ms,
    })
}

/// The schedule a service routine names; a cadence or day this build does not know draws nothing.
fn cadence_of(routine: &WireRoutine) -> Option<Cadence> {
    match routine.cadence {
        RoutineCadence::Daily => Some(Cadence::Daily),
        RoutineCadence::Weekly => weekday_of(routine.weekday?).map(Cadence::Weekly),
        RoutineCadence::Monthly => routine.month_day.map(Cadence::Monthly),
        RoutineCadence::Once => Some(Cadence::Once),
        RoutineCadence::Unknown => None,
    }
}

fn weekday_of(day: WireWeekday) -> Option<Weekday> {
    match day {
        WireWeekday::Monday => Some(Weekday::Monday),
        WireWeekday::Tuesday => Some(Weekday::Tuesday),
        WireWeekday::Wednesday => Some(Weekday::Wednesday),
        WireWeekday::Thursday => Some(Weekday::Thursday),
        WireWeekday::Friday => Some(Weekday::Friday),
        WireWeekday::Saturday => Some(Weekday::Saturday),
        WireWeekday::Sunday => Some(Weekday::Sunday),
        WireWeekday::Unknown => None,
    }
}

/// A project of a team as the page draws it, with the cards of its own Board; `None` when its id is not numbered.
fn live_project(
    ids: &TeamIds,
    record: &ProjectRecord,
    swarms: Option<&TeamSwarms>,
) -> Option<Project> {
    let owner_team_id = if record.project.owner_team_id.is_empty() {
        record.project.team_id.clone()
    } else {
        record.project.owner_team_id.clone()
    };
    let mut scope_ids: Vec<&str> = Vec::with_capacity(1 + record.project.linked_team_ids.len());
    scope_ids.push(owner_team_id.as_str());
    for linked in &record.project.linked_team_ids {
        if linked != &owner_team_id {
            scope_ids.push(linked.as_str());
        }
    }
    let tasks = live_tasks(ids, &record.board, &scope_ids, swarms);
    Some(Project {
        id: ProjectId(ids.get(&record.project.id)?),
        name: record.project.name.clone(),
        goal: record.project.goal.clone(),
        brief: record.project.brief.clone(),
        owner_team_id,
        linked_team_ids: record.project.linked_team_ids.clone(),
        archived: record.project.archived,
        source_project: record.project.source_project.clone(),
        link: record
            .project
            .source_project_name
            .clone()
            .or_else(|| record.project.source_project.clone()),
        link_saved: true,
        code_source: record.project.code_source,
        tasks,
    })
}

/// Matches a Board card id against Swarm mission tasks and active workers across `preferred_teams`
/// (owner + linked teams), falling back to any team snapshot in `swarms`.
fn task_swarm_info(
    card_id: &str,
    preferred_teams: &[&str],
    swarms: Option<&TeamSwarms>,
) -> Option<(TaskSwarmInfo, Option<String>)> {
    let swarms = swarms?;
    fn find_in_swarm<'a>(swarm: &'a TeamSwarmState, card_id: &str) -> Option<&'a MissionTask> {
        swarm
            .missions
            .iter()
            .flat_map(|m| m.tasks.iter())
            .chain(swarm.queue.running.iter())
            .chain(swarm.queue.queued.iter())
            .find(|mt| mt.task_id.as_deref() == Some(card_id))
    }

    let (mt, swarm) = preferred_teams
        .iter()
        .filter_map(|team_id| {
            swarms
                .get(*team_id)
                .and_then(|read| read.state.as_ref().ok())
        })
        .find_map(|swarm| find_in_swarm(swarm, card_id).map(|mt| (mt, swarm)))
        .or_else(|| {
            swarms
                .values()
                .filter_map(|read| read.state.as_ref().ok())
                .find_map(|swarm| find_in_swarm(swarm, card_id).map(|mt| (mt, swarm)))
        })?;

    let worker = mt.worker_id.as_deref().and_then(|wid| {
        swarm
            .active_workers
            .iter()
            .chain(swarm.missions.iter().flat_map(|m| m.workers.iter()))
            .find(|w| w.id == wid)
    });
    let info = TaskSwarmInfo {
        mission_task_id: mt.id.clone(),
        mission_id: mt.mission_id.clone(),
        role: mt.role.clone(),
        read_only: mt.read_only,
        worker_id: mt.worker_id.clone(),
        worker_name: mt
            .worker_name
            .clone()
            .or_else(|| worker.map(|w| w.name.clone())),
        worker_character: mt
            .worker_character
            .or_else(|| worker.map(|w| w.character))
            .map(swarm_to_team_character),
        worker_status: worker.map(|w| w.status),
        session_id: mt
            .session_id
            .clone()
            .or_else(|| worker.and_then(|w| w.session_id.clone())),
        queue_state: mt.queue_state,
        queue_position: mt.queue_position,
        branch: mt
            .branch
            .clone()
            .or_else(|| worker.and_then(|w| w.branch.clone())),
        bring_back: mt
            .bring_back
            .clone()
            .or_else(|| worker.and_then(|w| w.bring_back.clone())),
    };
    Some((info, mt.bot_id.clone()))
}

/// The cards of a Board as the page's tasks, in column order.
fn live_tasks(
    ids: &TeamIds,
    board: &Board,
    preferred_teams: &[&str],
    swarms: Option<&TeamSwarms>,
) -> Vec<Task> {
    let mut tasks = Vec::new();
    for board_column in &board.columns {
        // A column this build does not know has no page, so its cards are not drawn.
        let Some(column) = column_of(board_column.column) else {
            continue;
        };
        for card in &board_column.cards {
            if let Some(id) = ids.get(&card.id) {
                let matched_swarm = task_swarm_info(&card.id, preferred_teams, swarms);
                let (swarm_info, swarm_bot_id) = match matched_swarm {
                    Some((info, bot_id)) => (Some(info), bot_id),
                    None => (None, None),
                };
                let effective_column = match column {
                    Column::Open
                        if swarm_info.as_ref().is_some_and(|info| {
                            info.queue_state == MissionTaskQueueState::Running
                                || info.worker_status == Some(SwarmWorkerStatus::Running)
                        }) =>
                    {
                        Column::Running
                    }
                    other => other,
                };
                let session_id = card
                    .session_id
                    .clone()
                    .or_else(|| swarm_info.as_ref().and_then(|info| info.session_id.clone()));
                tasks.push(Task {
                    id: TaskId(id),
                    title: card.title.clone(),
                    column: effective_column,
                    bot: card
                        .bot_id
                        .as_deref()
                        .or(swarm_bot_id.as_deref())
                        .and_then(|bot| ids.get(bot))
                        .map(BotId),
                    time: None,
                    reach: HostReach::Connected,
                    note: card.error.clone(),
                    session_id,
                    swarm: swarm_info,
                });
            }
        }
    }
    tasks
}

/// The agent a bot's kind names, when this build knows it.
pub fn agent_of_kind(kind: &str) -> Option<Agent> {
    let agent = crate::model::agent_sessions::agent_of_kind(kind);
    (agent != Agent::Unknown).then_some(agent)
}

/// The page's column for a protocol column.
fn column_of(column: WireColumn) -> Option<Column> {
    match column {
        WireColumn::Open => Some(Column::Open),
        WireColumn::Running => Some(Column::Running),
        WireColumn::Waiting => Some(Column::Waiting),
        WireColumn::Done => Some(Column::Done),
        WireColumn::Unknown => None,
    }
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::teams::{
        Board, BoardCard, BoardColumn, Team as WireTeam, TeamAccess, TeamCharacter,
        TeamProject as WireProject,
    };

    use super::*;
    use crate::model::agent_kinds::{NOT_AVAILABLE_ON_HOST, TURNED_OFF};
    use crate::model::teams::BoardOwner;
    use crate::service::ProjectRecord;

    #[test]
    fn a_bot_kind_names_the_same_agent_as_a_session_kind() {
        for kind in [
            "claude",
            "codex",
            "antigravity",
            "gentle-shell",
            "gemini",
            "opencode",
            "cursor",
            "my-own-kind",
        ] {
            let session = crate::model::agent_sessions::agent_of_kind(kind);
            let expected = (session != Agent::Unknown).then_some(session);
            assert_eq!(agent_of_kind(kind), expected, "{kind}");
        }
    }
    use crate::service::fixtures::agent_kind;
    use massorca_protocol::methods::agents::PackageState;

    fn card(id: &str, title: &str, bot: Option<(&str, &str)>, error: Option<&str>) -> BoardCard {
        BoardCard {
            id: id.into(),
            title: title.into(),
            bot_id: bot.map(|(id, _)| id.into()),
            bot: bot.map(|(_, name)| name.into()),
            error: error.map(Into::into),
            ..crate::service::fixtures::base_board_card()
        }
    }

    fn record(team: &str, columns: Vec<(WireColumn, Vec<BoardCard>)>) -> TeamRecord {
        TeamRecord {
            team: WireTeam {
                id: team.into(),
                name: "Desarrollo".into(),
                purpose: "Ship".into(),
                character: TeamCharacter::Triangle,
                access: TeamAccess::Full,
                workspaces: true,
                created_at_ms: 1,
            },
            board: Board {
                team_id: team.into(),
                columns: columns
                    .into_iter()
                    .map(|(column, cards)| BoardColumn { column, cards })
                    .collect(),
                ..crate::service::fixtures::base_board()
            },
            bots: Vec::new(),
            projects: Vec::new(),
            routines: Vec::new(),
        }
    }

    fn numbered(records: &[TeamRecord]) -> TeamIds {
        let mut ids = TeamIds::default();
        for record in records {
            ids.register(record);
        }
        ids
    }

    #[test]
    fn a_team_carries_the_access_its_wire_record_names() {
        let mut records = [record("t1", Vec::new())];
        records[0].team.access = TeamAccess::Default;
        let view = live_teams(&numbered(&records), "This PC", &records, &[]);
        assert_eq!(view.teams()[0].access, TeamAccess::Default);
    }

    #[test]
    fn the_cards_of_each_column_become_its_tasks_and_name_their_bots() {
        let mut records = [record(
            "t1",
            vec![
                (
                    WireColumn::Open,
                    vec![card("k1", "Write the spec", None, None)],
                ),
                (
                    WireColumn::Done,
                    vec![card(
                        "k2",
                        "Ship it",
                        Some(("b1", "Mara")),
                        Some("Push was rejected"),
                    )],
                ),
                (WireColumn::Unknown, vec![card("k3", "Hidden", None, None)]),
            ],
        )];
        records[0].bots = vec![wire_bot("b1", "Mara", "claude")];
        let view = live_teams(&numbered(&records), "This PC", &records, &[]);
        let team = &view.teams()[0];
        let tasks: Vec<(&str, Column)> = team
            .tasks
            .iter()
            .map(|task| (task.title.as_str(), task.column))
            .collect();
        assert_eq!(
            tasks,
            [("Write the spec", Column::Open), ("Ship it", Column::Done)]
        );
        let done = &team.tasks[1];
        assert_eq!(done.note.as_deref(), Some("Push was rejected"));
        let bot = done.bot.expect("the card names its bot");
        assert_eq!(team.bot(bot).map(|bot| bot.name.as_str()), Some("Mara"));
        assert_eq!(team.bots.len(), 1);
        assert_eq!(team.lead_name(), None);
    }

    #[test]
    fn a_team_takes_its_host_and_settings_from_the_read() {
        let records = [record("t1", Vec::new())];
        let view = live_teams(&numbered(&records), "This PC", &records, &[]);
        let team = &view.teams()[0];
        assert_eq!(
            (
                team.name.as_str(),
                team.purpose.as_str(),
                team.host.as_str()
            ),
            ("Desarrollo", "Ship", "This PC")
        );
        assert!(team.workspaces);
        assert_eq!(team.reach, HostReach::Connected);
        assert_eq!(view.hosts()[0].name, "This PC");
        assert!(view.is_connected());
    }

    #[test]
    fn a_bot_of_the_roster_without_a_card_is_listed_with_its_job_agent_and_lead() {
        let mut records = [record("t1", Vec::new())];
        records[0].bots = vec![WireBot {
            lead: true,
            ..bot_of_kind("b9", "codex")
        }];
        let view = live_teams(&numbered(&records), "This PC", &records, &[]);
        let team = &view.teams()[0];
        assert!(team.tasks.is_empty());
        assert_eq!(team.lead_name(), Some("Nora"));
        let bot = &team.bots[0];
        assert_eq!(
            (bot.name.as_str(), bot.role.as_str(), bot.agent),
            ("Nora", "Reviews", Some(Agent::Codex))
        );
    }

    #[test]
    fn a_bot_on_a_kind_the_host_does_not_detect_is_marked_unavailable() {
        let mut records = [record("t1", Vec::new())];
        records[0].bots = vec![bot_of_kind("b9", "codex")];
        let mut codex = agent_kind("codex", "Codex", PackageState::Enabled);
        codex.detected = false;
        let view = live_teams(&numbered(&records), "This PC", &records, &[codex]);
        assert_eq!(
            view.teams()[0].bots[0].kind_unavailable,
            Some(NOT_AVAILABLE_ON_HOST)
        );
    }

    #[test]
    fn a_bot_on_a_detected_kind_is_available_and_so_is_one_the_store_does_not_know() {
        let mut records = [record("t1", Vec::new())];
        records[0].bots = vec![bot_of_kind("b9", "claude"), bot_of_kind("b8", "gemini")];
        let claude = agent_kind("claude", "Claude", PackageState::Enabled);
        let view = live_teams(&numbered(&records), "This PC", &records, &[claude]);
        let bots = &view.teams()[0].bots;
        assert!(bots.iter().all(|bot| bot.kind_unavailable.is_none()));
    }

    #[test]
    fn a_bot_and_card_on_a_turned_off_kind_carry_turned_off() {
        let mut records = [record(
            "t1",
            vec![(
                WireColumn::Running,
                vec![card("k1", "Review", Some(("b9", "Nora")), None)],
            )],
        )];
        records[0].bots = vec![bot_of_kind("b9", "codex")];
        let codex = agent_kind("codex", "Codex", PackageState::Disabled);
        let view = live_teams(&numbered(&records), "This PC", &records, &[codex]);
        assert_eq!(view.teams()[0].bots[0].kind_unavailable, Some(TURNED_OFF));
        let board = view
            .board_view(BoardOwner::Team(view.teams()[0].id))
            .expect("the team has a board");
        let running = board
            .columns
            .iter()
            .find(|column| column.column == Column::Running)
            .expect("the running column");
        assert_eq!(running.cards[0].kind_unavailable, Some(TURNED_OFF));
    }

    #[test]
    fn a_card_on_a_bot_whose_kind_is_unavailable_carries_the_mark() {
        let mut records = [record(
            "t1",
            vec![(
                WireColumn::Running,
                vec![card("k1", "Review", Some(("b9", "Nora")), None)],
            )],
        )];
        records[0].bots = vec![bot_of_kind("b9", "codex")];
        let mut codex = agent_kind("codex", "Codex", PackageState::Enabled);
        codex.detected = false;
        let view = live_teams(&numbered(&records), "This PC", &records, &[codex]);
        let board = view
            .board_view(BoardOwner::Team(view.teams()[0].id))
            .expect("the team has a board");
        let running = board
            .columns
            .iter()
            .find(|column| column.column == Column::Running)
            .expect("the running column");
        assert_eq!(
            running.cards[0].kind_unavailable,
            Some(NOT_AVAILABLE_ON_HOST)
        );
    }

    #[test]
    fn a_project_of_the_team_lists_its_brief_and_its_own_board() {
        let mut records = [record("t1", Vec::new())];
        records[0].projects = vec![ProjectRecord {
            project: WireProject {
                id: "p1".into(),
                team_id: "t1".into(),
                owner_team_id: "t1".into(),
                linked_team_ids: Vec::new(),
                archived: false,
                name: "Checkout".into(),
                goal: "Ship checkout".into(),
                brief: "Checkout copy".into(),
                created_at_ms: 1,
                source_project: None,
                source_project_name: None,
                source_kind: None,
                code_source: None,
            },
            board: Board {
                project_id: Some("p1".into()),
                columns: vec![BoardColumn {
                    column: WireColumn::Open,
                    cards: vec![card("k7", "Draft the page", None, None)],
                }],
                ..crate::service::fixtures::base_board()
            },
        }];
        let view = live_teams(&numbered(&records), "This PC", &records, &[]);
        let projects = &view.teams()[0].projects;
        assert_eq!(projects.len(), 1);
        let project = &projects[0];
        assert_eq!(
            (project.name.as_str(), project.brief.as_str()),
            ("Checkout", "Checkout copy")
        );
        let titles: Vec<&str> = project
            .tasks
            .iter()
            .map(|task| task.title.as_str())
            .collect();
        assert_eq!(titles, ["Draft the page"]);
    }

    #[test]
    fn a_project_read_from_the_service_keeps_its_source_project_link() {
        let mut records = [record("t1", Vec::new())];
        records[0].projects = vec![ProjectRecord {
            project: WireProject {
                id: "p1".into(),
                team_id: "t1".into(),
                owner_team_id: "t1".into(),
                linked_team_ids: Vec::new(),
                archived: false,
                name: "Checkout".into(),
                goal: String::new(),
                brief: String::new(),
                created_at_ms: 1,
                source_project: Some("ws-1".into()),
                source_project_name: Some("alpha".into()),
                source_kind: None,
                code_source: Some(
                    massorca_protocol::methods::teams::CodeSource::ExistingRepository,
                ),
            },
            board: Board {
                project_id: Some("p1".into()),
                ..crate::service::fixtures::base_board()
            },
        }];
        let view = live_teams(&numbered(&records), "This PC", &records, &[]);
        let project = &view.teams()[0].projects[0];
        assert!(project.link_saved);
        assert_eq!(project.source_project.as_deref(), Some("ws-1"));
        assert_eq!(project.link.as_deref(), Some("alpha"));
    }

    fn wire_routine(id: &str, cadence: RoutineCadence) -> WireRoutine {
        WireRoutine {
            id: id.into(),
            team_id: "t1".into(),
            bot_id: Some("b1".into()),
            name: "Morning digest".into(),
            prompt: "Summarize the board".into(),
            cadence,
            time: "09:00".into(),
            weekday: None,
            month_day: None,
            run_date: None,
            zone: None,
            zone_used: None,
            paused: false,
            starts_as_admin: false,
            next_run_at_ms: None,
            created_at_ms: 1,
        }
    }

    #[test]
    fn a_routine_the_service_reads_keeps_its_schedule_bot_and_next_run() {
        let mut records = [record("t1", Vec::new())];
        records[0].bots = vec![wire_bot("b1", "Mara", "claude")];
        records[0].routines = vec![WireRoutine {
            weekday: Some(WireWeekday::Monday),
            next_run_at_ms: Some(1_700_000_000_000),
            ..wire_routine("r1", RoutineCadence::Weekly)
        }];
        let view = live_teams(&numbered(&records), "VPS", &records, &[]);
        let team = &view.teams()[0];
        let routine = &team.routines[0];
        assert_eq!(routine.name, "Morning digest");
        assert_eq!(routine.instruction, "Summarize the board");
        assert_eq!(routine.cadence, Cadence::Weekly(Weekday::Monday));
        assert_eq!(routine.time, "09:00");
        assert_eq!(routine.host, "VPS");
        assert!(routine.enabled);
        assert_eq!(routine.next_run_at_ms, Some(1_700_000_000_000));
        let bot = routine.bot.expect("the routine names its bot");
        assert_eq!(team.bot(bot).map(|bot| bot.name.as_str()), Some("Mara"));
    }

    #[test]
    fn a_paused_routine_reads_as_disabled_and_a_once_routine_keeps_its_date() {
        let mut records = [record("t1", Vec::new())];
        records[0].routines = vec![
            WireRoutine {
                paused: true,
                ..wire_routine("r1", RoutineCadence::Daily)
            },
            WireRoutine {
                run_date: Some("2026-12-01".into()),
                ..wire_routine("r2", RoutineCadence::Once)
            },
        ];
        let view = live_teams(&numbered(&records), "This PC", &records, &[]);
        let routines = &view.teams()[0].routines;
        assert!(!routines[0].enabled);
        assert_eq!(routines[1].cadence, Cadence::Once);
        assert_eq!(routines[1].run_date.as_deref(), Some("2026-12-01"));
    }

    #[test]
    fn a_routine_on_a_cadence_or_weekday_this_build_does_not_know_is_left_out() {
        let mut records = [record("t1", Vec::new())];
        records[0].routines = vec![
            wire_routine("r1", RoutineCadence::Unknown),
            WireRoutine {
                weekday: Some(WireWeekday::Unknown),
                ..wire_routine("r2", RoutineCadence::Weekly)
            },
            wire_routine("r3", RoutineCadence::Daily),
        ];
        let view = live_teams(&numbered(&records), "This PC", &records, &[]);
        let cadences: Vec<Cadence> = view.teams()[0]
            .routines
            .iter()
            .map(|routine| routine.cadence)
            .collect();
        assert_eq!(cadences, [Cadence::Daily]);
    }

    fn wire_bot(id: &str, name: &str, kind: &str) -> WireBot {
        WireBot {
            id: id.into(),
            team_id: "t1".into(),
            name: name.into(),
            job: "Reviews".into(),
            kind: kind.into(),
            model: None,
            effort: None,
            lead: false,
            created_at_ms: 1,
            skills: Vec::new(),
            character: TeamCharacter::Triangle,
        }
    }

    fn bot_of_kind(id: &str, kind: &str) -> WireBot {
        wire_bot(id, "Nora", kind)
    }

    #[test]
    fn live_teams_with_swarm_links_mission_tasks_without_polluting_permanent_bots() {
        use massorca_protocol::methods::teams::{
            BringBackReport, BringBackStatus, MissionStatus, MissionTask, MissionTaskQueueState,
            MonitorState, SwarmCharacter, SwarmWorker, SwarmWorkerStatus, SystemRoleKind,
            TeamLaneQueue, TeamMission, TeamSwarmConfig, TeamSystemRole,
        };

        let mut records = [record(
            "t1",
            vec![
                (
                    WireColumn::Open,
                    vec![BoardCard {
                        session_id: Some("s-k1".into()),
                        ..card("k1", "Queued subtask", None, None)
                    }],
                ),
                (
                    WireColumn::Done,
                    vec![card("k2", "Finished subtask", None, None)],
                ),
            ],
        )];
        records[0].bots = vec![wire_bot("b1", "Mara", "claude")];

        let worker_queued = SwarmWorker {
            id: "w1".into(),
            team_id: "t1".into(),
            mission_id: "m1".into(),
            name: "parser-worker".into(),
            role: "Parser".into(),
            brief: "Parse inputs".into(),
            character: SwarmCharacter::Diamond,
            kind: "claude".into(),
            model: None,
            effort: None,
            read_only: false,
            status: SwarmWorkerStatus::Queued,
            task_id: Some("k1".into()),
            session_id: Some("s-w1".into()),
            workspace_id: None,
            branch: Some("swarm/parser".into()),
            bring_back: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            closed_at_ms: None,
        };
        let mt_queued = MissionTask {
            id: "mt1".into(),
            mission_id: "m1".into(),
            team_id: "t1".into(),
            task_id: Some("k1".into()),
            bot_id: None,
            bot_name: None,
            worker_id: Some("w1".into()),
            worker_name: Some("parser-worker".into()),
            worker_character: Some(SwarmCharacter::Diamond),
            session_id: None,
            role: "Parser".into(),
            brief: "Parse inputs".into(),
            read_only: false,
            queue_state: MissionTaskQueueState::Queued,
            queue_position: 1,
            workspace_id: None,
            branch: Some("swarm/parser".into()),
            bring_back: None,
            created_at_ms: 1,
            updated_at_ms: 1,
        };
        let mt_done = MissionTask {
            id: "mt2".into(),
            mission_id: "m1".into(),
            team_id: "t1".into(),
            task_id: Some("k2".into()),
            bot_id: None,
            bot_name: None,
            worker_id: Some("w2".into()),
            worker_name: Some("writer-worker".into()),
            worker_character: Some(SwarmCharacter::Blob),
            session_id: None,
            role: "Writer".into(),
            brief: "Write docs".into(),
            read_only: false,
            queue_state: MissionTaskQueueState::Done,
            queue_position: 2,
            workspace_id: None,
            branch: Some("swarm/writer".into()),
            bring_back: Some(BringBackReport {
                status: BringBackStatus::Conflict,
                commit: None,
                conflicts: vec!["README.md".into()],
            }),
            created_at_ms: 1,
            updated_at_ms: 1,
        };

        let mut swarms = TeamSwarms::new();
        swarms.insert(
            "t1".into(),
            crate::service::TeamSwarmRead {
                team: "t1".into(),
                number: 1,
                state: Ok(TeamSwarmState {
                    team_id: "t1".into(),
                    config: TeamSwarmConfig {
                        team_id: "t1".into(),
                        max_concurrent_workers: 5,
                        updated_at_ms: 1,
                    },
                    system_roles: vec![TeamSystemRole {
                        id: "t1:coordinator".into(),
                        team_id: "t1".into(),
                        role: SystemRoleKind::Coordinator,
                        character: SwarmCharacter::Triangle,
                        kind: "claude".into(),
                        model: None,
                        effort: None,
                        enabled: true,
                        created_at_ms: 1,
                        updated_at_ms: 1,
                    }],
                    monitor_state: MonitorState::Awake,
                    missions: vec![TeamMission {
                        id: "m1".into(),
                        team_id: "t1".into(),
                        room_message_id: None,
                        title: "Ship feature".into(),
                        goal: "Ship feature end to end".into(),
                        status: MissionStatus::Active,
                        coordinator_session_id: None,
                        monitor_state: MonitorState::Awake,
                        monitor_last_check_at_ms: None,
                        tasks: vec![mt_queued.clone(), mt_done],
                        workers: vec![worker_queued.clone()],
                        created_at_ms: 1,
                        updated_at_ms: 1,
                        closed_at_ms: None,
                    }],
                    active_workers: vec![worker_queued],
                    queue: TeamLaneQueue {
                        capacity: 5,
                        running_count: 0,
                        queued_count: 1,
                        running: Vec::new(),
                        queued: vec![mt_queued],
                    },
                    room_senders: Vec::new(),
                }),
            },
        );

        let view = live_teams_with_swarm(
            &numbered(&records),
            "This PC",
            &records,
            &[],
            Some(&swarms),
            true,
        );
        assert!(view.is_swarm_offered());
        let team = &view.teams()[0];
        assert_eq!(
            team.bots.len(),
            1,
            "ephemeral workers never enter permanent bots"
        );
        assert_eq!(team.bots[0].name, "Mara");
        assert!(team.has_active_swarm());
        assert_eq!(team.swarm_queued_count(), 1);
        let queued = team.tasks[0].swarm.as_ref().expect("queued swarm task");
        assert_eq!(team.tasks[0].session_id.as_deref(), Some("s-k1"));
        assert_eq!(queued.worker_name.as_deref(), Some("parser-worker"));
        assert_eq!(queued.worker_character, Some(TeamCharacter::Diamond));
        assert_eq!(queued.session_id.as_deref(), Some("s-w1"));
        assert_eq!(queued.queue_position, 1);
        let done = team.tasks[1].swarm.as_ref().expect("done swarm task");
        assert_eq!(
            done.bring_back.as_ref().map(|b| b.status),
            Some(BringBackStatus::Conflict)
        );
    }

    #[test]
    fn linked_projects_returned_in_sibling_records_deduplicate_and_keep_owner() {
        let shared = ProjectRecord {
            project: WireProject {
                id: "p1".into(),
                team_id: "t1".into(),
                owner_team_id: "t1".into(),
                linked_team_ids: vec!["t2".into()],
                archived: true,
                name: "Billing".into(),
                goal: "Invoicing".into(),
                brief: "Handle billing".into(),
                created_at_ms: 1,
                source_project: None,
                source_project_name: None,
                source_kind: None,
                code_source: None,
            },
            board: Board {
                project_id: Some("p1".into()),
                ..crate::service::fixtures::base_board()
            },
        };
        let mut t1 = record("t1", Vec::new());
        t1.projects.push(shared.clone());
        let mut t2 = record("t2", Vec::new());
        // Simulate server `team.project_list` including linked project under sibling record `t2`.
        t2.projects.push(shared);
        let records = [t1, t2];

        let state = live_teams(&numbered(&records), "This PC", &records, &[]);
        assert_eq!(state.teams()[0].projects.len(), 1);
        assert!(
            state.teams()[1].projects.is_empty(),
            "linked project must stay owned only under owner team `t1`"
        );
        let project = &state.teams()[0].projects[0];
        assert_eq!(project.owner_team_id, "t1");
        assert_eq!(project.linked_team_ids, vec!["t2".to_owned()]);
        assert!(project.archived);
        let t2_id = state.teams()[1].id;
        assert_eq!(state.team_projects(t2_id).len(), 1);
        assert_eq!(state.team_projects(t2_id)[0].0, state.teams()[0].id);
    }

    #[test]
    fn live_teams_with_swarm_attaches_cross_team_delegated_activity_to_sibling_team() {
        use massorca_protocol::methods::teams::{
            MissionStatus, MonitorState, SwarmCharacter, SwarmWorker, TeamLaneQueue, TeamMission,
            TeamSwarmConfig,
        };

        let origin = record("t1", Vec::new());
        let mut marketing = record("t2", Vec::new());
        marketing.team.name = "Marketing".into();
        marketing.board = Board {
            team_id: "t2".into(),
            project_id: None,
            columns: vec![BoardColumn {
                column: WireColumn::Open,
                cards: vec![card("k-mkt", "Draft launch copy", None, None)],
            }],
        };
        let records = [origin, marketing];

        let worker = SwarmWorker {
            id: "w-mkt".into(),
            team_id: "t2".into(),
            mission_id: "m-mkt".into(),
            name: "copy-worker".into(),
            role: "Copywriter".into(),
            brief: "Draft launch copy".into(),
            character: SwarmCharacter::Circle,
            kind: "claude".into(),
            model: None,
            effort: None,
            read_only: false,
            status: SwarmWorkerStatus::Running,
            task_id: Some("k-mkt".into()),
            session_id: Some("s-mkt".into()),
            workspace_id: None,
            branch: None,
            bring_back: None,
            created_at_ms: 1,
            updated_at_ms: 2,
            closed_at_ms: None,
        };
        let mt = MissionTask {
            id: "mt-mkt".into(),
            mission_id: "m-mkt".into(),
            team_id: "t2".into(),
            task_id: Some("k-mkt".into()),
            bot_id: None,
            bot_name: None,
            worker_id: Some("w-mkt".into()),
            worker_name: Some("copy-worker".into()),
            worker_character: Some(SwarmCharacter::Circle),
            session_id: Some("s-mkt".into()),
            role: "Copywriter".into(),
            brief: "Draft launch copy".into(),
            read_only: false,
            queue_state: MissionTaskQueueState::Running,
            queue_position: 1,
            workspace_id: None,
            branch: None,
            bring_back: None,
            created_at_ms: 1,
            updated_at_ms: 2,
        };

        let mut swarms = TeamSwarms::new();
        swarms.insert(
            "t2".into(),
            crate::service::TeamSwarmRead {
                team: "t2".into(),
                number: 1,
                state: Ok(TeamSwarmState {
                    team_id: "t2".into(),
                    config: TeamSwarmConfig {
                        team_id: "t2".into(),
                        max_concurrent_workers: 5,
                        updated_at_ms: 1,
                    },
                    system_roles: Vec::new(),
                    monitor_state: MonitorState::Awake,
                    missions: vec![TeamMission {
                        id: "m-mkt".into(),
                        team_id: "t2".into(),
                        room_message_id: None,
                        title: "Launch copy".into(),
                        goal: "Draft launch copy".into(),
                        status: MissionStatus::Active,
                        coordinator_session_id: None,
                        monitor_state: MonitorState::Awake,
                        monitor_last_check_at_ms: None,
                        tasks: vec![mt.clone()],
                        workers: vec![worker.clone()],
                        created_at_ms: 1,
                        updated_at_ms: 2,
                        closed_at_ms: None,
                    }],
                    active_workers: vec![worker],
                    queue: TeamLaneQueue {
                        capacity: 5,
                        running_count: 1,
                        queued_count: 0,
                        running: vec![mt],
                        queued: Vec::new(),
                    },
                    room_senders: Vec::new(),
                }),
            },
        );

        let view = live_teams_with_swarm(
            &numbered(&records),
            "This PC",
            &records,
            &[],
            Some(&swarms),
            true,
        );
        let mkt_team = &view.teams()[1];
        assert_eq!(mkt_team.name, "Marketing");
        assert!(mkt_team.has_active_swarm());
        assert_eq!(mkt_team.tasks[0].column, Column::Running);
    }

    #[test]
    fn shared_project_keeps_linked_team_live_swarm_state_worker_and_session_id() {
        use massorca_protocol::methods::teams::{
            MissionStatus, MonitorState, SwarmCharacter, SwarmWorker, TeamLaneQueue, TeamMission,
            TeamSwarmConfig,
        };

        let mut duwest = record("t1", Vec::new());
        duwest.team.name = "duwest".into();
        duwest.projects.push(ProjectRecord {
            project: WireProject {
                id: "p1".into(),
                team_id: "t1".into(),
                owner_team_id: "t1".into(),
                linked_team_ids: vec!["t2".into()],
                archived: false,
                name: "Launch".into(),
                goal: String::new(),
                brief: String::new(),
                created_at_ms: 1,
                source_project: None,
                source_project_name: None,
                source_kind: None,
                code_source: None,
            },
            board: Board {
                team_id: "t1".into(),
                project_id: Some("p1".into()),
                columns: vec![BoardColumn {
                    column: WireColumn::Open,
                    cards: vec![card(
                        "k-mkt",
                        "Write campaign copy",
                        Some(("b-mkt", "CopyBot")),
                        None,
                    )],
                }],
            },
        });
        let mut marketing = record("t2", Vec::new());
        marketing.team.name = "Marketing".into();
        marketing.bots = vec![WireBot {
            team_id: "t2".into(),
            ..wire_bot("b-mkt", "CopyBot", "claude")
        }];
        let records = [duwest, marketing];

        let worker = SwarmWorker {
            id: "w-mkt".into(),
            team_id: "t2".into(),
            mission_id: "m-mkt".into(),
            name: "copy-worker".into(),
            role: "Copywriter".into(),
            brief: "Write campaign copy".into(),
            character: SwarmCharacter::Circle,
            kind: "claude".into(),
            model: None,
            effort: None,
            read_only: false,
            status: SwarmWorkerStatus::Running,
            task_id: Some("k-mkt".into()),
            session_id: Some("s-mkt".into()),
            workspace_id: None,
            branch: None,
            bring_back: None,
            created_at_ms: 1,
            updated_at_ms: 2,
            closed_at_ms: None,
        };
        let mt = MissionTask {
            id: "mt-mkt".into(),
            mission_id: "m-mkt".into(),
            team_id: "t2".into(),
            task_id: Some("k-mkt".into()),
            bot_id: Some("b-mkt".into()),
            bot_name: Some("CopyBot".into()),
            worker_id: Some("w-mkt".into()),
            worker_name: Some("copy-worker".into()),
            worker_character: Some(SwarmCharacter::Circle),
            session_id: Some("s-mkt".into()),
            role: "Copywriter".into(),
            brief: "Write campaign copy".into(),
            read_only: false,
            queue_state: MissionTaskQueueState::Running,
            queue_position: 1,
            workspace_id: None,
            branch: None,
            bring_back: None,
            created_at_ms: 1,
            updated_at_ms: 2,
        };

        let mut swarms = TeamSwarms::new();
        swarms.insert(
            "t2".into(),
            crate::service::TeamSwarmRead {
                team: "t2".into(),
                number: 1,
                state: Ok(TeamSwarmState {
                    team_id: "t2".into(),
                    config: TeamSwarmConfig {
                        team_id: "t2".into(),
                        max_concurrent_workers: 5,
                        updated_at_ms: 1,
                    },
                    system_roles: Vec::new(),
                    monitor_state: MonitorState::Awake,
                    missions: vec![TeamMission {
                        id: "m-mkt".into(),
                        team_id: "t2".into(),
                        room_message_id: None,
                        title: "Campaign".into(),
                        goal: "Write campaign copy".into(),
                        status: MissionStatus::Active,
                        coordinator_session_id: None,
                        monitor_state: MonitorState::Awake,
                        monitor_last_check_at_ms: None,
                        tasks: vec![mt.clone()],
                        workers: vec![worker.clone()],
                        created_at_ms: 1,
                        updated_at_ms: 2,
                        closed_at_ms: None,
                    }],
                    active_workers: vec![worker],
                    queue: TeamLaneQueue {
                        capacity: 5,
                        running_count: 1,
                        queued_count: 0,
                        running: vec![mt],
                        queued: Vec::new(),
                    },
                    room_senders: Vec::new(),
                }),
            },
        );

        let ids = numbered(&records);
        let view = live_teams_with_swarm(&ids, "This PC", &records, &[], Some(&swarms), true);
        let project = &view.teams()[0].projects[0];
        let task = &project.tasks[0];
        assert_eq!(task.column, Column::Running);
        assert_eq!(task.bot, ids.get("b-mkt").map(BotId));
        assert_eq!(task.session_id.as_deref(), Some("s-mkt"));
        let swarm_info = task.swarm.as_ref().expect("swarm info from linked team");
        assert_eq!(swarm_info.worker_name.as_deref(), Some("copy-worker"));
        assert_eq!(swarm_info.session_id.as_deref(), Some("s-mkt"));
    }
}
