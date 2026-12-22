//! What the service reported, and the reducer that folds it into one state (decision 0028).
//! The store changes only through these updates, never optimistically.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use massorca_client::{ClientError, HostRecord};
use massorca_protocol::codes;
use massorca_protocol::methods::agents::{
    AccountSummary, AgentKind, AgentModels, AgentQueueList, AgentSession, QueuedPrompt,
};
use massorca_protocol::methods::chat::{ChatEvent, ChatHistoryPage};
use massorca_protocol::methods::config::{ConfigValue, DEFAULT_OWNER};
use massorca_protocol::methods::devices::{DeviceInfo, NetworkStatus};
use massorca_protocol::methods::extensions::{
    ExtensionItem, ExtensionSettingValue, ExtensionSettings,
};
use massorca_protocol::methods::git::log::GitLog;
use massorca_protocol::methods::git::status::GitStatus;
use massorca_protocol::methods::projects::{Project, ProjectComponentOverride};
use massorca_protocol::methods::secrets::{SecretEntry, SecretRequest, SecretStatus};
use massorca_protocol::methods::service::GitStatus as ServiceGitStatus;
use massorca_protocol::methods::terminals::Terminal;
use massorca_protocol::methods::workspaces::Workspace;

use super::agent_chat::KindChat;
use super::connection::ConnectionState;
use super::extensions::{ExtensionsRead, HostMarketplaceRead};
use super::host_sessions::{HostSessions, HostSessionsRead};
use super::refusal::Refusal;
use super::skills::{PlacementAnswer, PlacementOutcome, SkillsRead};
use super::team_room::{TeamRoomRead, TeamRooms, keep_newest};
use super::team_swarm::{TeamSwarmRead, TeamSwarms, keep_newest as keep_newest_swarm};
use super::teams::{TeamIds, TeamRecord, TeamsRead};
use crate::model::agent_models::with_listed_models;
use crate::model::chat_transcript::ChatTranscript;

/// One change the bridge sends to the UI thread.
// No `Eq`: the usage readings hold `f64` percentages, which the protocol types derive only `PartialEq` for.
#[derive(Clone, Debug, PartialEq)]
pub enum StoreUpdate {
    Connection(ConnectionState),
    /// A run of the automation with this id was recorded, started or ended (`automation.changed`, decision 0125).
    AutomationChanged(String),
    /// Every project and workspace, after a connect or an overflow. Replaces what was held.
    Resync {
        projects: Vec<Project>,
        workspaces: Vec<Workspace>,
    },
    ProjectChanged(Project),
    ProjectGone(String),
    /// Per-project Marketplace component overrides listed for one project.
    ProjectComponentOverrides {
        project_id: String,
        overrides: Vec<ProjectComponentOverride>,
    },
    /// One per-project Marketplace component override set or updated.
    ProjectComponentOverrideUpdated(ProjectComponentOverride),
    WorkspaceChanged(Workspace),
    WorkspaceGone(String),
    /// Every terminal the service lists, after a connect. Replaces what was held.
    TerminalsResync(Vec<Terminal>),
    /// A terminal the service created, killed or reported; keyed by its id.
    TerminalChanged(Terminal),
    TerminalGone(String),
    /// Every agent session the service lists, after a connect. Replaces what was held.
    AgentsResync(Vec<AgentSession>),
    /// An agent session the service started or changed; keyed by its id.
    AgentChanged(Box<AgentSession>),
    /// An agent session the service forgot.
    AgentGone(String),
    /// The agent kind chosen when this app created a workspace; kept until the workspace has a session (A97).
    WorkspaceKindChosen {
        workspace: String,
        kind: String,
    },
    /// Every agent kind the service declares, after a connect. Replaces what was held.
    AgentKindsResync(Vec<AgentKind>),
    /// One kind's model listing, as `agent.models` answered it for the kind's active account (decision 0166).
    AgentModelsRead {
        kind: String,
        listing: AgentModels,
    },
    /// A kind's model listing is being read: a kind that lists on demand shows it as in progress until it answers.
    AgentModelsReading {
        kind: String,
    },
    /// A kind's model listing could not be read. Its last listing stays as it was.
    AgentModelsReadFailed {
        kind: String,
    },
    /// Every session's prompt queue after a connect, or `None` when the service offers no queue. Replaces what was held.
    AgentQueuesResync(Option<Vec<AgentQueueList>>),
    /// One session's prompt queue as the service lists it now.
    AgentQueueChanged(AgentQueueList),
    /// Whether the service offers seen state (`agent-seen/1`), read on each connect.
    AgentSeenOffered(bool),
    /// Whether the service offers starting a session with no workspace (`agent-no-project/1`), read on each connect.
    AgentNoProjectOffered(bool),
    /// Whether the service offers import source detection (`agent-import-detect/1`), read on each connect.
    AgentImportDetectOffered(bool),
    AutomationDestinationsOffered(bool),
    AutomationLaunchOffered(bool),
    /// Whether the service offers a model and an effort on `agent.start` (`agent-options/1`), read on each connect.
    AgentOptionsOffered(bool),
    /// Whether the service offers chat sessions (`agent-chat/1`), read on each connect.
    AgentChatOffered(bool),
    /// Whether the service offers a fast speed on `agent.start` (`agent-fast/1`), read on each connect.
    AgentFastOffered(bool),
    /// Whether the service changes a session's model, effort and fast mode while it runs (`agent-options-live/1`).
    AgentOptionsLiveOffered(bool),
    /// Whether the service keeps an agent kind's launch settings (`agent-settings/1`), read on each connect.
    AgentSettingsOffered(bool),
    /// Whether the service keeps per-package extension settings (`extension-settings/1`), read on each connect.
    ExtensionSettingsOffered(bool),
    /// Whether the service makes a taken workspace name unique itself (`workspace-unique-name/1`), read on each connect.
    WorkspaceUniqueNameOffered(bool),
    /// Whether the service renames a name it chose (`workspace-rename/1`), read on each connect.
    WorkspaceRenameOffered(bool),
    /// Whether the service registers a project's own checkout as a workspace (`workspace-in-place/1`), read on each connect.
    WorkspaceInPlaceOffered(bool),
    /// Whether the service lists a project's local branches without a workspace (`git-project-branches/1`), read on each connect.
    GitProjectBranchesOffered(bool),
    /// Whether the service turns a folder project into a git project (`project-init-git/1`), read on each connect.
    ProjectInitGitOffered(bool),
    /// Whether the service offers `history.list` and `history.show` (`history/1`), read on each connect.
    HistoryOffered(bool),
    /// Whether the service offers `history.import` (`history-import/1`), read on each connect.
    HistoryImportOffered(bool),
    /// Whether the service offers `file.list` (`files/1`), read on each connect.
    FilesOffered(bool),
    /// Whether the service offers `file.search` (`file-search/1`), read on each connect.
    FileSearchOffered(bool),
    /// Whether the service reports usage (`usage/1`), read on each connect.
    UsageOffered(bool),
    /// The usage readings the service holds for this computer, read again after a change; replaces what was held.
    UsageResync(massorca_protocol::methods::usage::UsageList),
    /// The readings a `usage.refresh` answered: only the rows it selected, merged into the list held, never replacing it (A104).
    UsageRefreshed(massorca_protocol::methods::usage::UsageList),
    /// The developer tools the service reports for this computer, read on connect and after a refresh (`service.tools`).
    ToolsResync(massorca_protocol::methods::service::ToolList),
    /// Whether the service offers git sync (`git/1`): the Source control panel's Fetch, Pull and Push.
    GitSyncOffered(bool),
    /// Whether the service offers `projects/1`: Remove project and the project's base branch.
    ProjectEditsOffered(bool),
    /// Whether the service offers `agent-archive/1` on `agent.forget`, read on each connect.
    AgentArchiveOffered(bool),
    /// Whether the service offers `workspace-archive/1` (decision 0187), read on each connect.
    WorkspaceArchiveOffered(bool),
    /// Whether the service offers `workspace-pin/1` (decision 0187), read on each connect.
    WorkspacePinOffered(bool),
    /// Whether the service offers host program updates (`extensions-programs/1`, decision 0151).
    ProgramUpdateOffered(bool),
    /// Whether the service offers CLI program update checks (`extensions-program-updates/1`, decision 0265).
    ProgramUpdatesOffered(bool),
    /// Whether the service offers host program reinstalls (`extensions-reinstall/1`, decision 0155).
    ProgramReinstallOffered(bool),
    /// Whether the service offers automatic quota-headroom routing on delegation (`auto-route/1`, decision 0247).
    AutoRouteOffered(bool),
    /// Whether the service offers Bot Teams Swarm Mode (`team-swarm/1`, decision 0250).
    TeamSwarmOffered(bool),
    /// Whether the service offers Workspace `/massorca:swarm` (`workspace-swarm/1`).
    WorkspaceSwarmOffered(bool),
    /// Whether the service offers Teamwork Mode (`teamwork/1`).
    TeamworkOffered(bool),
    /// Each agent kind's chat support as `agent.kinds` lists it, by kind id, after a connect. Replaces what was held.
    AgentKindChatResync(BTreeMap<String, KindChat>),
    /// What the git watch and the git calls learned about one workspace.
    Git(GitUpdate),
    /// What a Bot Teams read answered: every team with its Board, or why none could be listed.
    Teams(TeamsRead),
    /// What a read of one team's Conference room answered; the newest answer per team is kept.
    TeamRoom(TeamRoomRead),
    /// What a read of one team's Swarm Mode state answered; the newest answer per team is kept.
    TeamSwarm(TeamSwarmRead),
    /// One coordinator session's Workspace `/massorca:swarm` snapshot, or `None` when none exists.
    WorkspaceSwarmRead {
        coordinator_session_id: String,
        swarm: Option<massorca_protocol::methods::workspace_swarm::WorkspaceSwarmSnapshot>,
    },
    /// Every Teamwork Run snapshot loaded on connect or full refresh.
    TeamworkRunsResync(Vec<super::teamwork::TeamworkSnapshot>),
    /// One Teamwork Run snapshot refreshed after `orchestration.changed` or a mutation.
    TeamworkSnapshotRead {
        run_id: String,
        snapshot: Option<super::teamwork::TeamworkSnapshot>,
    },
    /// What the extension reads learned: the installed packages and the catalogue, each replaced as a whole.
    Extensions(ExtensionsRead),
    /// One installed extension package's settings, read or updated via `extension-settings/1`.
    ExtensionSettings(ExtensionSettings),
    /// One setting of an installed extension package updated via `extensions.settings.set`.
    ExtensionSettingChanged {
        id: String,
        value: ExtensionSettingValue,
    },
    /// What a paired host's Marketplace reads answered; the newest answer per host is kept.
    HostMarketplace(HostMarketplaceRead),
    /// What a discovery of skills answered, for This computer or a paired host; the newest answer per host is kept.
    Skills(SkillsRead),
    SkillPlacement(PlacementAnswer),
    /// Every setting the service declares with its value, after a connect. Replaces what was held.
    ConfigResync(Vec<ConfigValue>),
    /// One setting the service changed or stored, read again by its owner and key.
    ConfigChanged(ConfigValue),
    /// The hosts this computer paired with, after a refresh or a change. Replaces what was held.
    HostsResync(Vec<HostRecord>),
    /// What one check of a paired host learned about its agent sessions; `None` answers mean it was not reached.
    HostSessions(HostSessionsRead),
    /// What a probe or a call learned about one paired host's connection.
    HostLinkChanged {
        name: String,
        link: HostLink,
    },
    /// What one paired host reported about its Git on connect (`service.info`).
    HostGit {
        name: String,
        result: Result<Option<ServiceGitStatus>, Refusal>,
    },
    /// The devices paired with this computer's service, after a list or a revoke.
    Devices(Result<Vec<DeviceInfo>, Refusal>),
    /// The listeners and counts of this computer's service, after a read.
    Network(Result<NetworkStatus, Refusal>),
    /// This computer's service's Git, read on each connect; `Ok(None)` from a service that predates the report.
    ServiceGit(Result<Option<ServiceGitStatus>, Refusal>),
    /// What the vault reads learned; each part replaces what it names.
    Secrets(SecretsUpdate),
    /// One kind's accounts, or why they could not be listed. Replaces what was held for that kind.
    Accounts {
        kind: String,
        result: Result<Vec<AccountSummary>, Refusal>,
    },
    /// One event of a followed chat session's stream (decision 0101, D4).
    Chat {
        session: String,
        event: ChatEvent,
    },
    /// A page of older items the service sent for a followed chat session.
    ChatHistory {
        session: String,
        page: ChatHistoryPage,
    },
    /// The session's transcript is no longer followed; the store drops what it held.
    ChatClosed(String),
    /// The service refused the session's stream (it is not a chat, or it is gone).
    ChatRefused {
        session: String,
        refusal: Refusal,
    },
}

/// How a paired host's connection stands, as the last probe or call found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostLink {
    /// Not checked yet, or a check is running.
    Checking,
    Connected {
        server: String,
        version: String,
    },
    /// Not reachable; the sentence says why.
    Unreachable(String),
    /// Out of contact and retried by itself: attempt `attempt` runs at `retry_at`. The host may still be running.
    Reconnecting {
        reason: String,
        attempt: u32,
        retry_at: Instant,
    },
    /// The host no longer accepts this computer's device: pair again.
    SignInNeeded(String),
    /// The host speaks another protocol version than this app.
    UpdateNeeded(String),
    /// Any other failure, with its sentence.
    Failed(String),
}

impl HostLink {
    /// The state a failed connection to a host leaves it in, with the service's own sentence for it.
    pub fn from_error(error: &ClientError) -> Self {
        let refusal = Refusal::from(error);
        let message = refusal.sentence();
        match refusal.code() {
            _ if matches!(refusal, Refusal::Unavailable { .. }) => Self::Unreachable(message),
            Some(code) if code.starts_with("auth.") => Self::SignInNeeded(message),
            Some(codes::PROTOCOL_UNSUPPORTED_VERSION) => Self::UpdateNeeded(message),
            _ => Self::Failed(message),
        }
    }
}

/// One paired host: its record, how its connection stands, when it last answered in this run, and its reported Git.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostEntry {
    pub record: HostRecord,
    pub link: HostLink,
    pub last_connected: Option<Instant>,
    pub git: Option<Result<Option<ServiceGitStatus>, Refusal>>,
}

/// One answer of the vault reads. Names and times only: no answer carries a secret's value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretsUpdate {
    /// The key's state and the count of owned secrets, or why they could not be read.
    Status(Result<SecretStatus, Refusal>),
    /// Every name in every scope, owned and linked, or why they could not be read.
    List(Result<Vec<SecretEntry>, Refusal>),
    /// The requests still pending, or why they could not be read. Names, reasons and times only.
    Requests(Result<Vec<SecretRequest>, Refusal>),
}

/// One answer about a workspace's git state (decisions 0010 and 0012). Each update replaces the part
/// it names, so the latest answer wins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitUpdate {
    /// The status, or why it could not be read (`git.not_a_repository` for a folder workspace).
    Status {
        workspace: String,
        result: Result<GitStatus, Refusal>,
    },
    /// The first page of history.
    Log {
        workspace: String,
        result: Result<GitLog, Refusal>,
    },
    /// Whether working-tree edits are observed; `Some` carries why they are not.
    Watch {
        workspace: String,
        degraded: Option<String>,
    },
}

impl GitUpdate {
    pub fn workspace(&self) -> &str {
        match self {
            Self::Status { workspace, .. }
            | Self::Log { workspace, .. }
            | Self::Watch { workspace, .. } => workspace,
        }
    }
}

/// The git state the store holds for one workspace. A part is `None` until its first answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceGit {
    pub status: Option<Result<GitStatus, Refusal>>,
    pub log: Option<Result<GitLog, Refusal>>,
    /// Why working-tree edits are not observed, while they are not.
    pub degraded: Option<String>,
}

/// The vault as the service last reported it. A part is `None` until its first answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SecretsState {
    pub status: Option<Result<SecretStatus, Refusal>>,
    pub list: Option<Result<Vec<SecretEntry>, Refusal>>,
    pub requests: Option<Result<Vec<SecretRequest>, Refusal>>,
}

/// The projects and workspaces the service reported, and how the link to it stands.
// No `Eq`: it holds the usage readings, whose `f64` percentages derive only `PartialEq`.
#[derive(Clone, Debug, PartialEq)]
pub struct StoreState {
    pub connection: ConnectionState,
    pub projects: Vec<Project>,
    pub workspaces: Vec<Workspace>,
    /// Terminals of every workspace, oldest first (decision 0033).
    pub terminals: Vec<Terminal>,
    /// Agent sessions of every workspace, oldest first, children included (decision 0055).
    pub agents: Vec<AgentSession>,
    /// Every agent kind the service declares, built-ins first, as it lists them (`agent.kinds`).
    pub agent_kinds: Vec<AgentKind>,
    /// The kinds as `agent.kinds` declares them, before the listed models are added to their choices.
    pub declared_agent_kinds: Vec<AgentKind>,
    /// Each kind's model listing by kind id, as the last `agent.models` read answered it (decision 0166).
    pub agent_model_listings: BTreeMap<String, AgentModels>,
    /// The kinds whose model listing is being read now (decision 0166, amendment).
    pub agent_model_reading: BTreeSet<String>,
    /// True once the first full list arrived, so an empty tree can tell "none" from "not yet".
    pub loaded: bool,
    /// True once the agent session list arrived, so a debug page for sessions waits for it.
    pub agents_answered: bool,
    /// When the link last stopped being connected, while it is not.
    pub down_since: Option<Instant>,
    /// The git state of each workspace the store holds, by workspace id.
    pub git: BTreeMap<String, WorkspaceGit>,
    /// Every team with its Board, once a read answered; `None` while the service cannot list them.
    pub teams: Option<Vec<TeamRecord>>,
    /// The number of the newest Bot Teams read applied.
    pub team_read: u64,
    /// The numbers the pages give the ids of the teams, their cards and their bots.
    pub team_ids: TeamIds,
    /// The Conference rooms read so far, by the service's team id (decision 0102).
    pub team_rooms: TeamRooms,
    /// Whether the service offers Bot Teams Swarm Mode (`team-swarm/1`, decision 0250).
    pub team_swarm_offered: bool,
    /// The Swarm Mode state read so far, by the service's team id.
    pub team_swarms: TeamSwarms,
    /// Whether the service offers Workspace `/massorca:swarm` (`workspace-swarm/1`).
    pub workspace_swarm_offered: bool,
    /// Workspace `/massorca:swarm` snapshots read so far, keyed by `coordinator_session_id`.
    pub workspace_swarms:
        BTreeMap<String, massorca_protocol::methods::workspace_swarm::WorkspaceSwarmSnapshot>,
    /// Whether the service offers Teamwork Mode (`teamwork/1`).
    pub teamwork_offered: bool,
    /// Teamwork Run snapshots read so far, keyed by `run.id`.
    pub teamwork_runs: BTreeMap<String, super::teamwork::TeamworkSnapshot>,
    /// The hosts this computer paired with, by name.
    pub hosts: Vec<HostEntry>,
    /// The devices paired with this computer's service, once listed.
    pub devices: Option<Result<Vec<DeviceInfo>, Refusal>>,
    /// This computer's listeners and counts, once read.
    pub network: Option<Result<NetworkStatus, Refusal>>,
    /// What this computer's service said about Git on the last connect; `None` until that read answered.
    pub service_git: Option<Result<Option<ServiceGitStatus>, Refusal>>,
    /// The secret vault: its status and every name it lists.
    pub secrets: SecretsState,
    /// The number of the newest extension read applied; an older late answer changes nothing.
    pub extension_read: u64,
    /// The installed packages and the catalogue, once read; `None` while the service cannot be asked.
    pub extensions: Option<ExtensionsRead>,
    /// Per-package settings last read or updated for installed packages, by package id.
    pub package_settings: BTreeMap<String, ExtensionSettings>,
    /// Per-project Marketplace component overrides, keyed by project id.
    pub project_component_overrides: BTreeMap<String, Vec<ProjectComponentOverride>>,
    /// The newest Marketplace answer of each paired host, by host name.
    pub host_listings: BTreeMap<String, HostMarketplaceRead>,
    /// The agent sessions each paired host last reported, by host name (STAT-16).
    pub host_sessions: BTreeMap<String, HostSessions>,
    /// Hosts this computer forgot: a late session report for one changes nothing until it is paired again.
    pub forgotten_hosts: BTreeSet<String>,
    /// The newest skills answer of This computer (None) and of each paired host, by host name.
    pub skills: BTreeMap<Option<String>, SkillsRead>,
    /// The newest placement answer that is not a list: a preview, a placement, a removal, or a refusal.
    pub placement: Option<PlacementAnswer>,
    /// The newest answer that lists the skills MassOrca placed on This computer.
    pub managed: Option<PlacementAnswer>,
    /// The newest answer that lists the MassOrca skills this build ships, with their state on This computer (SKL-04).
    pub bundled: Option<PlacementAnswer>,
    /// Each kind's accounts as last listed, by kind id (decision 0059). Ids, labels and states only.
    pub accounts: BTreeMap<String, Result<Vec<AccountSummary>, Refusal>>,
    /// Each session's prompt queue, head first, by session id (decision 0084); a session with none is absent. `None`
    /// while the service offers no queue.
    pub agent_queues: Option<BTreeMap<String, Vec<QueuedPrompt>>>,
    /// Whether the service offers seen state (`agent-seen/1`); without it no session is unread.
    pub agent_seen: bool,
    /// Whether the service offers a session with no workspace (`agent-no-project/1`); without it "No project" is off.
    pub agent_no_project: bool,
    /// Whether the service offers import source detection (`agent-import-detect/1`); without it the Import folder is typed.
    pub agent_import_detect: bool,
    /// Whether the service offers automation destinations (`automation-destinations/1`); without it none is sent.
    pub automation_destinations: bool,
    /// Whether the service offers launch options (`automation-launch/1`): extra arguments and session reuse.
    pub automation_launch: bool,
    /// Whether the service offers `model` and `effort` on `agent.start` (`agent-options/1`); without it neither is sent.
    pub agent_options: bool,
    /// Whether the service offers chat sessions (`agent-chat/1`); without it every start page opens on Terminal.
    pub agent_chat: bool,
    /// Whether the service offers a fast speed (`agent-fast/1`); without it Fast is off, with its reason.
    pub agent_fast: bool,
    /// Whether the service offers `agent.set_options` (`agent-options-live/1`); without it a session has no picker.
    pub agent_options_live: bool,
    /// Whether the service offers `agent.settings.get` and `set` (`agent-settings/1`); without it no item shows launch settings.
    pub agent_settings: bool,
    /// Whether the service offers `extensions.settings.get` and `set` (`extension-settings/1`); without it packages have no live settings.
    pub extension_settings: bool,
    /// Whether the service makes a taken workspace name unique itself (`workspace-unique-name/1`); without it a derived
    /// name is retried with a suffix on the client.
    pub workspace_unique_name: bool,
    /// Whether the service renames a name it chose (`workspace-rename/1`); without it a derived name is not marked as renamable.
    pub workspace_rename: bool,
    /// Whether the service registers a project's own checkout as a workspace (`workspace-in-place/1`); without it the
    /// "New worktree" switch stays on.
    pub workspace_in_place: bool,
    /// Whether the service lists a project's local branches without a workspace (`git-project-branches/1`).
    pub git_project_branches: bool,
    /// Whether the service turns a folder project into a git project (`project-init-git/1`), so the No Git warning
    /// offers Initialize Git.
    pub project_init_git: bool,
    /// Whether the service offers `history/1` (`history.list`, `history.show`).
    pub history_offered: bool,
    /// Whether the service offers `history-import/1` (`history.import`).
    pub history_import_offered: bool,
    /// Whether the service offers `files/1` (`file.list`).
    pub files_offered: bool,
    /// Whether the service offers `file-search/1` (`file.search`).
    pub file_search_offered: bool,
    /// Whether the service reports usage (`usage/1`); without it the rail says that it needs a newer MassOrca.
    pub usage_offered: bool,
    /// The usage this computer's service last reported; `None` until the first read.
    pub usage: Option<massorca_protocol::methods::usage::UsageList>,
    /// The developer tools this computer's service last reported; `None` until the first read.
    pub tools: Option<massorca_protocol::methods::service::ToolList>,
    /// Whether the service offers git sync (`git/1`), so the panel draws Fetch, Pull and Push.
    pub git_sync: bool,
    /// Whether the service offers `projects/1`, so the Project sidebar offers project edits.
    pub project_edits: bool,
    /// Whether the service offers `agent-archive/1` on `agent.forget`; without it no session can be deleted.
    pub agent_archive: bool,
    /// Whether the service offers `workspace-archive/1`; without it archived workspaces are not fetched or toggled.
    pub workspace_archive: bool,
    /// Whether the service offers `workspace-pin/1`; without it workspaces cannot be pinned or unpinned.
    pub workspace_pin: bool,
    /// Whether the service offers `extensions-programs/1`; without it no tool shows Update.
    pub program_update: bool,
    /// Whether the service offers `extensions-program-updates/1`; without it no CLI update checks run.
    pub program_updates: bool,
    /// Whether the service offers `extensions-reinstall/1`; without it no installed program shows Reinstall.
    pub program_reinstall: bool,
    /// Whether the service offers `auto-route/1` on `agent.delegate`; without it automatic routing stays hidden.
    pub auto_route_offered: bool,
    /// Each agent kind's chat support by kind id (decision 0101, D10); a kind absent from it cannot chat.
    pub agent_kind_chat: BTreeMap<String, KindChat>,
    /// The transcript of each followed chat session, by session id (decision 0101).
    pub chat: BTreeMap<String, ChatTranscript>,
    /// Why the service refused the stream of a chat session, by session id.
    pub chat_refused: BTreeMap<String, Refusal>,
    /// The settings the service declares with their values, as the last read or change left them.
    pub config: Vec<ConfigValue>,
    /// Workspaces seen created with no session yet, by id, with the kind chosen for each (`None` when the service made
    /// it). In memory only; a session ends the entry, so no placeholder comes back once its session is archived (A97).
    pub awaiting_session: BTreeMap<String, Option<String>>,
    /// How many `automation.changed` events arrived; the Automations page reads again when it grows (decision 0125).
    pub automation_changes: u64,
}

impl Default for StoreState {
    fn default() -> Self {
        Self {
            connection: ConnectionState::Connecting,
            projects: Vec::new(),
            workspaces: Vec::new(),
            terminals: Vec::new(),
            agents: Vec::new(),
            agent_kinds: Vec::new(),
            declared_agent_kinds: Vec::new(),
            agent_model_listings: BTreeMap::new(),
            agent_model_reading: BTreeSet::new(),
            loaded: false,
            agents_answered: false,
            down_since: None,
            git: BTreeMap::new(),
            teams: None,
            team_read: 0,
            team_ids: TeamIds::default(),
            team_rooms: TeamRooms::new(),
            team_swarm_offered: false,
            team_swarms: TeamSwarms::new(),
            workspace_swarm_offered: false,
            workspace_swarms: BTreeMap::new(),
            teamwork_offered: false,
            teamwork_runs: BTreeMap::new(),
            hosts: Vec::new(),
            devices: None,
            network: None,
            service_git: None,
            secrets: SecretsState::default(),
            extension_read: 0,
            extensions: None,
            package_settings: BTreeMap::new(),
            project_component_overrides: BTreeMap::new(),
            host_listings: BTreeMap::new(),
            host_sessions: BTreeMap::new(),
            forgotten_hosts: BTreeSet::new(),
            skills: BTreeMap::new(),
            placement: None,
            managed: None,
            bundled: None,
            accounts: BTreeMap::new(),
            agent_queues: None,
            agent_seen: false,
            agent_no_project: false,
            agent_import_detect: false,
            automation_destinations: false,
            automation_launch: false,
            agent_options: false,
            agent_chat: false,
            agent_fast: false,
            agent_options_live: false,
            agent_settings: false,
            extension_settings: false,
            workspace_unique_name: false,
            workspace_rename: false,
            workspace_in_place: false,
            git_project_branches: false,
            project_init_git: false,
            history_offered: false,
            history_import_offered: false,
            files_offered: false,
            file_search_offered: false,
            usage_offered: false,
            usage: None,
            tools: None,
            git_sync: false,
            project_edits: false,
            agent_archive: false,
            workspace_archive: false,
            workspace_pin: false,
            program_update: false,
            program_updates: false,
            program_reinstall: false,
            auto_route_offered: false,
            agent_kind_chat: BTreeMap::new(),
            chat: BTreeMap::new(),
            chat_refused: BTreeMap::new(),
            config: Vec::new(),
            awaiting_session: BTreeMap::new(),
            automation_changes: 0,
        }
    }
}

impl StoreState {
    /// The kinds the store holds, each with the models its last listing adds to its choices (decision 0166).
    pub fn listed_kinds(&self) -> Vec<AgentKind> {
        self.declared_agent_kinds
            .iter()
            .map(|kind| with_listed_models(kind, self.agent_model_listings.get(&kind.id)))
            .collect()
    }

    /// Folds one update in. `now` stamps the moment a connected link goes down.
    pub fn apply(&mut self, update: StoreUpdate, now: Instant) {
        match update {
            StoreUpdate::Connection(state) => {
                if state.is_connected() {
                    self.down_since = None;
                } else if self.connection.is_connected() || self.down_since.is_none() {
                    self.down_since = Some(now);
                }
                if !state.is_connected() {
                    self.teams = None;
                    self.team_swarm_offered = false;
                    self.team_swarms.clear();
                    self.workspace_swarm_offered = false;
                    self.workspace_swarms.clear();
                    self.teamwork_offered = false;
                    self.teamwork_runs.clear();
                    self.extensions = None;
                    self.extension_settings = false;
                    self.package_settings.clear();
                    self.project_component_overrides.clear();
                }
                self.connection = state;
            }
            StoreUpdate::Resync {
                projects,
                workspaces,
            } => {
                self.projects = projects;
                self.workspaces = workspaces;
                self.projects.sort_by(project_order);
                self.workspaces.sort_by(workspace_order);
                self.git
                    .retain(|id, _| self.workspaces.iter().any(|w| &w.id == id));
                self.awaiting_session
                    .retain(|id, _| self.workspaces.iter().any(|w| &w.id == id));
                self.project_component_overrides
                    .retain(|id, _| self.projects.iter().any(|p| &p.id == id));
                self.loaded = true;
            }
            StoreUpdate::ProjectChanged(project) => {
                replace_by(&mut self.projects, project, |p| p.id.clone());
                self.projects.sort_by(project_order);
            }
            StoreUpdate::ProjectGone(id) => {
                self.projects.retain(|p| p.id != id);
                self.project_component_overrides.remove(&id);
            }
            StoreUpdate::ProjectComponentOverrides {
                project_id,
                overrides,
            } => {
                if overrides.is_empty() {
                    self.project_component_overrides.remove(&project_id);
                } else {
                    self.project_component_overrides
                        .insert(project_id, overrides);
                }
            }
            StoreUpdate::ProjectComponentOverrideUpdated(override_entry) => {
                let entries = self
                    .project_component_overrides
                    .entry(override_entry.project_id.clone())
                    .or_default();
                entries.retain(|existing| {
                    !(existing.kind == override_entry.kind
                        && existing.component_id == override_entry.component_id)
                });
                entries.push(override_entry);
            }
            StoreUpdate::WorkspaceChanged(workspace) => {
                // Only a workspace that appears after the first list was created while this app runs (A97).
                // Skip internal Teamwork integration/worker worktrees so they never appear as top-level placeholders.
                let is_teamwork_internal = workspace.parent.as_ref().is_some_and(|parent| {
                    parent.origin
                        == massorca_protocol::methods::workspaces::LinkOrigin::Orchestration
                }) || (workspace
                    .branch
                    .as_deref()
                    .is_some_and(|b| b.starts_with("teamwork/"))
                    && (workspace.name.starts_with("tw-int-")
                        || workspace.name.starts_with("tw-")));
                if self.loaded
                    && !workspace.archived
                    && !is_teamwork_internal
                    && self.workspace(&workspace.id).is_none()
                    && !self.workspace_has_session(&workspace.id)
                {
                    self.awaiting_session
                        .entry(workspace.id.clone())
                        .or_insert(None);
                }
                replace_by(&mut self.workspaces, workspace, |w| w.id.clone());
                self.workspaces.sort_by(workspace_order);
            }
            StoreUpdate::WorkspaceGone(id) => {
                self.workspaces.retain(|w| w.id != id);
                self.git.remove(&id);
                self.awaiting_session.remove(&id);
                self.workspace_swarms
                    .retain(|_, snapshot| snapshot.mission.workspace_id != id);
                self.teamwork_runs.retain(|_, snapshot| {
                    snapshot.run.base_workspace_id.as_deref() != Some(id.as_str())
                });
            }
            StoreUpdate::TerminalsResync(mut terminals) => {
                terminals.sort_by(terminal_order);
                self.terminals = terminals;
            }
            StoreUpdate::TerminalChanged(terminal) => {
                replace_by(&mut self.terminals, terminal, |t| t.id.clone());
                self.terminals.sort_by(terminal_order);
            }
            StoreUpdate::TerminalGone(id) => self.terminals.retain(|t| t.id != id),
            StoreUpdate::AgentsResync(mut sessions) => {
                sessions.sort_by(agent_order);
                self.agents = sessions;
                self.agents_answered = true;
                self.awaiting_session
                    .retain(|id, _| !self.agents.iter().any(|s| &s.workspace_id == id));
            }
            StoreUpdate::AgentChanged(session) => {
                self.awaiting_session.remove(&session.workspace_id);
                replace_by(&mut self.agents, *session, |s| s.id.clone());
                self.agents.sort_by(agent_order);
            }
            StoreUpdate::WorkspaceKindChosen { workspace, kind } => {
                if !self.workspace_has_session(&workspace) {
                    self.awaiting_session.insert(workspace, Some(kind));
                }
            }
            StoreUpdate::AgentGone(id) => {
                let gone_terminals: Vec<String> = self
                    .agents
                    .iter()
                    .filter(|s| s.id == id)
                    .filter_map(|s| s.terminal_id.clone())
                    .collect();
                self.agents.retain(|s| s.id != id);
                if !gone_terminals.is_empty() {
                    self.terminals.retain(|t| {
                        !gone_terminals.contains(&t.id)
                            || self
                                .agents
                                .iter()
                                .any(|s| s.terminal_id.as_deref() == Some(t.id.as_str()))
                    });
                }
                if let Some(queues) = &mut self.agent_queues {
                    queues.remove(&id);
                }
                self.workspace_swarms.remove(&id);
            }
            StoreUpdate::AgentKindsResync(kinds) => {
                self.declared_agent_kinds = kinds;
                self.agent_kinds = self.listed_kinds();
            }
            StoreUpdate::AgentModelsRead { kind, listing } => {
                self.agent_model_reading.remove(&kind);
                self.agent_model_listings.insert(kind, listing);
                self.agent_kinds = self.listed_kinds();
            }
            StoreUpdate::AgentModelsReading { kind } => {
                self.agent_model_reading.insert(kind);
            }
            StoreUpdate::AgentModelsReadFailed { kind } => {
                self.agent_model_reading.remove(&kind);
            }
            StoreUpdate::AgentQueuesResync(queues) => {
                self.agent_queues = queues.map(|lists| {
                    lists
                        .into_iter()
                        .filter(|list| !list.items.is_empty())
                        .map(|list| (list.session, list.items))
                        .collect()
                });
            }
            StoreUpdate::AgentSeenOffered(offered) => self.agent_seen = offered,
            StoreUpdate::AgentNoProjectOffered(offered) => self.agent_no_project = offered,
            StoreUpdate::AgentImportDetectOffered(offered) => self.agent_import_detect = offered,
            StoreUpdate::AutomationDestinationsOffered(offered) => {
                self.automation_destinations = offered;
            }
            StoreUpdate::AutomationLaunchOffered(offered) => self.automation_launch = offered,
            StoreUpdate::AgentOptionsOffered(offered) => self.agent_options = offered,
            StoreUpdate::AgentChatOffered(offered) => self.agent_chat = offered,
            StoreUpdate::AgentFastOffered(offered) => self.agent_fast = offered,
            StoreUpdate::AgentOptionsLiveOffered(offered) => self.agent_options_live = offered,
            StoreUpdate::AgentSettingsOffered(offered) => self.agent_settings = offered,
            StoreUpdate::ExtensionSettingsOffered(offered) => self.extension_settings = offered,
            StoreUpdate::WorkspaceUniqueNameOffered(offered) => {
                self.workspace_unique_name = offered;
            }
            StoreUpdate::WorkspaceRenameOffered(offered) => self.workspace_rename = offered,
            StoreUpdate::WorkspaceInPlaceOffered(offered) => self.workspace_in_place = offered,
            StoreUpdate::GitProjectBranchesOffered(offered) => self.git_project_branches = offered,
            StoreUpdate::ProjectInitGitOffered(offered) => self.project_init_git = offered,
            StoreUpdate::HistoryOffered(offered) => self.history_offered = offered,
            StoreUpdate::HistoryImportOffered(offered) => self.history_import_offered = offered,
            StoreUpdate::FilesOffered(offered) => self.files_offered = offered,
            StoreUpdate::FileSearchOffered(offered) => self.file_search_offered = offered,
            StoreUpdate::UsageOffered(offered) => self.usage_offered = offered,
            StoreUpdate::UsageResync(list) => self.usage = Some(list),
            StoreUpdate::UsageRefreshed(list) => {
                self.usage = crate::model::usage::merge_refreshed(self.usage.take(), list);
            }
            StoreUpdate::ToolsResync(list) => self.tools = Some(list),
            StoreUpdate::GitSyncOffered(offered) => self.git_sync = offered,
            StoreUpdate::ProjectEditsOffered(offered) => self.project_edits = offered,
            StoreUpdate::AgentArchiveOffered(offered) => self.agent_archive = offered,
            StoreUpdate::WorkspaceArchiveOffered(offered) => self.workspace_archive = offered,
            StoreUpdate::WorkspacePinOffered(offered) => self.workspace_pin = offered,
            StoreUpdate::ProgramUpdateOffered(offered) => self.program_update = offered,
            StoreUpdate::ProgramUpdatesOffered(offered) => self.program_updates = offered,
            StoreUpdate::ProgramReinstallOffered(offered) => self.program_reinstall = offered,
            StoreUpdate::AutoRouteOffered(offered) => self.auto_route_offered = offered,
            StoreUpdate::TeamSwarmOffered(offered) => self.team_swarm_offered = offered,
            StoreUpdate::WorkspaceSwarmOffered(offered) => self.workspace_swarm_offered = offered,
            StoreUpdate::TeamworkOffered(offered) => self.teamwork_offered = offered,
            StoreUpdate::AgentKindChatResync(chats) => self.agent_kind_chat = chats,
            StoreUpdate::Chat { session, event } => {
                self.chat_refused.remove(&session);
                self.chat.entry(session).or_default().apply(event);
            }
            StoreUpdate::ChatHistory { session, page } => {
                if let Some(transcript) = self.chat.get_mut(&session) {
                    transcript.prepend(page);
                }
            }
            StoreUpdate::ChatClosed(session) => {
                self.chat.remove(&session);
                self.chat_refused.remove(&session);
            }
            StoreUpdate::ChatRefused { session, refusal } => {
                self.chat_refused.insert(session, refusal);
            }
            StoreUpdate::AgentQueueChanged(list) => {
                if let Some(queues) = &mut self.agent_queues {
                    if list.items.is_empty() {
                        queues.remove(&list.session);
                    } else {
                        queues.insert(list.session, list.items);
                    }
                }
            }
            StoreUpdate::Git(update) => self.apply_git(update),
            StoreUpdate::Teams(read) => self.apply_teams(read),
            StoreUpdate::AutomationChanged(_) => {
                self.automation_changes = self.automation_changes.wrapping_add(1);
            }
            StoreUpdate::TeamRoom(read) => keep_newest(&mut self.team_rooms, read),
            StoreUpdate::TeamSwarm(read) => keep_newest_swarm(&mut self.team_swarms, read),
            StoreUpdate::WorkspaceSwarmRead {
                coordinator_session_id,
                swarm,
            } => match swarm {
                Some(snapshot) => {
                    let key = if snapshot.mission.coordinator_session_id.is_empty() {
                        coordinator_session_id
                    } else {
                        snapshot.mission.coordinator_session_id.clone()
                    };
                    self.workspace_swarms.insert(key, snapshot);
                }
                None => {
                    self.workspace_swarms.remove(&coordinator_session_id);
                }
            },
            StoreUpdate::TeamworkRunsResync(runs) => {
                for snapshot in &runs {
                    if let Some(ref int_ws) = snapshot.run.integration_workspace_id
                        && snapshot.run.base_workspace_id.as_deref() != Some(int_ws.as_str())
                    {
                        self.awaiting_session.remove(int_ws);
                    }
                    for dispatch in &snapshot.dispatches {
                        if let Some(ref ws_id) = dispatch.workspace_id
                            && snapshot.run.base_workspace_id.as_deref() != Some(ws_id.as_str())
                        {
                            self.awaiting_session.remove(ws_id);
                        }
                    }
                }
                self.teamwork_runs = runs
                    .into_iter()
                    .map(|snapshot| (snapshot.run.id.clone(), snapshot))
                    .collect();
            }
            StoreUpdate::TeamworkSnapshotRead { run_id, snapshot } => match snapshot {
                Some(snapshot) => {
                    if let Some(ref int_ws) = snapshot.run.integration_workspace_id
                        && snapshot.run.base_workspace_id.as_deref() != Some(int_ws.as_str())
                    {
                        self.awaiting_session.remove(int_ws);
                    }
                    for dispatch in &snapshot.dispatches {
                        if let Some(ref ws_id) = dispatch.workspace_id
                            && snapshot.run.base_workspace_id.as_deref() != Some(ws_id.as_str())
                        {
                            self.awaiting_session.remove(ws_id);
                        }
                    }
                    self.teamwork_runs.insert(snapshot.run.id.clone(), snapshot);
                }
                None => {
                    self.teamwork_runs.remove(&run_id);
                }
            },
            StoreUpdate::Extensions(read) => self.apply_extensions(read),
            StoreUpdate::ExtensionSettings(settings) => {
                self.package_settings.insert(settings.id.clone(), settings);
            }
            StoreUpdate::ExtensionSettingChanged { id, value } => {
                if let Some(settings) = self.package_settings.get_mut(&id) {
                    replace_by(&mut settings.settings, value, |item| item.key.clone());
                }
            }
            StoreUpdate::HostMarketplace(read) => self.apply_host_marketplace(read),
            StoreUpdate::HostSessions(read) => self.apply_host_sessions(read),
            StoreUpdate::Skills(read) => self.apply_skills(read),
            StoreUpdate::SkillPlacement(answer) => self.apply_placement(answer),
            StoreUpdate::ConfigResync(values) => self.config = values,
            StoreUpdate::ConfigChanged(value) => {
                replace_by(&mut self.config, value, |held| {
                    format!("{}/{}", held.owner, held.key)
                });
            }
            StoreUpdate::HostsResync(records) => self.resync_hosts(records),
            StoreUpdate::HostLinkChanged { name, link } => {
                if let Some(entry) = self
                    .hosts
                    .iter_mut()
                    .find(|entry| entry.record.name == name)
                {
                    if matches!(link, HostLink::Connected { .. }) {
                        entry.last_connected = Some(now);
                    } else {
                        entry.git = None;
                    }
                    entry.link = link;
                }
            }
            StoreUpdate::HostGit { name, result } => {
                if let Some(entry) = self
                    .hosts
                    .iter_mut()
                    .find(|entry| entry.record.name == name)
                {
                    entry.git = Some(result);
                }
            }
            StoreUpdate::Devices(result) => self.devices = Some(result),
            StoreUpdate::Network(result) => self.network = Some(result),
            StoreUpdate::ServiceGit(result) => self.service_git = Some(result),
            StoreUpdate::Secrets(SecretsUpdate::Status(result)) => {
                self.secrets.status = Some(result);
            }
            StoreUpdate::Secrets(SecretsUpdate::List(result)) => {
                self.secrets.list = Some(result);
            }
            StoreUpdate::Secrets(SecretsUpdate::Requests(result)) => {
                self.secrets.requests = Some(result);
            }
            StoreUpdate::Accounts { kind, result } => {
                self.accounts.insert(kind, result);
            }
        }
    }

    /// The value the service reports for a setting of the core owner, once a read has listed it.
    pub fn config_value(&self, key: &str) -> Option<&ConfigValue> {
        self.config
            .iter()
            .find(|value| value.owner == DEFAULT_OWNER && value.key == key)
    }

    /// Whether the held agent sessions include one in this workspace.
    pub fn workspace_has_session(&self, workspace_id: &str) -> bool {
        self.agents
            .iter()
            .any(|session| session.workspace_id == workspace_id)
    }

    /// Keeps the newest read: an older answer that arrives late changes nothing.
    fn apply_teams(&mut self, read: TeamsRead) {
        if read.number <= self.team_read {
            return;
        }
        self.team_read = read.number;
        self.teams = read.teams.ok();
        for record in self.teams.iter().flatten() {
            self.team_ids.register(record);
        }
    }

    /// The installed packages and the catalogue as the last read listed them; empty while a list is refused or unread.
    pub fn extension_lists(&self) -> (&[ExtensionItem], &[ExtensionItem]) {
        let Some(read) = &self.extensions else {
            return (&[], &[]);
        };
        let installed = read.installed.as_ref().map_or(&[][..], Vec::as_slice);
        let catalogue = read.catalogue.as_ref().map_or(&[][..], Vec::as_slice);
        (installed, catalogue)
    }

    /// Keeps the newest extension read, as `apply_teams` does for Bot Teams.
    fn apply_extensions(&mut self, read: ExtensionsRead) {
        if read.number <= self.extension_read {
            return;
        }
        self.extension_read = read.number;
        if let Ok(installed) = &read.installed {
            self.package_settings
                .retain(|id, _| installed.iter().any(|item| &item.id == id));
        }
        self.extensions = Some(read);
    }

    /// Keeps the newest answer of each host, so an answer to an older request never replaces a newer one.
    fn apply_host_marketplace(&mut self, read: HostMarketplaceRead) {
        if self
            .host_listings
            .get(&read.host)
            .is_some_and(|held| held.request > read.request)
        {
            return;
        }
        self.host_listings.insert(read.host.clone(), read);
    }

    /// Keeps the newest placement answer of each slot: a list of placed or bundled skills, or any other placement answer.
    fn apply_placement(&mut self, answer: PlacementAnswer) {
        let slot = match answer.outcome {
            PlacementOutcome::Managed(_) => &mut self.managed,
            PlacementOutcome::Bundled(_) => &mut self.bundled,
            _ => &mut self.placement,
        };
        if slot
            .as_ref()
            .is_some_and(|held| held.request > answer.request)
        {
            return;
        }
        *slot = Some(answer);
    }

    /// Keeps the newest check of each host's sessions. A check that did not reach the host keeps the sessions it
    /// last saw, marked unreached, so they show as unverifiable rather than gone. A forgotten host keeps none.
    fn apply_host_sessions(&mut self, read: HostSessionsRead) {
        if self.forgotten_hosts.contains(&read.host) {
            return;
        }
        let held = self.host_sessions.entry(read.host).or_default();
        if held.request > read.request {
            return;
        }
        held.request = read.request;
        match read.answer {
            Some(agents) => {
                held.reached = true;
                held.sessions = agents.sessions;
                held.workspaces = agents.workspaces;
            }
            None => held.reached = false,
        }
    }

    /// Keeps the newest skills answer of each host, so an answer to an older request never replaces a newer one.
    fn apply_skills(&mut self, read: SkillsRead) {
        if self
            .skills
            .get(&read.host)
            .is_some_and(|held| held.request > read.request)
        {
            return;
        }
        self.skills.insert(read.host.clone(), read);
    }

    /// Replaces the host records, keeping what each host's last check found. A host no longer listed is dropped.
    fn resync_hosts(&mut self, records: Vec<HostRecord>) {
        let mut hosts: Vec<HostEntry> = records
            .into_iter()
            .map(|record| {
                let previous = self
                    .hosts
                    .iter()
                    .find(|entry| entry.record.name == record.name);
                HostEntry {
                    link: previous.map_or(HostLink::Checking, |entry| entry.link.clone()),
                    last_connected: previous.and_then(|entry| entry.last_connected),
                    git: previous.and_then(|entry| entry.git.clone()),
                    record,
                }
            })
            .collect();
        hosts.sort_by(|a, b| a.record.name.cmp(&b.record.name));
        for entry in &self.hosts {
            if !hosts
                .iter()
                .any(|listed| listed.record.name == entry.record.name)
            {
                self.forgotten_hosts.insert(entry.record.name.clone());
            }
        }
        for entry in &hosts {
            self.forgotten_hosts.remove(&entry.record.name);
        }
        self.host_sessions
            .retain(|name, _| hosts.iter().any(|entry| &entry.record.name == name));
        self.hosts = hosts;
    }

    /// An update for a workspace the store does not hold (removed, or not listed yet) changes nothing.
    fn apply_git(&mut self, update: GitUpdate) {
        if self.workspace(update.workspace()).is_none() {
            return;
        }
        let git = self.git.entry(update.workspace().to_owned()).or_default();
        match update {
            GitUpdate::Status { result, .. } => git.status = Some(result),
            GitUpdate::Log { result, .. } => git.log = Some(result),
            GitUpdate::Watch { degraded, .. } => git.degraded = degraded,
        }
    }

    /// The git state of workspace `id`, once the store has heard of it.
    pub fn git(&self, id: &str) -> Option<&WorkspaceGit> {
        self.git.get(id)
    }

    pub fn workspace(&self, id: &str) -> Option<&Workspace> {
        self.workspaces.iter().find(|w| w.id == id)
    }

    pub fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    /// All Teamwork Runs sorted with active runs first, then newest `created_at_ms` first.
    pub fn teamwork_runs(&self) -> Vec<&super::teamwork::TeamworkSnapshot> {
        let mut runs: Vec<&super::teamwork::TeamworkSnapshot> =
            self.teamwork_runs.values().collect();
        runs.sort_by(|a, b| {
            b.is_active()
                .cmp(&a.is_active())
                .then_with(|| b.run.created_at_ms.cmp(&a.run.created_at_ms))
                .then_with(|| a.run.id.cmp(&b.run.id))
        });
        runs
    }

    pub fn teamwork_run(&self, run_id: &str) -> Option<&super::teamwork::TeamworkSnapshot> {
        self.teamwork_runs.get(run_id)
    }

    /// Teamwork Runs whose `base_workspace_id` matches `workspace_id`, sorted newest/active first.
    pub fn teamwork_runs_for_workspace(
        &self,
        workspace_id: &str,
    ) -> Vec<&super::teamwork::TeamworkSnapshot> {
        self.teamwork_runs()
            .into_iter()
            .filter(|snapshot| snapshot.run.base_workspace_id.as_deref() == Some(workspace_id))
            .collect()
    }

    /// Total pending Decision Gates across all stored Teamwork Runs.
    pub fn pending_teamwork_gates_count(&self) -> usize {
        self.teamwork_runs
            .values()
            .map(super::teamwork::TeamworkSnapshot::pending_gates_count)
            .sum()
    }
}

fn replace_by<T>(items: &mut Vec<T>, item: T, id: impl Fn(&T) -> String) {
    let wanted = id(&item);
    match items.iter().position(|existing| id(existing) == wanted) {
        Some(index) => items[index] = item,
        None => items.push(item),
    }
}

/// Projects by name, as `project.list` orders them.
fn project_order(a: &Project, b: &Project) -> std::cmp::Ordering {
    a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id))
}

/// Workspaces by creation time, then name, so a new one lands last and rows do not jump.
fn terminal_order(a: &Terminal, b: &Terminal) -> std::cmp::Ordering {
    a.created_at_ms
        .cmp(&b.created_at_ms)
        .then_with(|| a.id.cmp(&b.id))
}

/// Agent sessions by creation time, then id: a new session lands last and a child after its earlier siblings.
fn agent_order(a: &AgentSession, b: &AgentSession) -> std::cmp::Ordering {
    a.created_at_ms
        .cmp(&b.created_at_ms)
        .then_with(|| a.id.cmp(&b.id))
}

fn workspace_order(a: &Workspace, b: &Workspace) -> std::cmp::Ordering {
    a.created_at_ms
        .cmp(&b.created_at_ms)
        .then_with(|| a.name.cmp(&b.name))
        .then_with(|| a.id.cmp(&b.id))
}

#[cfg(test)]
pub(crate) mod fixtures {
    use massorca_protocol::methods::agents::{
        AgentKind, Execution, KindCredentials, KindPackage, PackageState, QUEUE_REASON_BUSY,
        QueueState, StatusMechanism,
    };
    use massorca_protocol::methods::projects::ProjectKind;
    use massorca_protocol::methods::teams::{Board, Team, TeamAccess, TeamCharacter};
    use massorca_protocol::methods::terminals::TerminalState;
    use massorca_protocol::methods::workspaces::{WorkspaceKind, WorkspaceState};

    use super::*;

    /// A live session of the `claude` kind with no report yet, in workspace `workspace_id`.
    pub fn agent(id: &str, workspace_id: &str, created: i64) -> AgentSession {
        AgentSession {
            id: id.into(),
            kind: "claude".into(),
            workspace_id: workspace_id.into(),
            created_at_ms: created,
            execution: Execution {
                state: TerminalState::Live,
                exit: None,
            },
            ..Default::default()
        }
    }

    /// An agent kind the service declares, its package in `state` and its program found, so detected.
    pub fn agent_kind(id: &str, name: &str, state: PackageState) -> AgentKind {
        AgentKind {
            id: id.into(),
            name: name.into(),
            icon: id.into(),
            description: None,
            owner: "core".into(),
            installed: true,
            detected: true,
            program_path: None,
            package: KindPackage {
                state,
                id: None,
                version: None,
            },
            resumable: true,
            status_mechanism: StatusMechanism::None,
            credentials: KindCredentials {
                supported: false,
                imported: false,
                sign_in: None,
            },
            problems: Vec::new(),
            permission_modes: Vec::new(),
            default_permission_mode: None,
            chat: None,
            model: None,
            fast: None,
            effort: None,
        }
    }

    pub fn project(id: &str, name: &str) -> Project {
        Project {
            icon: None,
            remote_owner: None,
            id: id.into(),
            kind: ProjectKind::Git,
            path: format!("/repos/{name}"),
            name: name.into(),
            workspaces_root: format!("/repos/{name}-worktrees"),
            added_at_ms: 1,
            base_ref: None,
        }
    }

    pub fn workspace(id: &str, project_id: &str, name: &str, created: i64) -> Workspace {
        Workspace {
            startup_agent: None,
            in_place: false,
            archived: false,
            pinned: false,
            id: id.into(),
            project_id: project_id.into(),
            kind: WorkspaceKind::Worktree,
            name: name.into(),
            path: format!("/repos/{name}"),
            branch: Some(format!("feat/{name}")),
            base_ref: None,
            created_branch: true,
            state: WorkspaceState::Ready,
            missing: false,
            created_at_ms: created,
            locked: None,
            prunable: None,
            base_refresh: None,
            comment: None,
            row_name: None,
            setup: None,
            name_generated: false,
            parent: None,
        }
    }

    pub fn team(id: &str, name: &str) -> TeamRecord {
        TeamRecord {
            team: Team {
                id: id.into(),
                name: name.into(),
                purpose: String::new(),
                character: TeamCharacter::Triangle,
                access: TeamAccess::Full,
                workspaces: false,
                created_at_ms: 1,
            },
            board: Board {
                team_id: id.into(),
                project_id: None,
                columns: Vec::new(),
            },
            bots: Vec::new(),
            projects: Vec::new(),
            routines: Vec::new(),
        }
    }

    /// Prompt `id` of `session`'s queue at `position`, waiting behind a busy agent.
    pub fn queued(id: &str, session: &str, position: u64) -> QueuedPrompt {
        QueuedPrompt {
            id: id.into(),
            session: session.into(),
            position,
            text: format!("prompt {id}"),
            state: QueueState::Waiting,
            reason: Some(QUEUE_REASON_BUSY.into()),
            created_at_ms: 1,
            updated_at_ms: 1,
            attachments: Vec::new(),
        }
    }

    /// Every `ApprovalSuggestion` field at its usual value; tests override the fields they vary.
    pub fn base_approval_suggestion() -> massorca_protocol::methods::chat::ApprovalSuggestion {
        massorca_protocol::methods::chat::ApprovalSuggestion {
            kind: "addRules".to_owned(),
            rules: Vec::new(),
            destination: "localSettings".to_owned(),
        }
    }

    /// Every `ChatBatch` field at its usual value; tests override the fields they vary.
    pub fn base_chat_batch() -> massorca_protocol::methods::chat::ChatBatch {
        massorca_protocol::methods::chat::ChatBatch {
            cursor: crate::service::fixtures::base_chat_cursor(),
            updates: Vec::new(),
            activity: None,
        }
    }

    /// Every `ChatCursor` field at its usual value; tests override the fields they vary.
    pub fn base_chat_cursor() -> massorca_protocol::methods::chat::ChatCursor {
        massorca_protocol::methods::chat::ChatCursor {
            epoch: "epoch-1".to_owned(),
            seq: 2,
        }
    }

    /// Every `ChatHistoryPage` field at its usual value; tests override the fields they vary.
    pub fn base_chat_history_page() -> massorca_protocol::methods::chat::ChatHistoryPage {
        massorca_protocol::methods::chat::ChatHistoryPage {
            epoch: "e1".to_owned(),
            items: Vec::new(),
            has_older: false,
        }
    }

    /// Every `ChatInterrupted` field at its usual value; tests override the fields they vary.
    pub fn base_chat_interrupted() -> massorca_protocol::methods::chat::ChatInterrupted {
        massorca_protocol::methods::chat::ChatInterrupted {
            interrupted: true,
            turn: None,
        }
    }

    /// Every `ChatItem` field at its usual value; tests override the fields they vary.
    pub fn base_chat_item() -> massorca_protocol::methods::chat::ChatItem {
        massorca_protocol::methods::chat::ChatItem {
            id: "ap".to_owned(),
            position: 3,
            seq: 5,
            turn: None,
            parent: None,
            at_ms: 0,
            body: massorca_protocol::methods::chat::ChatItemBody::Unknown,
        }
    }

    /// Every `ChatSnapshot` field at its usual value; tests override the fields they vary.
    pub fn base_chat_snapshot() -> massorca_protocol::methods::chat::ChatSnapshot {
        massorca_protocol::methods::chat::ChatSnapshot {
            cursor: crate::service::fixtures::base_chat_cursor(),
            items: Vec::new(),
            has_older: false,
            latest_turn: None,
            activity: None,
        }
    }

    /// Every `ToolUse` field at its usual value; tests override the fields they vary.
    pub fn base_tool_use() -> massorca_protocol::methods::chat::ToolUse {
        massorca_protocol::methods::chat::ToolUse {
            tool_use_id: "tu-1".to_owned(),
            name: "Bash".to_owned(),
            input_summary: "cargo test".to_owned(),
            status: massorca_protocol::methods::chat::ToolStatus::Started,
            output_summary: None,
            truncated: false,
            background: false,
        }
    }

    /// Every `Activity` field at its usual value; tests override the fields they vary.
    pub fn base_activity() -> massorca_protocol::methods::agents::Activity {
        massorca_protocol::methods::agents::Activity {
            state: massorca_protocol::methods::agents::ActivityState::Working,
            outcome: None,
            source: massorca_protocol::methods::agents::ActivitySource::Hook,
            at_ms: 1,
            seen_at_ms: None,
        }
    }

    /// Every `AgentItem` field at its usual value; tests override the fields they vary.
    pub fn base_agent_item() -> massorca_protocol::methods::extensions::AgentItem {
        massorca_protocol::methods::extensions::AgentItem {
            id: "claude".to_owned(),
            detected: false,
            program_path: None,
            path_source: None,
            cli_installed_by_package: false,
            cli: None,
        }
    }

    /// Every `AgentModeSet` field at its usual value; tests override the fields they vary.
    pub fn base_agent_mode_set() -> massorca_protocol::methods::agents::AgentModeSet {
        massorca_protocol::methods::agents::AgentModeSet {
            applied: massorca_protocol::methods::agents::ModeApplied::NextResume,
            session: crate::service::fixtures::base_agent_session(),
        }
    }

    /// An `agent.set_options` answer that changed nothing; tests set the options they apply.
    pub fn base_agent_options_set() -> massorca_protocol::methods::agents::AgentOptionsSet {
        massorca_protocol::methods::agents::AgentOptionsSet {
            applied: massorca_protocol::methods::agents::OptionsApplied::default(),
            session: crate::service::fixtures::base_agent_session(),
        }
    }

    /// Every `AgentQueueList` field at its usual value; tests override the fields they vary.
    pub fn base_agent_queue_list() -> massorca_protocol::methods::agents::AgentQueueList {
        massorca_protocol::methods::agents::AgentQueueList {
            session: "s1".to_owned(),
            items: Vec::new(),
        }
    }

    /// Every `AgentSession` field at its usual value; tests override the fields they vary.
    pub fn base_agent_session() -> massorca_protocol::methods::agents::AgentSession {
        massorca_protocol::methods::agents::AgentSession {
            id: String::new(),
            kind: String::new(),
            workspace_id: String::new(),
            title: None,
            read_only: false,
            parent_id: None,
            brought_back_at_ms: None,
            agent_ref: None,
            terminal_id: None,
            run: massorca_protocol::methods::chat::RunType::Terminal,
            created_at_ms: 0,
            execution: crate::service::fixtures::base_execution(),
            activity: None,
            result: None,
            holds_secrets: false,
            secrets_withheld: None,
            permission_mode: None,
            mode_confirmed: false,
            mode_source: None,
            pending_permission_mode: None,
            retained: false,
            released: false,
            archived: false,
            unlisted: false,
            side_question_of: None,
            resume: None,
            delegation: None,
            notes: Vec::new(),
            meta: massorca_protocol::methods::agents::SessionMeta::default(),
            fast: None,
            shared_folder_with: Vec::new(),
            live_input: false,
        }
    }

    /// Every `BringBackResult` field at its usual value; tests override the fields they vary.
    pub fn base_bring_back_result() -> massorca_protocol::methods::agents::BringBackResult {
        massorca_protocol::methods::agents::BringBackResult {
            child: crate::service::fixtures::base_agent_session(),
            merged: true,
            merge_commit: None,
            prompt_delivered: true,
            note: None,
        }
    }

    /// Every `Execution` field at its usual value; tests override the fields they vary.
    pub fn base_execution() -> massorca_protocol::methods::agents::Execution {
        massorca_protocol::methods::agents::Execution {
            state: massorca_protocol::methods::terminals::TerminalState::Live,
            exit: None,
        }
    }

    /// Every `Permission` field at its usual value; tests override the fields they vary.
    pub fn base_permission() -> massorca_protocol::methods::extensions::Permission {
        massorca_protocol::methods::extensions::Permission {
            kind: "files:read".to_owned(),
            reason: "Keeps its notes.".to_owned(),
            scope: None,
        }
    }

    /// Every `PermissionMode` field at its usual value; tests override the fields they vary.
    pub fn base_permission_mode() -> massorca_protocol::methods::agents::PermissionMode {
        massorca_protocol::methods::agents::PermissionMode {
            id: "bypassPermissions".to_owned(),
            label: "Bypass permissions".to_owned(),
            description: None,
            bypass: true,
            live_switch: false,
            may_fall_back: false,
            icon: None,
            tone: None,
            selectable: true,
        }
    }

    /// Every `PromptReceipt` field at its usual value; tests override the fields they vary.
    pub fn base_prompt_receipt() -> massorca_protocol::methods::agents::PromptReceipt {
        massorca_protocol::methods::agents::PromptReceipt {
            receipt: massorca_protocol::methods::agents::ReceiptKind::SentToChat,
            bytes: 13,
        }
    }

    /// Every `QueuedPrompt` field at its usual value; tests override the fields they vary.
    pub fn base_queued_prompt() -> massorca_protocol::methods::agents::QueuedPrompt {
        massorca_protocol::methods::agents::QueuedPrompt {
            id: String::new(),
            session: "s1".into(),
            position: 1,
            text: String::new(),
            state: massorca_protocol::methods::agents::QueueState::Waiting,
            reason: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            attachments: Vec::new(),
        }
    }

    /// Every `AgentDelegateParams` field at its usual value; tests override the fields they vary.
    pub fn base_agent_delegate_params() -> massorca_protocol::methods::agents::AgentDelegateParams {
        massorca_protocol::methods::agents::AgentDelegateParams {
            parent: "p".to_owned(),
            prompt: "look".to_owned(),
            kind: None,
            name: None,
            title: None,
            read_only: true,
            same_workspace: false,
            token: None,
            request_id: None,
            permission_mode: None,
            model: None,
            effort: None,
            fast: None,
            auto: false,
            unlisted: false,
        }
    }

    /// Every `AgentDelegated` field at its usual value; tests override the fields they vary.
    pub fn base_agent_delegated() -> massorca_protocol::methods::agents::AgentDelegated {
        massorca_protocol::methods::agents::AgentDelegated {
            session: crate::service::fixtures::base_agent_session(),
            note: None,
            routing: None,
        }
    }

    /// Every `AgentStartParams` field at its usual value; tests override the fields they vary.
    pub fn base_agent_start_params() -> massorca_protocol::methods::agents::AgentStartParams {
        massorca_protocol::methods::agents::AgentStartParams {
            account: None,
            workspace: None,
            kind: "claude".to_owned(),
            prompt: None,
            args: Vec::new(),
            env: Default::default(),
            read_only: false,
            title: None,
            cols: None,
            rows: None,
            request_id: None,
            permission_mode: None,
            model: None,
            effort: None,
            fast: None,
            trust_vendor_home: None,
            unlisted: false,
            side_question_of: None,
            wire_prompt: None,
        }
    }

    /// Every `KindChat` field at its usual value; tests override the fields they vary.
    pub fn base_kind_chat() -> massorca_protocol::methods::chat::KindChat {
        massorca_protocol::methods::chat::KindChat {
            supported: true,
            reason: None,
            version: None,
            range: None,
        }
    }

    /// Every `KindEffort` field at its usual value; tests override the fields they vary.
    pub fn base_kind_effort() -> massorca_protocol::methods::agents::KindEffort {
        massorca_protocol::methods::agents::KindEffort {
            levels: Vec::new(),
            default: None,
        }
    }

    /// Every `KindModelChoice` field at its usual value; tests override the fields they vary.
    pub fn base_kind_model_choice() -> massorca_protocol::methods::agents::KindModelChoice {
        massorca_protocol::methods::agents::KindModelChoice {
            default_effort: None,
            variants: Vec::new(),
            id: String::new(),
            label: String::new(),
            default: false,
            efforts: None,
            fast: false,
        }
    }

    /// Every `KindView` field at its usual value; tests override the fields they vary.
    pub fn base_kind_view() -> massorca_protocol::methods::extensions::KindView {
        massorca_protocol::methods::extensions::KindView {
            id: "claude".to_owned(),
            readable: true,
            program: Vec::new(),
            args: Vec::new(),
            env: Vec::new(),
            credential_home_env: None,
            own_credential_home: true,
            credential_files: Vec::new(),
        }
    }

    /// Every `Project` field at its usual value; tests override the fields they vary.
    pub fn base_project() -> massorca_protocol::methods::projects::Project {
        massorca_protocol::methods::projects::Project {
            id: String::new(),
            kind: massorca_protocol::methods::projects::ProjectKind::Git,
            path: String::new(),
            name: String::new(),
            workspaces_root: String::new(),
            added_at_ms: 1,
            base_ref: None,
            icon: None,
            remote_owner: None,
        }
    }

    /// Every `WorkspaceCreateParams` field at its usual value; tests override the fields they vary.
    pub fn base_workspace_create_params()
    -> massorca_protocol::methods::workspaces::WorkspaceCreateParams {
        massorca_protocol::methods::workspaces::WorkspaceCreateParams {
            startup_agent: None,
            project: "p1".to_owned(),
            name: String::new(),
            branch: None,
            base: None,
            existing_branch: false,
            refresh_base: false,
            path: None,
            request_id: None,
            no_setup: false,
            unique_name: false,
            name_generated: false,
            in_place: false,
        }
    }

    /// Every `Connection` field at its usual value; tests override the fields they vary.
    pub fn base_connection() -> massorca_protocol::methods::extensions::Connection {
        massorca_protocol::methods::extensions::Connection {
            id: "notes-login".to_owned(),
            kind: "agent-login".to_owned(),
            title: "Notes account".to_owned(),
            multiple: true,
        }
    }

    /// Every `HostRecord` field at its usual value; tests override the fields they vary.
    pub fn base_host_record() -> massorca_client::HostRecord {
        massorca_client::HostRecord {
            name: "vps".into(),
            server: "vps-server".into(),
            addresses: Vec::new(),
            pin: "sha256:test".into(),
            device_id: "dev-1".into(),
            device_name: "laptop".into(),
            scopes: Vec::new(),
            paired_at_ms: 1,
        }
    }

    /// Every `ServiceStatus` field at its usual value; tests override the fields they vary.
    pub fn base_service_status() -> massorca_protocol::methods::hosted_services::ServiceStatus {
        massorca_protocol::methods::hosted_services::ServiceStatus {
            service: String::new(),
            name: String::new(),
            state: massorca_protocol::methods::hosted_services::ServiceState::Connected,
            source: massorca_protocol::methods::hosted_services::ServiceSource::Stored,
            account: None,
            base_url: None,
            updated_at_ms: None,
            cli_installed: None,
            detail: None,
        }
    }

    /// A push answer for `feat/scm` with the outcome given. Tests set `upstream_set` when they need it.
    pub fn git_pushed(
        outcome: massorca_protocol::methods::git::remote::PushOutcome,
    ) -> massorca_protocol::methods::git::remote::GitPushed {
        massorca_protocol::methods::git::remote::GitPushed {
            remote_branch: "feat/scm".into(),
            outcome,
            upstream_set: false,
        }
    }

    /// Every `BranchState` field at its usual value; tests override the fields they vary.
    pub fn base_branch_state() -> massorca_protocol::methods::git::status::BranchState {
        massorca_protocol::methods::git::status::BranchState {
            head: None,
            oid: None,
            upstream: None,
            ahead: None,
            behind: None,
            upstream_gone: false,
        }
    }

    /// Every `Commit` field at its usual value; tests override the fields they vary.
    pub fn base_commit() -> massorca_protocol::methods::git::log::Commit {
        massorca_protocol::methods::git::log::Commit {
            id: "0123456789abcdef".into(),
            parents: Vec::new(),
            author: crate::service::fixtures::base_signature(),
            committer: crate::service::fixtures::base_signature(),
            subject: "first".into(),
            message: String::new(),
            message_truncated: false,
        }
    }

    /// Every `GitDiffFile` field at its usual value; tests override the fields they vary.
    pub fn base_git_diff_file() -> massorca_protocol::methods::git::diff::GitDiffFile {
        massorca_protocol::methods::git::diff::GitDiffFile {
            path: "logo.png".into(),
            patch: None,
            binary: true,
            truncated: false,
            old_size: None,
            new_size: None,
            submodule: None,
        }
    }

    /// Every `SubmodulePointer` field at its usual value; tests override the fields they vary.
    pub fn base_submodule_pointer() -> massorca_protocol::methods::git::diff::SubmodulePointer {
        massorca_protocol::methods::git::diff::SubmodulePointer {
            old_commit: Some("1111111aaaaaaa".to_owned()),
            new_commit: Some("2222222bbbbbbb".to_owned()),
            dirty: Some(false),
            summary: "Subproject commit 1111111aaaaaaa..2222222bbbbbbb".to_owned(),
        }
    }

    /// Every `GitLog` field at its usual value; tests override the fields they vary.
    pub fn base_git_log() -> massorca_protocol::methods::git::log::GitLog {
        massorca_protocol::methods::git::log::GitLog {
            commits: Vec::new(),
            next_cursor: None,
        }
    }

    /// Every `GitStatus` field at its usual value; tests override the fields they vary.
    pub fn base_git_status() -> massorca_protocol::methods::git::status::GitStatus {
        massorca_protocol::methods::git::status::GitStatus {
            branch: crate::service::fixtures::base_branch_state(),
            operation: None,
            entries: Vec::new(),
            totals: crate::service::fixtures::base_status_totals(),
            truncated: false,
        }
    }

    /// Every `GitWatchEvent` field at its usual value; tests override the fields they vary.
    pub fn base_git_watch_event() -> massorca_protocol::methods::git::watch::GitWatchEvent {
        massorca_protocol::methods::git::watch::GitWatchEvent {
            ready: true,
            kinds: Vec::new(),
            degraded: false,
            reason: None,
        }
    }

    /// Every `LineCounts` field at its usual value; tests override the fields they vary.
    pub fn base_line_counts() -> massorca_protocol::methods::git::LineCounts {
        massorca_protocol::methods::git::LineCounts {
            added: 3,
            removed: 0,
            binary: false,
        }
    }

    /// Every `Signature` field at its usual value; tests override the fields they vary.
    pub fn base_signature() -> massorca_protocol::methods::git::log::Signature {
        massorca_protocol::methods::git::log::Signature {
            name: "Ada".into(),
            email: "ada@example.invalid".into(),
            time_ms: 1,
        }
    }

    /// Every `StatusEntry` field at its usual value; tests override the fields they vary.
    pub fn base_status_entry() -> massorca_protocol::methods::git::status::StatusEntry {
        massorca_protocol::methods::git::status::StatusEntry {
            path: "notes.txt".into(),
            original_path: None,
            staged: None,
            unstaged: None,
            untracked: false,
            conflict: None,
            staged_lines: None,
            unstaged_lines: None,
            submodule: false,
            path_lossy: false,
        }
    }

    /// Every `StatusTotals` field at its usual value; tests override the fields they vary.
    pub fn base_status_totals() -> massorca_protocol::methods::git::status::StatusTotals {
        massorca_protocol::methods::git::status::StatusTotals {
            staged: 0,
            unstaged: 0,
            untracked: 0,
            conflicted: 0,
        }
    }

    /// Every `Terminal` field at its usual value; tests override the fields they vary.
    pub fn base_terminal() -> massorca_protocol::methods::terminals::Terminal {
        massorca_protocol::methods::terminals::Terminal {
            id: String::new(),
            workspace_id: "w1".to_owned(),
            state: massorca_protocol::methods::terminals::TerminalState::Live,
            title: None,
            cols: 80,
            rows: 24,
            pid: None,
            shell: "/bin/zsh".to_owned(),
            cwd: "/repos/fix-login".to_owned(),
            created_at_ms: 1,
            exit: None,
            holds_secrets: false,
            git_credential_guard: false,
        }
    }

    /// Every `TerminalExit` field at its usual value; tests override the fields they vary.
    pub fn base_terminal_exit() -> massorca_protocol::methods::terminals::TerminalExit {
        massorca_protocol::methods::terminals::TerminalExit {
            code: None,
            signal: None,
            reason: massorca_protocol::methods::terminals::ExitReason::Exited,
            at_ms: 2,
        }
    }

    /// Every `Board` field at its usual value; tests override the fields they vary.
    pub fn base_board() -> massorca_protocol::methods::teams::Board {
        massorca_protocol::methods::teams::Board {
            team_id: "t1".into(),
            project_id: None,
            columns: Vec::new(),
        }
    }

    /// Every `BoardCard` field at its usual value; tests override the fields they vary.
    pub fn base_board_card() -> massorca_protocol::methods::teams::BoardCard {
        massorca_protocol::methods::teams::BoardCard {
            id: String::new(),
            title: String::new(),
            bot_id: None,
            bot: None,
            state: massorca_protocol::methods::tasks::CardState::Working,
            last_known: false,
            error: None,
            error_code: None,
            session_id: None,
            workspace_id: None,
            branch: None,
            team_id: None,
            team_name: None,
            at_ms: 1,
        }
    }

    /// Every `TeamProject` field at its usual value; tests override the fields they vary.
    pub fn base_team_project() -> massorca_protocol::methods::teams::TeamProject {
        massorca_protocol::methods::teams::TeamProject {
            id: "p1".into(),
            team_id: "t1".into(),
            owner_team_id: "t1".into(),
            linked_team_ids: Vec::new(),
            archived: false,
            name: "Checkout".into(),
            goal: String::new(),
            brief: "Old".into(),
            created_at_ms: 1,
            source_project: None,
            source_project_name: None,
            source_kind: None,
            code_source: None,
        }
    }

    /// Every `TeamRoomMessage` field at its usual value; tests override the fields they vary.
    pub fn base_team_room_message() -> massorca_protocol::methods::team_room::TeamRoomMessage {
        massorca_protocol::methods::team_room::TeamRoomMessage {
            id: String::new(),
            team_id: "t".to_owned(),
            author: massorca_protocol::methods::team_room::RoomAuthor::Person,
            bot_id: None,
            bot_name: None,
            text: String::new(),
            task: None,
            routine: None,
            card: None,
            reply_to: None,
            quoted: None,
            source_team_name: None,
            channel: massorca_protocol::methods::team_room::RoomChannel::Conference,
            truncated: false,
            session_id: None,
            created_at_ms: 1_700_000_000_000,
        }
    }

    /// Every `Banner` field at its usual value; tests override the fields they vary.
    pub fn base_banner() -> massorca_protocol::methods::extensions::Banner {
        massorca_protocol::methods::extensions::Banner {
            image: None,
            examples: Vec::new(),
            colors: Vec::new(),
        }
    }

    /// Every `BannerExample` field at its usual value; tests override the fields they vary.
    pub fn base_banner_example() -> massorca_protocol::methods::extensions::BannerExample {
        massorca_protocol::methods::extensions::BannerExample {
            kind: "mention".to_owned(),
            text: None,
            caption: "Ask it".to_owned(),
        }
    }

    /// Every `ExtensionAsset` field at its usual value; tests override the fields they vary.
    pub fn base_extension_asset() -> massorca_protocol::methods::extensions::ExtensionAsset {
        massorca_protocol::methods::extensions::ExtensionAsset {
            id: "acme.notes".to_owned(),
            path: String::new(),
            size: 0,
            data: String::new(),
        }
    }

    /// Every `ExtensionEnabled` field at its usual value; tests override the fields they vary.
    pub fn base_extension_enabled() -> massorca_protocol::methods::extensions::ExtensionEnabled {
        massorca_protocol::methods::extensions::ExtensionEnabled {
            id: "acme.notes".to_owned(),
            enabled: false,
            changed: true,
        }
    }

    /// Every `ExtensionInstalled` field at its usual value; tests override the fields they vary.
    pub fn base_extension_installed() -> massorca_protocol::methods::extensions::ExtensionInstalled
    {
        massorca_protocol::methods::extensions::ExtensionInstalled {
            id: "acme.notes".to_owned(),
            version: "1.0.0".to_owned(),
            source: crate::service::fixtures::base_source_ref(),
            sha256: "0123abcd".to_owned(),
            enabled: true,
            installed_at_ms: 0,
            cli: Vec::new(),
        }
    }

    /// Every `ExtensionRemoved` field at its usual value; tests override the fields they vary.
    pub fn base_extension_removed() -> massorca_protocol::methods::extensions::ExtensionRemoved {
        massorca_protocol::methods::extensions::ExtensionRemoved {
            id: "acme.notes".to_owned(),
            version: "1.0.0".to_owned(),
            failures: Vec::new(),
            cli: Vec::new(),
        }
    }

    /// Every `ExtensionReview` field at its usual value; tests override the fields they vary.
    pub fn base_extension_review() -> massorca_protocol::methods::extensions::ExtensionReview {
        massorca_protocol::methods::extensions::ExtensionReview {
            id: "massorca.claude".to_owned(),
            name: "Claude".to_owned(),
            version: "1.0.0".to_owned(),
            publisher: "massorca".to_owned(),
            description: "Starts Claude sessions.".to_owned(),
            source: crate::service::fixtures::base_source_ref(),
            sha256: "abc123".to_owned(),
            permissions: Vec::new(),
            risk: crate::service::fixtures::base_risk(),
            listing: crate::service::fixtures::base_listing(),
            kinds: Vec::new(),
            mcp_servers: Vec::new(),
            cli: Vec::new(),
            runs_installer: true,
            consent: "fingerprint-1".to_owned(),
        }
    }

    /// Every `ExtensionRun` field at its usual value; tests override the fields they vary.
    pub fn base_extension_run() -> massorca_protocol::methods::extensions::ExtensionRun {
        massorca_protocol::methods::extensions::ExtensionRun {
            at_ms: 1_700_000_000_000,
            action: massorca_protocol::methods::extensions::ExtensionRunAction::Update,
            from_version: None,
            to_version: None,
            outcome: massorca_protocol::methods::extensions::ExtensionRunOutcome::Ok,
            output: Vec::new(),
        }
    }

    /// Every `InstalledInfo` field at its usual value; tests override the fields they vary.
    pub fn base_installed_info() -> massorca_protocol::methods::extensions::InstalledInfo {
        massorca_protocol::methods::extensions::InstalledInfo {
            version: "1.0.0".to_owned(),
            source: crate::service::fixtures::base_source_ref(),
            sha256: "abc123".to_owned(),
            installed_at_ms: 0,
            cli: Vec::new(),
        }
    }

    /// Every `ItemProblem` field at its usual value; tests override the fields they vary.
    pub fn base_item_problem() -> massorca_protocol::methods::extensions::ItemProblem {
        massorca_protocol::methods::extensions::ItemProblem {
            code: "extension.tampered".to_owned(),
            message: "the files changed".to_owned(),
        }
    }

    /// Every `Listing` field at its usual value; tests override the fields they vary.
    pub fn base_listing() -> massorca_protocol::methods::extensions::Listing {
        massorca_protocol::methods::extensions::Listing {
            logo: None,
            category: "agents".to_owned(),
            developer: None,
            mention: None,
            banner: None,
            connections: Vec::new(),
            website: None,
            privacy: None,
            terms: None,
        }
    }

    /// Every `Risk` field at its usual value; tests override the fields they vary.
    pub fn base_risk() -> massorca_protocol::methods::extensions::Risk {
        massorca_protocol::methods::extensions::Risk {
            level: massorca_protocol::methods::extensions::RiskLevel::Low,
            reasons: Vec::new(),
        }
    }

    /// Every `RiskReason` field at its usual value; tests override the fields they vary.
    pub fn base_risk_reason() -> massorca_protocol::methods::extensions::RiskReason {
        massorca_protocol::methods::extensions::RiskReason {
            level: massorca_protocol::methods::extensions::RiskLevel::High,
            subject: String::new(),
            copy: String::new(),
        }
    }

    /// Every `SourceRef` field at its usual value; tests override the fields they vary.
    pub fn base_source_ref() -> massorca_protocol::methods::extensions::SourceRef {
        massorca_protocol::methods::extensions::SourceRef {
            kind: massorca_protocol::methods::extensions::SourceKind::Catalogue,
            reference: "acme.notes".to_owned(),
        }
    }

    /// Every `UninstallEffects` field at its usual value; tests override the fields they vary.
    pub fn base_uninstall_effects() -> massorca_protocol::methods::extensions::UninstallEffects {
        massorca_protocol::methods::extensions::UninstallEffects {
            package_files: true,
            storage: false,
            settings: Vec::new(),
            secret_names: Vec::new(),
            secrets_unscoped: false,
            connections: Vec::new(),
            cli_binaries: Vec::new(),
            offered_agent_homes: Vec::new(),
        }
    }

    /// Every `CliPlan` field at its usual value; tests override the fields they vary.
    pub fn base_cli_plan() -> massorca_protocol::methods::extensions::CliPlan {
        massorca_protocol::methods::extensions::CliPlan {
            agent: "claude".to_owned(),
            binary: None,
            verify: None,
            uninstall: None,
            state: massorca_protocol::methods::extensions::CliPlanState::Unsupported,
        }
    }

    /// Every `CliRecord` field at its usual value; tests override the fields they vary.
    pub fn base_cli_record() -> massorca_protocol::methods::extensions::CliRecord {
        massorca_protocol::methods::extensions::CliRecord {
            agent: "claude".to_owned(),
            binary: "claude".to_owned(),
            detected_before_install: false,
            installer: None,
            installed_by_package: true,
        }
    }

    /// Every `CliRemoval` field at its usual value; tests override the fields they vary.
    pub fn base_cli_removal() -> massorca_protocol::methods::extensions::CliRemoval {
        massorca_protocol::methods::extensions::CliRemoval {
            agent: "notes".to_owned(),
            binary: "notes".to_owned(),
            action: massorca_protocol::methods::extensions::CliRemovalAction::LeftAlone,
        }
    }

    /// Every `DiscoveredSkill` field at its usual value; tests override the fields they vary.
    pub fn base_discovered_skill() -> massorca_protocol::methods::skills::DiscoveredSkill {
        massorca_protocol::methods::skills::DiscoveredSkill {
            id: String::new(),
            name: String::new(),
            description: None,
            providers: Vec::new(),
            source_kind: massorca_protocol::methods::skills::SkillSourceKind::Home,
            source_label: String::new(),
            root_path: None,
            root_paths: Vec::new(),
            directory_path: None,
            skill_file_path: None,
            installed: true,
            updated_at: None,
            disable_slash_command: false,
        }
    }

    /// Every `RoutineRun` field at its usual value; tests override the fields they vary.
    pub fn base_routine_run() -> massorca_protocol::methods::teams::RoutineRun {
        massorca_protocol::methods::teams::RoutineRun {
            id: "run-1".into(),
            routine_id: "r1".into(),
            scheduled_for_ms: 0,
            task_id: None,
            error: None,
            error_code: None,
            created_at_ms: 1,
        }
    }

    /// Every `SkillDiscovery` field at its usual value; tests override the fields they vary.
    pub fn base_skill_discovery() -> massorca_protocol::methods::skills::SkillDiscovery {
        massorca_protocol::methods::skills::SkillDiscovery {
            skills: Vec::new(),
            sources: Vec::new(),
            scanned_at: 1,
        }
    }

    /// Every `SkillSource` field at its usual value; tests override the fields they vary.
    pub fn base_skill_source() -> massorca_protocol::methods::skills::SkillSource {
        massorca_protocol::methods::skills::SkillSource {
            id: String::new(),
            label: String::new(),
            path: None,
            source_kind: massorca_protocol::methods::skills::SkillSourceKind::Home,
            providers: Vec::new(),
            owner: None,
            exists: false,
            skipped_reason: None,
        }
    }

    /// Every `BundledSkill` field at its usual value; tests override the fields they vary.
    pub fn base_bundled_skill() -> massorca_protocol::methods::skill_bundled::BundledSkill {
        massorca_protocol::methods::skill_bundled::BundledSkill {
            name: String::new(),
            description: String::new(),
            version: String::new(),
            state: massorca_protocol::methods::skill_bundled::BundledSkillState::NotPlaced,
            agents: Vec::new(),
            icon: None,
        }
    }

    /// Every `AccountsImported` field at its usual value; tests override the fields they vary.
    pub fn base_accounts_imported() -> massorca_protocol::methods::agents::AccountsImported {
        massorca_protocol::methods::agents::AccountsImported {
            result: massorca_protocol::methods::agents::ImportResult::NotFound,
            account: None,
            reason: None,
            updated: None,
        }
    }

    /// Every `CandidateFile` field at its usual value; tests override the fields they vary.
    pub fn base_candidate_file() -> massorca_protocol::methods::agents::CandidateFile {
        massorca_protocol::methods::agents::CandidateFile {
            name: ".credentials.json".to_owned(),
            required: true,
            found: true,
            path: None,
            env: None,
            reason: None,
        }
    }

    /// Every `ImportCandidate` field at its usual value; tests override the fields they vary.
    pub fn base_import_candidate() -> massorca_protocol::methods::agents::ImportCandidate {
        massorca_protocol::methods::agents::ImportCandidate {
            kind: "claude".to_owned(),
            ready: true,
            folder: None,
            files: Vec::new(),
        }
    }

    /// Every `DeviceInfo` field at its usual value; tests override the fields they vary.
    pub fn base_device_info() -> massorca_protocol::methods::devices::DeviceInfo {
        massorca_protocol::methods::devices::DeviceInfo {
            id: String::new(),
            name: "Pixel 8".into(),
            scopes: Vec::new(),
            key_pin: "sha256:test".into(),
            paired_at_ms: 0,
            last_seen_ms: None,
            revoked_at_ms: None,
            current: false,
        }
    }

    /// Every `ErrorBody` field at its usual value; tests override the fields they vary.
    pub fn base_error_body() -> massorca_protocol::ErrorBody {
        massorca_protocol::ErrorBody {
            code: String::new(),
            message: "session x already writes in this workspace".to_owned(),
            data: None,
        }
    }

    /// Every `IdentityMismatch` field at its usual value; tests override the fields they vary.
    pub fn base_identity_mismatch() -> massorca_client::IdentityMismatch {
        massorca_client::IdentityMismatch {
            host: "vps".into(),
            trusted_from: massorca_client::TrustedFrom::Pairing,
            expected: "sha256:old".into(),
            actual: None,
        }
    }

    /// Every `PairingCancelled` field at its usual value; tests override the fields they vary.
    pub fn base_pairing_cancelled() -> massorca_protocol::methods::devices::PairingCancelled {
        massorca_protocol::methods::devices::PairingCancelled { cancelled: 1 }
    }

    /// Every `SecretDecline` field at its usual value; tests override the fields they vary.
    pub fn base_secret_decline() -> massorca_protocol::methods::secrets::SecretDecline {
        massorca_protocol::methods::secrets::SecretDecline {
            request: "request-1".to_owned(),
        }
    }

    /// Every `SecretEntry` field at its usual value; tests override the fields they vary.
    pub fn base_secret_entry() -> massorca_protocol::methods::secrets::SecretEntry {
        massorca_protocol::methods::secrets::SecretEntry {
            scope: String::new(),
            name: String::new(),
            owner_scope: String::new(),
            linked: false,
            linked_scopes: Vec::new(),
            created_at_ms: 1,
            rotated_at_ms: 1,
            used_at_ms: None,
        }
    }

    /// Every `SecretLink` field at its usual value; tests override the fields they vary.
    pub fn base_secret_link() -> massorca_protocol::methods::secrets::SecretLink {
        massorca_protocol::methods::secrets::SecretLink {
            scope: "project:p1".to_owned(),
            name: "OPENAI_API_KEY".to_owned(),
            from_scope: "global".to_owned(),
        }
    }

    /// Every `SecretName` field at its usual value; tests override the fields they vary.
    pub fn base_secret_name() -> massorca_protocol::methods::secrets::SecretName {
        massorca_protocol::methods::secrets::SecretName {
            scope: "project:p1".to_owned(),
            name: "OPENAI_API_KEY".to_owned(),
        }
    }

    /// Every `SecretRemoved` field at its usual value; tests override the fields they vary.
    pub fn base_secret_removed() -> massorca_protocol::methods::secrets::SecretRemoved {
        massorca_protocol::methods::secrets::SecretRemoved {
            scope: "global".to_owned(),
            name: "SHARED".to_owned(),
            links_removed: Vec::new(),
        }
    }

    /// Every `SecretRequest` field at its usual value; tests override the fields they vary.
    pub fn base_secret_request() -> massorca_protocol::methods::secrets::SecretRequest {
        massorca_protocol::methods::secrets::SecretRequest {
            id: String::new(),
            scope: String::new(),
            name: String::new(),
            reason: "the agent needs it to call the API".to_owned(),
            session: None,
            state: "pending".to_owned(),
            created_at_ms: 1,
            resolved_at_ms: None,
        }
    }

    /// Every `SecretSet` field at its usual value; tests override the fields they vary.
    pub fn base_secret_set() -> massorca_protocol::methods::secrets::SecretSet {
        massorca_protocol::methods::secrets::SecretSet {
            scope: "global".to_owned(),
            name: "TOKEN".to_owned(),
            value: "hidden-test-value".to_owned(),
            replace: false,
        }
    }

    /// Every `SecretStatus` field at its usual value; tests override the fields they vary.
    pub fn base_secret_status() -> massorca_protocol::methods::secrets::SecretStatus {
        massorca_protocol::methods::secrets::SecretStatus {
            protection: "file".into(),
            state: "ready".into(),
            count: 1,
            name_clashes: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::agents::{Activity, PackageState};

    use super::fixtures::{agent, agent_kind, project, queued, team, workspace};
    use super::*;
    use crate::service::extensions::HostListing;

    #[test]
    fn a_usage_refresh_answer_names_only_its_rows_and_keeps_the_rest_of_the_list() {
        use massorca_protocol::methods::usage::{
            AccountUsage, HOST_ACCOUNT, UsageList, UsageState,
        };
        let row = |kind: &str, account: &str, state: UsageState| AccountUsage {
            state,
            ..AccountUsage::pending(kind, account, "")
        };
        let mut state = StoreState::default();
        let now = Instant::now();
        state.apply(
            StoreUpdate::UsageResync(UsageList::on(vec![
                row("claude", "a-1", UsageState::Ok),
                row("codex", "a-2", UsageState::Ok),
                row("antigravity", HOST_ACCOUNT, UsageState::UpdateRequired),
            ])),
            now,
        );
        // A refresh from the Antigravity ring answers with the one row it selected, by kind and account.
        state.apply(
            StoreUpdate::UsageRefreshed(UsageList::on(vec![row(
                "antigravity",
                HOST_ACCOUNT,
                UsageState::UpdateRequired,
            )])),
            now,
        );
        let held: Vec<(&str, &str)> = state
            .usage
            .as_ref()
            .expect("the list the connect read stays")
            .accounts
            .iter()
            .map(|account| (account.kind.as_str(), account.account.as_str()))
            .collect();
        assert_eq!(
            held,
            [
                ("claude", "a-1"),
                ("codex", "a-2"),
                ("antigravity", HOST_ACCOUNT)
            ]
        );
    }

    #[test]
    fn a_usage_refresh_of_one_host_row_keeps_the_host_row_of_another_kind() {
        use massorca_protocol::methods::usage::{
            AccountUsage, HOST_ACCOUNT, UsageList, UsageState,
        };
        let host = |kind: &str, state: UsageState| AccountUsage {
            state,
            ..AccountUsage::pending(kind, HOST_ACCOUNT, "")
        };
        let mut state = StoreState::default();
        let now = Instant::now();
        state.apply(
            StoreUpdate::UsageResync(UsageList::on(vec![
                host("antigravity", UsageState::UpdateRequired),
                host("gentle-shell", UsageState::Pending),
            ])),
            now,
        );
        state.apply(
            StoreUpdate::UsageRefreshed(UsageList::on(vec![host("gentle-shell", UsageState::Ok)])),
            now,
        );
        let accounts = &state.usage.as_ref().expect("the list stays").accounts;
        assert_eq!(
            accounts.len(),
            2,
            "both host rows stay: they differ by kind"
        );
        assert_eq!(accounts[0].state, UsageState::UpdateRequired);
        assert_eq!(
            accounts[1].state,
            UsageState::Ok,
            "the refreshed row takes its new reading"
        );
    }

    #[test]
    fn a_usage_refresh_answer_waits_for_the_next_full_list_when_none_is_held() {
        use massorca_protocol::methods::usage::{AccountUsage, UsageList, UsageState};
        let mut state = StoreState::default();
        let claude = AccountUsage {
            state: UsageState::Ok,
            ..AccountUsage::pending("claude", "a-1", "")
        };
        state.apply(
            StoreUpdate::UsageRefreshed(UsageList::on(vec![claude])),
            Instant::now(),
        );
        assert!(
            state.usage.is_none(),
            "a partial answer is not a list of this computer"
        );
    }

    #[test]
    fn the_store_holds_whether_the_service_offers_agent_options() {
        let mut state = StoreState::default();
        assert!(
            !state.agent_options,
            "no read yet: neither model nor effort is sent"
        );
        state.apply(StoreUpdate::AgentOptionsOffered(true), Instant::now());
        assert!(state.agent_options);
    }

    #[test]
    fn the_store_holds_whether_the_service_offers_live_agent_options() {
        let mut state = StoreState::default();
        assert!(!state.agent_options_live, "no read yet: no session picker");
        state.apply(StoreUpdate::AgentOptionsLiveOffered(true), Instant::now());
        assert!(state.agent_options_live);
    }

    #[test]
    fn the_store_holds_whether_the_service_offers_agent_chat() {
        let mut state = StoreState::default();
        assert!(
            !state.agent_chat,
            "no read yet: the start page opens on Terminal"
        );
        state.apply(StoreUpdate::AgentChatOffered(true), Instant::now());
        assert!(state.agent_chat);
    }

    #[test]
    fn the_store_holds_whether_the_service_makes_workspace_names_unique() {
        let mut state = StoreState::default();
        assert!(
            !state.workspace_unique_name,
            "no read yet: the client retries"
        );
        state.apply(
            StoreUpdate::WorkspaceUniqueNameOffered(true),
            Instant::now(),
        );
        assert!(state.workspace_unique_name);
    }

    #[test]
    fn the_store_holds_whether_the_service_renames_a_generated_name() {
        let mut state = StoreState::default();
        assert!(
            !state.workspace_rename,
            "no read yet: a derived name is not marked as renamable"
        );
        state.apply(StoreUpdate::WorkspaceRenameOffered(true), Instant::now());
        assert!(state.workspace_rename);
    }

    #[test]
    fn the_store_holds_whether_the_service_offers_agent_fast() {
        let mut state = StoreState::default();
        assert!(!state.agent_fast, "no read yet: Fast stays off");
        state.apply(StoreUpdate::AgentFastOffered(true), Instant::now());
        assert!(state.agent_fast);
    }

    #[test]
    fn the_store_holds_whether_the_service_offers_auto_route() {
        let mut state = StoreState::default();
        assert!(
            !state.auto_route_offered,
            "no read yet: automatic delegation routing stays hidden"
        );
        state.apply(StoreUpdate::AutoRouteOffered(true), Instant::now());
        assert!(state.auto_route_offered);
    }

    fn resynced() -> StoreState {
        let mut state = StoreState::default();
        state.apply(
            StoreUpdate::Resync {
                projects: vec![project("p2", "zeta"), project("p1", "alpha")],
                workspaces: vec![
                    workspace("w2", "p1", "later", 20),
                    workspace("w1", "p1", "first", 10),
                ],
            },
            Instant::now(),
        );
        state
    }

    #[test]
    fn a_resync_replaces_everything_and_orders_it() {
        let state = resynced();
        let names: Vec<&str> = state.projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["alpha", "zeta"]);
        let ids: Vec<&str> = state.workspaces.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(ids, vec!["w1", "w2"]);
        assert!(state.loaded);
    }

    fn setting(key: &str, value: &str) -> ConfigValue {
        ConfigValue {
            owner: DEFAULT_OWNER.into(),
            key: key.into(),
            value: value.into(),
            ..Default::default()
        }
    }

    fn setting_text(state: &StoreState, key: &str) -> Option<String> {
        state
            .config_value(key)
            .and_then(|value| value.value.as_str().map(str::to_owned))
    }

    #[test]
    fn a_config_resync_replaces_the_values_the_store_held() {
        let mut state = StoreState::default();
        state.apply(
            StoreUpdate::ConfigResync(vec![setting("appearance.theme", "dark")]),
            Instant::now(),
        );
        state.apply(
            StoreUpdate::ConfigResync(vec![setting("appearance.theme", "light")]),
            Instant::now(),
        );
        assert_eq!(state.config.len(), 1);
        assert_eq!(
            setting_text(&state, "appearance.theme").as_deref(),
            Some("light")
        );
    }

    #[test]
    fn a_changed_setting_replaces_its_own_value_and_keeps_the_others() {
        let mut state = StoreState::default();
        state.apply(
            StoreUpdate::ConfigResync(vec![
                setting("appearance.theme", "system"),
                setting("workspaces.default_root", "C:/old"),
            ]),
            Instant::now(),
        );
        state.apply(
            StoreUpdate::ConfigChanged(setting("appearance.theme", "light")),
            Instant::now(),
        );
        assert_eq!(state.config.len(), 2);
        assert_eq!(
            setting_text(&state, "appearance.theme").as_deref(),
            Some("light")
        );
        assert_eq!(
            setting_text(&state, "workspaces.default_root").as_deref(),
            Some("C:/old")
        );
    }

    #[test]
    fn a_changed_setting_the_store_has_not_listed_is_added() {
        let mut state = StoreState::default();
        state.apply(
            StoreUpdate::ConfigChanged(setting("appearance.theme", "dark")),
            Instant::now(),
        );
        assert_eq!(
            setting_text(&state, "appearance.theme").as_deref(),
            Some("dark")
        );
    }

    #[test]
    fn a_setting_of_another_owner_is_not_the_core_setting() {
        let mut state = StoreState::default();
        let mut other = setting("appearance.theme", "light");
        other.owner = "plugin".into();
        state.apply(StoreUpdate::ConfigChanged(other), Instant::now());
        assert!(state.config_value("appearance.theme").is_none());
    }

    #[test]
    fn a_second_resync_drops_what_the_service_no_longer_has() {
        let mut state = resynced();
        state.apply(
            StoreUpdate::Resync {
                projects: vec![project("p1", "alpha")],
                workspaces: Vec::new(),
            },
            Instant::now(),
        );
        assert_eq!(state.projects.len(), 1);
        assert!(state.workspaces.is_empty());
    }

    #[test]
    fn a_changed_workspace_replaces_the_row_with_the_same_id() {
        let mut state = resynced();
        let mut renamed = workspace("w1", "p1", "first", 10);
        renamed.missing = true;
        state.apply(StoreUpdate::WorkspaceChanged(renamed), Instant::now());
        assert_eq!(state.workspaces.len(), 2);
        assert!(state.workspace("w1").is_some_and(|w| w.missing));
    }

    #[test]
    fn a_new_workspace_lands_after_older_ones() {
        let mut state = resynced();
        state.apply(
            StoreUpdate::WorkspaceChanged(workspace("w3", "p1", "newest", 30)),
            Instant::now(),
        );
        assert_eq!(state.workspaces.last().map(|w| w.id.as_str()), Some("w3"));
    }

    #[test]
    fn a_gone_workspace_or_project_is_dropped_and_an_unknown_id_is_ignored() {
        let mut state = resynced();
        state.apply(StoreUpdate::WorkspaceGone("w1".into()), Instant::now());
        state.apply(StoreUpdate::WorkspaceGone("nope".into()), Instant::now());
        state.apply(StoreUpdate::ProjectGone("p2".into()), Instant::now());
        assert_eq!(state.workspaces.len(), 1);
        assert_eq!(state.projects.len(), 1);
    }

    #[test]
    fn an_archived_workspace_update_keeps_the_workspace_with_its_archived_flag() {
        let mut state = resynced();
        let mut archived = workspace("w1", "p1", "first", 10);
        archived.archived = true;
        archived.pinned = true;
        state.apply(StoreUpdate::WorkspaceChanged(archived), Instant::now());
        assert!(
            state
                .workspace("w1")
                .is_some_and(|w| w.archived && w.pinned)
        );
        assert_eq!(state.workspaces.len(), 2);

        let mut unarchived = workspace("w1", "p1", "first", 10);
        unarchived.archived = false;
        unarchived.pinned = false;
        state.apply(StoreUpdate::WorkspaceChanged(unarchived), Instant::now());
        assert!(
            state
                .workspace("w1")
                .is_some_and(|w| !w.archived && !w.pinned)
        );
    }

    #[test]
    fn workspace_archive_and_pin_capabilities_are_recorded_in_state() {
        let mut state = StoreState::default();
        assert!(!state.workspace_archive);
        assert!(!state.workspace_pin);
        state.apply(StoreUpdate::WorkspaceArchiveOffered(true), Instant::now());
        state.apply(StoreUpdate::WorkspacePinOffered(true), Instant::now());
        assert!(state.workspace_archive);
        assert!(state.workspace_pin);
    }

    #[test]
    fn a_normal_workspace_update_still_applies() {
        let mut state = resynced();
        state.apply(
            StoreUpdate::WorkspaceChanged(workspace("w1", "p1", "renamed", 10)),
            Instant::now(),
        );
        assert!(state.workspace("w1").is_some_and(|w| w.name == "renamed"));
        assert_eq!(state.workspaces.len(), 2);
    }

    #[test]
    fn an_added_project_lands_in_name_order() {
        let mut state = resynced();
        state.apply(
            StoreUpdate::ProjectChanged(project("p3", "middle")),
            Instant::now(),
        );
        let names: Vec<&str> = state.projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["alpha", "middle", "zeta"]);
    }

    #[test]
    fn agent_sessions_resync_replaces_them_oldest_first() {
        let now = Instant::now();
        let mut state = StoreState::default();
        state.apply(
            StoreUpdate::AgentsResync(vec![agent("s2", "w1", 20), agent("s1", "w1", 10)]),
            now,
        );
        let ids: Vec<&str> = state.agents.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["s1", "s2"]);
        state.apply(StoreUpdate::AgentsResync(vec![agent("s3", "w1", 30)]), now);
        assert_eq!(
            state.agents.len(),
            1,
            "a resync drops what the service no longer lists"
        );
    }

    #[test]
    fn a_model_listing_adds_the_listed_models_after_the_declared_ones() {
        use massorca_protocol::methods::agents::{
            AgentModel, AgentModels, KindModel, KindModelChoice, ModelSource,
        };
        let now = Instant::now();
        let mut kind = agent_kind("claude", "Claude", PackageState::Enabled);
        kind.model = Some(KindModel {
            listing: None,
            choices: vec![KindModelChoice {
                default_effort: None,
                variants: Vec::new(),
                id: "opus".into(),
                label: "Opus".into(),
                ..crate::service::fixtures::base_kind_model_choice()
            }],
        });
        let mut state = StoreState::default();
        state.apply(StoreUpdate::AgentKindsResync(vec![kind]), now);
        let listed = |id: &str, source: ModelSource| AgentModel {
            default_effort: None,
            variants: Vec::new(),
            id: id.into(),
            label: id.into(),
            default: false,
            efforts: None,
            source,
        };
        state.apply(
            StoreUpdate::AgentModelsRead {
                kind: "claude".to_owned(),
                listing: AgentModels {
                    models: vec![
                        listed("opus", ModelSource::Declared),
                        listed("haiku", ModelSource::Discovered),
                    ],
                    fetched_at_ms: Some(1),
                    error: None,
                    featured: None,
                },
            },
            now,
        );
        let model_ids = |kinds: &[AgentKind]| -> Vec<String> {
            kinds[0].model.as_ref().map_or_else(Vec::new, |model| {
                model
                    .choices
                    .iter()
                    .map(|choice| choice.id.clone())
                    .collect()
            })
        };
        assert_eq!(
            model_ids(&state.agent_kinds),
            ["opus", "haiku"],
            "the listed model follows the declared one"
        );
        assert_eq!(
            model_ids(&state.declared_agent_kinds),
            ["opus"],
            "the declared kind keeps what the service declared"
        );
    }

    #[test]
    fn agent_kinds_resync_replaces_what_the_service_declared() {
        let now = Instant::now();
        let mut state = StoreState::default();
        assert!(state.agent_kinds.is_empty(), "no kinds before a connect");
        state.apply(
            StoreUpdate::AgentKindsResync(vec![agent_kind(
                "claude",
                "Claude",
                PackageState::Enabled,
            )]),
            now,
        );
        state.apply(
            StoreUpdate::AgentKindsResync(vec![agent_kind(
                "codex",
                "Codex",
                PackageState::Available,
            )]),
            now,
        );
        let ids: Vec<&str> = state.agent_kinds.iter().map(|k| k.id.as_str()).collect();
        assert_eq!(
            ids,
            ["codex"],
            "a resync drops the kinds it no longer lists"
        );
    }

    #[test]
    fn each_kinds_chat_support_is_held_as_the_service_lists_it() {
        let now = Instant::now();
        let mut state = StoreState::default();
        let claude = KindChat {
            version: Some("2.2.0".to_owned()),
            range: Some(">=2.1.0, <2.3.0".to_owned()),
            ..crate::service::fixtures::base_kind_chat()
        };
        state.apply(
            StoreUpdate::AgentKindChatResync(BTreeMap::from([(
                "claude".to_owned(),
                claude.clone(),
            )])),
            now,
        );
        assert_eq!(state.agent_kind_chat.get("claude"), Some(&claude));
        state.apply(StoreUpdate::AgentKindChatResync(BTreeMap::new()), now);
        assert!(
            state.agent_kind_chat.is_empty(),
            "a resync drops the chat support of the kinds it no longer lists"
        );
    }

    #[test]
    fn a_resync_keeps_the_unlisted_children_the_service_lists() {
        let now = Instant::now();
        let mut state = StoreState::default();
        let mut worker = agent("worker", "w2", 20);
        worker.parent_id = Some("lead".into());
        worker.unlisted = true;
        state.apply(StoreUpdate::AgentChanged(Box::new(worker.clone())), now);
        state.apply(
            StoreUpdate::AgentsResync(vec![agent("lead", "w1", 10), worker.clone()]),
            now,
        );
        let ids: Vec<&str> = state.agents.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["lead", "worker"]);
        assert!(state.agents[1].unlisted);
        assert_eq!(state.agents[1].parent_id.as_deref(), Some("lead"));
    }

    #[test]
    fn a_changed_session_replaces_its_record_and_a_gone_one_is_dropped() {
        let now = Instant::now();
        let mut state = StoreState::default();
        state.apply(StoreUpdate::AgentsResync(vec![agent("s1", "w1", 10)]), now);
        let mut working = agent("s1", "w1", 10);
        working.activity = Some(Activity {
            at_ms: 11,
            ..crate::service::fixtures::base_activity()
        });
        state.apply(StoreUpdate::AgentChanged(Box::new(working.clone())), now);
        assert_eq!(state.agents, vec![working]);
        state.apply(
            StoreUpdate::AgentChanged(Box::new(agent("s2", "w1", 20))),
            now,
        );
        state.apply(StoreUpdate::AgentGone("s1".into()), now);
        state.apply(StoreUpdate::AgentGone("nope".into()), now);
        let ids: Vec<&str> = state.agents.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["s2"]);
    }

    #[test]
    fn agent_gone_evicts_the_deleted_agents_terminal_from_store_terminals() {
        let now = Instant::now();
        let mut state = StoreState::default();
        let mut s1 = agent("s1", "w1", 10);
        s1.terminal_id = Some("t-agent".to_owned());
        state.apply(StoreUpdate::AgentsResync(vec![s1]), now);
        let mut t_agent = crate::service::fixtures::base_terminal();
        t_agent.id = "t-agent".to_owned();
        let mut t_plain = crate::service::fixtures::base_terminal();
        t_plain.id = "t-plain".to_owned();
        state.apply(StoreUpdate::TerminalsResync(vec![t_agent, t_plain]), now);

        state.apply(StoreUpdate::AgentGone("s1".into()), now);

        let terminal_ids: Vec<&str> = state.terminals.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(terminal_ids, vec!["t-plain"]);
    }

    #[test]
    fn the_time_the_link_went_down_is_kept_until_it_is_back() {
        let mut state = StoreState::default();
        let up = ConnectionState::Connected {
            server: "s".into(),
            version: "1".into(),
        };
        let t0 = Instant::now();
        state.apply(StoreUpdate::Connection(up.clone()), t0);
        assert_eq!(state.down_since, None);
        let down = ConnectionState::Reconnecting {
            attempt: 1,
            retry_at: t0,
        };
        state.apply(StoreUpdate::Connection(down.clone()), t0);
        let later = t0 + std::time::Duration::from_secs(3);
        state.apply(StoreUpdate::Connection(down), later);
        assert_eq!(
            state.down_since,
            Some(t0),
            "a second down state keeps the first stamp"
        );
        state.apply(StoreUpdate::Connection(up), later);
        assert_eq!(state.down_since, None);
    }

    #[test]
    fn a_stale_teams_read_never_replaces_a_newer_one() {
        let mut state = StoreState::default();
        let read = |number, name: &str| TeamsRead {
            number,
            teams: Ok(vec![team("t1", name)]),
        };
        state.apply(StoreUpdate::Teams(read(2, "newer")), Instant::now());
        state.apply(StoreUpdate::Teams(read(1, "older")), Instant::now());
        let names: Vec<&str> = state
            .teams
            .iter()
            .flatten()
            .map(|record| record.team.name.as_str())
            .collect();
        assert_eq!(names, ["newer"]);
        let refused = TeamsRead {
            number: 3,
            teams: Err(Refusal::unavailable("no teams")),
        };
        state.apply(StoreUpdate::Teams(refused), Instant::now());
        assert!(state.teams.is_none());
    }

    fn host(name: &str) -> HostRecord {
        HostRecord {
            name: name.into(),
            addresses: vec!["100.64.0.10:7347".into()],
            scopes: vec!["read".into()],
            ..crate::service::fixtures::base_host_record()
        }
    }

    fn entry<'a>(state: &'a StoreState, name: &str) -> &'a HostEntry {
        state
            .hosts
            .iter()
            .find(|entry| entry.record.name == name)
            .expect("the host is listed")
    }

    #[test]
    fn a_host_check_changes_only_the_host_it_names_and_a_refresh_keeps_the_last_answer() {
        let mut state = StoreState::default();
        let t0 = Instant::now();
        state.apply(StoreUpdate::HostsResync(vec![host("vps"), host("nas")]), t0);
        assert!(state.hosts.iter().all(|e| e.link == HostLink::Checking));

        let connected = HostLink::Connected {
            server: "vps-server".into(),
            version: "0.1.0".into(),
        };
        state.apply(
            StoreUpdate::HostLinkChanged {
                name: "vps".into(),
                link: connected.clone(),
            },
            t0,
        );
        state.apply(
            StoreUpdate::HostLinkChanged {
                name: "unlisted".into(),
                link: HostLink::Unreachable("x".into()),
            },
            t0,
        );
        assert_eq!(entry(&state, "vps").link, connected);
        assert_eq!(entry(&state, "vps").last_connected, Some(t0));
        assert_eq!(entry(&state, "nas").link, HostLink::Checking);

        let later = t0 + std::time::Duration::from_secs(300);
        let unreachable = HostLink::Unreachable("The host is unreachable: timed out".into());
        state.apply(
            StoreUpdate::HostLinkChanged {
                name: "vps".into(),
                link: unreachable.clone(),
            },
            later,
        );
        state.apply(StoreUpdate::HostsResync(vec![host("vps")]), later);
        assert_eq!(state.hosts.len(), 1, "a host no longer listed is dropped");
        assert_eq!(entry(&state, "vps").link, unreachable);
        assert_eq!(
            entry(&state, "vps").last_connected,
            Some(t0),
            "the last time it answered is kept"
        );
    }

    #[test]
    fn a_paired_hosts_git_is_preserved_across_resync_and_cleared_on_disconnect() {
        let mut state = StoreState::default();
        let t0 = Instant::now();
        state.apply(StoreUpdate::HostsResync(vec![host("vps")]), t0);
        let present = ServiceGitStatus::Present {
            version: "2.49.0".to_owned(),
        };
        state.apply(
            StoreUpdate::HostGit {
                name: "vps".into(),
                result: Ok(Some(present.clone())),
            },
            t0,
        );
        state.apply(
            StoreUpdate::HostLinkChanged {
                name: "vps".into(),
                link: HostLink::Connected {
                    server: "vps-server".into(),
                    version: "0.1.0".into(),
                },
            },
            t0,
        );
        assert_eq!(entry(&state, "vps").git, Some(Ok(Some(present.clone()))));

        state.apply(StoreUpdate::HostsResync(vec![host("vps")]), t0);
        assert_eq!(entry(&state, "vps").git, Some(Ok(Some(present))));

        state.apply(
            StoreUpdate::HostLinkChanged {
                name: "vps".into(),
                link: HostLink::Reconnecting {
                    reason: "The host is unreachable: timed out".into(),
                    attempt: 1,
                    retry_at: t0 + std::time::Duration::from_secs(5),
                },
            },
            t0,
        );
        assert_eq!(entry(&state, "vps").git, None);
    }

    #[test]
    fn a_session_report_for_a_host_this_computer_forgot_brings_no_group_back() {
        let mut state = StoreState::default();
        let t0 = Instant::now();
        state.apply(
            StoreUpdate::HostsResync(vec![host("vps"), host("gone")]),
            t0,
        );
        state.apply(StoreUpdate::HostsResync(vec![host("vps")]), t0);
        let report = |name: &str| {
            StoreUpdate::HostSessions(HostSessionsRead {
                host: name.to_owned(),
                request: 1,
                answer: None,
            })
        };

        state.apply(report("gone"), t0);
        assert!(
            !state.host_sessions.contains_key("gone"),
            "a removed host's sessions stay removed"
        );
        state.apply(report("vps"), t0);
        assert!(state.host_sessions.contains_key("vps"));
    }

    #[test]
    fn a_failed_connection_says_what_the_host_refused_in_a_sentence() {
        assert_eq!(
            HostLink::from_error(&ClientError::HostUnreachable("timed out".into())),
            HostLink::Unreachable("The host is unreachable: timed out".into())
        );
        let revoked = ClientError::Handshake {
            error: Box::new(massorca_protocol::ErrorBody::new(
                codes::AUTH_DEVICE_REVOKED,
                "this device's access was revoked; pair it again to reconnect",
            )),
            supported: None,
        };
        assert_eq!(
            HostLink::from_error(&revoked),
            HostLink::SignInNeeded(
                "This device's access was revoked; pair it again to reconnect".into()
            )
        );
        assert!(matches!(
            HostLink::from_error(&ClientError::ServerIdentityMismatch(Box::new(
                massorca_client::IdentityMismatch { trusted_from: massorca_client::TrustedFrom::Pairing, actual: Some("sha256:new".into()), ..crate::service::fixtures::base_identity_mismatch() }
            ))),
            HostLink::Failed(message)
                if message.starts_with("Vps presented a different server key")
                    && message.contains("sha256:new")
        ));
    }

    #[test]
    fn devices_and_network_replace_what_was_read_before() {
        let mut state = StoreState::default();
        assert_eq!(state.devices, None);
        state.apply(StoreUpdate::Devices(Ok(Vec::new())), Instant::now());
        assert_eq!(state.devices, Some(Ok(Vec::new())));
        state.apply(
            StoreUpdate::Devices(Err(Refusal::unavailable("gone"))),
            Instant::now(),
        );
        assert_eq!(state.devices, Some(Err(Refusal::unavailable("gone"))));
        assert_eq!(state.network, None);
    }

    #[test]
    fn this_computers_git_answer_replaces_the_one_held() {
        let mut state = StoreState::default();
        assert_eq!(state.service_git, None);
        let present = ServiceGitStatus::Present {
            version: "2.49.0".to_owned(),
        };
        state.apply(
            StoreUpdate::ServiceGit(Ok(Some(present.clone()))),
            Instant::now(),
        );
        assert_eq!(state.service_git, Some(Ok(Some(present))));
        state.apply(
            StoreUpdate::ServiceGit(Err(Refusal::unavailable("gone"))),
            Instant::now(),
        );
        assert_eq!(state.service_git, Some(Err(Refusal::unavailable("gone"))));
    }

    #[test]
    fn a_vault_answer_replaces_only_the_part_it_names() {
        let mut state = StoreState::default();
        let status = SecretStatus {
            ..crate::service::fixtures::base_secret_status()
        };
        let now = Instant::now();
        state.apply(
            StoreUpdate::Secrets(SecretsUpdate::Status(Ok(status.clone()))),
            now,
        );
        state.apply(
            StoreUpdate::Secrets(SecretsUpdate::List(Ok(Vec::new()))),
            now,
        );
        assert_eq!(state.secrets.status, Some(Ok(status)));
        assert_eq!(state.secrets.list, Some(Ok(Vec::new())));

        let gone = Refusal::unavailable("the service cannot be reached right now");
        state.apply(
            StoreUpdate::Secrets(SecretsUpdate::Status(Err(gone.clone()))),
            now,
        );
        assert_eq!(state.secrets.status, Some(Err(gone)));
        assert_eq!(state.secrets.list, Some(Ok(Vec::new())), "the list stays");
    }

    fn queue(session: &str, items: Vec<QueuedPrompt>) -> AgentQueueList {
        AgentQueueList {
            session: session.into(),
            items,
        }
    }

    #[test]
    fn a_service_without_the_queue_holds_none_and_ignores_queue_changes() {
        let now = Instant::now();
        let mut state = StoreState::default();
        state.apply(StoreUpdate::AgentQueuesResync(None), now);
        state.apply(
            StoreUpdate::AgentQueueChanged(queue("s1", vec![queued("q1", "s1", 1)])),
            now,
        );
        assert_eq!(state.agent_queues, None);
    }

    #[test]
    fn a_queue_change_replaces_the_sessions_queue_and_an_empty_or_gone_one_leaves() {
        let now = Instant::now();
        let mut state = StoreState::default();
        state.apply(
            StoreUpdate::AgentQueuesResync(Some(vec![
                queue("s1", vec![queued("q1", "s1", 1)]),
                queue("s2", Vec::new()),
            ])),
            now,
        );
        let held = |state: &StoreState| {
            state
                .agent_queues
                .as_ref()
                .map(|queues| queues.keys().cloned().collect::<Vec<_>>())
        };
        assert_eq!(held(&state), Some(vec!["s1".to_owned()]));
        state.apply(
            StoreUpdate::AgentQueueChanged(queue(
                "s2",
                vec![queued("q2", "s2", 1), queued("q3", "s2", 2)],
            )),
            now,
        );
        assert_eq!(
            state
                .agent_queues
                .as_ref()
                .and_then(|q| q.get("s2"))
                .map(Vec::len),
            Some(2)
        );
        state.apply(StoreUpdate::AgentQueueChanged(queue("s1", Vec::new())), now);
        state.apply(StoreUpdate::AgentGone("s2".into()), now);
        assert_eq!(held(&state), Some(Vec::new()));
    }

    #[test]
    fn a_paired_host_keeps_the_newest_answer_not_the_last_one_to_arrive() {
        let now = Instant::now();
        let mut state = StoreState::default();
        let newest = HostMarketplaceRead {
            host: "vps".into(),
            request: 2,
            listing: HostListing::UpdateNeeded,
        };
        let older = HostMarketplaceRead {
            host: "vps".into(),
            request: 1,
            listing: HostListing::UpdateNeeded,
        };
        state.apply(StoreUpdate::HostMarketplace(newest.clone()), now);
        state.apply(StoreUpdate::HostMarketplace(older), now);
        assert_eq!(state.host_listings.get("vps"), Some(&newest));
    }

    #[test]
    fn marketplace_skills_keep_the_newest_answer_of_each_host() {
        use crate::service::SkillsListing;
        let now = Instant::now();
        let mut state = StoreState::default();
        let answer = |host: Option<&str>, request| SkillsRead {
            host: host.map(str::to_owned),
            request,
            listing: SkillsListing::UpdateNeeded,
        };
        state.apply(StoreUpdate::Skills(answer(None, 2)), now);
        state.apply(StoreUpdate::Skills(answer(None, 1)), now);
        state.apply(StoreUpdate::Skills(answer(Some("vps"), 3)), now);
        assert_eq!(state.skills.get(&None).map(|read| read.request), Some(2));
        assert_eq!(
            state
                .skills
                .get(&Some("vps".to_owned()))
                .map(|read| read.request),
            Some(3)
        );
    }

    #[test]
    fn placement_answers_keep_the_newest_request_of_each_slot() {
        use massorca_protocol::methods::skill_placement::SkillPlacementResult;

        use crate::service::{PlacementAnswer, PlacementOutcome};
        let now = Instant::now();
        let mut state = StoreState::default();
        let result = |name: &str| SkillPlacementResult {
            name: name.to_owned(),
            canonical_path: None,
            agents: Vec::new(),
        };
        let answer =
            |request, outcome| StoreUpdate::SkillPlacement(PlacementAnswer { request, outcome });
        state.apply(answer(2, PlacementOutcome::Changed(result("new"))), now);
        state.apply(answer(1, PlacementOutcome::Preview(result("old"))), now);
        state.apply(answer(3, PlacementOutcome::Managed(Vec::new())), now);
        assert_eq!(state.placement.as_ref().map(|held| held.request), Some(2));
        assert_eq!(state.managed.as_ref().map(|held| held.request), Some(3));
    }

    #[test]
    fn a_bundled_list_answer_keeps_its_own_newest_slot() {
        use crate::service::{PlacementAnswer, PlacementOutcome};
        let now = Instant::now();
        let mut state = StoreState::default();
        let answer =
            |request, outcome| StoreUpdate::SkillPlacement(PlacementAnswer { request, outcome });
        state.apply(answer(4, PlacementOutcome::Bundled(Vec::new())), now);
        state.apply(answer(3, PlacementOutcome::Bundled(Vec::new())), now);
        state.apply(answer(5, PlacementOutcome::Managed(Vec::new())), now);
        assert_eq!(state.bundled.as_ref().map(|held| held.request), Some(4));
        assert_eq!(state.managed.as_ref().map(|held| held.request), Some(5));
        assert!(state.placement.is_none());
    }

    #[test]
    fn a_model_listing_is_in_progress_until_it_answers_or_fails() {
        use massorca_protocol::methods::agents::AgentModels;
        let now = Instant::now();
        let mut state = StoreState::default();
        state.apply(
            StoreUpdate::AgentModelsReading {
                kind: "gentle-shell".to_owned(),
            },
            now,
        );
        assert!(
            state.agent_model_reading.contains("gentle-shell"),
            "a listing being read is in progress"
        );
        state.apply(
            StoreUpdate::AgentModelsReadFailed {
                kind: "gentle-shell".to_owned(),
            },
            now,
        );
        assert!(
            !state.agent_model_reading.contains("gentle-shell"),
            "a read that failed is no longer in progress"
        );
        state.apply(
            StoreUpdate::AgentModelsReading {
                kind: "gentle-shell".to_owned(),
            },
            now,
        );
        state.apply(
            StoreUpdate::AgentModelsRead {
                kind: "gentle-shell".to_owned(),
                listing: AgentModels {
                    models: Vec::new(),
                    fetched_at_ms: Some(1),
                    error: None,
                    featured: None,
                },
            },
            now,
        );
        assert!(
            !state.agent_model_reading.contains("gentle-shell"),
            "an answer ends the read"
        );
    }

    #[test]
    fn workspace_swarm_offered_and_snapshots_update_and_clear_on_disconnect_or_gone() {
        use massorca_protocol::methods::workspace_swarm::{
            WorkspaceSwarmMission, WorkspaceSwarmMissionStatus, WorkspaceSwarmSnapshot,
        };

        let now = Instant::now();
        let mut state = StoreState::default();
        assert!(!state.workspace_swarm_offered);
        assert!(state.workspace_swarms.is_empty());

        state.apply(StoreUpdate::WorkspaceSwarmOffered(true), now);
        assert!(state.workspace_swarm_offered);

        let snap = WorkspaceSwarmSnapshot {
            mission: WorkspaceSwarmMission {
                id: "m1".to_owned(),
                workspace_id: "w1".to_owned(),
                coordinator_session_id: "s1".to_owned(),
                title: "Refactor auth".to_owned(),
                goal: "Split auth module".to_owned(),
                status: WorkspaceSwarmMissionStatus::Active,
                created_at_ms: 10,
                updated_at_ms: 20,
                closed_at_ms: None,
            },
            members: Vec::new(),
            messages: Vec::new(),
            head_seq: 0,
            threads: Vec::new(),
            tasks: Vec::new(),
        };

        state.apply(
            StoreUpdate::WorkspaceSwarmRead {
                coordinator_session_id: "s1".to_owned(),
                swarm: Some(snap.clone()),
            },
            now,
        );
        assert_eq!(state.workspace_swarms.get("s1"), Some(&snap));

        // Reading `None` removes that coordinator's snapshot.
        state.apply(
            StoreUpdate::WorkspaceSwarmRead {
                coordinator_session_id: "s1".to_owned(),
                swarm: None,
            },
            now,
        );
        assert!(!state.workspace_swarms.contains_key("s1"));

        // Re-insert and verify AgentGone removes it.
        state.apply(
            StoreUpdate::WorkspaceSwarmRead {
                coordinator_session_id: "s1".to_owned(),
                swarm: Some(snap.clone()),
            },
            now,
        );
        state.apply(StoreUpdate::AgentGone("s1".to_owned()), now);
        assert!(!state.workspace_swarms.contains_key("s1"));

        // Re-insert and verify WorkspaceGone removes it.
        state.apply(
            StoreUpdate::WorkspaceSwarmRead {
                coordinator_session_id: "s1".to_owned(),
                swarm: Some(snap.clone()),
            },
            now,
        );
        state.apply(StoreUpdate::WorkspaceGone("w1".to_owned()), now);
        assert!(!state.workspace_swarms.contains_key("s1"));

        // Re-insert and verify disconnect clears both offered flag and snapshots.
        state.apply(
            StoreUpdate::WorkspaceSwarmRead {
                coordinator_session_id: "s1".to_owned(),
                swarm: Some(snap),
            },
            now,
        );
        state.apply(StoreUpdate::Connection(ConnectionState::Connecting), now);
        assert!(!state.workspace_swarm_offered);
        assert!(state.workspace_swarms.is_empty());
    }

    #[test]
    fn project_component_overrides_replace_update_and_prune_cleanly() {
        use massorca_protocol::methods::projects::ProjectComponentKind;

        let make_override =
            |project_id: &str,
             kind: ProjectComponentKind,
             component_id: &str,
             enabled: bool,
             updated_at_ms: i64| ProjectComponentOverride {
                project_id: project_id.to_owned(),
                kind,
                component_id: component_id.to_owned(),
                enabled,
                updated_at_ms,
            };

        let mut state = StoreState::default();
        let now = Instant::now();
        state.apply(
            StoreUpdate::Connection(ConnectionState::Connected {
                server: "massorca".into(),
                version: "0.1.0".into(),
            }),
            now,
        );
        state.apply(
            StoreUpdate::Resync {
                projects: vec![project("p1", "alpha"), project("p2", "beta")],
                workspaces: Vec::new(),
            },
            now,
        );

        state.apply(
            StoreUpdate::ProjectComponentOverrides {
                project_id: "p1".to_owned(),
                overrides: vec![make_override(
                    "p1",
                    ProjectComponentKind::Plugin,
                    "acme.engram",
                    true,
                    1,
                )],
            },
            now,
        );
        state.apply(
            StoreUpdate::ProjectComponentOverrideUpdated(make_override(
                "p1",
                ProjectComponentKind::Plugin,
                "acme.engram",
                false,
                2,
            )),
            now,
        );
        state.apply(
            StoreUpdate::ProjectComponentOverrideUpdated(make_override(
                "p1",
                ProjectComponentKind::Mcp,
                "acme.engram/engram",
                true,
                3,
            )),
            now,
        );
        state.apply(
            StoreUpdate::ProjectComponentOverrides {
                project_id: "p2".to_owned(),
                overrides: vec![make_override(
                    "p2",
                    ProjectComponentKind::Mcp,
                    "engram",
                    false,
                    4,
                )],
            },
            now,
        );

        let p1 = state
            .project_component_overrides
            .get("p1")
            .expect("p1 overrides present");
        assert_eq!(p1.len(), 2);
        assert!(p1.iter().any(|ov| {
            ov.kind == ProjectComponentKind::Plugin
                && ov.component_id == "acme.engram"
                && !ov.enabled
        }));
        assert!(p1.iter().any(|ov| {
            ov.kind == ProjectComponentKind::Mcp
                && ov.component_id == "acme.engram/engram"
                && ov.enabled
        }));

        // Empty list clears overrides for that project.
        state.apply(
            StoreUpdate::ProjectComponentOverrides {
                project_id: "p2".to_owned(),
                overrides: Vec::new(),
            },
            now,
        );
        assert!(!state.project_component_overrides.contains_key("p2"));

        // ProjectGone clears that project's overrides.
        state.apply(StoreUpdate::ProjectGone("p1".to_owned()), now);
        assert!(!state.project_component_overrides.contains_key("p1"));
    }
}
