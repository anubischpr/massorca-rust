//! The plain data of Bot Teams: teams and what each one holds, as the pages show it (screens 4).

use crate::model::shell::{Agent, HostReach};
use massorca_protocol::methods::teams::{
    BringBackReport, CodeSource, MissionStatus, MissionTaskQueueState, SwarmCharacter,
    SwarmWorkerStatus, SystemRoleKind, TeamAccess, TeamCharacter, TeamSwarmState, TeamSystemRole,
};

/// Maps a protocol `SwarmCharacter` to its `TeamCharacter` visual shape.
pub fn swarm_to_team_character(character: SwarmCharacter) -> TeamCharacter {
    match character {
        SwarmCharacter::Square => TeamCharacter::Square,
        SwarmCharacter::Circle => TeamCharacter::Circle,
        SwarmCharacter::Triangle => TeamCharacter::Triangle,
        SwarmCharacter::Hexagon => TeamCharacter::Hexagon,
        SwarmCharacter::Diamond => TeamCharacter::Diamond,
        SwarmCharacter::Blob => TeamCharacter::Blob,
        SwarmCharacter::Unknown => TeamCharacter::Unknown,
    }
}

/// Maps a `TeamCharacter` back to its protocol `SwarmCharacter`.
pub fn team_to_swarm_character(character: TeamCharacter) -> SwarmCharacter {
    match character {
        TeamCharacter::Square => SwarmCharacter::Square,
        TeamCharacter::Circle => SwarmCharacter::Circle,
        TeamCharacter::Triangle => SwarmCharacter::Triangle,
        TeamCharacter::Hexagon => SwarmCharacter::Hexagon,
        TeamCharacter::Diamond => SwarmCharacter::Diamond,
        TeamCharacter::Blob => SwarmCharacter::Blob,
        TeamCharacter::Unknown => SwarmCharacter::Unknown,
    }
}

macro_rules! ids {
    ($($(#[$doc:meta])* $name:ident),* $(,)?) => {
        $(
            $(#[$doc])*
            #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
            pub struct $name(pub u32);
        )*
    };
}

ids! {
    /// A team: its Conference room, Board, projects, routines and memory (A55).
    TeamId,
    /// A Bot Teams project inside a team, with its own brief and Board (D-WS-31).
    ProjectId,
    /// A bot of a team (D-AG-33).
    BotId,
    /// A task on a Board (D-WS-30).
    TaskId,
    /// A routine of a team (D-AG-25).
    RoutineId,
    /// A web address that starts a task in a team (D-AG-25).
    AddressId,
    /// An entry of a team's memory (D-AG-26).
    MemoryId,
    /// A file of a team folder (D-ED-13).
    FileId,
}

/// The Board's columns, left to right (D-WS-30; the titles are the BoardColumn proposal).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Column {
    Open,
    Running,
    Waiting,
    Done,
}

impl Column {
    pub const ALL: [Column; 4] = [Column::Open, Column::Running, Column::Waiting, Column::Done];

    pub fn title(self) -> &'static str {
        match self {
            Column::Open => "To do",
            Column::Running => "Running",
            Column::Waiting => "Waiting for you",
            Column::Done => "Done",
        }
    }

    /// The column to the left, if any.
    pub fn previous(self) -> Option<Column> {
        match self {
            Column::Open => None,
            Column::Running => Some(Column::Open),
            Column::Waiting => Some(Column::Running),
            Column::Done => Some(Column::Waiting),
        }
    }

    /// The column to the right, if any.
    pub fn next(self) -> Option<Column> {
        match self {
            Column::Open => Some(Column::Running),
            Column::Running => Some(Column::Waiting),
            Column::Waiting => Some(Column::Done),
            Column::Done => None,
        }
    }
}

/// Whose Board a page shows: the team's, or one of its projects' (D-WS-31).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoardOwner {
    Team(TeamId),
    Project(TeamId, ProjectId),
}

/// A card picked up and not yet dropped. The Board is untouched until the drop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pick {
    pub board: BoardOwner,
    pub task: TaskId,
    /// The column and place the card would land in if dropped now.
    pub column: Column,
    pub index: usize,
}

/// A bot of a team. Its agent gives it the icon shown on its rows (A16, A17).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bot {
    pub id: BotId,
    pub name: String,
    pub role: String,
    /// The service's id of the agent kind the bot runs on, such as `claude`.
    pub kind: String,
    /// The model the bot runs on; `None` leaves it to the bot's job.
    pub model: Option<String>,
    /// The effort the bot runs at; `None` leaves it to the bot's job.
    pub effort: Option<String>,
    /// The agent the bot runs as; `None` when the service does not say which one.
    pub agent: Option<Agent>,
    /// Why the bot's kind cannot run on its host (turned off, or not detected there); `None` when it can.
    pub kind_unavailable: Option<&'static str>,
    /// The skills the bot is given, by name, in the order chosen.
    pub skills: Vec<String>,
    /// The bot's character shape.
    pub character: TeamCharacter,
}

/// Swarm execution metadata linked to a Board task card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskSwarmInfo {
    pub mission_task_id: String,
    pub mission_id: String,
    pub role: String,
    pub read_only: bool,
    pub worker_id: Option<String>,
    pub worker_name: Option<String>,
    pub worker_character: Option<TeamCharacter>,
    pub worker_status: Option<SwarmWorkerStatus>,
    pub session_id: Option<String>,
    pub queue_state: MissionTaskQueueState,
    pub queue_position: i64,
    pub branch: Option<String>,
    pub bring_back: Option<BringBackReport>,
}

/// A task on a Board. Its card shows the column's status word, the bot and the time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub id: TaskId,
    pub title: String,
    pub column: Column,
    pub bot: Option<BotId>,
    /// The clock time of the last change, as the card shows it.
    pub time: Option<String>,
    /// The bot's host. An unreachable host shows the last known state (A10).
    pub reach: HostReach,
    /// A line the card shows after the bot, such as "Needs your reply in the Conference room".
    pub note: Option<String>,
    /// The agent session id of the task's current or last run, when one has started.
    pub session_id: Option<String>,
    /// Linked Swarm mission task metadata when created or managed by Swarm Mode.
    pub swarm: Option<TaskSwarmInfo>,
}

/// A Bot Teams project: a brief, its own Board and an optional link to a Workspaces project.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub goal: String,
    pub brief: String,
    /// Wire id of the owning team (`team_id`).
    pub owner_team_id: String,
    /// Wire ids of additional host teams linked to this project.
    pub linked_team_ids: Vec<String>,
    /// Whether this project is archived and hidden by default.
    pub archived: bool,
    /// The linked Workspaces project id (`source_project`) when backed by the service.
    pub source_project: Option<String>,
    /// The Workspaces project the Board links to (D-WS-31), by name.
    pub link: Option<String>,
    /// Whether a link can be chosen and saved here.
    pub link_saved: bool,
    /// Where the owner recorded the code (AUTO-33); `None` when no kind is recorded.
    pub code_source: Option<CodeSource>,
    pub tasks: Vec<Task>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weekday {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl Weekday {
    pub fn name(self) -> &'static str {
        match self {
            Weekday::Monday => "Monday",
            Weekday::Tuesday => "Tuesday",
            Weekday::Wednesday => "Wednesday",
            Weekday::Thursday => "Thursday",
            Weekday::Friday => "Friday",
            Weekday::Saturday => "Saturday",
            Weekday::Sunday => "Sunday",
        }
    }
}

/// When a routine runs (D-AG-34, the plain-language schedule).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cadence {
    Daily,
    Weekdays,
    Weekly(Weekday),
    /// The day of the month, from 1 to 28.
    Monthly(u8),
    /// One run on the routine's `run_date`.
    Once,
}

impl Cadence {
    /// The schedule in words, with the time: "Every Monday at 09:00".
    pub fn words(self, time: &str) -> String {
        match self {
            Cadence::Daily => format!("Every day at {time}"),
            Cadence::Weekdays => format!("Every weekday at {time}"),
            Cadence::Weekly(day) => format!("Every {} at {time}", day.name()),
            Cadence::Monthly(day) => format!("On day {day} of every month at {time}"),
            Cadence::Once => format!("Once at {time}"),
        }
    }
}

/// The last run of a routine, as its status word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunOutcome {
    Done,
    Failed,
    Running,
}

impl RunOutcome {
    pub fn word(self) -> &'static str {
        match self {
            RunOutcome::Done => "Done",
            RunOutcome::Failed => "Failed",
            RunOutcome::Running => "Running",
        }
    }
}

/// A routine: a task a bot starts on a schedule (A56). It is a simpler automation (decision 4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Routine {
    pub id: RoutineId,
    pub name: String,
    pub instruction: String,
    pub cadence: Cadence,
    /// The 24-hour time, such as "09:00".
    pub time: String,
    pub bot: Option<BotId>,
    pub host: String,
    pub enabled: bool,
    pub last_run: Option<RunOutcome>,
    /// The date, `YYYY-MM-DD`, of a once routine.
    pub run_date: Option<String>,
    /// The next run in UTC epoch milliseconds; absent while paused or once a one-time run has passed.
    pub next_run_at_ms: Option<i64>,
}

/// A web address that starts a task in the team. The address carries a token, so only its
/// masked path is ever shown (decision 7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebAddress {
    pub id: AddressId,
    pub name: String,
    pub host: String,
    pub created: String,
    pub token: String,
}

impl WebAddress {
    /// The address with its token hidden: only the host and the path prefix show (decision 7).
    pub fn masked(&self) -> String {
        format!("https://{}/hook/••••••", self.host.to_lowercase())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_web_address_never_shows_its_token() {
        let address = WebAddress {
            id: AddressId(1),
            name: "Release hook".into(),
            host: "vps".into(),
            created: "11 Nov 2026".into(),
            token: "sample-token".into(),
        };
        assert_eq!(address.masked(), "https://vps/hook/••••••");
        assert!(!address.masked().contains(&address.token));
    }

    #[test]
    fn the_board_columns_carry_the_owner_names() {
        let titles = Column::ALL.map(Column::title);
        assert_eq!(titles, ["To do", "Running", "Waiting for you", "Done"]);
    }
}

/// Which tab of the memory an entry sits under (D-AG-26).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MemoryTab {
    Bot,
    #[default]
    Team,
}

/// One thing the team remembers, with the bot that wrote it when there is one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryEntry {
    pub id: MemoryId,
    pub tab: MemoryTab,
    pub text: String,
    pub author: Option<BotId>,
    pub date: String,
}

/// A file of the team folder, or a file of a linked Workspaces project (D-ED-13).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamFile {
    pub id: FileId,
    pub path: String,
    /// The Workspaces project the file belongs to, when it is linked.
    pub linked_project: Option<String>,
}

/// A host a team can run on, with its state now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostChoice {
    pub name: String,
    pub reach: HostReach,
}

/// A team and everything it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Team {
    pub id: TeamId,
    pub name: String,
    /// The team's shape and eyes, drawn beside its name (A57, A59).
    pub character: TeamCharacter,
    pub purpose: String,
    pub host: String,
    pub reach: HostReach,
    pub bots: Vec<Bot>,
    pub lead: Option<BotId>,
    /// The permission mode the team's bots run in (decision 0072, amendment "team access").
    pub access: TeamAccess,
    /// Whether Workspaces is on in this team (D-AG-13, off by default).
    pub workspaces: bool,
    /// The team's own Board (D-WS-30).
    pub tasks: Vec<Task>,
    pub projects: Vec<Project>,
    pub routines: Vec<Routine>,
    pub addresses: Vec<WebAddress>,
    pub memory: Vec<MemoryEntry>,
    pub files: Vec<TeamFile>,
    /// Full Swarm Mode snapshot (`team.swarm_show`), when Swarm Mode is available for this team.
    pub swarm: Option<TeamSwarmState>,
}

impl Team {
    pub fn bot(&self, id: BotId) -> Option<&Bot> {
        self.bots.iter().find(|bot| bot.id == id)
    }

    pub fn project(&self, id: ProjectId) -> Option<&Project> {
        self.projects.iter().find(|project| project.id == id)
    }

    /// The lead bot's name, for the card and the Conference room header.
    pub fn lead_name(&self) -> Option<&str> {
        self.lead
            .and_then(|id| self.bot(id))
            .map(|bot| bot.name.as_str())
    }

    /// Fixed system role (`Coordinator` or `Monitor`), if Swarm state has loaded.
    pub fn system_role(&self, kind: SystemRoleKind) -> Option<&TeamSystemRole> {
        self.swarm
            .as_ref()?
            .system_roles
            .iter()
            .find(|role| role.role == kind)
    }

    /// Whether this team currently has any active or planning Swarm mission or running worker.
    pub fn has_active_swarm(&self) -> bool {
        self.swarm.as_ref().is_some_and(|swarm| {
            swarm.queue.running_count > 0
                || swarm
                    .missions
                    .iter()
                    .any(|m| matches!(m.status, MissionStatus::Planning | MissionStatus::Active))
                || swarm
                    .active_workers
                    .iter()
                    .any(|w| matches!(w.status, SwarmWorkerStatus::Running))
        })
    }

    /// Number of currently running Swarm lanes.
    pub fn swarm_running_count(&self) -> u32 {
        self.swarm
            .as_ref()
            .map_or(0, |swarm| swarm.queue.running_count)
    }

    /// Number of queued Swarm subtasks waiting for a free lane.
    pub fn swarm_queued_count(&self) -> u32 {
        self.swarm
            .as_ref()
            .map_or(0, |swarm| swarm.queue.queued_count)
    }
}
