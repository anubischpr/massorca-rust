//! The bridge between the UI thread and the service (decision 0028). One tokio runtime on its own
//! thread owns the connection, every call and every subscription. The UI never touches a tokio
//! socket: it sends commands, awaits oneshot answers, and receives `StoreUpdate`s on an unbounded
//! channel, none of which needs a reactor.

use std::collections::BTreeSet;
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use massorca_client::{Autostart, Client, ClientError, ConnectOptions, HostRecord, Subscription};
use massorca_profile::Profile;
use massorca_protocol::methods::agents::{
    AgentBringBackParams, AgentDelegateParams, AgentDelegated, AgentMarkSeenParams, AgentModeSet,
    AgentOptionsSet, AgentPromptParams, AgentResumeParams, AgentSession, AgentSetModeParams,
    AgentSetOptionsParams, AgentStartParams, BringBackResult, KindSettings, KindSettingsSetParams,
    PromptReceipt,
};
use massorca_protocol::methods::automations::TOPIC_AUTOMATION_CHANGED;
use massorca_protocol::methods::config::{ConfigKey, ConfigList, ConfigSet, ConfigValue};
use massorca_protocol::methods::devices::{
    DeviceInfo, DeviceList, DeviceRevokeParams, NetworkStatus, PairingCancelParams,
    PairingCancelled, PairingCreateParams, PairingCreated,
};
use massorca_protocol::methods::events::{
    ChangeEvent, TOPIC_ACCOUNTS_CHANGED, TOPIC_AGENT_CHANGED, TOPIC_AGENT_QUEUE_CHANGED,
    TOPIC_CONFIG_CHANGED, TOPIC_EXTENSION_DISABLED, TOPIC_EXTENSION_ENABLED,
    TOPIC_EXTENSION_INSTALLED, TOPIC_EXTENSION_REMOVED, TOPIC_ORCHESTRATION_CHANGED,
    TOPIC_PROJECT_ADDED, TOPIC_PROJECT_CHANGED, TOPIC_PROJECT_REMOVED, TOPIC_SECRET_CHANGED,
    TOPIC_SECRET_REQUEST_CHANGED, TOPIC_SECRET_REQUESTED, TOPIC_TASK_CHANGED, TOPIC_TEAM_CHANGED,
    TOPIC_TEAM_ROOM_CHANGED, TOPIC_TEAM_SWARM_CHANGED, TOPIC_WORKSPACE_CREATED,
    TOPIC_WORKSPACE_REMOVED, TOPIC_WORKSPACE_REMOVING, TOPIC_WORKSPACE_SWARM_CHANGED,
    TOPIC_WORKSPACE_UPDATED,
};
use massorca_protocol::methods::git::commit::{
    GitCommitMessage, GitCommitMessageParams, GitCommitParams, GitCommitted,
};
use massorca_protocol::methods::git::diff::{GitDiffFile, GitDiffFileParams};
use massorca_protocol::methods::git::index::{GitDiscardParams, GitDiscarded, GitPathsParams};
use massorca_protocol::methods::git::remote::{
    GitFetchParams, GitFetched, GitPullParams, GitPulled, GitPushParams, GitPushed,
};
use massorca_protocol::methods::projects::{
    self, Project, ProjectAddParams, ProjectComponentOverride, ProjectComponentOverrideList,
    ProjectComponentSetParams, ProjectFolder, ProjectFolderAddParams, ProjectFolderList,
    ProjectFolderRemoveParams, ProjectInspectParams, ProjectInspection, ProjectRef,
    ProjectRemoveParams, ProjectSetBaseParams,
};
use massorca_protocol::methods::tasks::Task;
use massorca_protocol::methods::teams::{Bot, BotAddParams, Team, TeamCreateParams, TeamProject};
use massorca_protocol::methods::workspaces::{
    Workspace, WorkspaceCreateParams, WorkspaceListParams, WorkspaceRef, WorkspaceRemoveParams,
    WorkspaceRemoved,
};
use massorca_protocol::{capabilities, codes};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::sleep;

use super::accounts::{self, AccountCommand, AccountsFreshness};
use super::agent_chat::kind_chats;
use super::agent_forget::{self, ForgetSessionParams};
use super::agent_queue::{self, QueueCommand};
use super::agents;
use super::automations::{self, AutomationCommand};
use super::calendar::{self, CalendarCommand};
use super::chat::{self, ChatCommand, ChatMirrors, ChatWatches};
use super::connection::{
    Backoff, ConnectionState, LocalDaemonMismatch, after_failed_attempt, after_loss, backoff,
    check_local_welcome, check_sibling_binary_freshness,
};
use super::extensions::{self, ExtensionCommand};
use super::files::{self, FileCommand};
use super::git::{self, Freshness, Watches};
use super::history::{self, HistoryCommand};
use super::model_listings::{self, ModelListingCommand};
use massorca_core_remote::bootstrap::RemoteMachine;

use super::host_sessions;
use super::host_terminal::{self, HostAttach};
use super::hosted_services::{self, ServicesCommand};
use super::hosts::{self, HostLoss, HostRemoval, SshAdded, SshFailed, SshHost};
use super::live_hosts::LiveHosts;
use super::refusal::Refusal;
use super::secrets::{self, SecretCommand, SecretsFreshness};
use super::skills;
use super::team_room::{self, RoomCommand};
use super::team_routines::{self, RoutineCommand};
use super::team_swarm::{self, SwarmCommand};
use super::teams::{self, Sequence, TeamCommand};
use super::teamwork::{self, TeamworkCommand};
use super::terminals::{self, TerminalCommand};
use super::update::StoreUpdate;
use super::workspace_swarm::{self, WorkspaceSwarmCommand};

pub(super) const BRIDGE_STOPPED: &str = "The link to the service has stopped.";
/// The fast speed of `agent.start`, which no service ships yet; it must match the service's name when one does.
const AGENT_FAST_CAPABILITY: &str = "agent-fast/1";
const STALE_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
const STALE_LOCK_RELEASE_TIMEOUT: Duration = Duration::from_secs(12);
const STALE_LOCK_POLL: Duration = Duration::from_millis(50);

/// Who the desktop says it is in the handshake, and whether it may start the service.
pub fn connect_options(autostart: Option<Autostart>) -> ConnectOptions {
    let mut options = ConnectOptions::new(hosts::peer());
    options.autostart = autostart;
    options
}

pub(crate) enum Command {
    RetryNow,
    Create {
        params: WorkspaceCreateParams,
        reply: oneshot::Sender<Result<Workspace, Refusal>>,
    },
    /// `git.branches` for one workspace: the local branch names, the current one first.
    GitBranches {
        workspace: String,
        reply: oneshot::Sender<
            Result<Vec<massorca_protocol::methods::git::branch::GitBranch>, Refusal>,
        >,
    },
    /// `git.branches` for a project's own checkout, with no workspace (`git-project-branches/1`).
    GitProjectBranches {
        project: String,
        reply: oneshot::Sender<
            Result<Vec<massorca_protocol::methods::git::branch::GitBranch>, Refusal>,
        >,
    },
    /// `git.file_content`: one side of a file, as bytes when they fit the cap (GIT-06 image previews).
    GitFileContent {
        params: massorca_protocol::methods::git::diff::GitFileContentParams,
        reply:
            oneshot::Sender<Result<massorca_protocol::methods::git::diff::GitFileContent, Refusal>>,
    },
    /// `usage.refresh`: reads the selected accounts again and answers with their readings (ACC-15, on demand).
    UsageRefresh {
        params: massorca_protocol::methods::usage::UsageParams,
        reply: oneshot::Sender<Result<massorca_protocol::methods::usage::UsageList, Refusal>>,
    },
    /// `service.tools`: the developer tools on this computer; `refresh` detects them again (PLAT-08, GIT-01).
    Tools {
        refresh: bool,
        reply: oneshot::Sender<Result<massorca_protocol::methods::service::ToolList, Refusal>>,
    },
    /// `project.init_git`: turns a folder project into a git project; the answer is the updated project.
    InitGitProject {
        project: String,
        reply: oneshot::Sender<Result<Project, Refusal>>,
    },
    Remove {
        params: WorkspaceRemoveParams,
        reply: oneshot::Sender<Result<WorkspaceRemoved, Refusal>>,
    },
    /// `workspace.archive` or `workspace.unarchive` (`workspace-archive/1`), answered with the workspace.
    WorkspaceArchive {
        workspace: String,
        archived: bool,
        reply: oneshot::Sender<Result<Workspace, Refusal>>,
    },
    /// `workspace.pin` or `workspace.unpin` (`workspace-pin/1`), answered with the workspace.
    WorkspacePin {
        workspace: String,
        pinned: bool,
        reply: oneshot::Sender<Result<Workspace, Refusal>>,
    },
    AddProject {
        params: ProjectAddParams,
        reply: oneshot::Sender<Result<Project, Refusal>>,
    },
    CloneProject {
        params: massorca_protocol::methods::projects::ProjectCloneParams,
        reply: oneshot::Sender<Result<Project, Refusal>>,
    },
    ProjectGithubAccountGet {
        project: String,
        reply: oneshot::Sender<
            Result<massorca_protocol::methods::projects::ProjectGithubAccount, Refusal>,
        >,
    },
    ProjectGithubAccountSet {
        params: massorca_protocol::methods::projects::ProjectGithubAccountSetParams,
        reply: oneshot::Sender<
            Result<massorca_protocol::methods::projects::ProjectGithubAccount, Refusal>,
        >,
    },
    UpdateProject {
        params: massorca_protocol::methods::projects::ProjectUpdateParams,
        reply: oneshot::Sender<Result<Project, Refusal>>,
    },
    /// `project.inspect`, answered on its oneshot: what a path would register as.
    InspectProject {
        params: ProjectInspectParams,
        reply: oneshot::Sender<Result<ProjectInspection, Refusal>>,
    },
    /// `project.remove`, answered on its oneshot with the removed project.
    RemoveProject {
        params: ProjectRemoveParams,
        reply: oneshot::Sender<Result<Project, Refusal>>,
    },
    /// `project.set_base`, answered on its oneshot with the project as it now stands.
    SetProjectBase {
        params: ProjectSetBaseParams,
        reply: oneshot::Sender<Result<Project, Refusal>>,
    },
    /// `project.folders.list`, answered with additional folders attached to the project.
    ProjectFoldersList {
        project: String,
        reply: oneshot::Sender<Result<ProjectFolderList, Refusal>>,
    },
    /// `project.folders.add`, answered with the newly attached folder.
    ProjectFoldersAdd {
        params: ProjectFolderAddParams,
        reply: oneshot::Sender<Result<ProjectFolder, Refusal>>,
    },
    /// `project.folders.remove`, answered with the remaining folders.
    ProjectFoldersRemove {
        params: ProjectFolderRemoveParams,
        reply: oneshot::Sender<Result<ProjectFolderList, Refusal>>,
    },
    /// `project.components.list`, answered with per-project component overrides.
    ProjectComponentsList {
        project: String,
        reply: oneshot::Sender<Result<ProjectComponentOverrideList, Refusal>>,
    },
    /// `project.components.set`, answered with the updated component override.
    ProjectComponentsSet {
        params: ProjectComponentSetParams,
        reply: oneshot::Sender<Result<ProjectComponentOverride, Refusal>>,
    },
    ListConfig {
        reply: oneshot::Sender<Result<ConfigList, Refusal>>,
    },
    Terminal(TerminalCommand),
    /// A Bot Teams write, answered on its oneshot.
    Team(TeamCommand),
    /// A team's Conference room: a read, or a post answered on its oneshot (decision 0102).
    Room(RoomCommand),
    /// A team routine call: a write answered on its oneshot, or a run history read.
    Routine(RoutineCommand),
    /// A Bot Teams Swarm Mode call (`team-swarm/1`).
    Swarm(SwarmCommand),
    /// A Workspace `/massorca:swarm` call (`workspace-swarm/1`).
    WorkspaceSwarm(WorkspaceSwarmCommand),
    /// A Teamwork orchestration call (`orchestration/2` + `teamwork/1`).
    Teamwork(TeamworkCommand),
    /// A Marketplace extension call, answered on its oneshot.
    Extension(ExtensionCommand),
    /// A scheduled automation call (decision 0123), answered on its oneshot.
    Automation(AutomationCommand),
    /// A calendar call (decision 0124), answered on its oneshot.
    Calendar(CalendarCommand),
    /// A local conversation history call (`history/1`, `history-import/1`), answered on its oneshot.
    History(HistoryCommand),
    /// A workspace file list/search call (`files/1`, `file-search/1`), answered on its oneshot.
    Files(FileCommand),
    /// A paired host's Marketplace lists, read on the host's live connection; answered as a store update.
    HostRead {
        host: String,
        request: u64,
    },
    /// A Marketplace call on a paired host, answered on its oneshot; a write's host lists follow as a store update.
    HostExtension {
        host: String,
        request: u64,
        command: ExtensionCommand,
    },
    /// Discovers This computer's skills; the answer is a store update tagged with `request`.
    Skills {
        request: u64,
        refresh: bool,
    },
    /// Discovers a paired host's skills on its live connection; the answer is a store update tagged with `request`.
    HostSkills {
        host: String,
        request: u64,
        refresh: bool,
    },
    /// Previews, places, removes or lists placed skills on This computer; the answer is a store update tagged with `request`.
    SkillPlacement {
        request: u64,
        call: skills::PlacementCall,
    },
    /// `skills.delete_preview` on this computer (`host: None`) or a paired host.
    SkillDeletePreview {
        host: Option<String>,
        skill_ids: Vec<String>,
        reply: oneshot::Sender<
            Result<massorca_protocol::methods::skill_delete::SkillsDeletePreviewResult, Refusal>,
        >,
    },
    /// `skills.delete` on this computer (`host: None`) or a paired host.
    SkillDelete {
        host: Option<String>,
        skill_ids: Vec<String>,
        guard_token: String,
        reply: oneshot::Sender<
            Result<massorca_protocol::methods::skill_delete::SkillsDeleteResult, Refusal>,
        >,
    },
    /// `skills.trash.list` on this computer (`host: None`) or a paired host.
    SkillTrashList {
        host: Option<String>,
        reply: oneshot::Sender<
            Result<Option<Vec<massorca_protocol::methods::skill_delete::SkillTrashEntry>>, Refusal>,
        >,
    },
    /// `skills.trash.restore` on this computer (`host: None`) or a paired host.
    SkillTrashRestore {
        host: Option<String>,
        trash_id: String,
        reply: oneshot::Sender<
            Result<massorca_protocol::methods::skill_delete::SkillsTrashRestoreResult, Refusal>,
        >,
    },
    /// `skills.trash.purge` on this computer (`host: None`) or a paired host.
    SkillTrashPurge {
        host: Option<String>,
        params: massorca_protocol::methods::skill_delete::SkillsTrashPurgeParams,
        reply: oneshot::Sender<
            Result<massorca_protocol::methods::skill_delete::SkillsTrashPurgeResult, Refusal>,
        >,
    },
    Secret(SecretCommand),
    /// A hosted-service call on this computer (`host: None`) or a paired host, answered on its oneshot.
    HostedServices {
        host: Option<String>,
        command: ServicesCommand,
    },
    /// An agent account write, answered on its oneshot.
    Account(AccountCommand),
    AgentModels(ModelListingCommand),
    SetConfig {
        params: ConfigSet,
        reply: oneshot::Sender<Result<ConfigValue, Refusal>>,
    },
    ResetConfig {
        params: ConfigKey,
        reply: oneshot::Sender<Result<ConfigValue, Refusal>>,
    },
    /// `agent.mark_seen`, answered on its oneshot; the store follows the service's `agent.changed` event.
    MarkSeen {
        params: AgentMarkSeenParams,
        reply: oneshot::Sender<Result<AgentSession, Refusal>>,
    },
    BringBack {
        params: AgentBringBackParams,
        reply: oneshot::Sender<Result<BringBackResult, Refusal>>,
    },
    /// `agent.delegate`, answered on its oneshot with the child once the service has started it.
    Delegate {
        params: AgentDelegateParams,
        reply: oneshot::Sender<Result<AgentDelegated, Refusal>>,
    },
    /// `agent.start`, answered on its oneshot once the service has started the session.
    AgentStart {
        params: AgentStartParams,
        reply: oneshot::Sender<Result<AgentSession, Refusal>>,
    },
    /// `agent.prompt`, answered on its oneshot once the service has typed the text into the session.
    AgentPrompt {
        params: AgentPromptParams,
        reply: oneshot::Sender<Result<PromptReceipt, Refusal>>,
    },
    /// `agent.stop` without force, answered on its oneshot with the session as the service has it now.
    AgentStop {
        session: String,
        reply: oneshot::Sender<Result<AgentSession, Refusal>>,
    },
    /// `agent.stop` on a paired host's live connection, answered on its oneshot; never sent to This PC's service.
    HostAgentStop {
        host: String,
        session: String,
        reply: oneshot::Sender<Result<AgentSession, Refusal>>,
    },
    /// A terminal of a paired host, attached over that host's live connection; its items and writes are the attach's.
    HostTerminalAttach(HostAttach),
    /// `agent.forget` with the `agent-archive/1` options, answered on its oneshot once the service has answered.
    AgentForget {
        params: ForgetSessionParams,
        reply: oneshot::Sender<Result<AgentSession, Refusal>>,
    },
    /// `agent.rename` (capability `agent-archive/1`), answered on its oneshot with the session.
    AgentRename {
        session: String,
        title: String,
        reply: oneshot::Sender<Result<AgentSession, Refusal>>,
    },
    /// `agent.archive_session` (capability `agent-archive/1`), answered on its oneshot with the session.
    AgentArchive {
        session: String,
        archived: bool,
        reply: oneshot::Sender<Result<AgentSession, Refusal>>,
    },
    /// `agent.resume`, answered on its oneshot with the session once the service has started its new run.
    AgentResume {
        params: AgentResumeParams,
        reply: oneshot::Sender<Result<AgentSession, Refusal>>,
    },
    AgentSetMode {
        params: AgentSetModeParams,
        reply: oneshot::Sender<Result<AgentModeSet, Refusal>>,
    },
    /// `agent.set_options` (decision 0171), answered with where each changed option took effect.
    AgentSetOptions {
        params: AgentSetOptionsParams,
        reply: oneshot::Sender<Result<AgentOptionsSet, Refusal>>,
    },
    /// `agent.settings.get` (decision 0174): a kind's standing launch settings, with the launch fields it declares.
    AgentSettingsGet {
        kind: String,
        reply: oneshot::Sender<Result<KindSettings, Refusal>>,
    },
    /// `agent.settings.set` (decision 0174), answered with the kind's settings as the service keeps them.
    AgentSettingsSet {
        params: KindSettingsSetParams,
        reply: oneshot::Sender<Result<KindSettings, Refusal>>,
    },
    /// A prompt queue call (decision 0084), answered on its oneshot.
    AgentQueue(QueueCommand),
    /// A chat session call, or a change of the chat session whose transcript is followed (decision 0101).
    Chat(ChatCommand),
    GitDiffFile {
        params: GitDiffFileParams,
        reply: oneshot::Sender<Result<GitDiffFile, Refusal>>,
    },
    GitStage {
        params: GitPathsParams,
        reply: oneshot::Sender<Result<(), Refusal>>,
    },
    GitUnstage {
        params: GitPathsParams,
        reply: oneshot::Sender<Result<(), Refusal>>,
    },
    GitDiscard {
        params: GitDiscardParams,
        reply: oneshot::Sender<Result<GitDiscarded, Refusal>>,
    },
    GitCommit {
        params: GitCommitParams,
        reply: oneshot::Sender<Result<GitCommitted, Refusal>>,
    },
    GitCommitMessage {
        params: GitCommitMessageParams,
        reply: oneshot::Sender<Result<GitCommitMessage, Refusal>>,
    },
    GitFetch {
        params: GitFetchParams,
        reply: oneshot::Sender<Result<GitFetched, Refusal>>,
    },
    GitPull {
        params: GitPullParams,
        reply: oneshot::Sender<Result<GitPulled, Refusal>>,
    },
    GitPush {
        params: GitPushParams,
        reply: oneshot::Sender<Result<GitPushed, Refusal>>,
    },
    /// Follows a workspace's git state until `GitUnwatch`, across reconnects.
    GitWatch {
        workspace: String,
    },
    GitUnwatch {
        workspace: String,
    },
    /// Re-reads the paired hosts and checks each one. Needs no connection to this computer's service.
    RefreshHosts,
    /// Tries one paired host again at once, closing its connection first when it has one.
    ReconnectHost {
        name: String,
    },
    /// Installs the service on an SSH host and pairs with it. Needs no connection to this computer's service.
    AddSshHost {
        host: SshHost,
        reply: oneshot::Sender<Result<SshAdded, SshFailed>>,
    },
    /// Checks an SSH host's machine, installing nothing. Needs no connection to this computer's service.
    ProbeSshHost {
        target: String,
        ssh_args: Vec<String>,
        reply: oneshot::Sender<Result<RemoteMachine, SshFailed>>,
    },
    /// Forgets a paired host, revoking this device there first. Needs no connection to this computer's service.
    RemoveHost {
        name: String,
        reply: oneshot::Sender<Result<HostRemoval, Refusal>>,
    },
    /// Counts what a paired host holds, for the remove confirm. Needs no connection to this computer's service.
    CountHostLoss {
        name: String,
        reply: oneshot::Sender<Result<HostLoss, Refusal>>,
    },
    /// Pairs with the server of an offer and keeps it as a host. Needs no connection to this computer's service.
    AcceptOffer {
        offer: String,
        name: Option<String>,
        reply: oneshot::Sender<Result<HostRecord, Refusal>>,
    },
    ListDevices {
        reply: oneshot::Sender<Result<DeviceList, Refusal>>,
    },
    RevokeDevice {
        params: DeviceRevokeParams,
        reply: oneshot::Sender<Result<DeviceInfo, Refusal>>,
    },
    CreateOffer {
        params: PairingCreateParams,
        reply: oneshot::Sender<Result<PairingCreated, Refusal>>,
    },
    CancelOffer {
        params: PairingCancelParams,
        reply: oneshot::Sender<Result<PairingCancelled, Refusal>>,
    },
    NetworkStatus {
        reply: oneshot::Sender<Result<NetworkStatus, Refusal>>,
    },
}

/// The service's side of a handle made for tests: the calls the UI sent, to answer by hand.
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct Script {
    commands: mpsc::UnboundedReceiver<Command>,
    connection: watch::Sender<ConnectionState>,
    /// A link that no runtime serves, so it never finishes on its own.
    link: LinkCloser,
    _finished: watch::Sender<bool>,
}

#[cfg(test)]
impl Script {
    /// The next call the UI sent, if one is waiting.
    pub(crate) fn next(&mut self) -> Option<Command> {
        self.commands.try_recv().ok()
    }

    /// Moves the link's state, as the bridge does when it connects or loses the service.
    pub(crate) fn set_connection(&self, state: ConnectionState) {
        self.connection.send_replace(state);
    }

    /// The link of this handle, which closing never finishes.
    pub(crate) fn link(&self) -> LinkCloser {
        self.link.clone()
    }

    /// Whether the link of this handle was asked to close.
    pub(crate) fn closing_requested(&self) -> bool {
        self.link.is_closing()
    }
}

/// The UI's side of the link. Clones share it.
#[derive(Clone, Debug)]
pub struct ServiceHandle {
    pub(super) commands: mpsc::UnboundedSender<Command>,
    connection: watch::Receiver<ConnectionState>,
}

impl ServiceHandle {
    /// A handle with no bridge behind it, so a test answers each call itself.
    #[cfg(test)]
    pub(crate) fn scripted() -> (Self, Script) {
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (connection_tx, connection) = watch::channel(ConnectionState::Connecting);
        let (finished_tx, finished) = watch::channel(false);
        (
            Self {
                commands,
                connection,
            },
            Script {
                commands: command_rx,
                connection: connection_tx,
                link: LinkCloser::new(watch::channel(false).0, finished),
                _finished: finished_tx,
            },
        )
    }

    /// The connection state right now.
    pub fn connection(&self) -> ConnectionState {
        self.connection.borrow().clone()
    }

    /// A receiver that wakes on each connection change.
    pub fn watch_connection(&self) -> watch::Receiver<ConnectionState> {
        self.connection.clone()
    }

    /// Resets the backoff and tries to connect at once.
    pub fn retry_now(&self) {
        let _ = self.commands.send(Command::RetryNow);
    }

    /// `workspace.create`. The store changes through the resulting event, not from this answer. The caller sets
    /// `unique_name` and `name_generated` (`workspace-unique-name/1`, `workspace-rename/1`).
    pub async fn create_workspace(
        &self,
        params: WorkspaceCreateParams,
    ) -> Result<Workspace, Refusal> {
        self.ask(|reply| Command::Create { params, reply }).await
    }

    /// `workspace.archive` or `workspace.unarchive` (`workspace-archive/1`, decision 0187).
    /// The store takes the workspace from the answer.
    pub async fn workspace_archive(
        &self,
        workspace: &str,
        archived: bool,
    ) -> Result<Workspace, Refusal> {
        self.ask(|reply| Command::WorkspaceArchive {
            workspace: workspace.to_owned(),
            archived,
            reply,
        })
        .await
    }

    /// `workspace.pin` or `workspace.unpin` (`workspace-pin/1`, decision 0187).
    /// The store takes the workspace from the answer.
    pub async fn workspace_pin(&self, workspace: &str, pinned: bool) -> Result<Workspace, Refusal> {
        self.ask(|reply| Command::WorkspacePin {
            workspace: workspace.to_owned(),
            pinned,
            reply,
        })
        .await
    }

    /// `git.branches` for a workspace: the repository's local branches, the current one first. Branches belong to the
    /// repository, so any workspace of the project lists them all.
    pub async fn git_branches(
        &self,
        workspace: String,
    ) -> Result<Vec<massorca_protocol::methods::git::branch::GitBranch>, Refusal> {
        self.ask(|reply| Command::GitBranches { workspace, reply })
            .await
    }

    /// `git.branches` for a project's own checkout, with no workspace (`git-project-branches/1`).
    pub async fn git_project_branches(
        &self,
        project: String,
    ) -> Result<Vec<massorca_protocol::methods::git::branch::GitBranch>, Refusal> {
        self.ask(|reply| Command::GitProjectBranches { project, reply })
            .await
    }

    /// `git.file_content`: one side of a file, as bytes when they fit the cap (GIT-06 image previews).
    pub async fn git_file_content(
        &self,
        params: massorca_protocol::methods::git::diff::GitFileContentParams,
    ) -> Result<massorca_protocol::methods::git::diff::GitFileContent, Refusal> {
        self.ask(|reply| Command::GitFileContent { params, reply })
            .await
    }

    /// `usage.refresh`: reads the selected accounts again and answers with their readings. The store takes them too.
    pub async fn usage_refresh(
        &self,
        params: massorca_protocol::methods::usage::UsageParams,
    ) -> Result<massorca_protocol::methods::usage::UsageList, Refusal> {
        self.ask(|reply| Command::UsageRefresh { params, reply })
            .await
    }

    /// `service.tools`: the tools on this computer. A `refresh` detects them again; the store takes the answer too.
    pub async fn service_tools(
        &self,
        refresh: bool,
    ) -> Result<massorca_protocol::methods::service::ToolList, Refusal> {
        self.ask(|reply| Command::Tools { refresh, reply }).await
    }

    /// `project.init_git`: turns a folder project into a git project. The project list changes through the
    /// `project.changed` event, and the answer carries the updated project.
    pub async fn init_git_project(&self, project: String) -> Result<Project, Refusal> {
        self.ask(|reply| Command::InitGitProject { project, reply })
            .await
    }

    /// `project.update`. The icon changes through the `project.changed` event, not from this answer.
    pub async fn update_project(
        &self,
        params: massorca_protocol::methods::projects::ProjectUpdateParams,
    ) -> Result<Project, Refusal> {
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(Command::UpdateProject { params, reply })
            .map_err(|_| Refusal::unavailable(BRIDGE_STOPPED))?;
        answer
            .await
            .unwrap_or_else(|_| Err(Refusal::unavailable(BRIDGE_STOPPED)))
    }

    /// `project.add`. The project list changes through the resulting event, not from this answer.
    pub async fn add_project(&self, params: ProjectAddParams) -> Result<Project, Refusal> {
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(Command::AddProject { params, reply })
            .map_err(|_| Refusal::unavailable(BRIDGE_STOPPED))?;
        answer
            .await
            .unwrap_or_else(|_| Err(Refusal::unavailable(BRIDGE_STOPPED)))
    }

    /// `project.clone`, including the per-project GitHub account chosen for the clone.
    pub async fn clone_project(
        &self,
        params: massorca_protocol::methods::projects::ProjectCloneParams,
    ) -> Result<Project, Refusal> {
        self.ask(|reply| Command::CloneProject { params, reply })
            .await
    }

    pub async fn project_github_account_get(
        &self,
        project: String,
    ) -> Result<massorca_protocol::methods::projects::ProjectGithubAccount, Refusal> {
        self.ask(|reply| Command::ProjectGithubAccountGet { project, reply })
            .await
    }

    pub async fn project_github_account_set(
        &self,
        params: massorca_protocol::methods::projects::ProjectGithubAccountSetParams,
    ) -> Result<massorca_protocol::methods::projects::ProjectGithubAccount, Refusal> {
        self.ask(|reply| Command::ProjectGithubAccountSet { params, reply })
            .await
    }

    /// `project.set_base`. A blank base clears it. The project list changes through the resulting event.
    pub async fn set_project_base(&self, params: ProjectSetBaseParams) -> Result<Project, Refusal> {
        self.ask(|reply| Command::SetProjectBase { params, reply })
            .await
    }

    /// `project.remove`. The project list changes through the resulting event, not from this answer.
    pub async fn remove_project(&self, params: ProjectRemoveParams) -> Result<Project, Refusal> {
        self.ask(|reply| Command::RemoveProject { params, reply })
            .await
    }

    /// `project.inspect`: whether `path` is a Git repository or a plain folder, before anything is added. Changes nothing.
    pub async fn inspect_project(&self, path: String) -> Result<ProjectInspection, Refusal> {
        self.ask(|reply| Command::InspectProject {
            params: ProjectInspectParams { path },
            reply,
        })
        .await
    }

    /// `project.folders.list`: additional local or paired-host folders attached to a project.
    pub async fn project_folders_list(
        &self,
        project: String,
    ) -> Result<ProjectFolderList, Refusal> {
        self.ask(|reply| Command::ProjectFoldersList { project, reply })
            .await
    }

    /// `project.folders.add`: attaches an additional local or paired-host folder to a project.
    pub async fn project_folders_add(
        &self,
        params: ProjectFolderAddParams,
    ) -> Result<ProjectFolder, Refusal> {
        self.ask(|reply| Command::ProjectFoldersAdd { params, reply })
            .await
    }

    /// `project.folders.remove`: detaches an additional folder from a project.
    pub async fn project_folders_remove(
        &self,
        params: ProjectFolderRemoveParams,
    ) -> Result<ProjectFolderList, Refusal> {
        self.ask(|reply| Command::ProjectFoldersRemove { params, reply })
            .await
    }

    /// `project.components.list`: per-project Marketplace component overrides for a project.
    pub async fn project_components_list(
        &self,
        project: String,
    ) -> Result<ProjectComponentOverrideList, Refusal> {
        self.ask(|reply| Command::ProjectComponentsList { project, reply })
            .await
    }

    /// `project.components.set`: sets or updates a per-project Marketplace component override.
    pub async fn project_components_set(
        &self,
        params: ProjectComponentSetParams,
    ) -> Result<ProjectComponentOverride, Refusal> {
        self.ask(|reply| Command::ProjectComponentsSet { params, reply })
            .await
    }

    /// `team.create`. The teams change through the read that follows the answer, not from the answer.
    pub async fn create_team(&self, params: TeamCreateParams) -> Result<Team, Refusal> {
        self.ask(|reply| Command::Team(TeamCommand::CreateTeam { params, reply }))
            .await
    }

    /// `team.bot_add`. The bot is listed by the read that follows the answer.
    pub async fn add_bot(&self, params: BotAddParams) -> Result<Bot, Refusal> {
        self.ask(|reply| Command::Team(TeamCommand::AddBot { params, reply }))
            .await
    }

    /// `task.done`. The card moves to Done when the read that follows the answer lands.
    pub async fn finish_task(&self, task: String) -> Result<Task, Refusal> {
        self.ask(|reply| Command::Team(TeamCommand::TaskDone { task, reply }))
            .await
    }

    /// `task.reopen`. The card moves back to Open when the read that follows the answer lands.
    pub async fn reopen_task(&self, task: String) -> Result<Task, Refusal> {
        self.ask(|reply| Command::Team(TeamCommand::TaskReopen { task, reply }))
            .await
    }

    /// `team.project_update` with a new brief. The brief shows when the read that follows the answer lands.
    pub async fn save_brief(
        &self,
        team: String,
        project: String,
        brief: String,
    ) -> Result<TeamProject, Refusal> {
        self.ask(|reply| {
            Command::Team(TeamCommand::SaveBrief {
                team,
                project,
                brief,
                reply,
            })
        })
        .await
    }

    /// `team.project_rm`. The project leaves the team when the read that follows the answer lands.
    pub async fn delete_project(
        &self,
        team: String,
        project: String,
    ) -> Result<TeamProject, Refusal> {
        self.ask(|reply| {
            Command::Team(TeamCommand::DeleteProject {
                team,
                project,
                reply,
            })
        })
        .await
    }

    /// `workspace.remove`. Pass the flags of the waivers the user confirmed.
    pub async fn remove_workspace(
        &self,
        params: WorkspaceRemoveParams,
    ) -> Result<WorkspaceRemoved, Refusal> {
        self.ask(|reply| Command::Remove { params, reply }).await
    }

    /// `config.list`: every declared setting with its value and default.
    pub async fn config_list(&self) -> Result<ConfigList, Refusal> {
        self.ask(|reply| Command::ListConfig { reply }).await
    }

    /// `config.set`: the service checks the value and stores it. The answer is the value in effect,
    /// and the caller shows "Saved" only from that answer.
    pub async fn config_set(&self, params: ConfigSet) -> Result<ConfigValue, Refusal> {
        self.ask(|reply| Command::SetConfig { params, reply }).await
    }

    /// `config.reset`: the service drops the stored value. The answer is the default now in effect, which the store
    /// takes as the change event will say too.
    pub async fn config_reset(&self, params: ConfigKey) -> Result<ConfigValue, Refusal> {
        self.ask(|reply| Command::ResetConfig { params, reply })
            .await
    }

    /// `device.list` on this computer's service. The store's device list follows the answer too.
    pub async fn list_devices(&self) -> Result<DeviceList, Refusal> {
        self.ask(|reply| Command::ListDevices { reply }).await
    }

    /// `device.revoke`. The store's device list is read again after a revoke that worked.
    pub async fn revoke_device(&self, params: DeviceRevokeParams) -> Result<DeviceInfo, Refusal> {
        self.ask(|reply| Command::RevokeDevice { params, reply })
            .await
    }

    /// `pairing.create`: an offer another device can redeem once.
    pub async fn create_offer(
        &self,
        params: PairingCreateParams,
    ) -> Result<PairingCreated, Refusal> {
        self.ask(|reply| Command::CreateOffer { params, reply })
            .await
    }

    /// `pairing.cancel`: retires a pending offer before it expires.
    pub async fn cancel_offer(
        &self,
        params: PairingCancelParams,
    ) -> Result<PairingCancelled, Refusal> {
        self.ask(|reply| Command::CancelOffer { params, reply })
            .await
    }

    /// `network.status`: this computer's listeners and counts. The store keeps the answer too.
    pub async fn network_status(&self) -> Result<NetworkStatus, Refusal> {
        self.ask(|reply| Command::NetworkStatus { reply }).await
    }

    /// Sends one command without waiting for an answer. A bridge that has stopped takes it nowhere.
    pub(super) fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// Sends one command and waits for its answer. A bridge that has stopped answers as unavailable.
    pub(super) async fn ask<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<T, Refusal>>) -> Command,
    ) -> Result<T, Refusal> {
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(command(reply))
            .map_err(|_| Refusal::unavailable(BRIDGE_STOPPED))?;
        answer
            .await
            .unwrap_or_else(|_| Err(Refusal::unavailable(BRIDGE_STOPPED)))
    }
}

/// The runtime thread and the updates it produces. Dropping it stops the thread's work; a service
/// it started keeps running.
#[derive(Debug)]
pub struct ServiceBridge {
    handle: ServiceHandle,
    updates: Option<mpsc::UnboundedReceiver<StoreUpdate>>,
    closer: LinkCloser,
}

impl ServiceBridge {
    /// Starts the runtime thread and begins connecting to the service of `profile`.
    pub fn start(profile: Profile, options: ConnectOptions) -> io::Result<Self> {
        let sibling_exe = options
            .autostart
            .as_ref()
            .map(|a| a.exe.clone())
            .or_else(super::launch::sibling_cli_next_to_current_exe);
        Self::start_with_guard(
            profile,
            options,
            sibling_exe,
            env!("CARGO_PKG_VERSION").to_owned(),
        )
    }

    fn start_with_guard(
        profile: Profile,
        options: ConnectOptions,
        sibling_exe: Option<PathBuf>,
        desktop_version: String,
    ) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (updates_tx, updates) = mpsc::unbounded_channel();
        let (connection_tx, connection) = watch::channel(ConnectionState::Connecting);
        let (closing, _) = watch::channel(false);
        let (finished_tx, finished) = watch::channel(false);
        let live_hosts = LiveHosts::new(&profile, updates_tx.clone());
        let link = Link {
            profile,
            options,
            sibling_exe,
            desktop_version,
            stale_restart_attempted: false,
            commands: command_rx,
            updates: updates_tx,
            connection: connection_tx,
            watching: BTreeSet::new(),
            chat_watching: BTreeSet::new(),
            chat_mirrors: ChatMirrors::default(),
            freshness: Arc::new(Freshness::default()),
            team_reads: Arc::new(Sequence::default()),
            room_reads: Arc::new(Sequence::default()),
            swarm_reads: Arc::new(Sequence::default()),
            extension_reads: Arc::new(Sequence::default()),
            secrets_order: Arc::new(SecretsFreshness::default()),
            accounts_order: Arc::new(AccountsFreshness::default()),
            closing: closing.subscribe(),
            live_hosts,
        };
        thread::Builder::new()
            .name("massorca-service".to_owned())
            .spawn(move || {
                runtime.block_on(link.supervise());
                // Dropping the runtime cancels the tasks and closes the connection; only then is the link finished.
                drop(runtime);
                finished_tx.send_replace(true);
            })?;
        Ok(Self {
            handle: ServiceHandle {
                commands,
                connection,
            },
            updates: Some(updates),
            closer: LinkCloser::new(closing, finished),
        })
    }

    pub fn handle(&self) -> ServiceHandle {
        self.handle.clone()
    }

    /// Closes the link, which quit does. Nothing is sent to the service, so it keeps running.
    pub fn closer(&self) -> LinkCloser {
        self.closer.clone()
    }

    /// The updates channel. It can be taken once; the UI's foreground task owns it.
    pub fn take_updates(&mut self) -> Option<mpsc::UnboundedReceiver<StoreUpdate>> {
        self.updates.take()
    }
}

impl Drop for ServiceBridge {
    fn drop(&mut self) {
        self.closer.close();
    }
}

/// Closes a bridge's link from outside the bridge, as quit does, and waits for the link to finish. Closing only tells
/// the link to stop: no command reaches the service, which keeps running.
#[derive(Clone, Debug)]
pub struct LinkCloser {
    closing: Arc<watch::Sender<bool>>,
    finished: watch::Receiver<bool>,
}

impl LinkCloser {
    fn new(closing: watch::Sender<bool>, finished: watch::Receiver<bool>) -> Self {
        Self {
            closing: Arc::new(closing),
            finished,
        }
    }

    /// Asks the link to stop. Asking again changes nothing.
    pub fn close(&self) {
        self.closing.send_replace(true);
    }

    /// Resolves once the link has stopped and its connection and tasks are gone. A link whose thread ended counts too.
    pub async fn finished(&self) {
        let mut finished = self.finished.clone();
        let _ = finished.wait_for(|done| *done).await;
    }

    #[cfg(test)]
    fn is_closing(&self) -> bool {
        *self.closing.borrow()
    }
}

enum SessionEnd {
    Stop,
    Lost,
}

enum Outcome {
    Continue,
    Resync,
    Lost,
}

enum ConnectOutcome {
    Ready(Client),
    Client(ClientError),
    StaleDaemon {
        reason: String,
        restart_attempted: bool,
    },
}

/// Everything the runtime thread owns.
struct Link {
    profile: Profile,
    options: ConnectOptions,
    sibling_exe: Option<PathBuf>,
    desktop_version: String,
    stale_restart_attempted: bool,
    commands: mpsc::UnboundedReceiver<Command>,
    updates: mpsc::UnboundedSender<StoreUpdate>,
    connection: watch::Sender<ConnectionState>,
    /// The workspaces the UI follows. Kept across connections, so a reconnect watches them again.
    watching: BTreeSet<String>,
    /// The chat sessions whose transcripts the UI follows. Kept across connections, as `watching` is.
    chat_watching: BTreeSet<String>,
    /// What each followed transcript looked like when the stream last applied an event.
    chat_mirrors: ChatMirrors,
    /// Orders the git answers across the connections of this bridge.
    freshness: Arc<Freshness>,
    /// Numbers the Bot Teams reads across the connections of this bridge.
    team_reads: Arc<Sequence>,
    /// Numbers the Conference room reads, so a stale answer never replaces a newer one.
    room_reads: Arc<Sequence>,
    /// Numbers the Swarm Mode reads, so a stale answer never replaces a newer one.
    swarm_reads: Arc<Sequence>,
    /// Numbers the extension reads across the connections of this bridge.
    extension_reads: Arc<Sequence>,
    /// Orders the vault reads across the connections of this bridge.
    secrets_order: Arc<SecretsFreshness>,
    /// Orders the account reads, per kind, across the connections of this bridge.
    accounts_order: Arc<AccountsFreshness>,
    /// Turns to `true` when the bridge is closed or dropped; every loop then stops.
    closing: watch::Receiver<bool>,
    /// One live link per paired host, kept whatever this computer's service is doing (REM-07).
    live_hosts: LiveHosts,
}

impl Link {
    /// Connects, serves while connected, and reconnects with backoff, until stopped.
    async fn supervise(mut self) {
        hosts::follow_paired(&self.profile, &self.live_hosts, &self.updates);
        hosts::relist_hosts(
            self.profile.clone(),
            self.live_hosts.clone(),
            self.updates.clone(),
        );
        let mut backoff = backoff();
        let mut link_was_up = false;
        self.publish(ConnectionState::Connecting);
        loop {
            let (profile, options, sibling_exe, desktop_version, stale_restart_attempted) = (
                self.profile.clone(),
                self.options.clone(),
                self.sibling_exe.clone(),
                self.desktop_version.clone(),
                self.stale_restart_attempted,
            );
            let attempt = async move {
                connect_local_checked(
                    &profile,
                    options,
                    sibling_exe.as_deref(),
                    &desktop_version,
                    stale_restart_attempted,
                )
                .await
            };
            let Some(outcome) = self.while_connecting(attempt).await else {
                return;
            };
            let pause = match outcome {
                ConnectOutcome::Ready(client) => {
                    self.stale_restart_attempted = false;
                    link_was_up = true;
                    backoff.reset();
                    let server = &client.welcome().server;
                    self.publish(ConnectionState::Connected {
                        server: server.name.clone(),
                        version: server.version.clone(),
                    });
                    match self.session(&client).await {
                        SessionEnd::Stop => return,
                        SessionEnd::Lost => {
                            let (state, delay) = after_loss(&mut backoff, Instant::now());
                            self.publish(state);
                            delay
                        }
                    }
                }
                ConnectOutcome::StaleDaemon {
                    reason,
                    restart_attempted,
                } => {
                    self.stale_restart_attempted = restart_attempted;
                    let delay = backoff.next_delay();
                    self.publish(ConnectionState::Unreachable { reason });
                    delay
                }
                ConnectOutcome::Client(error) => {
                    let (state, delay) =
                        after_failed_attempt(link_was_up, &error, &mut backoff, Instant::now());
                    self.publish(state);
                    delay
                }
            };
            if !self.wait(pause, &mut backoff).await {
                return;
            }
        }
    }

    /// Host calls need no connection to this computer's service, so they run whatever the link is doing.
    /// Hands back every other command.
    fn host_call(&self, command: Command) -> Option<Command> {
        match command {
            Command::RefreshHosts
            | Command::ReconnectHost { .. }
            | Command::AddSshHost { .. }
            | Command::ProbeSshHost { .. }
            | Command::RemoveHost { .. }
            | Command::CountHostLoss { .. }
            | Command::AcceptOffer { .. } => {
                hosts::spawn(
                    self.profile.clone(),
                    command,
                    self.updates.clone(),
                    &self.live_hosts,
                );
                None
            }
            Command::HostAgentStop {
                host,
                session,
                reply,
            } => {
                host_sessions::spawn_stop(self.live_hosts.clone(), host, session, reply);
                None
            }
            Command::HostTerminalAttach(attach) => {
                host_terminal::spawn_attach(self.live_hosts.clone(), attach);
                None
            }
            Command::HostedServices {
                host: Some(host),
                command,
            } => {
                hosted_services::spawn_host(self.live_hosts.clone(), host, command);
                None
            }
            Command::HostRead { host, request } => {
                extensions::spawn_host_read(
                    self.live_hosts.clone(),
                    host,
                    request,
                    self.updates.clone(),
                );
                None
            }
            Command::HostExtension {
                host,
                request,
                command,
            } => {
                extensions::spawn_host_call(
                    self.live_hosts.clone(),
                    host,
                    request,
                    command,
                    self.updates.clone(),
                );
                None
            }
            Command::HostSkills {
                host,
                request,
                refresh,
            } => {
                skills::spawn_host_read(
                    self.live_hosts.clone(),
                    host,
                    request,
                    refresh,
                    self.updates.clone(),
                );
                None
            }
            cmd @ (Command::SkillDeletePreview { host: Some(_), .. }
            | Command::SkillDelete { host: Some(_), .. }
            | Command::SkillTrashList { host: Some(_), .. }
            | Command::SkillTrashRestore { host: Some(_), .. }
            | Command::SkillTrashPurge { host: Some(_), .. }) => {
                skills::spawn_host_delete(&self.live_hosts, cmd);
                None
            }
            other => Some(other),
        }
    }

    fn publish(&self, state: ConnectionState) {
        self.connection.send_replace(state.clone());
        self.emit(StoreUpdate::Connection(state));
    }

    fn emit(&self, update: StoreUpdate) {
        // A closed channel means the UI is gone; the loops notice that and stop.
        let _ = self.updates.send(update);
    }

    /// Runs a connect attempt while still answering commands. `None` means stop.
    async fn while_connecting(
        &mut self,
        attempt: impl Future<Output = ConnectOutcome>,
    ) -> Option<ConnectOutcome> {
        tokio::pin!(attempt);
        loop {
            tokio::select! {
                result = &mut attempt => return Some(result),
                command = self.commands.recv() => match command {
                    None => return None,
                    Some(command) => {
                        if let Some(command) = self.host_call(command) {
                            decline_while_down(
                                &mut self.watching,
                                (&mut self.chat_watching, &self.chat_mirrors),
                                &self.updates,
                                command,
                            );
                        }
                    }
                },
                () = self.updates.closed() => return None,
                () = bridge_closed(&mut self.closing) => return None,
            }
        }
    }

    /// Sleeps `pause`, or less when "Retry now" arrives. Returns false to stop.
    async fn wait(&mut self, pause: Duration, backoff: &mut Backoff) -> bool {
        let timer = sleep(pause);
        tokio::pin!(timer);
        loop {
            tokio::select! {
                () = &mut timer => return true,
                command = self.commands.recv() => match command {
                    None => return false,
                    Some(Command::RetryNow) => {
                        backoff.reset();
                        self.stale_restart_attempted = false;
                        return true;
                    }
                    Some(command) => {
                        if let Some(command) = self.host_call(command) {
                            decline_while_down(
                                &mut self.watching,
                                (&mut self.chat_watching, &self.chat_mirrors),
                                &self.updates,
                                command,
                            );
                        }
                    }
                },
                () = self.updates.closed() => return false,
                () = bridge_closed(&mut self.closing) => return false,
            }
        }
    }

    /// Subscribes to events first, then lists, so no change falls between the two.
    async fn subscribe_and_list(&self, client: &Client) -> Result<Subscription, ClientError> {
        let events = client.subscribe_events().await?;
        let projects = client.project_list().await?.projects;
        let project_ids: Vec<String> = projects.iter().map(|project| project.id.clone()).collect();
        let workspace_archive =
            client.has_capability(massorca_protocol::capabilities::WORKSPACE_ARCHIVE);
        let workspace_pin = client.has_capability(massorca_protocol::capabilities::WORKSPACE_PIN);
        let workspaces = client
            .workspace_list(&WorkspaceListParams {
                project: None,
                include_archived: workspace_archive,
                parent: None,
            })
            .await?
            .workspaces;
        self.emit(StoreUpdate::Resync {
            projects,
            workspaces,
        });
        for project_id in &project_ids {
            if let Some(update) = read_project_component_overrides(client, project_id).await? {
                self.emit(update);
            }
        }
        let teams = teams::read(client, &self.team_reads).await?;
        let swarm_offered = client.has_capability(massorca_protocol::capabilities::TEAM_SWARM);
        self.emit(StoreUpdate::TeamSwarmOffered(swarm_offered));
        if swarm_offered && let Ok(records) = &teams.teams {
            for record in records {
                if let Ok(swarm) =
                    team_swarm::read(client, &self.swarm_reads, record.team.id.clone()).await
                {
                    self.emit(StoreUpdate::TeamSwarm(swarm));
                }
            }
        }
        self.emit(StoreUpdate::Teams(teams));
        let terminals = terminals::list_terminals(client).await?;
        self.emit(StoreUpdate::TerminalsResync(terminals));
        let sessions = agents::list_sessions(client).await?;
        let queues = agent_queue::read_all(client, &sessions).await?;
        let workspace_swarm_offered =
            client.has_capability(massorca_protocol::capabilities::WORKSPACE_SWARM);
        let workspace_swarms = workspace_swarm::read_all(client, &sessions).await?;
        let teamwork_offered = client.has_capability(massorca_protocol::capabilities::TEAMWORK);
        let teamwork_runs = teamwork::read_all(client).await?;
        self.emit(StoreUpdate::AgentsResync(sessions));
        self.emit(StoreUpdate::AgentQueuesResync(queues));
        self.emit(StoreUpdate::WorkspaceSwarmOffered(workspace_swarm_offered));
        for update in workspace_swarms {
            self.emit(update);
        }
        self.emit(StoreUpdate::TeamworkOffered(teamwork_offered));
        self.emit(StoreUpdate::TeamworkRunsResync(teamwork_runs));
        self.emit(StoreUpdate::AgentSeenOffered(
            client.has_capability(massorca_protocol::capabilities::AGENT_SEEN),
        ));
        self.emit(StoreUpdate::AgentNoProjectOffered(client.has_capability(
            massorca_protocol::capabilities::AGENT_NO_PROJECT,
        )));
        self.emit(StoreUpdate::AgentImportDetectOffered(
            client.has_capability(massorca_protocol::capabilities::AGENT_IMPORT_DETECT),
        ));
        self.emit(StoreUpdate::AutomationDestinationsOffered(
            client.has_capability(massorca_protocol::capabilities::AUTOMATION_DESTINATIONS),
        ));
        self.emit(StoreUpdate::AutomationLaunchOffered(client.has_capability(
            massorca_protocol::capabilities::AUTOMATION_LAUNCH,
        )));
        self.emit(StoreUpdate::AgentOptionsOffered(
            client.has_capability(massorca_protocol::capabilities::AGENT_OPTIONS),
        ));
        self.emit(StoreUpdate::AgentChatOffered(
            client.has_capability(massorca_protocol::capabilities::AGENT_CHAT),
        ));
        self.emit(StoreUpdate::AgentFastOffered(
            client.has_capability(AGENT_FAST_CAPABILITY),
        ));
        self.emit(StoreUpdate::AgentOptionsLiveOffered(client.has_capability(
            massorca_protocol::capabilities::AGENT_OPTIONS_LIVE,
        )));
        self.emit(StoreUpdate::AgentSettingsOffered(
            client.has_capability(massorca_protocol::capabilities::AGENT_SETTINGS),
        ));
        self.emit(StoreUpdate::ExtensionSettingsOffered(
            client.has_capability(massorca_protocol::capabilities::EXTENSION_SETTINGS),
        ));
        self.emit(StoreUpdate::WorkspaceUniqueNameOffered(
            client.has_capability(massorca_protocol::capabilities::WORKSPACE_UNIQUE_NAME),
        ));
        self.emit(StoreUpdate::WorkspaceRenameOffered(client.has_capability(
            massorca_protocol::capabilities::WORKSPACE_RENAME,
        )));
        self.emit(StoreUpdate::WorkspaceInPlaceOffered(client.has_capability(
            massorca_protocol::capabilities::WORKSPACE_IN_PLACE,
        )));
        self.emit(StoreUpdate::GitProjectBranchesOffered(
            client.has_capability(massorca_protocol::capabilities::GIT_PROJECT_BRANCHES),
        ));
        self.emit(StoreUpdate::ProjectInitGitOffered(client.has_capability(
            massorca_protocol::capabilities::PROJECT_INIT_GIT,
        )));
        self.emit(StoreUpdate::HistoryOffered(
            client.has_capability(massorca_protocol::capabilities::HISTORY),
        ));
        self.emit(StoreUpdate::HistoryImportOffered(
            client.has_capability(massorca_protocol::capabilities::HISTORY_IMPORT),
        ));
        self.emit(StoreUpdate::FilesOffered(
            client.has_capability(massorca_protocol::capabilities::FILES),
        ));
        self.emit(StoreUpdate::FileSearchOffered(
            client.has_capability(massorca_protocol::capabilities::FILE_SEARCH),
        ));
        self.emit(StoreUpdate::UsageOffered(
            client.has_capability(massorca_protocol::capabilities::USAGE),
        ));
        self.emit(StoreUpdate::GitSyncOffered(
            client.has_capability(massorca_protocol::capabilities::GIT),
        ));
        self.emit(StoreUpdate::ProjectEditsOffered(
            client.has_capability(massorca_protocol::capabilities::PROJECTS),
        ));
        self.emit(StoreUpdate::AgentArchiveOffered(
            client.has_capability(agent_forget::AGENT_ARCHIVE),
        ));
        self.emit(StoreUpdate::WorkspaceArchiveOffered(workspace_archive));
        self.emit(StoreUpdate::WorkspacePinOffered(workspace_pin));
        self.emit(StoreUpdate::ProgramUpdateOffered(client.has_capability(
            massorca_protocol::capabilities::EXTENSIONS_PROGRAMS,
        )));
        self.emit(StoreUpdate::ProgramUpdatesOffered(client.has_capability(
            massorca_protocol::capabilities::EXTENSIONS_PROGRAM_UPDATES,
        )));
        self.emit(StoreUpdate::ProgramReinstallOffered(client.has_capability(
            massorca_protocol::capabilities::EXTENSIONS_REINSTALL,
        )));
        self.emit(StoreUpdate::AutoRouteOffered(
            client.has_capability(massorca_protocol::capabilities::AUTO_ROUTE),
        ));
        // Usage is read from the service's cache, which never fetches (decision 0154). A failed read is left for the next
        // change to answer, so it never fails the connect.
        if client.has_capability(massorca_protocol::capabilities::USAGE)
            && let Ok(list) = client
                .usage_list(&massorca_protocol::methods::usage::UsageParams::default())
                .await
        {
            self.emit(StoreUpdate::UsageResync(list));
        }
        // The tools are detected once per service run. Their read runs beside the connect, so a slow first probe never delays it.
        if client.has_capability(massorca_protocol::capabilities::SERVICE_TOOLS) {
            let tools_client = client.clone();
            let updates = self.updates.clone();
            tokio::spawn(async move {
                if let Ok(list) = tools_client.service_tools(false).await {
                    let _ = updates.send(StoreUpdate::ToolsResync(list));
                }
            });
        }
        // The protocol has no event for a change in the kinds, so they are read again on each connect.
        let kinds = agents::list_kinds(client).await?;
        for kind in &kinds {
            accounts::refresh_in_background(client, &kind.id, &self.updates, &self.accounts_order);
        }
        // The listings are read once the kinds are in the store, so each answer lands on the kind it names (decision 0166).
        let with_models: Vec<String> = kinds
            .iter()
            .filter(|kind| kind.model.is_some())
            .map(|kind| kind.id.clone())
            .collect();
        self.emit(StoreUpdate::AgentKindChatResync(kind_chats(&kinds)));
        self.emit(StoreUpdate::AgentKindsResync(kinds));
        for kind in &with_models {
            model_listings::refresh_in_background(client, kind, &self.updates);
        }
        let read_extensions = extensions::read(client, &self.extension_reads).await?;
        self.emit(StoreUpdate::Extensions(read_extensions));
        // A service without `config.list` refuses it; the settings the store holds stay as they were.
        match client.config_list().await {
            Ok(list) => self.emit(StoreUpdate::ConfigResync(list.values)),
            Err(ClientError::Remote(_) | ClientError::Protocol(_)) => {}
            Err(error) => return Err(error),
        }
        // Settings shows a refused read as unknown; only a lost link ends the connection.
        match client.service_info().await {
            Ok(info) => self.emit(StoreUpdate::ServiceGit(Ok(info.git))),
            Err(error @ (ClientError::Remote(_) | ClientError::Protocol(_))) => {
                self.emit(StoreUpdate::ServiceGit(Err(Refusal::from(&error))));
            }
            Err(error) => return Err(error),
        }
        secrets::refresh_in_background(client, &self.updates, &self.secrets_order);
        Ok(events)
    }

    /// Serves one connection: events in, commands out, until it is lost or the UI stops. Every read gives way to a close
    /// at once, so a quit never waits for the service to answer.
    async fn session(&mut self, client: &Client) -> SessionEnd {
        let mut closing = self.closing.clone();
        let Some(listed) = until_closed(&mut closing, self.subscribe_and_list(client)).await else {
            return SessionEnd::Stop;
        };
        let Ok(mut events) = listed else {
            return SessionEnd::Lost;
        };
        let writes = terminals::spawn_writes(client.clone());
        // The watches end with this connection; the ones the UI still follows start again here.
        let mut watches = Watches::default();
        for workspace in &self.watching {
            watches.start(client, workspace, &self.updates, &self.freshness);
        }
        let mut chat_watches = ChatWatches::default();
        for session in &self.chat_watching {
            chat_watches.start(client, session, &self.chat_mirrors, &self.updates);
        }
        loop {
            let outcome = tokio::select! {
                event = events.next_as::<ChangeEvent>() => match event {
                    Some(Ok(event)) => {
                        match until_closed(&mut closing, self.on_event(client, event)).await {
                            Some(outcome) => outcome,
                            None => return SessionEnd::Stop,
                        }
                    }
                    Some(Err(ClientError::Remote(body))) if body.code == codes::STREAM_OVERFLOW => {
                        Outcome::Resync
                    }
                    // An event this build cannot read changes nothing it shows.
                    Some(Err(ClientError::Protocol(_))) => Outcome::Continue,
                    Some(Err(_)) | None => Outcome::Lost,
                },
                command = self.commands.recv() => {
                    match command {
                        None => return SessionEnd::Stop,
                        Some(command) => match self.host_call(command) {
                            None => {}
                            Some(Command::Terminal(command)) => {
                                terminals::spawn_call(client, &writes, &self.updates, command);
                            }
                            Some(Command::Team(command)) => {
                                teams::spawn_call(client, command, &self.updates, &self.team_reads);
                            }
                            Some(Command::Routine(command)) => {
                                team_routines::spawn_call(
                                    client,
                                    command,
                                    &self.updates,
                                    &self.team_reads,
                                );
                            }
                            Some(Command::Room(command)) => {
                                team_room::spawn_call(client, command, &self.updates, &self.room_reads);
                            }
                            Some(Command::Swarm(command)) => {
                                team_swarm::spawn_call(
                                    client,
                                    command,
                                    &self.updates,
                                    &self.swarm_reads,
                                    &self.team_reads,
                                );
                            }
                            Some(Command::WorkspaceSwarm(command)) => {
                                workspace_swarm::spawn_call(client, command, &self.updates);
                            }
                            Some(Command::Teamwork(command)) => {
                                teamwork::spawn_call(client, command, &self.updates);
                            }
                            Some(Command::Extension(command)) => {
                                extensions::spawn_call(
                                    client,
                                    command,
                                    &self.updates,
                                    &self.extension_reads,
                                );
                            }
                            Some(Command::Automation(command)) => {
                                automations::spawn_call(client, command);
                            }
                            Some(Command::Calendar(command)) => {
                                calendar::spawn_call(client, command);
                            }
                            Some(Command::History(command)) => {
                                history::spawn_call(client, command, &self.updates);
                            }
                            Some(Command::Files(command)) => {
                                files::spawn_call(client, command);
                            }
                            Some(Command::HostedServices { command, .. }) => {
                                hosted_services::spawn_local(client, command);
                            }
                            Some(Command::Skills { request, refresh }) => {
                                skills::spawn_read(client, request, refresh, &self.updates);
                            }
                            Some(Command::SkillPlacement { request, call }) => {
                                skills::spawn_placement(client, request, call, &self.updates);
                            }
                            Some(
                                cmd @ (Command::SkillDeletePreview { .. }
                                | Command::SkillDelete { .. }
                                | Command::SkillTrashList { .. }
                                | Command::SkillTrashRestore { .. }
                                | Command::SkillTrashPurge { .. }),
                            ) => skills::spawn_local_delete(client, cmd),
                            Some(Command::Secret(command)) => {
                                secrets::spawn_call(
                                    client,
                                    command,
                                    &self.updates,
                                    &self.secrets_order,
                                );
                            }
                            Some(Command::Account(command)) => {
                                accounts::spawn_call(
                                    client,
                                    command,
                                    &self.updates,
                                    &self.accounts_order,
                                );
                            }
                            Some(Command::AgentModels(command)) => {
                                model_listings::spawn_call(client, command, &self.updates);
                            }
                            Some(Command::Chat(ChatCommand::Watch { session })) => {
                                chat_watches.start(
                                    client,
                                    &session,
                                    &self.chat_mirrors,
                                    &self.updates,
                                );
                                self.chat_watching.insert(session);
                            }
                            Some(Command::Chat(ChatCommand::Unwatch { session })) => {
                                chat_watches.stop(&session);
                                chat::note_unwatch(
                                    &session,
                                    &mut self.chat_watching,
                                    &self.chat_mirrors,
                                    &self.updates,
                                );
                            }
                            Some(Command::Chat(command)) => {
                                chat::spawn_call(client, command, &self.updates);
                            }
                            Some(Command::GitWatch { workspace }) => {
                                watches.start(client, &workspace, &self.updates, &self.freshness);
                                self.watching.insert(workspace);
                            }
                            Some(Command::GitUnwatch { workspace }) => {
                                watches.stop(&workspace);
                                self.watching.remove(&workspace);
                            }
                            Some(command) => spawn_call(client, command, &self.updates, &self.freshness),
                        },
                    }
                    Outcome::Continue
                }
                () = self.updates.closed() => return SessionEnd::Stop,
                () = bridge_closed(&mut closing) => return SessionEnd::Stop,
            };
            match outcome {
                Outcome::Continue => {}
                Outcome::Lost => return SessionEnd::Lost,
                Outcome::Resync => {
                    match until_closed(&mut closing, self.subscribe_and_list(client)).await {
                        Some(Ok(fresh)) => events = fresh,
                        Some(Err(_)) => return SessionEnd::Lost,
                        None => return SessionEnd::Stop,
                    }
                }
            }
        }
    }

    /// Fetches the item an event names again, or drops it on a `*.removed` topic. Events carry
    /// only a topic and an id, and topics this build does not know are ignored (0002).
    async fn on_event(&self, client: &Client, event: ChangeEvent) -> Outcome {
        let ChangeEvent { topic, id } = event;
        let refetched = match topic.as_str() {
            TOPIC_SECRET_CHANGED | TOPIC_SECRET_REQUESTED | TOPIC_SECRET_REQUEST_CHANGED => {
                // The event names a secret or a request; the store takes the vault again, names and requests only.
                secrets::refresh_in_background(client, &self.updates, &self.secrets_order);
                return Outcome::Continue;
            }
            // The event names the kind; its whole account list is read again. The kinds are read again too: an account
            // change moves a kind's `imported` mark, and a background model listing is announced under this topic so a
            // model choice shows its versioned label (decision 0166, amendment).
            TOPIC_ACCOUNTS_CHANGED => {
                accounts::refresh_in_background(client, &id, &self.updates, &self.accounts_order);
                model_listings::refresh_in_background(client, &id, &self.updates);
                agents::list_kinds(client).await.map(|kinds| {
                    self.emit(StoreUpdate::AgentKindChatResync(kind_chats(&kinds)));
                    StoreUpdate::AgentKindsResync(kinds)
                })
            }
            // A rename or comment change is read again too: the event names the workspace, not its name.
            TOPIC_WORKSPACE_CREATED | TOPIC_WORKSPACE_UPDATED | TOPIC_WORKSPACE_REMOVING => client
                .workspace_show(&WorkspaceRef {
                    workspace: id.clone(),
                })
                .await
                .map(StoreUpdate::WorkspaceChanged)
                .or_else(|error| {
                    gone_if_missing(error, codes::WORKSPACE_NOT_FOUND, || {
                        StoreUpdate::WorkspaceGone(id.clone())
                    })
                }),
            TOPIC_PROJECT_ADDED | TOPIC_PROJECT_CHANGED => {
                match client
                    .project_show(&ProjectRef {
                        project: id.clone(),
                    })
                    .await
                {
                    Ok(project) => {
                        let project_id = project.id.clone();
                        self.emit(StoreUpdate::ProjectChanged(project));
                        match read_project_component_overrides(client, &project_id).await {
                            Ok(Some(update)) => Ok(update),
                            Ok(None) => return Outcome::Continue,
                            Err(error) => Err(error),
                        }
                    }
                    Err(error) => gone_if_missing(error, codes::PROJECT_NOT_FOUND, || {
                        StoreUpdate::ProjectGone(id.clone())
                    }),
                }
            }
            // A team or task change re-reads every team: the events carry only an id, and the read is cheap.
            TOPIC_TEAM_CHANGED | TOPIC_TASK_CHANGED => teams::read(client, &self.team_reads)
                .await
                .map(StoreUpdate::Teams),
            // The id is the team's: its room is read again.
            // The id is the automation's; the page reads its list and run table again.
            TOPIC_AUTOMATION_CHANGED => Ok(StoreUpdate::AutomationChanged(id)),
            TOPIC_TEAM_ROOM_CHANGED => team_room::read(client, &self.room_reads, id.clone())
                .await
                .map(StoreUpdate::TeamRoom),
            TOPIC_TEAM_SWARM_CHANGED => match team_swarm::read(client, &self.swarm_reads, id).await
            {
                Ok(swarm) => {
                    self.emit(StoreUpdate::TeamSwarm(swarm));
                    teams::read(client, &self.team_reads)
                        .await
                        .map(StoreUpdate::Teams)
                }
                Err(error) => Err(error),
            },
            TOPIC_WORKSPACE_SWARM_CHANGED => {
                if !client.has_capability(massorca_protocol::capabilities::WORKSPACE_SWARM) {
                    return Outcome::Continue;
                }
                workspace_swarm::read_for_session(client, &id).await
            }
            TOPIC_ORCHESTRATION_CHANGED => {
                if !client.has_capability(massorca_protocol::capabilities::TEAMWORK) {
                    return Outcome::Continue;
                }
                if id.is_empty() || id == "*" {
                    teamwork::read_all(client)
                        .await
                        .map(StoreUpdate::TeamworkRunsResync)
                } else {
                    teamwork::read_run(client, &id).await
                }
            }
            // The events carry only the package id, so both lists are read again (decision 0062). A package can
            // carry an agent kind, and there is no kind event, so the kinds are read again too.
            TOPIC_EXTENSION_INSTALLED
            | TOPIC_EXTENSION_ENABLED
            | TOPIC_EXTENSION_DISABLED
            | TOPIC_EXTENSION_REMOVED => match agents::list_kinds(client).await {
                Ok(kinds) => {
                    for kind in &kinds {
                        accounts::refresh_in_background(
                            client,
                            &kind.id,
                            &self.updates,
                            &self.accounts_order,
                        );
                    }
                    let with_models: Vec<String> = kinds
                        .iter()
                        .filter(|kind| kind.model.is_some())
                        .map(|kind| kind.id.clone())
                        .collect();
                    self.emit(StoreUpdate::AgentKindChatResync(kind_chats(&kinds)));
                    self.emit(StoreUpdate::AgentKindsResync(kinds));
                    for kind in &with_models {
                        model_listings::refresh_in_background(client, kind, &self.updates);
                    }
                    extensions::read(client, &self.extension_reads)
                        .await
                        .map(StoreUpdate::Extensions)
                }
                Err(error) => Err(error),
            },
            // The event names `<owner>/<key>` and no value, so the changed setting is read again.
            // Package settings use owner `ext:<package_id>` and are read via `extensions.settings.get`.
            TOPIC_CONFIG_CHANGED => {
                let Some((owner, key)) = id.split_once('/') else {
                    return Outcome::Continue;
                };
                if let Some(package_id) = owner.strip_prefix("ext:") {
                    if !client.has_capability(massorca_protocol::capabilities::EXTENSION_SETTINGS) {
                        return Outcome::Continue;
                    }
                    match client.extension_settings_get(package_id).await {
                        Ok(settings) => Ok(StoreUpdate::ExtensionSettings(settings)),
                        Err(ClientError::Remote(_)) => return Outcome::Continue,
                        Err(error) => Err(error),
                    }
                } else {
                    client
                        .config_get(&ConfigKey {
                            owner: Some(owner.to_owned()),
                            key: key.to_owned(),
                        })
                        .await
                        .map(StoreUpdate::ConfigChanged)
                }
            }
            // The event names an account; its reading is read again with the rest, which the cache answers without a fetch.
            massorca_protocol::methods::usage::TOPIC_USAGE_CHANGED => client
                .usage_list(&massorca_protocol::methods::usage::UsageParams::default())
                .await
                .map(StoreUpdate::UsageResync),
            TOPIC_WORKSPACE_REMOVED => Ok(StoreUpdate::WorkspaceGone(id)),
            TOPIC_PROJECT_REMOVED => Ok(StoreUpdate::ProjectGone(id)),
            TOPIC_AGENT_CHANGED => client
                .agent_show(&id)
                .await
                .map(|session| StoreUpdate::AgentChanged(Box::new(session)))
                .or_else(|error| {
                    gone_if_missing(error, codes::AGENT_NOT_FOUND, || {
                        StoreUpdate::AgentGone(id.clone())
                    })
                }),
            TOPIC_AGENT_QUEUE_CHANGED => agent_queue::read_one(client, &id).await,
            _ => return Outcome::Continue,
        };
        match refetched {
            Ok(update) => {
                self.emit(update);
                Outcome::Continue
            }
            Err(ClientError::Remote(_) | ClientError::Protocol(_)) => Outcome::Resync,
            Err(_) => Outcome::Lost,
        }
    }
}

/// Resolves once the bridge is closed or dropped, which ends each loop of the link. It returns nothing, so no borrow
/// of `closing` outlives the `select!` branch.
async fn bridge_closed(closing: &mut watch::Receiver<bool>) {
    let _ = closing.wait_for(|closing| *closing).await;
}

/// Runs `work` unless the bridge closes first, which gives `None`.
async fn until_closed<T>(
    closing: &mut watch::Receiver<bool>,
    work: impl Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        value = work => Some(value),
        () = bridge_closed(closing) => None,
    }
}

/// A refetch that finds nothing means the item is gone; any other failure is passed on.
fn gone_if_missing(
    error: ClientError,
    missing_code: &str,
    gone: impl FnOnce() -> StoreUpdate,
) -> Result<StoreUpdate, ClientError> {
    match &error {
        ClientError::Remote(body) if body.code == missing_code => Ok(gone()),
        _ => Err(error),
    }
}

/// Reads per-project Marketplace component overrides, tolerating older servers without `projects/1` or
/// `project.components.list` (`METHOD_NOT_FOUND`).
async fn read_project_component_overrides(
    client: &Client,
    project_id: &str,
) -> Result<Option<StoreUpdate>, ClientError> {
    if !client.has_capability(massorca_protocol::capabilities::PROJECTS) {
        return Ok(None);
    }
    match client
        .project_components_list(&ProjectRef {
            project: project_id.to_owned(),
        })
        .await
    {
        Ok(list) => Ok(Some(StoreUpdate::ProjectComponentOverrides {
            project_id: list.project,
            overrides: list.overrides,
        })),
        Err(ClientError::CapabilityMissing { .. }) => Ok(None),
        Err(ClientError::Remote(body))
            if body.code == codes::METHOD_NOT_FOUND || body.code == codes::PROJECT_NOT_FOUND =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Runs `git.branches` on its own task and answers with the local branch names.
fn spawn_branches(
    client: &Client,
    params: massorca_protocol::methods::git::branch::GitBranchesParams,
    reply: oneshot::Sender<
        Result<Vec<massorca_protocol::methods::git::branch::GitBranch>, Refusal>,
    >,
) {
    let client = client.clone();
    tokio::spawn(async move {
        let result = client
            .git_branches(&params)
            .await
            .map(|listed| listed.branches)
            .map_err(|error| Refusal::from(&error));
        let _ = reply.send(result);
    });
}

/// Runs a call on its own task so a slow one never holds up events.
fn spawn_call(
    client: &Client,
    command: Command,
    updates: &mpsc::UnboundedSender<StoreUpdate>,
    freshness: &Arc<Freshness>,
) {
    let client = client.clone();
    match command {
        Command::GitBranches { workspace, reply } => {
            spawn_branches(
                &client,
                massorca_protocol::methods::git::branch::GitBranchesParams {
                    workspace: Some(workspace),
                    project: None,
                },
                reply,
            );
        }
        Command::GitProjectBranches { project, reply } => {
            spawn_branches(
                &client,
                massorca_protocol::methods::git::branch::GitBranchesParams {
                    workspace: None,
                    project: Some(project),
                },
                reply,
            );
        }
        Command::UsageRefresh { params, reply } => {
            let updates = updates.clone();
            tokio::spawn(async move {
                let result = client
                    .usage_refresh(&params)
                    .await
                    .map_err(|error| Refusal::from(&error))
                    .inspect(|list| {
                        let _ = updates.send(StoreUpdate::UsageRefreshed(list.clone()));
                    });
                let _ = reply.send(result);
            });
        }
        Command::Tools { refresh, reply } => {
            let updates = updates.clone();
            tokio::spawn(async move {
                let result = client
                    .service_tools(refresh)
                    .await
                    .map_err(|error| Refusal::from(&error))
                    .inspect(|list| {
                        let _ = updates.send(StoreUpdate::ToolsResync(list.clone()));
                    });
                let _ = reply.send(result);
            });
        }
        Command::GitFileContent { params, reply } => {
            tokio::spawn(async move {
                let answer: Result<massorca_protocol::methods::git::diff::GitFileContent, _> =
                    client
                        .call(massorca_protocol::methods::git::diff::FILE_CONTENT, &params)
                        .await;
                let _ = reply.send(answer.map_err(|error| Refusal::from(&error)));
            });
        }
        Command::InitGitProject { project, reply } => {
            tokio::spawn(async move {
                let answer: Result<Project, _> = client
                    .call(
                        massorca_protocol::methods::projects::INIT_GIT,
                        &massorca_protocol::methods::projects::ProjectRef { project },
                    )
                    .await;
                let _ = reply.send(answer.map_err(|error| Refusal::from(&error)));
            });
        }
        Command::Create { params, reply } => {
            tokio::spawn(async move {
                let result = client
                    .workspace_create(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            });
        }
        Command::Remove { params, reply } => {
            tokio::spawn(async move {
                let result = client
                    .workspace_remove(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            });
        }
        Command::WorkspaceArchive {
            workspace,
            archived,
            reply,
        } => {
            let updates = updates.clone();
            tokio::spawn(async move {
                let params = WorkspaceRef { workspace };
                let result = if archived {
                    client.workspace_archive(&params).await
                } else {
                    client.workspace_unarchive(&params).await
                }
                .map_err(|error| Refusal::from(&error));
                if let Ok(workspace) = &result {
                    let _ = updates.send(StoreUpdate::WorkspaceChanged(workspace.clone()));
                }
                let _ = reply.send(result);
            });
        }
        Command::WorkspacePin {
            workspace,
            pinned,
            reply,
        } => {
            let updates = updates.clone();
            tokio::spawn(async move {
                let params = WorkspaceRef { workspace };
                let result = if pinned {
                    client.workspace_pin(&params).await
                } else {
                    client.workspace_unpin(&params).await
                }
                .map_err(|error| Refusal::from(&error));
                if let Ok(workspace) = &result {
                    let _ = updates.send(StoreUpdate::WorkspaceChanged(workspace.clone()));
                }
                let _ = reply.send(result);
            });
        }
        Command::UpdateProject { params, reply } => {
            tokio::spawn(async move {
                let result = client
                    .call::<_, Project>(massorca_protocol::methods::projects::UPDATE, &params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            });
        }
        Command::AddProject { params, reply } => {
            tokio::spawn(async move {
                let result = client
                    .project_add(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            });
        }
        Command::CloneProject { params, reply } => {
            tokio::spawn(async move {
                let result = client
                    .project_clone(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            });
        }
        Command::ProjectGithubAccountGet { project, reply } => {
            tokio::spawn(async move {
                let result = client
                    .project_github_account_get(&ProjectRef { project })
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            });
        }
        Command::ProjectGithubAccountSet { params, reply } => {
            tokio::spawn(async move {
                let result = client
                    .project_github_account_set(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            });
        }
        Command::SetProjectBase { params, reply } => {
            tokio::spawn(async move {
                let result = client
                    .call::<ProjectSetBaseParams, Project>(projects::SET_BASE, &params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            });
        }
        Command::RemoveProject { params, reply } => {
            tokio::spawn(async move {
                let result = client
                    .call::<ProjectRemoveParams, Project>(projects::REMOVE, &params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            });
        }
        Command::InspectProject { params, reply } => {
            tokio::spawn(async move {
                let result = client
                    .call::<ProjectInspectParams, ProjectInspection>(projects::INSPECT, &params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            });
        }
        Command::ProjectFoldersList { project, reply } => {
            tokio::spawn(async move {
                let result = client
                    .project_folders_list(&ProjectRef { project })
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            });
        }
        Command::ProjectFoldersAdd { params, reply } => {
            tokio::spawn(async move {
                let result = client
                    .project_folders_add(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            });
        }
        Command::ProjectFoldersRemove { params, reply } => {
            tokio::spawn(async move {
                let result = client
                    .project_folders_remove(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            });
        }
        Command::ProjectComponentsList { project, reply } => {
            let updates = updates.clone();
            tokio::spawn(async move {
                let result = client
                    .project_components_list(&ProjectRef { project })
                    .await
                    .map_err(|error| Refusal::from(&error));
                if let Ok(list) = &result {
                    let _ = updates.send(StoreUpdate::ProjectComponentOverrides {
                        project_id: list.project.clone(),
                        overrides: list.overrides.clone(),
                    });
                }
                let _ = reply.send(result);
            });
        }
        Command::ProjectComponentsSet { params, reply } => {
            let updates = updates.clone();
            tokio::spawn(async move {
                let result = client
                    .project_components_set(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                if let Ok(override_entry) = &result {
                    let _ = updates.send(StoreUpdate::ProjectComponentOverrideUpdated(
                        override_entry.clone(),
                    ));
                }
                let _ = reply.send(result);
            });
        }
        Command::ListConfig { reply } => {
            tokio::spawn(async move {
                let result = client
                    .config_list()
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            });
        }
        Command::SetConfig { params, reply } => {
            let updates = updates.clone();
            tokio::spawn(async move {
                let result = client
                    .config_set(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                // The store takes the value the service stored, as the change event will say too.
                if let Ok(value) = &result {
                    let _ = updates.send(StoreUpdate::ConfigChanged(value.clone()));
                }
                let _ = reply.send(result);
            });
        }
        Command::ResetConfig { params, reply } => {
            let updates = updates.clone();
            tokio::spawn(async move {
                let result = client
                    .config_reset(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                if let Ok(value) = &result {
                    let _ = updates.send(StoreUpdate::ConfigChanged(value.clone()));
                }
                let _ = reply.send(result);
            });
        }
        Command::ListDevices { reply } => {
            let updates = updates.clone();
            tokio::spawn(async move {
                let result = client
                    .device_list()
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = updates.send(StoreUpdate::Devices(
                    result.clone().map(|list| list.devices),
                ));
                let _ = reply.send(result);
            });
        }
        Command::RevokeDevice { params, reply } => {
            let updates = updates.clone();
            tokio::spawn(async move {
                let result = client
                    .device_revoke(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                if result.is_ok() {
                    let listed = client
                        .device_list()
                        .await
                        .map_err(|error| Refusal::from(&error));
                    let _ = updates.send(StoreUpdate::Devices(listed.map(|list| list.devices)));
                }
                let _ = reply.send(result);
            });
        }
        Command::CreateOffer { params, reply } => {
            tokio::spawn(async move {
                let result = client
                    .pairing_create(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            });
        }
        Command::CancelOffer { params, reply } => {
            tokio::spawn(async move {
                let result = client
                    .pairing_cancel(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            });
        }
        Command::NetworkStatus { reply } => {
            let updates = updates.clone();
            tokio::spawn(async move {
                let result = client
                    .network_status()
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = updates.send(StoreUpdate::Network(result.clone()));
                let _ = reply.send(result);
            });
        }
        Command::AgentStart { params, reply } => {
            agents::spawn_start(&client, params, reply, updates);
        }
        Command::AgentPrompt { params, reply } => {
            agents::spawn_prompt(&client, params, reply);
        }
        Command::AgentStop { session, reply } => {
            agents::spawn_stop(&client, session, reply, updates);
        }
        Command::AgentForget { params, reply } => {
            agents::spawn_forget(&client, params, reply, updates);
        }
        Command::AgentRename {
            session,
            title,
            reply,
        } => agents::spawn_rename(&client, session, title, reply, updates),
        Command::AgentArchive {
            session,
            archived,
            reply,
        } => agents::spawn_archive(&client, session, archived, reply, updates),
        Command::AgentResume { params, reply } => {
            agents::spawn_resume(&client, params, reply, updates);
        }
        Command::AgentSetMode { params, reply } => {
            agents::spawn_set_mode(&client, params, reply, updates);
        }
        Command::AgentSetOptions { params, reply } => {
            agents::spawn_set_options(&client, params, reply, updates);
        }
        Command::AgentSettingsGet { kind, reply } => {
            agents::spawn_settings_get(&client, kind, reply)
        }
        Command::AgentSettingsSet { params, reply } => {
            agents::spawn_settings_set(&client, params, reply);
        }
        Command::MarkSeen { params, reply } => agents::spawn_mark_seen(&client, params, reply),
        Command::BringBack { params, reply } => {
            agents::spawn_bring_back(&client, params, reply, updates);
        }
        Command::Delegate { params, reply } => {
            agents::spawn_delegate(&client, params, reply, updates);
        }
        Command::AgentQueue(command) => agent_queue::spawn_call(&client, command),
        // Routed by the session, which owns the terminal writes and store updates.
        Command::Terminal(_)
        | Command::Team(_)
        | Command::Routine(_)
        | Command::Swarm(_)
        | Command::WorkspaceSwarm(_)
        | Command::Automation(_)
        | Command::Calendar(_)
        | Command::History(_)
        | Command::Files(_)
        | Command::Secret(_)
        | Command::HostedServices { .. }
        | Command::Account(_)
        | Command::AgentModels(_)
        | Command::RetryNow => {}
        other => git::spawn(&client, other, updates, freshness),
    }
}

/// While the link is down a watch still changes what the bridge follows; the next connection starts it.
fn decline_while_down(
    watching: &mut BTreeSet<String>,
    chat: (&mut BTreeSet<String>, &ChatMirrors),
    updates: &mpsc::UnboundedSender<StoreUpdate>,
    command: Command,
) {
    match command {
        Command::Chat(ChatCommand::Watch { session }) => {
            chat.0.insert(session);
        }
        Command::Chat(ChatCommand::Unwatch { session }) => {
            chat::note_unwatch(&session, chat.0, chat.1, updates);
        }
        Command::GitWatch { workspace } => {
            watching.insert(workspace);
        }
        Command::GitUnwatch { workspace } => {
            watching.remove(&workspace);
        }
        other => refuse_while_down(other),
    }
}

/// While there is no connection a call cannot run, and says so at once.
fn refuse_while_down(command: Command) {
    let refusal = Refusal::unavailable("The service is not connected.");
    match command {
        Command::Create { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::GitBranches { reply, .. } | Command::GitProjectBranches { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::Remove { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::WorkspaceArchive { reply, .. } | Command::WorkspacePin { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::AddProject { reply, .. } | Command::CloneProject { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::ProjectGithubAccountGet { reply, .. }
        | Command::ProjectGithubAccountSet { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::UpdateProject { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::InspectProject { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::RemoveProject { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::SetProjectBase { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::ProjectFoldersList { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::ProjectFoldersAdd { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::ProjectFoldersRemove { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::ProjectComponentsList { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::ProjectComponentsSet { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::ListConfig { reply } => {
            let _ = reply.send(Err(refusal));
        }
        Command::SetConfig { reply, .. } | Command::ResetConfig { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::Team(command) => teams::refuse(command, refusal),
        Command::Room(command) => team_room::refuse(command, refusal),
        Command::Routine(command) => team_routines::refuse(command, refusal),
        Command::Swarm(command) => team_swarm::refuse(command, refusal),
        Command::WorkspaceSwarm(command) => workspace_swarm::refuse(command, refusal),
        Command::Teamwork(command) => teamwork::refuse(command, refusal),
        Command::Extension(command) => extensions::refuse_while_down(command, refusal),
        Command::Automation(command) => automations::refuse(command, refusal),
        Command::Calendar(command) => calendar::refuse(command, refusal),
        Command::History(command) => history::refuse(command, refusal),
        Command::Files(command) => files::refuse(command, refusal),
        Command::HostExtension { command, .. } => extensions::refuse_while_down(command, refusal),
        Command::HostRead { .. } => {}
        Command::HostAgentStop { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::Skills { .. } | Command::HostSkills { .. } | Command::SkillPlacement { .. } => {}
        cmd @ (Command::SkillDeletePreview { .. }
        | Command::SkillDelete { .. }
        | Command::SkillTrashList { .. }
        | Command::SkillTrashRestore { .. }
        | Command::SkillTrashPurge { .. }) => skills::refuse_delete(cmd, refusal),
        Command::ListDevices { reply } => {
            let _ = reply.send(Err(refusal));
        }
        Command::RevokeDevice { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::CreateOffer { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::CancelOffer { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::NetworkStatus { reply } => {
            let _ = reply.send(Err(refusal));
        }
        Command::AgentStart { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::AgentPrompt { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::AgentStop { reply, .. }
        | Command::AgentResume { reply, .. }
        | Command::AgentForget { reply, .. }
        | Command::AgentRename { reply, .. }
        | Command::AgentArchive { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::BringBack { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::MarkSeen { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::AgentSetMode { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::AgentSetOptions { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::AgentSettingsGet { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::AgentSettingsSet { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::Delegate { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        Command::Terminal(command) => terminals::refuse_while_down(command),
        Command::Secret(command) => secrets::refuse_while_down(command, refusal),
        Command::HostedServices { command, .. } => {
            hosted_services::refuse_while_down(command, refusal);
        }
        Command::Account(command) => accounts::refuse_while_down(command, refusal),
        Command::AgentModels(command) => model_listings::refuse_while_down(command, refusal),
        Command::AgentQueue(command) => agent_queue::refuse_while_down(command, refusal),
        Command::Chat(command) => chat::refuse_while_down(command, refusal),
        other => git::refuse(other, refusal),
    }
}

/// Connects to the local daemon and rejects stale/mismatched local builds, performing at most one
/// bounded graceful restart when `autostart` is enabled. Remote/paired hosts never use this path.
async fn connect_local_checked(
    profile: &Profile,
    options: ConnectOptions,
    sibling_exe: Option<&Path>,
    desktop_version: &str,
    stale_restart_attempted: bool,
) -> ConnectOutcome {
    let client = match Client::connect(profile, options.clone()).await {
        Ok(client) => client,
        Err(error) => return ConnectOutcome::Client(error),
    };
    let Err(mismatch) = check_local_daemon(&client, desktop_version, sibling_exe).await else {
        return ConnectOutcome::Ready(client);
    };

    if options.autostart.is_none() {
        client.close();
        return ConnectOutcome::StaleDaemon {
            reason: mismatch.no_autostart_reason(),
            restart_attempted: stale_restart_attempted,
        };
    }

    if stale_restart_attempted {
        client.close();
        return ConnectOutcome::StaleDaemon {
            reason: mismatch.restart_failed_reason("automatic restart was already attempted once"),
            restart_attempted: true,
        };
    }

    match restart_stale_local_daemon(profile, options, client, sibling_exe, desktop_version).await {
        Ok(new_client) => ConnectOutcome::Ready(new_client),
        Err(detail) => ConnectOutcome::StaleDaemon {
            reason: mismatch.restart_failed_reason(&detail),
            restart_attempted: true,
        },
    }
}

async fn check_local_daemon(
    client: &Client,
    desktop_version: &str,
    sibling_exe: Option<&Path>,
) -> Result<(), LocalDaemonMismatch> {
    check_local_welcome(client.welcome(), desktop_version)?;
    if let Some(path) = sibling_exe
        && client.has_capability(capabilities::SERVICE)
        && let Ok(info) = client.service_info().await
    {
        check_sibling_binary_freshness(path, info.started_at_ms)?;
    }
    Ok(())
}

async fn restart_stale_local_daemon(
    profile: &Profile,
    options: ConnectOptions,
    client: Client,
    sibling_exe: Option<&Path>,
    desktop_version: &str,
) -> Result<Client, String> {
    if !client.has_capability(capabilities::SERVICE) {
        client.close();
        return Err("the running local service does not support graceful shutdown".to_owned());
    }
    let stop_result = tokio::time::timeout(STALE_SHUTDOWN_TIMEOUT, client.shutdown()).await;
    client.close();
    drop(client);
    match stop_result {
        Ok(Ok(())) | Ok(Err(ClientError::Disconnected)) => {}
        Ok(Err(error)) => {
            return Err(format!("graceful shutdown failed: {error}"));
        }
        Err(_) => {
            return Err("the outdated local service did not stop in time".to_owned());
        }
    }

    wait_for_lock_release(&profile.lock_path()).await?;

    let new_client = Client::connect(profile, options)
        .await
        .map_err(|error| format!("reconnect after restart failed: {error}"))?;
    if let Err(still_mismatch) = check_local_daemon(&new_client, desktop_version, sibling_exe).await
    {
        new_client.close();
        return Err(format!(
            "the restarted daemon is still mismatched ({})",
            still_mismatch.describe()
        ));
    }
    Ok(new_client)
}

async fn wait_for_lock_release(lock_path: &Path) -> Result<(), String> {
    let deadline = Instant::now() + STALE_LOCK_RELEASE_TIMEOUT;
    loop {
        match lock_is_free(lock_path) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error) => {
                return Err(format!(
                    "could not inspect the service profile lock: {error}"
                ));
            }
        }
        if Instant::now() >= deadline {
            return Err(
                "the outdated local service did not release its profile lock in time".to_owned(),
            );
        }
        sleep(STALE_LOCK_POLL).await;
    }
}

fn lock_is_free(path: &Path) -> io::Result<bool> {
    let file: File = match OpenOptions::new().read(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error),
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            Ok(true)
        }
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use massorca_protocol::PeerInfo;
    use massorca_protocol::methods::agents::AgentDelegateParams;
    use massorca_server::{Service, ServiceConfig};
    use tokio::sync::oneshot;
    use tokio::time::timeout;

    use super::*;

    #[test]
    fn a_delegate_call_while_the_service_is_down_is_refused_at_once() {
        let params = AgentDelegateParams {
            ..crate::service::fixtures::base_agent_delegate_params()
        };
        let (reply, mut answer) = oneshot::channel();
        refuse_while_down(Command::Delegate { params, reply });
        assert!(matches!(
            answer.try_recv(),
            Ok(Err(Refusal::Unavailable { .. }))
        ));
    }

    fn test_profile(home: &Path) -> Profile {
        Profile::resolve_with(Some(home.to_path_buf()), Some("default".to_owned()), |_| {
            None
        })
        .expect("profile")
    }

    fn test_options(autostart: Option<Autostart>) -> ConnectOptions {
        let mut opts = ConnectOptions::new(PeerInfo {
            name: "massorca-desktop-test".to_owned(),
            version: "0.1.0".to_owned(),
        });
        opts.autostart = autostart;
        opts.connect_timeout = Duration::from_secs(5);
        opts
    }

    async fn start_test_service(home: &Path, version: &str) -> massorca_server::RunningService {
        Service::start(ServiceConfig {
            profile: test_profile(home),
            server_name: "massorca".to_owned(),
            server_version: version.to_owned(),
        })
        .await
        .expect("service starts")
    }

    #[tokio::test]
    async fn no_autostart_surfaces_warning_instead_of_staying_attached_to_stale_daemon() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        massorca_profile::create_home(&home).expect("create home");
        let stale = start_test_service(&home, "0.0.9").await;

        let bridge = ServiceBridge::start_with_guard(
            test_profile(&home),
            test_options(None),
            None,
            "0.1.0".to_owned(),
        )
        .expect("bridge starts");
        let mut conn = bridge.handle().watch_connection();
        timeout(
            Duration::from_secs(10),
            conn.wait_for(|s| matches!(s, ConnectionState::Unreachable { .. })),
        )
        .await
        .expect("unreachable arrives")
        .expect("watch open");

        let state = bridge.handle().connection();
        match state {
            ConnectionState::Unreachable { reason } => {
                assert!(reason.contains("0.0.9"), "{reason}");
                assert!(reason.contains("0.1.0"), "{reason}");
                assert!(reason.contains("automatic restart is disabled"), "{reason}");
            }
            other => panic!("expected Unreachable with warning, got {other:?}"),
        }

        drop(bridge);
        stale.shutdown_handle().shutdown();
        let _ = stale.wait().await;
    }

    #[tokio::test]
    async fn newer_sibling_binary_detects_stale_same_version_daemon() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        massorca_profile::create_home(&home).expect("create home");
        let running = start_test_service(&home, "0.1.0").await;

        let sibling = temp.path().join("massorca.exe");
        let file = std::fs::File::create(&sibling).expect("create sibling");
        file.set_modified(SystemTime::now() + Duration::from_secs(30))
            .expect("set future mtime");

        let bridge = ServiceBridge::start_with_guard(
            test_profile(&home),
            test_options(None),
            Some(sibling),
            "0.1.0".to_owned(),
        )
        .expect("bridge starts");
        let mut conn = bridge.handle().watch_connection();
        timeout(
            Duration::from_secs(10),
            conn.wait_for(|s| matches!(s, ConnectionState::Unreachable { .. })),
        )
        .await
        .expect("unreachable arrives")
        .expect("watch open");

        let state = bridge.handle().connection();
        assert!(
            matches!(&state, ConnectionState::Unreachable { reason } if reason.contains("predates")),
            "expected stale binary warning, got {state:?}"
        );

        drop(bridge);
        running.shutdown_handle().shutdown();
        let _ = running.wait().await;
    }

    #[tokio::test]
    async fn bounded_restart_shuts_down_stale_daemon_and_reconnects_or_stops_after_one_try() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        massorca_profile::create_home(&home).expect("create home");
        let stale = start_test_service(&home, "0.0.9").await;

        // Provide a harmless runnable script as sibling autostart so `Client::connect` never fails
        // with an invalid executable format if it spawns during the brief replacement window.
        let dummy_exe = if cfg!(windows) {
            let script = temp.path().join("massorca-dummy.cmd");
            std::fs::write(&script, "@echo off\r\nping -n 3 127.0.0.1 >nul\r\n")
                .expect("dummy cmd");
            script
        } else {
            let script = temp.path().join("massorca-dummy.sh");
            std::fs::write(&script, "#!/bin/sh\nsleep 2\n").expect("dummy sh");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mut perms = std::fs::metadata(&script).expect("meta").permissions();
                perms.set_mode(0o755);
                std::fs::set_permissions(&script, perms).expect("chmod");
            }
            script
        };
        let options = test_options(Some(Autostart {
            exe: dummy_exe.clone(),
            args_extra: Vec::new(),
        }));

        // When the stale daemon gracefully stops, allow `wait_for_lock_release` to observe the
        // unlocked profile before bringing up the replacement "0.1.0" daemon for reconnect.
        let replacement_home = home.clone();
        let (fresh_tx, fresh_rx) = oneshot::channel();
        tokio::spawn(async move {
            let _ = stale.wait().await;
            sleep(Duration::from_millis(200)).await;
            let fresh = start_test_service(&replacement_home, "0.1.0").await;
            let _ = fresh_tx.send(fresh);
        });

        let outcome =
            connect_local_checked(&test_profile(&home), options, None, "0.1.0", false).await;
        match outcome {
            ConnectOutcome::Ready(client) => {
                assert_eq!(client.welcome().server.version, "0.1.0");
                client.close();
            }
            ConnectOutcome::Client(e) => panic!("unexpected client error: {e}"),
            ConnectOutcome::StaleDaemon { reason, .. } => {
                panic!("unexpected stale failure: {reason}")
            }
        }

        let fresh = fresh_rx.await.expect("fresh daemon started");

        // If `stale_restart_attempted` is already true, a second mismatch must not restart again.
        let second = connect_local_checked(
            &test_profile(&home),
            test_options(Some(Autostart {
                exe: dummy_exe,
                args_extra: Vec::new(),
            })),
            None,
            "0.2.0",
            true,
        )
        .await;
        assert!(matches!(
            second,
            ConnectOutcome::StaleDaemon {
                restart_attempted: true,
                ..
            }
        ));

        fresh.shutdown_handle().shutdown();
        let _ = fresh.wait().await;
    }

    #[tokio::test]
    async fn remote_paired_host_links_remain_exempt_from_local_stale_daemon_guard() {
        use massorca_client::{Connect, LiveHost, LiveState};

        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("remote-home");
        massorca_profile::create_home(&home).expect("create home");
        let remote_like = start_test_service(&home, "0.0.1").await;
        let profile = test_profile(&home);

        #[derive(Clone)]
        struct RemoteStandIn(Profile);

        impl Connect for RemoteStandIn {
            async fn connect(&mut self) -> Result<Client, ClientError> {
                Client::connect(&self.0, test_options(None)).await
            }
        }

        let live = LiveHost::start(
            RemoteStandIn(profile.clone()),
            Backoff::new(Duration::from_secs(60), Duration::from_secs(60)),
        );
        let mut states = live.subscribe();
        timeout(
            Duration::from_secs(10),
            states.wait_for(|s| matches!(s, LiveState::Connected { .. })),
        )
        .await
        .expect("remote host connects despite version mismatch")
        .expect("watch open");

        assert!(matches!(
            &*states.borrow(),
            LiveState::Connected { version, .. } if version == "0.0.1"
        ));

        // By contrast, the local daemon guard rejects the exact same "0.0.1" daemon for local links.
        let local_outcome =
            connect_local_checked(&profile, test_options(None), None, "0.1.0", false).await;
        assert!(matches!(local_outcome, ConnectOutcome::StaleDaemon { .. }));

        drop(live);
        remote_like.shutdown_handle().shutdown();
        let _ = remote_like.wait().await;
    }
}
