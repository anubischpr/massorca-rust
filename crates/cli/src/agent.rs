//! `massorca agent ...`: coding agents run by the service in workspaces (`docs/architecture/agents.md`).
//!
//! Each call connects on its own; a session keeps running after the command that started it exits.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;

use clap::{Args, Subcommand, ValueEnum};
use massorca_client::{Client, ClientError, Subscription};
use massorca_protocol::methods::agents::{
    ActivityState, AgentBringBackParams, AgentDelegateParams, AgentForgetParams, AgentForkParams,
    AgentKind, AgentLaunchParams, AgentLaunchReceipt, AgentListParams, AgentModels,
    AgentModelsParams, AgentPromptParams, AgentResumeParams, AgentSession, AgentSessionList,
    AgentSetModeParams, AgentSetOptionsParams, AgentStartParams, AgentWatchEvent, AgentWatchParams,
    BringBackPolicy, KindEffort, KindModel, LaunchDeliveryStatus, LaunchMode, LaunchPlacementKind,
    LaunchWorkspaceCreate, ModelSource, PromptAttachment,
};
use massorca_protocol::methods::agents::{AgentQueueEditParams, AgentQueueParams};
use massorca_protocol::methods::chat::RunType;
use massorca_protocol::methods::terminals::TerminalState;
use massorca_protocol::methods::workspaces::{BaseRefresh, WorkspaceSetup};

use crate::agent_accounts::{self, AccountsCommand};
use crate::agent_credentials::{self, CredentialsCommand};
use crate::agent_hook::{ENV_SESSION, ENV_TOKEN};
use crate::agent_settings::{self, SettingsCommand};
use crate::agent_text;
use crate::agent_title::{self, AgentTitleArgs};
use crate::connect::connect;
use crate::cwd_path::PathRules;
use crate::error::{CliError, exit};
use crate::output::Output;
use crate::stream_reconnect;
use crate::target::Target;
use crate::terminal_attach;

#[derive(Debug, Subcommand)]
pub enum AgentCommand {
    /// Lists the agent kinds: built in and declared in the profile, each one's package state, whether its program is detected, and any problems.
    Kinds,
    /// Lists the models a kind's picker offers for an account: the declared models, then the ones its vendor CLI lists.
    Models(ModelsArgs),
    /// Starts an agent in a workspace. The agent keeps running after this command exits.
    Start(AgentStartArgs),
    /// Resolves or creates a workspace and launches an agent with a structured launch receipt (decision 0250).
    Launch(Box<AgentLaunchArgs>),
    /// Lists agent sessions, newest first: every session, or those of one workspace.
    List(AgentListArgs),
    /// Shows one session's execution and activity, or every session's when none is named.
    Status(AgentStatusArgs),
    /// Ends a session's run. The session stays listed as exited until forgotten.
    Stop {
        /// Session id, or a unique prefix of at least 8 characters.
        session: String,
        /// Skip the grace period and end the agent's processes at once.
        #[arg(long)]
        force: bool,
    },
    /// Types a prompt into a session's terminal once its agent is idle or done, then submits it.
    Prompt(AgentPromptArgs),
    /// Starts a new run of an exited session with the agent's resume arguments; the session keeps its id.
    Resume {
        /// Session id, or a unique prefix of at least 8 characters.
        session: String,
        /// The run's permission mode. Without it: a mode set for this resume, else the last one unless it was a bypass
        /// mode, else the kind's default.
        #[arg(long, value_name = "MODE")]
        mode: Option<String>,
        /// The terminal's columns; the service default without it.
        #[arg(long, value_name = "COLS")]
        cols: Option<u16>,
        /// The terminal's rows; the service default without it.
        #[arg(long, value_name = "ROWS")]
        rows: Option<u16>,
    },
    /// Starts a new session from a copy of an exited session's conversation, with the kind's fork arguments, in the same
    /// workspace. The source session keeps its own conversation.
    Fork {
        /// The source session: id, or a unique prefix of at least 8 characters.
        session: String,
        /// The new session's first prompt, at most 8 KiB.
        #[arg(long, allow_hyphen_values = true)]
        prompt: Option<String>,
        /// The new run's permission mode; the kind's default without it.
        #[arg(long, value_name = "MODE")]
        mode: Option<String>,
        /// The new session's title; the source's title without it.
        #[arg(long)]
        title: Option<String>,
    },
    /// Switches a session's permission mode: at once where the kind has a live switch, otherwise at its next resume.
    Mode {
        /// Session id, or a unique prefix of at least 8 characters.
        session: String,
        /// One of the kind's permission modes, as `agent kinds` lists them.
        mode: String,
        /// Type the switch into an agent whose kind reports no activity, so it may be in the middle of a prompt.
        #[arg(long)]
        force: bool,
    },
    /// Changes a session's model, effort or fast mode: typed into its run where the kind declares a live command for it,
    /// otherwise applied at the session's next resume (decision 0171).
    SetOptions {
        /// Session id, or a unique prefix of at least 8 characters.
        session: String,
        /// The model, one the kind takes at start. Its ids come from `massorca agent models <kind>` (declared and listed).
        #[arg(long)]
        model: Option<String>,
        /// The effort level, one the kind takes at start. Its ids come from `massorca agent kinds` (the kind's levels) and
        /// `massorca agent models <kind>` (a model's own levels).
        #[arg(long)]
        effort: Option<String>,
        /// Turns fast mode on.
        #[arg(long, conflicts_with = "no_fast")]
        fast: bool,
        /// Turns fast mode off.
        #[arg(long = "no-fast")]
        no_fast: bool,
    },
    /// Marks a session's Waiting for you or Done state as seen, which clears its marker in every client.
    Seen {
        /// Session id, or a unique prefix of at least 8 characters.
        session: String,
    },
    /// Queues prompts behind a busy agent: each is typed once the agent is idle or done, in order (decision 0084).
    Queue {
        #[command(subcommand)]
        command: QueueCommand,
    },
    /// Forgets a session whose run has ended; with --remove-workspace, removes its workspace too, as `workspace rm`
    /// would, when no other session uses it.
    Forget {
        /// Session id, or a unique prefix of at least 8 characters.
        session: String,
        /// Also remove the session's workspace (its worktree and created branch; a folder workspace keeps its files).
        #[arg(long, conflicts_with = "preview")]
        remove_workspace: bool,
        /// With --remove-workspace: discard the worktree's uncommitted and untracked changes.
        #[arg(long, requires = "remove_workspace")]
        force: bool,
        /// With --remove-workspace: delete the worktree's ignored files (build output), which refuse removal otherwise.
        #[arg(long, requires = "remove_workspace")]
        discard_ignored: bool,
        /// With --remove-workspace: remove the worktree even when the project's archive script fails or times out.
        #[arg(long, requires = "remove_workspace")]
        allow_failed_archive: bool,
        /// Print what forgetting the session with its workspace would meet, and change nothing.
        #[arg(long)]
        preview: bool,
    },
    /// Sets a session's title, live or exited: 1 to 120 characters once trimmed, without control characters.
    Rename {
        /// Session id, or a unique prefix of at least 8 characters.
        session: String,
        /// The new title.
        #[arg(allow_hyphen_values = true)]
        title: String,
    },
    /// Hides (archives) an exited session from `agent list`, keeping its record, terminal and workspace; --off shows it
    /// again. `agent list --archived` lists hidden sessions too.
    Hide {
        /// Session id, or a unique prefix of at least 8 characters.
        session: String,
        /// Shows the session again.
        #[arg(long)]
        off: bool,
    },
    /// Archives an exited session's output (its newest 256 KiB) and frees its terminal. The record stays. Refused for a
    /// live run.
    Release {
        /// Session id, or a unique prefix of at least 8 characters.
        session: String,
    },
    /// Keeps a session's exited terminal from eviction, or clears that with --off. A release clears it too.
    Retain {
        /// Session id, or a unique prefix of at least 8 characters.
        session: String,
        /// Clears the retain.
        #[arg(long)]
        off: bool,
    },
    /// Shows the archived output of a released session.
    Archive {
        /// Session id, or a unique prefix of at least 8 characters.
        session: String,
    },
    /// Connects this terminal to the session's run. Ctrl+] detaches; the agent keeps running.
    Attach {
        /// Session id, or a unique prefix of at least 8 characters.
        session: String,
    },
    /// Reports an agent run's status to the service; agents' hooks call it. Always exits 0 within 5 s.
    Hook(AgentHookArgs),
    /// Starts a child session for a parent session, in a new workspace of its own unless it is read-only, the parent
    /// works in a plain folder, or --same-workspace is given; a child that shares the parent's workspace and writes makes
    /// the parent wait. The parent is told when the child finishes.
    Delegate(AgentDelegateArgs),
    /// Shows a session's delegation tree: its root and the root's children.
    Tree {
        /// Session id, or a unique prefix of at least 8 characters.
        session: String,
    },
    /// Merges a finished child's branch into its parent's worktree and tells the parent's run about it.
    BringBack(AgentBringBackArgs),
    /// Copies a kind's login files into this profile, shows them or removes them. Prints names and sizes only.
    Credentials {
        #[command(subcommand)]
        command: CredentialsCommand,
    },
    /// A kind's standing launch settings: the program, arguments and variables every run of it starts with (decision
    /// 0174). Prints variable names, never values.
    Settings {
        #[command(subcommand)]
        command: SettingsCommand,
    },
    /// A kind's accounts: sign in, import, activate for the kind or a project, check and remove (decision 0059).
    Accounts {
        #[command(subcommand)]
        command: AccountsCommand,
    },
    /// Names a chat from its first prompt and reply, by one run of the kind's one-shot form (decision 0167). Prints the slug.
    Title(AgentTitleArgs),
}

/// Automatic bring-back policy when a delegated child finishes (`ask`, `auto`, or `full`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliBringBackPolicy {
    Ask,
    Auto,
    Full,
}

impl From<CliBringBackPolicy> for BringBackPolicy {
    fn from(value: CliBringBackPolicy) -> Self {
        match value {
            CliBringBackPolicy::Ask => Self::Ask,
            CliBringBackPolicy::Auto => Self::Auto,
            CliBringBackPolicy::Full => Self::Full,
        }
    }
}

#[derive(Debug, Args)]
pub struct AgentDelegateArgs {
    /// The parent session. Inside an agent run it defaults to that run's session.
    #[arg(long, value_name = "SESSION")]
    pub from: Option<String>,
    /// The child's first prompt, at most 8 KiB.
    #[arg(long, value_name = "TEXT", allow_hyphen_values = true)]
    pub prompt: String,
    /// The child's agent kind; the parent's by default.
    #[arg(long, value_name = "KIND")]
    pub kind: Option<String>,
    /// Name of the child workspace and its branch; `<parent workspace>-<n>` by default.
    #[arg(long, value_name = "NAME")]
    pub name: Option<String>,
    /// Run the child in the parent's workspace; it declares that it does not write.
    #[arg(long, conflicts_with = "name")]
    pub read_only: bool,
    /// Run a writing child in the parent's own workspace instead of a new worktree; the parent's queued prompts then
    /// wait until the child finishes.
    #[arg(long, conflicts_with = "name")]
    pub same_workspace: bool,
    /// The child session's title; the first line of the prompt by default.
    #[arg(long, value_name = "TITLE")]
    pub title: Option<String>,
    /// The child's permission mode, one its kind lists in `agent kinds`; the kind's default otherwise, never the parent's.
    #[arg(long, value_name = "MODE")]
    pub mode: Option<String>,
    /// The child's model, passed to the kind's model flag; a kind that declares no model flag refuses it. Its ids come from
    /// `massorca agent models <kind>` (declared and listed).
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,
    /// The child's reasoning effort, passed to the kind's effort flag; a kind that declares no effort flag refuses it. Its
    /// ids come from `massorca agent kinds` (the kind's levels) and `massorca agent models <kind>` (a model's own levels).
    #[arg(long, value_name = "EFFORT")]
    pub effort: Option<String>,
    /// Fast mode for the child: passed to the settings its kind declares for it. Needs a kind and a model that offer it.
    #[arg(long)]
    pub fast: bool,
    /// Pick the child's agent kind automatically by cached `usage/1` quota headroom. Cannot be combined with --kind.
    #[arg(long, conflicts_with = "kind")]
    pub auto: bool,
    /// Automatic bring-back policy when the child finishes: `ask` (default), `auto`, or `full`.
    #[arg(long, value_enum, value_name = "POLICY")]
    pub bring_back_policy: Option<CliBringBackPolicy>,
}

#[derive(Debug, Args)]
pub struct AgentBringBackArgs {
    /// The child session: id, or a unique prefix of at least 8 characters.
    pub child: String,
    /// Do not merge the child's branch into the parent's worktree.
    #[arg(long)]
    pub no_merge: bool,
    /// Do not send the parent's run a prompt about the child.
    #[arg(long)]
    pub no_prompt: bool,
    /// Run a dry-run conflict pre-check only without merging, dirtying the worktree, or marking brought back.
    #[arg(long, alias = "check")]
    pub dry_run: bool,
}

#[derive(Debug, Args)]
pub struct AgentStatusArgs {
    /// Session id, or a unique prefix of at least 8 characters.
    pub session: Option<String>,
    /// Print every change until interrupted.
    #[arg(long, conflicts_with = "until")]
    pub watch: bool,
    /// Wait until the session reaches this activity, or until its run has exited.
    #[arg(long, value_enum, value_name = "STATE", requires = "session")]
    pub until: Option<UntilState>,
    /// Give up waiting for `--until` after this many seconds and exit non-zero.
    #[arg(long, value_name = "SECS", requires = "until")]
    pub timeout: Option<u64>,
}

/// What `status --until` waits for: an activity, or the run's exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum UntilState {
    Working,
    Waiting,
    Idle,
    Done,
    Exited,
}

impl UntilState {
    fn name(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Waiting => "waiting",
            Self::Idle => "idle",
            Self::Done => "done",
            Self::Exited => "exited",
        }
    }

    fn reached_by(self, session: &AgentSession) -> bool {
        let activity = session.activity.as_ref().map(|activity| activity.state);
        match self {
            Self::Exited => session.execution.state == TerminalState::Exited,
            Self::Working => activity == Some(ActivityState::Working),
            Self::Waiting => activity == Some(ActivityState::Waiting),
            Self::Idle => activity == Some(ActivityState::Idle),
            Self::Done => activity == Some(ActivityState::Done),
        }
    }
}

/// The hook's arguments. Every form parses, so a hook never fails the agent on its command line (0053): a missing
/// event is reported on stderr and words after the payload are ignored.
#[derive(Debug, Args)]
pub struct AgentHookArgs {
    /// The hook event, mapped to an activity by the kind's declaration.
    #[arg(allow_hyphen_values = true)]
    pub event: Option<String>,
    /// The hook's payload, at most 64 KiB. Without it, stdin is read when it is not a terminal.
    #[arg(allow_hyphen_values = true)]
    pub payload: Option<String>,
    /// Anything after the payload; ignored.
    #[arg(hide = true, num_args = 0.., allow_hyphen_values = true, trailing_var_arg = true)]
    pub ignored: Vec<String>,
}

#[derive(Debug, Args)]
pub struct ModelsArgs {
    /// Agent kind, for example claude.
    pub kind: String,
    /// Account whose models are listed. Without it, the kind's active account, or the vendor's usual home when it has none.
    #[arg(long)]
    pub account: Option<String>,
    /// Asks the vendor CLI again instead of answering from the cache.
    #[arg(long)]
    pub refresh: bool,
}

#[derive(Debug, Args)]
pub struct AgentStartArgs {
    /// Agent kind, for example claude.
    pub kind: String,
    /// Workspace id, name or path. Without it the session has no project: it runs in the conversations folder, in a folder
    /// of its own.
    #[arg(long, value_name = "WORKSPACE")]
    pub workspace: Option<String>,
    /// The first prompt, at most 8 KiB.
    #[arg(long, value_name = "TEXT")]
    pub prompt: Option<String>,
    /// Declare that the agent does not write; it does not hold the workspace's single writing slot.
    #[arg(long)]
    pub read_only: bool,
    /// Title of the session.
    #[arg(long, value_name = "TITLE")]
    pub title: Option<String>,
    /// The permission mode, one the kind lists in `agent kinds`; the kind's default otherwise. A bypass mode must be named.
    #[arg(long, value_name = "MODE")]
    pub mode: Option<String>,
    /// The model, passed to the kind's model flag; a kind that declares no model flag refuses it. Its ids come from
    /// `massorca agent models <kind>` (declared and listed).
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,
    /// The reasoning effort, passed to the kind's effort flag; a kind that declares no effort flag refuses it. Its ids come
    /// from `massorca agent kinds` (the kind's levels) and `massorca agent models <kind>` (a model's own levels).
    #[arg(long, value_name = "EFFORT")]
    pub effort: Option<String>,
    /// Fast mode: passed to the settings the kind declares for it. Needs a kind and a model that offer it; a kind that
    /// declares no fast mode, or a model that does not take it, refuses the start.
    #[arg(long)]
    pub fast: bool,
    /// Start the session as a structured chat (`agent.chat.start`) instead of in a terminal. A kind that cannot run as a
    /// chat (no chat support, or a CLI version outside its range) is refused with agent.chat_unsupported.
    #[arg(long, conflicts_with = "args")]
    pub chat: bool,
    /// A variable set in the run, repeatable. It replaces the kind's standing variable of the same name (`agent
    /// settings`, decision 0174).
    #[arg(long = "env", value_name = "KEY=VALUE", value_parser = agent_settings::EnvParser)]
    pub env: Vec<agent_settings::EnvVar>,
    /// Do not write folder trust into the vendor's own home when starting without a MassOrca account.
    #[arg(long = "no-trust-vendor-home")]
    pub no_trust_vendor_home: bool,
    /// Default automatic bring-back policy (`ask`, `auto`, or `full`) for children delegated from this session.
    #[arg(long, value_enum, value_name = "POLICY")]
    pub bring_back_policy: Option<CliBringBackPolicy>,
    /// Arguments passed to the agent after its own, given after `--`.
    #[arg(last = true, value_name = "ARGS")]
    pub args: Vec<String>,
}

/// Execution surface preference for `agent launch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum LaunchSurface {
    Terminal,
    Chat,
    Auto,
}

#[derive(Debug, Args)]
pub struct AgentLaunchArgs {
    /// Agent kind, for example claude.
    pub kind: String,
    /// Existing workspace id, name or path. With --project and --create-if-missing, finds the workspace in that
    /// project or creates one named by it if missing.
    #[arg(long, value_name = "WORKSPACE")]
    pub workspace: Option<String>,
    /// Project id, name or path. Creates a new workspace there unless --workspace selects an existing one.
    #[arg(long, value_name = "PROJECT")]
    pub project: Option<String>,
    /// Name of the workspace to create in --project; generated when omitted.
    #[arg(long, value_name = "NAME", requires = "project")]
    pub name: Option<String>,
    /// Branch to create or check out when creating a worktree in --project.
    #[arg(long, value_name = "BRANCH", requires = "project")]
    pub branch: Option<String>,
    /// Base ref for the new branch when creating a worktree in --project.
    #[arg(long, value_name = "REF", requires = "project")]
    pub base: Option<String>,
    /// Check out an existing local branch when creating a worktree in --project.
    #[arg(long, requires = "project")]
    pub existing_branch: bool,
    /// Fetch the base from its remote first when creating a worktree in --project.
    #[arg(long, requires = "project")]
    pub refresh_base: bool,
    /// Directory of the worktree to create in --project.
    #[arg(long, value_name = "DIR", requires = "project")]
    pub path: Option<PathBuf>,
    /// Do not run the setup script of the new worktree's `orca.yaml`.
    #[arg(long, requires = "project")]
    pub no_setup: bool,
    /// Move on to `NAME-2` .. `NAME-100` if the created workspace name, branch or folder is taken.
    #[arg(long, requires = "project")]
    pub unique: bool,
    /// Register the project's own checkout as its workspace without creating a worktree or branch.
    #[arg(long, requires = "project")]
    pub in_place: bool,
    /// When both --project and --workspace are given, create the workspace in --project if it does not exist yet.
    #[arg(long, requires_all = ["project", "workspace"])]
    pub create_if_missing: bool,
    /// Preferred execution surface: `terminal` (default), `chat`, or `auto` (chat with terminal fallback).
    #[arg(long, value_enum, value_name = "SURFACE")]
    pub surface: Option<LaunchSurface>,
    /// Shorthand for `--surface chat`.
    #[arg(long, conflicts_with = "surface")]
    pub chat: bool,
    /// Allow `--surface chat` / `--chat` to fall back to a terminal session when chat is unsupported.
    #[arg(long)]
    pub fallback: bool,
    /// The first prompt, at most 8 KiB.
    #[arg(long, value_name = "TEXT", allow_hyphen_values = true)]
    pub prompt: Option<String>,
    /// Declare that the agent does not write; it does not hold the workspace's single writing slot.
    #[arg(long)]
    pub read_only: bool,
    /// Title of the session.
    #[arg(long, value_name = "TITLE")]
    pub title: Option<String>,
    /// The permission mode, one the kind lists in `agent kinds`; the kind's default otherwise.
    #[arg(long, value_name = "MODE")]
    pub mode: Option<String>,
    /// The model, passed to the kind's model flag.
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,
    /// The reasoning effort, passed to the kind's effort flag.
    #[arg(long, value_name = "EFFORT")]
    pub effort: Option<String>,
    /// Fast mode: passed to the settings the kind declares for it.
    #[arg(long)]
    pub fast: bool,
    /// Account to run under, instead of the project's choice or the kind's active account.
    #[arg(long, value_name = "ACCOUNT")]
    pub account: Option<String>,
    /// Idempotency key: repeating the call returns the stored launch receipt without starting another run.
    #[arg(long, value_name = "ID")]
    pub request_id: Option<String>,
    /// A variable set in the run, repeatable.
    #[arg(long = "env", value_name = "KEY=VALUE", value_parser = agent_settings::EnvParser)]
    pub env: Vec<agent_settings::EnvVar>,
    /// Do not write folder trust into the vendor's own home when starting without a MassOrca account.
    #[arg(long = "no-trust-vendor-home")]
    pub no_trust_vendor_home: bool,
    /// Default automatic bring-back policy (`ask`, `auto`, or `full`) for children delegated from this session.
    #[arg(long, value_enum, value_name = "POLICY")]
    pub bring_back_policy: Option<CliBringBackPolicy>,
    /// Arguments passed to the agent after its own, given after `--`.
    #[arg(last = true, value_name = "ARGS")]
    pub args: Vec<String>,
}

#[derive(Debug, Args)]
pub struct AgentPromptArgs {
    /// Session id, or a unique prefix of at least 8 characters.
    pub session: String,
    /// The text to type, at most 8 KiB; the agent's submit key follows it.
    #[arg(allow_hyphen_values = true)]
    pub text: String,
    /// Type the text even while the agent works or waits, for example to answer its question.
    #[arg(long)]
    pub force: bool,
    /// A file of the session's workspace to send with the prompt, by its path from the workspace root. Repeat it for more,
    /// up to 10. A terminal run names each file in the text; an image goes to a chat session only.
    #[arg(long = "attach", value_name = "PATH")]
    pub attach: Vec<String>,
}

/// The prompt queue's subcommands (decision 0084).
#[derive(Debug, Subcommand)]
pub enum QueueCommand {
    /// Queues a prompt at the end of a session's queue; it is typed once the agent is idle or done.
    Add {
        /// Session id, or a unique prefix of at least 8 characters.
        session: String,
        /// The prompt to queue, at most 8 KiB; the submit key of the agent follows it.
        #[arg(allow_hyphen_values = true)]
        text: String,
    },
    /// Lists the queued prompts of a session, head first, with their states and reasons.
    List {
        /// Session id, or a unique prefix of at least 8 characters.
        session: String,
    },
    /// Replaces the text of a waiting or failed queued prompt.
    Edit {
        /// Queued prompt id.
        id: String,
        /// The new text, at most 8 KiB.
        #[arg(allow_hyphen_values = true)]
        text: String,
    },
    /// Sends a queued prompt at once, with force, ahead of the queue's order; it leaves the queue. Refused while the
    /// agent asks the person something.
    SendNow {
        /// Queued prompt id.
        id: String,
    },
    /// Lifts the session's queue pauses, after a stop or a service restart, and types its head once the agent is ready.
    Resume {
        /// Session id, or a unique prefix of at least 8 characters.
        session: String,
    },
    /// Removes a waiting or failed queued prompt.
    Remove {
        /// Queued prompt id.
        id: String,
    },
}

#[derive(Debug, Args)]
pub struct AgentListArgs {
    /// Only the sessions of this workspace (id, name or path).
    #[arg(long, value_name = "WORKSPACE")]
    pub workspace: Option<String>,
    /// List hidden (archived) sessions too.
    #[arg(long)]
    pub archived: bool,
}

/// The `agent models` text: one line per model with its default, its efforts and where it came from, then the listing's
/// failure when it has one.
fn models_text(models: &AgentModels) -> Vec<String> {
    let mut lines: Vec<String> = models
        .models
        .iter()
        .map(|model| {
            let default = if model.default { "  default" } else { "" };
            let efforts = match &model.efforts {
                Some(levels) if levels.is_empty() => "  efforts: none".to_owned(),
                Some(levels) => format!("  efforts: {}", levels.join(", ")),
                None => String::new(),
            };
            let source = match model.source {
                ModelSource::Declared => "declared",
                ModelSource::Discovered => "listed",
            };
            format!("{}  {}{default}{efforts}  {source}", model.id, model.label)
        })
        .collect();
    if models.models.is_empty() {
        lines.push("no models".to_owned());
    }
    if let Some(error) = &models.error {
        lines.push(format!("listing failed: {}", error.message));
    }
    lines
}

/// The `agent kinds` text: the shared table and problems, then a `models:` and an `efforts:` line for each kind that
/// declares choices (decision 0096). The ids keep their declared order, and the default is marked.
fn kinds_text(kinds: &[AgentKind]) -> Vec<String> {
    let mut lines = agent_text::kinds_lines(kinds);
    for kind in kinds {
        if let Some(model) = kind
            .model
            .as_ref()
            .filter(|model| !model.choices.is_empty())
        {
            lines.push(format!("models: {}: {}", kind.id, model_ids(model)));
        }
        if let Some(effort) = kind
            .effort
            .as_ref()
            .filter(|effort| !effort.levels.is_empty())
        {
            lines.push(format!("efforts: {}: {}", kind.id, effort_ids(effort)));
        }
    }
    lines
}

/// `sonnet (default), haiku`: the model ids in order, the default marked.
fn model_ids(model: &KindModel) -> String {
    model
        .choices
        .iter()
        .map(|choice| marked(&choice.id, choice.default))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `low, medium, high (default)`: the effort ids in order, the default marked.
fn effort_ids(effort: &KindEffort) -> String {
    effort
        .levels
        .iter()
        .map(|level| {
            marked(
                &level.id,
                effort.default.as_deref() == Some(level.id.as_str()),
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The id, with ` (default)` after it when it is the default.
fn marked(id: &str, default: bool) -> String {
    if default {
        format!("{id} (default)")
    } else {
        id.to_owned()
    }
}

/// Runs one `agent` subcommand against the service `target` names.
pub async fn execute(
    target: &Target,
    autostart: bool,
    command: AgentCommand,
    output: Output,
    json: bool,
) -> Result<(), CliError> {
    if let AgentCommand::Attach { session } = &command {
        if json {
            return Err(CliError::new(
                "usage.invalid_arguments",
                "attach is interactive and has no --json form",
                exit::USAGE,
            ));
        }
        // Checked before connecting, so a refused attach never starts the service.
        terminal_attach::require_terminal()?;
        let client = connect(target, autostart).await?;
        let terminal = live_terminal(&client, session).await?;
        return terminal_attach::attach(target, &client, &terminal).await;
    }

    let client = connect(target, autostart).await?;
    match command {
        AgentCommand::Kinds => {
            let kinds = client.agent_kinds().await?;
            output.success(&kinds, &kinds_text(&kinds.kinds));
        }
        AgentCommand::Models(args) => {
            let models = client
                .agent_models(&AgentModelsParams {
                    kind: args.kind,
                    account: args.account,
                    refresh: args.refresh,
                })
                .await?;
            output.success(&models, &models_text(&models));
        }
        AgentCommand::Start(args) => {
            let params = AgentStartParams {
                account: None,
                workspace: args.workspace,
                kind: args.kind,
                prompt: args.prompt,
                args: args.args,
                env: agent_settings::env_map(args.env),
                read_only: args.read_only,
                title: args.title,
                cols: None,
                rows: None,
                request_id: None,
                permission_mode: args.mode,
                model: args.model,
                effort: args.effort,
                fast: args.fast.then_some(true),
                trust_vendor_home: args.no_trust_vendor_home.then_some(false),
            };
            let started = if args.chat {
                client.agent_chat_start(&params).await?
            } else {
                client.agent_start(&params).await?
            };
            output.success(&started, &agent_text::session_details(&started));
        }
        AgentCommand::Launch(args) => {
            let paths = PathRules::for_target(target);
            let params = launch_params(*args, paths)?;
            let receipt = client.agent_launch(&params).await?;
            output.success(&receipt, &launch_receipt_lines(&receipt));
        }
        AgentCommand::List(args) => {
            let list = client
                .agent_list_with(&AgentListParams {
                    workspace: args.workspace,
                    include_archived: args.archived,
                })
                .await?;
            output.success(&list, &agent_text::sessions_lines(&list.sessions));
        }
        AgentCommand::Status(AgentStatusArgs {
            session: Some(session),
            until: Some(until),
            timeout,
            ..
        }) => {
            let reached = wait_until(&client, &session, until, timeout).await?;
            output.success(&reached, &agent_text::session_details(&reached));
        }
        AgentCommand::Status(AgentStatusArgs {
            session,
            watch: true,
            ..
        }) => watch(target, &client, session, output).await?,
        AgentCommand::Status(AgentStatusArgs {
            session: Some(session),
            ..
        }) => {
            let shown = client.agent_show(&session).await?;
            output.success(&shown, &agent_text::session_details(&shown));
        }
        AgentCommand::Status(AgentStatusArgs { session: None, .. }) => {
            let list: AgentSessionList = client.agent_list(None).await?;
            output.success(&list, &agent_text::sessions_lines(&list.sessions));
        }
        AgentCommand::Stop { session, force } => {
            let stopped = client.agent_stop(&session, force).await?;
            output.success(&stopped, &agent_text::session_details(&stopped));
        }
        AgentCommand::Prompt(args) => {
            let receipt = client
                .agent_prompt(&AgentPromptParams {
                    session: args.session,
                    text: args.text,
                    force: args.force,
                    attachments: args
                        .attach
                        .into_iter()
                        .map(|path| PromptAttachment { path })
                        .collect(),
                })
                .await?;
            let lines = [format!("handed to the terminal: {} bytes", receipt.bytes)];
            output.success(&receipt, &lines);
        }
        AgentCommand::Resume {
            session,
            mode,
            cols,
            rows,
        } => {
            // A resume shows a hidden session again (decision 0163); say so when it was hidden.
            let was_hidden = client
                .agent_show(&session)
                .await
                .is_ok_and(|shown| shown.archived);
            let resumed = client
                .agent_resume_with(&AgentResumeParams {
                    session,
                    permission_mode: mode,
                    cols,
                    rows,
                })
                .await?;
            let mut lines = agent_text::session_details(&resumed);
            if was_hidden && !resumed.archived {
                lines.push("unhidden: the resume shows the session in agent list again".to_owned());
            }
            output.success(&resumed, &lines);
        }
        AgentCommand::Fork {
            session,
            prompt,
            mode,
            title,
        } => {
            let forked = client
                .agent_fork(&AgentForkParams {
                    session,
                    prompt,
                    permission_mode: mode,
                    title,
                })
                .await?;
            output.success(&forked, &agent_text::session_details(&forked));
        }
        AgentCommand::Mode {
            session,
            mode,
            force,
        } => {
            let set = client
                .agent_set_mode(&AgentSetModeParams {
                    session,
                    permission_mode: mode,
                    force,
                })
                .await?;
            output.success(&set, &agent_text::mode_set_lines(&set));
        }
        AgentCommand::SetOptions {
            session,
            model,
            effort,
            fast,
            no_fast,
        } => {
            let fast = match (fast, no_fast) {
                (true, _) => Some(true),
                (false, true) => Some(false),
                (false, false) => None,
            };
            let set = client
                .agent_set_options(&AgentSetOptionsParams {
                    session,
                    model,
                    effort,
                    fast,
                })
                .await?;
            output.success(&set, &agent_text::options_set_lines(&set));
        }
        AgentCommand::Seen { session } => {
            // Mark only the activity shown here, never one that arrived after it was read.
            let shown = client.agent_show(&session).await?;
            let at_ms = shown.activity.as_ref().map(|activity| activity.at_ms);
            let seen = client.agent_mark_seen(&shown.id, at_ms).await?;
            output.success(&seen, &agent_text::session_details(&seen));
        }
        AgentCommand::Queue { command } => {
            queue_command(&client, command, output).await?;
        }
        AgentCommand::Forget {
            session,
            preview: true,
            ..
        } => {
            let preview = client.agent_forget_preview(&session).await?;
            output.success(&preview, &agent_text::forget_preview_lines(&preview));
        }
        AgentCommand::Forget {
            session,
            remove_workspace,
            force,
            discard_ignored,
            allow_failed_archive,
            preview: false,
        } => {
            let forgotten = client
                .agent_forget_with(&AgentForgetParams {
                    session,
                    remove_workspace,
                    force,
                    discard_ignored,
                    expect_dirty: None,
                    allow_failed_archive,
                })
                .await?;
            let mut lines = vec![format!("forgot agent session {}", forgotten.session.id)];
            if let Some(removed) = &forgotten.workspace_removed {
                lines.push(format!("removed workspace {}", removed.workspace.id));
            }
            if let Some(error) = &forgotten.workspace_error {
                lines.push(format!(
                    "the workspace was not removed: {}: {}",
                    error.code, error.message
                ));
            }
            output.success(&forgotten, &lines);
        }
        AgentCommand::Rename { session, title } => {
            let renamed = client.agent_rename(&session, &title).await?;
            output.success(&renamed, &agent_text::session_details(&renamed));
        }
        AgentCommand::Hide { session, off } => {
            let hidden = client.agent_archive_session(&session, !off).await?;
            output.success(&hidden, &agent_text::session_details(&hidden));
        }
        AgentCommand::Release { session } => {
            let released = client.agent_release(&session).await?;
            output.success(
                &released,
                &[format!("released agent session {}", released.id)],
            );
        }
        AgentCommand::Retain { session, off } => {
            let retained = client.agent_retain(&session, !off).await?;
            output.success(&retained, &agent_text::session_details(&retained));
        }
        AgentCommand::Archive { session } => {
            let archive = client.agent_archive(&session).await?;
            output.success(&archive, &agent_text::archive_lines(&archive));
        }
        AgentCommand::Accounts { command } => {
            agent_accounts::execute(target, &client, command, output, json).await?;
        }
        AgentCommand::Title(args) => {
            agent_title::execute(&client, args, output).await?;
        }
        AgentCommand::Delegate(args) => {
            let inside = run_identity();
            let parent = args
                .from
                .or_else(|| inside.as_ref().map(|(session, _)| session.clone()))
                .ok_or_else(|| {
                    CliError::new(
                        "usage.invalid_arguments",
                        "name the parent session with --from; it defaults to the agent run's own session only inside a run",
                        exit::USAGE,
                    )
                })?;
            let params = AgentDelegateParams {
                token: inside.as_ref().map(|(_, token)| token.clone()),
                parent,
                prompt: args.prompt,
                kind: args.kind,
                name: args.name,
                title: args.title,
                read_only: args.read_only,
                same_workspace: args.same_workspace,
                request_id: None,
                permission_mode: args.mode,
                model: args.model,
                effort: args.effort,
                fast: args.fast.then_some(true),
                auto: args.auto,
            };
            let delegated = client
                .agent_delegate_with_policy(&params, args.bring_back_policy.map(Into::into))
                .await?;
            let mut lines = agent_text::session_details(&delegated.session);
            if let Some(routing) = &delegated.routing {
                lines.push(format!(
                    "routing: chose {} ({})",
                    routing.chosen_kind, routing.reason
                ));
            }
            if let Some(note) = &delegated.note {
                lines.push(format!("note: {note}"));
            }
            output.success(&delegated, &lines);
        }
        AgentCommand::Tree { session } => {
            let tree = client.agent_tree(&session).await?;
            output.success(&tree, &agent_text::tree_lines(&tree));
        }
        AgentCommand::BringBack(args) => {
            // Inside a run the run's own token always goes with the call; the service accepts only the parent's (0055).
            let token = run_identity().map(|(_, token)| token);
            let params = AgentBringBackParams {
                child: args.child,
                merge: !args.no_merge,
                prompt: !args.no_prompt,
                token,
            };
            let brought = client
                .agent_bring_back_dry_run(&params, args.dry_run)
                .await?;
            output.success(&brought, &agent_text::bring_back_lines(&brought));
        }
        AgentCommand::Credentials { command } => {
            agent_credentials::execute(&client, command, output).await?;
        }
        AgentCommand::Settings { command } => {
            agent_settings::execute(&client, command, output).await?;
        }
        AgentCommand::Attach { .. } => unreachable!("attach returned above"),
        AgentCommand::Hook(_) => unreachable!("hook runs without a connection, from app"),
    }
    Ok(())
}

/// The session and token of the agent run this command runs in, from the environment the service gives a run. Inside a
/// run every delegate and bring-back sends this token, whatever session it names, so the service can refuse a run that
/// acts for a session other than its own.
fn run_identity() -> Option<(String, String)> {
    let session = std::env::var(ENV_SESSION)
        .ok()
        .filter(|value| !value.is_empty())?;
    let token = std::env::var(ENV_TOKEN).unwrap_or_default();
    Some((session, token))
}

/// Runs one `agent queue` subcommand (decision 0084).
async fn queue_command(
    client: &Client,
    command: QueueCommand,
    output: Output,
) -> Result<(), CliError> {
    match command {
        QueueCommand::Add { session, text } => {
            let queued = client
                .agent_queue(&AgentQueueParams {
                    session,
                    text,
                    request_id: None,
                    attachments: Vec::new(),
                })
                .await?;
            output.success(&queued, &agent_text::queued_lines(&queued));
        }
        QueueCommand::List { session } => {
            let list = client.agent_queue_list(&session).await?;
            output.success(&list, &agent_text::queue_lines(&list));
        }
        QueueCommand::Edit { id, text } => {
            let edited = client
                .agent_queue_edit(&AgentQueueEditParams { id, text })
                .await?;
            output.success(&edited, &agent_text::queued_lines(&edited));
        }
        QueueCommand::SendNow { id } => {
            let sent = client.agent_queue_send_now(&id).await?;
            output.success(&sent, &agent_text::queued_lines(&sent));
        }
        QueueCommand::Resume { session } => {
            let list = client.agent_queue_resume(&session).await?;
            output.success(&list, &agent_text::queue_lines(&list));
        }
        QueueCommand::Remove { id } => {
            let removed = client.agent_queue_remove(&id).await?;
            output.success(&removed, &[format!("removed queued prompt {}", removed.id)]);
        }
    }
    Ok(())
}

/// Waits on the watch stream until the session reaches `until`; returns its record then.
async fn wait_until(
    client: &Client,
    selector: &str,
    until: UntilState,
    timeout: Option<u64>,
) -> Result<AgentSession, CliError> {
    let mut stream = client
        .agent_watch(&AgentWatchParams {
            workspace: None,
            session: Some(selector.to_owned()),
        })
        .await?;
    let wait = async {
        while let Some(item) = stream.next_as::<AgentWatchEvent>().await {
            let sessions = match item? {
                AgentWatchEvent::Snapshot { sessions } => sessions,
                AgentWatchEvent::Changed { session } => vec![*session],
                AgentWatchEvent::Unknown => Vec::new(),
            };
            if let Some(reached) = sessions
                .into_iter()
                .find(|session| until.reached_by(session))
            {
                return Ok(reached);
            }
        }
        Err(CliError::new(
            "agent.watch_ended",
            format!(
                "the status stream ended before session {selector} reached {}",
                until.name()
            ),
            exit::ERROR,
        ))
    };
    match timeout {
        None => wait.await,
        Some(secs) => tokio::time::timeout(Duration::from_secs(secs), wait)
            .await
            .unwrap_or_else(|_| {
                Err(CliError::new(
                    "agent.status_timeout",
                    format!(
                        "session {selector} did not reach {} within {secs} s",
                        until.name()
                    ),
                    exit::ERROR,
                ))
            }),
    }
}

/// Prints the selected sessions, then every change, until the stream ends or the command is interrupted. With
/// `--json` each item is its own `{"ok":true,"result":...}` line.
async fn watch(
    target: &Target,
    client: &Client,
    session: Option<String>,
    output: Output,
) -> Result<(), CliError> {
    let params = AgentWatchParams {
        workspace: None,
        session,
    };
    // After a reconnect the service sends a fresh snapshot, so states seen during the gap are never guessed.
    let mut stream = stream_reconnect::resilient(target, client, open_agent_watch, params);
    while let Some(item) = stream_reconnect::next_item(&mut stream, output).await {
        let item: AgentWatchEvent = serde_json::from_value(item?)
            .map_err(|error| CliError::from(ClientError::Protocol(error.to_string())))?;
        let lines = match &item {
            AgentWatchEvent::Snapshot { sessions } => agent_text::sessions_lines(sessions),
            AgentWatchEvent::Changed { session } => vec![agent_text::change_line(session)],
            AgentWatchEvent::Unknown => continue,
        };
        output.success(&item, &lines);
    }
    Ok(())
}

fn open_agent_watch<'a>(
    client: &'a Client,
    params: &'a AgentWatchParams,
) -> Pin<Box<dyn Future<Output = Result<Subscription, ClientError>> + Send + 'a>> {
    Box::pin(client.agent_watch(params))
}

/// The terminal of a session whose run is still there; an exited run is refused with how to read its last screen.
async fn live_terminal(client: &Client, selector: &str) -> Result<String, CliError> {
    let session: AgentSession = client.agent_show(selector).await?;
    let terminal = session.terminal_id.clone().unwrap_or_default();
    if session.execution.state == TerminalState::Exited || terminal.is_empty() {
        let hint = if terminal.is_empty() {
            String::new()
        } else {
            format!(
                "; `massorca terminal screen {terminal}` prints its last screen while the service keeps it"
            )
        };
        return Err(CliError::new(
            "agent.not_live",
            format!("the run of session {} has exited{hint}", session.id),
            exit::ERROR,
        ));
    }
    Ok(terminal)
}

fn launch_params(args: AgentLaunchArgs, paths: PathRules) -> Result<AgentLaunchParams, CliError> {
    let workspace = args
        .workspace
        .as_deref()
        .map(|selector| paths.selector(selector))
        .transpose()?;
    let project = args
        .project
        .as_deref()
        .map(|selector| paths.selector(selector))
        .transpose()?;
    let path = args
        .path
        .as_deref()
        .map(|dir| paths.path(dir))
        .transpose()?;
    let has_create_options = args.name.is_some()
        || args.branch.is_some()
        || args.base.is_some()
        || args.existing_branch
        || args.refresh_base
        || path.is_some()
        || args.no_setup
        || args.unique
        || args.in_place;
    let create_workspace = has_create_options.then_some(LaunchWorkspaceCreate {
        name: args.name,
        branch: args.branch,
        base: args.base,
        existing_branch: args.existing_branch,
        refresh_base: args.refresh_base,
        path,
        no_setup: args.no_setup,
        unique_name: args.unique,
        name_generated: false,
        in_place: args.in_place,
    });
    let mode = if args.chat {
        LaunchMode::Chat
    } else {
        match args.surface {
            Some(LaunchSurface::Chat) => LaunchMode::Chat,
            Some(LaunchSurface::Auto) => LaunchMode::Auto,
            Some(LaunchSurface::Terminal) | None => LaunchMode::Terminal,
        }
    };
    Ok(AgentLaunchParams {
        kind: args.kind,
        workspace,
        project,
        create_workspace,
        create_if_missing: args.create_if_missing,
        mode,
        fallback: args.fallback,
        prompt: args.prompt,
        args: args.args,
        env: agent_settings::env_map(args.env),
        read_only: args.read_only,
        title: args.title,
        cols: None,
        rows: None,
        request_id: args.request_id,
        permission_mode: args.mode,
        model: args.model,
        effort: args.effort,
        fast: args.fast.then_some(true),
        account: args.account,
        trust_vendor_home: args.no_trust_vendor_home.then_some(false),
        bring_back_policy: args.bring_back_policy.map(Into::into),
    })
}

fn launch_receipt_lines(receipt: &AgentLaunchReceipt) -> Vec<String> {
    let mut lines = agent_text::session_details(&receipt.session);
    let placement_kind = match receipt.placement.kind {
        LaunchPlacementKind::Existing => "existing",
        LaunchPlacementKind::Created => "created",
        LaunchPlacementKind::Conversation => "conversation",
        LaunchPlacementKind::Unknown => "unknown",
    };
    let reused =
        if receipt.placement.reused && receipt.placement.kind != LaunchPlacementKind::Existing {
            ", reused"
        } else {
            ""
        };
    lines.push(format!(
        "placement: {placement_kind} ({}, {}{reused})",
        receipt.placement.workspace_name, receipt.placement.workspace_id
    ));
    if let Some(BaseRefresh::Failed { reason }) = &receipt.placement.base_refresh {
        lines.push(format!(
            "base not refreshed, started from the local copy: {reason}"
        ));
    }
    match &receipt.placement.setup {
        Some(WorkspaceSetup::Started { terminal }) => {
            lines.push(format!("setup running in terminal {terminal}"));
        }
        Some(WorkspaceSetup::Skipped) => lines.push("setup skipped (--no-setup)".to_owned()),
        Some(WorkspaceSetup::Untrusted { reason, hash }) => {
            lines.push(format!("setup skipped: {reason} ({hash})"));
        }
        Some(WorkspaceSetup::Failed { reason }) => {
            lines.push(format!("setup not started: {reason}"));
        }
        Some(WorkspaceSetup::Unknown) | None => {}
    }
    let actual_mode = match receipt.mode.actual {
        RunType::Terminal => "terminal",
        RunType::Chat => "chat",
        RunType::Unknown => "unknown",
    };
    let preferred_mode = match receipt.mode.preferred {
        LaunchMode::Terminal => "terminal",
        LaunchMode::Chat => "chat",
        LaunchMode::Auto => "auto",
        LaunchMode::Unknown => "unknown",
    };
    let fallback_note = if receipt.mode.fallback {
        ", fallback"
    } else {
        ""
    };
    lines.push(format!(
        "launch mode: {actual_mode} (preferred: {preferred_mode}{fallback_note}): {}",
        receipt.mode.reason
    ));
    let delivery_status = match receipt.delivery.status {
        LaunchDeliveryStatus::None => "none",
        LaunchDeliveryStatus::HandedToTerminal => "handed_to_terminal",
        LaunchDeliveryStatus::SentToChat => "sent_to_chat",
        LaunchDeliveryStatus::NotDelivered => "not_delivered",
        LaunchDeliveryStatus::Unconfirmed => "unconfirmed",
        LaunchDeliveryStatus::Unknown => "unknown",
    };
    match (receipt.delivery.bytes, receipt.delivery.detail.as_deref()) {
        (Some(bytes), Some(detail)) => {
            lines.push(format!(
                "delivery: {delivery_status} ({bytes} bytes; {detail})"
            ));
        }
        (Some(bytes), None) => {
            lines.push(format!("delivery: {delivery_status} ({bytes} bytes)"));
        }
        (None, Some(detail)) => {
            lines.push(format!("delivery: {delivery_status} ({detail})"));
        }
        (None, None) => {
            lines.push(format!("delivery: {delivery_status}"));
        }
    }
    if receipt.replayed {
        lines.push("replayed: yes".to_owned());
    }
    for warning in &receipt.warnings {
        lines.push(format!("warning: {warning}"));
    }
    lines
}
