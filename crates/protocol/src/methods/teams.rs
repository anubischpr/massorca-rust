//! Team methods: teams, their bots and projects, and the Board (capability `teams/1`, decision 0072).
//!
//! A team is selected by id or exact name. A bot or project is selected by id, or by exact name within its team.
//! Every enum here has an `Unknown` variant for values from a newer peer; fields are only ever added (0002).

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::methods::projects::ProjectKind;
use crate::methods::tasks::{CardState, Column, Task};
use crate::methods::team_room::WorkerOutcome;

/// Params: [`TeamCreateParams`]. Result: [`Team`].
pub const CREATE: &str = "team.create";
/// Params: none. Result: [`TeamList`], ordered by name.
pub const LIST: &str = "team.list";
/// Params: [`TeamRef`]. Result: [`Team`].
pub const SHOW: &str = "team.show";
/// Params: [`TeamUpdateParams`]. Result: [`Team`].
pub const UPDATE: &str = "team.update";
/// Params: [`TeamRemoveParams`]. Result: [`Team`], the removed team. Refused while a task runs unless `force`.
pub const REMOVE: &str = "team.rm";
/// Params: [`TeamRef`]. Result: [`BotList`], in creation order.
pub const BOT_LIST: &str = "team.bot_list";
/// Params: [`BotAddParams`]. Result: [`Bot`].
pub const BOT_ADD: &str = "team.bot_add";
/// Params: [`BotUpdateParams`]. Result: [`Bot`].
pub const BOT_UPDATE: &str = "team.bot_update";
/// Params: [`BotRemoveParams`]. Result: [`Bot`], the removed bot. Refused while it owns open tasks unless `unassign`.
pub const BOT_REMOVE: &str = "team.bot_rm";
/// Params: [`TeamRef`]. Result: [`TeamProjectList`], in creation order.
pub const PROJECT_LIST: &str = "team.project_list";
/// Params: [`TeamProjectAddParams`]. Result: [`TeamProject`].
pub const PROJECT_ADD: &str = "team.project_add";
/// Params: [`TeamProjectUpdateParams`]. Result: [`TeamProject`].
pub const PROJECT_UPDATE: &str = "team.project_update";
/// Params: [`TeamProjectRemoveParams`]. Result: [`TeamProject`], the removed project.
pub const PROJECT_REMOVE: &str = "team.project_rm";
/// Params: [`TeamProjectShowParams`]. Result: [`TeamProject`], the project named by id or exact name.
pub const PROJECT_SHOW: &str = "team.project_show";
/// Params: [`TeamProjectLinkParams`]. Result: [`TeamProject`], with the sibling team linked.
pub const PROJECT_LINK_TEAM: &str = "team.project_link_team";
/// Params: [`TeamProjectLinkParams`]. Result: [`TeamProject`], with the sibling team unlinked.
pub const PROJECT_UNLINK_TEAM: &str = "team.project_unlink_team";
/// Params: [`TeamProjectArchiveParams`]. Result: [`TeamProject`], archived or unarchived.
pub const PROJECT_ARCHIVE: &str = "team.project_archive";
/// Params: [`BoardParams`]. Result: [`Board`].
pub const BOARD: &str = "team.board";
/// Params: [`TeamDelegateParams`]. Result: [`TeamDelegated`]. Called by a bot's agent run (capability `team-delegate/1`).
pub const DELEGATE: &str = "team.delegate";
/// Params: [`crate::methods::tasks::TaskRef`]. Result: [`DelegationTree`], the task and the children it delegated.
pub const DELEGATION_TREE: &str = "team.delegation_tree";
/// Params: [`TeamRef`]. Result: [`DelegationList`], every delegated child of the team's tasks, oldest first.
pub const DELEGATION_LIST: &str = "team.delegation_list";
/// Params: [`TeamMemoryListParams`]. Result: [`TeamMemoryList`], newest first.
pub const MEMORY_LIST: &str = "team.memory_list";
/// Params: [`TeamMemoryAddParams`]. Result: [`TeamMemoryLine`].
pub const MEMORY_ADD: &str = "team.memory_add";
/// Params: [`TeamMemoryRemoveParams`]. Result: [`TeamMemoryLine`], the removed line.
pub const MEMORY_REMOVE: &str = "team.memory_rm";

/// Routines: a schedule that starts a bot on a task each time it is due (decision 0072 amendment).
pub const ROUTINE_LIST: &str = "team.routine_list";
pub const ROUTINE_ADD: &str = "team.routine_add";
pub const ROUTINE_UPDATE: &str = "team.routine_update";
pub const ROUTINE_REMOVE: &str = "team.routine_rm";
pub const ROUTINE_PAUSE: &str = "team.routine_pause";
pub const ROUTINE_RESUME: &str = "team.routine_resume";
pub const ROUTINE_RUNS: &str = "team.routine_runs";
/// Makes one run now without moving the schedule.
pub const ROUTINE_RUN: &str = "team.routine_run";

/// Swarm Mode methods (capability `team-swarm/1`, decision 0250).
/// Params: [`TeamRef`]. Result: [`TeamSwarmState`].
pub const SWARM_SHOW: &str = "team.swarm_show";
/// Params: [`TeamSwarmConfigUpdateParams`]. Result: [`TeamSwarmConfig`].
pub const SWARM_CONFIG_UPDATE: &str = "team.swarm_config_update";
/// Params: [`TeamRef`]. Result: [`TeamSystemRoleList`].
pub const SYSTEM_ROLE_LIST: &str = "team.system_role_list";
/// Params: [`TeamSystemRoleUpdateParams`]. Result: [`TeamSystemRole`].
pub const SYSTEM_ROLE_UPDATE: &str = "team.system_role_update";
/// Params: [`TeamMissionListParams`]. Result: [`TeamMissionList`].
pub const MISSION_LIST: &str = "team.mission_list";
/// Params: [`TeamMissionRef`]. Result: [`TeamMission`].
pub const MISSION_SHOW: &str = "team.mission_show";
/// Params: [`TeamMissionRef`]. Result: [`TeamMission`].
pub const MISSION_CANCEL: &str = "team.mission_cancel";
/// Params: [`TeamSwarmWorkerListParams`]. Result: [`TeamSwarmWorkerList`].
pub const SWARM_WORKER_LIST: &str = "team.swarm_worker_list";
/// Params: [`TeamSwarmEscalateParams`]. Result: [`TeamMission`]. Called by a bot's run to escalate to Coordinator.
pub const SWARM_ESCALATE: &str = "team.swarm_escalate";
/// Params: [`TeamSwarmBringBackParams`]. Result: [`MissionTask`]. Merges or retries bring-back of a mission task.
pub const SWARM_BRING_BACK: &str = "team.swarm_bring_back";

/// The shape a team or bot character is drawn with. Cosmetic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TeamCharacter {
    Square,
    Circle,
    #[default]
    Triangle,
    Hexagon,
    Diamond,
    #[serde(alias = "star")]
    Blob,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

impl TeamCharacter {
    /// The six character shapes in picker order.
    pub const ALL: [Self; 6] = [
        Self::Square,
        Self::Circle,
        Self::Triangle,
        Self::Hexagon,
        Self::Diamond,
        Self::Blob,
    ];

    /// The wire/store key for a known character, or `None` for [`Self::Unknown`].
    pub const fn wire_name(self) -> Option<&'static str> {
        match self {
            Self::Square => Some("square"),
            Self::Circle => Some("circle"),
            Self::Triangle => Some("triangle"),
            Self::Hexagon => Some("hexagon"),
            Self::Diamond => Some("diamond"),
            Self::Blob => Some("blob"),
            Self::Unknown => None,
        }
    }

    /// Display label for a character shape.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Square => "Square",
            Self::Circle => "Circle",
            Self::Triangle => "Triangle",
            Self::Hexagon => "Hexagon",
            Self::Diamond => "Diamond",
            Self::Blob => "Blob",
            Self::Unknown => "Unknown",
        }
    }
}

/// How a team's bots run (decision 0072, amendment "team access"; decision 0083).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TeamAccess {
    /// Bots run in their kind's bypass mode, without asking for permission. A new team's access when none is given.
    #[default]
    Full,
    /// Bots run in their kind's own default mode, which may ask for permission. Absent from older hosts.
    Default,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

/// A team: its bots, projects and Board are looked up through it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Team {
    pub id: String,
    pub name: String,
    pub purpose: String,
    pub character: TeamCharacter,
    pub access: TeamAccess,
    /// The team has a folder Workspaces can use.
    pub workspaces: bool,
    pub created_at_ms: i64,
}

/// Params of `team.create`. Unset options take the defaults: no purpose, the triangle, full access, no workspaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamCreateParams {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character: Option<TeamCharacter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<TeamAccess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspaces: Option<bool>,
}

/// Selects one team by id or name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamRef {
    pub team: String,
}

/// Params of `team.update`. Only the fields given change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamUpdateParams {
    pub team: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character: Option<TeamCharacter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<TeamAccess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspaces: Option<bool>,
}

/// Params of `team.rm`. `force` removes a team whose task is running; its agent sessions stay with the agents domain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamRemoveParams {
    pub team: String,
    #[serde(default)]
    pub force: bool,
}

/// Result of `team.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamList {
    pub teams: Vec<Team>,
}

/// Result of `team.bot_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotList {
    pub bots: Vec<Bot>,
}

/// Result of `team.project_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamProjectList {
    pub projects: Vec<TeamProject>,
}

/// A bot of a team. At most one bot per team is the lead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bot {
    pub id: String,
    pub team_id: String,
    pub name: String,
    pub job: String,
    /// The agent kind the bot runs as, such as `claude`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub lead: bool,
    pub created_at_ms: i64,
    /// The skills the bot is given, by name, in the order chosen. Absent from older hosts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    /// The bot's character shape. Absent from older hosts.
    #[serde(default)]
    pub character: TeamCharacter,
}

/// The most skills one bot keeps.
pub const MAX_BOT_SKILLS: usize = 50;

/// Params of `team.bot_add`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotAddParams {
    pub team: String,
    pub name: String,
    pub job: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default)]
    pub lead: bool,
    /// Skill names, at most [`MAX_BOT_SKILLS`]; blanks and repeats are dropped. An older host ignores them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    /// Character shape for the bot. Unset picks a deterministic default for the team.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character: Option<TeamCharacter>,
}

/// Params of `team.bot_update`. Only the fields given change; an empty `model` or `effort` clears it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotUpdateParams {
    pub team: String,
    pub bot: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// `true` makes the bot the lead, which is refused while another bot leads; `false` clears the lead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<bool>,
    /// Replaces the bot's skills; an empty list clears them. An older host ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
    /// Changes the bot's character shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character: Option<TeamCharacter>,
}

/// Params of `team.bot_rm`. `unassign` removes a bot that owns open tasks, which then have no bot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotRemoveParams {
    pub team: String,
    pub bot: String,
    #[serde(default)]
    pub unassign: bool,
}

/// A project of a team, with its own Board and Brief, and the Workspaces project its code comes from when linked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamProject {
    pub id: String,
    pub team_id: String,
    /// Owning team id (same as `team_id`). Absent from older hosts.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub owner_team_id: String,
    /// Additional teams linked to this project (excluding the owner). Absent from older hosts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked_team_ids: Vec<String>,
    /// Whether the project is archived. Absent/false from older hosts.
    #[serde(default, skip_serializing_if = "is_false")]
    pub archived: bool,
    pub name: String,
    pub goal: String,
    pub brief: String,
    pub created_at_ms: i64,
    /// The Workspaces project the code comes from, by id. Unset when no project is linked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_project: Option<String>,
    /// The name of the linked project. Unset when the link is absent or the project is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_project_name: Option<String>,
    /// Whether the linked project is a git repository or a folder. Unset like `source_project_name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_kind: Option<ProjectKind>,
    /// Where the owner said the code is (pv96): recorded only, nothing is cloned or created. Absent from older hosts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_source: Option<CodeSource>,
}

/// Where a team project's code is, as the owner recorded it (pv96). Recording it clones or creates nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeSource {
    /// An existing repository.
    ExistingRepository,
    /// A new folder with git.
    NewFolderWithGit,
    /// No code source. In `team.project_update` it clears the recorded one, which needs no Workspaces.
    None,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

impl CodeSource {
    /// The words pv96 shows for it.
    pub const fn label(self) -> &'static str {
        match self {
            Self::ExistingRepository => "Existing repository",
            Self::NewFolderWithGit => "New folder with git",
            Self::None => "None",
            Self::Unknown => "Unknown",
        }
    }
}

/// Params of `team.project_add`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamProjectAddParams {
    pub team: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<String>,
    /// A Workspaces project (id, exact name or path) the code comes from; the team must have Workspaces on, or the call
    /// fails with `team.workspaces_off`. Unset or blank links none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_project: Option<String>,
    /// Where the code is, recorded only; the team must have Workspaces on (`team.workspaces_off`). Unset records none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_source: Option<CodeSource>,
}

/// Params of `team.project_update`. Only the fields given change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamProjectUpdateParams {
    pub team: String,
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<String>,
    /// The Workspaces project (id, exact name or path) the code comes from; linking needs the team's Workspaces on
    /// (`team.workspaces_off`). An empty value clears the link, which a team with Workspaces off may still do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_project: Option<String>,
    /// Where the code is, recorded only; the team must have Workspaces on (`team.workspaces_off`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_source: Option<CodeSource>,
}

/// Params of `team.project_link_team` and `team.project_unlink_team`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamProjectLinkParams {
    pub team: String,
    pub project: String,
    pub target_team: String,
}

/// Params of `team.project_archive`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamProjectArchiveParams {
    pub team: String,
    pub project: String,
    pub archived: bool,
}

/// Params of `team.project_rm`. The project's tasks stay on the team's Board without a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamProjectRemoveParams {
    pub team: String,
    pub project: String,
}

/// Params of `team.project_show`: one project of a team, named by id, then exact name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamProjectShowParams {
    pub team: String,
    pub project: String,
}

/// Params of `team.board`: the team's Board, or only one project's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardParams {
    pub team: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

/// A team's Board: the four columns, in order, each with its cards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Board {
    pub team_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub columns: Vec<BoardColumn>,
}

/// One column of a Board and its cards, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardColumn {
    pub column: Column,
    pub cards: Vec<BoardCard>,
}

/// One task as a Board card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardCard {
    /// The task id.
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    /// The bot's name, for display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    pub state: CardState,
    /// The state is the last one the agent reported, because its terminal cannot be reached.
    #[serde(default, skip_serializing_if = "is_false")]
    pub last_known: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The protocol code of `error`, such as `agent.not_installed` or `bot.busy`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// The agent session id of the task's current or last run, when one has started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// The workspace the last start ran in: the task's own worktree, a linked folder, or the team folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// The branch of the task's own worktree, where its result is; set only for a linked git project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// When the task last changed, Unix milliseconds.
    pub at_ms: i64,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Where a memory line came from: a bot during a task, or the owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemorySource {
    Task,
    Person,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

/// A line of a team's memory, in the team scope or in one bot's. Lists are newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamMemoryLine {
    pub id: String,
    pub team_id: String,
    /// The bot whose scope the line is in; absent for the team scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    /// At most 500 characters.
    pub text: String,
    pub source: MemorySource,
    /// The task that wrote a `task` line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub created_at_ms: i64,
}

/// Params of `team.memory_list`. Without `bot`, the lines of the whole team; with it, only that bot's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamMemoryListParams {
    pub team: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
}

/// Result of `team.memory_list`, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamMemoryList {
    pub lines: Vec<TeamMemoryLine>,
}

/// Params of `team.memory_add`. A `task` makes the line a task line; without it, the owner wrote the line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamMemoryAddParams {
    pub team: String,
    /// The bot whose scope the line joins: id, or exact name within the team. The team scope when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    pub text: String,
    /// The team's task that wrote the line: its id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
}

/// Params of `team.memory_rm`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamMemoryRemoveParams {
    pub team: String,
    /// The line's id.
    pub line: String,
}

/// How often a routine runs. A value this build does not know decodes as `Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutineCadence {
    Daily,
    Weekly,
    Monthly,
    Once,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

/// The day a weekly routine runs. A value this build does not know decodes as `Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutineWeekday {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

/// A routine of a team: a schedule that starts its bot on a task each time it is due. The zone decides which wall-clock
/// time the schedule means; the instants are UTC epoch milliseconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Routine {
    pub id: String,
    pub team_id: String,
    /// The bot the runs' tasks are for; absent once that bot is removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    pub name: String,
    pub prompt: String,
    pub cadence: RoutineCadence,
    /// Wall-clock `HH:MM`, 24-hour.
    pub time: String,
    /// The day a weekly routine runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekday: Option<RoutineWeekday>,
    /// The day of the month, 1 to 28, of a monthly routine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub month_day: Option<u8>,
    /// `YYYY-MM-DD`, the date of a once routine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_date: Option<String>,
    /// An IANA zone name; absent means the host's zone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    /// For a routine without `zone`, the zone its runs use on the host: the host zone's name, or `UTC` when the host's
    /// zone cannot be read. Absent from older hosts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone_used: Option<String>,
    /// A paused routine has no next run; resuming schedules the next one from then, so no missed run is made up.
    pub paused: bool,
    /// Whether its scheduled runs receive vault secrets: the host-admin status of the caller that last added or updated it.
    pub starts_as_admin: bool,
    /// The next run; absent while paused or once the one-time routine has run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at_ms: Option<i64>,
    pub created_at_ms: i64,
}

/// Params of `team.routine_add`. A weekday, month day or date is kept only when its cadence uses it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineAddParams {
    pub team: String,
    /// The bot the runs' tasks are for: id, or exact name within the team.
    pub bot: String,
    pub name: String,
    pub prompt: String,
    pub cadence: RoutineCadence,
    pub time: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekday: Option<RoutineWeekday>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub month_day: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_date: Option<String>,
    /// An IANA zone name. Unset or blank means the host's zone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
}

/// Params of `team.routine_update`. Only the fields given change; an empty `zone` clears it to the host's zone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineUpdateParams {
    pub team: String,
    pub routine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cadence: Option<RoutineCadence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekday: Option<RoutineWeekday>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub month_day: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
}

/// Selects one routine of a team by id or exact name: `team.routine_rm`, `team.routine_pause`, `team.routine_resume` and
/// `team.routine_run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineRef {
    pub team: String,
    pub routine: String,
}

/// Params of `team.routine_runs`. The newest `limit` runs, 50 when unset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineRunsParams {
    pub team: String,
    pub routine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// Result of `team.routine_list`, in creation order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineList {
    pub routines: Vec<Routine>,
}

/// One run of a routine: an occurrence it claimed, or a run made now. Its task is absent when none was made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineRun {
    pub id: String,
    pub routine_id: String,
    /// The occurrence the run stands for.
    pub scheduled_for_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// Why the run or its task did not start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The protocol code of `error`, such as `bot.not_found` or `team.routine_run_interrupted`. Absent from older hosts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    pub created_at_ms: i64,
}

/// Result of `team.routine_runs`, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineRunList {
    pub runs: Vec<RoutineRun>,
}

/// Params of `team.delegate` (decision 0128). The run names its own `session` and `agent_token`; the caller is that run's
/// bot, and the task the run works on is the parent the child links to. `text` is never logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamDelegateParams {
    /// The teammate that takes the child: id or exact name in the team it goes to. Absent: picked by competence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    pub text: String,
    /// The team the child task is filed in, by id or exact name. Absent: the caller's own team.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<String>,
    /// The child only reads: it runs in its parent's workspace instead of a workspace of its own.
    #[serde(default, skip_serializing_if = "is_false")]
    pub read_only: bool,
    /// The delegating run's session (`MASSORCA_AGENT_SESSION`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The run token of `session` (`MASSORCA_AGENT_TOKEN`). `Debug` never prints it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_token: Option<String>,
    /// A key for this call: a repeat from the same parent task returns the child the first call made (decision 0128).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// Pick the teammate bot automatically from its kind's cached `usage/1` quota headroom (`auto-route/1`, decision
    /// 0247). Cannot be combined with `bot`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto: bool,
}

impl fmt::Debug for TeamDelegateParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TeamDelegateParams")
            .field("bot", &self.bot)
            .field("text", &"[redacted]")
            .field("team", &self.team)
            .field("read_only", &self.read_only)
            .field("auto", &self.auto)
            .field("request_id", &self.request_id)
            .field("session", &self.session)
            .field(
                "agent_token",
                &self.agent_token.as_ref().map(|_| "[redacted]"),
            )
            .finish()
    }
}

/// Result of `team.delegate`: the child task, started when its bot could start.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TeamDelegated {
    pub task: Task,
    /// The task the child is linked to: the one the delegating run works on.
    pub parent: String,
    /// `true` when competence or auto-routing picked the bot because `bot` was absent.
    pub picked: bool,
    /// Automatic routing decision metadata when `auto: true` was used (`auto-route/1`, decision 0247).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing: Option<super::agents::AutoRouteDecision>,
}

/// Result of `team.delegation_tree`: a task and the children it delegated, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegationTree {
    pub task: Task,
    pub children: Vec<DelegationChild>,
}

/// Result of `team.delegation_list`: every delegated child of a team's tasks, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegationList {
    pub links: Vec<DelegationLink>,
}

/// One delegated child and the task that delegated it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegationLink {
    /// The delegating task's id.
    pub parent: String,
    pub read_only: bool,
    pub child: Task,
    /// The child's last report to its parent (decision 0129); absent from older hosts.
    #[serde(default, skip_serializing_if = "ChildReport::is_empty")]
    pub report: ChildReport,
}

/// One child in a delegation tree. Its status is the task's own: its column and outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegationChild {
    pub task: Task,
    /// The child only read in its parent's workspace.
    pub read_only: bool,
    /// The child's last report to its parent (decision 0129); absent from older hosts.
    #[serde(default, skip_serializing_if = "ChildReport::is_empty")]
    pub report: ChildReport,
}

/// What a delegated child last told its parent (decision 0129): the subject of its latest `status` message, and the
/// outcome of its `worker_done`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<WorkerOutcome>,
}

impl ChildReport {
    pub fn is_empty(&self) -> bool {
        self.status.is_none() && self.outcome.is_none()
    }
}

/// The 6 Electron character keys used for Swarm system roles and ephemeral dynamic workers (decision 0250).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SwarmCharacter {
    Square,
    Circle,
    #[default]
    Triangle,
    Hexagon,
    Diamond,
    #[serde(alias = "star")]
    Blob,
    #[serde(other)]
    Unknown,
}

impl SwarmCharacter {
    /// All six canonical wire keys in display order.
    pub const ALL: [SwarmCharacter; 6] = [
        Self::Square,
        Self::Circle,
        Self::Triangle,
        Self::Hexagon,
        Self::Diamond,
        Self::Blob,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Square => "square",
            Self::Circle => "circle",
            Self::Triangle => "triangle",
            Self::Hexagon => "hexagon",
            Self::Diamond => "diamond",
            Self::Blob => "blob",
            Self::Unknown => "unknown",
        }
    }
}

/// Fixed non-deletable system role kinds on every team (decision 0250).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemRoleKind {
    Coordinator,
    Monitor,
    #[serde(other)]
    Unknown,
}

impl SystemRoleKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Coordinator => "coordinator",
            Self::Monitor => "monitor",
            Self::Unknown => "unknown",
        }
    }
}

/// Lifecycle state of the lightweight Monitor agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MonitorState {
    #[default]
    Sleeping,
    Awake,
    #[serde(other)]
    Unknown,
}

/// Lifecycle state of a Swarm mission / work group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissionStatus {
    Planning,
    Active,
    Completed,
    Failed,
    Cancelled,
    #[serde(other)]
    Unknown,
}

/// Lane queue state of one mission subtask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissionTaskQueueState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
    #[serde(other)]
    Unknown,
}

/// Lifecycle state of an ephemeral dynamic worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwarmWorkerStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Archived,
    #[serde(other)]
    Unknown,
}

/// Outcome of merging an isolated writer worktree back into its base checkout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BringBackStatus {
    Pending,
    Merged,
    Conflict,
    Skipped,
    Failed,
    #[serde(other)]
    Unknown,
}

/// Who sent a Swarm message in the Conference Room.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwarmSenderKind {
    Coordinator,
    Monitor,
    Worker,
    #[serde(other)]
    Unknown,
}

/// Result of a `bring-back` merge check on a writer worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BringBackReport {
    pub status: BringBackStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
}

/// Per-team Swarm configuration (concurrency cap, default 5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamSwarmConfig {
    pub team_id: String,
    pub max_concurrent_workers: u32,
    pub updated_at_ms: i64,
}

/// Params of `team.swarm_config_update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamSwarmConfigUpdateParams {
    pub team: String,
    pub max_concurrent_workers: u32,
}

/// A fixed non-deletable system role (`Coordinator` or `Monitor`) on a team.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamSystemRole {
    pub id: String,
    pub team_id: String,
    pub role: SystemRoleKind,
    pub character: SwarmCharacter,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub enabled: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Result of `team.system_role_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamSystemRoleList {
    pub roles: Vec<TeamSystemRole>,
}

/// Params of `team.system_role_update`. Empty `model` or `effort` clears it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamSystemRoleUpdateParams {
    pub team: String,
    pub role: SystemRoleKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character: Option<SwarmCharacter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// An ephemeral dynamic worker spawned for one Swarm mission without polluting the permanent user roster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmWorker {
    pub id: String,
    pub team_id: String,
    pub mission_id: String,
    pub name: String,
    pub role: String,
    pub brief: String,
    pub character: SwarmCharacter,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub read_only: bool,
    pub status: SwarmWorkerStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bring_back: Option<BringBackReport>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at_ms: Option<i64>,
}

/// One subtask inside a Swarm mission / work group, queued or running in a lane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissionTask {
    pub id: String,
    pub mission_id: String,
    pub team_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_character: Option<SwarmCharacter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub role: String,
    pub brief: String,
    pub read_only: bool,
    pub queue_state: MissionTaskQueueState,
    pub queue_position: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bring_back: Option<BringBackReport>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// A Swarm mission / work group launched by Coordinator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamMission {
    pub id: String,
    pub team_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_message_id: Option<String>,
    pub title: String,
    pub goal: String,
    pub status: MissionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_session_id: Option<String>,
    pub monitor_state: MonitorState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor_last_check_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<MissionTask>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workers: Vec<SwarmWorker>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at_ms: Option<i64>,
}

/// Lane queue snapshot for a team: capacity, active lanes, and overflow queued work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamLaneQueue {
    pub capacity: u32,
    pub running_count: u32,
    pub queued_count: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub running: Vec<MissionTask>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued: Vec<MissionTask>,
}

/// Swarm sender attribution for a Conference Room line posted by Coordinator, Monitor, or an ephemeral worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamRoomSwarmSender {
    pub message_id: String,
    pub kind: SwarmSenderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_id: Option<String>,
    pub name: String,
    pub character: SwarmCharacter,
}

/// Full Swarm snapshot for a team (`team.swarm_show`), designed for direct UI rendering in PR 3.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamSwarmState {
    pub team_id: String,
    pub config: TeamSwarmConfig,
    pub system_roles: Vec<TeamSystemRole>,
    pub monitor_state: MonitorState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missions: Vec<TeamMission>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_workers: Vec<SwarmWorker>,
    pub queue: TeamLaneQueue,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub room_senders: Vec<TeamRoomSwarmSender>,
}

/// Params of `team.mission_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamMissionListParams {
    pub team: String,
    #[serde(default)]
    pub include_closed: bool,
}

/// Result of `team.mission_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamMissionList {
    pub missions: Vec<TeamMission>,
}

/// Selects a Swarm mission by id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamMissionRef {
    pub mission: String,
}

/// Params of `team.swarm_worker_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamSwarmWorkerListParams {
    pub team: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission: Option<String>,
    #[serde(default)]
    pub include_archived: bool,
}

/// Result of `team.swarm_worker_list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamSwarmWorkerList {
    pub workers: Vec<SwarmWorker>,
}

/// Params of `team.swarm_escalate`: a bot run escalates its work to Coordinator for Swarm decomposition.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamSwarmEscalateParams {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

impl fmt::Debug for TeamSwarmEscalateParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TeamSwarmEscalateParams")
            .field("text", &"[redacted]")
            .field("session", &self.session)
            .field(
                "agent_token",
                &self.agent_token.as_ref().map(|_| "[redacted]"),
            )
            .field("request_id", &self.request_id)
            .finish()
    }
}

/// Params of `team.swarm_bring_back`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamSwarmBringBackParams {
    pub mission_task: String,
}
