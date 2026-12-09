//! The Sidebar in Bot Teams mode (D-WS-29, screens 4.1): every team with its Conference room and
//! Board, and the Projects of the team in view (Files, Memory, Routines, then its projects).

use super::filters::is_finished_project;
use super::page::TeamPage;
use super::state::TeamsState;
use super::types::{Column, ProjectId, Team, TeamId, swarm_to_team_character};
use crate::model::navigation::Page;
use crate::model::shell::HostReach;
use massorca_protocol::methods::teams::{
    MissionStatus, MissionTaskQueueState, SwarmWorkerStatus, SystemRoleKind, TeamCharacter,
    TeamSwarmState,
};

/// The Bot Teams Sidebar, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamsSidebar {
    /// False without a service: the Sidebar says so instead of listing teams.
    pub connected: bool,
    /// The bot teams page is on screen, so the "All teams" row is selected.
    pub all_teams_selected: bool,
    /// Whether archived Bot Teams projects are currently listed in `PROJECTS`.
    pub show_archived_projects: bool,
    pub teams: Vec<TeamRow>,
    /// The Projects section of the team in view, if there is one.
    pub projects: Option<ProjectsSection>,
}

/// One team and its two rows underneath.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamRow {
    pub id: TeamId,
    pub name: String,
    /// The team's character, drawn before its name (A57).
    pub character: TeamCharacter,
    pub working: bool,
    pub waiting: bool,
    pub reach: HostReach,
    /// A page of this team is on screen.
    pub selected: bool,
    pub conference: ChildRow,
    pub board: ChildRow,
}

/// A row under a team: the Conference room or the Board, with its status hint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildRow {
    pub label: &'static str,
    /// The hint at the right: "Nothing open", "5 tasks" or "No tasks".
    pub hint: String,
    pub page: TeamPage,
    pub selected: bool,
}

/// The Projects section of one team.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectsSection {
    pub team: TeamId,
    pub rows: Vec<ProjectRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectRow {
    pub kind: ProjectRowKind,
    pub label: String,
    pub page: TeamPage,
    pub selected: bool,
    pub archived: bool,
    /// When this project is owned by another team and linked here, that owner team's name.
    pub linked_from: Option<String>,
}

/// What a Projects row stands for; the view maps each kind to its icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectRowKind {
    Files,
    Memory,
    Routines,
    Project(ProjectId),
}

/// Builds the teams sidebar for the page on screen. The team in view comes from that page, or
/// from the last team the user worked in.
pub fn teams_sidebar(state: &TeamsState, page: Page) -> TeamsSidebar {
    let current = match page {
        Page::Team(team_page) => Some(team_page),
        _ => None,
    };
    let context = current.map(TeamPage::team).or(state.selected());
    TeamsSidebar {
        connected: state.is_connected(),
        all_teams_selected: page == Page::Home,
        show_archived_projects: state.shows_archived_projects(),
        teams: state
            .teams()
            .iter()
            .map(|team| team_row(team, current))
            .collect(),
        projects: context
            .and_then(|id| state.team(id))
            .map(|team| projects_section(state, team, current)),
    }
}

fn swarm_is_working(swarm: &TeamSwarmState) -> bool {
    swarm.queue.running_count > 0
        || swarm.queue.queued_count > 0
        || !swarm.queue.running.is_empty()
        || !swarm.queue.queued.is_empty()
        || swarm
            .missions
            .iter()
            .any(|m| matches!(m.status, MissionStatus::Planning | MissionStatus::Active))
        || swarm.missions.iter().flat_map(|m| m.tasks.iter()).any(|t| {
            matches!(
                t.queue_state,
                MissionTaskQueueState::Running | MissionTaskQueueState::Queued
            )
        })
        || swarm
            .active_workers
            .iter()
            .chain(swarm.missions.iter().flat_map(|m| m.workers.iter()))
            .any(|w| {
                matches!(
                    w.status,
                    SwarmWorkerStatus::Running | SwarmWorkerStatus::Queued
                )
            })
}

fn active_swarm_work_count(team: &Team) -> usize {
    let Some(swarm) = &team.swarm else {
        return 0;
    };
    let running = usize::try_from(swarm.queue.running_count)
        .unwrap_or(usize::MAX)
        .max(swarm.queue.running.len());
    let queued = usize::try_from(swarm.queue.queued_count)
        .unwrap_or(usize::MAX)
        .max(swarm.queue.queued.len());
    let queue_total = running.saturating_add(queued);
    if queue_total > 0 {
        return queue_total;
    }
    let mission_tasks = swarm
        .missions
        .iter()
        .filter(|m| matches!(m.status, MissionStatus::Planning | MissionStatus::Active))
        .flat_map(|m| m.tasks.iter())
        .filter(|t| {
            matches!(
                t.queue_state,
                MissionTaskQueueState::Running | MissionTaskQueueState::Queued
            )
        })
        .count();
    let workers = swarm
        .active_workers
        .iter()
        .filter(|w| {
            matches!(
                w.status,
                SwarmWorkerStatus::Running | SwarmWorkerStatus::Queued
            )
        })
        .count();
    mission_tasks.max(workers)
}

fn team_row(team: &Team, current: Option<TeamPage>) -> TeamRow {
    let conference = TeamPage::Conference(team.id);
    let board = TeamPage::Board(team.id);
    let mut all_tasks = team.tasks.iter().chain(
        team.projects
            .iter()
            .flat_map(|project| project.tasks.iter()),
    );
    let running_tasks = all_tasks
        .clone()
        .filter(|task| {
            task.column == Column::Running
                || task.swarm.as_ref().is_some_and(|s| {
                    matches!(
                        s.queue_state,
                        MissionTaskQueueState::Running | MissionTaskQueueState::Queued
                    ) || matches!(
                        s.worker_status,
                        Some(SwarmWorkerStatus::Running | SwarmWorkerStatus::Queued)
                    )
                })
        })
        .count();
    let swarm_working =
        team.has_active_swarm() || team.swarm.as_ref().is_some_and(swarm_is_working);
    let working = running_tasks > 0 || swarm_working;
    let waiting = all_tasks.any(|task| task.column == Column::Waiting);
    let conference_hint = {
        let active = active_swarm_work_count(team);
        if active > 0 {
            format!("{active} active")
        } else if swarm_working {
            "Active".into()
        } else if team.swarm.is_some() && running_tasks > 0 {
            format!("{running_tasks} active")
        } else {
            "Nothing open".into()
        }
    };
    let character = team
        .system_role(SystemRoleKind::Coordinator)
        .map(|role| swarm_to_team_character(role.character))
        .filter(|character| *character != TeamCharacter::Unknown)
        .unwrap_or(team.character);
    TeamRow {
        id: team.id,
        name: team.name.clone(),
        character,
        working,
        waiting,
        reach: team.reach,
        selected: current.is_some_and(|page| page.team() == team.id),
        conference: ChildRow {
            label: "Conference room",
            hint: conference_hint,
            page: conference,
            selected: current == Some(conference),
        },
        board: ChildRow {
            label: "Board",
            hint: board_hint(team),
            page: board,
            selected: current == Some(board),
        },
    }
}

/// The Board's hint counts the cards that are not Done yet, falling back to active project or
/// Swarm work so a team with live delegated work never reads `No tasks`.
fn board_hint(team: &Team) -> String {
    let open = team
        .tasks
        .iter()
        .filter(|task| task.column != Column::Done)
        .count();
    if open > 0 {
        return match open {
            1 => "1 task".into(),
            count => format!("{count} tasks"),
        };
    }
    let project_active = team
        .projects
        .iter()
        .flat_map(|project| project.tasks.iter())
        .filter(|task| matches!(task.column, Column::Running | Column::Waiting))
        .count();
    let swarm_active = active_swarm_work_count(team);
    let fallback = project_active.max(swarm_active);
    if fallback > 0 {
        return match fallback {
            1 => "1 task".into(),
            count => format!("{count} tasks"),
        };
    }
    if team.has_active_swarm() || team.swarm.as_ref().is_some_and(swarm_is_working) {
        return "Active".into();
    }
    "No tasks".into()
}

/// The Projects section of a team. Finished and archived projects are left out while hidden,
/// except the one whose page is on screen. Includes projects owned by other teams linked here.
fn projects_section(state: &TeamsState, team: &Team, current: Option<TeamPage>) -> ProjectsSection {
    let hide_finished = state.hides_finished_projects();
    let show_archived = state.shows_archived_projects();
    let fixed = [
        (ProjectRowKind::Files, "Files", TeamPage::Files(team.id)),
        (ProjectRowKind::Memory, "Memory", TeamPage::Memory(team.id)),
        (
            ProjectRowKind::Routines,
            "Routines",
            TeamPage::Routines(team.id),
        ),
    ];
    let mut rows: Vec<ProjectRow> = fixed
        .into_iter()
        .map(|(kind, label, page)| ProjectRow {
            kind,
            label: label.into(),
            page,
            selected: current == Some(page),
            archived: false,
            linked_from: None,
        })
        .collect();
    rows.extend(
        state
            .team_projects(team.id)
            .into_iter()
            .filter(|(_, project)| {
                let open = current == Some(TeamPage::Project(team.id, project.id));
                let keep_finished = !hide_finished || !is_finished_project(project) || open;
                let keep_archived = show_archived || !project.archived || open;
                keep_finished && keep_archived
            })
            .map(|(owner_team, project)| {
                let page = TeamPage::Project(team.id, project.id);
                let linked_from = (owner_team != team.id)
                    .then(|| state.team(owner_team).map(|owner| owner.name.clone()))
                    .flatten();
                ProjectRow {
                    kind: ProjectRowKind::Project(project.id),
                    label: project.name.clone(),
                    page,
                    selected: current == Some(page),
                    archived: project.archived,
                    linked_from,
                }
            }),
    );
    ProjectsSection {
        team: team.id,
        rows,
    }
}

#[cfg(test)]
mod tests {
    use super::super::sample::{SampleTeamsSource, TeamsSource, UnavailableTeams};
    use super::*;

    #[test]
    fn each_team_lists_its_conference_room_and_board_with_their_hints() {
        let state = SampleTeamsSource.teams();
        let sidebar = teams_sidebar(&state, Page::Home);
        assert!(sidebar.all_teams_selected && sidebar.connected);
        let row = &sidebar.teams[0];
        assert_eq!(row.name, "Desarrollo");
        assert_eq!(row.conference.hint, "Nothing open");
        assert_eq!(row.board.hint, "5 tasks", "the Done card is not counted");
        assert_eq!(row.board.page, TeamPage::Board(TeamId(1)));
        assert!(!row.selected);
    }

    #[test]
    fn the_projects_follow_the_team_in_view_and_mark_the_open_page() {
        let state = SampleTeamsSource.teams();
        let page = TeamPage::Memory(TeamId(1));
        let sidebar = teams_sidebar(&state, Page::Team(page));
        assert!(!sidebar.all_teams_selected);
        assert!(sidebar.teams[0].selected);
        let section = sidebar.projects.expect("the team in view has projects");
        let labels: Vec<&str> = section.rows.iter().map(|row| row.label.as_str()).collect();
        assert_eq!(
            labels,
            ["Files", "Memory", "Routines", "Desarrollo onboarding"]
        );
        assert!(section.rows[1].selected, "Memory is the open page");
    }

    #[test]
    fn the_last_worked_team_keeps_its_projects_on_the_home_page() {
        let mut state = SampleTeamsSource.teams();
        state.select(TeamId(1));
        let sidebar = teams_sidebar(&state, Page::Home);
        assert!(sidebar.projects.is_some());
    }

    #[test]
    fn without_a_service_the_sidebar_lists_no_teams() {
        let sidebar = teams_sidebar(&UnavailableTeams.teams(), Page::Home);
        assert!(!sidebar.connected);
        assert!(sidebar.teams.is_empty() && sidebar.projects.is_none());
    }

    #[test]
    fn a_finished_project_is_left_out_while_hidden_unless_its_page_is_on_screen() {
        use super::super::filters::desarrollo_with_project_card;
        let mut team = desarrollo_with_project_card();
        team.projects[0].tasks[0].column = Column::Done;
        let mut state = TeamsState::connected(Vec::new(), vec![team]);
        let open_project = Page::Team(TeamPage::Project(TeamId(1), ProjectId(1)));
        let project_rows = |sidebar: &TeamsSidebar| {
            sidebar.projects.as_ref().map_or(0, |section| {
                section
                    .rows
                    .iter()
                    .filter(|row| matches!(row.kind, ProjectRowKind::Project(_)))
                    .count()
            })
        };
        let memory = Page::Team(TeamPage::Memory(TeamId(1)));
        assert_eq!(project_rows(&teams_sidebar(&state, memory)), 1);
        state.set_hide_finished_projects(true);
        assert_eq!(project_rows(&teams_sidebar(&state, memory)), 0);
        assert_eq!(project_rows(&teams_sidebar(&state, open_project)), 1);
    }

    #[test]
    fn sidebar_team_row_resolves_character_from_coordinator_when_team_character_diverges() {
        use massorca_protocol::methods::teams::{
            MonitorState, SwarmCharacter, TeamLaneQueue, TeamSwarmConfig, TeamSwarmState,
            TeamSystemRole,
        };

        let mut team = SampleTeamsSource.teams().teams()[0].clone();
        team.character = TeamCharacter::Blob;
        team.swarm = Some(TeamSwarmState {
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
                character: SwarmCharacter::Circle,
                kind: "claude".into(),
                model: None,
                effort: None,
                enabled: true,
                created_at_ms: 1,
                updated_at_ms: 1,
            }],
            monitor_state: MonitorState::Sleeping,
            missions: Vec::new(),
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
        let state = TeamsState::connected(Vec::new(), vec![team]);
        let sidebar = teams_sidebar(&state, Page::Home);
        assert_eq!(sidebar.teams[0].character, TeamCharacter::Circle);
    }

    #[test]
    fn linked_projects_appear_in_linked_team_projects_section_and_archived_respect_toggle() {
        let mut state = SampleTeamsSource.teams();
        let ops = state
            .create_team(super::super::state::NewTeam {
                name: "Operaciones".into(),
                purpose: String::new(),
                host: 1,
                workspaces: false,
            })
            .expect("second team on VPS");
        state
            .link_project_team(TeamId(1), ProjectId(1), "t8")
            .expect("links project to Operaciones");

        let ops_memory = Page::Team(TeamPage::Memory(ops));
        let sidebar = teams_sidebar(&state, ops_memory);
        let section = sidebar.projects.expect("Operaciones has Projects section");
        let linked_row = section
            .rows
            .iter()
            .find(|row| row.kind == ProjectRowKind::Project(ProjectId(1)))
            .expect("linked project shows in Operaciones");
        assert_eq!(linked_row.linked_from.as_deref(), Some("Desarrollo"));
        assert_eq!(linked_row.page, TeamPage::Project(ops, ProjectId(1)));
        assert!(!linked_row.archived);

        // Archiving hides the project from both owner and linked teams until shown or opened.
        state
            .set_project_archived(TeamId(1), ProjectId(1), true)
            .expect("archives project");
        let hidden_sidebar = teams_sidebar(&state, ops_memory);
        assert!(
            hidden_sidebar
                .projects
                .unwrap()
                .rows
                .iter()
                .all(|row| !matches!(row.kind, ProjectRowKind::Project(_)))
        );

        let open_archived = Page::Team(TeamPage::Project(ops, ProjectId(1)));
        let open_sidebar = teams_sidebar(&state, open_archived);
        assert!(
            open_sidebar
                .projects
                .unwrap()
                .rows
                .iter()
                .any(|row| row.kind == ProjectRowKind::Project(ProjectId(1)) && row.archived)
        );

        state.set_show_archived_projects(true);
        let shown_sidebar = teams_sidebar(&state, ops_memory);
        let archived_row = shown_sidebar
            .projects
            .unwrap()
            .rows
            .into_iter()
            .find(|row| row.kind == ProjectRowKind::Project(ProjectId(1)))
            .expect("archived project appears when show_archived_projects is on");
        assert!(archived_row.archived);
    }

    #[test]
    fn cross_team_active_mission_queue_or_worker_sets_working_and_live_hints_then_resets_to_idle() {
        use massorca_protocol::methods::teams::{
            MonitorState, SwarmCharacter, SwarmWorker, TeamLaneQueue, TeamMission, TeamSwarmConfig,
        };

        let mut marketing = SampleTeamsSource.teams().teams()[0].clone();
        marketing.id = TeamId(2);
        marketing.name = "Marketing".into();
        marketing.reach = HostReach::Connected;
        marketing.tasks.clear();
        marketing.projects.clear();
        marketing.swarm = Some(TeamSwarmState {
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
                title: "Launch campaign".into(),
                goal: "Write launch assets".into(),
                status: MissionStatus::Planning,
                coordinator_session_id: None,
                monitor_state: MonitorState::Awake,
                monitor_last_check_at_ms: None,
                tasks: Vec::new(),
                workers: Vec::new(),
                created_at_ms: 1,
                updated_at_ms: 1,
                closed_at_ms: None,
            }],
            active_workers: vec![SwarmWorker {
                id: "w-mkt".into(),
                team_id: "t2".into(),
                mission_id: "m-mkt".into(),
                name: "copy-worker".into(),
                role: "Copywriter".into(),
                brief: "Write post".into(),
                character: SwarmCharacter::Circle,
                kind: "claude".into(),
                model: None,
                effort: None,
                read_only: false,
                status: SwarmWorkerStatus::Running,
                task_id: None,
                session_id: None,
                workspace_id: None,
                branch: None,
                bring_back: None,
                created_at_ms: 1,
                updated_at_ms: 1,
                closed_at_ms: None,
            }],
            queue: TeamLaneQueue {
                capacity: 5,
                running_count: 0,
                queued_count: 0,
                running: Vec::new(),
                queued: Vec::new(),
            },
            room_senders: Vec::new(),
        });

        let state = TeamsState::connected(Vec::new(), vec![marketing.clone()]);
        let sidebar = teams_sidebar(&state, Page::Home);
        assert!(sidebar.teams[0].working);
        assert_ne!(sidebar.teams[0].conference.hint, "Nothing open");
        assert_ne!(sidebar.teams[0].board.hint, "No tasks");

        // Once the mission completes and workers settle, sidebar returns to Idle + Nothing open / No tasks.
        if let Some(swarm) = &mut marketing.swarm {
            swarm.monitor_state = MonitorState::Sleeping;
            swarm.missions[0].status = MissionStatus::Completed;
            swarm.active_workers[0].status = SwarmWorkerStatus::Completed;
        }
        let finished_state = TeamsState::connected(Vec::new(), vec![marketing]);
        let finished_sidebar = teams_sidebar(&finished_state, Page::Home);
        assert!(!finished_sidebar.teams[0].working);
        assert!(!finished_sidebar.teams[0].waiting);
        assert_eq!(finished_sidebar.teams[0].conference.hint, "Nothing open");
        assert_eq!(finished_sidebar.teams[0].board.hint, "No tasks");
    }
}
