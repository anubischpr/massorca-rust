//! The `massorca` command line: global options and the command tree.

use std::path::PathBuf;

use clap::builder::FalseyValueParser;
use clap::{ArgAction, Args, Parser, Subcommand};

use crate::agent::AgentCommand;
use crate::extension::ExtensionCommand;
use crate::history::{HistoryImportArgs, HistoryListArgs, HistoryShowArgs};
use crate::marketplace::MarketplaceCommand;
use crate::skills::SkillCommand;
use crate::task::TaskCommand;
use crate::team::TeamCommand;
use crate::terminal::TerminalCommand;
use crate::usage::UsageArgs;

/// `--version` after the program name: the version and the protocol range, which a self-update checks (decision 0132).
pub fn version_text() -> &'static str {
    static TEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TEXT.get_or_init(|| {
        massorca_protocol::methods::self_update::version_text(
            env!("CARGO_PKG_VERSION"),
            massorca_protocol::ProtocolRange {
                min: massorca_protocol::MIN_PROTOCOL_VERSION,
                max: massorca_protocol::PROTOCOL_VERSION,
            },
        )
    })
}

/// Runs and controls the MassOrca service and reads and changes its settings.
#[derive(Debug, Parser)]
#[command(name = "massorca", version = version_text(), arg_required_else_help = true)]
pub struct Cli {
    /// Profile to use. Each profile has its own service and data.
    #[arg(long, global = true, value_name = "NAME", env = "MASSORCA_PROFILE")]
    pub profile: Option<String>,

    // No env attribute: `Profile` reads MASSORCA_HOME itself, so `service unit` never takes it.
    /// Directory that holds the profiles. Defaults to the platform data directory.
    #[arg(long, global = true, value_name = "DIR")]
    pub home: Option<PathBuf>,

    /// Host to address: a paired host name, or local (the default).
    #[arg(long, global = true, value_name = "NAME", env = "MASSORCA_HOST")]
    pub host: Option<String>,

    /// Print one JSON document on stdout instead of text.
    #[arg(long, global = true)]
    pub json: bool,

    /// Never start the service on its own; fail when it is not running.
    #[arg(
        long,
        global = true,
        env = "MASSORCA_NO_AUTOSTART",
        action = ArgAction::SetTrue,
        value_parser = FalseyValueParser::new()
    )]
    pub no_autostart: bool,

    #[command(subcommand)]
    pub command: Commands,
}

impl Cli {
    /// Whether this run prints JSON.
    pub fn wants_json(&self) -> bool {
        self.json
    }
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Runs the service and controls the running one.
    Service {
        #[command(subcommand)]
        command: ServiceCommand,
    },
    /// Internal standalone per-profile terminal host process.
    #[command(hide = true)]
    TerminalHost {
        #[command(subcommand)]
        command: TerminalHostCommand,
    },
    /// Starts the MassOrca desktop app on this profile and returns at once.
    Open,
    /// Reads, changes and resets settings. `config` is an older name for it.
    #[command(alias = "config")]
    Settings {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Registers, lists, shows and removes projects: git repositories and folders.
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    /// Creates, lists, shows and removes workspaces: worktrees and folders of a project.
    #[command(visible_alias = "ws")]
    Workspace {
        #[command(subcommand)]
        command: WorkspaceCommand,
    },
    /// Starts terminals in workspaces and works with them: type, read, attach, resize and stop.
    Terminal {
        #[command(subcommand)]
        command: TerminalCommand,
    },
    /// Checks and fixes who can reach the profile's folders on this computer.
    Profile {
        #[command(subcommand)]
        command: ProfileCommand,
    },
    /// Puts `massorca` on this user's PATH, and takes it off again. Works on this computer only.
    Cli {
        #[command(subcommand)]
        command: CliCommand,
    },
    /// Makes pairing offers for other computers, and pairs this computer with a server.
    Pair {
        #[command(subcommand)]
        command: PairCommand,
    },
    /// Lists, revokes and identifies the devices paired with the service.
    Device {
        #[command(subcommand)]
        command: DeviceCommand,
    },
    /// Shows the network state of the service, and this computer's Tailscale state.
    Server {
        #[command(subcommand)]
        command: ServerCommand,
    },
    /// Shows each agent account's usage and limits, read on the host that runs the agents. Works with --host.
    Usage(UsageArgs),
    /// Lists the Claude Code and Codex conversations this host kept, or shows one page of a conversation's messages.
    /// Read-only; works with --host.
    History {
        #[command(subcommand)]
        command: HistoryCommand,
    },
    /// Lists, checks, removes and discovers the hosts this client paired with, and installs new ones over SSH.
    Host {
        #[command(subcommand)]
        command: HostCommand,
    },
    /// Lists every command with its method, permission and parameters, for agents.
    AgentContext,
    /// Runs coding agents in workspaces and lists the agent kinds.
    Agent {
        #[command(subcommand)]
        command: AgentCommand,
    },
    /// Reads and changes the git state of a workspace.
    Git {
        #[command(subcommand)]
        command: crate::git::GitCommand,
    },
    /// Shows the pull or merge request of a workspace's branch, creates one, says whether one can be created (decision
    /// 0186), and shows whether the host's gh and glab are signed in (decision 0188).
    Review {
        #[command(subcommand)]
        command: crate::review::ReviewCommand,
    },
    /// Lists and reads the files of a workspace, held inside its root. Works with --host.
    File {
        #[command(subcommand)]
        command: crate::file::FileCommand,
    },
    /// Stores secrets for agents and lists them by name. Values are never printed.
    Secret {
        #[command(subcommand)]
        command: crate::secret::SecretCommand,
    },
    /// Creates, lists, shows and removes Bot Teams: teams, their bots and projects, and their Boards.
    Team {
        #[command(subcommand)]
        command: TeamCommand,
    },
    /// Coordinates Workspace Swarm missions, persistent board posts, unlisted workers, and monitor lifecycle.
    Swarm {
        #[command(subcommand)]
        command: crate::swarm::SwarmCommand,
    },
    /// Creates, lists, shows, finishes and removes the tasks on a team's Board.
    Task {
        #[command(subcommand)]
        command: TaskCommand,
    },
    /// Creates and binds orchestration Runs and their tasks for coordinator agents (decision 0190); apart from `task`.
    Orchestration {
        #[command(subcommand)]
        command: crate::orchestration::OrchestrationCommand,
    },
    /// Starts, inspects, pauses, resumes, approves gates, and rotates Teamwork runs (`teamwork/1`).
    Teamwork {
        #[command(subcommand)]
        command: crate::teamwork::TeamworkCommand,
    },
    /// Creates, edits, lists, shows, removes, enables and disables scheduled automations (decision 0123).
    Automations {
        #[command(subcommand)]
        command: crate::automations::AutomationsCommand,
    },
    /// Lists the runs of routines and automations in a window of days, on the shared schedule (decision 0124).
    Calendar(crate::calendar::CalendarArgs),
    /// Installs, lists, enables, disables and removes extensions, such as the agent packages.
    #[command(visible_alias = "ext")]
    Extension {
        #[command(subcommand)]
        command: ExtensionCommand,
    },
    /// Lists the skills agent tools and registered projects keep on this host, and the roots they were read from.
    Skills {
        #[command(subcommand)]
        command: SkillCommand,
    },
    /// Lists, connects and disconnects the hosted services, such as GitLab and Gitea, on a host.
    Marketplace {
        #[command(subcommand)]
        command: MarketplaceCommand,
    },
    /// Inspects and controls live embedded browser tabs in MassOrca Desktop (`tabs`, `navigate`, `eval`, `inspect`).
    Browser {
        #[command(subcommand)]
        command: crate::browser::BrowserCommand,
    },
}

/// `massorca history`: the conversations the local agents kept (decisions 0157, 0246).
#[derive(Debug, Subcommand)]
pub enum HistoryCommand {
    /// Lists the Claude Code, Codex, and Antigravity conversations this host kept, newest first.
    List(HistoryListArgs),
    /// Shows one page of a conversation's messages, by the id `history list` prints.
    Show(HistoryShowArgs),
    /// Imports a local Claude Code, Codex, or Antigravity conversation into a MassOrca workspace.
    Import(HistoryImportArgs),
}

#[derive(Debug, Subcommand)]
pub enum ServiceCommand {
    /// Runs the service in this process until it is stopped. Prints its readiness record once it accepts connections.
    Run(RunArgs),
    /// Shows whether the service is running. Never starts it.
    Status,
    /// Shows the service's identity. Starts the service when it is not running.
    Info,
    /// Stops the service. Succeeds when it is not running.
    Stop,
    /// Stops the service, then starts it again.
    Restart,
    /// Shows the git, forge CLI and shell tools on the service's host. Works with --host.
    Tools {
        /// Detects the tools again instead of answering from the service's last detection.
        #[arg(long)]
        refresh: bool,
    },
    /// Prints the systemd user unit that runs the service on a Linux server.
    Unit(UnitArgs),
    /// The local trace logs of the profile.
    Log {
        #[command(subcommand)]
        command: ServiceLogCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum TerminalHostCommand {
    /// Runs the standalone per-profile terminal host until stopped.
    Serve,
}

#[derive(Debug, Subcommand)]
pub enum ServiceLogCommand {
    /// Prints the logs folder and the newest service and desktop log files. Never starts the service.
    Path,
}

#[derive(Debug, Subcommand)]
pub enum CliCommand {
    /// Puts `massorca` on your PATH for this user only, without administrator rights: a link in `~/.local/bin` on
    /// Unix, a command file in a folder added to your Windows user PATH. Running it again changes nothing.
    Install,
    /// Removes what `cli install` made: the link or command file, and its PATH entry once its folder is empty.
    /// A file massorca did not make is left in place.
    Uninstall,
    /// Shows whether `massorca` is on your PATH and which binary it runs. Changes nothing.
    Status,
}

#[derive(Debug, Subcommand)]
pub enum ProfileCommand {
    /// Makes the home private when other programs on this computer could change its files. Prints the access
    /// entries it removes and keeps, and changes them only with --yes; without it, it exits 0 having changed nothing.
    Secure(ProfileSecureArgs),
}

#[derive(Debug, Args)]
pub struct ProfileSecureArgs {
    /// Apply the change. Existing files are kept and trusted as they are, so review them first.
    #[arg(long)]
    pub yes: bool,
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Also write log lines to stderr.
    #[arg(long)]
    pub log_stderr: bool,
    /// Address for network clients, repeatable: tailscale[:PORT], localhost:PORT or IP:PORT. Also MASSORCA_LISTEN.
    #[arg(
        long = "listen",
        value_name = "ADDR",
        env = "MASSORCA_LISTEN",
        value_delimiter = ','
    )]
    pub listen: Vec<String>,
    /// Allows a listen address on every interface (0.0.0.0 or ::), which public networks can reach.
    #[arg(long)]
    pub allow_all_interfaces: bool,
    /// Repoints a stale `massorca` command at this binary (decision 0113); set by the desktop, not by people.
    #[arg(long, hide = true)]
    pub repair_command: bool,
    /// Where an autostarting client reads why the service did not start; set by the client, not by people.
    #[arg(long, hide = true, value_name = "FILE")]
    pub start_status: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct UnitArgs {
    /// Listen address the unit passes to `service run`, repeatable. Defaults to tailscale.
    #[arg(long = "listen", value_name = "ADDR")]
    pub listen: Vec<String>,
    /// Binary the unit runs. Defaults to %h/.massorca/bin/massorca.
    #[arg(long, value_name = "PATH")]
    pub exe: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Shows one setting and whether it still has its default value.
    Get(ConfigGetArgs),
    /// Changes one setting. The value is parsed as JSON when it is valid JSON, otherwise taken as text.
    Set(ConfigSetArgs),
    /// Lists every setting.
    List,
    /// Removes the stored value, so the setting's default applies again.
    Reset(ConfigGetArgs),
}

#[derive(Debug, Subcommand)]
pub enum ProjectCommand {
    /// Registers a git repository, or a folder with --folder. Without a kind, a directory inside a repository is a git project.
    Add(ProjectAddArgs),
    /// Clones a git URL into a new folder on the service's host, then registers it as a git project.
    Clone(ProjectCloneArgs),
    /// Shows, sets or clears the GitHub CLI account a project's clone, git and `gh` calls use (decision 0262).
    GithubAccount {
        #[command(subcommand)]
        command: ProjectGithubAccountCommand,
    },
    /// Lists the repositories one of the host's GitHub CLI accounts can reach, newest push first, without switching
    /// the active account.
    GithubRepos {
        /// The account, as `host/login` or a bare login on github.com.
        #[arg(long, value_name = "HOST/LOGIN")]
        account: String,
        /// Keeps only repositories whose `owner/name` or description holds this text.
        #[arg(long, value_name = "TEXT")]
        query: Option<String>,
        /// Repositories per page, 1 to 100. Defaults to 30.
        #[arg(long, value_name = "N")]
        limit: Option<u32>,
        /// The page to show, from 1.
        #[arg(long, value_name = "N")]
        page: Option<u32>,
    },
    /// Lists every project, ordered by name.
    List,
    /// Shows one project, selected by id, name or path.
    Show {
        /// Project id, name or path.
        project: String,
    },
    /// Shows what `project add` without a kind would register for a directory, without registering it.
    Inspect {
        /// Directory to inspect. A relative path is taken from the current directory.
        path: PathBuf,
    },
    /// Unregisters a project. Refused while it has workspaces, unless their records are forgotten. Its files stay.
    Rm {
        /// Project id, name or path.
        project: String,
        /// Also forgets the project's workspace records. No file, folder, worktree or branch is touched.
        #[arg(long)]
        forget_workspaces: bool,
    },
    /// Sets the base that a project's new workspaces start from, or clears it with --clear.
    SetBase {
        /// Project id, name or path.
        project: String,
        /// A branch, remote branch or commit that resolves to a commit, such as `origin/develop`.
        #[arg(required_unless_present = "clear")]
        base: Option<String>,
        /// Clears the base, so new workspaces start from the repository's default branch.
        #[arg(long, conflicts_with = "base")]
        clear: bool,
    },
    /// Changes a project's icon: `--icon` sets it, `--clear-icon` removes it so the project shows the default one, and
    /// `--refresh-icon` detects it again.
    Update {
        /// Project id, name or path.
        project: String,
        /// The icon: `emoji:<emoji>`, `lucide:<name>[:<colour>]` or `image:<PNG file>`.
        #[arg(
            long,
            value_name = "ICON",
            conflicts_with_all = ["clear_icon", "refresh_icon"],
            required_unless_present_any = ["clear_icon", "refresh_icon"]
        )]
        icon: Option<String>,
        /// Removes the icon, so the project shows the default one.
        #[arg(long, conflicts_with = "refresh_icon")]
        clear_icon: bool,
        /// Detects the icon again: the repository's files, then its GitHub owner's avatar. An icon the owner set is kept.
        #[arg(long)]
        refresh_icon: bool,
    },
    /// Turns a folder project into a git project: `git init` and an empty first commit in its folder. Its folder workspaces stay.
    InitGit {
        /// Project id, name or path.
        project: String,
    },
    /// Shows a project's massorca.yaml setup and archive scripts with their hashes and whether each is trusted.
    Scripts {
        /// Project id, name or path.
        project: String,
        /// Reads the scripts from this workspace's folder, the copy a create of its branch runs.
        #[arg(long, value_name = "WORKSPACE")]
        workspace: Option<String>,
    },
    /// Shows a project's massorca.yaml setup and archive scripts with their hashes; `--hash` trusts the shown script with
    /// that hash. A script runs only once its exact content is trusted, and a changed script needs trust again.
    TrustScripts {
        /// Project id, name or path.
        project: String,
        /// Reads the scripts from this workspace's folder, the copy a create of its branch runs.
        #[arg(long, value_name = "WORKSPACE")]
        workspace: Option<String>,
        /// Trusts the shown script with this hash. Repeat it to trust both scripts.
        #[arg(long = "hash", value_name = "HASH")]
        hashes: Vec<String>,
    },
}

#[derive(Debug, Args)]
pub struct ProjectAddArgs {
    /// Directory to register. A relative path is taken from the current directory.
    pub path: PathBuf,
    /// Name of the project. Defaults to the directory's name.
    #[arg(long, value_name = "NAME")]
    pub name: Option<String>,
    /// Register the directory as a folder, even when it is inside a repository.
    #[arg(long, conflicts_with = "git")]
    pub folder: bool,
    /// Register a git repository; fail when the directory is not inside one.
    #[arg(long)]
    pub git: bool,
    /// Directory that holds this project's workspaces. Defaults to a folder named after the project under the workspaces default root, or to the default root itself when workspaces.layout is flat.
    #[arg(long, value_name = "DIR")]
    pub workspaces_root: Option<PathBuf>,
    /// The icon the project shows: `emoji:<emoji>`, `lucide:<name>` or `image:<PNG file>`. Unset, the icon the repository's files hold is used, if any.
    #[arg(long, value_name = "ICON")]
    pub icon: Option<String>,
}

#[derive(Debug, Args)]
pub struct ProjectCloneArgs {
    /// The repository: an https, http, ssh, git or file URL, an scp-like `user@host:path`, or a local path.
    pub url: String,
    /// Folder to clone into, missing or empty. Defaults to the URL's last path segment without `.git`, under the
    /// current directory. On a remote host it must be absolute.
    pub dir: Option<PathBuf>,
    /// Name of the project. Defaults to the folder's name.
    #[arg(long, value_name = "NAME")]
    pub name: Option<String>,
    /// Directory that holds this project's workspaces, as for `project add`.
    #[arg(long, value_name = "DIR")]
    pub workspaces_root: Option<PathBuf>,
    /// The icon the project shows, as for `project add`.
    #[arg(long, value_name = "ICON")]
    pub icon: Option<String>,
    /// Clones as one of the host's GitHub CLI accounts, `host/login` or a bare login on github.com, and keeps it as
    /// the project's account. The host's active `gh` account is not switched.
    #[arg(long, value_name = "HOST/LOGIN")]
    pub account: Option<String>,
}

/// `massorca project github-account show|set|clear`.
#[derive(Debug, Subcommand)]
pub enum ProjectGithubAccountCommand {
    /// Shows the GitHub CLI account a project uses, if any.
    Show {
        /// Project id, name or path.
        project: String,
    },
    /// Makes one of the host's GitHub CLI accounts the one a project uses.
    Set {
        /// Project id, name or path.
        project: String,
        /// The account, as `host/login` or a bare login on github.com.
        #[arg(value_name = "HOST/LOGIN")]
        account: String,
    },
    /// Clears a project's GitHub CLI account, so it uses the host's active `gh` account again.
    Clear {
        /// Project id, name or path.
        project: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum WorkspaceCommand {
    /// Creates a worktree on a new branch (git project), or registers a folder (folder project). With `--in-place`,
    /// registers the project's own checkout instead (decision 0112).
    Create(Box<WorkspaceCreateArgs>),
    /// Lists every workspace that is not archived, or only those of one project; `--archived` adds the archived ones,
    /// and `--parent` only the children of one workspace.
    List(WorkspaceListArgs),
    /// Shows one workspace, selected by id, name or path.
    Show {
        /// Workspace id, name or path.
        workspace: String,
    },
    /// Archives a workspace: `workspace list` leaves it out until `--archived` asks for it. Changes nothing else.
    Archive {
        /// Workspace id, name or path.
        workspace: String,
    },
    /// Lists an archived workspace again.
    Unarchive {
        /// Workspace id, name or path.
        workspace: String,
    },
    /// Pins a workspace. A pin is stored and orders no listing.
    Pin {
        /// Workspace id, name or path.
        workspace: String,
    },
    /// Unpins a workspace.
    Unpin {
        /// Workspace id, name or path.
        workspace: String,
    },
    /// Sets or clears the parent of a workspace (decision 0202).
    Parent {
        #[command(subcommand)]
        command: WorkspaceParentCommand,
    },
    /// Shows the workspace that contains the current directory, or the one that contains --path.
    Current(WorkspaceCurrentArgs),
    /// Removes a workspace. A worktree is deleted with its directory; a folder and an in-place workspace (the project's
    /// own checkout) are only forgotten.
    Rm {
        /// Workspace id, name or path.
        workspace: String,
        /// Discard uncommitted and untracked changes in the worktree.
        #[arg(long)]
        force: bool,
        /// Delete ignored files in the worktree. Git does not list them, and force does not cover them.
        #[arg(long)]
        discard_ignored: bool,
        /// Forget a workspace whose directory git does not recognise, keeping the directory.
        #[arg(long)]
        forget_orphan: bool,
        /// Remove the workspaces of delegated children first, deepest first, with the same checks and flags.
        #[arg(long)]
        with_children: bool,
        /// Remove the worktree even when the project's archive script fails or times out.
        #[arg(long)]
        allow_failed_archive: bool,
    },
    /// Renames a workspace or sets its comment or one-line row name. A worktree's directory and branch keep their names.
    Update {
        /// Workspace id, name or path.
        workspace: String,
        /// The new name, checked the way a name given to `workspace create` is.
        #[arg(long)]
        name: Option<String>,
        /// The comment shown on the workspace; an empty one clears it.
        #[arg(long)]
        comment: Option<String>,
        /// A manual one-line label for the workspace row; an empty one clears it.
        #[arg(long, value_name = "ROW_NAME")]
        row_name: Option<String>,
    },
    /// Renames a workspace whose name the service chose, and its unpublished branch. The folder keeps its name.
    Rename {
        /// Workspace id, name or path.
        workspace: String,
        /// The new name; a taken one moves on to `NAME-2` .. `NAME-100`.
        new_name: String,
        /// Required: only a name the service chose (a generated or derived one) is renamed.
        #[arg(long, required = true)]
        from_generated: bool,
        /// Refuse unless the worktree is still on this branch.
        #[arg(long, value_name = "BRANCH")]
        expected_branch: Option<String>,
    },
    /// Checks that a workspace's folder exists and is readable and, for a worktree, that git still lists it.
    Check {
        /// Workspace id, name or path.
        workspace: String,
    },
    /// Lists a workspace's agent sessions and terminals, or with --stop ends every live run and terminal in it; the
    /// workspace itself stays.
    Sessions(WorkspaceSessionsArgs),
}

#[derive(Debug, Subcommand)]
pub enum WorkspaceParentCommand {
    /// Makes PARENT the parent of WORKSPACE, which `workspace list --parent PARENT` then lists. A workspace cannot be its
    /// own parent, and no loop of parents is allowed.
    Set {
        /// Workspace id, name or path of the child.
        workspace: String,
        /// Workspace id, name or path of the parent.
        parent: String,
    },
    /// Clears the parent of a workspace.
    Clear {
        /// Workspace id, name or path.
        workspace: String,
    },
}

#[derive(Debug, Args)]
pub struct WorkspaceSessionsArgs {
    /// Workspace id, name or path.
    pub workspace: String,
    /// Stop every live agent run and terminal in the workspace, and keep the workspace.
    #[arg(long)]
    pub stop: bool,
}

#[derive(Debug, Args)]
pub struct WorkspaceCreateArgs {
    /// Project id, name or path.
    pub project: String,
    /// Name of the workspace, cleaned for its folder and branch (accents folded, other characters
    /// become `-`). Omit it to generate one, or with `--in-place` to take the project's name.
    pub name: Option<String>,
    /// Branch to create or check out. Defaults to the workspace name, after the branch prefix
    /// (`workspaces.branch_prefix`) when one is set.
    #[arg(long, value_name = "BRANCH")]
    pub branch: Option<String>,
    /// Commit or ref the new branch starts from. `origin/x` means the remote-tracking branch. Defaults to the
    /// default branch (what `origin/HEAD` points at, else `origin/main`, `origin/master`, `main`, `master`), else HEAD.
    #[arg(long, value_name = "REF")]
    pub base: Option<String>,
    /// Check out an existing local branch instead of creating one.
    #[arg(long)]
    pub existing_branch: bool,
    /// Fetch the base from its remote first; a failed fetch starts from the local copy.
    #[arg(long)]
    pub refresh_base: bool,
    /// Directory of the worktree. A relative path is taken from the current directory.
    #[arg(long, value_name = "DIR")]
    pub path: Option<PathBuf>,
    /// Client request id: repeating it returns the first workspace instead of creating another.
    #[arg(long, value_name = "ID")]
    pub request_id: Option<String>,
    /// Do not run the setup script of the new worktree's `massorca.yaml`.
    #[arg(long)]
    pub no_setup: bool,
    /// When the name, its branch or its folder is taken, use the next free `NAME-2` .. `NAME-100` instead of refusing.
    /// Not with `--branch`, `--existing-branch` or `--path`.
    #[arg(long)]
    pub unique: bool,
    /// Marks NAME as derived by a script, not typed, so `workspace rename --from-generated` may replace it. Ignored with
    /// `--branch` or `--existing-branch`. For scripts and tests.
    #[arg(long)]
    pub name_generated: bool,
    /// Registers the project's own checkout as its workspace: no worktree or branch is made, and removing the workspace
    /// only forgets it (decision 0112). NAME defaults to the project's name. Not with `--branch`, `--base`,
    /// `--existing-branch`, `--refresh-base`, `--path`, `--unique` or `--name-generated`.
    #[arg(long)]
    pub in_place: bool,
    /// Starts this agent kind in the new workspace in the same call, once it exists. A start that fails keeps the
    /// workspace and is reported; the options below need it (decision 0175).
    #[arg(long, value_name = "KIND")]
    pub agent: Option<String>,
    /// The first prompt of `--agent`, at most 128 KiB.
    #[arg(long, value_name = "TEXT", requires = "agent")]
    pub prompt: Option<String>,
    /// Starts `--agent` as a structured chat (`agent.chat.start`) instead of in a terminal.
    #[arg(long, requires = "agent")]
    pub chat: bool,
    /// The account `--agent` uses, instead of the project's choice or the kind's active account.
    #[arg(long, value_name = "ACCOUNT", requires = "agent")]
    pub account: Option<String>,
    /// The model `--agent` runs, passed to the kind's model flag.
    #[arg(long, value_name = "MODEL", requires = "agent")]
    pub model: Option<String>,
    /// The permission mode of `--agent`, one the kind lists in `agent kinds`; the kind's default otherwise.
    #[arg(long, value_name = "MODE", requires = "agent")]
    pub mode: Option<String>,
    /// The reasoning effort of `--agent`, passed to the kind's effort flag.
    #[arg(long, value_name = "EFFORT", requires = "agent")]
    pub effort: Option<String>,
    /// Fast mode for `--agent`: passed to the settings the kind declares for it.
    #[arg(long, requires = "agent")]
    pub fast: bool,
}

#[derive(Debug, Args)]
pub struct WorkspaceListArgs {
    /// Only the workspaces of this project (id, name or path).
    #[arg(long, value_name = "PROJECT")]
    pub project: Option<String>,
    /// Lists the archived workspaces too, among the others (decision 0187).
    #[arg(long)]
    pub archived: bool,
    /// Only the children of this workspace, those whose parent it is (id, name or path, decision 0202).
    #[arg(long, value_name = "WORKSPACE")]
    pub parent: Option<String>,
}

#[derive(Debug, Args)]
pub struct WorkspaceCurrentArgs {
    /// Directory to look up. Defaults to the current directory; required with --host.
    #[arg(long, value_name = "DIR")]
    pub path: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct ConfigGetArgs {
    /// Setting key, for example workspaces.default_root or workspaces.layout.
    pub key: String,
    /// Owner of the setting: core (default) or ext:<id>.
    #[arg(long, value_name = "OWNER")]
    pub owner: Option<String>,
}

#[derive(Debug, Args)]
pub struct ConfigSetArgs {
    /// Setting key, for example workspaces.default_root or workspaces.layout.
    pub key: String,
    /// New value: JSON when it parses, otherwise plain text.
    #[arg(allow_hyphen_values = true)]
    pub value: String,
    /// Owner of the setting: core (default) or ext:<id>.
    #[arg(long, value_name = "OWNER")]
    pub owner: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum PairCommand {
    /// Makes a pairing offer on the service. Only its owner or a device-admin can, and it works once.
    Offer(PairOfferArgs),
    /// Pairs this computer with the server of an offer, and stores the server as a host.
    Accept(PairAcceptArgs),
    /// Retires a pending offer before it expires, so a code that leaked no longer pairs.
    Cancel(PairCancelArgs),
}

#[derive(Debug, Args)]
#[command(group(clap::ArgGroup::new("which").required(true).args(["offer_id", "all"])))]
pub struct PairCancelArgs {
    /// The offer id `pair offer` printed.
    // Ids are base64url and may start with '-'.
    #[arg(value_name = "OFFER-ID", allow_hyphen_values = true)]
    pub offer_id: Option<String>,
    /// Retires every pending offer of the service.
    #[arg(long)]
    pub all: bool,
}

#[derive(Debug, Args)]
pub struct PairOfferArgs {
    /// Accepted for compatibility: a new device gets full access by default.
    #[arg(long, conflicts_with = "standard")]
    pub admin: bool,
    /// Advanced: a reduced device that can read and work in workspaces but not manage hosts or devices.
    #[arg(long)]
    pub standard: bool,
    /// Seconds the offer stays valid: 1 to 3600. The service default is 600.
    #[arg(long, value_name = "SECS")]
    pub ttl: Option<u32>,
    /// Address the new device dials, in place of the addresses the service is bound to; repeatable or
    /// comma-separated, at most 8. HOST takes the listener's port. Use it behind NAT, in a container or for an
    /// emulator (10.0.2.2 reaches the computer running an Android emulator).
    #[arg(long = "address", value_name = "HOST[:PORT]", value_delimiter = ',')]
    pub addresses: Vec<String>,
    /// Leaves out the QR code printed after the offer in text output.
    #[arg(long)]
    pub no_qr: bool,
}

#[derive(Debug, Args)]
pub struct PairAcceptArgs {
    /// The offer string, or - to read it from stdin, which keeps it out of shell history.
    pub offer: String,
    /// Host name to store the server as. Defaults to the server's name in the offer.
    #[arg(long, value_name = "HOST")]
    pub name: Option<String>,
    /// Name this computer has on the server. Defaults to this computer's host name.
    #[arg(long, value_name = "NAME")]
    pub device_name: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum DeviceCommand {
    /// Lists the paired devices, their scopes and state. Needs device-admin.
    List,
    /// Revokes a device: its connections close at once and it is refused afterwards.
    Revoke {
        /// Device id, or its name when that is unique.
        device: String,
    },
    /// Removes a revoked device from the list. Needs host-admin; an active device is refused.
    Forget {
        /// Device id, or its name when exactly one revoked device has it.
        device: String,
    },
    /// Gives a paired device full access, every scope, from its next connection. Needs host-admin.
    Grant {
        /// Device id, or its name when that is unique.
        device: String,
    },
    /// Shows the device this command runs as.
    Whoami,
}

#[derive(Debug, Subcommand)]
pub enum ServerCommand {
    /// Shows the listeners, server pin, devices and pending offers; on this computer also Tailscale.
    Status,
}

#[derive(Debug, Subcommand)]
pub enum HostCommand {
    /// Lists the hosts this client paired with. Makes no connection.
    List,
    /// Shows one host: addresses, pin, device and scopes.
    Show {
        /// Host name.
        name: String,
    },
    /// Forgets a host. Unless --keep-device, first revokes this device on the server when it answers.
    Remove(HostRemoveArgs),
    /// Connects to one host, or to every host, and reports whether it answers.
    Status {
        /// Host name. Without it, every host is checked.
        name: Option<String>,
        /// Keeps a connection to each host open and prints its state each time it changes, reconnecting by itself,
        /// until interrupted.
        #[arg(long)]
        watch: bool,
    },
    /// Checks one paired host step by step (address, port, key, protocol, pairing, service, round trip) and names
    /// the step that fails and how to fix it. Without a name, checks this computer's own service. Exit code 0 only
    /// when every check passes.
    SelfTest {
        /// Host name. Without it, this computer's own service is checked.
        name: Option<String>,
    },
    /// Lists the online Tailscale peers, and which of them run massorca.
    Discover,
    /// Installs or upgrades massorca on a Linux host over SSH, then pairs with it.
    AddSsh(HostAddSshArgs),
    /// Updates a paired host's service over its connection: shows the current version and the one to install, asks
    /// for confirmation, uploads the binary, and waits for the restarted service. Needs host-admin on the host.
    Update(HostUpdateArgs),
    /// Sets how a paired host is dialed: through ssh (`ssh -W`), for a host only a bastion reaches, or directly.
    /// Makes no connection.
    Route(HostRouteArgs),
    /// Shows the `ssh` program that SSH routes and installs run, and where it came from: `MASSORCA_SSH`, a fixed
    /// OpenSSH location or `PATH`. Spawns nothing unless `--version` asks for `ssh -V`, and reads no ssh configuration.
    SshInfo(SshInfoArgs),
    /// Shows the memory of the service and of its terminals, read on the host that runs them. Works with --host.
    Memory,
    /// Shows the TCP ports that the processes of each live terminal listen on, read on the host that runs them, with the
    /// URL each is opened at and whether a forward carries it. Works with --host.
    Ports,
    /// Listens on a local port and carries each connection to a loopback port on host NAME, until Ctrl+C or until the
    /// forward is stopped on the host. Needs host-admin on the host. With --list or --stop, reads or stops the host's
    /// forwards instead.
    Forward(HostForwardArgs),
    /// Saves port forwards per host (decision 0138): `add` saves one, `ls` lists them, `rm` removes one, and `restore`
    /// keeps the saved ones open until Ctrl+C, reopening them each time the host connects again.
    SavedForward(HostSavedForwardArgs),
}

#[derive(Debug, Args)]
pub struct HostSavedForwardArgs {
    #[command(subcommand)]
    pub action: HostSavedForwardCommand,
}

#[derive(Debug, Subcommand)]
pub enum HostSavedForwardCommand {
    /// Saves a forward from a loopback port on this computer to a loopback port on host NAME. Makes no connection.
    Add(HostSavedForwardAddArgs),
    /// Lists the forwards saved for host NAME. Makes no connection.
    Ls {
        /// Host name.
        name: String,
    },
    /// Removes the forward saved on a local port of host NAME. Makes no connection.
    Rm(HostSavedForwardRmArgs),
    /// Opens the forwards saved for host NAME and keeps them open until Ctrl+C. Each state change is printed: active,
    /// port_in_use, failed or waiting, and stopped at the end. A forward that cannot open stays saved and is tried again
    /// at the next connection. Needs host-admin on the host.
    Restore {
        /// Host name.
        name: String,
    },
}

#[derive(Debug, Args)]
pub struct HostSavedForwardAddArgs {
    /// Host name.
    pub name: String,
    /// Port on this computer, listened on at 127.0.0.1. Above 0: a restored forward keeps this port.
    #[arg(long, value_name = "PORT", value_parser = clap::value_parser!(u16).range(1..))]
    pub local: u16,
    /// Port on the host, reached on its loopback address (127.0.0.1, then ::1).
    #[arg(long, value_name = "PORT", value_parser = clap::value_parser!(u16).range(1..))]
    pub remote: u16,
}

#[derive(Debug, Args)]
pub struct HostSavedForwardRmArgs {
    /// Host name.
    pub name: String,
    /// Local port of the saved forward to remove.
    #[arg(long, value_name = "PORT", value_parser = clap::value_parser!(u16).range(1..))]
    pub local: u16,
}

#[derive(Debug, Args)]
pub struct HostForwardArgs {
    /// Host name, as `host list` shows it; `local` is this computer's own service.
    pub name: String,
    /// Port on the host, reached on its loopback address (127.0.0.1, then ::1).
    #[arg(required_unless_present_any = ["list", "stop"], conflicts_with_all = ["list", "stop"])]
    pub port: Option<u16>,
    /// Local port to listen on. Defaults to the host port; 0 picks a free one, which the first line prints.
    #[arg(long, value_name = "PORT", conflicts_with_all = ["list", "stop"])]
    pub local: Option<u16>,
    /// Local address to listen on. Any address other than a loopback one lets other machines reach the host port.
    #[arg(long, value_name = "ADDRESS", default_value = "127.0.0.1", conflicts_with_all = ["list", "stop"])]
    pub bind: std::net::IpAddr,
    /// Lists the forwards open on the host, from every device.
    #[arg(long, conflicts_with = "stop")]
    pub list: bool,
    /// Stops a forward on the host, by the id `--list` shows, and every connection it carries.
    #[arg(long, value_name = "FORWARD")]
    pub stop: Option<String>,
}

#[derive(Debug, Args)]
pub struct HostRemoveArgs {
    /// Host name.
    pub name: String,
    /// Forget the host without revoking this device on the server.
    #[arg(long)]
    pub keep_device: bool,
    /// Also stops and removes the service over SSH. Needs --ssh.
    #[arg(long, requires = "ssh")]
    pub uninstall: bool,
    /// SSH destination of the host to uninstall, as ssh takes it: [user@]host.
    #[arg(long, value_name = "TARGET", requires = "uninstall")]
    pub ssh: Option<String>,
}

#[derive(Debug, Args)]
pub struct HostUpdateArgs {
    /// Host name.
    pub name: String,
    /// massorca binary to install. Defaults to this massorca itself; any other file needs --sha256.
    #[arg(long, value_name = "PATH", conflicts_with = "rollback")]
    pub binary: Option<PathBuf>,
    /// The binary's SHA-256, as its release publishes it. Required with --binary.
    #[arg(long, value_name = "HEX", requires = "binary")]
    pub sha256: Option<String>,
    /// The version the binary reports, when it cannot run on this computer (built for another system).
    #[arg(long, value_name = "VERSION", conflicts_with = "rollback")]
    pub expect_version: Option<String>,
    /// Accepts a version older than the host's.
    #[arg(long, conflicts_with = "rollback")]
    pub allow_downgrade: bool,
    /// Reinstalls the version the host already runs.
    #[arg(long, conflicts_with = "rollback")]
    pub force: bool,
    /// Puts back the binary the last update replaced.
    #[arg(long)]
    pub rollback: bool,
    /// Confirms without asking. Required when the command does not run at a terminal.
    #[arg(long)]
    pub yes: bool,
}

#[derive(Debug, Args)]
#[command(group(clap::ArgGroup::new("how").required(true).args(["ssh", "direct"])))]
pub struct HostRouteArgs {
    /// Host name.
    pub name: String,
    /// SSH destination to dial through, as ssh takes it: [user@]host or a ~/.ssh/config alias.
    #[arg(long, value_name = "TARGET")]
    pub ssh: Option<String>,
    /// Extra option for ssh, repeatable: --ssh-arg -J --ssh-arg bastion.
    #[arg(
        long = "ssh-arg",
        value_name = "ARG",
        allow_hyphen_values = true,
        requires = "ssh"
    )]
    pub ssh_arg: Vec<String>,
    /// HOST:PORT the SSH target connects to. Defaults to the host's first address.
    #[arg(long, value_name = "HOST:PORT", requires = "ssh")]
    pub forward: Option<String>,
    /// Dials the host directly again and forgets its SSH route.
    #[arg(long)]
    pub direct: bool,
}

#[derive(Debug, Args)]
pub struct SshInfoArgs {
    /// Also runs `ssh -V` and prints its banner and whether SSH_ASKPASS brokering is available (OpenSSH 8.4 or later).
    /// Runs nothing else: no connection and no prompt.
    #[arg(long)]
    pub version: bool,
}

#[derive(Debug, Args)]
pub struct HostAddSshArgs {
    /// SSH destination, as ssh takes it: [user@]host.
    pub target: String,
    /// Linux massorca binary to install: an ELF file for x86_64 or aarch64.
    #[arg(long, value_name = "PATH")]
    pub binary: PathBuf,
    /// Host name to store the server as. Defaults to the server's name in the pairing offer.
    #[arg(long, value_name = "HOST")]
    pub name: Option<String>,
    /// Listen address for the service, repeatable. Defaults to tailscale.
    #[arg(long = "listen", value_name = "ADDR")]
    pub listen: Vec<String>,
    /// Extra option for ssh, repeatable: --ssh-arg -p --ssh-arg 2222.
    #[arg(long = "ssh-arg", value_name = "ARG", allow_hyphen_values = true)]
    pub ssh_arg: Vec<String>,
    /// Name this computer has on the server. Defaults to this computer's host name.
    #[arg(long, value_name = "NAME")]
    pub device_name: Option<String>,
    /// Pairs, and dials the host from then on, through the same ssh target and --ssh-arg values, for a host only
    /// ssh reaches (`host route`).
    #[arg(long)]
    pub tunnel: bool,
    /// Runs the install's ssh steps without batch mode, so ssh can ask on this terminal: a security key touch or PIN,
    /// a password or passphrase, a new host key. Every step is one ssh run and may ask again.
    #[arg(long)]
    pub interactive: bool,
}
