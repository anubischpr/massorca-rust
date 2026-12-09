//! The Bot Teams state and the changes made to it. Changes land here, in the sample store today;
//! nothing in this module talks to a host, and every refusal names its reason.

use std::collections::{BTreeMap, BTreeSet};

use massorca_protocol::methods::teams::{CodeSource, TeamAccess, TeamCharacter};

use super::bot_edit::BotChange;
use super::filters::ProjectFilter;
use super::live::agent_of_kind;
use super::page::TeamPage;
use super::routine_form::RoutineDraft;
use super::routine_history::{RoutineHistory, RunsState};
use super::team_edit::TeamChange;
use super::types::{
    AddressId, BoardOwner, Bot, BotId, Column, HostChoice, MemoryId, MemoryTab, Pick, Project,
    ProjectId, RoutineId, RunOutcome, Task, TaskId, Team, TeamId,
};

/// Names hold at most this many characters (screens 4.5, 4.7).
pub const NAME_LIMIT: usize = 40;

/// Why a change was refused. The messages are the screens' copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TeamError {
    /// No Bot Teams service is connected, so nothing can change.
    Unavailable,
    /// The team, project or item is no longer there.
    Missing,
    /// A name is required.
    NameRequired,
    /// The name is longer than `NAME_LIMIT`.
    NameTooLong,
    /// Another team on the same host has this name.
    NameTaken,
    /// A project the service reads keeps no Workspaces link, so none can be chosen for it.
    LinkNotSaved,
    /// Another bot on the same team has this name.
    BotNameTaken,
    /// The bot owns open tasks, so it cannot be removed yet.
    BotHasTasks,
}

/// The sentence under a project's link control when the service keeps no link for the project.
pub const LINK_NOT_SAVED: &str = "Linking to Workspaces is not saved by the service yet.";

impl TeamError {
    pub fn message(self) -> &'static str {
        match self {
            TeamError::Unavailable => {
                "Can't reach Bot Teams. Nothing can be changed until it is back."
            }
            TeamError::Missing => "That item is gone. Nothing was changed.",
            TeamError::NameRequired => "Name is required.",
            TeamError::NameTooLong => "Use up to 40 characters.",
            TeamError::NameTaken => "Name is already used in this host.",
            TeamError::LinkNotSaved => LINK_NOT_SAVED,
            TeamError::BotNameTaken => "Another bot on this team has this name.",
            TeamError::BotHasTasks => "This bot owns open tasks, so it cannot be removed yet.",
        }
    }
}

/// What the New team dialog sends. `host` indexes the hosts the state lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewTeam {
    pub name: String,
    pub purpose: String,
    pub host: usize,
    pub workspaces: bool,
}

/// What the Add bot dialog sends. `kind` is the service's id of the agent kind the bot runs on; `None` model or effort
/// leaves it to the bot's job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewBot {
    pub name: String,
    pub role: String,
    pub kind: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub character: Option<TeamCharacter>,
}

/// All Bot Teams data the shell shows. `connected` is false when no service backs it.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct TeamsState {
    connected: bool,
    hosts: Vec<HostChoice>,
    teams: Vec<Team>,
    /// The team the last team page belongs to; the Sidebar lists its projects.
    selected: Option<TeamId>,
    /// A Board card picked up with the keyboard and not yet dropped.
    pick: Option<Pick>,
    /// The Board card whose task/session detail panel is open.
    selected_board_task: Option<(BoardOwner, TaskId)>,
    /// The Board card task id to scroll to, focus, and highlight after `Open on Board`.
    highlighted_task: Option<String>,
    /// The memory tab the Memory page shows.
    memory_tab: MemoryTab,
    /// Why the last card move was refused, shown on the Board until the next pick.
    notice: Option<String>,
    /// Why the last access change was refused, and for which team.
    access_notice: Option<(TeamId, String)>,
    /// Why the last removal of a team was refused, and for which team.
    removal_notice: Option<(TeamId, String)>,
    /// Why the last run-now of a routine was refused, and for which routine.
    routine_run_notice: Option<(TeamId, RoutineId, String)>,
    /// The project filter each team's Board shows; a team with none shows every card.
    board_filters: BTreeMap<TeamId, ProjectFilter>,
    /// Whether the Sidebar leaves out the projects whose cards are all Done.
    hide_finished_projects: bool,
    /// Whether the Sidebar also displays archived projects.
    show_archived_projects: bool,
    /// Wire ids for teams (`TeamId` -> `team.id`), used when linking teams or resolving `owner_team_id`.
    team_keys: BTreeMap<TeamId, String>,
    /// The run history of the routine page that is open, if one is.
    routine_history: Option<RoutineHistory>,
    /// Whether the connected service offers Bot Teams Swarm Mode (`team-swarm/1`).
    swarm_offered: bool,
    next_id: u32,
}

impl TeamsState {
    /// The state when no Bot Teams service is connected: the pages say so and change nothing.
    pub fn unavailable() -> Self {
        Self::default()
    }

    /// A connected state holding these teams. Ids handed out later never repeat one in use.
    pub fn connected(hosts: Vec<HostChoice>, teams: Vec<Team>) -> Self {
        let next_id = highest_id(&teams) + 1;
        let team_keys = teams
            .iter()
            .map(|team| {
                let key = team
                    .swarm
                    .as_ref()
                    .map(|s| s.team_id.clone())
                    .or_else(|| {
                        team.projects
                            .first()
                            .map(|p| p.owner_team_id.clone())
                            .filter(|id| !id.is_empty())
                    })
                    .unwrap_or_else(|| format!("t{}", team.id.0));
                (team.id, key)
            })
            .collect();
        Self {
            connected: true,
            hosts,
            teams,
            selected: None,
            pick: None,
            selected_board_task: None,
            highlighted_task: None,
            memory_tab: MemoryTab::default(),
            notice: None,
            access_notice: None,
            removal_notice: None,
            routine_run_notice: None,
            board_filters: BTreeMap::new(),
            hide_finished_projects: false,
            show_archived_projects: false,
            team_keys,
            routine_history: None,
            swarm_offered: false,
            next_id,
        }
    }

    pub fn is_swarm_offered(&self) -> bool {
        self.swarm_offered
    }

    pub fn set_swarm_offered(&mut self, offered: bool) {
        self.swarm_offered = offered;
    }

    pub fn is_connected(&self) -> bool {
        self.connected
    }

    pub fn hosts(&self) -> &[HostChoice] {
        &self.hosts
    }

    pub fn teams(&self) -> &[Team] {
        &self.teams
    }

    pub fn team(&self, id: TeamId) -> Option<&Team> {
        self.teams.iter().find(|team| team.id == id)
    }

    pub fn selected(&self) -> Option<TeamId> {
        self.selected
    }

    /// Remembers the team the user is working in, so the Sidebar keeps its projects open.
    pub fn select(&mut self, team: TeamId) {
        if self.team(team).is_some() {
            self.selected = Some(team);
        }
    }

    /// The state after a service read: `fresh`'s teams, with the team, the memory tab and the picked card
    /// kept where they still exist.
    pub fn refreshed(&self, mut fresh: TeamsState) -> TeamsState {
        let selected = self.selected.filter(|team| fresh.team(*team).is_some());
        let pick = self.pick.clone().filter(|pick| {
            fresh
                .tasks(pick.board)
                .is_some_and(|tasks| tasks.iter().any(|task| task.id == pick.task))
        });
        let selected_board_task = self.selected_board_task.filter(|(board, task_id)| {
            fresh
                .tasks(*board)
                .is_some_and(|tasks| tasks.iter().any(|task| task.id == *task_id))
        });
        fresh.selected = selected;
        fresh.pick = pick;
        fresh.selected_board_task = selected_board_task;
        fresh.highlighted_task = if selected.is_some() || self.selected.is_none() {
            self.highlighted_task.clone()
        } else {
            None
        };
        fresh.memory_tab = self.memory_tab;
        fresh.notice = self.notice.clone();
        fresh.access_notice = self.access_notice.clone();
        fresh.routine_run_notice = self.routine_run_notice.clone();
        fresh.board_filters = self.board_filters.clone();
        fresh.hide_finished_projects = self.hide_finished_projects;
        fresh.show_archived_projects = self.show_archived_projects;
        fresh.routine_history = self.routine_history.clone();
        fresh
    }

    /// The project filter a team's Board shows. A project the team no longer holds shows every card.
    pub fn board_filter(&self, team: TeamId) -> ProjectFilter {
        match self.board_filters.get(&team).copied().unwrap_or_default() {
            ProjectFilter::Project(project)
                if self
                    .team(team)
                    .is_none_or(|team| team.project(project).is_none()) =>
            {
                ProjectFilter::All
            }
            filter => filter,
        }
    }

    /// Chooses the project filter of a team's Board. A card picked up under the old filter is put back.
    pub fn set_board_filter(
        &mut self,
        team: TeamId,
        filter: ProjectFilter,
    ) -> Result<(), TeamError> {
        self.team(team).ok_or(TeamError::Missing)?;
        self.board_filters.insert(team, filter);
        self.pick = None;
        self.highlighted_task = None;
        Ok(())
    }

    /// Whether the Sidebar leaves out the projects whose cards are all Done.
    pub fn hides_finished_projects(&self) -> bool {
        self.hide_finished_projects
    }

    pub fn set_hide_finished_projects(&mut self, hidden: bool) {
        self.hide_finished_projects = hidden;
    }

    /// Whether the Sidebar also lists archived projects.
    pub fn shows_archived_projects(&self) -> bool {
        self.show_archived_projects
    }

    pub fn set_show_archived_projects(&mut self, show: bool) {
        self.show_archived_projects = show;
    }

    /// Sets the wire id map for teams loaded from the service.
    pub fn set_team_keys(&mut self, keys: BTreeMap<TeamId, String>) {
        self.team_keys = keys;
    }

    /// Wire id for `team`, if known.
    pub fn team_wire_key(&self, team: TeamId) -> Option<&str> {
        self.team_keys.get(&team).map(String::as_str)
    }

    /// Finds the team whose wire id matches `key`.
    pub fn team_by_wire_key(&self, key: &str) -> Option<&Team> {
        self.team_keys
            .iter()
            .find(|(_, wire)| wire.as_str() == key)
            .and_then(|(id, _)| self.team(*id))
    }

    /// Resolves `(owner_team, project)` for `project`, checking `team` first and then any project
    /// owned by another team and linked to `team`.
    pub fn project_owner(&self, team: TeamId, project: ProjectId) -> Option<(&Team, &Project)> {
        if let Some(team_data) = self.team(team)
            && let Some(found) = team_data.project(project)
        {
            if !found.owner_team_id.is_empty()
                && let Some(owner) = self.team_by_wire_key(&found.owner_team_id)
                && let Some(owner_project) = owner.project(project)
            {
                return Some((owner, owner_project));
            }
            return Some((team_data, found));
        }
        let target_key = self.team_wire_key(team)?;
        self.teams.iter().find_map(|owner| {
            owner
                .project(project)
                .filter(|item| item.linked_team_ids.iter().any(|id| id == target_key))
                .map(|item| (owner, item))
        })
    }

    /// All projects visible in `team`'s `PROJECTS` section: owned projects first, followed by
    /// projects owned by other teams linked to `team` (deduplicated by `ProjectId`).
    pub fn team_projects(&self, team: TeamId) -> Vec<(TeamId, &Project)> {
        let Some(team_data) = self.team(team) else {
            return Vec::new();
        };
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for project in &team_data.projects {
            if seen.insert(project.id) {
                let owner_id = if !project.owner_team_id.is_empty() {
                    self.team_by_wire_key(&project.owner_team_id)
                        .map(|t| t.id)
                        .unwrap_or(team)
                } else {
                    team
                };
                out.push((owner_id, project));
            }
        }
        if let Some(target_key) = self.team_wire_key(team) {
            for owner in &self.teams {
                if owner.id == team {
                    continue;
                }
                for project in &owner.projects {
                    if project.linked_team_ids.iter().any(|id| id == target_key)
                        && seen.insert(project.id)
                    {
                        out.push((owner.id, project));
                    }
                }
            }
        }
        out
    }

    pub fn pick(&self) -> Option<&Pick> {
        self.pick.as_ref()
    }

    /// The task currently opened in the Board's detail panel for `board`, if one is selected.
    pub fn selected_board_task(&self, board: BoardOwner) -> Option<TaskId> {
        self.selected_board_task
            .filter(|(owner, _)| *owner == board)
            .map(|(_, task)| task)
    }

    /// Opens `task` in the Board's detail panel when it exists on `board`.
    pub fn select_board_task(&mut self, board: BoardOwner, task: TaskId) -> Result<(), TeamError> {
        self.require_connected()?;
        let tasks = self.tasks(board).ok_or(TeamError::Missing)?;
        if !tasks.iter().any(|item| item.id == task) {
            return Err(TeamError::Missing);
        }
        self.selected_board_task = Some((board, task));
        self.highlighted_task = None;
        Ok(())
    }

    /// Closes the Board's task/session detail panel.
    pub fn clear_board_task(&mut self) {
        self.selected_board_task = None;
        self.highlighted_task = None;
    }

    /// The task id currently highlighted on the Board, if any.
    pub fn highlighted_task(&self) -> Option<&str> {
        self.highlighted_task.as_deref()
    }

    /// Clears any active Board task highlight.
    pub fn clear_highlighted_task(&mut self) {
        self.highlighted_task = None;
    }

    /// Selects `team` and marks `task_id` to be focused and highlighted on its Board.
    pub fn open_board_task(&mut self, team: TeamId, task_id: String) {
        self.select(team);
        self.pick = None;
        let trimmed = task_id.trim();
        self.highlighted_task = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }

    pub fn memory_tab(&self) -> MemoryTab {
        self.memory_tab
    }

    pub fn set_memory_tab(&mut self, tab: MemoryTab) {
        self.memory_tab = tab;
    }

    pub fn create_team(&mut self, new: NewTeam) -> Result<TeamId, TeamError> {
        self.require_connected()?;
        let name = check_name(&new.name)?;
        let host = self
            .hosts
            .get(new.host)
            .cloned()
            .ok_or(TeamError::Missing)?;
        if self
            .teams
            .iter()
            .any(|team| team.host == host.name && team.name.eq_ignore_ascii_case(&name))
        {
            return Err(TeamError::NameTaken);
        }
        let id = TeamId(self.fresh());
        self.teams.push(Team {
            id,
            name,
            // The triangle is the character the service gives a team created without one.
            character: TeamCharacter::Triangle,
            // New teams run full, as pv96: an unattended bot that stops to ask is a stuck task.
            access: TeamAccess::Full,
            purpose: new.purpose.trim().to_owned(),
            host: host.name,
            reach: host.reach,
            bots: Vec::new(),
            lead: None,
            workspaces: new.workspaces,
            tasks: Vec::new(),
            projects: Vec::new(),
            routines: Vec::new(),
            addresses: Vec::new(),
            memory: Vec::new(),
            files: Vec::new(),
            swarm: None,
        });
        self.team_keys.insert(id, format!("t{}", id.0));
        self.selected = Some(id);
        Ok(id)
    }

    /// Adds a bot to a team. The first bot added leads the team, as the Conference room needs one.
    pub fn add_bot(&mut self, team: TeamId, new: NewBot) -> Result<BotId, TeamError> {
        self.require_connected()?;
        let index = self.index_of(team)?;
        let name = check_name(&new.name)?;
        let id = BotId(self.fresh());
        let team = &mut self.teams[index];
        let character = new.character.unwrap_or_else(|| {
            TeamCharacter::ALL
                .iter()
                .copied()
                .find(|candidate| !team.bots.iter().any(|bot| bot.character == *candidate))
                .unwrap_or_else(|| TeamCharacter::ALL[team.bots.len() % TeamCharacter::ALL.len()])
        });
        team.bots.push(Bot {
            id,
            name,
            role: new.role.trim().to_owned(),
            agent: agent_of_kind(&new.kind),
            kind: new.kind,
            model: new.model,
            effort: new.effort,
            kind_unavailable: None,
            skills: Vec::new(),
            character,
        });
        if team.lead.is_none() {
            team.lead = Some(id);
        }
        Ok(id)
    }

    pub fn create_project(&mut self, team: TeamId, name: &str) -> Result<ProjectId, TeamError> {
        self.require_connected()?;
        let index = self.index_of(team)?;
        let name = check_name(name)?;
        let id = ProjectId(self.fresh());
        let owner_team_id = self
            .team_wire_key(team)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("t{}", team.0));
        self.teams[index].projects.push(Project {
            id,
            name,
            goal: String::new(),
            brief: String::new(),
            owner_team_id,
            linked_team_ids: Vec::new(),
            archived: false,
            source_project: None,
            link: None,
            link_saved: true,
            code_source: None,
            tasks: Vec::new(),
        });
        Ok(id)
    }

    pub fn save_brief(
        &mut self,
        team: TeamId,
        project: ProjectId,
        brief: &str,
    ) -> Result<(), TeamError> {
        self.require_connected()?;
        self.project_mut(team, project)?.brief = brief.trim().to_owned();
        Ok(())
    }

    /// Updates a project's `name` and `goal` locally.
    pub fn save_project_details(
        &mut self,
        team: TeamId,
        project: ProjectId,
        name: &str,
        goal: &str,
    ) -> Result<(), TeamError> {
        self.require_connected()?;
        let name = check_name(name)?;
        let item = self.project_mut(team, project)?;
        item.name = name;
        item.goal = goal.trim().to_owned();
        Ok(())
    }

    /// Replaces the project's linked host team wire ids (deduplicated, excluding the owner team).
    pub fn set_project_linked_teams(
        &mut self,
        team: TeamId,
        project: ProjectId,
        linked_team_ids: Vec<String>,
    ) -> Result<(), TeamError> {
        self.require_connected()?;
        let owner_host = self.team(team).ok_or(TeamError::Missing)?.host.clone();
        let owner_key = self.team_wire_key(team).map(str::to_owned);
        let mut filtered = Vec::new();
        for key in linked_team_ids {
            if key.trim().is_empty()
                || owner_key.as_deref() == Some(key.as_str())
                || !self
                    .team_by_wire_key(&key)
                    .is_some_and(|candidate| candidate.id != team && candidate.host == owner_host)
            {
                continue;
            }
            if !filtered.contains(&key) {
                filtered.push(key);
            }
        }
        let item = self.project_mut(team, project)?;
        let owner_wire = item.owner_team_id.clone();
        filtered.retain(|key| key != &owner_wire);
        item.linked_team_ids = filtered;
        Ok(())
    }

    /// Links another host team (`target_team_key`) to `project`.
    pub fn link_project_team(
        &mut self,
        team: TeamId,
        project: ProjectId,
        target_team_key: &str,
    ) -> Result<(), TeamError> {
        self.require_connected()?;
        let owner_host = self.team(team).ok_or(TeamError::Missing)?.host.clone();
        let valid_target = self
            .team_by_wire_key(target_team_key)
            .is_some_and(|candidate| candidate.id != team && candidate.host == owner_host);
        if !valid_target {
            return Err(TeamError::Missing);
        }
        let item = self.project_mut(team, project)?;
        if item.owner_team_id != target_team_key
            && !item.linked_team_ids.iter().any(|id| id == target_team_key)
        {
            item.linked_team_ids.push(target_team_key.to_owned());
        }
        Ok(())
    }

    /// Unlinks `target_team_key` from `project`.
    pub fn unlink_project_team(
        &mut self,
        team: TeamId,
        project: ProjectId,
        target_team_key: &str,
    ) -> Result<(), TeamError> {
        self.require_connected()?;
        let item = self.project_mut(team, project)?;
        item.linked_team_ids.retain(|id| id != target_team_key);
        Ok(())
    }

    /// Sets whether `project` is archived.
    pub fn set_project_archived(
        &mut self,
        team: TeamId,
        project: ProjectId,
        archived: bool,
    ) -> Result<(), TeamError> {
        self.require_connected()?;
        self.project_mut(team, project)?.archived = archived;
        Ok(())
    }

    /// Updates a project's linked Workspaces project and code source locally.
    pub fn set_project_source(
        &mut self,
        team: TeamId,
        project: ProjectId,
        source_project: Option<String>,
        link: Option<String>,
        code_source: Option<CodeSource>,
    ) -> Result<(), TeamError> {
        self.require_connected()?;
        let item = self.project_mut(team, project)?;
        if !item.link_saved && (source_project != item.source_project || link != item.link) {
            return Err(TeamError::LinkNotSaved);
        }
        item.source_project = source_project;
        item.link = link;
        item.code_source = code_source;
        Ok(())
    }

    /// Links a project's Board to a Workspaces project, or clears the link when `None`.
    pub fn link_project(
        &mut self,
        team: TeamId,
        project: ProjectId,
        link: Option<String>,
    ) -> Result<(), TeamError> {
        self.require_connected()?;
        let project = self.project_mut(team, project)?;
        if !project.link_saved {
            return Err(TeamError::LinkNotSaved);
        }
        project.link = link;
        Ok(())
    }

    pub fn delete_project(&mut self, team: TeamId, project: ProjectId) -> Result<(), TeamError> {
        self.require_connected()?;
        let index = self.index_of(team)?;
        let team = &mut self.teams[index];
        let at = team
            .projects
            .iter()
            .position(|item| item.id == project)
            .ok_or(TeamError::Missing)?;
        team.projects.remove(at);
        if self
            .pick
            .as_ref()
            .is_some_and(|pick| pick.board == BoardOwner::Project(team.id, project))
        {
            self.pick = None;
        }
        Ok(())
    }

    pub fn set_routine_enabled(
        &mut self,
        team: TeamId,
        routine: RoutineId,
        enabled: bool,
    ) -> Result<(), TeamError> {
        self.require_connected()?;
        let index = self.index_of(team)?;
        let item = self.teams[index]
            .routines
            .iter_mut()
            .find(|item| item.id == routine)
            .ok_or(TeamError::Missing)?;
        item.enabled = enabled;
        Ok(())
    }

    /// Records a sample run of a routine in the sample store: its last run reads Done.
    pub fn run_routine(&mut self, team: TeamId, routine: RoutineId) -> Result<(), TeamError> {
        self.require_connected()?;
        let index = self.index_of(team)?;
        let item = self.teams[index]
            .routines
            .iter_mut()
            .find(|item| item.id == routine)
            .ok_or(TeamError::Missing)?;
        item.last_run = Some(RunOutcome::Done);
        Ok(())
    }

    /// Adds a routine to a team from a checked draft, in the sample store (no service is attached).
    pub fn add_routine(
        &mut self,
        team: TeamId,
        draft: &RoutineDraft,
    ) -> Result<RoutineId, TeamError> {
        self.require_connected()?;
        let index = self.index_of(team)?;
        let id = RoutineId(self.fresh());
        let host = self.teams[index].host.clone();
        self.teams[index]
            .routines
            .push(draft.new_routine_on(id, &host));
        Ok(id)
    }

    /// Changes a routine of a team to what the draft holds; its pause and its runs stay as they are.
    pub fn update_routine(
        &mut self,
        team: TeamId,
        routine: RoutineId,
        draft: &RoutineDraft,
    ) -> Result<(), TeamError> {
        self.require_connected()?;
        let index = self.index_of(team)?;
        let item = self.teams[index]
            .routines
            .iter_mut()
            .find(|item| item.id == routine)
            .ok_or(TeamError::Missing)?;
        draft.apply(item);
        Ok(())
    }

    /// Removes a routine from a team.
    pub fn remove_routine(&mut self, team: TeamId, routine: RoutineId) -> Result<(), TeamError> {
        self.require_connected()?;
        let index = self.index_of(team)?;
        let routines = &mut self.teams[index].routines;
        let before = routines.len();
        routines.retain(|item| item.id != routine);
        if routines.len() == before {
            return Err(TeamError::Missing);
        }
        Ok(())
    }

    /// The run history the routine page shows, if one is open.
    pub fn routine_history(&self) -> Option<&RoutineHistory> {
        self.routine_history.as_ref()
    }

    /// Opens a routine's run history, waiting for the service to answer.
    pub fn open_routine_history(&mut self, team: TeamId, routine: RoutineId) {
        self.routine_history = Some(RoutineHistory {
            team,
            routine,
            runs: RunsState::Loading,
        });
    }

    /// Shows the runs the service answered, if the open history is still that routine's.
    pub fn set_routine_history(&mut self, team: TeamId, routine: RoutineId, runs: RunsState) {
        if let Some(history) = self
            .routine_history
            .as_mut()
            .filter(|open| open.team == team && open.routine == routine)
        {
            history.runs = runs;
        }
    }

    pub fn delete_routine(&mut self, team: TeamId, routine: RoutineId) -> Result<(), TeamError> {
        self.require_connected()?;
        let index = self.index_of(team)?;
        let routines = &mut self.teams[index].routines;
        let at = routines
            .iter()
            .position(|item| item.id == routine)
            .ok_or(TeamError::Missing)?;
        routines.remove(at);
        Ok(())
    }

    pub fn delete_address(&mut self, team: TeamId, address: AddressId) -> Result<(), TeamError> {
        self.require_connected()?;
        let index = self.index_of(team)?;
        let addresses = &mut self.teams[index].addresses;
        let at = addresses
            .iter()
            .position(|item| item.id == address)
            .ok_or(TeamError::Missing)?;
        addresses.remove(at);
        Ok(())
    }

    pub fn delete_memory(&mut self, team: TeamId, memory: MemoryId) -> Result<(), TeamError> {
        self.require_connected()?;
        let index = self.index_of(team)?;
        let entries = &mut self.teams[index].memory;
        let at = entries
            .iter()
            .position(|item| item.id == memory)
            .ok_or(TeamError::Missing)?;
        entries.remove(at);
        Ok(())
    }

    /// The Board tasks of an owner, in column order as stored.
    pub fn tasks(&self, board: BoardOwner) -> Option<&[Task]> {
        match board {
            BoardOwner::Team(team) => self.team(team).map(|team| team.tasks.as_slice()),
            BoardOwner::Project(team, project) => self
                .project_owner(team, project)
                .map(|(_, project)| project.tasks.as_slice()),
        }
    }

    pub fn tasks_mut(&mut self, board: BoardOwner) -> Option<&mut Vec<Task>> {
        match board {
            BoardOwner::Team(team) => {
                let index = self.index_of(team).ok()?;
                Some(&mut self.teams[index].tasks)
            }
            BoardOwner::Project(team, project) => {
                let owner_team = self.project_owner(team, project)?.0.id;
                let index = self.index_of(owner_team).ok()?;
                let at = self.teams[index]
                    .projects
                    .iter()
                    .position(|item| item.id == project)?;
                Some(&mut self.teams[index].projects[at].tasks)
            }
        }
    }

    pub fn set_pick(&mut self, pick: Option<Pick>) {
        self.pick = pick;
    }

    /// Takes the picked card back, leaving the Board as it is.
    pub fn take_pick(&mut self) -> Option<Pick> {
        self.pick.take()
    }

    /// Why the last card move was refused, if it was.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn set_notice(&mut self, notice: Option<String>) {
        self.notice = notice;
    }

    /// Sets a team's access on sample data; a connected service writes it itself.
    pub fn set_access(&mut self, team: TeamId, access: TeamAccess) -> Result<(), TeamError> {
        self.require_connected()?;
        let index = self.index_of(team)?;
        self.teams[index].access = access;
        Ok(())
    }

    /// Why the last access change of `team` was refused, if it was.
    pub fn access_notice(&self, team: TeamId) -> Option<&str> {
        self.access_notice
            .as_ref()
            .filter(|(owner, _)| *owner == team)
            .map(|(_, notice)| notice.as_str())
    }

    /// Keeps why an access change was refused, or clears it with `None`.
    pub fn set_access_notice(&mut self, team: TeamId, notice: Option<String>) {
        self.access_notice = notice.map(|notice| (team, notice));
    }

    /// Changes a team's fields on sample data; a connected service writes them itself. A name another team on the
    /// same host has is refused, as the service refuses it.
    pub fn change_team(&mut self, team: TeamId, change: &TeamChange) -> Result<(), TeamError> {
        self.require_connected()?;
        let index = self.index_of(team)?;
        if let Some(name) = &change.name {
            let host = &self.teams[index].host;
            let taken = self.teams.iter().any(|other| {
                other.id != team && other.host == *host && other.name.eq_ignore_ascii_case(name)
            });
            if taken {
                return Err(TeamError::NameTaken);
            }
        }
        let target = &mut self.teams[index];
        if let Some(name) = &change.name {
            target.name = name.clone();
        }
        if let Some(purpose) = &change.purpose {
            target.purpose = purpose.clone();
        }
        if let Some(character) = change.character {
            target.character = character;
        }
        if let Some(workspaces) = change.workspaces {
            target.workspaces = workspaces;
        }
        Ok(())
    }

    /// Removes a team with what it holds, on sample data; a connected service removes it itself.
    pub fn remove_team(&mut self, team: TeamId) -> Result<(), TeamError> {
        self.require_connected()?;
        let index = self.index_of(team)?;
        self.teams.remove(index);
        self.team_keys.remove(&team);
        if self.selected == Some(team) {
            self.selected = None;
            self.highlighted_task = None;
        }
        Ok(())
    }

    /// Changes a bot on sample data; a connected service writes it itself. A name another bot of the team has is
    /// refused, as the service refuses it.
    pub fn change_bot(
        &mut self,
        team: TeamId,
        bot: BotId,
        change: &BotChange,
    ) -> Result<(), TeamError> {
        self.require_connected()?;
        let index = self.index_of(team)?;
        let bots = &self.teams[index].bots;
        let at = bots
            .iter()
            .position(|item| item.id == bot)
            .ok_or(TeamError::Missing)?;
        if let Some(name) = &change.name
            && bots
                .iter()
                .any(|other| other.id != bot && other.name.eq_ignore_ascii_case(name))
        {
            return Err(TeamError::BotNameTaken);
        }
        let target = &mut self.teams[index].bots[at];
        if let Some(name) = &change.name {
            target.name = name.clone();
        }
        if let Some(job) = &change.job {
            target.role = job.clone();
        }
        if let Some(kind) = &change.kind {
            target.agent = agent_of_kind(kind);
            target.kind = kind.clone();
        }
        if let Some(model) = &change.model {
            target.model = (!model.is_empty()).then(|| model.clone());
        }
        if let Some(effort) = &change.effort {
            target.effort = (!effort.is_empty()).then(|| effort.clone());
        }
        if let Some(skills) = &change.skills {
            target.skills = skills.clone();
        }
        if let Some(character) = change.character {
            target.character = character;
        }
        Ok(())
    }

    /// Removes a bot on sample data, as the service does: a bot that owns an open task is refused, and its finished
    /// tasks let go of it. A lead removed leaves the team without a lead.
    pub fn remove_bot(&mut self, team: TeamId, bot: BotId) -> Result<(), TeamError> {
        self.require_connected()?;
        let index = self.index_of(team)?;
        let target = &mut self.teams[index];
        let at = target
            .bots
            .iter()
            .position(|item| item.id == bot)
            .ok_or(TeamError::Missing)?;
        let owns_open_task = target
            .tasks
            .iter()
            .chain(
                target
                    .projects
                    .iter()
                    .flat_map(|project| project.tasks.iter()),
            )
            .any(|task| task.bot == Some(bot) && task.column != Column::Done);
        if owns_open_task {
            return Err(TeamError::BotHasTasks);
        }
        target.bots.remove(at);
        if target.lead == Some(bot) {
            target.lead = None;
        }
        for task in target.tasks.iter_mut().chain(
            target
                .projects
                .iter_mut()
                .flat_map(|project| project.tasks.iter_mut()),
        ) {
            if task.bot == Some(bot) {
                task.bot = None;
            }
        }
        Ok(())
    }

    /// Why the last removal of `team` was refused, if it was.
    pub fn removal_notice(&self, team: TeamId) -> Option<&str> {
        self.removal_notice
            .as_ref()
            .filter(|(owner, _)| *owner == team)
            .map(|(_, notice)| notice.as_str())
    }

    /// Keeps why a removal of a team was refused, or clears it with `None`.
    pub fn set_removal_notice(&mut self, team: TeamId, notice: Option<String>) {
        self.removal_notice = notice.map(|notice| (team, notice));
    }

    /// Why the last run-now of `routine` was refused, if it was.
    pub fn routine_run_notice(&self, team: TeamId, routine: RoutineId) -> Option<&str> {
        self.routine_run_notice
            .as_ref()
            .filter(|(owner, id, _)| *owner == team && *id == routine)
            .map(|(_, _, notice)| notice.as_str())
    }

    /// Keeps why a run-now of a routine was refused, or clears it with `None`.
    pub fn set_routine_run_notice(
        &mut self,
        team: TeamId,
        routine: RoutineId,
        notice: Option<String>,
    ) {
        self.routine_run_notice = notice.map(|notice| (team, routine, notice));
    }

    /// The team a page shows, when it belongs to a team that exists.
    pub fn page_team(&self, page: TeamPage) -> Option<&Team> {
        self.team(page.team())
    }

    pub(super) fn require_connected(&self) -> Result<(), TeamError> {
        if self.connected {
            Ok(())
        } else {
            Err(TeamError::Unavailable)
        }
    }

    fn index_of(&self, team: TeamId) -> Result<usize, TeamError> {
        self.teams
            .iter()
            .position(|item| item.id == team)
            .ok_or(TeamError::Missing)
    }

    fn project_mut(&mut self, team: TeamId, project: ProjectId) -> Result<&mut Project, TeamError> {
        let index = self.index_of(team)?;
        self.teams[index]
            .projects
            .iter_mut()
            .find(|item| item.id == project)
            .ok_or(TeamError::Missing)
    }

    fn fresh(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
}

/// Trims a name and checks its length; a blank name is refused.
pub fn check_name(name: &str) -> Result<String, TeamError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        Err(TeamError::NameRequired)
    } else if trimmed.chars().count() > NAME_LIMIT {
        Err(TeamError::NameTooLong)
    } else {
        Ok(trimmed.to_owned())
    }
}

/// The largest id any item of these teams holds, so new ids start above it.
fn highest_id(teams: &[Team]) -> u32 {
    let mut highest = 0;
    let mut seen = |id: u32| highest = highest.max(id);
    for team in teams {
        seen(team.id.0);
        team.bots.iter().for_each(|bot| seen(bot.id.0));
        team.tasks.iter().for_each(|task| seen(task.id.0));
        team.routines.iter().for_each(|routine| seen(routine.id.0));
        team.addresses.iter().for_each(|address| seen(address.id.0));
        team.memory.iter().for_each(|entry| seen(entry.id.0));
        team.files.iter().for_each(|file| seen(file.id.0));
        for project in &team.projects {
            seen(project.id.0);
            project.tasks.iter().for_each(|task| seen(task.id.0));
        }
    }
    highest
}

#[cfg(test)]
mod tests {
    use super::super::sample::{SampleTeamsSource, TeamsSource};
    use super::super::types::{BoardOwner, TaskId};
    use super::*;
    use crate::model::shell::Agent;

    #[test]
    fn the_sample_store_adds_updates_and_removes_a_routine() {
        use super::super::routine_form::ScheduleKind;
        use super::super::types::{Cadence, Weekday};

        let mut state = SampleTeamsSource.teams();
        let draft = RoutineDraft {
            name: "Weekly review".into(),
            prompt: "Review the week".into(),
            kind: ScheduleKind::Weekly,
            weekday: Weekday::Friday,
            ..RoutineDraft::new_routine(Some(BotId(1)))
        };
        let id = state
            .add_routine(TeamId(1), &draft)
            .expect("a routine on the sample team");
        let routine = |state: &TeamsState| {
            state
                .team(TeamId(1))
                .and_then(|team| team.routines.iter().find(|item| item.id == id).cloned())
        };
        let added = routine(&state).expect("the new routine");
        assert_eq!(added.name, "Weekly review");
        assert_eq!(added.cadence, Cadence::Weekly(Weekday::Friday));
        assert!(added.enabled);
        let renamed = RoutineDraft {
            name: "Friday review".into(),
            ..draft
        };
        state
            .update_routine(TeamId(1), id, &renamed)
            .expect("the routine is there");
        assert_eq!(
            routine(&state).map(|item| item.name),
            Some("Friday review".into())
        );
        state
            .remove_routine(TeamId(1), id)
            .expect("the routine is there");
        assert_eq!(routine(&state), None);
        assert_eq!(state.remove_routine(TeamId(1), id), Err(TeamError::Missing));
    }

    #[test]
    fn a_routine_history_shows_only_the_runs_of_the_routine_it_was_opened_for() {
        let mut state = SampleTeamsSource.teams();
        state.open_routine_history(TeamId(1), RoutineId(3));
        state.set_routine_history(TeamId(1), RoutineId(4), RunsState::Failed("late".into()));
        let runs = |state: &TeamsState| state.routine_history().map(|open| open.runs.clone());
        assert_eq!(runs(&state), Some(RunsState::Loading));
        state.set_routine_history(TeamId(1), RoutineId(3), RunsState::Loaded(Vec::new()));
        assert_eq!(runs(&state), Some(RunsState::Loaded(Vec::new())));
    }

    #[test]
    fn a_store_refresh_keeps_the_open_routine_history() {
        let mut state = SampleTeamsSource.teams();
        state.open_routine_history(TeamId(1), RoutineId(3));
        let refreshed = state.refreshed(SampleTeamsSource.teams());
        assert_eq!(
            refreshed.routine_history().map(|open| open.routine),
            Some(RoutineId(3))
        );
    }

    fn new_team(name: &str, host: usize) -> NewTeam {
        NewTeam {
            name: name.into(),
            purpose: "  Ops  ".into(),
            host,
            workspaces: true,
        }
    }

    #[test]
    fn an_access_change_sets_the_team_access_and_keeps_its_refusal_for_that_team() {
        let mut state = SampleTeamsSource.teams();
        let desarrollo = TeamId(1);
        assert_eq!(
            state.team(desarrollo).map(|team| team.access),
            Some(TeamAccess::Full)
        );
        state
            .set_access(desarrollo, TeamAccess::Default)
            .expect("the team is there");
        assert_eq!(
            state.team(desarrollo).map(|team| team.access),
            Some(TeamAccess::Default)
        );
        assert_eq!(
            state.set_access(TeamId(9), TeamAccess::Full),
            Err(TeamError::Missing)
        );
        state.set_access_notice(
            desarrollo,
            Some("Only a host admin can give full access.".into()),
        );
        assert_eq!(
            state.access_notice(desarrollo),
            Some("Only a host admin can give full access.")
        );
        assert_eq!(state.access_notice(TeamId(2)), None);
        state.set_access_notice(desarrollo, None);
        assert_eq!(state.access_notice(desarrollo), None);
    }

    #[test]
    fn a_team_edit_changes_only_its_fields_and_refuses_a_name_another_team_has() {
        let mut state = SampleTeamsSource.teams();
        let ops = state
            .create_team(new_team("Ops", 0))
            .expect("the team is created");
        let dev = state
            .create_team(new_team("Dev", 0))
            .expect("the team is created");
        let taken = TeamChange {
            name: Some("ops".into()),
            ..TeamChange::default()
        };
        assert_eq!(state.change_team(dev, &taken), Err(TeamError::NameTaken));
        let before = state.team(dev).cloned().expect("the team is there");
        let edit = TeamChange {
            name: Some("Platform".into()),
            workspaces: Some(!before.workspaces),
            ..TeamChange::default()
        };
        state.change_team(dev, &edit).expect("the team is changed");
        let after = state.team(dev).expect("the team is there");
        assert_eq!(after.name, "Platform");
        assert_eq!(after.purpose, before.purpose);
        assert_eq!(after.workspaces, !before.workspaces);
        assert_eq!(state.team(ops).map(|team| team.name.as_str()), Some("Ops"));
    }

    #[test]
    fn a_removed_team_leaves_the_state_and_its_selection_and_a_refused_removal_is_kept() {
        let mut state = SampleTeamsSource.teams();
        let id = state
            .create_team(new_team("Ops", 0))
            .expect("the team is created");
        state.remove_team(id).expect("the team is removed");
        assert!(state.team(id).is_none());
        assert_eq!(state.selected(), None);
        assert_eq!(state.remove_team(id), Err(TeamError::Missing));
        assert_eq!(
            TeamsState::unavailable().remove_team(TeamId(1)),
            Err(TeamError::Unavailable)
        );
        state.set_removal_notice(TeamId(1), Some("A task is running.".into()));
        assert_eq!(state.removal_notice(TeamId(1)), Some("A task is running."));
        assert_eq!(state.removal_notice(TeamId(2)), None);
    }

    #[test]
    fn a_new_team_is_full_and_an_unconnected_state_changes_no_access() {
        let mut state = SampleTeamsSource.teams();
        let id = state
            .create_team(new_team("Ops", 0))
            .expect("the team is created");
        assert_eq!(
            state.team(id).map(|team| team.access),
            Some(TeamAccess::Full)
        );
        assert_eq!(
            TeamsState::unavailable().set_access(TeamId(1), TeamAccess::Default),
            Err(TeamError::Unavailable)
        );
    }

    #[test]
    fn a_team_needs_a_trimmed_name_up_to_the_limit_and_a_free_name_on_its_host() {
        let mut state = SampleTeamsSource.teams();
        assert_eq!(
            state.create_team(new_team("   ", 0)),
            Err(TeamError::NameRequired)
        );
        let long = "x".repeat(NAME_LIMIT + 1);
        assert_eq!(
            state.create_team(new_team(&long, 0)),
            Err(TeamError::NameTooLong)
        );
        assert_eq!(
            state.create_team(new_team("desarrollo", 1)),
            Err(TeamError::NameTaken),
            "the name is taken on VPS, case aside"
        );
        let id = state.create_team(new_team("  Ops  ", 0)).unwrap();
        let created = state.team(id).unwrap();
        assert_eq!(
            (created.name.as_str(), created.purpose.as_str()),
            ("Ops", "Ops")
        );
        assert!(created.workspaces && created.bots.is_empty());
        assert_eq!(state.selected(), Some(id));
    }

    #[test]
    fn the_first_bot_added_leads_the_team() {
        let mut state = SampleTeamsSource.teams();
        let id = state.create_team(new_team("Ops", 0)).unwrap();
        assert_eq!(state.team(id).unwrap().lead, None);
        let bot = state
            .add_bot(
                id,
                NewBot {
                    name: "Nora".into(),
                    role: String::new(),
                    kind: "codex".into(),
                    model: None,
                    effort: None,
                    character: None,
                },
            )
            .unwrap();
        let team = state.team(id).unwrap();
        assert_eq!(team.lead, Some(bot));
        assert_eq!(team.lead_name(), Some("Nora"));
        let nora = team.bots.iter().find(|b| b.id == bot).unwrap();
        assert_eq!(nora.agent, Some(Agent::Codex));
    }

    #[test]
    fn a_bot_of_a_kind_this_build_has_no_mark_for_gets_the_generic_mark() {
        let mut state = SampleTeamsSource.teams();
        let id = state.create_team(new_team("Ops", 0)).unwrap();
        let bot = state
            .add_bot(
                id,
                NewBot {
                    name: "Ada".into(),
                    role: String::new(),
                    kind: "my-own-kind".into(),
                    model: None,
                    effort: None,
                    character: None,
                },
            )
            .unwrap();
        let ada = state
            .team(id)
            .unwrap()
            .bots
            .iter()
            .find(|b| b.id == bot)
            .unwrap()
            .clone();
        assert_eq!(ada.agent, None);
    }

    #[test]
    fn deleting_a_project_removes_its_board_and_a_pick_on_it() {
        let mut state = SampleTeamsSource.teams();
        let team = TeamId(1);
        let project = ProjectId(1);
        state
            .pick_task(BoardOwner::Project(team, project), TaskId(7))
            .unwrap();
        state.delete_project(team, project).unwrap();
        assert!(state.team(team).unwrap().project(project).is_none());
        assert!(state.pick().is_none());
        assert_eq!(state.delete_project(team, project), Err(TeamError::Missing));
    }

    #[test]
    fn a_brief_is_saved_trimmed_and_a_link_can_be_set_and_cleared() {
        let mut state = SampleTeamsSource.teams();
        let (team, project) = (TeamId(1), ProjectId(1));
        state.save_brief(team, project, "  New brief  ").unwrap();
        state
            .link_project(team, project, Some("oppm".into()))
            .unwrap();
        let linked = state.team(team).unwrap().project(project).unwrap();
        assert_eq!(linked.brief, "New brief");
        assert_eq!(linked.link.as_deref(), Some("oppm"));
        state.link_project(team, project, None).unwrap();
        assert_eq!(
            state.team(team).unwrap().project(project).unwrap().link,
            None
        );
    }

    #[test]
    fn a_refresh_keeps_the_selected_team_and_the_picked_card_while_they_exist() {
        let mut state = SampleTeamsSource.teams();
        let task = state.team(TeamId(1)).unwrap().tasks[0].id;
        state.select(TeamId(1));
        state.pick_task(BoardOwner::Team(TeamId(1)), task).unwrap();
        let kept = state.refreshed(SampleTeamsSource.teams());
        assert_eq!(kept.selected(), Some(TeamId(1)));
        assert_eq!(kept.pick().map(|pick| pick.task), Some(task));
        let gone = state.refreshed(TeamsState::unavailable());
        assert_eq!(gone.selected(), None);
        assert!(gone.pick().is_none());
    }

    #[test]
    fn a_project_the_service_reads_refuses_a_link_and_keeps_none() {
        let mut state = SampleTeamsSource.teams();
        state.teams[0].projects[0].link_saved = false;
        let before = state
            .team(TeamId(1))
            .unwrap()
            .project(ProjectId(1))
            .unwrap()
            .link
            .clone();
        assert_eq!(
            state.link_project(TeamId(1), ProjectId(1), Some("oppm".into())),
            Err(TeamError::LinkNotSaved)
        );
        assert_eq!(
            state
                .team(TeamId(1))
                .unwrap()
                .project(ProjectId(1))
                .unwrap()
                .link,
            before
        );
    }

    #[test]
    fn taking_a_pick_leaves_the_board_as_it_was() {
        let mut state = SampleTeamsSource.teams();
        let before = state.clone();
        let task = state.team(TeamId(1)).unwrap().tasks[0].id;
        state.pick_task(BoardOwner::Team(TeamId(1)), task).unwrap();
        assert!(state.take_pick().is_some());
        assert!(state.pick().is_none());
        assert_eq!(state.teams(), before.teams());
    }

    #[test]
    fn nothing_changes_without_a_connected_service() {
        let mut offline = TeamsState::unavailable();
        assert_eq!(
            offline.create_team(new_team("Ops", 0)),
            Err(TeamError::Unavailable)
        );
        assert_eq!(
            offline.save_brief(TeamId(1), ProjectId(1), "x"),
            Err(TeamError::Unavailable)
        );
        assert!(offline.teams().is_empty());
    }

    #[test]
    fn a_bot_takes_a_new_name_and_job_and_refuses_a_name_another_bot_of_its_team_has() {
        let mut state = SampleTeamsSource.teams();
        let mara = BotId(1);
        let taken = BotChange {
            name: Some("Bruno".into()),
            ..BotChange::default()
        };
        assert_eq!(
            state.change_bot(TeamId(1), mara, &taken),
            Err(TeamError::BotNameTaken)
        );
        let rename = BotChange {
            name: Some("Marta".into()),
            job: Some("Leads".into()),
            ..BotChange::default()
        };
        state
            .change_bot(TeamId(1), mara, &rename)
            .expect("the bot is changed");
        let bot = state
            .team(TeamId(1))
            .and_then(|team| team.bot(mara))
            .expect("the bot is kept");
        assert_eq!((bot.name.as_str(), bot.role.as_str()), ("Marta", "Leads"));
    }

    #[test]
    fn a_new_bot_keeps_the_model_and_effort_it_was_given() {
        let mut state = SampleTeamsSource.teams();
        let id = state
            .add_bot(
                TeamId(1),
                NewBot {
                    name: "Ada".into(),
                    role: String::new(),
                    kind: "claude".into(),
                    model: Some("haiku".into()),
                    effort: None,
                    character: None,
                },
            )
            .expect("the bot is added");
        let bot = state
            .team(TeamId(1))
            .and_then(|team| team.bot(id))
            .expect("the bot is kept");
        assert_eq!(
            (bot.model.as_deref(), bot.effort.as_deref()),
            (Some("haiku"), None)
        );
    }

    #[test]
    fn a_bot_sets_its_model_and_effort_and_an_empty_change_clears_them() {
        let mut state = SampleTeamsSource.teams();
        let mara = BotId(1);
        let set = BotChange {
            model: Some("opus".into()),
            effort: Some("high".into()),
            ..BotChange::default()
        };
        state
            .change_bot(TeamId(1), mara, &set)
            .expect("the bot is changed");
        let bot = state
            .team(TeamId(1))
            .and_then(|team| team.bot(mara))
            .expect("the bot is kept");
        assert_eq!(
            (bot.model.as_deref(), bot.effort.as_deref()),
            (Some("opus"), Some("high"))
        );
        let clear = BotChange {
            model: Some(String::new()),
            effort: Some(String::new()),
            ..BotChange::default()
        };
        state
            .change_bot(TeamId(1), mara, &clear)
            .expect("the bot is changed");
        let bot = state
            .team(TeamId(1))
            .and_then(|team| team.bot(mara))
            .expect("the bot is kept");
        assert_eq!((bot.model.as_deref(), bot.effort.as_deref()), (None, None));
    }

    #[test]
    fn a_bot_with_an_open_task_is_kept_and_one_with_only_finished_tasks_is_removed() {
        let mut state = SampleTeamsSource.teams();
        let bot = state
            .add_bot(
                TeamId(1),
                NewBot {
                    name: "Lucia".into(),
                    role: "Reviews".into(),
                    kind: "claude".into(),
                    model: None,
                    effort: None,
                    character: None,
                },
            )
            .expect("the bot is added");
        let board = BoardOwner::Team(TeamId(1));
        state.tasks_mut(board).expect("the Board is there")[0].bot = Some(bot);
        assert_eq!(
            state.remove_bot(TeamId(1), bot),
            Err(TeamError::BotHasTasks)
        );
        state.tasks_mut(board).expect("the Board is there")[0].column = Column::Done;
        state
            .remove_bot(TeamId(1), bot)
            .expect("a bot with only finished tasks is removed");
        assert!(
            state
                .team(TeamId(1))
                .and_then(|team| team.bot(bot))
                .is_none()
        );
    }

    #[test]
    fn open_board_task_sets_highlight_and_clears_on_interaction_or_team_removal() {
        let mut state = SampleTeamsSource.teams();
        assert_eq!(state.highlighted_task(), None);

        state.open_board_task(TeamId(1), "task-42".into());
        assert_eq!(state.selected(), Some(TeamId(1)));
        assert_eq!(state.highlighted_task(), Some("task-42"));

        let kept = state.refreshed(SampleTeamsSource.teams());
        assert_eq!(kept.highlighted_task(), Some("task-42"));

        let dropped = state.refreshed(TeamsState::unavailable());
        assert_eq!(dropped.highlighted_task(), None);

        state
            .select_board_task(BoardOwner::Team(TeamId(1)), TaskId(1))
            .unwrap();
        assert_eq!(state.highlighted_task(), None);

        state.open_board_task(TeamId(1), "task-99".into());
        state
            .set_board_filter(TeamId(1), ProjectFilter::NoProject)
            .unwrap();
        assert_eq!(state.highlighted_task(), None);

        state.open_board_task(TeamId(1), "   ".into());
        assert_eq!(state.highlighted_task(), None);

        state.open_board_task(TeamId(1), "task-77".into());
        state.clear_highlighted_task();
        assert_eq!(state.highlighted_task(), None);
    }

    #[test]
    fn linking_unlinking_archiving_and_updating_project_details() {
        let mut state = SampleTeamsSource.teams();
        let ops = state
            .create_team(new_team("Operaciones", 1))
            .expect("second team on VPS");
        let ops_key = state.team_wire_key(ops).unwrap().to_owned();
        let pc_team = state
            .create_team(new_team("Local", 0))
            .expect("team on This PC");
        let pc_key = state.team_wire_key(pc_team).unwrap().to_owned();

        // Linking a team on another host is refused; same host succeeds.
        assert_eq!(
            state.link_project_team(TeamId(1), ProjectId(1), &pc_key),
            Err(TeamError::Missing)
        );
        state
            .link_project_team(TeamId(1), ProjectId(1), &ops_key)
            .expect("links same-host team");
        let ops_projects = state.team_projects(ops);
        assert_eq!(ops_projects.len(), 1);
        assert_eq!(ops_projects[0].0, TeamId(1));

        // Tasks on a linked project resolve through project_owner.
        assert!(
            state
                .tasks(BoardOwner::Project(ops, ProjectId(1)))
                .is_some()
        );

        // Details, archiving, and unlinking update cleanly.
        state
            .save_project_details(TeamId(1), ProjectId(1), " Onboarding v2 ", "  Ship faster ")
            .unwrap();
        state
            .set_project_archived(TeamId(1), ProjectId(1), true)
            .unwrap();
        let proj = state
            .team(TeamId(1))
            .unwrap()
            .project(ProjectId(1))
            .unwrap();
        assert_eq!(
            (proj.name.as_str(), proj.goal.as_str()),
            ("Onboarding v2", "Ship faster")
        );
        assert!(proj.archived);

        state
            .unlink_project_team(TeamId(1), ProjectId(1), &ops_key)
            .unwrap();
        assert!(state.team_projects(ops).is_empty());
    }
}
