//! Agent sessions (decision 0051): the service object that starts runs in terminals, keeps session rows, reads each
//! session's execution from its terminal, and keeps each session's status (0052, 0053).
//!
//! Calls block (store, process spawn), so the service runs them on its blocking pool.
//!
//! Every status change (a start, a hook report, an exit, a forget) is applied under one lock, written to the session
//! row, and handed to the change listener in that same order.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use crate::fast_mode;
use massorca_core_store::{
    AgentSessionRow, RunExit, RunExitReason, RunMode, SessionDetails, SessionOrigin,
    SessionRunType, Store, StoreError, StoredActivity, new_id, now_ms,
};
use massorca_core_terminal::pty::PtySize;
use massorca_core_terminal::{
    CreateSpec, ExitReason as CoreExitReason, ExitRecord, ShellChoice, TerminalBackend,
    TerminalError, TerminalInventoryItem, TerminalState as CoreState,
};
use massorca_core_workspace::{DomainError, Workspaces};
use massorca_protocol::methods::agents::{
    AccountsChanged, Activity, ActivityState, AgentHookParams, AgentKinds, AgentModeSet,
    AgentOptionsSet, AgentSession, AgentSetOptionsParams, AgentStartParams, Execution,
    MAX_HOOK_PAYLOAD_BYTES, MAX_PREVIEW_CHARS, MAX_TITLE_CHARS, ModeApplied, ModeSource,
    OptionApplied, OptionsApplied, PromptReceipt, ReceiptKind, ResumeState, SessionFast,
    SessionMeta,
};
use massorca_protocol::methods::chat::{ChatItemBody, NoticeLevel, RunType};
use massorca_protocol::methods::history::HistoryImportResult;
use massorca_protocol::methods::terminals::{
    DEFAULT_COLS, DEFAULT_ROWS, ExitReason, TerminalExit, TerminalState,
};
use massorca_protocol::methods::workspaces::{Workspace, WorkspaceKind, WorkspaceState};
use massorca_protocol::{ErrorBody, codes};
use serde_json::{Value, json};

use crate::attachments::{self, Attachment};
use crate::catalog::Catalog;
use crate::chat::journal::{JournalState, JournalWriter};
use crate::extensions::{
    AgentLaunchExtensions, ExtensionHookEvent, ExtensionRuntime, ExtensionSubagent, HookContext,
    bound_text, extract_hook_target,
};
use crate::history::ImportedConversation;
use crate::instructions::{self, DELEGATION_INSTRUCTIONS};
use crate::kind::{KindDecl, PasteMode, PromptMode, StatusMechanism};
use crate::kind_settings::StandingSettings;
use crate::launch::{self, LaunchError, LaunchInput, LaunchPlan, Run};
use crate::modes;
use crate::packages::KindPackages;
use crate::paths;
use crate::prompt;
use crate::provided_env::{
    EnvProvider, PROVIDER_TIMEOUT, ProvidedEnv, SecretGrant, provide_bounded,
};
use crate::resolve::{SearchEnv, VendorSearch};
use crate::resume_state::{self, ResumeInputs};
use crate::run_notes;
use crate::session_options::{self, ChosenOptions};
use crate::status::{self, HookRules};

mod archive;
mod chat;
mod delegation;
mod fork;
mod history_ref;
mod mode_ready;
mod queue;
mod restart;
mod settings;

pub use chat::ChatOpened;
use chat::{ChatLaunch, ChatRun, RunStart, Started};
use delegation::DelegationView;
use fork::ForkFrom;
pub use queue::InternalWakeDelivery;

pub use delegation::{
    DELEGATION_DEPTH_DEFAULT, DELEGATION_DEPTH_MAX, DELEGATION_DEPTH_MIN, DELEGATION_DEPTH_SETTING,
    DelegableKind, DelegationPool, MergeResult, READ_ONLY_DELEGATION_INSTRUCTION, RepoOps,
};

/// How often the terminals of live runs are checked for an exit (0052).
pub const SWEEP_INTERVAL: Duration = Duration::from_millis(200);

/// How long a typed live command holds non-forced input and the queue, when no accepted hook report ends the hold first. A
/// slash command may send no report at all, so the hold must end by itself (decision 0171).
pub const TYPED_COMMAND_SETTLE: Duration = Duration::from_secs(2);

/// How long a first prompt waits for its run's first `idle` before it is dropped (0054). The bound exists because an
/// agent that never reports idle would otherwise hold the text for as long as its run lives.
pub const FIRST_PROMPT_WAIT: Duration = Duration::from_secs(120);

/// The setting that names the folder conversations without a project are saved in (decision 0094), and its owner.
const CONVERSATIONS_SETTING: &str = "conversations.folder";
const CONVERSATIONS_OWNER: &str = "core";

/// The workspace and folder a no-project start made (decision 0094), removed again unless the start succeeds, so a
/// failed start leaves no empty conversation behind. The folder is removed only while it is still empty.
struct MadeConversation<'a> {
    agents: &'a Agents,
    workspace_id: String,
    folder: PathBuf,
}

impl MadeConversation<'_> {
    fn keep(&mut self) {
        self.workspace_id.clear();
    }
}

impl Drop for MadeConversation<'_> {
    fn drop(&mut self) {
        if self.workspace_id.is_empty() {
            return;
        }
        let _ = self.agents.store().delete_workspace(&self.workspace_id);
        let _ = std::fs::remove_dir(&self.folder);
    }
}

/// One applied status change, in the order the store applied it.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// The session's full record after the change.
    Updated(Box<AgentSession>),
    /// The session was forgotten; its id.
    Forgotten(String),
    /// An account of a kind changed, or its state did (decision 0059). Not a session change, so watchers do not get it.
    Account(AccountsChanged),
    /// A session's prompt queue changed; the session id (decision 0084). Not a session change, so watchers do not get it.
    Queue(String),
    /// A kind's models were listed in the background for `agent.kinds` (decision 0166, amendment), or a background retry
    /// of its version probe decided (decision 0059, amended 2026-11-27); the kind id. Announced as an account change of
    /// the kind, so a client reads the kinds again. Watchers do not get it.
    Models(String),
    /// A chat session's journal changed (decision 0101). Not a session change, so watchers do not get it; the chat streams
    /// of the session do.
    Chat(Box<crate::chat::ChatChanged>),
    /// A Workspace Swarm mission or board changed for the named coordinator session.
    SwarmChanged(String),
}

/// Receives every [`Change`]. Called under the status lock, so it must not block or call back into [`Agents`].
pub type Listener = Box<dyn Fn(Change) + Send + Sync>;

/// A prompt of the person that reached a session's run (decision 0118). It holds the text, so it is never printed.
pub struct PromptDelivered {
    /// The session the prompt reached.
    pub session: String,
    /// Its workspace.
    pub workspace: String,
    /// Its kind.
    pub kind: String,
    /// Whether it is a delegated child, which never names a workspace.
    pub child: bool,
    /// The prompt's text.
    pub text: String,
}

/// Prints every field but the text, which is replaced by its length, as a queued prompt is.
impl std::fmt::Debug for PromptDelivered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PromptDelivered")
            .field("session", &self.session)
            .field("workspace", &self.workspace)
            .field("kind", &self.kind)
            .field("child", &self.child)
            .field("text", &format_args!("{} bytes", self.text.len()))
            .finish()
    }
}

/// Receives every prompt of the person once it is written. Called outside the status lock, so it must not block.
pub type PromptListener = Box<dyn Fn(PromptDelivered) + Send + Sync>;

/// Shortest id prefix a session selector may be.
pub const MIN_SELECTOR_PREFIX: usize = 8;

/// The most output a release archives, in bytes: the newest of the terminal's text, cut on a character boundary (decision
/// 0090, the same bound as pv96's archive). The tail is the evidence, so the head goes first.
pub const ARCHIVE_MAX_BYTES: usize = 262_144;

/// The archived output of a released session, as its owner may read it (decision 0090).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivedOutput {
    pub text: String,
    pub truncated: bool,
}

/// The newest `max_bytes` of `text`, cut on a character boundary, and whether anything was cut.
fn keep_archive_tail(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_owned(), false);
    }
    let mut start = text.len() - max_bytes;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    (text[start..].to_owned(), true)
}

/// A refused or failed agent call: a stable protocol code, a message for humans, optional data.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentError {
    pub code: &'static str,
    pub message: String,
    pub data: Option<Value>,
}

impl AgentError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for AgentError {}

impl From<AgentError> for ErrorBody {
    fn from(error: AgentError) -> Self {
        Self {
            code: error.code.to_owned(),
            message: error.message,
            data: error.data,
        }
    }
}

impl From<DomainError> for AgentError {
    fn from(error: DomainError) -> Self {
        Self::new(error.code(), error.message())
    }
}

impl From<StoreError> for AgentError {
    fn from(error: StoreError) -> Self {
        let code = match error {
            StoreError::NewerSchema { .. } => codes::STORE_NEWER_SCHEMA,
            _ => codes::INTERNAL,
        };
        Self::new(code, error.to_string())
    }
}

impl From<TerminalError> for AgentError {
    fn from(error: TerminalError) -> Self {
        let code = match &error {
            TerminalError::NotFound => codes::TERMINAL_NOT_FOUND,
            TerminalError::Exited => codes::TERMINAL_EXITED,
            TerminalError::InvalidSize => codes::TERMINAL_INVALID_SIZE,
            TerminalError::CwdNotFound(_) => codes::PATH_NOT_FOUND,
            TerminalError::CwdNotDirectory(_) => codes::PATH_NOT_DIRECTORY,
            TerminalError::ShellNotFound(_) | TerminalError::Spawn(_) => {
                codes::TERMINAL_SPAWN_FAILED
            }
            TerminalError::LimitReached | TerminalError::TooManyAttachments => {
                codes::TERMINAL_LIMIT_REACHED
            }
            TerminalError::InputTooLarge => codes::TERMINAL_INPUT_TOO_LARGE,
            TerminalError::Io(_) => codes::INTERNAL,
        };
        Self::new(code, error.to_string())
    }
}

impl From<std::io::Error> for AgentError {
    fn from(error: std::io::Error) -> Self {
        Self::new(
            codes::INTERNAL,
            format!("cannot write the run's files: {error}"),
        )
    }
}

impl From<LaunchError> for AgentError {
    fn from(error: LaunchError) -> Self {
        let code = match error {
            LaunchError::PromptTooLong
            | LaunchError::ShimPromptTooLong
            | LaunchError::ArgvPromptTooLong
            | LaunchError::PromptHasNul
            | LaunchError::PromptHasControl => codes::AGENT_PROMPT_INVALID,
            LaunchError::NotResumable => codes::AGENT_RESUME_UNAVAILABLE,
            LaunchError::NotForkable => codes::AGENT_FORK_UNAVAILABLE,
            LaunchError::ReservedName(_) => codes::AGENT_SECRETS_UNAVAILABLE,
            LaunchError::DangerousCallerEnv(_) => codes::REQUEST_INVALID_PARAMS,
            LaunchError::DangerousStandingEnv(_) => codes::AGENT_SECRETS_UNAVAILABLE,
        };
        Self::new(code, error.to_string())
    }
}

/// What the agents service is built from.
#[derive(Debug, Clone)]
pub struct AgentsConfig {
    pub store: Store,
    pub terminals: TerminalBackend,
    pub workspaces: Arc<Workspaces>,
    /// The profile directory: kinds, credential homes and run files live under it.
    pub profile_dir: PathBuf,
    /// The `massorca` executable that runs the service; agents and their hooks call it.
    pub massorca_bin: PathBuf,
    /// The conversations folder when `conversations.folder` is unset (decision 0094), `<home>/MassOrca/Conversations`.
    pub conversations_default: PathBuf,
    /// Variables each run receives from the profile's vault (decision 0071); `None` gives none.
    pub env_provider: Option<EnvProvider>,
    /// The packages that provide kinds and their state (decision 0059); [`crate::BuiltInPackages`] until the extension
    /// runtime provides them.
    pub kind_packages: Arc<dyn KindPackages>,
    /// The variables the vendor CLIs read, for the check that a session's saved conversation exists (decision 0160).
    /// `None` checks only account homes in the profile.
    pub vendor_env: Option<crate::VendorEnv>,
    /// The search path agent programs are found on when kinds are listed and started: the host's, as the extension
    /// install check searches it (decision 0164).
    pub vendor_search: VendorSearch,
    /// Where each kind's standing launch settings are kept (decision 0174); `None` keeps none, and every kind starts as
    /// declared.
    pub kind_settings: Option<crate::KindSettingsStore>,
}

/// The agents service. Cheap to clone; every clone is the same service.
#[derive(Clone)]
pub struct Agents {
    inner: Arc<Inner>,
    /// The agent run this handle acts for (decision 0191): starts and resumes stay in its scope. `None` is the owner.
    pub(crate) caller: Option<Arc<crate::RunIdentity>>,
}

impl fmt::Debug for Agents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Agents")
            .field("profile_dir", &self.inner.config.profile_dir)
            .finish_non_exhaustive()
    }
}

struct Inner {
    config: AgentsConfig,
    /// The status store's lock and its live runs: session id to the run's hook token and rules (0053). The token is
    /// held in memory only.
    status: Mutex<LiveRuns>,
    listener: OnceLock<Listener>,
    prompt_listener: OnceLock<PromptListener>,
    /// Serialises starts, so the one-writer check and the request id check see every earlier start.
    start_gate: Mutex<()>,
    /// The accounts a call is working on: sign-ins still open, and removals (decision 0059). See `accounts`.
    accounts: Mutex<crate::accounts::AccountBusy>,
    /// Serialises bring-backs, so a child is merged and marked once (0055).
    bring_back_gate: Mutex<()>,
    /// The workspaces a bring-back is merging into (0055). While one is listed, a start or resume in it and a prompt
    /// to one of its sessions without `force` are refused with `agent.busy`. Taken after the status lock when both are
    /// held.
    merging: Mutex<HashSet<String>>,
    /// Transcripts the resume state found (decision 0160), cleared when a run starts or exits.
    found_transcripts: resume_state::FoundTranscripts,
    /// The model listings the service keeps (decision 0166), held in memory. Shared, so a background listing's guard can
    /// hold it on its own thread.
    models: Arc<crate::model_catalog::ModelCache>,
    /// The fast mode `agent.set_options` chose for each session, which its next resume launches with (decision 0171). The
    /// model and the effort are stored with the session (decision 0168); fast mode has no column, so it is held here, in
    /// memory: the service forgets it when it stops.
    chosen_fast: Mutex<HashMap<String, bool>>,
    /// The options each live run started with, updated by its live changes (decision 0171): a change is checked against them
    /// while the run is live. A stopped session is checked against what its next run keeps, which is stored instead.
    started: Mutex<HashMap<String, ChosenOptions>>,
    /// How long a model listing may run before it is stopped (decision 0166).
    listing_timeout: Duration,
    /// How long an on-demand model listing (a `pi-table` one) may run before it is stopped (decision 0166, amendment).
    on_demand_listing_timeout: Duration,
    /// The chat runs whose end has not been recorded, by session (decision 0101). Taken after the status lock when both
    /// are held.
    chat_runs: Mutex<HashMap<String, Arc<ChatRun>>>,
    /// The journal writers of chat sessions, by session. Every journal change and every read that must line up with the
    /// stream (a snapshot or a replay) holds it, so a stream knows which batches its first event already covers. Taken
    /// after the status lock when both are held.
    journals: Mutex<HashMap<String, crate::chat::journal::JournalState>>,
    /// How long a sign-in terminal may stay open with no result (decision 0059). Read from the test hook when the service
    /// starts; see [`crate::sign_in::SIGN_IN_TIMEOUT`].
    sign_in_timeout: Duration,
    /// How account checks run: their time limit and the waits before a timed-out check is retried (decision 0059, amended
    /// 2026-11-27). Tests change it; see [`crate::check_retry`].
    check_settings: Mutex<crate::check_retry::CheckSettings>,
    /// The background retries of timed-out checks, one per account at most. Taken after the homes gate and the account
    /// busy lock when they are held; nothing else is taken while it is held.
    check_retries: Mutex<crate::check_retry::CheckRetries>,
    /// Extension runtime bridge supplying active contributions, settings, and hook execution.
    extension_runtime: OnceLock<Arc<dyn ExtensionRuntime>>,
    /// Per-live-session metadata needed to dispatch extension lifecycle hooks without holding `status`.
    hook_meta: Mutex<HashMap<String, HookRunMeta>>,
    /// Captured stdout/stderr tail recorded at run exit so fast-exiting terminal/chat runs never lose output before `release`.
    exit_outputs: Mutex<HashMap<String, ArchivedOutput>>,
    /// Sessions currently retiring gracefully (swarm close), so exit keeps `Exited` and preserves `outcome=success`.
    retiring_gracefully: Mutex<HashSet<String>>,
}

/// Session metadata kept while a run is live so extension lifecycle hooks can fire cleanly without holding `status`.
#[derive(Clone)]
struct HookRunMeta {
    kind: String,
    workspace_id: String,
    workspace_path: Option<PathBuf>,
    may_access_secrets: bool,
    is_child: bool,
    chat: bool,
    has_vendor_start: bool,
    has_vendor_prompt: bool,
}

impl HookRunMeta {
    fn from_launch(
        decl: &KindDecl,
        workspace: &Workspace,
        grant: SecretGrant,
        is_child: bool,
        chat: bool,
    ) -> Self {
        let has_hooks = !chat && decl.status.mechanism != StatusMechanism::None;
        Self {
            kind: decl.id.clone(),
            workspace_id: workspace.id.clone(),
            workspace_path: Some(PathBuf::from(&workspace.path)),
            may_access_secrets: matches!(grant, SecretGrant::Provide),
            is_child,
            chat,
            has_vendor_start: has_hooks
                && (decl.status.events.contains_key("SessionStart")
                    || decl.status.events.contains_key("start")),
            has_vendor_prompt: has_hooks
                && (decl.status.events.contains_key("UserPromptSubmit")
                    || decl.status.events.contains_key("prompt")),
        }
    }
}

/// A handle on the service that does not keep it alive, for a background thread that must end with it.
#[derive(Clone)]
pub(crate) struct WeakAgents(Weak<Inner>);

impl WeakAgents {
    /// The service, while it exists.
    pub(crate) fn upgrade(&self) -> Option<Agents> {
        self.0.upgrade().map(Agents::owner_of)
    }
}

/// A run whose exit the service has not seen yet.
pub(crate) struct LiveRun {
    token: String,
    rules: HookRules,
    /// How a prompt is typed into the run (0054).
    prompt: PromptRules,
    /// A first prompt given at launch, held until the run's first `idle`.
    pending: Option<PendingPrompt>,
    /// The live switch of a mode with no launch arguments, typed at the run's first `idle` before the first prompt
    /// (decision 0083, D3).
    pending_switch: Option<PendingPrompt>,
    /// A prompt was typed since the run's last accepted hook report, so the next one waits for a report (decision
    /// 0058). Only a kind with a status mechanism sets it: nothing reports back otherwise.
    typed_since_report: bool,
    /// A typed live command holds non-forced input (prompts, live changes, the queue) until this instant, unless an accepted
    /// hook report ends the hold first. A slash command may send no report at all (decision 0171).
    settle_until: Option<Instant>,
    /// A mode switch is being typed into the run (decision 0083, R7): every other input waits for it, `force` or not, so
    /// two writes never interleave in the terminal.
    switching: bool,
    /// A queued prompt is being typed into the run (decision 0084): no other input waits for it, `force` or not.
    delivering: bool,
    /// The run reported `done` since the last prompt typed into it or reported (decision 0170): its turn is over, and a
    /// later `waiting` (an idle notification) does not reopen it. Set by a `done` report; cleared by a `working` report
    /// and by every prompt typed. A kind that never reports `done` never sets it.
    finished: bool,
    /// The account the run uses, when its kind has one (decision 0059). A removal of that account is refused meanwhile.
    pub(crate) account: Option<String>,
}

/// What a prompt needs from its run's kind, copied when the run starts.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PromptRules {
    /// The kind reports activity, so a prompt waits for `idle` or `done`; without a mechanism every prompt is ready.
    has_status: bool,
    paste: PasteMode,
    submit: String,
    /// How the kind names an attached file, `{path}` standing for its path (decision 0172).
    mention: Option<String>,
}

impl PromptRules {
    fn of(decl: &KindDecl) -> Self {
        Self {
            has_status: decl.status.mechanism != StatusMechanism::None,
            paste: decl.prompt.paste,
            submit: decl.prompt.submit.clone(),
            mention: decl.prompt.mention.clone(),
        }
    }

    fn fallback() -> Self {
        Self {
            has_status: false,
            paste: PasteMode::Plain,
            submit: "\r".to_owned(),
            mention: None,
        }
    }
}

/// A first prompt waiting for its run's first `idle` (0054). Its text is never logged, so it has no `Debug`; it is
/// dropped when the run exits, or when its wait ends.
struct PendingPrompt {
    text: String,
    due: Instant,
}

impl PendingPrompt {
    fn new(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            due: Instant::now() + FIRST_PROMPT_WAIT,
        }
    }
}

pub(crate) type LiveRuns = HashMap<String, LiveRun>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct SessionStartExtra<'a> {
    attachments: &'a [String],
    teamwork_env: Option<&'a BTreeMap<String, String>>,
    allow_read_only_bypass: bool,
}

impl Agents {
    /// The model listings the service keeps (decision 0166).
    pub(crate) fn model_cache(&self) -> &Arc<crate::model_catalog::ModelCache> {
        &self.inner.models
    }

    /// How long a model listing may run (decision 0166).
    pub(crate) fn listing_timeout(&self) -> Duration {
        self.inner.listing_timeout
    }

    /// How long an on-demand model listing (a `pi-table` one) may run (decision 0166, amendment).
    pub(crate) fn on_demand_listing_timeout(&self) -> Duration {
        self.inner.on_demand_listing_timeout
    }
}

impl Agents {
    /// The service, with its exit sweep running every [`SWEEP_INTERVAL`] for as long as the service exists.
    pub fn new(config: AgentsConfig) -> Self {
        let models = Arc::new(crate::model_catalog::ModelCache::in_profile(
            config.profile_dir.clone(),
        ));
        let agents = Self {
            inner: Arc::new(Inner {
                config,
                status: Mutex::new(HashMap::new()),
                listener: OnceLock::new(),
                prompt_listener: OnceLock::new(),
                start_gate: Mutex::new(()),
                accounts: Mutex::new(crate::accounts::AccountBusy::default()),
                bring_back_gate: Mutex::new(()),
                merging: Mutex::new(HashSet::new()),
                found_transcripts: resume_state::FoundTranscripts::default(),
                models,
                chosen_fast: Mutex::new(HashMap::new()),
                started: Mutex::new(HashMap::new()),
                listing_timeout: crate::model_catalog::listing_timeout_from(
                    std::env::var(crate::model_catalog::LISTING_TIMEOUT_ENV)
                        .ok()
                        .as_deref(),
                ),
                on_demand_listing_timeout: crate::model_catalog::on_demand_listing_timeout_from(
                    std::env::var(crate::model_catalog::ON_DEMAND_LISTING_TIMEOUT_ENV)
                        .ok()
                        .as_deref(),
                ),
                chat_runs: Mutex::new(HashMap::new()),
                journals: Mutex::new(HashMap::new()),
                sign_in_timeout: crate::sign_in::sign_in_timeout_from(
                    std::env::var(crate::sign_in::SIGN_IN_TIMEOUT_ENV)
                        .ok()
                        .as_deref(),
                ),
                check_settings: Mutex::new(crate::check_retry::CheckSettings::default()),
                check_retries: Mutex::new(crate::check_retry::CheckRetries::default()),
                extension_runtime: OnceLock::new(),
                hook_meta: Mutex::new(HashMap::new()),
                exit_outputs: Mutex::new(HashMap::new()),
                retiring_gracefully: Mutex::new(HashSet::new()),
            }),
            caller: None,
        };
        let weak = Arc::downgrade(&agents.inner);
        let _ = thread::Builder::new()
            .name("agent-status-sweep".to_owned())
            .spawn(move || sweep_loop(&weak));
        agents
    }

    /// Sets the receiver of every status change. Only the first call takes effect.
    pub fn set_listener(&self, listener: Listener) {
        let _ = self.inner.listener.set(listener);
    }

    /// Sets the receiver of every prompt of the person (decision 0118). Only the first call takes effect.
    pub fn set_prompt_listener(&self, listener: PromptListener) {
        let _ = self.inner.prompt_listener.set(listener);
    }

    /// Sets the extension runtime bridge supplying active contributions, settings, and hook execution.
    /// Only the first call takes effect.
    pub fn set_extension_runtime(&self, runtime: Arc<dyn ExtensionRuntime>) {
        let _ = self.inner.extension_runtime.set(runtime);
    }

    /// Enabled subagents contributed by installed extension packages.
    #[must_use]
    pub fn contributed_subagents(&self) -> Vec<ExtensionSubagent> {
        self.inner
            .extension_runtime
            .get()
            .map_or_else(Vec::new, |runtime| runtime.subagents())
    }

    /// Tells the prompt listener that the person's prompt reached `session`. A session that cannot be read is not told.
    pub(crate) fn announce_prompt(&self, session: &str, text: &str) {
        let Some(listener) = self.inner.prompt_listener.get() else {
            return;
        };
        let Ok(row) = self.reload(session) else {
            return;
        };
        listener(PromptDelivered {
            session: row.id,
            workspace: row.workspace_id,
            kind: row.kind,
            child: row.parent_id.is_some(),
            text: text.to_owned(),
        });
    }

    pub(crate) fn notify(&self, change: Change) {
        if let Some(listener) = self.inner.listener.get() {
            listener(change);
        }
    }

    /// The terminal backend the runs and sign-ins are created in.
    pub(crate) fn terminals(&self) -> &TerminalBackend {
        &self.inner.config.terminals
    }

    /// How long a sign-in terminal may stay open with no result (decision 0059).
    pub(crate) fn sign_in_timeout(&self) -> Duration {
        self.inner.sign_in_timeout
    }

    /// The owner's handle on a live service, for a callback or background thread.
    fn owner_of(inner: Arc<Inner>) -> Self {
        Self {
            inner,
            caller: None,
        }
    }

    /// A handle on the service that does not keep it alive.
    pub(crate) fn downgrade(&self) -> WeakAgents {
        WeakAgents(Arc::downgrade(&self.inner))
    }

    /// How account checks run, as a copy (decision 0059, amended 2026-11-27).
    pub(crate) fn check_settings(&self) -> crate::check_retry::CheckSettings {
        lock(&self.inner.check_settings).clone()
    }

    /// Replaces how account checks run, for a test.
    #[cfg(test)]
    pub(crate) fn set_check_settings(&self, settings: crate::check_retry::CheckSettings) {
        *lock(&self.inner.check_settings) = settings;
    }

    /// The background check retries, under their lock.
    pub(crate) fn check_retries(&self) -> MutexGuard<'_, crate::check_retry::CheckRetries> {
        lock(&self.inner.check_retries)
    }

    /// The accounts a call is working on (sign-ins open, removals running), under the account busy lock.
    pub(crate) fn account_busy(&self) -> MutexGuard<'_, crate::accounts::AccountBusy> {
        lock(&self.inner.accounts)
    }

    /// The live runs, under the status lock.
    pub(crate) fn live_runs(&self) -> MutexGuard<'_, LiveRuns> {
        lock(&self.inner.status)
    }

    pub(crate) fn store(&self) -> &Store {
        &self.inner.config.store
    }

    pub(crate) fn profile_dir(&self) -> &Path {
        &self.inner.config.profile_dir
    }

    /// The packages that provide kinds (decision 0059).
    pub(crate) fn kind_packages(&self) -> &dyn KindPackages {
        self.inner.config.kind_packages.as_ref()
    }

    /// The search path agent programs are found on: the host's, or the one the config names (decision 0164).
    pub(crate) fn program_search(&self) -> SearchEnv {
        self.inner.config.vendor_search.env()
    }

    /// Host merged `PATH` and Windows `PATHEXT` inherited by spawned agent runs (`codex`, `claude`,
    /// `antigravity`, `gentle-shell`), respecting `MASSORCA_VENDOR_PATH=process`.
    pub(crate) fn inherited_search_env(&self) -> (Option<String>, Option<String>) {
        let search = self.program_search();
        let path = search
            .path
            .or_else(|| crate::resolve::vendor_search_env().0.path)
            .or_else(|| std::env::var_os("PATH"))
            .map(|p| p.to_string_lossy().into_owned());
        let pathext = if cfg!(windows) {
            Some(
                search
                    .pathext
                    .filter(|v| !v.trim().is_empty())
                    .or_else(|| {
                        std::env::var("PATHEXT")
                            .ok()
                            .filter(|v| !v.trim().is_empty())
                    })
                    .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".to_owned()),
            )
        } else {
            None
        };
        (path, pathext)
    }

    /// Every declared kind, read again from the profile, with programs resolved on the program search (decision 0164).
    pub fn kinds(&self) -> AgentKinds {
        let profile_dir = self.profile_dir();
        let catalog = Catalog::load(self.kind_packages(), profile_dir);
        let settings = self.check_settings();
        let (mut kinds, probes_timed_out) = catalog.views_with(
            profile_dir,
            &self.program_search(),
            settings.probe_timeout,
            settings.runner.as_ref(),
        );
        // A version probe stopped at its time limit is no answer yet: it is retried in the background, and the kind is
        // announced once a retry decides (decision 0059, amended 2026-11-27).
        for kind in probes_timed_out {
            self.schedule_probe_retry(&kind);
        }
        // A kind is imported when its active account has a usable home (decision 0059).
        for kind in &mut kinds {
            kind.credentials.imported = self.has_usable_account(&kind.id);
        }
        // A model the catalog's last listing resolves reads as its version (decision 0166, amendment).
        self.version_kind_labels(&catalog, &mut kinds);
        AgentKinds { kinds }
    }

    /// The vault's variables for a run in `project_id`: none without a provider or a grant, and a failure once the
    /// provider takes longer than [`PROVIDER_TIMEOUT`].
    pub(crate) fn provided_env(
        &self,
        project_id: &str,
        grant: SecretGrant,
    ) -> Result<ProvidedEnv, AgentError> {
        let (Some(provider), SecretGrant::Provide) = (&self.inner.config.env_provider, grant)
        else {
            return Ok(ProvidedEnv::default());
        };
        provide_bounded(provider, project_id, PROVIDER_TIMEOUT).map_err(|error| {
            AgentError::new(
                codes::AGENT_SECRETS_UNAVAILABLE,
                format!("the run's secrets are unavailable: {error}"),
            )
        })
    }

    /// Starts a session: its first run in a new terminal in the workspace root (0051). The run receives the vault's
    /// variables only with [`SecretGrant::Provide`]; otherwise the session says why it has none.
    pub fn start(
        &self,
        params: AgentStartParams,
        grant: SecretGrant,
    ) -> Result<AgentSession, AgentError> {
        // A test service may start a fake kind as a chat run (decision 0101); a release build never does.
        #[cfg(feature = "test-hooks")]
        if crate::chat::is_test_chat_kind(&params.kind) {
            return self.start_chat(params, grant, Box::new(crate::chat::TestAdapter::default()));
        }
        self.start_session(params, None, grant)
    }

    /// The workspace a start that names one runs in, once the start may use it: not being removed, not merged into, and
    /// its folder present.
    fn started_workspace(&self, selector: &str) -> Result<Workspace, AgentError> {
        let workspace = self.inner.config.workspaces.show_workspace(selector)?;
        refuse_removing(&workspace)?;
        self.refuse_while_merging(&workspace.id)?;
        if workspace.missing {
            return Err(AgentError::new(
                codes::PATH_NOT_FOUND,
                format!("the workspace directory is missing: {}", workspace.path),
            ));
        }
        Ok(workspace)
    }

    /// The folder workspace of a session without a project (decision 0094): its own folder, named after the session, in
    /// the conversations folder.
    fn conversation_workspace(&self, session_id: &str) -> Result<Workspace, AgentError> {
        let root = self.conversations_root()?;
        Ok(self
            .inner
            .config
            .workspaces
            .conversation_workspace(&root, session_id)?)
    }

    /// The conversations folder: the stored `conversations.folder`, else the default. It must be an absolute path.
    fn conversations_root(&self) -> Result<PathBuf, AgentError> {
        let stored = self
            .store()
            .get_setting(CONVERSATIONS_OWNER, CONVERSATIONS_SETTING)?;
        let root = match stored {
            Some(text) => serde_json::from_str::<String>(&text)
                .map(PathBuf::from)
                .map_err(|_| {
                    AgentError::new(
                        codes::CONFIG_INVALID_VALUE,
                        "conversations.folder is not a path",
                    )
                })?,
            None => self.inner.config.conversations_default.clone(),
        };
        if !root.is_absolute() {
            return Err(AgentError::new(
                codes::CONFIG_INVALID_VALUE,
                format!(
                    "conversations.folder must be an absolute path: {}",
                    root.display()
                ),
            ));
        }
        Ok(root)
    }

    /// Whether `agents.trust_vendor_homes` is on (default `true`, decision 0248).
    pub(crate) fn trust_vendor_homes_enabled(&self) -> bool {
        let Ok(Some(text)) = self
            .store()
            .get_setting("core", crate::folder_trust::TRUST_VENDOR_HOMES_SETTING)
        else {
            return true;
        };
        serde_json::from_str::<bool>(&text).unwrap_or(true)
    }

    fn effective_trust_vendor_home(&self, requested: Option<bool>) -> bool {
        if self.caller.is_some() {
            return self.trust_vendor_homes_enabled() && requested.unwrap_or(true);
        }
        requested.unwrap_or_else(|| self.trust_vendor_homes_enabled())
    }

    const TEAMWORK_ENV_KEYS: [&'static str; 4] = [
        "MASSORCA_RUN_ID",
        "MASSORCA_TASK_ID",
        "MASSORCA_DISPATCH_ID",
        "MASSORCA_ROLE",
    ];

    /// Starts a flat (`parent_id = None`) Teamwork session (`teamwork/1`, decision 0259), preferring structured chat
    /// (`RunStart::Chat`) when the kind declares a supported chat adapter (e.g. `antigravity-acp`, `claude-stream-json`,
    /// `codex-app-server`, `gentle-shell-rpc`) and falling back to terminal-backed execution (`RunStart::Terminal`) when
    /// chat is unsupported.
    ///
    /// Caller-supplied `params.env` still undergoes `check_caller_env`, while server-controlled `teamwork_env`
    /// (`MASSORCA_RUN_ID`, `MASSORCA_TASK_ID`, `MASSORCA_DISPATCH_ID`, `MASSORCA_ROLE`) is merged afterward.
    /// Vault secrets are withheld whenever the caller is a `Principal::Run` (`self.caller().is_some()`).
    pub fn start_teamwork_session(
        &self,
        params: AgentStartParams,
        teamwork_env: BTreeMap<String, String>,
        grant: SecretGrant,
        allow_read_only_bypass: bool,
    ) -> Result<AgentSession, AgentError> {
        for key in teamwork_env.keys() {
            if !Self::TEAMWORK_ENV_KEYS.iter().any(|allowed| allowed == key) {
                return Err(AgentError::new(
                    codes::REQUEST_INVALID_PARAMS,
                    format!("unexpected teamwork environment variable `{key}`"),
                ));
            }
        }
        let effective_grant = if self.caller().is_some() {
            SecretGrant::Withhold(
                "vault secrets go only to runs the owner's own client starts, not an agent run",
            )
        } else {
            grant
        };
        let run = match self.startable_kind(&params.kind) {
            Ok((decl, program)) => {
                if decl.chat.is_some() {
                    let _ = crate::instructions::help_output(&decl, &program);
                }
                match chat::chat_adapter_for(self, &decl, &program, true) {
                    Ok(adapter) => RunStart::Chat(adapter),
                    Err(error) if error.code == codes::AGENT_CHAT_UNSUPPORTED => RunStart::Terminal,
                    Err(error) => return Err(error),
                }
            }
            Err(_) => RunStart::Terminal,
        };
        self.start_session_inner(
            params,
            None,
            effective_grant,
            run,
            None,
            SessionStartExtra {
                attachments: &[],
                teamwork_env: Some(&teamwork_env),
                allow_read_only_bypass,
            },
        )
    }

    /// Starts a session, delegated from `parent` when one is given (0055); a child of a run holding secrets is marked
    /// as holding them too.
    pub(crate) fn start_session(
        &self,
        params: AgentStartParams,
        parent: Option<&AgentSessionRow>,
        grant: SecretGrant,
    ) -> Result<AgentSession, AgentError> {
        self.start_session_as(params, parent, grant, RunStart::Terminal, None)
    }

    /// [`Self::start_session`], with the run in a terminal or as a chat (decision 0101). A chat's first prompt goes to
    /// its standard input once the session exists, never to its arguments.
    fn start_session_as(
        &self,
        params: AgentStartParams,
        parent: Option<&AgentSessionRow>,
        grant: SecretGrant,
        run: RunStart,
        fork: Option<&ForkFrom>,
    ) -> Result<AgentSession, AgentError> {
        self.start_session_as_with_attachments(params, parent, grant, run, fork, &[])
    }

    pub(super) fn start_session_as_with_attachments(
        &self,
        params: AgentStartParams,
        parent: Option<&AgentSessionRow>,
        grant: SecretGrant,
        run: RunStart,
        fork: Option<&ForkFrom>,
        attachments: &[String],
    ) -> Result<AgentSession, AgentError> {
        self.start_session_inner(
            params,
            parent,
            grant,
            run,
            fork,
            SessionStartExtra {
                attachments,
                teamwork_env: None,
                allow_read_only_bypass: false,
            },
        )
    }

    fn start_session_inner(
        &self,
        params: AgentStartParams,
        parent: Option<&AgentSessionRow>,
        grant: SecretGrant,
        run: RunStart,
        fork: Option<&ForkFrom>,
        extra: SessionStartExtra<'_>,
    ) -> Result<AgentSession, AgentError> {
        let chat = matches!(run, RunStart::Chat(_));
        // A fork's conversation is a copy of its source's, so it holds what the source holds (decision 0168).
        let parent_holds = parent.is_some_and(|parent| parent.holds_secrets)
            || fork.is_some_and(|fork| fork.holds_secrets);
        let parent_id = parent.map(|parent| parent.id.clone());
        let _gate = lock(&self.inner.start_gate);
        if let Some(request_id) = &params.request_id
            && let Some(row) = self.store().find_agent_session_by_request_id(request_id)?
        {
            // A run gets a repeated start's session only inside its scope (decision 0191).
            self.check_caller_at(&row.workspace_id, "repeating a start")?;
            return self.view(row);
        }
        let chosen = match params.workspace.as_deref() {
            Some(selector) => Some(self.started_workspace(selector)?),
            None => None,
        };
        // An agent run starts sessions only in its own scope (decision 0191).
        self.check_caller_scope(chosen.as_ref())?;
        self.check_caller_args(&params.args)?;
        self.check_caller_env(&params.kind, &params.env)?;
        let (decl, program, standing) = self.installed_kind_with(&params.kind, true)?;
        // The kind's standing arguments come before the start's, and its standing variables under the start's (decision
        // 0174): what a start names wins. The variables reach a host-admin caller's run only, which then holds secrets.
        let caller_args = standing.args_with(&params.args);
        let mut run_env = standing.env_for(grant, &params.env);
        let mut is_orchestrator_teamwork = false;
        if let Some(extra_env) = extra.teamwork_env {
            is_orchestrator_teamwork =
                extra_env.get("MASSORCA_ROLE").map(String::as_str) == Some("orchestrator");
            for (key, value) in extra_env {
                if Self::TEAMWORK_ENV_KEYS.iter().any(|allowed| allowed == key) {
                    run_env.env.insert(key.clone(), value.clone());
                }
            }
        }
        let requested_mode = if parent.is_none() && params.read_only {
            match params.permission_mode.as_deref() {
                Some(mode) => {
                    let declared = modes::declared(&decl, mode)?;
                    let bypass_allowed = extra.allow_read_only_bypass && declared.bypass;
                    if !modes::is_read_only_mode(&decl.id, mode, Some(&decl)) && !bypass_allowed {
                        return Err(AgentError::new(
                            codes::AGENT_MODE_UNAVAILABLE,
                            format!("a read-only session cannot start in writing mode {mode}"),
                        ));
                    }
                    Some(mode.to_owned())
                }
                None => modes::preferred_read_only_mode(&decl),
            }
        } else {
            params.permission_mode.clone()
        };
        let mode = modes::plan_start(&decl, requested_mode.as_deref(), Some(program.as_path()))?
            .with_caller_args(&caller_args);
        // The model and effort the kind's declared flags take (decision 0094), after the mode's own arguments.
        let mode_args = [
            mode.args.clone(),
            decl.option_args(params.model.as_deref(), params.effort.as_deref())?,
            decl.launch_settings_args(params.model.as_deref(), params.effort.as_deref(), &standing),
        ]
        .concat();
        // Fast mode, refused before anything starts when the kind or its model does not take it (decision 0165).
        let fast = decl.fast_for(params.model.as_deref(), params.fast.unwrap_or(false))?;
        if let Some(prompt) = &params.prompt {
            launch::check_prompt(prompt)?;
        }
        if let Some(wire_prompt) = &params.wire_prompt {
            launch::check_prompt(wire_prompt)?;
        }
        if (params.prompt.is_some() || params.wire_prompt.is_some())
            && !chat
            && decl.prompt.mode == PromptMode::None
            && !decl.reports_idle()
        {
            return Err(AgentError::new(
                codes::AGENT_PROMPT_INVALID,
                format!(
                    "kind {} takes no prompt at launch and reports no idle state to send it on",
                    decl.id
                ),
            ));
        }
        let session_id = new_id();
        // A session without a project gets its own folder once the start is valid (decision 0094).
        let (workspace, mut made) = match chosen {
            Some(workspace) => (workspace, None),
            None => {
                let workspace = self.conversation_workspace(&session_id)?;
                let made = MadeConversation {
                    agents: self,
                    workspace_id: workspace.id.clone(),
                    folder: PathBuf::from(&workspace.path),
                };
                (workspace, Some(made))
            }
        };
        // Only a worktree keeps one writing session at a time; a folder takes several (decision 0169). In a worktree, a
        // delegated child picked into its parent's worktree writes beside its delegation tree, which counts as one writer
        // there; the parent waits, and the tree's own refusals keep two of its sessions from writing at once (0170).
        let group = match parent {
            Some(parent) => Some(self.tree_root_of(parent)?),
            None => None,
        };
        if !params.read_only
            && !is_orchestrator_teamwork
            && keeps_one_writer(workspace.kind)
            && let Some(holder) = self.live_writer(&workspace.id, group.as_deref())?
        {
            let mut error = AgentError::new(
                codes::AGENT_WORKSPACE_BUSY,
                format!("session {holder} already writes in this workspace"),
            );
            error.data = Some(json!({ "session": holder }));
            return Err(error);
        }
        let files = if extra.attachments.is_empty() {
            Vec::new()
        } else {
            let files = attachments::resolve(Path::new(&workspace.path), extra.attachments)?;
            if !chat {
                attachments::refuse_images(&files, attachments::TERMINAL_IMAGE_REFUSAL)?;
            }
            if matches!(&run, RunStart::Chat(adapter) if !adapter.carries_images())
                && files
                    .iter()
                    .any(|file| matches!(file.kind, attachments::Kind::Image { .. }))
            {
                return Err(AgentError::new(
                    codes::AGENT_ATTACHMENT_UNSUPPORTED,
                    "this agent cannot take an image",
                ));
            }
            files
        };
        // The run is told how to delegate only when it may (decision 0161).
        let depth = match parent {
            Some(parent) => self.delegation_depth_of(parent)? + 1,
            None => 0,
        };
        let launch_extensions = self.launch_extensions_for(&workspace.project_id, grant)?;
        let (instructions, instructions_withheld) =
            self.instructions_for(&decl, &program, depth, launch_extensions.as_ref())?;
        let chat_instructions = if chat && instructions.is_none() {
            self.composed_instructions(depth, launch_extensions.as_ref())?
        } else {
            None
        };
        let (inherited_path, inherited_pathext) = self.inherited_search_env();

        // Before the homes gate and the status lock: the provider reads the vault, bounded by its timeout.
        let provided = self.provided_env(&workspace.project_id, grant)?;
        let has_ext_secrets = launch_extensions
            .as_ref()
            .is_some_and(|ext| !ext.provided_env.is_empty());
        let holds_secrets =
            !provided.is_empty() || has_ext_secrets || parent_holds || run_env.holds_secrets;
        let token = new_token();
        let new_ref = uuid::Uuid::new_v4().to_string();
        // The gate holds from the account's resolution until the run is registered, so a removal of the account sees it.
        // A delegated usage refresh of the account is waited for, or stopped, first: the launch always wins (decision 0056,
        // amendment of 2026-11-30).
        let (gate, access) =
            self.resolve_home_waiting(&decl, &workspace.project_id, params.account.as_deref())?;
        self.check_grouped_effort(
            &decl,
            &params.kind,
            access.account.as_deref(),
            params.model.as_deref(),
            params.effort.as_deref(),
        )?;
        // Only at a session's start, under the homes gate: its exact folder is trusted in the account home's vendor
        // store, or in the real vendor home when allowed (decisions 0099, 0248). Failure never blocks starting.
        let usual =
            crate::folder_trust::usual_homes_from_env(self.inner.config.vendor_env.as_ref());
        let trust_vendor = self.effective_trust_vendor_home(params.trust_vendor_home);
        let trust_note = crate::folder_trust::trust_session_folder(
            &decl,
            access.home.as_deref(),
            Path::new(&workspace.path),
            usual.as_ref(),
            trust_vendor,
        );
        let launch_prompt = params.wire_prompt.as_deref().or(params.prompt.as_deref());
        let mut plan = launch::plan(&LaunchInput {
            decl: &decl,
            program: &program,
            session_id: &session_id,
            token: &token,
            run: match fork {
                Some(fork) => Run::Fork {
                    prompt: launch_prompt,
                    source_ref: &fork.source_ref,
                },
                None => Run::First {
                    prompt: launch_prompt.filter(|_| !chat),
                    new_ref: &new_ref,
                },
            },
            profile_dir: self.profile_dir(),
            massorca_bin: &self.inner.config.massorca_bin,
            credential_home: access.home.as_deref(),
            mode_args: &mode_args,
            caller_args: &caller_args,
            provided_env: &provided,
            holds_secrets,
            caller_env: &run_env.env,
            standing_env_names: &run_env.standing,
            instructions: instructions.as_deref(),
            inherited_path: inherited_path.as_deref(),
            fast,
            extensions: launch_extensions.as_ref(),
        })?;
        Self::apply_launch_search_env(
            &mut plan,
            inherited_path.as_deref(),
            inherited_pathext.as_deref(),
        );

        let hook_meta =
            HookRunMeta::from_launch(&decl, &workspace, grant, parent_id.is_some(), chat);
        let run_dir = paths::run_dir(self.profile_dir(), &session_id);
        // The start is recorded before its program starts and settled once the row exists, so a crash in between leaves
        // a mark the next service start finds (docs/architecture/agents.md, "Crash-safe start").
        mark_starting(&run_dir).inspect_err(|_| remove_dir(&run_dir))?;
        instructions::record_withheld(&run_dir, instructions_withheld.as_deref());
        let mut notes = fork.map(|fork| fork.notes.clone()).unwrap_or_default();
        notes.extend(trust_note);
        run_notes::record(&run_dir, &notes);
        fast_mode::record(&run_dir, fast.is_some());
        // What the resume state reads later (decision 0160): the account this run uses, and no resume to classify.
        resume_state::record_probe(&run_dir, &decl, None)
            .and_then(|()| resume_state::record_run_account(&run_dir, access.account.as_deref()))
            .and_then(|()| record_session_token(&run_dir, &token))
            .and_then(|()| {
                if chat {
                    Ok(())
                } else {
                    write_hook_token(&run_dir, &token)
                }
            })
            .inspect_err(|_| remove_dir(&run_dir))?;
        self.inner.found_transcripts.clear();
        // The run is registered before its program starts, and the status lock is held until its row exists, so the
        // run's first hook report waits for both instead of being refused.
        // A switch that waits for the run's readiness marker is typed by its own watch, which holds the run's input meanwhile.
        let ready_pending = mode.ready_switch.is_some();
        let ready_switch = mode.ready_switch.clone().map(|switch| {
            (
                mode.mode.permission_mode.clone().unwrap_or_default(),
                switch,
            )
        });
        let mut live = lock(&self.inner.status);
        // A chat run reports through its journal, not hooks, and takes prompts on standard input (decision 0101).
        if !chat {
            live.insert(
                session_id.clone(),
                LiveRun {
                    token: token.clone(),
                    rules: HookRules::of(&decl),
                    prompt: PromptRules::of(&decl),
                    pending: plan.pending_prompt.as_deref().map(PendingPrompt::new),
                    pending_switch: mode.switch_at_idle.as_deref().map(PendingPrompt::new),
                    typed_since_report: false,
                    settle_until: None,
                    switching: ready_switch.is_some(),
                    delivering: false,
                    finished: false,
                    account: access.account.clone(),
                },
            );
        }
        let agent_ref = plan.agent_ref.clone();
        let size = PtySize {
            cols: params.cols.unwrap_or(DEFAULT_COLS),
            rows: params.rows.unwrap_or(DEFAULT_ROWS),
        };
        let title = params.title.clone().unwrap_or_else(|| decl.name.clone());
        let origin = SessionOrigin {
            model: params.model.clone(),
            effort: params.effort.clone(),
            forked_from: fork.map(|fork| fork.source_id.clone()),
        };
        let started = match run {
            RunStart::Terminal => self
                .spawn_run(plan, &workspace.id, &workspace.path, title, size)
                .map(Started::Terminal),
            RunStart::Chat(mut adapter) => {
                if let Some(inst) = chat_instructions {
                    adapter.set_instructions(inst);
                }
                self.spawn_chat_run(ChatLaunch {
                    session: &session_id,
                    token,
                    plan,
                    workspace_id: &workspace.id,
                    cwd: &workspace.path,
                    adapter,
                    mention: decl.prompt.mention.clone(),
                })
                .map(Started::Chat)
            }
        }
        .inspect_err(|_| {
            live.remove(&session_id);
            remove_dir(&run_dir);
        })?;
        if let Started::Terminal(terminal_id) = &started {
            write_starting_terminal(&run_dir, terminal_id);
        }
        crash_point("agent-start-spawned");

        let row = AgentSessionRow {
            id: session_id.clone(),
            kind: decl.id.clone(),
            workspace_id: workspace.id,
            parent_id,
            title: params.title,
            read_only: params.read_only,
            agent_ref,
            terminal_id: match &started {
                Started::Terminal(terminal_id) => Some(terminal_id.clone()),
                Started::Chat(_) => None,
            },
            request_id: params.request_id,
            created_at: now_ms(),
            exit: None,
            activity: None,
            result: None,
            brought_back_at: None,
            holds_secrets,
            mode: mode.mode,
            pending_permission_mode: None,
            retained: false,
            released_at: None,
            unlisted: params.unlisted,
            side_question_of: params.side_question_of,
        };
        let chat_run = match &started {
            Started::Terminal(_) => None,
            Started::Chat(chat_run) => Some(chat_run.run_id.as_str()),
        };
        let starts_as_admin = matches!(grant, SecretGrant::Provide);
        let inserted =
            self.store()
                .insert_agent_session_started(&row, &origin, chat_run, starts_as_admin);
        if let Err(error) = inserted {
            live.remove(&session_id);
            // Closed once the status lock is released: a close can wait for the terminal's kill grace.
            drop(live);
            match &started {
                Started::Terminal(terminal_id) => {
                    let _ = self.inner.config.terminals.close(terminal_id);
                }
                Started::Chat(chat_run) => self.abandon_chat_run(&session_id, chat_run),
            }
            remove_dir(&run_dir);
            return Err(error.into());
        }
        clear_starting(&run_dir);
        // The session row now owns its conversation folder.
        if let Some(made) = made.as_mut() {
            made.keep();
        }
        let viewed = self.view_with(&mut live, row);
        if let Ok(session) = &viewed {
            self.notify(Change::Updated(Box::new(session.clone())));
        }
        drop(live);
        // Later starts need neither gate: a chat's first message is handed on outside them.
        drop((_gate, gate));
        if let (Started::Terminal(terminal_id), Ok(_), Some((mode_id, switch))) =
            (&started, &viewed, ready_switch)
        {
            self.spawn_ready_switch(
                &session_id,
                terminal_id,
                mode_id,
                switch,
                decl.prompt.submit.clone(),
            );
        }
        let begun = match (&started, &viewed) {
            // Its journal opens, its output is read and its first prompt is sent only now that its row exists.
            (Started::Chat(chat_run), Ok(_)) => self
                .begin_chat_with_attachments(
                    &session_id,
                    chat_run,
                    params.prompt.as_deref(),
                    params.wire_prompt.as_deref(),
                    &files,
                )
                .and_then(|()| self.show(&session_id)),
            _ => viewed.clone(),
        };
        let mut session = match viewed.and(begun) {
            Ok(session) => session,
            Err(mut error) => {
                // The readiness watch was not started: its run keeps no switching mark (decision 0083, amended).
                if ready_pending {
                    self.end_switching(&session_id);
                }
                // A chat run whose start failed after its row exists is ended, so no program outlives the call; the
                // error names the session it leaves, ended.
                if let Started::Chat(chat_run) = &started {
                    self.abandon_chat_run(&session_id, chat_run);
                    error
                        .data
                        .get_or_insert_with(|| json!({ "session": session_id }));
                }
                return Err(error);
            }
        };
        session.secrets_withheld = withheld(grant);
        // Noted only once the start has succeeded, so a start that failed leaves no options behind (decision 0171).
        self.note_started(
            &session.id,
            ChosenOptions {
                model: params.model.clone(),
                effort: params.effort.clone(),
                fast: Some(fast.is_some()),
            },
        );
        self.register_hook_meta(&session.id, hook_meta.clone());
        if hook_meta.chat || !hook_meta.has_vendor_start {
            self.dispatch_session_hook(&session.id, ExtensionHookEvent::SessionStart, None);
        }
        Ok(session)
    }

    /// Starts a new run of an exited session, in the same session (0054): the kind's resume arguments, with the agent's
    /// ref in place of `{ref}`, in a new terminal in the workspace root. The session keeps its id and its ref; its exit
    /// and activity are cleared, so the activity starts absent until the agent reports. Refused with `agent.busy` while
    /// its run is live; `agent.resume_unavailable` when the kind is no longer declared, has no resume form, or the
    /// agent's ref is not known; `agent.not_installed` when no program of the kind resolves; `agent.workspace_busy` when
    /// another session writes in the workspace.
    /// The run's permission mode is `permission_mode`, or the one decision 0083 (D6) keeps: a mode `set_mode` stored for
    /// this resume, else the last one unless it is a bypass, else the kind's default; an unknown id is
    /// `agent.mode_unknown`.
    pub fn resume(
        &self,
        selector: &str,
        permission_mode: Option<&str>,
        grant: SecretGrant,
    ) -> Result<AgentSession, AgentError> {
        // No gate is held here, so a chat's pending version probe is waited for first.
        self.prepare_chat_resume(selector);
        self.resume_at(selector, permission_mode, grant, None, None)
    }

    /// `resume` with the terminal at `cols` x `rows`, each the default when absent: the size of the view that shows it.
    pub fn resume_at(
        &self,
        selector: &str,
        permission_mode: Option<&str>,
        grant: SecretGrant,
        cols: Option<u16>,
        rows: Option<u16>,
    ) -> Result<AgentSession, AgentError> {
        let row = self.resolve(selector)?;
        // An agent run resumes only sessions of its own scope (decision 0191).
        self.check_caller_at(&row.workspace_id, "resuming a session")?;
        // A chat session resumes as a chat (decision 0101, D9), never as a terminal run; it needs the same support as a chat
        // start. A caller may hold a gate, so the support is read from the cache with no wait: the caller waits for a
        // pending probe before its gates with `prepare_chat_resume`, as `resume` does.
        let chat = self.run_type_of(&row.id)? == RunType::Chat;
        let mut adapter = if chat {
            let (decl, program) = self.resumable_kind(&row)?;
            Some(self.chat_adapter_of(&decl, &program)?)
        } else {
            None
        };
        let _gate = lock(&self.inner.start_gate);
        let row = self.resolve(&row.id)?;
        if self.view(row.clone())?.execution.state != TerminalState::Exited {
            return Err(AgentError::new(
                codes::AGENT_BUSY,
                format!("session {} is still running; stop it first", row.id),
            ));
        }
        let row = self.reload(&row.id)?;
        // A session whose last run has no recorded end (no terminal and no exit) has nothing to resume from (decision 0058).
        if row.exit.is_none() {
            return Err(resume_unavailable(
                &row.id,
                "its last run has no recorded end",
            ));
        }
        let agent_ref = row
            .agent_ref
            .clone()
            .ok_or_else(|| resume_unavailable(&row.id, "its agent ref is not known"))?;
        let (decl, program, standing) = self.resumable_kind_with(&row)?;
        // The CLI saved no conversation for the ref, or a resume already found none (decision 0160): refused before a run
        // that would only fail.
        let state = resume_state::resume_state(&ResumeInputs {
            decl: Ok(&decl),
            agent_ref: Some(&agent_ref),
            exited: true,
            profile_dir: self.profile_dir(),
            session_id: &row.id,
            vendor_env: self.inner.config.vendor_env.as_ref(),
            found: Some(&self.inner.found_transcripts),
        });
        if let (false, Some(code)) = (state.available, state.code.as_deref())
            && code == codes::AGENT_RESUME_NOT_FOUND
        {
            return Err(AgentError::new(
                codes::AGENT_RESUME_NOT_FOUND,
                format!(
                    "session {} cannot resume: {}",
                    row.id,
                    state
                        .reason
                        .as_deref()
                        .unwrap_or(resume_state::NOT_FOUND_REASON)
                ),
            ));
        }
        // Besides the mode and the kept options, a resumed run takes the kind's resume arguments and its standing
        // settings only (decision 0174): the caller's arguments and environment of the first start are not kept with the
        // session (docs/architecture/agents.md). Standing arguments come after the mode's own, so they leave it
        // unconfirmed, as at a start; standing variables reach a host-admin caller's run only, which then holds secrets.
        let standing_args = standing.args_with(&[]);
        let standing_env = standing.env_for(grant, &BTreeMap::new());
        if row.read_only
            && let Some(requested) = permission_mode
        {
            modes::declared(&decl, requested)?;
            if !modes::is_read_only_mode(&decl.id, requested, Some(&decl)) {
                return Err(AgentError::new(
                    codes::AGENT_MODE_UNAVAILABLE,
                    format!(
                        "read-only session {} cannot resume in writing mode {requested}",
                        row.id
                    ),
                ));
            }
        }
        let (mut mode, mut still_pending) = modes::plan_resume(
            &decl,
            permission_mode,
            &row.mode,
            row.pending_permission_mode.as_deref(),
            Some(program.as_path()),
        )?;
        if row.read_only
            && permission_mode.is_none()
            && mode
                .mode
                .permission_mode
                .as_deref()
                .is_none_or(|id| !modes::is_read_only_mode(&decl.id, id, Some(&decl)))
        {
            mode = modes::preferred_read_only_mode(&decl)
                .and_then(|ro| modes::plan_start(&decl, Some(&ro), Some(program.as_path())).ok())
                .unwrap_or_else(|| modes::ModePlan::vendor_default(&decl));
            still_pending = None;
        }
        let mode = mode.with_caller_args(&standing_args);
        let workspace = self
            .inner
            .config
            .workspaces
            .show_workspace(&row.workspace_id)?;
        refuse_removing(&workspace)?;
        self.refuse_while_merging(&workspace.id)?;
        if workspace.missing {
            return Err(AgentError::new(
                codes::PATH_NOT_FOUND,
                format!("the workspace directory is missing: {}", workspace.path),
            ));
        }
        // A resumed child never writes beside another writer of its tree in a shared worktree, as a new child would not
        // (decision 0170); a folder takes several writers (decision 0169).
        if !row.read_only
            && keeps_one_writer(workspace.kind)
            && let Some(parent) = &row.parent_id
            && let Some(parent) = self.store().get_agent_session(parent)?
        {
            let holder = self.tree_writer(&lock(&self.inner.status), &parent, &workspace.id)?;
            if let Some(holder) = holder {
                let mut error = AgentError::new(
                    codes::AGENT_WORKSPACE_BUSY,
                    format!("session {holder} already writes in this workspace"),
                );
                error.data = Some(json!({ "session": holder }));
                return Err(error);
            }
        }
        // Only a worktree keeps one writing session at a time, where the session's delegation tree counts as one writer
        // (decisions 0169, 0170).
        let group = Some(self.tree_root_of(&row)?);
        if !row.read_only
            && keeps_one_writer(workspace.kind)
            && let Some(holder) = self.live_writer(&workspace.id, group.as_deref())?
        {
            let mut error = AgentError::new(
                codes::AGENT_WORKSPACE_BUSY,
                format!("session {holder} already writes in this workspace"),
            );
            error.data = Some(json!({ "session": holder }));
            return Err(error);
        }

        let depth = self.delegation_depth_of(&row)?;
        let launch_extensions = self.launch_extensions_for(&workspace.project_id, grant)?;
        let (instructions, instructions_withheld) =
            self.instructions_for(&decl, &program, depth, launch_extensions.as_ref())?;
        let chat_instructions = if chat && instructions.is_none() {
            self.composed_instructions(depth, launch_extensions.as_ref())?
        } else {
            None
        };
        let (inherited_path, inherited_pathext) = self.inherited_search_env();
        // Before the homes gate and the status lock, as in `start`.
        let provided = self.provided_env(&workspace.project_id, grant)?;
        let parent_holds = match &row.parent_id {
            Some(parent) => self
                .store()
                .get_agent_session(parent)?
                .is_some_and(|parent| parent.holds_secrets),
            None => false,
        };
        // Sticky: once a run of the session got secrets, its scrollback may hold them, so the mark never clears.
        let has_ext_secrets = launch_extensions
            .as_ref()
            .is_some_and(|ext| !ext.provided_env.is_empty());
        let holds_secrets = !provided.is_empty()
            || has_ext_secrets
            || parent_holds
            || row.holds_secrets
            || standing_env.holds_secrets;
        let token = new_token();
        // The gate holds from the account's resolution until the run is registered (see `start`).
        let (gate, access) = self.resolve_home_waiting(&decl, &workspace.project_id, None)?;
        // What the session records is kept (decision 0168): the model and the effort it names, where the kind still takes
        // them. The fast mode is the one `agent.set_options` chose for it (decision 0171).
        let origin = self
            .store()
            .agent_session_origin(&row.id)?
            .unwrap_or_default();
        let kept = kept_options(&decl, &origin);
        let chosen_fast = lock(&self.inner.chosen_fast)
            .get(&row.id)
            .copied()
            .unwrap_or(false);
        // The kind's launch settings go with the kept model and effort as at a start (decision 0211): the vendor keeps
        // them for one run only, so a resume that left them out would run the vendor's defaults.
        let mode_args = [
            mode.args.clone(),
            kept.args.clone(),
            decl.launch_settings_args(kept.model.as_deref(), kept.effort.as_deref(), &standing),
        ]
        .concat();
        let fast = decl.fast_for(kept.model.as_deref(), chosen_fast)?;
        let mut plan = launch::plan(&LaunchInput {
            decl: &decl,
            program: &program,
            session_id: &row.id,
            token: &token,
            run: Run::Resume {
                agent_ref: &agent_ref,
            },
            profile_dir: self.profile_dir(),
            massorca_bin: &self.inner.config.massorca_bin,
            credential_home: access.home.as_deref(),
            mode_args: &mode_args,
            caller_args: &standing_args,
            provided_env: &provided,
            holds_secrets,
            caller_env: &standing_env.env,
            standing_env_names: &standing_env.standing,
            instructions: instructions.as_deref(),
            inherited_path: inherited_path.as_deref(),
            // A resume takes the fast mode `agent.set_options` chose for the session, if any (decisions 0165, 0171).
            fast,
            extensions: launch_extensions.as_ref(),
        })?;
        Self::apply_launch_search_env(
            &mut plan,
            inherited_path.as_deref(),
            inherited_pathext.as_deref(),
        );
        // The record names what the run uses from now on (decision 0168); a plan that fails leaves it as it was.
        if kept.model != origin.model || kept.effort != origin.effort {
            self.store().set_agent_session_options(
                &row.id,
                kept.model.as_deref(),
                kept.effort.as_deref(),
            )?;
        }
        let hook_meta =
            HookRunMeta::from_launch(&decl, &workspace, grant, row.parent_id.is_some(), chat);
        let run_dir = paths::run_dir(self.profile_dir(), &row.id);
        // As in `start`: recorded before the program starts, settled once the row names the new terminal.
        mark_starting(&run_dir).inspect_err(|_| remove_dir(&run_dir))?;
        instructions::record_withheld(&run_dir, instructions_withheld.as_deref());
        // The notes of the resume and of the mode it left out (decision 0083, amended).
        let mut notes = kept.notes.clone();
        notes.extend(mode.notes.iter().cloned());
        run_notes::record(&run_dir, &notes);
        fast_mode::record(&run_dir, fast.is_some());
        // The account this run uses, and the ref whose conversation its exit may show missing (decision 0160). The run
        // directory holds the earlier run's files, so it is kept on a failure here.
        resume_state::record_probe(&run_dir, &decl, Some(&agent_ref))?;
        resume_state::record_run_account(&run_dir, access.account.as_deref())?;
        record_session_token(&run_dir, &token)?;
        if adapter.is_none() {
            write_hook_token(&run_dir, &token)?;
        }
        self.inner.found_transcripts.clear();
        let ready_switch = mode.ready_switch.clone().map(|switch| {
            (
                mode.mode.permission_mode.clone().unwrap_or_default(),
                switch,
            )
        });
        // As in `start`: the run is registered under the status lock before its program starts, and the lock is held until
        // the row names the new terminal, so the run's first report waits instead of being refused.
        let mut live = lock(&self.inner.status);
        // A chat run reports through its journal, not hooks (decision 0101).
        if !chat {
            live.insert(
                row.id.clone(),
                LiveRun {
                    token: token.clone(),
                    rules: HookRules::of(&decl),
                    prompt: PromptRules::of(&decl),
                    pending: None,
                    pending_switch: mode.switch_at_idle.as_deref().map(PendingPrompt::new),
                    typed_since_report: false,
                    settle_until: None,
                    switching: ready_switch.is_some(),
                    delivering: false,
                    finished: false,
                    account: access.account.clone(),
                },
            );
        }
        let title = row.title.clone().unwrap_or_else(|| decl.name.clone());
        let size = PtySize {
            cols: cols.unwrap_or(DEFAULT_COLS),
            rows: rows.unwrap_or(DEFAULT_ROWS),
        };
        let started = match adapter.take() {
            None => self
                .spawn_run(plan, &workspace.id, &workspace.path, title, size)
                .map(Started::Terminal),
            Some(mut adapter) => {
                if let Some(inst) = chat_instructions {
                    adapter.set_instructions(inst);
                }
                self.spawn_chat_run(ChatLaunch {
                    session: &row.id,
                    token,
                    plan,
                    workspace_id: &workspace.id,
                    cwd: &workspace.path,
                    adapter,
                    mention: decl.prompt.mention.clone(),
                })
                .map(Started::Chat)
            }
        }
        .inspect_err(|_| {
            live.remove(&row.id);
            remove_dir(&run_dir);
        })?;
        if let Started::Terminal(terminal_id) = &started {
            write_starting_terminal(&run_dir, terminal_id);
        }
        crash_point("agent-resume-spawned");
        let restarted = match &started {
            Started::Terminal(terminal_id) => self.store().restart_agent_session(
                &row.id,
                terminal_id,
                holds_secrets,
                &mode.mode,
                still_pending.as_deref(),
            ),
            Started::Chat(chat_run) => self.store().restart_chat_agent_session(
                &row.id,
                &chat_run.run_id,
                holds_secrets,
                &mode.mode,
                still_pending.as_deref(),
            ),
        };
        if !matches!(restarted, Ok(true)) {
            live.remove(&row.id);
            // Closed once the status lock is released: a close can wait for the terminal's kill grace.
            drop(live);
            match &started {
                Started::Terminal(terminal_id) => {
                    let _ = self.inner.config.terminals.close(terminal_id);
                }
                Started::Chat(chat_run) => self.abandon_chat_run(&row.id, chat_run),
            }
            remove_dir(&run_dir);
            restarted?;
            return Err(AgentError::new(
                codes::AGENT_NOT_FOUND,
                format!("no agent session {}", row.id),
            ));
        }
        clear_starting(&run_dir);
        if let Started::Terminal(terminal_id) = &started
            && let Some((mode_id, switch)) = ready_switch
        {
            self.spawn_ready_switch(
                &row.id,
                terminal_id,
                mode_id,
                switch,
                decl.prompt.submit.clone(),
            );
        }
        // A session run again is in use again: its archive is cleared, so lists show it (decision 0163).
        self.store().set_agent_session_archived(&row.id, None)?;
        let fresh = self.reload(&row.id)?;
        if let Started::Terminal(terminal_id) = &started {
            if let Some(previous) = row.terminal_id.as_deref().filter(|old| old != terminal_id) {
                // The previous run's terminal is no longer the session's: unpinned, it is evicted like any exited
                // terminal.
                let _ = self.inner.config.terminals.pin(previous, false);
            }
            if fresh.retained {
                // A retained session keeps every run's terminal from eviction, not only the first (decision 0090).
                let _ = self.inner.config.terminals.pin(terminal_id, true);
            }
        }
        let mut session = self.view_with(&mut live, fresh)?;
        self.notify(Change::Updated(Box::new(session.clone())));
        drop(live);
        if let Started::Chat(chat_run) = &started {
            // The journal carries on in its epoch; the run's output is let in now that the row names it (decision
            // 0101, D9). A resume sends no prompt.
            drop((_gate, gate));
            if let Err(mut error) = self.begin_chat(&row.id, chat_run, None, None) {
                self.abandon_chat_run(&row.id, chat_run);
                error
                    .data
                    .get_or_insert_with(|| json!({ "session": row.id }));
                return Err(error);
            }
        }
        session.secrets_withheld = withheld(grant);
        // Noted only once the resume has succeeded (decision 0171).
        self.note_started(
            &session.id,
            ChosenOptions {
                model: kept.model.clone(),
                effort: kept.effort.clone(),
                fast: Some(fast.is_some()),
            },
        );
        self.register_hook_meta(&session.id, hook_meta.clone());
        if hook_meta.chat || !hook_meta.has_vendor_start {
            self.dispatch_session_hook(&session.id, ExtensionHookEvent::SessionStart, None);
        }
        Ok(session)
    }

    /// Writes a run's files, then creates its terminal in the workspace root with the launch plan's program, arguments
    /// and environment (0051). Returns the terminal's id.
    fn spawn_run(
        &self,
        plan: LaunchPlan,
        workspace_id: &str,
        cwd: &str,
        title: String,
        size: PtySize,
    ) -> Result<String, AgentError> {
        if !plan.files.is_empty() {
            crate::credentials::create_agents_dir(self.profile_dir())?;
        }
        write_files(&plan.files)?;
        let mut env = plan.env;
        // The terminal can only add variables, so a stripped one is set to empty instead (docs/architecture/agents.md).
        for name in plan.remove_env {
            env.entry(name).or_default();
        }
        let spec = CreateSpec {
            workspace_id: workspace_id.to_owned(),
            cwd: PathBuf::from(cwd),
            shell: Some(ShellChoice {
                program: plan.program.to_string_lossy().into_owned(),
                args: plan.args,
            }),
            env,
            size,
            title: Some(title),
            request_id: None,
            holds_secrets: plan.holds_secrets,
        };
        Ok(self.inner.config.terminals.create(spec)?.id)
    }

    /// Ensures spawned runs inherit the host merged `PATH` (even when `massorca_bin` has no parent
    /// segment) and a valid Windows `PATHEXT`.
    fn apply_launch_search_env(
        plan: &mut LaunchPlan,
        inherited_path: Option<&str>,
        pathext: Option<&str>,
    ) {
        if let Some(path) = inherited_path
            && !plan.env.keys().any(|k| k.eq_ignore_ascii_case("PATH"))
        {
            plan.env.insert(
                "PATH".to_owned(),
                massorca_core_terminal::EnvValue::new(path.to_owned()),
            );
        }
        if cfg!(windows)
            && let Some(ext) = pathext
            && !plan.env.keys().any(|k| k.eq_ignore_ascii_case("PATHEXT"))
        {
            plan.remove_env
                .retain(|k| !k.eq_ignore_ascii_case("PATHEXT"));
            plan.env.insert(
                "PATHEXT".to_owned(),
                massorca_core_terminal::EnvValue::new(ext.to_owned()),
            );
        }
    }

    /// The declaration and program a resume starts with: declared, valid, with a resume form, and installed (0054).
    fn resumable_kind(&self, row: &AgentSessionRow) -> Result<(KindDecl, PathBuf), AgentError> {
        self.resumable_kind_with(row)
            .map(|(decl, program, _)| (decl, program))
    }

    /// [`Agents::resumable_kind`], with the kind's standing launch settings (decision 0174), whose program it resolved.
    fn resumable_kind_with(
        &self,
        row: &AgentSessionRow,
    ) -> Result<(KindDecl, PathBuf, StandingSettings), AgentError> {
        let catalog = Catalog::load(self.kind_packages(), self.profile_dir());
        let entry = catalog.find(&row.kind).ok_or_else(|| {
            resume_unavailable(&row.id, &format!("kind {} is no longer declared", row.kind))
        })?;
        require_enabled(entry)?;
        let decl = entry
            .valid()
            .ok_or_else(|| resume_unavailable(&row.id, &format!("kind {} is invalid", row.kind)))?;
        if let Some(gap) = decl.resume_gap() {
            return Err(resume_unavailable(&row.id, &gap));
        }
        let settings = self.standing_settings(&row.kind)?;
        let program = self.program_for(decl, &settings)?;
        Ok((decl.clone(), program, settings))
    }

    /// Whether `token` is the run token of a live run of `session`, compared in constant time.
    /// Keeps `status` and `chat_runs` locks disjoint. Also accepts prior tokens issued to earlier runs of
    /// `session` (recorded in `session-tokens`) while `session` currently has a live run, so a process or
    /// subshell that retained an earlier run's token across restart or rotation remains authorized while live.
    pub fn run_token_matches(&self, session: &str, token: &str) -> bool {
        if token.is_empty() {
            return false;
        }
        let (status_live, status_matched) = match lock(&self.inner.status).get(session) {
            Some(run) => (
                true,
                !run.token.is_empty() && tokens_match(&run.token, token),
            ),
            None => (false, false),
        };
        if status_matched {
            return true;
        }
        let (chat_live, chat_matched) = match lock(&self.inner.chat_runs).get(session) {
            Some(run) if run.is_live() => (
                true,
                !run.token.is_empty() && tokens_match(&run.token, token),
            ),
            _ => (false, false),
        };
        if chat_matched {
            return true;
        }
        if status_live || chat_live {
            return session_token_matches(&paths::run_dir(self.profile_dir(), session), token);
        }
        false
    }

    /// Applies one hook report (0053). An unknown session, a run that has ended, or a wrong token is refused with
    /// `agent.hook_refused` and changes nothing; an event the kind does not map, or maps to `ignore`, changes nothing.
    pub fn hook(&self, params: &AgentHookParams) -> Result<(), AgentError> {
        if params
            .payload
            .as_ref()
            .is_some_and(|payload| payload.len() > MAX_HOOK_PAYLOAD_BYTES)
        {
            return Err(AgentError::new(
                codes::REQUEST_INVALID_PARAMS,
                format!("a hook payload holds at most {MAX_HOOK_PAYLOAD_BYTES} bytes"),
            ));
        }
        let mut live = lock(&self.inner.status);
        let rules = match live.get(&params.session) {
            Some(run) if !run.token.is_empty() && tokens_match(&run.token, &params.token) => {
                run.rules.clone()
            }
            _ => {
                return Err(AgentError::new(
                    codes::AGENT_HOOK_REFUSED,
                    "the report does not match a live run of this session",
                ));
            }
        };
        let Some(report) =
            status::report(&rules, &params.event, params.payload.as_deref(), now_ms())
        else {
            drop(live);
            if let Some(ext_event) = ExtensionHookEvent::from_wire_or_vendor(&params.event) {
                self.dispatch_session_hook(&params.session, ext_event, params.payload.as_deref());
            }
            return Ok(());
        };
        let first_idle = report.activity.state == "idle";
        // An idle or done agent takes the head of its queue (decision 0084, D3).
        let ready = matches!(report.activity.state.as_str(), "idle" | "done");
        let mut row = self.reload(&params.session)?;
        let result = if report.activity.state == "done" {
            report.result
        } else {
            row.result.take()
        };
        let learned = report.learned_ref.filter(|_| row.agent_ref.is_none());
        let learned = self.kept_learned_ref(&row, learned)?;
        self.store().set_agent_session_status(
            &row.id,
            Some(&report.activity),
            result.as_deref(),
            learned.as_deref(),
        )?;
        row.activity = Some(report.activity);
        row.result = result;
        if row.agent_ref.is_none() {
            row.agent_ref = learned;
        }
        // The report answers whatever was typed before it, so the run's typed-since-report flag clears (decision 0058).
        // A `done` finishes the turn and a `working` opens one; only the first `done` of a turn is new (decision 0170).
        let mut newly_finished = false;
        if let Some(run) = live.get_mut(&params.session) {
            run.typed_since_report = false;
            // Any accepted report ends a settle window early (decision 0171).
            run.settle_until = None;
            match row
                .activity
                .as_ref()
                .map(|activity| activity.state.as_str())
            {
                Some("done") => {
                    newly_finished = !run.finished;
                    run.finished = true;
                }
                Some("working") => run.finished = false,
                _ => {}
            }
        }
        // A delegated child's ended turn is told to its parent, through the parent's queue, once (decision 0170).
        let parent = match row.activity.as_ref() {
            Some(activity) if newly_finished && row.parent_id.is_some() => {
                let outcome = delegation::turn_outcome(activity.outcome.as_deref());
                let key = format!("done:{}", activity.at);
                self.queue_child_notice(&live, &row, &outcome, &key)
            }
            _ => None,
        };
        let session = self.view_with(&mut live, row)?;
        // The run's first `idle` sends the first prompt it was given at launch (0054). The text leaves the run under the
        // lock and is written after the lock is released; taking it counts as typing it (decision 0058).
        // A mode's live switch held for this idle goes first, so the prompt runs in the mode (decision 0083, D3). While it
        // is typed the run is marked as switching, as `set_mode` marks it, so a prompt or switch meanwhile is refused.
        let has_terminal = session.terminal_id.is_some();
        let first = if first_idle {
            live.get_mut(&params.session).and_then(|run| {
                let switch = run.pending_switch.take().map(|switch| {
                    prompt::input_bytes(&switch.text, PasteMode::Plain, &run.prompt.submit)
                });
                let switching = switch.is_some() && has_terminal;
                if switching {
                    run.switching = true;
                }
                let text = run.pending.take().map(|pending| {
                    prompt::input_bytes(&pending.text, run.prompt.paste, &run.prompt.submit)
                });
                // Only a prompt counts as typed (decision 0058): a mode switch starts no turn for a report to answer.
                if text.is_some() {
                    run.typed_since_report = true;
                    run.finished = false;
                }
                let chunks: Vec<Vec<u8>> = switch.into_iter().chain(text).collect();
                (!chunks.is_empty()).then_some((chunks, switching))
            })
        } else {
            None
        };
        let terminal = session.terminal_id.clone();
        self.notify(Change::Updated(Box::new(session)));
        drop(live);
        if let (Some((chunks, switching)), Some(terminal)) = (first, terminal) {
            self.deliver_first_input(&params.session, &terminal, chunks, switching);
        }
        if ready {
            self.drain_queue(&params.session);
        }
        // The notice, and any prompt the child's work held (decision 0170), may go now.
        if let Some(parent) = parent {
            self.drain_queue(&parent);
        }
        if let Some(ext_event) = ExtensionHookEvent::from_wire_or_vendor(&params.event) {
            self.dispatch_session_hook(&params.session, ext_event, params.payload.as_deref());
        }
        Ok(())
    }

    /// Types a prompt into a live run's terminal (0054): the text, then the kind's submit sequence. The text is refused
    /// over the size limit or with a NUL. Unless `force` is set, the run must be ready (see [`prompt::ready`]). The
    /// receipt counts the bytes written; it never says the agent read them.
    pub fn prompt(
        &self,
        selector: &str,
        text: &str,
        force: bool,
    ) -> Result<PromptReceipt, AgentError> {
        self.send_prompt(selector, text, force, true, &[], None)
    }

    /// `agent.prompt` with files of the session's workspace (decision 0172). Each file is named in the text: a terminal run
    /// types a mention for it, and a chat run sends the same mention in its message. The names are checked here, against
    /// the workspace of the session, and again when a queued prompt is typed.
    pub fn prompt_with_attachments(
        &self,
        selector: &str,
        text: &str,
        force: bool,
        attachments: &[String],
    ) -> Result<PromptReceipt, AgentError> {
        self.send_prompt(selector, text, force, true, attachments, None)
    }

    /// `agent.prompt` with workspace file attachments and optional referential `reply_to` metadata.
    pub fn prompt_with_reply(
        &self,
        selector: &str,
        text: &str,
        force: bool,
        attachments: &[String],
        reply_to: Option<&massorca_protocol::methods::chat::ChatReplyRef>,
    ) -> Result<PromptReceipt, AgentError> {
        self.prompt_with_wire_and_reply(selector, text, None, force, attachments, reply_to)
    }

    /// `agent.prompt` storing clean `display_text` in the journal/title hook while sending optional `wire_text` to
    /// the agent CLI.
    pub fn prompt_with_wire_and_reply(
        &self,
        selector: &str,
        display_text: &str,
        wire_text: Option<&str>,
        force: bool,
        attachments: &[String],
        reply_to: Option<&massorca_protocol::methods::chat::ChatReplyRef>,
    ) -> Result<PromptReceipt, AgentError> {
        self.prompt_with_wire_reply_and_annotations(
            selector,
            display_text,
            wire_text,
            force,
            attachments,
            reply_to,
            &[],
        )
    }

    /// [`Self::prompt_with_wire_and_reply`] with structured browser annotation comments persisted on `UserMessage`.
    #[expect(
        clippy::too_many_arguments,
        reason = "carries separate display_text and optional wire_text alongside prompt metadata"
    )]
    pub fn prompt_with_wire_reply_and_annotations(
        &self,
        selector: &str,
        display_text: &str,
        wire_text: Option<&str>,
        force: bool,
        attachments: &[String],
        reply_to: Option<&massorca_protocol::methods::chat::ChatReplyRef>,
        annotations: &[massorca_protocol::methods::chat::ChatAnnotationComment],
    ) -> Result<PromptReceipt, AgentError> {
        self.send_prompt_with_wire(
            selector,
            display_text,
            wire_text,
            force,
            true,
            attachments,
            reply_to,
            annotations,
        )
    }

    /// The files a prompt names, resolved inside the workspace `workspace_id` and checked for the kind of run it goes to: a
    /// terminal run takes no images (decision 0172).
    pub(crate) fn attachments_in(
        &self,
        workspace_id: &str,
        names: &[String],
        chat: bool,
    ) -> Result<Vec<Attachment>, AgentError> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let workspace = self.inner.config.workspaces.show_workspace(workspace_id)?;
        let files = attachments::resolve(Path::new(&workspace.path), names)?;
        if !chat {
            attachments::refuse_images(&files, attachments::TERMINAL_IMAGE_REFUSAL)?;
        }
        Ok(files)
    }

    /// Types a system prompt, such as a teammate's message (decision 0129). Unlike [`Agents::prompt`] it does not lift
    /// the session's queue pauses and is not announced as the person's prompt.
    pub fn system_prompt(
        &self,
        selector: &str,
        text: &str,
        force: bool,
    ) -> Result<PromptReceipt, AgentError> {
        self.send_prompt(selector, text, force, false, &[], None)
    }

    /// The typing [`Agents::prompt`] does. `lift_queue_pauses` says the person sent it, which lifts the session's queue
    /// pauses; a system prompt, such as a bring-back's, does not (decision 0084, D5).
    pub(crate) fn send_prompt(
        &self,
        selector: &str,
        text: &str,
        force: bool,
        lift_queue_pauses: bool,
        attachments: &[String],
        reply_to: Option<&massorca_protocol::methods::chat::ChatReplyRef>,
    ) -> Result<PromptReceipt, AgentError> {
        self.send_prompt_with_wire(
            selector,
            text,
            None,
            force,
            lift_queue_pauses,
            attachments,
            reply_to,
            &[],
        )
    }

    /// [`Self::send_prompt`] with optional `wire_text` sent to the CLI while keeping `display_text` in the journal and
    /// prompt listener.
    #[expect(
        clippy::too_many_arguments,
        reason = "carries separate display_text and optional wire_text alongside prompt delivery flags"
    )]
    pub(crate) fn send_prompt_with_wire(
        &self,
        selector: &str,
        display_text: &str,
        wire_text: Option<&str>,
        force: bool,
        lift_queue_pauses: bool,
        attachments: &[String],
        reply_to: Option<&massorca_protocol::methods::chat::ChatReplyRef>,
        annotations: &[massorca_protocol::methods::chat::ChatAnnotationComment],
    ) -> Result<PromptReceipt, AgentError> {
        launch::check_prompt(display_text)?;
        if let Some(wire) = wire_text {
            launch::check_prompt(wire)?;
        }
        if let Err(error) =
            massorca_protocol::methods::chat::ChatAnnotationComment::validate_annotations(
                annotations,
            )
        {
            return Err(AgentError::new(codes::REQUEST_INVALID_PARAMS, error));
        }
        let row = self.resolve(selector)?;
        let receipt = self.type_prompt(
            &row,
            display_text,
            wire_text,
            force,
            lift_queue_pauses,
            attachments,
            reply_to,
            annotations,
        )?;
        // Only the person's prompts are announced, and always with clean `display_text` (decision 0118).
        if lift_queue_pauses {
            self.announce_prompt(&row.id, display_text);
        }
        Ok(receipt)
    }

    /// Types `display_text` (or `wire_text` when given) into the session `row` names, a terminal or a chat, as
    /// [`Agents::send_prompt_with_wire`] does, with the workspace files `attachments` names.
    #[expect(
        clippy::too_many_arguments,
        reason = "carries separate display_text and optional wire_text alongside prompt delivery flags"
    )]
    fn type_prompt(
        &self,
        row: &AgentSessionRow,
        display_text: &str,
        wire_text: Option<&str>,
        force: bool,
        lift_queue_pauses: bool,
        attachments: &[String],
        reply_to: Option<&massorca_protocol::methods::chat::ChatReplyRef>,
        annotations: &[massorca_protocol::methods::chat::ChatAnnotationComment],
    ) -> Result<PromptReceipt, AgentError> {
        let chat = self.run_type_of(&row.id)? == RunType::Chat;
        let files = self.attachments_in(&row.workspace_id, attachments, chat)?;
        // A chat session takes a stream-json message instead of typing (decision 0101, D7). A chat parent waits for its
        // writing child as a terminal one does (decision 0170).
        if chat {
            if !force && let Some(child) = self.writing_child(&lock(&self.inner.status), row) {
                return Err(child_writing(&row.id, &child));
            }
            return self.chat_prompt(
                row,
                display_text,
                wire_text,
                &files,
                force,
                lift_queue_pauses,
                reply_to,
                annotations,
            );
        }
        // The readiness check and the copy of the input rules happen under the status lock. The write does not: it can
        // wait for the agent to read, and the agent's own hook reports need the lock to return.
        let (session_id, terminal, bytes) = {
            let mut live = lock(&self.inner.status);
            let row = self.reload(&row.id)?;
            let session = self.view_with(&mut live, row)?;
            // A bring-back merging into the workspace holds it until the merge ends (0055); `force` does not override
            // this, because a prompt could make the agent write into the worktree while git merges into it.
            self.refuse_while_merging(&session.workspace_id)?;
            // A parent waits while its writing child works in its workspace (decision 0170); force types anyway.
            if !force && let Some(child) = self.writing_child(&live, &self.reload(&session.id)?) {
                return Err(child_writing(&session.id, &child));
            }
            let Some(run) = live.get_mut(&session.id) else {
                return Err(not_live(&session.id));
            };
            let state = session.activity.as_ref().map(|activity| activity.state);
            if let Some(refusal) = input_refusal(run, &session.id, state, force) {
                return Err(refusal);
            }
            let typed = attachments::with_mentions(
                wire_text.unwrap_or(display_text),
                run.prompt.mention.as_deref(),
                &files,
            );
            launch::check_prompt(&typed)?;
            let bytes = prompt::input_bytes(&typed, run.prompt.paste, &run.prompt.submit);
            let Some(terminal) = session.terminal_id.clone() else {
                return Err(not_live(&session.id));
            };
            // Accepted under the lock, so a second prompt on the same idle sees the flag. A kind with no status mechanism
            // never hears back, so it never sets the flag: it stays always ready (0054).
            run.typed_since_report = run.prompt.has_status;
            run.finished = false;
            (session.id.clone(), terminal, bytes)
        };
        self.inner
            .config
            .terminals
            .input(&terminal, &bytes)
            .map_err(|error| match error {
                TerminalError::Exited | TerminalError::NotFound => not_live(&session_id),
                other => AgentError::from(other),
            })?;
        // An accepted prompt from the person lifts the session's queue pauses (decision 0084, D5).
        if lift_queue_pauses {
            self.lift_pauses(&session_id);
        }
        if self.should_dispatch_prompt_hook(&session_id) {
            let payload = serde_json::json!({ "prompt_bytes": bytes.len() }).to_string();
            self.dispatch_session_hook(
                &session_id,
                ExtensionHookEvent::PromptSubmit,
                Some(&payload),
            );
        }
        Ok(PromptReceipt {
            receipt: ReceiptKind::HandedToTerminal,
            bytes: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        })
    }

    /// Switches a session's permission mode (decision 0083). When the session's run is live and the mode declares a live
    /// switch, the switch is typed into the run's terminal and the mode is recorded as chosen but unconfirmed: nothing
    /// confirms the agent took it (`ModeApplied::Live`). Otherwise the mode waits as `pending_permission_mode` for the next
    /// resume, and the running mode is left as it is (`ModeApplied::NextResume`); a pending bypass mode is used only by a
    /// resume that names it. A live switch waits for the run to be ready, as a prompt does (`agent.busy`). A mode a resume
    /// could not apply is refused with `agent.mode_unavailable`, a session its kind cannot resume with
    /// `agent.resume_unavailable`, and an unknown mode with `agent.mode_unknown`.
    ///
    /// A kind with no status mechanism cannot say when its agent is between prompts, so a live switch into it needs
    /// `force` (R8); without it the call is refused with `agent.mode_unavailable`. While the switch is typed the run is
    /// marked as switching, and every other prompt or switch is refused with `agent.busy` (R7).
    pub fn set_mode(
        &self,
        selector: &str,
        mode: &str,
        force: bool,
    ) -> Result<AgentModeSet, AgentError> {
        let row = self.resolve(selector)?;
        let starts_as_admin = self
            .store()
            .agent_session_starts_as_admin(&row.id)?
            .unwrap_or(false);
        let grant = if starts_as_admin {
            SecretGrant::Provide
        } else {
            SecretGrant::Withhold("mode relaunch preserves original secret grant")
        };
        self.set_mode_with_grant(&row.id, mode, force, grant)
    }

    /// Switches a session's permission mode with an explicit `SecretGrant` for clean chat relaunch when
    /// switching into a mode that requires a relaunch with `--resume`.
    pub fn set_mode_with_grant(
        &self,
        selector: &str,
        mode: &str,
        force: bool,
        grant: SecretGrant,
    ) -> Result<AgentModeSet, AgentError> {
        let row = self.resolve(selector)?;
        let decl = self.declared_kind(&row.kind)?;
        let declared = modes::declared(&decl, mode)?;
        if row.read_only && !modes::is_read_only_mode(&decl.id, mode, Some(&decl)) {
            return Err(AgentError::new(
                codes::AGENT_MODE_UNAVAILABLE,
                format!(
                    "read-only session {} cannot switch to writing mode {mode}",
                    row.id
                ),
            ));
        }
        if self.run_type_of(&row.id)? == RunType::Chat {
            match self.set_chat_mode(&row.id, declared, row.mode.clone())? {
                Some(chat::ChatModeSwitch::Sent) => {
                    let switched = RunMode {
                        permission_mode: Some(mode.to_owned()),
                        source: Some(modes::SOURCE_CHOSEN.to_owned()),
                        confirmed: false,
                    };
                    self.store().set_agent_session_mode(&row.id, &switched)?;
                    let mut live = lock(&self.inner.status);
                    let session = self.view_with(&mut live, self.reload(&row.id)?)?;
                    drop(live);
                    self.notify(Change::Updated(Box::new(session.clone())));
                    return Ok(AgentModeSet {
                        applied: ModeApplied::Live,
                        session,
                    });
                }
                Some(chat::ChatModeSwitch::NeedsRelaunch)
                    if row.agent_ref.is_some()
                        && decl.resumable()
                        && !self.chat_is_busy(&row.id) =>
                {
                    self.prepare_chat_resume(&row.id);
                    self.stop_chat_run(&row.id, false);
                    let session = self.resume_at(&row.id, Some(mode), grant, None, None)?;
                    return Ok(AgentModeSet {
                        applied: ModeApplied::Live,
                        session,
                    });
                }
                _ => {}
            }
        }
        let live_text = declared
            .live_switch
            .as_ref()
            .map(|switch| switch.text.clone());
        // Typed now, or left to a watch that types it once the run's readiness marker shows on its visible screen
        // (decision 0083, amended): a kind without an idle state never gets a switch typed into a run that may be busy.
        let (typed, watched) = {
            let mut live = lock(&self.inner.status);
            let row = self.reload(&row.id)?;
            let session = self.view_with(&mut live, row)?;
            let switchable = live.contains_key(&session.id) && session.terminal_id.is_some();
            match (switchable, live_text) {
                (true, Some(text)) => {
                    let terminal = session.terminal_id.clone().unwrap_or_default();
                    let Some(run) = live.get_mut(&session.id) else {
                        return Err(not_live(&session.id));
                    };
                    let state = session.activity.as_ref().map(|activity| activity.state);
                    if let Some(refusal) = input_refusal(run, &session.id, state, false) {
                        return Err(refusal);
                    }
                    if let Some(ready) = modes::watched_switch(&decl, declared)
                        && !run.prompt.has_status
                    {
                        run.switching = true;
                        (None, Some((terminal, ready, run.prompt.submit.clone())))
                    } else {
                        if !run.prompt.has_status && !force {
                            return Err(AgentError::new(
                                codes::AGENT_MODE_UNAVAILABLE,
                                format!(
                                    "kind {} reports no activity, so MassOrca cannot tell whether session {} is in the middle of a prompt, and typing {mode}'s switch now could land inside it; switch with force (agent mode --force) once you know the agent is waiting for input",
                                    decl.id, session.id
                                ),
                            ));
                        }
                        run.switching = true;
                        // A mode switch starts no turn, so no report answers it: it leaves the typed-since-report flag
                        // alone, or the next prompt would wait for a report that never comes.
                        let bytes =
                            prompt::input_bytes(&text, PasteMode::Plain, &run.prompt.submit);
                        (Some((terminal, bytes)), None)
                    }
                }
                _ => {
                    modes::applies_at_resume(&decl, declared)?;
                    if !decl.resumable() {
                        return Err(resume_unavailable(
                            &session.id,
                            &format!(
                                "kind {} cannot resume it and has no live switch to mode {mode} for this run",
                                decl.id
                            ),
                        ));
                    }
                    self.store()
                        .set_agent_session_pending_mode(&session.id, Some(mode))?;
                    let session = self.view_with(&mut live, self.reload(&session.id)?)?;
                    self.notify(Change::Updated(Box::new(session.clone())));
                    return Ok(AgentModeSet {
                        applied: ModeApplied::NextResume,
                        session,
                    });
                }
            }
        };
        // Typed outside the status lock, as a prompt is: the write can wait for the agent to read. The run stays marked as
        // switching until the write is done, whatever its outcome.
        let written =
            typed.map(|(terminal, bytes)| self.inner.config.terminals.input(&terminal, &bytes));
        match watched {
            // The watch ends the run's switching mark and drains its queue itself, once the command is typed or stopped.
            Some((terminal, ready, submit)) => {
                self.spawn_ready_switch(&row.id, &terminal, mode.to_owned(), ready, submit);
            }
            None => {
                self.end_switching(&row.id);
                // The switch is typed and the agent is as ready as it was: the queue may go on (decision 0084, D3).
                self.drain_queue(&row.id);
            }
        }
        let mut live = lock(&self.inner.status);
        if let Some(Err(error)) = written {
            return Err(match error {
                TerminalError::Exited | TerminalError::NotFound => not_live(&row.id),
                other => AgentError::from(other),
            });
        }
        let switched = RunMode {
            permission_mode: Some(mode.to_owned()),
            source: Some(modes::SOURCE_CHOSEN.to_owned()),
            confirmed: false,
        };
        self.store().set_agent_session_mode(&row.id, &switched)?;
        let session = self.view_with(&mut live, self.reload(&row.id)?)?;
        self.notify(Change::Updated(Box::new(session.clone())));
        Ok(AgentModeSet {
            applied: ModeApplied::Live,
            session,
        })
    }

    /// Changes a session's model, effort or fast mode (decision 0171). A model or fast mode the kind declares a live command
    /// for is typed into a live run once the agent is ready; every other change, and every change to a session whose run is
    /// not live, waits for the session's next resume. The values are checked before anything is typed or stored.
    pub fn set_options(
        &self,
        request: &AgentSetOptionsParams,
    ) -> Result<AgentOptionsSet, AgentError> {
        let row = self.resolve(&request.session)?;
        let decl = self.declared_kind(&row.kind)?;
        let run_dir = paths::run_dir(self.profile_dir(), &row.id);
        // Planned under the status lock, where the run's liveness and recorded fast mode are read, so two calls never plan
        // the same toggle. The text is typed outside the lock, as a prompt is, because the write can wait for the agent.
        let mut live = lock(&self.inner.status);
        let row = self.reload(&row.id)?;
        let session = self.view_with(&mut live, row)?;
        let running = live.contains_key(&session.id) && session.terminal_id.is_some();
        let recorded_fast = fast_mode::of_run(&run_dir).is_some();
        let chosen = self.chosen_of(&session.id)?;
        let started = self.started_of(&session.id);
        let plan = session_options::plan(
            &decl,
            &session.id,
            request,
            &started,
            &chosen,
            running,
            recorded_fast,
        )?;
        let typing = if plan.typed.is_empty() {
            None
        } else {
            let terminal = session.terminal_id.clone().unwrap_or_default();
            let Some(run) = live.get_mut(&session.id) else {
                return Err(not_live(&session.id));
            };
            let state = session.activity.as_ref().map(|activity| activity.state);
            if let Some(refusal) = input_refusal(run, &session.id, state, false) {
                return Err(refusal);
            }
            run.switching = true;
            let bytes: Vec<Vec<u8>> = plan
                .typed
                .iter()
                .map(|text| prompt::input_bytes(text, PasteMode::Plain, &run.prompt.submit))
                .collect();
            Some((terminal, bytes))
        };
        drop(live);
        if let Some((terminal, bytes)) = typing {
            // The commands are typed in turn. The run stays marked as switching until the writes are done, whatever their
            // outcome, and the queue may go on after them (decision 0084, D3).
            let written: Result<(), TerminalError> = bytes
                .iter()
                .try_for_each(|bytes| self.inner.config.terminals.input(&terminal, bytes));
            if written.is_ok() {
                // Recorded before the run is free again, so the next call and the queue see what was typed.
                if let Some(on) = plan.fast_typed {
                    fast_mode::record(&run_dir, on);
                }
                self.note_typed(&session.id, &plan, request);
            }
            self.end_switching(&session.id);
            self.drain_queue(&session.id);
            if let Err(error) = written {
                return Err(match error {
                    TerminalError::Exited | TerminalError::NotFound => not_live(&session.id),
                    other => AgentError::from(other),
                });
            }
        }
        let changed = plan.applied != OptionsApplied::default();
        {
            // One read and one write under the lock, so what another call stored meanwhile survives (decision 0171): the
            // requested fields are written to the stored columns, and the fast mode is kept in memory.
            let mut chosen_fast = lock(&self.inner.chosen_fast);
            let origin = self
                .store()
                .agent_session_origin(&session.id)?
                .unwrap_or_default();
            let current = ChosenOptions {
                model: origin.model,
                effort: origin.effort,
                fast: chosen_fast.get(&session.id).copied(),
            };
            let merged = session_options::merged(current, request, &plan.chosen);
            self.store().set_agent_session_options(
                &session.id,
                merged.model.as_deref(),
                merged.effort.as_deref(),
            )?;
            match merged.fast {
                Some(on) => chosen_fast.insert(session.id.clone(), on),
                None => chosen_fast.remove(&session.id),
            };
        }
        let mut live = lock(&self.inner.status);
        let session = self.view_with(&mut live, self.reload(&session.id)?)?;
        if changed {
            self.notify(Change::Updated(Box::new(session.clone())));
        }
        Ok(AgentOptionsSet {
            applied: plan.applied,
            session,
        })
    }

    /// Records what a live change typed (decision 0171): its settle window, and the options the run now runs with.
    fn note_typed(&self, id: &str, plan: &session_options::Plan, request: &AgentSetOptionsParams) {
        self.settle_after_typed(id);
        let mut started = lock(&self.inner.started);
        let entry = started.entry(id.to_owned()).or_default();
        if plan.applied.model == Some(OptionApplied::Live) {
            entry.model = request.model.clone();
        }
        if let Some(on) = plan.fast_typed {
            entry.fast = Some(on);
        }
    }

    /// Starts the settle window of a typed live command (decision 0171): until it ends, non-forced prompts, live changes and
    /// the queue wait. A timer ends the window when no report does, and then drains the queue it held.
    fn settle_after_typed(&self, id: &str) {
        let until = Instant::now() + TYPED_COMMAND_SETTLE;
        if let Some(run) = lock(&self.inner.status).get_mut(id) {
            run.settle_until = Some(until);
        }
        let weak = Arc::downgrade(&self.inner);
        let id = id.to_owned();
        thread::spawn(move || {
            thread::sleep(until.saturating_duration_since(Instant::now()));
            if let Some(inner) = weak.upgrade() {
                Agents::owner_of(inner).end_settle(&id, until);
            }
        });
    }

    /// Ends the settle window `until`, if no report ended it first, and drains the queue it held (decision 0171).
    fn end_settle(&self, id: &str, until: Instant) {
        let ended = match lock(&self.inner.status).get_mut(id) {
            Some(run) if run.settle_until == Some(until) => {
                run.settle_until = None;
                true
            }
            _ => false,
        };
        if ended {
            self.drain_queue(id);
        }
    }

    /// The options session `id`'s live run started with, as its live changes have moved them (decision 0171).
    fn started_of(&self, id: &str) -> ChosenOptions {
        lock(&self.inner.started)
            .get(id)
            .cloned()
            .unwrap_or_default()
    }

    /// Records the options a run of session `id` started with (decision 0171).
    fn note_started(&self, id: &str, options: ChosenOptions) {
        lock(&self.inner.started).insert(id.to_owned(), options);
    }

    /// What session `id`'s next run keeps (decisions 0168, 0171): the model and effort of its stored columns, and the fast
    /// mode `agent.set_options` chose for it.
    fn chosen_of(&self, id: &str) -> Result<ChosenOptions, AgentError> {
        let origin = self.store().agent_session_origin(id)?.unwrap_or_default();
        Ok(ChosenOptions {
            model: origin.model,
            effort: origin.effort,
            fast: lock(&self.inner.chosen_fast).get(id).copied(),
        })
    }

    /// The first bypass mode (decision 0083) that kind `id` declares and a new run of it can apply: one with launch
    /// arguments, or a live switch on a kind that reports idle. `None` when it declares none, or none a start can apply.
    pub fn startable_bypass_mode(&self, id: &str) -> Option<String> {
        let decl = self.declared_kind(id).ok()?;
        decl.permission_modes
            .iter()
            .find(|mode| mode.bypass && modes::plan(&decl, mode, None).is_ok())
            .map(|mode| mode.id.clone())
    }

    /// The declaration of `id`: declared and valid, whether or not its program is installed now.
    pub fn declared_kind(&self, id: &str) -> Result<KindDecl, AgentError> {
        let catalog = Catalog::load(self.kind_packages(), self.profile_dir());
        let entry = catalog.find(id).ok_or_else(|| {
            AgentError::new(codes::AGENT_KIND_NOT_FOUND, format!("no agent kind {id}"))
        })?;
        entry.valid().cloned().ok_or_else(|| {
            AgentError::new(
                codes::AGENT_NOT_INSTALLED,
                format!("agent kind {id} is invalid: {}", entry.problems.join("; ")),
            )
        })
    }

    /// Types what a run held for its first `idle` (a mode's live switch, then the first prompt) on a thread of its own,
    /// in that order. The write can wait for the agent to read, and the agent waits for the hook report that carried this
    /// `idle` to return, so the report must not wait for the write (0054).
    /// The run's switching mark, if the first idle set one, is cleared once the writes are done, whatever their outcome.
    fn deliver_first_input(
        &self,
        session: &str,
        terminal: &str,
        chunks: Vec<Vec<u8>>,
        switching: bool,
    ) {
        let agents = self.clone();
        let terminal = terminal.to_owned();
        let owner = session.to_owned();
        let spawned = thread::Builder::new()
            .name("agent-first-prompt".to_owned())
            .spawn(move || {
                for bytes in chunks {
                    if let Err(error) = agents.inner.config.terminals.input(&terminal, &bytes) {
                        let error = AgentError::from(error);
                        tracing::warn!(
                            session = %owner,
                            code = error.code,
                            "the first input could not be typed into the run's terminal"
                        );
                        break;
                    }
                }
                if switching {
                    agents.end_switching(&owner);
                    agents.drain_queue(&owner);
                }
            });
        if let Err(error) = spawned {
            tracing::warn!(session = %session, %error, "the first prompt has no thread to be typed on");
            if switching {
                self.end_switching(session);
            }
        }
    }

    /// Starts the watch of a switch that waits for its run's readiness marker (decision 0083, amended), on a thread of its
    /// own: the run is marked as switching until the switch ends, so no other input is typed meanwhile.
    fn spawn_ready_switch(
        &self,
        session: &str,
        terminal: &str,
        mode: String,
        switch: modes::ReadySwitch,
        submit: String,
    ) {
        let agents = self.clone();
        let terminal = terminal.to_owned();
        let owner = session.to_owned();
        let spawned = thread::Builder::new()
            .name("agent-ready-switch".to_owned())
            .spawn(move || {
                let bytes = prompt::input_bytes(&switch.text, PasteMode::Plain, &submit);
                let outcome = mode_ready::switch_when_ready(
                    &mode,
                    &switch,
                    &bytes,
                    mode_ready::TIMING,
                    // The visible rows only: text that scrolled off the screen is never a marker, a dialog or a draft.
                    &mut || agents.inner.config.terminals.visible_text(&terminal).ok(),
                    &mut |bytes| {
                        agents
                            .inner
                            .config
                            .terminals
                            .input(&terminal, bytes)
                            .is_ok()
                    },
                );
                agents.finish_ready_switch(&owner, &mode, outcome);
            });
        if let Err(error) = spawned {
            tracing::warn!(session = %session, %error, "the live switch has no thread to be watched on");
            self.end_switching(session);
        }
    }

    /// Ends a watched switch: a confirmed mode is recorded as confirmed, a stopped one leaves a note on its run.
    fn finish_ready_switch(&self, session: &str, mode: &str, outcome: mode_ready::Outcome) {
        match outcome {
            mode_ready::Outcome::Confirmed => self.confirm_mode(session, mode),
            mode_ready::Outcome::Stopped(note) => {
                tracing::warn!(session = %session, "a live mode switch was not confirmed");
                run_notes::append(&paths::run_dir(self.profile_dir(), session), &note);
            }
            mode_ready::Outcome::Typed | mode_ready::Outcome::Gone => {}
        }
        self.end_switching(session);
        self.drain_queue(session);
    }

    /// Records `mode` as the session's chosen mode, now confirmed by its line on the screen (decision 0083, amended).
    fn confirm_mode(&self, session: &str, mode: &str) {
        let confirmed = RunMode {
            permission_mode: Some(mode.to_owned()),
            source: Some(modes::SOURCE_CHOSEN.to_owned()),
            confirmed: true,
        };
        if let Err(error) = self.store().set_agent_session_mode(session, &confirmed) {
            tracing::warn!(session = %session, %error, "the confirmed mode could not be stored");
            return;
        }
        let mut live = lock(&self.inner.status);
        if let Ok(row) = self.reload(session)
            && let Ok(view) = self.view_with(&mut live, row)
        {
            self.notify(Change::Updated(Box::new(view)));
        }
    }

    /// Clears the run's switching mark (decision 0083, R7).
    fn end_switching(&self, session: &str) {
        if let Some(run) = lock(&self.inner.status).get_mut(session) {
            run.switching = false;
        }
    }

    /// Checks the terminal of every live run once and applies the exits it finds, in order with hook reports. Each
    /// session is checked on its own: one that fails is logged, by its id and error code only, and the sweep goes on.
    /// A first input it drops is noted on its run and sent to watchers with the record (decision 0168).
    pub fn sweep(&self) {
        let mut live = lock(&self.inner.status);
        let dropped = expire_first_prompts(&mut live, Instant::now());
        for id in &dropped {
            tracing::warn!(
                session = %id,
                "the first input was dropped: the agent reported no idle state in time"
            );
            run_notes::append(
                &paths::run_dir(self.profile_dir(), id),
                &first_input_dropped_note(),
            );
        }
        let ids: Vec<String> = live.keys().cloned().collect();
        for id in ids {
            // Only a dropped input's record is read in full: the sweep runs every tick and reads the execution alone.
            let notify = dropped.contains(&id);
            let checked = match self.store().get_agent_session(&id) {
                Ok(Some(row)) => self.view_in(&mut live, row, None, notify).map(|session| {
                    if notify {
                        self.notify(Change::Updated(Box::new(session)));
                    }
                }),
                Ok(None) => {
                    live.remove(&id);
                    Ok(())
                }
                Err(error) => Err(AgentError::from(error)),
            };
            if let Err(error) = checked {
                tracing::warn!(session = %id, code = error.code, "the exit sweep could not check a session");
            }
        }
    }

    /// Sessions newest first, optionally only those of one workspace (a selector).
    pub fn list(&self, workspace: Option<&str>) -> Result<Vec<AgentSession>, AgentError> {
        let workspace_id = match workspace {
            Some(selector) => Some(self.inner.config.workspaces.show_workspace(selector)?.id),
            None => None,
        };
        // One catalog for the whole list: each row's resume state reads its kind from it (decision 0160).
        let catalog = Catalog::load(self.kind_packages(), self.profile_dir());
        self.store()
            .list_agent_sessions(workspace_id.as_deref())?
            .into_iter()
            .map(|row| {
                let mut live = lock(&self.inner.status);
                let row = self.store().get_agent_session(&row.id)?.unwrap_or(row);
                self.view_in(&mut live, row, Some(&catalog), true)
            })
            .collect()
    }

    /// The id of a workspace, by id, name or path.
    pub fn workspace_id(&self, selector: &str) -> Result<String, AgentError> {
        Ok(self.inner.config.workspaces.show_workspace(selector)?.id)
    }

    /// One session, by id or by a unique id prefix of at least [`MIN_SELECTOR_PREFIX`] characters.
    pub fn show(&self, selector: &str) -> Result<AgentSession, AgentError> {
        let row = self.resolve(selector)?;
        self.view(row)
    }

    /// Marks a session's current `waiting` or `done` as seen (inventory STAT-19) and announces the change once, so every
    /// reader clears its marker together. With `saw`, only the activity recorded at that time is marked. Any other
    /// activity, or one already seen, is returned as it is.
    pub fn mark_seen(&self, selector: &str, saw: Option<i64>) -> Result<AgentSession, AgentError> {
        let id = self.resolve(selector)?.id;
        let mut live = lock(&self.inner.status);
        let marked = self.store().mark_agent_session_seen(&id, saw, now_ms())?;
        let row = self.reload(&id)?;
        let session = self.view_with(&mut live, row)?;
        if marked {
            self.notify(Change::Updated(Box::new(session.clone())));
        }
        Ok(session)
    }

    /// Gracefully retires a session that is already idle or done without force-killing it or
    /// overwriting `outcome=success` with `killed`/`interrupted`.
    pub fn retire_idle_session(&self, selector: &str) -> Result<AgentSession, AgentError> {
        let root = self.resolve(selector)?;
        if root.exit.is_some() {
            return self.view(root);
        }
        struct RetireGuard<'a>(&'a Mutex<HashSet<String>>, String);
        impl Drop for RetireGuard<'_> {
            fn drop(&mut self) {
                lock(self.0).remove(&self.1);
            }
        }
        lock(&self.inner.retiring_gracefully).insert(root.id.clone());
        let _guard = RetireGuard(&self.inner.retiring_gracefully, root.id.clone());
        self.stop_run(&root.id, false)?;
        let row = self.reload(&root.id)?;
        self.view(row)
    }

    /// Ends the current run (graceful, or at once with `force`). The record stays, exited with reason `killed`.
    /// The sessions delegated from it end too, the root first (0055): stopping a root stops its whole tree. A session
    /// whose run already ended is left as it is.
    pub fn stop(&self, selector: &str, force: bool) -> Result<AgentSession, AgentError> {
        let root = self.resolve(selector)?;
        for id in self.subtree(&root.id)? {
            self.stop_run(&id, force)?;
        }
        let row = self.reload(&root.id)?;
        self.view(row)
    }

    /// Stops all running descendants first (leaves first), then stops the root session itself.
    pub fn stop_tree_post_order(
        &self,
        selector: &str,
        force: bool,
    ) -> Result<AgentSession, AgentError> {
        let root = self.resolve(selector)?;
        for row in self.store().list_agent_subtree_post_order(&root.id)? {
            self.stop_run(&row.id, force)?;
        }
        let row = self.reload(&root.id)?;
        self.view(row)
    }

    /// Ends the run of one session that has a live run, as [`Agents::stop`] does for each session in its tree.
    fn stop_run(&self, id: &str, force: bool) -> Result<(), AgentError> {
        let row = self.reload(id)?;
        // The person's stop pauses the queue before the run is killed, so a grace-period idle cannot deliver (decision 0084, D5).
        self.pause_queue_stopped(&row.id);
        if row.exit.is_none() && row.terminal_id.is_none() {
            self.stop_chat_run(&row.id, force);
        }
        if row.exit.is_none()
            && let Some(terminal) = &row.terminal_id
        {
            match self.inner.config.terminals.kill(terminal, force) {
                Ok(info) => {
                    if let Some(exit) = info.exit {
                        let mut live = lock(&self.inner.status);
                        let mut row = self.reload(&row.id)?;
                        if row.exit.is_none() {
                            self.record_exit(&mut live, &mut row, terminal, run_exit_of(&exit))?;
                        }
                    }
                }
                Err(TerminalError::NotFound) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    /// Deletes the record of a session and all its descendants (post-order, leaves first) once every
    /// session in the tree has exited, closing their terminals, removing their run directories, and
    /// emitting `Change::Forgotten` per session. Fails with `agent.busy` before deleting anything if
    /// the parent or any descendant is still running.
    pub fn forget(&self, selector: &str) -> Result<AgentSession, AgentError> {
        let id = self.resolve(selector)?.id;
        let mut live = lock(&self.inner.status);
        let rows = self.store().list_agent_subtree_post_order(&id)?;
        if rows.is_empty() {
            return Err(AgentError::new(
                codes::AGENT_NOT_FOUND,
                format!("no agent session {id}"),
            ));
        }
        let mut sessions = Vec::with_capacity(rows.len());
        for row in rows {
            sessions.push(self.view_with(&mut live, row)?);
        }
        if let Some(running) = sessions
            .iter()
            .find(|session| session.execution.state != TerminalState::Exited)
        {
            return Err(AgentError::new(
                codes::AGENT_BUSY,
                format!("session {} is still running; stop it first", running.id),
            ));
        }
        let ids: Vec<String> = sessions.iter().map(|session| session.id.clone()).collect();
        self.store().delete_agent_sessions(&ids)?;
        for session in &sessions {
            live.remove(&session.id);
            lock(&self.inner.chosen_fast).remove(&session.id);
            lock(&self.inner.started).remove(&session.id);
            lock(&self.inner.exit_outputs).remove(&session.id);
            self.forget_chat(&session.id);
            if let Some(terminal) = &session.terminal_id {
                let _ = self
                    .store()
                    .delete_terminal_references_by_terminal(terminal);
            }
        }
        // Closed once the status lock is released: a close can wait for the terminal's kill grace.
        drop(live);
        for session in &sessions {
            if let Some(terminal) = &session.terminal_id {
                let _ = self.inner.config.terminals.close(terminal);
            }
            remove_dir(&paths::run_dir(self.profile_dir(), &session.id));
            self.notify(Change::Forgotten(session.id.clone()));
        }
        Ok(sessions
            .pop()
            .expect("non-empty post-order subtree always ends with root"))
    }

    /// Imports a local external conversation into `workspace_selector` as an exited chat session (decision 0246).
    /// Idempotent per `(workspace_id, imported_from)`: re-importing returns the existing session without duplicating.
    pub fn import_history(
        &self,
        imported: ImportedConversation,
        workspace_selector: &str,
        title_override: Option<&str>,
        grant: SecretGrant,
    ) -> Result<HistoryImportResult, AgentError> {
        let title = match title_override {
            Some(raw) => Some(validate_session_title(raw)?),
            None => imported.title.as_deref().and_then(sanitize_imported_title),
        };
        let workspace = self.started_workspace(workspace_selector)?;
        self.check_caller_scope(Some(&workspace))?;

        let _gate = lock(&self.inner.start_gate);
        if let Some(existing) = self
            .store()
            .find_imported_agent_session(&workspace.id, &imported.id)?
        {
            return Ok(HistoryImportResult {
                session: self.view(existing)?,
                already_imported: true,
                imported_messages: 0,
                complete: true,
            });
        }

        let session_id = new_id();
        let created_at = now_ms();
        let exit_at = imported.updated_at_ms.unwrap_or(created_at);
        let row = AgentSessionRow {
            id: session_id.clone(),
            kind: imported.kind.clone(),
            workspace_id: workspace.id.clone(),
            parent_id: None,
            title,
            read_only: false,
            agent_ref: Some(imported.agent_ref.clone()),
            terminal_id: None,
            request_id: None,
            created_at,
            exit: Some(RunExit {
                code: Some(0),
                signal: None,
                reason: RunExitReason::Exited,
                at: exit_at,
            }),
            activity: None,
            result: None,
            brought_back_at: None,
            holds_secrets: false,
            mode: RunMode::default(),
            pending_permission_mode: None,
            retained: false,
            released_at: None,
            unlisted: false,
            side_question_of: None,
        };
        let starts_as_admin = matches!(grant, SecretGrant::Provide);
        let run_type = if imported.reference_only {
            SessionRunType::Terminal
        } else {
            SessionRunType::Chat
        };
        match self.store().insert_imported_agent_session(
            &row,
            &imported.id,
            run_type,
            starts_as_admin,
        ) {
            Ok(()) => {}
            Err(StoreError::Conflict { .. }) => {
                if let Some(existing) = self
                    .store()
                    .find_imported_agent_session(&workspace.id, &imported.id)?
                {
                    return Ok(HistoryImportResult {
                        session: self.view(existing)?,
                        already_imported: true,
                        imported_messages: 0,
                        complete: true,
                    });
                }
                return Err(AgentError::new(
                    codes::INTERNAL,
                    format!(
                        "conflict importing conversation {} into {}",
                        imported.id, workspace.id
                    ),
                ));
            }
            Err(error) => return Err(error.into()),
        }

        let imported_messages = if imported.reference_only {
            0
        } else {
            let journal_result = (|| -> Result<u64, AgentError> {
                let mut state = JournalState::open(self.store(), &session_id)?;
                let mut writer = JournalWriter::new(self.store(), &session_id, &mut state);
                Ok(writer.record_imported_turns(&imported.turns)?)
            })();
            match journal_result {
                Ok(count) => count,
                Err(error) => {
                    let _ = self.store().delete_agent_session(&session_id);
                    return Err(error);
                }
            }
        };

        if imported.home != "default" && imported.home != "profile" {
            let run_dir = paths::run_dir(self.profile_dir(), &session_id);
            if std::fs::create_dir_all(&run_dir).is_ok() {
                let _ = resume_state::record_run_account(&run_dir, Some(&imported.home));
            }
        }

        let fresh = self.reload(&session_id)?;
        let session = self.view(fresh)?;
        self.notify(Change::Updated(Box::new(session.clone())));
        Ok(HistoryImportResult {
            session,
            already_imported: false,
            imported_messages,
            complete: imported.complete,
        })
    }

    /// Releases an exited session (decision 0090): archives the newest output of its terminal, frees the terminal, clears
    /// its retain and keeps the record, marked released. A live run is refused with `agent.busy`. When the terminal's
    /// output cannot be read, the terminal is kept and the release fails with `agent.archive_failed`. A terminal the
    /// manager no longer has has no output left, so its archive is empty.
    pub fn release(&self, selector: &str) -> Result<AgentSession, AgentError> {
        let id = self.resolve(selector)?.id;
        let mut live = lock(&self.inner.status);
        let row = self.reload(&id)?;
        let current = self.view_with(&mut live, row.clone())?;
        if current.execution.state != TerminalState::Exited {
            return Err(AgentError::new(
                codes::AGENT_BUSY,
                format!("session {} is still running; stop it first", current.id),
            ));
        }
        if row.released_at.is_some() {
            return Ok(current);
        }
        let (text, truncated) = match &row.terminal_id {
            Some(terminal) => match self.inner.config.terminals.text(terminal) {
                Ok(text) if !text.trim().is_empty() => keep_archive_tail(&text, ARCHIVE_MAX_BYTES),
                Ok(_) | Err(TerminalError::NotFound) => lock(&self.inner.exit_outputs)
                    .get(&id)
                    .cloned()
                    .map(|cached| (cached.text, cached.truncated))
                    .unwrap_or_else(|| (String::new(), false)),
                Err(error) => {
                    return Err(AgentError::new(
                        codes::AGENT_ARCHIVE_FAILED,
                        format!(
                            "the output of session {id} could not be archived, so its terminal was kept: {error}"
                        ),
                    ));
                }
            },
            None => lock(&self.inner.exit_outputs)
                .get(&id)
                .cloned()
                .map(|cached| (cached.text, cached.truncated))
                .or_else(|| {
                    self.chat_exit_text(&id)
                        .map(|text| keep_archive_tail(&text, ARCHIVE_MAX_BYTES))
                })
                .unwrap_or_else(|| (String::new(), false)),
        };
        if !self
            .store()
            .release_agent_session(&id, &text, truncated, now_ms())?
        {
            // Nothing was recorded, so the terminal is kept.
            return Err(AgentError::new(
                codes::AGENT_BUSY,
                format!("session {id} has no recorded end yet; stop it first"),
            ));
        }
        let released = self.reload(&id)?;
        let session = self.view_with(&mut live, released)?;
        self.notify(Change::Updated(Box::new(session.clone())));
        // Closed once the status lock is released: a close can wait for the terminal's kill grace.
        drop(live);
        if let Some(terminal) = &row.terminal_id {
            let _ = self.inner.config.terminals.close(terminal);
        }
        Ok(session)
    }

    /// Sets or clears a session's retain (decision 0090). A retained session's exited terminal is kept from eviction: the
    /// terminal is pinned now and every later run's terminal is pinned when it starts. Retaining a released session only
    /// sets the flag, since its terminal is gone.
    pub fn set_retained(&self, selector: &str, retained: bool) -> Result<AgentSession, AgentError> {
        let id = self.resolve(selector)?.id;
        let mut live = lock(&self.inner.status);
        // Pinned before the flag is saved, so a failed pin leaves the session as it was. An archived session keeps its
        // terminal pinned whatever its retain says (decision 0163).
        let archived = self.store().agent_session_archived_at(&id)?.is_some();
        if let Some(terminal) = &self.reload(&id)?.terminal_id {
            match self
                .inner
                .config
                .terminals
                .pin(terminal, retained || archived)
            {
                // A terminal the manager no longer has has nothing left to keep.
                Ok(()) | Err(TerminalError::NotFound) => {}
                Err(error) => return Err(error.into()),
            }
        }
        self.store().set_agent_session_retained(&id, retained)?;
        let row = self.reload(&id)?;
        let session = self.view_with(&mut live, row)?;
        self.notify(Change::Updated(Box::new(session.clone())));
        Ok(session)
    }

    /// A session and its archived output (decision 0090): `None` when the session was not released. The text is not
    /// redacted here; the service applies decision 0071 to it.
    pub fn archived_output(
        &self,
        selector: &str,
    ) -> Result<(AgentSession, Option<ArchivedOutput>), AgentError> {
        let id = self.resolve(selector)?.id;
        let session = self.show(&id)?;
        let output = self
            .store()
            .get_agent_session_archive(&id)?
            .map(|archive| ArchivedOutput {
                text: archive.text,
                truncated: archive.truncated,
            });
        Ok((session, output))
    }

    /// Captures any available stdout/stderr output for `selector` whether released or still un-released.
    /// Prefers the stored archive when released, then the exit-time capture, then live terminal/chat buffers.
    pub fn exit_output(&self, selector: &str) -> Result<Option<ArchivedOutput>, AgentError> {
        let row = self.resolve(selector)?;
        if let Some(archive) = self.store().get_agent_session_archive(&row.id)? {
            return Ok(Some(ArchivedOutput {
                text: archive.text,
                truncated: archive.truncated,
            }));
        }
        if let Some(cached) = lock(&self.inner.exit_outputs).get(&row.id).cloned() {
            return Ok(Some(cached));
        }
        let raw = match &row.terminal_id {
            Some(terminal) => self.inner.config.terminals.text(terminal).ok(),
            None => self.chat_exit_text(&row.id),
        };
        Ok(raw.filter(|text| !text.trim().is_empty()).map(|text| {
            let (text, truncated) = keep_archive_tail(&text, ARCHIVE_MAX_BYTES);
            ArchivedOutput { text, truncated }
        }))
    }

    /// Marks every session whose run was live when the service last stopped as exited with reason `service_stopped`
    /// (0051). Called when no external terminal host exists (`Embedded` backend). Returns how many sessions changed.
    /// A run that was `working` or `waiting` then is `done` with outcome `interrupted` (0052).
    pub fn mark_stale_on_startup(&self) -> Result<u64, AgentError> {
        self.reconcile_on_startup(None)
    }

    /// Reconciles sessions whose run was live when the previous service stopped:
    /// - In `HostProxy` mode (`reattached` is `Some(inventory)`):
    ///   - Terminal runs whose terminal is still live or unverifiable in `inventory` are reattached
    ///     (restoring `LiveRun`, hook token, hook metadata, and started options without marking stale).
    ///   - Terminal runs whose terminal is in `inventory` as `Exited` record that exit.
    ///   - Terminal runs absent from `inventory` record `host_lost` for auto-resume fallback.
    ///   - Chat runs (`terminal_id: None`) are marked `service_stopped`.
    /// - In `Embedded` mode (`reattached` is `None`), all previously live runs are marked `service_stopped`.
    ///
    /// Returns how many sessions were marked exited/stale.
    pub fn reconcile_on_startup(
        &self,
        reattached: Option<&[TerminalInventoryItem]>,
    ) -> Result<u64, AgentError> {
        self.settle_interrupted_starts()?;
        let at = now_ms();
        // A restart pauses every waiting queued prompt, and fails the one being sent (decision 0084, D5).
        self.store().restart_queued_prompts(at)?;
        let catalog = Catalog::load(self.kind_packages(), self.profile_dir());
        let inventory: HashMap<&str, &TerminalInventoryItem> = reattached
            .unwrap_or_default()
            .iter()
            .map(|item| (item.info.id.as_str(), item))
            .collect();
        let mut stale = 0_u64;
        for mut row in self.store().list_agent_sessions(None)? {
            if row.exit.is_some() {
                continue;
            }
            match (reattached, row.terminal_id.clone()) {
                (Some(_), Some(tid)) => match inventory.get(tid.as_str()).copied() {
                    Some(item) if item.info.state != CoreState::Exited => {
                        self.reattach_live_run(&row, &catalog)?;
                    }
                    Some(item) => {
                        let exit = item.info.exit.as_ref().map_or_else(gone, run_exit_of);
                        let mut live = lock(&self.inner.status);
                        self.record_exit(&mut live, &mut row, &tid, exit)?;
                        stale += 1;
                    }
                    None => {
                        remove_hook_token(&paths::run_dir(self.profile_dir(), &row.id));
                        self.mark_interrupted_on_startup(&mut row, &catalog, true, at)?;
                        if self
                            .store()
                            .set_agent_session_exit(&row.id, &tid, &host_lost_at(at))?
                        {
                            stale += 1;
                        }
                    }
                },
                (_, maybe_tid) => {
                    remove_hook_token(&paths::run_dir(self.profile_dir(), &row.id));
                    self.mark_interrupted_on_startup(&mut row, &catalog, maybe_tid.is_some(), at)?;
                    if self.store().mark_agent_run_service_stopped(&row.id, at)? {
                        stale += 1;
                    }
                }
            }
        }
        Ok(stale)
    }

    fn mark_interrupted_on_startup(
        &self,
        row: &mut AgentSessionRow,
        catalog: &Catalog,
        learn_history: bool,
        at: i64,
    ) -> Result<(), AgentError> {
        if learn_history && let Some(decl) = catalog.find(&row.kind).and_then(|entry| entry.valid())
        {
            self.learn_ref_from_history(row, decl, at);
        }
        if let Some(activity) = status::on_exit(row.activity.as_ref(), at) {
            self.store().set_agent_session_status(
                &row.id,
                Some(&activity),
                row.result.as_deref(),
                None,
            )?;
        }
        Ok(())
    }

    fn reattach_live_run(
        &self,
        row: &AgentSessionRow,
        catalog: &Catalog,
    ) -> Result<(), AgentError> {
        let run_dir = paths::run_dir(self.profile_dir(), &row.id);
        let decl = catalog.find(&row.kind).and_then(|entry| entry.valid());
        let token = read_hook_token(&run_dir).unwrap_or_default();
        let rules = decl.map(HookRules::of).unwrap_or_default();
        let prompt = decl
            .map(PromptRules::of)
            .unwrap_or_else(PromptRules::fallback);
        let account = resume_state::read_run_account(&run_dir);
        let finished = row
            .activity
            .as_ref()
            .is_some_and(|activity| activity.state == "done");
        {
            let mut live = lock(&self.inner.status);
            live.insert(
                row.id.clone(),
                LiveRun {
                    token,
                    rules,
                    prompt,
                    pending: None,
                    pending_switch: None,
                    typed_since_report: false,
                    settle_until: None,
                    switching: false,
                    delivering: false,
                    finished,
                    account,
                },
            );
        }
        let workspace_path = self
            .inner
            .config
            .workspaces
            .show_workspace(&row.workspace_id)
            .ok()
            .map(|ws| PathBuf::from(ws.path));
        let may_access_secrets = self
            .store()
            .agent_session_starts_as_admin(&row.id)?
            .unwrap_or(false);
        let (has_vendor_start, has_vendor_prompt) = decl.map_or((false, false), |d| {
            let has_hooks = d.status.mechanism != StatusMechanism::None;
            (
                has_hooks
                    && (d.status.events.contains_key("SessionStart")
                        || d.status.events.contains_key("start")),
                has_hooks
                    && (d.status.events.contains_key("UserPromptSubmit")
                        || d.status.events.contains_key("prompt")),
            )
        });
        self.register_hook_meta(
            &row.id,
            HookRunMeta {
                kind: row.kind.clone(),
                workspace_id: row.workspace_id.clone(),
                workspace_path,
                may_access_secrets,
                is_child: row.parent_id.is_some(),
                chat: false,
                has_vendor_start,
                has_vendor_prompt,
            },
        );
        let origin = self
            .store()
            .agent_session_origin(&row.id)?
            .unwrap_or_default();
        let fast = fast_mode::of_run(&run_dir).is_some();
        self.note_started(
            &row.id,
            ChosenOptions {
                model: origin.model,
                effort: origin.effort,
                fast: Some(fast),
            },
        );
        tracing::info!(
            session = %row.id,
            terminal = row.terminal_id.as_deref().unwrap_or(""),
            holds_secrets = row.holds_secrets,
            "reattached live agent session to terminal host"
        );
        Ok(())
    }

    /// Refuses removing, disabling or updating away package `package_id` while a session of one of its kinds is live
    /// or resumable (an exited run with a recorded end and a known ref), with `agent.busy` naming those sessions. The
    /// extensions remove guard calls it (decision 0062); `agent forget` frees a session.
    pub fn refuse_removing_package(&self, package_id: &str) -> Result<(), AgentError> {
        let kinds: BTreeSet<String> = self
            .kind_packages()
            .kinds()
            .into_iter()
            .filter(|kind| kind.package_id == package_id)
            .map(|kind| kind.kind_id)
            .collect();
        if kinds.is_empty() {
            return Ok(());
        }
        let mut sessions = Vec::new();
        for row in self.store().list_agent_sessions(None)? {
            if !kinds.contains(&row.kind) {
                continue;
            }
            let resumable = row.exit.is_some() && row.agent_ref.is_some();
            let id = row.id.clone();
            let live = self.view(row)?.execution.state != TerminalState::Exited;
            if live || resumable {
                sessions.push(id);
            }
        }
        if sessions.is_empty() {
            return Ok(());
        }
        let names: Vec<&str> = kinds.iter().map(String::as_str).collect();
        let mut error = AgentError::new(
            codes::AGENT_BUSY,
            format!(
                "package {package_id} provides agent kind {}, which sessions {} still use; stop and forget them first",
                names.join(", "),
                sessions.join(", ")
            ),
        );
        error.data = Some(json!({ "package": package_id, "kinds": names, "sessions": sessions }));
        Err(error)
    }

    /// Settles the starts the previous service recorded and never settled (docs/architecture/agents.md, "Crash-safe
    /// start"). A marked run directory with no session row is a start that died before its row existed: its program
    /// ended with that service (0051), so the directory, which may hold the run's hook token and launch files, is
    /// deleted and a retry of the same request starts afresh. A marked directory whose row exists is a start or resume
    /// that died after it was recorded; the row is marked stale like any other, so only the mark is removed.
    fn settle_interrupted_starts(&self) -> Result<(), AgentError> {
        let runs = paths::agents_dir(self.profile_dir()).join("runs");
        let entries = match std::fs::read_dir(&runs) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.join(STARTING_MARK).is_file() {
                continue;
            }
            let Some(id) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if let Some(row) = self.store().get_agent_session(&id)? {
                if let Some(orphan) = read_starting_terminal(&dir)
                    && row.terminal_id.as_deref() != Some(orphan.as_str())
                {
                    let _ = self.inner.config.terminals.close(&orphan);
                }
                clear_starting(&dir);
            } else {
                if let Some(orphan) = read_starting_terminal(&dir) {
                    let _ = self.inner.config.terminals.close(&orphan);
                }
                tracing::warn!(session = %id, "a start the previous service did not finish is cleaned up");
                remove_dir(&dir);
            }
        }
        Ok(())
    }

    /// The declaration and program a start uses: declared, enabled (decision 0059), valid and installed. A delegated
    /// child and a sign-in start through it too.
    pub(crate) fn startable_kind(
        &self,
        id: &str,
    ) -> Result<(crate::KindDecl, PathBuf), AgentError> {
        self.installed_kind(id, true)
    }

    /// [`Agents::startable_kind`], whatever the state of the kind's package: an account's check, its removal and its
    /// sign-out keep working on a disabled kind (decision 0059).
    pub(crate) fn runnable_kind(&self, id: &str) -> Result<(crate::KindDecl, PathBuf), AgentError> {
        self.installed_kind(id, false)
    }

    fn installed_kind(
        &self,
        id: &str,
        gated: bool,
    ) -> Result<(crate::KindDecl, PathBuf), AgentError> {
        self.installed_kind_with(id, gated)
            .map(|(decl, program, _)| (decl, program))
    }

    /// [`Agents::installed_kind`], with the kind's standing launch settings (decision 0174), whose program it resolved.
    fn installed_kind_with(
        &self,
        id: &str,
        gated: bool,
    ) -> Result<(crate::KindDecl, PathBuf, StandingSettings), AgentError> {
        let catalog = Catalog::load(self.kind_packages(), self.profile_dir());
        let entry = catalog.find(id).ok_or_else(|| {
            AgentError::new(codes::AGENT_KIND_NOT_FOUND, format!("no agent kind {id}"))
        })?;
        if gated {
            require_enabled(entry)?;
        }
        let decl = entry.valid().ok_or_else(|| {
            AgentError::new(
                codes::AGENT_NOT_INSTALLED,
                format!("agent kind {id} is invalid: {}", entry.problems.join("; ")),
            )
        })?;
        let settings = self.standing_settings(id)?;
        let program = self.program_for(decl, &settings)?;
        Ok((decl.clone(), program, settings))
    }

    /// Refuses `kind` with `agent.kind_not_enabled` when it is declared by a package that is not enabled (decision
    /// 0059). An undeclared kind passes: the call reports it as its own.
    pub(crate) fn require_enabled_kind(&self, kind: &str) -> Result<(), AgentError> {
        match Catalog::load(self.kind_packages(), self.profile_dir()).find(kind) {
            Some(entry) => require_enabled(entry),
            None => Ok(()),
        }
    }

    /// The live writing session of a workspace, if any.
    /// The instructions a run of `decl` at `depth` gets, combining delegation instructions (while the session
    /// may still delegate) and enabled extension instructions/output styles/subagents, and the note its session
    /// records when its CLI fails the channel's support probe (decision 0161).
    fn composed_instructions(
        &self,
        depth: i64,
        extensions: Option<&AgentLaunchExtensions>,
    ) -> Result<Option<String>, AgentError> {
        let may_delegate = self.may_delegate_at(depth)?;
        let has_ext = extensions.is_some_and(|ext| {
            !ext.instructions.is_empty()
                || !ext.output_styles.is_empty()
                || !ext.subagents.is_empty()
        });
        if !may_delegate && !has_ext {
            return Ok(None);
        }
        let delegation = may_delegate.then_some(DELEGATION_INSTRUCTIONS);
        let (ext_inst, ext_styles, ext_subagents) = match extensions {
            Some(ext) => (
                ext.instructions.as_slice(),
                ext.output_styles.as_slice(),
                ext.subagents.as_slice(),
            ),
            None => (&[][..], &[][..], &[][..]),
        };
        Ok(instructions::compose_instructions(
            delegation,
            ext_inst,
            ext_styles,
            ext_subagents,
        ))
    }

    fn instructions_for(
        &self,
        decl: &KindDecl,
        program: &Path,
        depth: i64,
        extensions: Option<&AgentLaunchExtensions>,
    ) -> Result<(Option<String>, Option<String>), AgentError> {
        if decl.instructions.is_none() {
            return Ok((None, None));
        }
        let may_delegate = self.may_delegate_at(depth)?;
        let has_ext = extensions.is_some_and(|ext| {
            !ext.instructions.is_empty()
                || !ext.output_styles.is_empty()
                || !ext.subagents.is_empty()
        });
        if !may_delegate && !has_ext {
            return Ok((None, None));
        }
        if !instructions::channel_supported(decl, program) {
            let note = may_delegate.then(|| instructions::withheld_note(decl));
            return Ok((None, note));
        }
        Ok((self.composed_instructions(depth, extensions)?, None))
    }

    fn launch_extensions_for(
        &self,
        project_id: &str,
        grant: SecretGrant,
    ) -> Result<Option<AgentLaunchExtensions>, AgentError> {
        let Some(runtime) = self.inner.extension_runtime.get() else {
            return Ok(None);
        };
        runtime.launch_extensions(project_id, grant).map(Some)
    }

    fn register_hook_meta(&self, session_id: &str, meta: HookRunMeta) {
        lock(&self.inner.hook_meta).insert(session_id.to_owned(), meta);
    }

    fn take_hook_meta(&self, session_id: &str) -> Option<HookRunMeta> {
        lock(&self.inner.hook_meta).remove(session_id)
    }

    pub(super) fn should_dispatch_prompt_hook(&self, session_id: &str) -> bool {
        lock(&self.inner.hook_meta)
            .get(session_id)
            .is_some_and(|meta| meta.chat || !meta.has_vendor_prompt)
    }

    pub(super) fn dispatch_session_hook(
        &self,
        session_id: &str,
        event: ExtensionHookEvent,
        payload: Option<&str>,
    ) {
        let Some(runtime) = self.inner.extension_runtime.get().cloned() else {
            return;
        };
        let meta = lock(&self.inner.hook_meta).get(session_id).cloned();
        let Some(context) = self.build_hook_context(session_id, event, payload, meta) else {
            return;
        };
        runtime.dispatch_hook(&context);
    }

    fn dispatch_exit_hooks_later(
        &self,
        session_id: &str,
        meta: Option<HookRunMeta>,
        told: bool,
        is_child: bool,
    ) {
        if told {
            return;
        }
        let Some(runtime) = self.inner.extension_runtime.get().cloned() else {
            return;
        };
        let Some(stop_ctx) =
            self.build_hook_context(session_id, ExtensionHookEvent::Stop, None, meta.clone())
        else {
            return;
        };
        let subagent_ctx = if is_child {
            self.build_hook_context(session_id, ExtensionHookEvent::SubagentStop, None, meta)
        } else {
            None
        };
        let _ = thread::Builder::new()
            .name("agent-ext-hook".to_owned())
            .spawn(move || {
                runtime.dispatch_hook(&stop_ctx);
                if let Some(subagent_ctx) = subagent_ctx {
                    runtime.dispatch_hook(&subagent_ctx);
                }
            });
    }

    fn build_hook_context(
        &self,
        session_id: &str,
        event: ExtensionHookEvent,
        payload: Option<&str>,
        meta: Option<HookRunMeta>,
    ) -> Option<HookContext> {
        let (kind, workspace_id, workspace_path, may_access_secrets) = match meta {
            Some(meta) => (
                meta.kind,
                meta.workspace_id,
                meta.workspace_path,
                meta.may_access_secrets,
            ),
            None => {
                let row = self.store().get_agent_session(session_id).ok().flatten()?;
                let workspace_path = self
                    .inner
                    .config
                    .workspaces
                    .show_workspace(&row.workspace_id)
                    .ok()
                    .map(|ws| PathBuf::from(ws.path));
                (row.kind, row.workspace_id, workspace_path, false)
            }
        };
        let bounded =
            payload.map(|text| bound_text(text, crate::extensions::MAX_HOOK_CONTEXT_PAYLOAD_BYTES));
        let tool_name = extract_hook_target(event, &kind, bounded.as_deref());
        Some(HookContext {
            event,
            session_id: session_id.to_owned(),
            kind,
            workspace_id,
            workspace_path,
            tool_name,
            payload: bounded,
            may_access_secrets,
        })
    }

    /// A session whose run writes in the workspace now, outside the delegation tree rooted at `group` when one is given
    /// (decision 0170).
    fn live_writer(
        &self,
        workspace_id: &str,
        group: Option<&str>,
    ) -> Result<Option<String>, AgentError> {
        for row in self.store().list_agent_sessions(Some(workspace_id))? {
            if row.read_only {
                continue;
            }
            if let Some(root) = group
                && self.tree_root_of(&row)? == root
            {
                continue;
            }
            let session = self.view(row)?;
            if session.execution.state != TerminalState::Exited {
                return Ok(Some(session.id));
            }
        }
        Ok(None)
    }

    fn resolve(&self, selector: &str) -> Result<AgentSessionRow, AgentError> {
        if let Some(row) = self.store().get_agent_session(selector)? {
            return Ok(row);
        }
        if selector.len() >= MIN_SELECTOR_PREFIX {
            let mut rows = self.store().find_agent_sessions_by_prefix(selector, 2)?;
            match rows.len() {
                1 => return Ok(rows.remove(0)),
                0 => {}
                _ => {
                    return Err(AgentError::new(
                        codes::SELECTOR_AMBIGUOUS,
                        format!("{selector} is the start of more than one session id"),
                    ));
                }
            }
        }
        Err(AgentError::new(
            codes::AGENT_NOT_FOUND,
            format!("no agent session {selector}"),
        ))
    }

    fn reload(&self, id: &str) -> Result<AgentSessionRow, AgentError> {
        self.store().get_agent_session(id)?.ok_or_else(|| {
            AgentError::new(codes::AGENT_NOT_FOUND, format!("no agent session {id}"))
        })
    }

    /// The record of a row read before the status lock: the row is read again under the lock, so a change applied
    /// in between is neither lost nor overwritten.
    /// The fast mode of a session's current or last run (decision 0165).
    fn fast_of(&self, session: &str) -> Option<SessionFast> {
        fast_mode::of_run(&paths::run_dir(self.profile_dir(), session))
    }

    fn view(&self, row: AgentSessionRow) -> Result<AgentSession, AgentError> {
        let mut live = lock(&self.inner.status);
        let row = self.store().get_agent_session(&row.id)?.unwrap_or(row);
        self.view_with(&mut live, row)
    }

    /// The record of a row, with execution read from its terminal now. An end the terminal reports, or a terminal
    /// that is gone without one, is applied as a status change, so it survives the terminal.
    fn view_with(
        &self,
        live: &mut LiveRuns,
        row: AgentSessionRow,
    ) -> Result<AgentSession, AgentError> {
        self.view_in(live, row, None, true)
    }

    /// [`Self::view_with`], reading the kind from `catalog` when the caller loaded one. `full` also reads what a caller
    /// shows beside the record: the start options, lineage, branch and preview, and the notes of the run (decision 0168).
    /// The exit sweep passes `false` on every tick and reads the execution alone.
    fn view_in(
        &self,
        live: &mut LiveRuns,
        mut row: AgentSessionRow,
        catalog: Option<&Catalog>,
        full: bool,
    ) -> Result<AgentSession, AgentError> {
        let run = self.run_of(&row)?;
        let execution = self.execution_in(live, &mut row, run)?;
        let resume = self.resume_of(&row, execution.state == TerminalState::Exited, catalog);
        let placement = self.delegation_view(&row);
        // The archived flag and the folder writers are read for the views a caller sees; the sweep reads the execution alone.
        let archived = full && self.store().agent_session_archived_at(&row.id)?.is_some();
        let fast = self.fast_of(&row.id);
        let shared_folder_with = if !full || execution.state == TerminalState::Exited {
            Vec::new()
        } else {
            self.shared_folder_with(live, &row)?
        };
        let mut session = record(row, execution, resume, placement, run, archived, fast);
        session.shared_folder_with = shared_folder_with;
        let dialect = run == RunType::Chat
            && self
                .chat_run(&session.id)
                .is_some_and(|chat| chat.is_live() && chat.live_input);
        session.live_input = live_input_of(
            run,
            session.execution.state,
            session.activity.as_ref().map(|activity| activity.state),
            dialect,
        );
        if full {
            let run_dir = paths::run_dir(self.profile_dir(), &session.id);
            session.notes.extend(run_notes::read(&run_dir));
            let details = self.store().agent_session_details(&session.id)?;
            with_details(&mut session, details.unwrap_or_default());
        }
        Ok(session)
    }

    /// The run a row is: a terminal run, or a chat. Only a session without a terminal can be a chat; the store says
    /// which (decision 0101).
    fn run_of(&self, row: &AgentSessionRow) -> Result<RunType, AgentError> {
        match &row.terminal_id {
            Some(_) => Ok(RunType::Terminal),
            None => self.run_type_of(&row.id),
        }
    }

    /// The execution of a row's run, read now. An end the terminal reports is applied to `row` as in [`Self::view_with`].
    /// It never reads the session's own view, so it can be called for a sibling session without recursion.
    fn execution_in(
        &self,
        live: &mut LiveRuns,
        row: &mut AgentSessionRow,
        run: RunType,
    ) -> Result<Execution, AgentError> {
        let execution = match (&row.exit, &row.terminal_id) {
            (Some(exit), _) => {
                live.remove(&row.id);
                exited(exit)
            }
            (None, None) if run == RunType::Chat => self.chat_execution(live, row)?,
            (None, None) => Execution {
                state: TerminalState::Exited,
                exit: None,
            },
            (None, Some(terminal)) => {
                let terminal = terminal.clone();
                match self.inner.config.terminals.get(&terminal) {
                    Ok(info) => match info.state {
                        CoreState::Live => running(TerminalState::Live),
                        CoreState::Unverifiable => running(TerminalState::Unverifiable),
                        CoreState::Exited => {
                            let exit = info.exit.as_ref().map_or_else(gone, run_exit_of);
                            self.record_exit(live, row, &terminal, exit)?
                        }
                    },
                    Err(TerminalError::NotFound) => {
                        let exit = if self.inner.config.terminals.is_host_proxy()
                            && !self.inner.config.terminals.has_live_host()
                        {
                            host_lost()
                        } else {
                            gone()
                        };
                        self.record_exit(live, row, &terminal, exit)?
                    }
                    Err(TerminalError::Io(_)) if self.inner.config.terminals.is_host_proxy() => {
                        self.record_exit(live, row, &terminal, host_lost())?
                    }
                    Err(error) => return Err(error.into()),
                }
            }
        };
        Ok(execution)
    }

    /// The other live writing sessions of the folder workspace a live writing session `row` writes in, in the store's
    /// order (decision 0169). Empty for a read-only session and for a workspace that is not a folder, since a worktree
    /// keeps one writer.
    fn shared_folder_with(
        &self,
        live: &mut LiveRuns,
        row: &AgentSessionRow,
    ) -> Result<Vec<String>, AgentError> {
        if row.read_only {
            return Ok(Vec::new());
        }
        let mut others = Vec::new();
        for mut other in self.store().list_agent_sessions(Some(&row.workspace_id))? {
            if other.id == row.id || other.read_only {
                continue;
            }
            let run = self.run_of(&other)?;
            if self.execution_in(live, &mut other, run)?.state != TerminalState::Exited {
                others.push(other.id);
            }
        }
        // The kind is read only when another writer exists, so a session alone in its workspace costs no more.
        if others.is_empty() {
            return Ok(others);
        }
        let folder = self
            .store()
            .get_workspace(&row.workspace_id)?
            .is_some_and(|workspace| workspace.kind == massorca_core_store::WorkspaceKind::Folder);
        Ok(if folder { others } else { Vec::new() })
    }

    /// The learned ref of a run, unless it is the ref of the session's fork source: a fork that kept its source's ref would
    /// resume the source's transcript, so the ref is dropped and the fork keeps none (decision 0168).
    fn kept_learned_ref(
        &self,
        row: &AgentSessionRow,
        learned: Option<String>,
    ) -> Result<Option<String>, AgentError> {
        let Some(learned) = learned else {
            return Ok(None);
        };
        let Some(source) = self
            .store()
            .agent_session_origin(&row.id)?
            .and_then(|origin| origin.forked_from)
        else {
            return Ok(Some(learned));
        };
        let source_ref = self
            .store()
            .get_agent_session(&source)?
            .and_then(|source| source.agent_ref);
        if source_ref.as_deref() == Some(learned.as_str()) {
            tracing::warn!(
                session = %row.id,
                "a fork reported its source's agent ref, which is not kept"
            );
            return Ok(None);
        }
        Ok(Some(learned))
    }

    /// The session's resume state (decision 0160), from its kind as declared now: in `catalog`, else a catalog loaded
    /// for this view. The transcript is looked for only once the run has exited, and a found one is kept in memory
    /// until a run starts or exits.
    fn resume_of(
        &self,
        row: &AgentSessionRow,
        exited: bool,
        catalog: Option<&Catalog>,
    ) -> ResumeState {
        let loaded;
        let catalog = match catalog {
            Some(catalog) => catalog,
            None => {
                loaded = Catalog::load(self.kind_packages(), self.profile_dir());
                &loaded
            }
        };
        let decl = match catalog.find(&row.kind) {
            None => Err(format!("kind {} is no longer declared", row.kind)),
            Some(entry) => entry
                .valid()
                .ok_or_else(|| format!("kind {} is invalid", row.kind)),
        };
        resume_state::resume_state(&ResumeInputs {
            decl,
            agent_ref: row.agent_ref.as_deref(),
            exited,
            profile_dir: self.profile_dir(),
            session_id: &row.id,
            vendor_env: self.inner.config.vendor_env.as_ref(),
            found: Some(&self.inner.found_transcripts),
        })
    }

    /// Applies a run's end: the exit, and the interrupted rule (0052), written to the row and announced once. The end is
    /// recorded only while the row still names `terminal`, the terminal the run ran in (decision 0058): a resumed session
    /// has a new terminal, and an earlier run's end must neither land on it nor end its live run.
    fn record_exit(
        &self,
        live: &mut LiveRuns,
        row: &mut AgentSessionRow,
        terminal: &str,
        exit: RunExit,
    ) -> Result<Execution, AgentError> {
        self.record_run_exit(live, row, RunRef::Terminal(terminal), exit)
    }

    /// [`Self::record_exit`] for a run in a terminal or a chat run (decision 0101): the same rules, with the end recorded
    /// only while the row still names that run.
    fn record_run_exit(
        &self,
        live: &mut LiveRuns,
        row: &mut AgentSessionRow,
        run: RunRef<'_>,
        mut exit: RunExit,
    ) -> Result<Execution, AgentError> {
        let retiring = lock(&self.inner.retiring_gracefully).remove(&row.id);
        if retiring {
            exit.reason = RunExitReason::Exited;
        }
        let changed = match run {
            RunRef::Terminal(terminal) => self
                .store()
                .set_agent_session_exit(&row.id, terminal, &exit)?,
            RunRef::Chat(run_id) => self
                .store()
                .set_agent_session_chat_exit(&row.id, run_id, &exit)?,
        };
        let catalog = changed.then(|| Catalog::load(self.kind_packages(), self.profile_dir()));
        // A turn that ended before the exit was told to the parent then (decision 0170).
        let told = live.get(&row.id).is_some_and(|run| run.finished)
            || match run {
                RunRef::Chat(run_id) => self.chat_run(&row.id).is_some_and(|chat| {
                    chat.run_id == run_id && chat.finished.load(std::sync::atomic::Ordering::SeqCst)
                }),
                RunRef::Terminal(_) => false,
            };
        if let Some(catalog) = &catalog {
            self.capture_exit_output(row, run);
            if matches!(run, RunRef::Terminal(_)) {
                remove_hook_token(&paths::run_dir(self.profile_dir(), &row.id));
            }
            let exit_meta = self.take_hook_meta(&row.id);
            live.remove(&row.id);
            self.inner.found_transcripts.clear();
            // The exit rule reads the activity and result as they are now, under the status lock.
            if let Some(fresh) = self.store().get_agent_session(&row.id)? {
                *row = fresh;
            }
            let is_child = exit_meta
                .as_ref()
                .map_or(row.parent_id.is_some(), |meta| meta.is_child);
            self.dispatch_exit_hooks_later(&row.id, exit_meta, told, is_child);
            // A terminal run of a kind that names its conversation in a history file learns its ref as the run ends
            // (decision 0054, amended), so a resume that follows names the conversation the run made.
            if matches!(run, RunRef::Terminal(_))
                && let Some(decl) = catalog.find(&row.kind).and_then(|entry| entry.valid())
            {
                self.learn_ref_from_history(row, decl, exit.at);
            }
            // A resumed run that failed early because its CLI found no conversation leaves the session unable to
            // resume (decision 0160). A resume clears the activity, so one here means the run reported.
            let facts = resume_state::ExitFacts {
                failed: exit.code.is_some_and(|code| code != 0),
                reported: row.activity.is_some(),
            };
            resume_state::classify_exit(
                &paths::run_dir(self.profile_dir(), &row.id),
                catalog.find(&row.kind).and_then(|entry| entry.valid()),
                facts,
                || match run {
                    RunRef::Terminal(terminal) => self.inner.config.terminals.text(terminal).ok(),
                    RunRef::Chat(_) => self.chat_output(&row.id),
                },
            );
            let cut = if retiring {
                None
            } else {
                status::on_exit(row.activity.as_ref(), exit.at)
            };
            if let Some(activity) = &cut {
                self.store().set_agent_session_status(
                    &row.id,
                    Some(activity),
                    row.result.as_deref(),
                    None,
                )?;
                row.activity = cut.clone();
            }
            if !told && row.parent_id.is_some() {
                let outcome = delegation::exit_outcome(&exit, cut.is_some());
                let key = format!("exit:{}", exit.at);
                // The caller holds the status lock, so the parent's queue is drained on a thread of its own.
                if let Some(parent) = self.queue_child_notice(live, row, &outcome, &key) {
                    self.drain_parent_later(parent);
                }
            }
        }
        let execution = exited(&exit);
        row.exit = Some(exit);
        if let Some(catalog) = &catalog {
            let resume = self.resume_of(row, true, Some(catalog));
            let placement = self.delegation_view(row);
            let run_type = match run {
                RunRef::Terminal(_) => RunType::Terminal,
                RunRef::Chat(_) => RunType::Chat,
            };
            let archived = self.store().agent_session_archived_at(&row.id)?.is_some();
            let fast = self.fast_of(&row.id);
            self.notify(Change::Updated(Box::new(record(
                row.clone(),
                execution.clone(),
                resume,
                placement,
                run_type,
                archived,
                fast,
            ))));
        }
        Ok(execution)
    }

    /// Captures any available terminal screen text or chat stderr/notices as a run exits so fast-exiting
    /// runs (<100ms) never lose their diagnostics before `release()` or terminal eviction.
    fn capture_exit_output(&self, row: &AgentSessionRow, run: RunRef<'_>) {
        let raw = match run {
            RunRef::Terminal(terminal) => self
                .inner
                .config
                .terminals
                .text(terminal)
                .ok()
                .filter(|text| !text.trim().is_empty()),
            RunRef::Chat(_) => self.chat_exit_text(&row.id),
        };
        let mut exit_outputs = lock(&self.inner.exit_outputs);
        match raw {
            Some(text) => {
                let (text, truncated) = keep_archive_tail(&text, ARCHIVE_MAX_BYTES);
                exit_outputs.insert(row.id.clone(), ArchivedOutput { text, truncated });
            }
            None => {
                exit_outputs.remove(&row.id);
            }
        }
    }

    /// Collects stderr tail plus any recorded error notices or assistant replies for a chat session.
    fn chat_exit_text(&self, session: &str) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(stderr) = self.chat_output(session) {
            let trimmed = stderr.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_owned());
            }
        }
        if let Ok(page) = crate::chat::journal::newest_page(self.store(), session, "", 25) {
            for item in page.items {
                match item.body {
                    ChatItemBody::Notice {
                        level: NoticeLevel::Error,
                        text,
                    } if !text.trim().is_empty() && !parts.iter().any(|p| p == text.trim()) => {
                        parts.push(text.trim().to_owned());
                    }
                    ChatItemBody::AssistantMessage { text, .. } if !text.trim().is_empty() => {
                        parts.push(text.trim().to_owned());
                    }
                    _ => {}
                }
            }
        }
        (!parts.is_empty()).then(|| parts.join("\n"))
    }
}

/// The run an end belongs to: the terminal of a terminal run, or the id of a chat run (decision 0101).
#[derive(Debug, Clone, Copy)]
enum RunRef<'a> {
    Terminal(&'a str),
    Chat(&'a str),
}

/// The wire record of a row with its execution, its resume state, what it may delegate, its run type, whether it is
/// archived and its fast mode (decision 0165).
fn record(
    row: AgentSessionRow,
    execution: Execution,
    resume: ResumeState,
    placement: DelegationView,
    run: RunType,
    archived: bool,
    fast: Option<SessionFast>,
) -> AgentSession {
    AgentSession {
        id: row.id,
        kind: row.kind,
        workspace_id: row.workspace_id,
        title: row.title,
        read_only: row.read_only,
        parent_id: row.parent_id,
        brought_back_at_ms: row.brought_back_at,
        agent_ref: row.agent_ref,
        terminal_id: row.terminal_id,
        run,
        created_at_ms: row.created_at,
        execution,
        activity: row.activity.as_ref().and_then(activity_of),
        result: row.result,
        holds_secrets: row.holds_secrets,
        secrets_withheld: None,
        permission_mode: row.mode.permission_mode,
        mode_confirmed: row.mode.confirmed,
        retained: row.retained,
        released: row.released_at.is_some(),
        archived,
        unlisted: row.unlisted,
        side_question_of: row.side_question_of,
        mode_source: row.mode.source.as_deref().map(mode_source_of),
        pending_permission_mode: row.pending_permission_mode,
        resume: Some(resume),
        delegation: placement.options,
        notes: placement.notes,
        fast,
        shared_folder_with: Vec::new(),
        live_input: false,
        meta: Default::default(),
    }
}

/// Whether a message sent now reaches a session's agent mid-turn without stopping its turn (decision 0263): a running
/// chat run whose dialect takes one (`dialect`), while no request waits for the person. A terminal run never does: what
/// typed input does to a TUI is the vendor's.
fn live_input_of(
    run: RunType,
    execution: TerminalState,
    activity: Option<ActivityState>,
    dialect: bool,
) -> bool {
    run == RunType::Chat
        && dialect
        && execution != TerminalState::Exited
        && activity != Some(ActivityState::Waiting)
}

/// Whether a workspace of `kind` takes one writing session at a time (`agent.workspace_busy`). Only a worktree does: a
/// folder has no git index to corrupt, so several sessions may write in it (decision 0169). A kind a newer peer adds
/// is not a folder, so it keeps the refusal.
fn keeps_one_writer(kind: WorkspaceKind) -> bool {
    match kind {
        WorkspaceKind::Worktree | WorkspaceKind::Unknown => true,
        WorkspaceKind::Folder => false,
    }
}

fn validate_session_title(raw: &str) -> Result<String, AgentError> {
    let title = raw.trim();
    let count = title.chars().count();
    if count == 0 || count > MAX_TITLE_CHARS || title.chars().any(char::is_control) {
        return Err(AgentError::new(
            codes::REQUEST_INVALID_PARAMS,
            format!(
                "a session title is 1 to {MAX_TITLE_CHARS} characters without control characters"
            ),
        ));
    }
    Ok(title.to_owned())
}

fn sanitize_imported_title(raw: &str) -> Option<String> {
    let cleaned: String = raw.chars().filter(|ch| !ch.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(MAX_TITLE_CHARS).collect())
}

/// What a resume or a fork passes again of the model and the effort `origin` names (decision 0168): the ones the kind
/// still takes, and a note for each one it no longer takes, which the run records. A model is kept when
/// [`KindDecl::takes_model`] accepts it; an effort when the kind's effort flag accepts it for the kept model.
#[derive(Debug, Default, PartialEq, Eq)]
struct KeptOptions {
    model: Option<String>,
    effort: Option<String>,
    /// The launch arguments of the kept model and effort, the model's first.
    args: Vec<String>,
    notes: Vec<String>,
}

fn kept_options(decl: &KindDecl, origin: &SessionOrigin) -> KeptOptions {
    let mut kept = KeptOptions::default();
    if let Some(model) = origin.model.as_deref() {
        if decl.takes_model(model) {
            kept.model = Some(model.to_owned());
        } else {
            kept.notes.push(format!(
                "The model {model} is not among the declared models of {}, so this run did not use it.",
                decl.name
            ));
        }
    }
    if let Some(effort) = origin.effort.as_deref() {
        if decl
            .option_args(kept.model.as_deref(), Some(effort))
            .is_ok()
        {
            kept.effort = Some(effort.to_owned());
        } else {
            kept.notes.push(format!(
                "The effort {effort} is no longer accepted by {}, so this run did not use it.",
                decl.name
            ));
        }
    }
    // Each kept option passed its own check above, so the arguments of both build.
    kept.args = decl
        .option_args(kept.model.as_deref(), kept.effort.as_deref())
        .unwrap_or_default();
    kept
}

/// The note a run records once its first input was dropped (decision 0168).
fn first_input_dropped_note() -> String {
    format!(
        "The first input was dropped: the agent reported no idle state within {} seconds.",
        FIRST_PROMPT_WAIT.as_secs()
    )
}

/// Sets what a session view shows beside its row (decision 0168): its start options, its lineage, its workspace's
/// branch, and a preview, which is a chat's newest message or a terminal session's result.
fn with_details(session: &mut AgentSession, details: SessionDetails) {
    let source = match session.run {
        RunType::Chat => details.last_message,
        _ => session.result.clone(),
    };
    session.meta = SessionMeta {
        model: details.origin.model,
        effort: details.origin.effort,
        branch: details.branch,
        preview: source.as_deref().and_then(preview_of),
        forked_from: details.origin.forked_from,
    };
}

/// At most [`MAX_PREVIEW_CHARS`] characters of `text`, its line breaks and runs of white space made single spaces;
/// `None` when nothing is left.
fn preview_of(text: &str) -> Option<String> {
    let mut preview = String::new();
    for word in text.split_whitespace() {
        if !preview.is_empty() {
            preview.push(' ');
        }
        preview.push_str(word);
        if preview.chars().count() >= MAX_PREVIEW_CHARS {
            break;
        }
    }
    let preview: String = preview.chars().take(MAX_PREVIEW_CHARS).collect();
    (!preview.is_empty()).then_some(preview)
}

/// Why `run` takes no input now, if it does not (decisions 0058, 0083): a mode switch is being typed into it, whatever
/// `force` says (R7); or, without `force`, its agent has not reported ready, or has not answered the last prompt yet, so
/// a second one would land on the same idle.
fn input_refusal(
    run: &LiveRun,
    session: &str,
    state: Option<ActivityState>,
    force: bool,
) -> Option<AgentError> {
    if run.delivering {
        return Some(AgentError::new(
            codes::AGENT_BUSY,
            format!("session {session} is typing a queued prompt; try again once it is typed"),
        ));
    }
    if run.switching {
        return Some(AgentError::new(
            codes::AGENT_BUSY,
            format!(
                "session {session} is switching its permission mode; try again once the switch is typed"
            ),
        ));
    }
    // A typed live command holds non-forced input for its settle window (decision 0171). `force` and `send_now` pass.
    if !force && run.settle_until.is_some_and(|until| Instant::now() < until) {
        return Some(AgentError::new(
            codes::AGENT_BUSY,
            format!(
                "session {session} is settling after a typed command: try again in a moment, or use force"
            ),
        ));
    }
    if !force && (!prompt::ready(run.prompt.has_status, state) || run.typed_since_report) {
        return Some(AgentError::new(
            codes::AGENT_BUSY,
            format!(
                "session {session} is not ready for a prompt: wait for its agent to report, or use force"
            ),
        ));
    }
    None
}

/// The refusal of a prompt to a parent whose writing child works in its workspace (decision 0170), naming the child in
/// `data.child`.
fn child_writing(session: &str, child: &str) -> AgentError {
    let mut error = AgentError::new(
        codes::AGENT_BUSY,
        format!(
            "session {session} waits while its child session {child} writes in the same workspace; queue the prompt, or use force"
        ),
    );
    error.data = Some(json!({ "child": child }));
    error
}

/// A stored mode source in wire form; a value a newer build wrote reads as `unknown`.
fn mode_source_of(stored: &str) -> ModeSource {
    match stored {
        modes::SOURCE_VENDOR_DEFAULT => ModeSource::VendorDefault,
        modes::SOURCE_CHOSEN => ModeSource::Chosen,
        _ => ModeSource::Unknown,
    }
}

/// Why a run started without the vault's variables, for its caller.
fn withheld(grant: SecretGrant) -> Option<String> {
    match grant {
        SecretGrant::Provide => None,
        SecretGrant::Withhold(reason) => Some(reason.to_owned()),
    }
}

/// The refusal for a resume the session cannot make (0054).
pub(crate) fn resume_unavailable(session: &str, reason: &str) -> AgentError {
    AgentError::new(
        codes::AGENT_RESUME_UNAVAILABLE,
        format!("session {session} cannot resume: {reason}"),
    )
}

/// The refusal for a prompt to a run that has ended. The session's id only, never the prompt.
fn not_live(session: &str) -> AgentError {
    AgentError::new(
        codes::AGENT_NOT_LIVE,
        format!("the run of session {session} has exited"),
    )
}

/// Compares two tokens without stopping at the first difference.
fn tokens_match(expected: &str, given: &str) -> bool {
    expected.len() == given.len()
        && expected
            .bytes()
            .zip(given.bytes())
            .fold(0u8, |diff, (a, b)| diff | (a ^ b))
            == 0
}

/// Drops every first prompt whose wait has ended by `now`; returns the sessions they belonged to (0054).
fn expire_first_prompts(live: &mut LiveRuns, now: Instant) -> Vec<String> {
    let mut expired = Vec::new();
    for (id, run) in live.iter_mut() {
        let mut dropped = false;
        for held in [&mut run.pending, &mut run.pending_switch] {
            if held.as_ref().is_some_and(|pending| now >= pending.due) {
                *held = None;
                dropped = true;
            }
        }
        if dropped {
            expired.push(id.clone());
        }
    }
    expired
}

/// The period of the background sweep. Unit tests call [`Agents::sweep`] themselves, so their background sweep waits a
/// minute: a test that runs longer than one tick on a loaded machine would otherwise lose a live run it is still using.
fn sweep_interval() -> Duration {
    if cfg!(test) {
        Duration::from_secs(60)
    } else {
        SWEEP_INTERVAL
    }
}

/// Sweeps every [`SWEEP_INTERVAL`] (see [`sweep_interval`]) until the service is gone.
fn sweep_loop(service: &Weak<Inner>) {
    loop {
        thread::sleep(sweep_interval());
        let Some(inner) = service.upgrade() else {
            return;
        };
        let agents = Agents::owner_of(inner);
        if !lock(&agents.inner.status).is_empty() {
            agents.sweep();
        }
    }
}

/// A random hook token of 244 bits, as 64 hex digits.
fn new_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn write_files(files: &[(PathBuf, String)]) -> std::io::Result<()> {
    for (path, contents) in files {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, contents)?;
    }
    Ok(())
}

fn remove_dir(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

/// The file in a run's directory that records a start or resume in progress: written before its program starts,
/// removed once the session's row records the run (docs/architecture/agents.md, "Crash-safe start").
const STARTING_MARK: &str = "starting";
const STARTING_TERMINAL_MARK: &str = "starting-terminal";
const HOOK_TOKEN_FILE: &str = "hook-token";
const SESSION_TOKENS_FILE: &str = "session-tokens";
const MAX_RECORDED_SESSION_TOKENS: usize = 32;

fn mark_starting(run_dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(run_dir)?;
    std::fs::write(run_dir.join(STARTING_MARK), b"")
}

fn write_starting_terminal(run_dir: &Path, terminal_id: &str) {
    let _ = std::fs::write(run_dir.join(STARTING_TERMINAL_MARK), terminal_id);
}

fn read_starting_terminal(run_dir: &Path) -> Option<String> {
    let path = run_dir.join(STARTING_TERMINAL_MARK);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if crate::credentials::is_link(&meta) || !meta.is_file() || meta.len() > 256 {
        return None;
    }
    std::fs::read_to_string(&path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn clear_starting(run_dir: &Path) {
    let _ = std::fs::remove_file(run_dir.join(STARTING_MARK));
    let _ = std::fs::remove_file(run_dir.join(STARTING_TERMINAL_MARK));
}

fn write_hook_token(run_dir: &Path, token: &str) -> std::io::Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(run_dir)?;
    let path = run_dir.join(HOOK_TOKEN_FILE);
    let _ = std::fs::remove_file(&path);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&path)?;
    file.write_all(token.as_bytes())
}

fn read_hook_token(run_dir: &Path) -> Option<String> {
    let path = run_dir.join(HOOK_TOKEN_FILE);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if crate::credentials::is_link(&meta) || !meta.is_file() || meta.len() > 256 {
        return None;
    }
    std::fs::read_to_string(&path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn remove_hook_token(run_dir: &Path) {
    let _ = std::fs::remove_file(run_dir.join(HOOK_TOKEN_FILE));
}

pub(super) fn record_session_token(run_dir: &Path, token: &str) -> std::io::Result<()> {
    use std::io::Write;
    if token.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(run_dir)?;
    let path = run_dir.join(SESSION_TOKENS_FILE);
    let mut tokens = read_session_tokens(&path);
    if tokens.iter().any(|existing| tokens_match(existing, token)) {
        return Ok(());
    }
    tokens.push(token.to_owned());
    if tokens.len() > MAX_RECORDED_SESSION_TOKENS {
        let drop_count = tokens.len() - MAX_RECORDED_SESSION_TOKENS;
        tokens.drain(..drop_count);
    }
    let body = format!("{}\n", tokens.join("\n"));
    let _ = std::fs::remove_file(&path);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&path)?;
    file.write_all(body.as_bytes())
}

fn read_session_tokens(path: &Path) -> Vec<String> {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return Vec::new();
    };
    if crate::credentials::is_link(&meta) || !meta.is_file() || meta.len() > 16 * 1024 {
        return Vec::new();
    }
    std::fs::read_to_string(path)
        .ok()
        .map(|text| {
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn session_token_matches(run_dir: &Path, token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    let tokens = read_session_tokens(&run_dir.join(SESSION_TOKENS_FILE));
    tokens.iter().any(|recorded| tokens_match(recorded, token))
}

/// Test-only: names a point where the service exits at once, as a crash there would. Compiled in only with the
/// `test-hooks` feature, which only test builds enable.
#[cfg(feature = "test-hooks")]
const CRASH_AT_ENV: &str = "MASSORCA_TEST_CRASH_AT";

/// Exits the process when [`CRASH_AT_ENV`] names `point`, with no cleanup, as a crash would. Without the `test-hooks`
/// feature it does nothing and reads no variable.
#[cfg(feature = "test-hooks")]
fn crash_point(point: &str) {
    if std::env::var_os(CRASH_AT_ENV).is_some_and(|value| value == point) {
        tracing::error!(point, "exiting at a test crash point");
        std::process::exit(70);
    }
}

#[cfg(not(feature = "test-hooks"))]
fn crash_point(_point: &str) {}

fn running(state: TerminalState) -> Execution {
    Execution { state, exit: None }
}

/// The end of a run whose terminal is gone without an exit the service saw (closed, or dropped from the list of
/// exited terminals): `exited`, with no code, at the time it was noticed.
fn gone() -> RunExit {
    RunExit {
        code: None,
        signal: None,
        reason: RunExitReason::Exited,
        at: now_ms(),
    }
}

fn host_lost() -> RunExit {
    host_lost_at(now_ms())
}

fn host_lost_at(at: i64) -> RunExit {
    RunExit {
        code: None,
        signal: None,
        reason: RunExitReason::HostLost,
        at,
    }
}

fn run_exit_of(exit: &ExitRecord) -> RunExit {
    RunExit {
        code: exit.code,
        signal: exit.signal.clone(),
        reason: match exit.reason {
            CoreExitReason::Exited => RunExitReason::Exited,
            CoreExitReason::Killed => RunExitReason::Killed,
            CoreExitReason::ServiceStopped => RunExitReason::ServiceStopped,
        },
        at: exit.at_ms,
    }
}

fn exited(exit: &RunExit) -> Execution {
    Execution {
        state: TerminalState::Exited,
        exit: Some(TerminalExit {
            code: exit.code,
            signal: exit.signal.clone(),
            reason: match exit.reason {
                RunExitReason::Exited => ExitReason::Exited,
                RunExitReason::Killed => ExitReason::Killed,
                RunExitReason::ServiceStopped => ExitReason::ServiceStopped,
                RunExitReason::HostLost => ExitReason::HostLost,
            },
            at_ms: exit.at,
        }),
    }
}

/// Refuses an entry whose package is not enabled (decision 0059), saying in plain words which agent it is and why; the
/// code and data still name the kind, its package and the state. A state that cannot be read is reported as that.
fn require_enabled(entry: &crate::CatalogEntry) -> Result<(), AgentError> {
    if entry.enabled() {
        return Ok(());
    }
    let state = serde_json::to_value(entry.package.state)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned());
    let package = entry.package.id.clone().unwrap_or_default();
    let name = entry
        .decl
        .as_ref()
        .map_or(entry.id.as_str(), |decl| decl.name.as_str());
    // A state that cannot be read (an unreadable lockfile) is that failure, which installing or enabling cannot fix.
    let message = if state == "unknown" && !entry.problems.is_empty() {
        format!(
            "agent kind {} comes from package {package}, whose state cannot be read: {}",
            entry.id,
            entry.problems.join("; ")
        )
    } else {
        let reason = match state.as_str() {
            "available" => format!("{name} is not installed yet"),
            "disabled" => format!("{name} is turned off"),
            _ => format!("{name} is not ready to use"),
        };
        format!("{reason}; install or enable it in the Marketplace.")
    };
    let mut error = AgentError::new(codes::AGENT_KIND_NOT_ENABLED, message);
    error.data = Some(json!({ "kind": entry.id, "package": package, "state": state }));
    Err(error)
}

/// The stored activity in wire form; values a newer build wrote read as `unknown`.
fn activity_of(stored: &StoredActivity) -> Option<Activity> {
    let mut value = json!({
        "state": stored.state,
        "source": stored.source,
        "at_ms": stored.at,
    });
    if let Some(outcome) = &stored.outcome {
        value["outcome"] = json!(outcome);
    }
    if let Some(seen_at) = stored.seen_at {
        value["seen_at_ms"] = json!(seen_at);
    }
    serde_json::from_value(value).ok()
}

/// No run starts in a workspace being removed: its removal stops the runs it finds, and must find them all.
fn refuse_removing(workspace: &Workspace) -> Result<(), AgentError> {
    if workspace.state == WorkspaceState::Removing {
        return Err(AgentError::new(
            codes::WORKSPACE_NOT_FOUND,
            format!("workspace `{}` is being removed", workspace.name),
        ));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use massorca_core_git::Git;
    use massorca_core_store::{
        ProjectKind, ProjectRow, WorkspaceKind, WorkspaceRow, WorkspaceState,
    };
    use massorca_core_terminal::shell::EnvSnapshot;
    use massorca_core_terminal::{ManagerConfig, TerminalManager};
    use massorca_protocol::methods::agents::MAX_PROMPT_BYTES;

    use super::*;
    use crate::RunIdentity;

    /// A service over an in-memory store with one workspace; returns it, the workspace id and the profile directory.
    pub(crate) fn service() -> (Agents, String, tempfile::TempDir) {
        service_with(Arc::new(crate::BuiltInPackages))
    }

    /// [`service`], with kinds from `packages`, and the process `PATH` as the program search.
    pub(crate) fn service_with(
        packages: Arc<dyn KindPackages>,
    ) -> (Agents, String, tempfile::TempDir) {
        service_searching(packages, VendorSearch::fixed(SearchEnv::current()))
    }

    /// [`service_with`], with the programs searched for on `vendor_search`.
    pub(crate) fn service_searching(
        packages: Arc<dyn KindPackages>,
        vendor_search: VendorSearch,
    ) -> (Agents, String, tempfile::TempDir) {
        service_with_env(packages, vendor_search, None)
    }

    /// [`service`], with `vendor_env` injected for tests that verify real vendor home behaviour against a fake home.
    pub(crate) fn service_with_vendor_env(
        vendor_env: Option<crate::VendorEnv>,
    ) -> (Agents, String, tempfile::TempDir) {
        service_with_env(
            Arc::new(crate::BuiltInPackages),
            VendorSearch::fixed(SearchEnv::current()),
            vendor_env,
        )
    }

    fn service_with_env(
        packages: Arc<dyn KindPackages>,
        vendor_search: VendorSearch,
        vendor_env: Option<crate::VendorEnv>,
    ) -> (Agents, String, tempfile::TempDir) {
        let profile = tempfile::tempdir().unwrap();
        let store = Store::open_in_memory().unwrap();
        let project = ProjectRow {
            id: new_id(),
            kind: ProjectKind::Folder,
            path: "/work/app".to_owned(),
            path_key: "/work/app".to_owned(),
            name: "app".to_owned(),
            workspaces_root: "/work/app-workspaces".to_owned(),
            added_at: now_ms(),
            base_ref: None,
            icon: None,
        };
        store.insert_project(&project).unwrap();
        let workspace = WorkspaceRow {
            in_place: false,
            id: new_id(),
            project_id: project.id.clone(),
            kind: WorkspaceKind::Folder,
            name: "main".to_owned(),
            path: "/work/app".to_owned(),
            path_key: "/work/app".to_owned(),
            branch: None,
            base_ref: None,
            created_branch: false,
            state: WorkspaceState::Ready,
            request_id: None,
            created_at: now_ms(),
            comment: None,
            name_generated: false,
        };
        store.insert_workspace(&workspace).unwrap();
        let agents = Agents::new(AgentsConfig {
            store: store.clone(),
            terminals: TerminalBackend::Embedded(TerminalManager::new(ManagerConfig::new(
                EnvSnapshot::current(),
                "test",
            ))),
            workspaces: Arc::new(Workspaces::new(
                store,
                Git::with_binary("git"),
                profile.path().join("workspaces"),
            )),
            profile_dir: profile.path().to_path_buf(),
            massorca_bin: PathBuf::from("massorca"),
            conversations_default: std::env::temp_dir().join("MassOrca").join("Conversations"),
            env_provider: None,
            kind_packages: packages,
            vendor_env,
            vendor_search,
            kind_settings: Some(crate::KindSettingsStore::in_memory()),
        });
        (agents, workspace.id, profile)
    }

    fn activity(state: &str, outcome: Option<&str>) -> StoredActivity {
        StoredActivity {
            state: state.to_owned(),
            outcome: outcome.map(str::to_owned),
            source: "hook".to_owned(),
            at: 5,
            seen_at: None,
        }
    }

    /// A row read before a `done` report landed must not turn that report into an interrupted turn when the exit is
    /// applied: the exit rule reads the row as it is under the status lock.
    #[test]
    fn live_input_is_only_for_a_running_chat_whose_dialect_takes_it_while_nothing_waits() {
        use super::live_input_of;
        let working = Some(ActivityState::Working);
        assert!(live_input_of(
            RunType::Chat,
            TerminalState::Live,
            working,
            true
        ));
        assert!(live_input_of(
            RunType::Chat,
            TerminalState::Live,
            None,
            true
        ));
        assert!(
            !live_input_of(RunType::Chat, TerminalState::Live, working, false),
            "a dialect that holds mid-turn messages"
        );
        assert!(
            !live_input_of(RunType::Terminal, TerminalState::Live, working, true),
            "a terminal run"
        );
        assert!(
            !live_input_of(
                RunType::Chat,
                TerminalState::Live,
                Some(ActivityState::Waiting),
                true
            ),
            "the agent waits for an answer"
        );
        assert!(
            !live_input_of(RunType::Chat, TerminalState::Exited, None, true),
            "an ended run"
        );
    }

    #[test]
    fn an_exit_applied_through_a_stale_row_keeps_the_done_report_and_its_result() {
        let (agents, workspace_id, _profile) = service();
        let stale = AgentSessionRow {
            id: new_id(),
            kind: "fake".to_owned(),
            workspace_id,
            parent_id: None,
            title: None,
            read_only: false,
            agent_ref: None,
            // A terminal the manager does not know: viewing the row applies the run's end.
            terminal_id: Some(new_id()),
            request_id: None,
            created_at: now_ms(),
            exit: None,
            activity: Some(activity("working", None)),
            result: None,
            brought_back_at: None,
            holds_secrets: false,
            mode: RunMode::default(),
            pending_permission_mode: None,
            retained: false,
            released_at: None,
            unlisted: false,
            side_question_of: None,
        };
        agents.store().insert_agent_session(&stale).unwrap();
        agents
            .store()
            .set_agent_session_status(
                &stale.id,
                Some(&activity("done", Some("success"))),
                Some("the answer"),
                None,
            )
            .unwrap();

        let session = agents.view(stale.clone()).unwrap();

        assert_eq!(session.execution.state, TerminalState::Exited);
        let shown = session.activity.expect("activity");
        assert_eq!(
            shown.state,
            massorca_protocol::methods::agents::ActivityState::Done
        );
        assert_eq!(
            shown.outcome,
            Some(massorca_protocol::methods::agents::Outcome::Success)
        );
        assert_eq!(session.result.as_deref(), Some("the answer"));
        let stored = agents
            .store()
            .get_agent_session(&stale.id)
            .unwrap()
            .unwrap();
        assert_eq!(stored.activity, Some(activity("done", Some("success"))));
        assert_eq!(stored.result.as_deref(), Some("the answer"));
    }

    /// A prompt with a NUL or over the size limit is refused before its session is looked up (0054).
    #[test]
    fn a_prompt_is_checked_before_its_session_is_looked_up() {
        let (agents, _workspace_id, _profile) = service();
        let nul = agents.prompt("no-such-session", "a\0b", false).unwrap_err();
        assert_eq!(nul.code, codes::AGENT_PROMPT_INVALID);
        let long = "a".repeat(MAX_PROMPT_BYTES + 1);
        let over = agents.prompt("no-such-session", &long, false).unwrap_err();
        assert_eq!(over.code, codes::AGENT_PROMPT_INVALID);
        let missing = agents.prompt("no-such-session", "fine", false).unwrap_err();
        assert_eq!(missing.code, codes::AGENT_NOT_FOUND);
    }

    /// A first prompt is dropped once its wait has ended; a run still inside its wait keeps it (0054).
    /// The window a switch is being typed in is only as long as one terminal write, so a race with a real prompt is not
    /// deterministic; the rule that refuses one is tested here on its own instead.
    #[test]
    fn a_run_typing_a_mode_switch_refuses_every_other_input_even_forced() {
        let run = |switching| LiveRun {
            token: "t".to_owned(),
            rules: HookRules::default(),
            prompt: PromptRules {
                mention: None,
                has_status: true,
                paste: PasteMode::Plain,
                submit: "\r".to_owned(),
            },
            pending: None,
            pending_switch: None,
            typed_since_report: false,
            settle_until: None,
            switching,
            delivering: false,
            finished: false,
            account: None,
        };
        let idle = Some(ActivityState::Idle);
        assert!(input_refusal(&run(false), "s", idle, false).is_none());
        for force in [false, true] {
            let refused = input_refusal(&run(true), "s", idle, force).expect("refused");
            assert_eq!(refused.code, codes::AGENT_BUSY);
            assert!(refused.message.contains("switching"), "{}", refused.message);
        }
        let working = Some(ActivityState::Working);
        assert!(input_refusal(&run(false), "s", working, false).is_some());
        assert!(
            input_refusal(&run(false), "s", working, true).is_none(),
            "force types anyway"
        );
        // A typed live command settles the run for its window (decision 0171): unforced input waits, forced input goes
        // through, and a window that has ended refuses nothing.
        let mut settling = run(false);
        settling.settle_until = Some(Instant::now() + Duration::from_secs(3600));
        assert!(input_refusal(&settling, "s", idle, false).is_some());
        assert!(
            input_refusal(&settling, "s", idle, true).is_none(),
            "force goes through"
        );
        settling.settle_until = Some(Instant::now() - Duration::from_millis(1));
        assert!(
            input_refusal(&settling, "s", idle, false).is_none(),
            "an ended window refuses nothing"
        );
    }

    #[test]
    fn a_first_prompt_is_dropped_only_once_its_wait_has_ended() {
        let now = Instant::now();
        let run = |due| LiveRun {
            token: "t".to_owned(),
            rules: HookRules::default(),
            prompt: PromptRules {
                mention: None,
                has_status: true,
                paste: PasteMode::Plain,
                submit: "\r".to_owned(),
            },
            pending: Some(PendingPrompt {
                text: "later".to_owned(),
                due,
            }),
            pending_switch: Some(PendingPrompt {
                text: "/mode wild".to_owned(),
                due,
            }),
            typed_since_report: false,
            settle_until: None,
            switching: false,
            delivering: false,
            finished: false,
            account: None,
        };
        let mut live: LiveRuns = HashMap::new();
        live.insert("waiting".to_owned(), run(now + FIRST_PROMPT_WAIT));
        live.insert("late".to_owned(), run(now));

        assert_eq!(
            expire_first_prompts(&mut live, now),
            vec!["late".to_owned()]
        );
        assert!(live["waiting"].pending.is_some());
        assert!(live["waiting"].pending_switch.is_some());
        assert!(live["late"].pending.is_none());
        assert!(
            live["late"].pending_switch.is_none(),
            "a held mode switch expires with the prompt"
        );
    }

    /// A project row: a listed one, or the hidden project of a conversations folder.
    fn scope_project(agents: &Agents, kind: ProjectKind, conversations: bool) -> String {
        let id = new_id();
        let row = ProjectRow {
            id: id.clone(),
            kind,
            path: format!("/scope/{id}"),
            path_key: format!("/scope/{id}"),
            name: format!("scope-{id}"),
            workspaces_root: format!("/scope/{id}-workspaces"),
            added_at: now_ms(),
            base_ref: None,
            icon: None,
        };
        if conversations {
            agents.store().insert_conversations_project(&row).unwrap();
        } else {
            agents.store().insert_project(&row).unwrap();
        }
        id
    }

    /// A workspace of `project` whose folder exists under `dir`, so a start reaches the scope check.
    fn scope_workspace(agents: &Agents, dir: &Path, project: &str, kind: WorkspaceKind) -> String {
        let id = new_id();
        let folder = dir.join(&id);
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.to_string_lossy().into_owned();
        agents
            .store()
            .insert_workspace(&WorkspaceRow {
                in_place: false,
                id: id.clone(),
                project_id: project.to_owned(),
                kind,
                name: format!("ws-{id}"),
                path: path.clone(),
                path_key: path,
                branch: None,
                base_ref: None,
                created_branch: false,
                state: WorkspaceState::Ready,
                request_id: None,
                created_at: now_ms(),
                comment: None,
                name_generated: false,
            })
            .unwrap();
        id
    }

    /// A live run with `token` of a new session in `workspace`, as a start registers it.
    fn scope_run(agents: &Agents, workspace: &str, token: &str) -> String {
        let session = AgentSessionRow {
            id: new_id(),
            kind: "fake".to_owned(),
            workspace_id: workspace.to_owned(),
            parent_id: None,
            title: None,
            read_only: false,
            agent_ref: None,
            terminal_id: Some(new_id()),
            request_id: None,
            created_at: now_ms(),
            exit: None,
            activity: None,
            result: None,
            brought_back_at: None,
            holds_secrets: false,
            mode: RunMode::default(),
            pending_permission_mode: None,
            retained: false,
            released_at: None,
            unlisted: false,
            side_question_of: None,
        };
        agents.store().insert_agent_session(&session).unwrap();
        lock(&agents.inner.status).insert(
            session.id.clone(),
            LiveRun {
                token: token.to_owned(),
                rules: HookRules::default(),
                prompt: PromptRules {
                    mention: None,
                    has_status: true,
                    paste: PasteMode::Plain,
                    submit: "\r".to_owned(),
                },
                pending: None,
                pending_switch: None,
                typed_since_report: false,
                settle_until: None,
                switching: false,
                delivering: false,
                finished: false,
                account: None,
            },
        );
        session.id
    }

    fn start_in(workspace: Option<&str>, mode: Option<&str>) -> AgentStartParams {
        AgentStartParams {
            account: None,
            workspace: workspace.map(str::to_owned),
            kind: "not-installed".to_owned(),
            prompt: None,
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            read_only: true,
            title: None,
            cols: None,
            rows: None,
            request_id: None,
            permission_mode: mode.map(str::to_owned),
            model: None,
            effort: None,
            fast: None,
            trust_vendor_home: None,
            unlisted: false,
            side_question_of: None,
            wire_prompt: None,
        }
    }

    /// A project's git worktree and a plain folder workspace both scope a run to the whole project; a conversation and a
    /// team folder, whose projects are shared containers, scope it to its own workspace (decision 0191).
    #[test]
    fn a_run_is_scoped_to_its_project_or_to_its_workspace_in_a_shared_container() {
        let (agents, folder_workspace, profile) = service();
        let dir = profile.path();
        let git = scope_project(&agents, ProjectKind::Git, false);
        let worktree = scope_workspace(&agents, dir, &git, WorkspaceKind::Worktree);
        let conversations = scope_project(&agents, ProjectKind::Folder, true);
        let conversation = scope_workspace(&agents, dir, &conversations, WorkspaceKind::Folder);
        let teams = scope_project(&agents, ProjectKind::Folder, false);
        let team_folder = scope_workspace(&agents, dir, &teams, WorkspaceKind::Folder);
        let team = massorca_core_store::TeamRow {
            id: new_id(),
            name: "builders".to_owned(),
            purpose: String::new(),
            character: String::new(),
            access: "full".to_owned(),
            workspaces: true,
            created_at: now_ms(),
        };
        agents.store().insert_team(&team).unwrap();
        agents
            .store()
            .set_team_workspace(&team.id, &team_folder)
            .unwrap();

        for (workspace, workspace_only) in [
            (folder_workspace.as_str(), false),
            (worktree.as_str(), false),
            (conversation.as_str(), true),
            (team_folder.as_str(), true),
        ] {
            let session = scope_run(&agents, workspace, "run-token");
            let identity = agents
                .run_identity(&session, "run-token")
                .unwrap()
                .expect("a live run's token");
            assert_eq!(identity.session, session);
            assert_eq!(identity.workspace, workspace);
            assert_eq!(identity.workspace_only, workspace_only, "{workspace}");
        }
    }

    /// The one start check: through a run's handle a start outside its scope, or with no workspace, is refused before
    /// anything is made; inside it the start goes on to the kind check. The owner's handle is never scoped.
    #[test]
    fn a_run_handle_starts_and_resumes_only_in_the_run_scope() {
        let (agents, workspace, profile) = service();
        let other_project = scope_project(&agents, ProjectKind::Folder, false);
        let elsewhere = scope_workspace(
            &agents,
            profile.path(),
            &other_project,
            WorkspaceKind::Folder,
        );
        let session = scope_run(&agents, &workspace, "run-token");
        let identity = agents.run_identity(&session, "run-token").unwrap().unwrap();
        let run = agents.for_caller(Some(Arc::new(identity)));
        assert!(run.caller().is_some());
        assert!(agents.caller().is_none());

        for refused in [Some(elsewhere.as_str()), None] {
            let error = run
                .start(start_in(refused, None), SecretGrant::Provide)
                .unwrap_err();
            assert_eq!(
                error.code,
                codes::PERMISSION_RUN_SCOPE,
                "{refused:?}: {}",
                error.message
            );
        }
        let inside = run
            .start(start_in(Some(&workspace), None), SecretGrant::Provide)
            .unwrap_err();
        assert_ne!(
            inside.code,
            codes::PERMISSION_RUN_SCOPE,
            "{}",
            inside.message
        );
        let owner = agents
            .start(start_in(Some(&elsewhere), None), SecretGrant::Provide)
            .unwrap_err();
        assert_ne!(owner.code, codes::PERMISSION_RUN_SCOPE, "{}", owner.message);

        // A resume of a session in another project is refused for the run alone, before its kind is read.
        let other = scope_run(&agents, &elsewhere, "other-token");
        let resumed = run
            .resume_at(&other, None, SecretGrant::Provide, None, None)
            .unwrap_err();
        assert_eq!(
            resumed.code,
            codes::PERMISSION_RUN_SCOPE,
            "{}",
            resumed.message
        );
        let owner = agents
            .resume_at(&other, None, SecretGrant::Provide, None, None)
            .unwrap_err();
        assert_ne!(owner.code, codes::PERMISSION_RUN_SCOPE, "{}", owner.message);
    }

    /// A repeated start's answer is the session it made first, so a run gets it only inside its scope (decision 0191): a
    /// run that names the request id of an owner's start elsewhere is refused, not shown that session. The owner is not.
    #[test]
    fn a_run_handle_reads_no_repeated_start_outside_its_scope() {
        let (agents, workspace, profile) = service();
        let other_project = scope_project(&agents, ProjectKind::Folder, false);
        let elsewhere = scope_workspace(
            &agents,
            profile.path(),
            &other_project,
            WorkspaceKind::Folder,
        );
        let owners = |workspace: &str, request: &str| {
            let id = scope_run(&agents, workspace, &format!("{request}-token"));
            let mut row = agents.store().get_agent_session(&id).unwrap().unwrap();
            agents.store().delete_agent_session(&id).unwrap();
            row.request_id = Some(request.to_owned());
            agents.store().insert_agent_session(&row).unwrap();
            id
        };
        let outside = owners(&elsewhere, "owner-request");
        let inside = owners(&workspace, "own-request");
        let session = scope_run(&agents, &workspace, "run-token");
        let identity = agents.run_identity(&session, "run-token").unwrap().unwrap();
        let run = agents.for_caller(Some(Arc::new(identity)));
        let repeat = |workspace: &str, request: &str| AgentStartParams {
            request_id: Some(request.to_owned()),
            ..start_in(Some(workspace), None)
        };

        let refused = run
            .start(repeat(&workspace, "owner-request"), SecretGrant::Provide)
            .unwrap_err();
        assert_eq!(
            refused.code,
            codes::PERMISSION_RUN_SCOPE,
            "{}",
            refused.message
        );
        assert!(!refused.message.contains(&outside), "{}", refused.message);
        let own = run
            .start(repeat(&workspace, "own-request"), SecretGrant::Provide)
            .unwrap();
        assert_eq!(own.id, inside);
        let owner = agents
            .start(repeat(&elsewhere, "owner-request"), SecretGrant::Provide)
            .unwrap();
        assert_eq!(owner.id, outside);
    }

    /// A run passes no launch arguments of its own at all (decision 0191): it picks model, effort and mode through the
    /// typed options, which are checked. Long flags, short flags and `-c key=value` alike; the owner's start goes on.
    #[test]
    fn a_run_handle_passes_no_launch_arguments_of_its_own() {
        let (agents, _workspace, profile) = service();
        let project = scope_project(&agents, ProjectKind::Folder, false);
        let own = scope_workspace(&agents, profile.path(), &project, WorkspaceKind::Folder);
        let session = scope_run(&agents, &own, "run-token");
        let identity = agents.run_identity(&session, "run-token").unwrap().unwrap();
        let run = agents.for_caller(Some(Arc::new(identity)));
        let start = |args: &[&str]| AgentStartParams {
            kind: "not-installed".to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            ..start_in(Some(&own), None)
        };

        for args in [
            &["--dangerously-skip-permissions"][..],
            &["--permission-mode", "bypassPermissions"][..],
            &["--model", "opus"][..],
            &["--verbose"][..],
            &["-s", "danger-full-access", "-a", "never"][..],
            &["-c", "sandbox_mode=danger-full-access"][..],
        ] {
            let error = run.start(start(args), SecretGrant::Provide).unwrap_err();
            assert_eq!(
                error.code,
                codes::REQUEST_INVALID_PARAMS,
                "{args:?}: {}",
                error.message
            );
            for named in [
                "--model",
                "--effort",
                "--permission-mode",
                "permission_mode",
            ] {
                assert!(error.message.contains(named), "{named}: {}", error.message);
            }
        }
        // Without arguments the run's start goes on to the kind check, and so does the owner's start with them.
        let plain = run.start(start(&[]), SecretGrant::Provide).unwrap_err();
        assert_eq!(plain.code, codes::AGENT_KIND_NOT_FOUND, "{}", plain.message);
        let owner = agents
            .start(start(&["-s", "danger-full-access"]), SecretGrant::Provide)
            .unwrap_err();
        assert_eq!(owner.code, codes::AGENT_KIND_NOT_FOUND, "{}", owner.message);
    }

    /// A run sets no variable that redirects a home, a credential, a vendor endpoint or config, or names the run itself
    /// (decision 0191, G-b): the fixed core set and every name the kinds declare. A harmless name and the owner go on.
    #[test]
    fn a_run_handle_sets_no_home_credential_endpoint_or_identity_variable() {
        let (agents, _workspace, profile) = service();
        let project = scope_project(&agents, ProjectKind::Folder, false);
        let own = scope_workspace(&agents, profile.path(), &project, WorkspaceKind::Folder);
        let session = scope_run(&agents, &own, "run-token");
        let identity = agents.run_identity(&session, "run-token").unwrap().unwrap();
        let run = agents.for_caller(Some(Arc::new(identity)));
        let start = |name: &str| AgentStartParams {
            env: [(name.to_owned(), "value".to_owned())].into(),
            ..start_in(Some(&own), None)
        };

        for name in [
            // The core set.
            "HOME",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "XDG_CONFIG_HOME",
            "xdg_data_home",
            "PATH",
            "MASSORCA_AGENT_TOKEN",
            "massorca_profile",
            "OPENAI_API_KEY",
            "GH_TOKEN",
            "ANTHROPIC_BASE_URL",
            "SOME_VENDOR_BASE_URL",
            "HTTPS_PROXY",
            "http_proxy",
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
            // Cloud and tool credentials, profiles, endpoints, hosts and config, by suffix or name.
            "GOOGLE_APPLICATION_CREDENTIALS",
            "AWS_PROFILE",
            "AWS_ACCESS_KEY_ID",
            "AWS_SECRET_ACCESS_KEY",
            "AZURE_OPENAI_ENDPOINT",
            "OLLAMA_HOST",
            "GNUPGHOME",
            "KUBECONFIG",
            "DOCKER_CONFIG",
            "ZDOTDIR",
            "CLOUDSDK_CONFIG",
            "GEMINI_API_URL",
            "NPM_CONFIG_FILE",
            // Names only the kinds' declarations give: an account variable, a home and an inherited session marker.
            "ANTHROPIC_PROFILE",
            "PI_CODING_AGENT_DIR",
            "CLAUDECODE",
        ] {
            let error = run.start(start(name), SecretGrant::Provide).unwrap_err();
            assert_eq!(
                error.code,
                codes::REQUEST_INVALID_PARAMS,
                "{name}: {}",
                error.message
            );
            assert!(error.message.contains(name), "{name}: {}", error.message);
            assert!(error.message.contains("owner"), "{name}: {}", error.message);
        }
        // The owner's start with a refused name goes on to the kind check.
        let owner = agents
            .start(start("CLAUDE_CONFIG_DIR"), SecretGrant::Provide)
            .unwrap_err();
        assert_eq!(owner.code, codes::AGENT_KIND_NOT_FOUND, "{}", owner.message);
    }

    /// A run sets only the env names its kind lists in `run_env` (decision 0191, G-h): a listed name goes on, any other
    /// is refused naming the allowed ones, a kind with none says so, and the owner is unchanged.
    #[test]
    fn a_run_handle_sets_only_the_env_names_its_kind_allows() {
        let (agents, _workspace, profile) = service();
        let kinds = crate::paths::kinds_dir(profile.path());
        std::fs::create_dir_all(&kinds).unwrap();
        let kind = |id: &str, run_env: serde_json::Value| {
            serde_json::json!({
                "id": id,
                "name": id,
                "program": ["massorca-absent-test-program"],
                "run_env": run_env,
            })
            .to_string()
        };
        std::fs::write(
            kinds.join("allows.json"),
            kind("allows", serde_json::json!(["MY_FEATURE_FLAG"])),
        )
        .unwrap();
        std::fs::write(
            kinds.join("plain.json"),
            kind("plain", serde_json::json!([])),
        )
        .unwrap();
        let project = scope_project(&agents, ProjectKind::Folder, false);
        let own = scope_workspace(&agents, profile.path(), &project, WorkspaceKind::Folder);
        let session = scope_run(&agents, &own, "run-token");
        let identity = agents.run_identity(&session, "run-token").unwrap().unwrap();
        let run = agents.for_caller(Some(Arc::new(identity)));
        let start = |kind: &str, name: &str| AgentStartParams {
            kind: kind.to_owned(),
            env: [(name.to_owned(), "value".to_owned())].into(),
            ..start_in(Some(&own), None)
        };

        // A listed name passes the env check and goes on to the program lookup; case does not matter.
        for name in ["MY_FEATURE_FLAG", "my_feature_flag"] {
            let listed = run
                .start(start("allows", name), SecretGrant::Provide)
                .unwrap_err();
            assert_ne!(
                listed.code,
                codes::REQUEST_INVALID_PARAMS,
                "{}",
                listed.message
            );
        }

        let unlisted = run
            .start(start("allows", "OTHER_FLAG"), SecretGrant::Provide)
            .unwrap_err();
        assert_eq!(
            unlisted.code,
            codes::REQUEST_INVALID_PARAMS,
            "{}",
            unlisted.message
        );
        for named in ["OTHER_FLAG", "MY_FEATURE_FLAG", "allows", "owner"] {
            assert!(
                unlisted.message.contains(named),
                "{named}: {}",
                unlisted.message
            );
        }

        for kind in ["plain", "not-installed"] {
            let none = run
                .start(start(kind, "MY_FEATURE_FLAG"), SecretGrant::Provide)
                .unwrap_err();
            assert_eq!(none.code, codes::REQUEST_INVALID_PARAMS, "{}", none.message);
            assert!(
                none.message.contains("no variable"),
                "{kind}: {}",
                none.message
            );
            assert!(none.message.contains("owner"), "{kind}: {}", none.message);
        }

        let owner = agents
            .start(start("allows", "OTHER_FLAG"), SecretGrant::Provide)
            .unwrap_err();
        assert_ne!(
            owner.code,
            codes::REQUEST_INVALID_PARAMS,
            "{}",
            owner.message
        );
    }

    /// A run never asks for a bypass mode itself (decision 0083, R1); the owner may, and a run may ask for another mode.
    #[test]
    fn a_run_handle_never_asks_for_a_bypass_mode() {
        let (agents, workspace, _profile) = service();
        let session = scope_run(&agents, &workspace, "run-token");
        let identity = agents.run_identity(&session, "run-token").unwrap().unwrap();
        let run = agents.for_caller(Some(Arc::new(identity)));

        let refused = run
            .refuse_requested_bypass("claude", Some("bypassPermissions"))
            .unwrap_err();
        assert_eq!(refused.code, codes::AGENT_MODE_UNAVAILABLE);
        assert!(refused.message.contains("person"), "{}", refused.message);
        assert!(run.refuse_requested_bypass("claude", Some("plan")).is_ok());
        assert!(run.refuse_requested_bypass("claude", None).is_ok());
        assert!(
            agents
                .refuse_requested_bypass("claude", Some("bypassPermissions"))
                .is_ok()
        );
    }

    /// A run's token proves its session, its workspace and that workspace's project (decision 0191); anything else
    /// proves nothing.
    #[test]
    fn a_live_run_token_names_the_run_its_workspace_and_its_project() {
        let (agents, workspace_id, _profile) = service();
        let session = AgentSessionRow {
            id: new_id(),
            kind: "fake".to_owned(),
            workspace_id: workspace_id.clone(),
            parent_id: None,
            title: None,
            read_only: false,
            agent_ref: None,
            terminal_id: Some(new_id()),
            request_id: None,
            created_at: now_ms(),
            exit: None,
            activity: None,
            result: None,
            brought_back_at: None,
            holds_secrets: false,
            mode: RunMode::default(),
            pending_permission_mode: None,
            retained: false,
            released_at: None,
            unlisted: false,
            side_question_of: None,
        };
        agents.store().insert_agent_session(&session).unwrap();
        let project = agents
            .store()
            .get_workspace(&workspace_id)
            .unwrap()
            .expect("the workspace")
            .project_id;
        assert_eq!(agents.run_identity(&session.id, "run-token").unwrap(), None);
        lock(&agents.inner.status).insert(
            session.id.clone(),
            LiveRun {
                token: "run-token".to_owned(),
                rules: HookRules::default(),
                prompt: PromptRules {
                    mention: None,
                    has_status: true,
                    paste: PasteMode::Plain,
                    submit: "\r".to_owned(),
                },
                pending: None,
                pending_switch: None,
                typed_since_report: false,
                settle_until: None,
                switching: false,
                delivering: false,
                finished: false,
                account: None,
            },
        );

        assert_eq!(
            agents.run_identity(&session.id, "run-token").unwrap(),
            Some(RunIdentity {
                session: session.id.clone(),
                workspace: workspace_id,
                project,
                workspace_only: false,
            })
        );
        assert_eq!(agents.run_identity(&session.id, "run-tokem").unwrap(), None);
        assert_eq!(agents.run_identity(&session.id, "").unwrap(), None);
        assert_eq!(agents.run_identity("another", "run-token").unwrap(), None);
    }

    /// A first input the exit sweep drops is noted on its run, where a session view reads it (decision 0168).
    #[test]
    fn a_dropped_first_input_is_noted_on_its_run() {
        let (agents, _workspace_id, profile) = service();
        lock(&agents.inner.status).insert(
            "late".to_owned(),
            LiveRun {
                token: "t".to_owned(),
                rules: HookRules::default(),
                prompt: PromptRules {
                    mention: None,
                    has_status: true,
                    paste: PasteMode::Plain,
                    submit: "\r".to_owned(),
                },
                pending: Some(PendingPrompt {
                    text: "later".to_owned(),
                    due: Instant::now(),
                }),
                pending_switch: None,
                typed_since_report: false,
                settle_until: None,
                switching: false,
                delivering: false,
                finished: false,
                account: None,
            },
        );
        // A live run's directory exists: the start made it.
        std::fs::create_dir_all(paths::run_dir(profile.path(), "late")).unwrap();
        agents.sweep();
        assert_eq!(
            run_notes::read(&paths::run_dir(profile.path(), "late")),
            [first_input_dropped_note()]
        );
    }

    /// A resume or a fork passes again the stored model and effort the kind still takes, and notes each one it does not
    /// (decision 0168). A model is left out when the kind's choices no longer list it; an effort when the effort levels,
    /// or the kept model's own efforts, no longer list it.
    #[test]
    fn a_resume_or_fork_keeps_the_options_the_kind_still_takes_and_notes_the_rest() {
        let decl = KindDecl::from_json(
            &json!({
                "id": "fake",
                "name": "Fake",
                "program": ["fake"],
                "model": { "flag": "--model", "choices": [
                    { "id": "kept", "label": "Kept", "efforts": ["low"] },
                    { "id": "other", "label": "Other" }
                ] },
                "effort": { "flag": "--effort", "levels": [
                    { "id": "low", "label": "Low" },
                    { "id": "high", "label": "High" }
                ] }
            })
            .to_string(),
        )
        .expect("parses");
        let origin = |model: &str, effort: &str| SessionOrigin {
            model: Some(model.to_owned()),
            effort: Some(effort.to_owned()),
            forked_from: None,
        };
        let note = |what: &str, value: &str| {
            format!("The {what} {value} is no longer accepted by Fake, so this run did not use it.")
        };
        let not_declared = |value: &str| {
            format!(
                "The model {value} is not among the declared models of Fake, so this run did not use it."
            )
        };

        assert_eq!(
            kept_options(&decl, &origin("other", "low")),
            KeptOptions {
                model: Some("other".to_owned()),
                effort: Some("low".to_owned()),
                args: ["--model", "other", "--effort", "low"]
                    .map(str::to_owned)
                    .to_vec(),
                notes: Vec::new(),
            }
        );
        assert_eq!(
            kept_options(&decl, &origin("retired", "high")),
            KeptOptions {
                model: None,
                effort: Some("high".to_owned()),
                args: ["--effort", "high"].map(str::to_owned).to_vec(),
                notes: vec![not_declared("retired")],
            },
            "a model no choice lists is left out, and the effort is kept"
        );
        assert_eq!(
            kept_options(&decl, &origin("kept", "high")).notes,
            vec![note("effort", "high")],
            "the kept model lists only low"
        );
    }

    /// A codex session's stored model is passed again only while the declaration names it (decision 0168): a model the
    /// declared families no longer include is left out with a note, and the effort it had is still passed.
    #[test]
    fn a_resume_of_a_codex_session_drops_a_model_the_declaration_no_longer_lists() {
        let decl = KindDecl::from_json(include_str!("../kinds/codex.json")).expect("codex parses");
        let origin = |model: &str| SessionOrigin {
            model: Some(model.to_owned()),
            effort: Some("high".to_owned()),
            forked_from: None,
        };
        let kept = kept_options(&decl, &origin("gpt-6.2-sol"));
        assert_eq!(kept.model.as_deref(), Some("gpt-6.2-sol"));
        assert_eq!(
            kept.args,
            ["-m", "gpt-6.2-sol", "-c", "model_reasoning_effort=high"]
        );
        let retired = kept_options(&decl, &origin("gpt-5.6-sol"));
        assert_eq!(retired.model, None);
        assert_eq!(retired.effort.as_deref(), Some("high"));
        assert_eq!(retired.args, ["-c", "model_reasoning_effort=high"]);
        assert_eq!(
            retired.notes,
            [
                "The model gpt-5.6-sol is not among the declared models of Codex, so this run did not use it."
            ]
        );
    }

    /// A fork's learned ref is dropped when it is its source's, so a fork never binds to the source's transcript; any
    /// other ref is kept, and so is any ref of a session that is no fork (decision 0168).
    #[test]
    fn a_fork_never_keeps_the_ref_of_its_source() {
        use super::release_tests::exited_row;
        let (agents, workspace_id, _profile) = service();
        let mut source = exited_row(&workspace_id, "terminal-source");
        source.agent_ref = Some("ref-source".to_owned());
        agents
            .store()
            .insert_agent_session_with_origin(&source, &SessionOrigin::default(), None)
            .unwrap();
        let fork = exited_row(&workspace_id, "terminal-fork");
        agents
            .store()
            .insert_agent_session_with_origin(
                &fork,
                &SessionOrigin {
                    forked_from: Some(source.id.clone()),
                    ..SessionOrigin::default()
                },
                None,
            )
            .unwrap();
        let fork = agents.store().get_agent_session(&fork.id).unwrap().unwrap();
        let learned = |text: &str| Some(text.to_owned());

        assert_eq!(
            agents
                .kept_learned_ref(&fork, learned("ref-source"))
                .unwrap(),
            None
        );
        assert_eq!(
            agents.kept_learned_ref(&fork, learned("ref-fork")).unwrap(),
            learned("ref-fork")
        );
        assert_eq!(
            agents
                .kept_learned_ref(&source, learned("ref-source"))
                .unwrap(),
            learned("ref-source"),
            "a session that is no fork keeps its ref"
        );
    }

    /// A resume of a session that does not exist is refused as not found (0054).
    #[test]
    fn a_resume_of_an_unknown_session_is_not_found() {
        let (agents, _workspace_id, _profile) = service();
        let error = agents
            .resume("no-such-session", None, SecretGrant::Provide)
            .unwrap_err();
        assert_eq!(error.code, codes::AGENT_NOT_FOUND);
    }

    /// An end recorded for an earlier run's terminal changes nothing once the session runs on another terminal: the
    /// resumed run stays live and unrecorded (decision 0058).
    #[test]
    fn an_end_of_an_earlier_terminal_does_not_end_the_resumed_run() {
        let (agents, workspace_id, _profile) = service();
        let row = AgentSessionRow {
            id: new_id(),
            kind: "fake".to_owned(),
            workspace_id,
            parent_id: None,
            title: None,
            read_only: false,
            agent_ref: None,
            terminal_id: Some("t-1".to_owned()),
            request_id: None,
            created_at: now_ms(),
            exit: None,
            activity: None,
            result: None,
            brought_back_at: None,
            holds_secrets: false,
            mode: RunMode::default(),
            pending_permission_mode: None,
            retained: false,
            released_at: None,
            unlisted: false,
            side_question_of: None,
        };
        agents.store().insert_agent_session(&row).unwrap();
        let end = RunExit {
            code: Some(0),
            signal: None,
            reason: RunExitReason::Exited,
            at: 5,
        };
        // The first run ends on t-1; the resume then moves the session onto t-2, where its new run is live.
        assert!(
            agents
                .store()
                .set_agent_session_exit(&row.id, "t-1", &end)
                .unwrap()
        );
        assert!(
            agents
                .store()
                .restart_agent_session(&row.id, "t-2", false, &RunMode::default(), None)
                .unwrap()
        );
        let mut live: LiveRuns = HashMap::new();
        live.insert(
            row.id.clone(),
            LiveRun {
                token: "t".to_owned(),
                rules: HookRules::default(),
                prompt: PromptRules {
                    mention: None,
                    has_status: true,
                    paste: PasteMode::Plain,
                    submit: "\r".to_owned(),
                },
                pending: None,
                pending_switch: None,
                typed_since_report: false,
                settle_until: None,
                switching: false,
                delivering: false,
                finished: false,
                account: None,
            },
        );

        // A late record of the first run's end, as a stop that outlived the resume would apply it.
        let mut current = agents.store().get_agent_session(&row.id).unwrap().unwrap();
        agents
            .record_exit(&mut live, &mut current, "t-1", end)
            .unwrap();

        let stored = agents.store().get_agent_session(&row.id).unwrap().unwrap();
        assert_eq!(stored.exit, None);
        assert_eq!(stored.terminal_id.as_deref(), Some("t-2"));
        assert!(live.contains_key(&row.id), "the resumed run stays live");
    }

    /// A session whose last run has no recorded end (no terminal and no exit) has nothing to resume from: it is refused as
    /// unavailable, not as not found (decision 0058).
    #[test]
    fn a_session_with_no_recorded_run_end_cannot_resume() {
        let (agents, workspace_id, _profile) = service();
        let row = AgentSessionRow {
            id: new_id(),
            kind: "claude".to_owned(),
            workspace_id,
            parent_id: None,
            title: None,
            read_only: false,
            agent_ref: Some("ref-1".to_owned()),
            terminal_id: None,
            request_id: None,
            created_at: now_ms(),
            exit: None,
            activity: None,
            result: None,
            brought_back_at: None,
            holds_secrets: false,
            mode: RunMode::default(),
            pending_permission_mode: None,
            retained: false,
            released_at: None,
            unlisted: false,
            side_question_of: None,
        };
        agents.store().insert_agent_session(&row).unwrap();

        let error = agents
            .resume(&row.id, None, SecretGrant::Provide)
            .unwrap_err();
        assert_eq!(error.code, codes::AGENT_RESUME_UNAVAILABLE, "{error}");
    }
}

#[cfg(test)]
mod release_tests {
    use super::tests::service;
    use super::*;

    /// An exited session of `workspace` whose terminal is `terminal`, which the terminal manager may not know.
    pub(super) fn exited_row(workspace: &str, terminal: &str) -> AgentSessionRow {
        AgentSessionRow {
            id: new_id(),
            kind: "fake".to_owned(),
            workspace_id: workspace.to_owned(),
            parent_id: None,
            title: None,
            read_only: false,
            agent_ref: None,
            terminal_id: Some(terminal.to_owned()),
            request_id: None,
            created_at: now_ms(),
            exit: Some(RunExit {
                code: Some(0),
                signal: None,
                reason: RunExitReason::Exited,
                at: now_ms(),
            }),
            activity: None,
            result: None,
            brought_back_at: None,
            holds_secrets: false,
            mode: RunMode::default(),
            pending_permission_mode: None,
            retained: false,
            released_at: None,
            unlisted: false,
            side_question_of: None,
        }
    }

    #[test]
    fn release_keeps_the_record_and_archives_an_empty_tail_when_the_terminal_is_gone() {
        let (agents, workspace, _profile) = service();
        let row = exited_row(&workspace, "gone");
        agents.store().insert_agent_session(&row).unwrap();

        let released = agents.release(&row.id).unwrap();
        assert!(released.released);
        assert_eq!(released.execution.state, TerminalState::Exited);
        let (session, output) = agents.archived_output(&row.id).unwrap();
        assert!(session.released);
        assert_eq!(
            output,
            Some(ArchivedOutput {
                text: String::new(),
                truncated: false,
            })
        );
        assert!(
            agents.release(&row.id).unwrap().released,
            "a second release changes nothing"
        );
    }

    #[test]
    fn retain_is_a_flag_that_a_release_clears() {
        let (agents, workspace, _profile) = service();
        let row = exited_row(&workspace, "gone");
        agents.store().insert_agent_session(&row).unwrap();

        assert!(agents.set_retained(&row.id, true).unwrap().retained);
        let released = agents.release(&row.id).unwrap();
        assert!(!released.retained, "an explicit release clears the retain");
        assert!(released.released);
        assert!(!agents.set_retained(&row.id, false).unwrap().retained);
    }

    #[test]
    fn the_archive_keeps_the_newest_bytes_on_a_char_boundary() {
        let text = format!("{}é{}", "x".repeat(10), "y".repeat(3));
        assert_eq!(keep_archive_tail("abc", 5), ("abc".to_owned(), false));
        assert_eq!(keep_archive_tail(&text, 6), ("xéyyy".to_owned(), true));
        assert_eq!(keep_archive_tail(&text, 5), ("éyyy".to_owned(), true));
        // Four bytes would start inside the two-byte é: the cut moves forward to the next character.
        assert_eq!(keep_archive_tail(&text, 4), ("yyy".to_owned(), true));
        assert_eq!(ARCHIVE_MAX_BYTES, 262_144);
    }

    #[test]
    fn fast_exiting_chat_run_captures_stderr_into_exit_output_and_archive() {
        let (agents, workspace_id, profile) = service();
        let session_id =
            super::extension_runtime_tests::insert_live_chat_row(&agents, &workspace_id, "codex");
        #[cfg(windows)]
        let (program, args) = (
            PathBuf::from("cmd.exe"),
            vec![
                "/C".to_owned(),
                "echo codex-fast-exit-stderr 1>&2 & exit 1".to_owned(),
            ],
        );
        #[cfg(not(windows))]
        let (program, args) = (
            PathBuf::from("sh"),
            vec![
                "-c".to_owned(),
                "echo codex-fast-exit-stderr >&2; exit 1".to_owned(),
            ],
        );
        let _run = agents.spawn_test_chat_run(
            &session_id,
            program,
            args,
            profile.path().to_path_buf(),
            Box::new(crate::chat::TestAdapter::default()),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(shown) = agents.show(&session_id)
                && shown.execution.state == TerminalState::Exited
            {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let shown = agents.show(&session_id).unwrap();
        assert_eq!(shown.execution.state, TerminalState::Exited);
        assert_eq!(shown.execution.exit.as_ref().and_then(|e| e.code), Some(1));
        let captured = agents
            .exit_output(&session_id)
            .unwrap()
            .expect("captured fast-exit stderr before release");
        assert!(
            captured.text.contains("codex-fast-exit-stderr"),
            "{:?}",
            captured.text
        );
        let released = agents.release(&session_id).unwrap();
        assert!(released.released);
        let (_, archived) = agents.archived_output(&session_id).unwrap();
        let archived = archived.expect("archive populated after release");
        assert!(
            archived.text.contains("codex-fast-exit-stderr"),
            "{:?}",
            archived.text
        );
    }

    #[test]
    fn fast_exiting_terminal_run_captures_output_into_exit_output_and_archive() {
        let (agents, workspace_id, profile) = service();
        let session_id = new_id();
        let ws_dir = profile.path().join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        #[cfg(windows)]
        let (program, args) = (
            "cmd.exe".to_owned(),
            vec![
                "/C".to_owned(),
                "echo terminal-fast-exit-err 1>&2 & exit 1".to_owned(),
            ],
        );
        #[cfg(not(windows))]
        let (program, args) = (
            "sh".to_owned(),
            vec![
                "-c".to_owned(),
                "echo terminal-fast-exit-err >&2; exit 1".to_owned(),
            ],
        );
        let terminal = agents
            .terminals()
            .create(CreateSpec {
                workspace_id: workspace_id.clone(),
                cwd: ws_dir,
                shell: Some(ShellChoice { program, args }),
                env: BTreeMap::new(),
                size: PtySize {
                    cols: 120,
                    rows: 36,
                },
                title: Some("fast-exit".to_owned()),
                request_id: None,
                holds_secrets: false,
            })
            .unwrap();
        let row = AgentSessionRow {
            id: session_id.clone(),
            kind: "codex".to_owned(),
            workspace_id,
            parent_id: None,
            title: Some("fast-exit".to_owned()),
            read_only: false,
            agent_ref: None,
            terminal_id: Some(terminal.id.clone()),
            request_id: None,
            created_at: now_ms(),
            exit: None,
            activity: None,
            result: None,
            brought_back_at: None,
            holds_secrets: false,
            mode: RunMode::default(),
            pending_permission_mode: None,
            retained: false,
            released_at: None,
            unlisted: false,
            side_question_of: None,
        };
        agents.store().insert_agent_session(&row).unwrap();
        let _ = agents
            .terminals()
            .wait_for_exit(&terminal.id, Duration::from_secs(5))
            .unwrap();
        // Trigger exit recording via show() / sweep.
        let shown = agents.show(&session_id).unwrap();
        assert_eq!(shown.execution.state, TerminalState::Exited);
        assert_eq!(shown.execution.exit.as_ref().and_then(|e| e.code), Some(1));
        let captured = agents
            .exit_output(&session_id)
            .unwrap()
            .expect("terminal output captured at exit");
        assert!(
            captured.text.contains("terminal-fast-exit-err"),
            "{:?}",
            captured.text
        );
        // Even if the terminal is later closed/evicted before release, release() still writes the captured tail.
        let _ = agents.terminals().close(&terminal.id);
        let released = agents.release(&session_id).unwrap();
        assert!(released.released);
        let (_, archived) = agents.archived_output(&session_id).unwrap();
        let archived = archived.expect("archive populated even after terminal close");
        assert!(
            archived.text.contains("terminal-fast-exit-err"),
            "{:?}",
            archived.text
        );
    }
}

#[cfg(test)]
mod not_enabled_tests {
    use massorca_protocol::methods::agents::{KindPackage, PackageState};
    use serde_json::json;

    use super::*;
    use crate::CatalogEntry;

    fn entry(state: PackageState) -> CatalogEntry {
        CatalogEntry {
            id: "antigravity".to_owned(),
            owner: "massorca".to_owned(),
            description: None,
            decl: KindDecl::from_json(
                r#"{"id":"antigravity","name":"Antigravity","program":["agy"]}"#,
            )
            .ok(),
            source: None,
            problems: Vec::new(),
            package: KindPackage {
                state,
                id: Some("massorca.antigravity".to_owned()),
                version: None,
            },
        }
    }

    /// The refusal names the agent by its display name; its code and data are unchanged.
    #[test]
    fn a_kind_whose_package_is_not_installed_is_refused_by_name() {
        let error = require_enabled(&entry(PackageState::Available)).expect_err("refused");
        assert_eq!(error.code, codes::AGENT_KIND_NOT_ENABLED);
        assert_eq!(
            error.message,
            "Antigravity is not installed yet; install or enable it in the Marketplace."
        );
        assert_eq!(
            error.data,
            Some(
                json!({ "kind": "antigravity", "package": "massorca.antigravity", "state": "available" })
            )
        );
    }

    #[test]
    fn a_kind_whose_package_is_off_is_refused_by_name() {
        let error = require_enabled(&entry(PackageState::Disabled)).expect_err("refused");
        assert_eq!(
            error.message,
            "Antigravity is turned off; install or enable it in the Marketplace."
        );
    }

    /// A Gentle Shell that only the registry's user `Path` lists (the bundled install, decision 0092) is listed as detected
    /// and starts on its launcher, as the extension's install check finds it (decision 0164). Without that folder it is
    /// neither detected nor startable.
    #[cfg(windows)]
    #[test]
    fn a_launcher_only_on_the_registry_user_path_is_listed_detected_and_started() {
        use std::ffi::OsString;

        use super::tests::service_searching;
        use crate::resolve::merge_search_path;

        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("bundle").join("bin");
        let process = dir.path().join("process");
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::create_dir_all(&process).unwrap();
        let launcher = bundle.join("gentle-shell.cmd");
        std::fs::write(&launcher, "@echo off\r\n").unwrap();
        let process_text = process.display().to_string();
        let user = bundle.display().to_string();
        let pathext = Some(".COM;.EXE;.BAT;.CMD".to_owned());
        let process_only = SearchEnv {
            path: Some(OsString::from(&process_text)),
            pathext: pathext.clone(),
        };
        let with_user_path = SearchEnv {
            path: Some(OsString::from(merge_search_path(
                &process_text,
                None,
                Some(&user),
            ))),
            pathext,
        };
        let is_launcher = |found: &str| found.eq_ignore_ascii_case(&launcher.to_string_lossy());

        let (without, _, _profile) = service_searching(
            Arc::new(crate::BuiltInPackages),
            VendorSearch::fixed(process_only),
        );
        let listed = without.kinds();
        let gentle = listed
            .kinds
            .iter()
            .find(|kind| kind.id == "gentle-shell")
            .expect("the built-in kind is listed");
        assert!(!gentle.detected, "{gentle:?}");
        assert!(without.startable_kind("gentle-shell").is_err());

        let (with, _, _profile) = service_searching(
            Arc::new(crate::BuiltInPackages),
            VendorSearch::fixed(with_user_path),
        );
        let listed = with.kinds();
        let gentle = listed
            .kinds
            .iter()
            .find(|kind| kind.id == "gentle-shell")
            .expect("the built-in kind is listed");
        assert!(gentle.detected, "{gentle:?}");
        assert!(
            gentle.program_path.as_deref().is_some_and(is_launcher),
            "{gentle:?}"
        );
        let (_, program) = with
            .startable_kind("gentle-shell")
            .expect("it starts on its launcher");
        assert!(is_launcher(&program.to_string_lossy()), "{program:?}");
    }
}

#[cfg(test)]
mod preview_tests {
    use super::*;

    #[test]
    fn a_preview_is_one_line_of_at_most_its_limit_and_absent_when_blank() {
        assert_eq!(
            preview_of("  done:\n  all   good \n"),
            Some("done: all good".to_owned())
        );
        assert_eq!(preview_of(" \n\t "), None);
        let long = "word ".repeat(100);
        let preview = preview_of(&long).unwrap();
        assert_eq!(preview.chars().count(), MAX_PREVIEW_CHARS);
        assert!(long.starts_with(&preview));
        let wide = "é".repeat(MAX_PREVIEW_CHARS + 5);
        assert_eq!(
            preview_of(&wide).unwrap().chars().count(),
            MAX_PREVIEW_CHARS
        );
    }
}

#[cfg(test)]
mod extension_runtime_tests {
    use super::*;
    use crate::extensions::{ExtensionInstruction, ExtensionOutputStyle, ExtensionSubagent};
    use crate::provided_env::ProvidedEnv;
    use zeroize::Zeroizing;

    struct FakeRuntime {
        extensions: AgentLaunchExtensions,
        dispatched: Mutex<Vec<HookContext>>,
    }

    impl ExtensionRuntime for FakeRuntime {
        fn launch_extensions(
            &self,
            _project_id: &str,
            grant: SecretGrant,
        ) -> Result<AgentLaunchExtensions, AgentError> {
            let mut out = self.extensions.clone();
            if !matches!(grant, SecretGrant::Provide) {
                out.provided_env = ProvidedEnv::default();
            }
            Ok(out)
        }

        fn subagents(&self) -> Vec<ExtensionSubagent> {
            self.extensions.subagents.clone()
        }

        fn dispatch_hook(&self, context: &HookContext) {
            lock(&self.dispatched).push(context.clone());
        }
    }

    #[test]
    fn instructions_for_includes_extensions_even_past_delegation_depth() {
        let (agents, _, profile) = super::tests::service_with(Arc::new(crate::BuiltInPackages));
        let decl = crate::built_ins()
            .into_iter()
            .find(|kind| kind.id == "claude")
            .unwrap();
        let mut no_probe = decl.clone();
        no_probe.instructions.as_mut().unwrap().supported_when = None;
        let ext = AgentLaunchExtensions {
            instructions: vec![ExtensionInstruction {
                id: "acme.a/rule".to_owned(),
                package_id: "acme.a".to_owned(),
                title: Some("Rule".to_owned()),
                content: "Always check types.".to_owned(),
            }],
            output_styles: vec![ExtensionOutputStyle {
                id: "acme.a/terse".to_owned(),
                package_id: "acme.a".to_owned(),
                name: "Terse".to_owned(),
                description: None,
                content: "Short replies.".to_owned(),
            }],
            subagents: vec![ExtensionSubagent {
                id: "acme.a/rev".to_owned(),
                package_id: "acme.a".to_owned(),
                name: "Reviewer".to_owned(),
                description: "Reviews diffs.".to_owned(),
                document: PathBuf::from("subagents/rev.md"),
                content: "Check correctness.".to_owned(),
            }],
            ..AgentLaunchExtensions::default()
        };

        let (at_root, withheld) = agents
            .instructions_for(&no_probe, profile.path(), 0, Some(&ext))
            .unwrap();
        assert_eq!(withheld, None);
        let at_root = at_root.unwrap();
        assert!(at_root.contains("massorca agent delegate"));
        assert!(at_root.contains("Always check types."));
        assert!(at_root.contains("Short replies."));
        assert!(at_root.contains("Reviewer (Reviews diffs.)"));

        let (past_depth, withheld_past) = agents
            .instructions_for(
                &no_probe,
                profile.path(),
                DELEGATION_DEPTH_DEFAULT,
                Some(&ext),
            )
            .unwrap();
        assert_eq!(withheld_past, None);
        let past_depth = past_depth.unwrap();
        assert!(!past_depth.contains("massorca agent delegate"));
        assert!(past_depth.contains("Always check types."));
    }

    #[test]
    fn contributed_subagents_and_hook_dispatch_require_valid_token() {
        let (agents, workspace_id, _profile) =
            super::tests::service_with(Arc::new(crate::BuiltInPackages));
        let runtime = Arc::new(FakeRuntime {
            extensions: AgentLaunchExtensions {
                subagents: vec![ExtensionSubagent {
                    id: "acme.a/rev".to_owned(),
                    package_id: "acme.a".to_owned(),
                    name: "Reviewer".to_owned(),
                    description: "Reviews.".to_owned(),
                    document: PathBuf::from("subagents/rev.md"),
                    content: "Review body".to_owned(),
                }],
                provided_env: ProvidedEnv::new(vec![(
                    "EXT_SECRET".to_owned(),
                    Zeroizing::new("secret-val".to_owned()),
                )]),
                ..AgentLaunchExtensions::default()
            },
            dispatched: Mutex::new(Vec::new()),
        });
        agents.set_extension_runtime(runtime.clone());
        assert_eq!(agents.contributed_subagents().len(), 1);
        assert!(
            agents
                .launch_extensions_for("p", SecretGrant::Withhold("no"))
                .unwrap()
                .unwrap()
                .provided_env
                .is_empty()
        );
        assert!(
            !agents
                .launch_extensions_for("p", SecretGrant::Provide)
                .unwrap()
                .unwrap()
                .provided_env
                .is_empty()
        );

        let session_id = new_id();
        agents
            .store()
            .insert_agent_session(&AgentSessionRow {
                id: session_id.clone(),
                kind: "claude".to_owned(),
                workspace_id: workspace_id.clone(),
                parent_id: None,
                title: None,
                read_only: false,
                agent_ref: None,
                terminal_id: None,
                request_id: None,
                created_at: now_ms(),
                exit: None,
                activity: None,
                result: None,
                brought_back_at: None,
                holds_secrets: false,
                mode: RunMode::default(),
                pending_permission_mode: None,
                retained: false,
                released_at: None,
                unlisted: false,
                side_question_of: None,
            })
            .unwrap();
        let decl = crate::built_ins()
            .into_iter()
            .find(|k| k.id == "claude")
            .unwrap();
        lock(&agents.inner.status).insert(
            session_id.clone(),
            LiveRun {
                token: "good-token".to_owned(),
                rules: HookRules::of(&decl),
                prompt: PromptRules::of(&decl),
                pending: None,
                pending_switch: None,
                typed_since_report: false,
                settle_until: None,
                switching: false,
                delivering: false,
                finished: false,
                account: None,
            },
        );
        agents.register_hook_meta(
            &session_id,
            HookRunMeta {
                kind: "claude".to_owned(),
                workspace_id,
                workspace_path: None,
                may_access_secrets: false,
                is_child: false,
                chat: false,
                has_vendor_start: true,
                has_vendor_prompt: true,
            },
        );

        let refused = agents.hook(&AgentHookParams {
            session: session_id.clone(),
            token: "wrong-token".to_owned(),
            event: "PostToolUse".to_owned(),
            payload: Some(r#"{"tool_name":"Bash"}"#.to_owned()),
        });
        assert!(refused.is_err());
        assert!(lock(&runtime.dispatched).is_empty());

        agents
            .hook(&AgentHookParams {
                session: session_id,
                token: "good-token".to_owned(),
                event: "PostToolUse".to_owned(),
                payload: Some(r#"{"tool_name":"Bash"}"#.to_owned()),
            })
            .expect("valid hook token succeeds");
        let events = lock(&runtime.dispatched);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event, ExtensionHookEvent::PostToolUse);
        assert_eq!(events[0].tool_name.as_deref(), Some("Bash"));
        assert!(!events[0].may_access_secrets);
    }

    fn spawn_stdin_sink(log_path: &Path) -> (PathBuf, Vec<String>) {
        #[cfg(windows)]
        {
            let script = format!(
                "while (($l = [Console]::In.ReadLine()) -ne $null) {{ [IO.File]::AppendAllText('{}', $l + \"`n\") }}",
                log_path.display().to_string().replace('\'', "''")
            );
            (
                PathBuf::from("powershell.exe"),
                vec!["-NoProfile".to_owned(), "-Command".to_owned(), script],
            )
        }
        #[cfg(not(windows))]
        {
            let script = format!(
                "cat > '{}'",
                log_path.display().to_string().replace('\'', "'\\''")
            );
            (PathBuf::from("sh"), vec!["-c".to_owned(), script])
        }
    }

    pub(super) fn insert_live_chat_row(agents: &Agents, workspace_id: &str, kind: &str) -> String {
        let session_id = new_id();
        agents
            .store()
            .insert_agent_session_with_origin(
                &AgentSessionRow {
                    id: session_id.clone(),
                    kind: kind.to_owned(),
                    workspace_id: workspace_id.to_owned(),
                    parent_id: None,
                    title: None,
                    read_only: false,
                    agent_ref: Some("ref-1".to_owned()),
                    terminal_id: None,
                    request_id: None,
                    created_at: now_ms(),
                    exit: None,
                    activity: None,
                    result: None,
                    brought_back_at: None,
                    holds_secrets: false,
                    mode: RunMode {
                        permission_mode: None,
                        source: Some(modes::SOURCE_VENDOR_DEFAULT.to_owned()),
                        confirmed: false,
                    },
                    pending_permission_mode: None,
                    retained: false,
                    released_at: None,
                    unlisted: false,
                    side_question_of: None,
                },
                &massorca_core_store::SessionOrigin::default(),
                Some("run-1"),
            )
            .unwrap();
        session_id
    }

    fn wait_for_log_match(path: &Path, needle: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(text) = std::fs::read_to_string(path)
                && text.contains(needle)
            {
                return text;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!(
            "timed out waiting for {needle:?} in {}; got: {:?}",
            path.display(),
            std::fs::read_to_string(path)
        );
    }

    #[test]
    fn live_chat_sessions_switch_permission_mode_without_restart_and_fallback_when_unsupported() {
        use crate::chat::adapter::ChatAdapter;

        let (agents, workspace_id, profile) = super::tests::service();
        let (events_tx, events_rx) = std::sync::mpsc::channel();
        agents.set_listener(Box::new(move |change| {
            let _ = events_tx.send(change);
        }));

        // 1. Live Claude chat session switches permission mode via control_request without NextResume.
        let claude_log = profile.path().join("claude-stdin.log");
        let (program, args) = spawn_stdin_sink(&claude_log);
        let claude_session = insert_live_chat_row(&agents, &workspace_id, "claude");
        let _claude_run = agents.spawn_test_chat_run(
            &claude_session,
            program,
            args,
            profile.path().to_path_buf(),
            Box::new(crate::chat::ClaudeAdapter::new()),
        );
        let res = agents
            .set_mode(&claude_session, "bypassPermissions", false)
            .expect("live claude chat switches mode");
        assert_eq!(res.applied, ModeApplied::Live);
        assert_eq!(
            res.session.permission_mode.as_deref(),
            Some("bypassPermissions")
        );
        assert_eq!(res.session.mode_source, Some(ModeSource::Chosen));
        assert!(!res.session.mode_confirmed);
        assert_eq!(res.session.pending_permission_mode, None);

        let log_text = wait_for_log_match(&claude_log, "\"set_permission_mode\"");
        assert!(
            log_text.contains("\"mode\":\"bypassPermissions\""),
            "expected bypassPermissions control_request in {log_text}"
        );

        let updated = events_rx
            .try_iter()
            .filter_map(|c| match c {
                Change::Updated(s) if s.id == claude_session => Some(s),
                _ => None,
            })
            .last()
            .expect("Change::Updated emitted for live chat mode switch");
        assert_eq!(
            updated.permission_mode.as_deref(),
            Some("bypassPermissions")
        );
        agents.stop(&claude_session, true).unwrap();

        // 2. Live Codex chat session switches permission mode in adapter state for next turn/start.
        let codex_log = profile.path().join("codex-stdin.log");
        let (program, args) = spawn_stdin_sink(&codex_log);
        let codex_session = insert_live_chat_row(&agents, &workspace_id, "codex");
        let mut codex_adapter = crate::chat::CodexAdapter::new();
        codex_adapter.launch_args(Vec::new());
        // Simulate an already-open thread on the adapter.
        codex_adapter.opening();
        codex_adapter.translate(r#"{"id":1,"result":{}}"#);
        codex_adapter.translate(r#"{"id":2,"result":{"thread":{"id":"thr-live"}}}"#);
        let _codex_run = agents.spawn_test_chat_run(
            &codex_session,
            program,
            args,
            profile.path().to_path_buf(),
            Box::new(codex_adapter),
        );
        let res = agents
            .set_mode(&codex_session, "full-access", false)
            .expect("live codex chat switches mode");
        assert_eq!(res.applied, ModeApplied::Live);
        assert_eq!(res.session.permission_mode.as_deref(), Some("full-access"));
        assert_eq!(res.session.pending_permission_mode, None);

        agents
            .prompt(&codex_session, "after mode switch", false)
            .expect("prompt after codex mode switch");
        let codex_text = wait_for_log_match(&codex_log, "turn/start");
        assert!(
            codex_text.contains("\"approvalPolicy\":\"never\"")
                && codex_text.contains("\"type\":\"dangerFullAccess\""),
            "turn/start should carry updated Codex policy: {codex_text}"
        );
        agents.stop(&codex_session, true).unwrap();

        // 3. Adapter returning None from encode_set_mode falls back to NextResume cleanly.
        let fallback_log = profile.path().join("fallback-stdin.log");
        let (program, args) = spawn_stdin_sink(&fallback_log);
        let fallback_session = insert_live_chat_row(&agents, &workspace_id, "claude");
        let _fallback_run = agents.spawn_test_chat_run(
            &fallback_session,
            program,
            args,
            profile.path().to_path_buf(),
            Box::new(crate::chat::TestAdapter::default()),
        );
        let res = agents
            .set_mode(&fallback_session, "plan", false)
            .expect("unsupported live switch falls back to NextResume");
        assert_eq!(res.applied, ModeApplied::NextResume);
        assert_eq!(res.session.permission_mode, None);
        assert_eq!(res.session.pending_permission_mode.as_deref(), Some("plan"));
        agents.stop(&fallback_session, true).unwrap();
    }

    fn spawn_claude_mode_responder(
        log_path: &Path,
        refuse_reason: Option<&str>,
    ) -> (PathBuf, Vec<String>) {
        let log = log_path.display().to_string();
        #[cfg(windows)]
        {
            let log_ps = log.replace('\'', "''");
            let reply_ps = match refuse_reason {
                None => r#"@{ type = 'control_response'; response = @{ subtype = 'success'; request_id = $j.request_id; response = @{ mode = $j.request.mode } } } | ConvertTo-Json -Compress -Depth 6"#.to_owned(),
                Some(reason) => format!(
                    "@{{ type = 'control_response'; response = @{{ subtype = 'error'; request_id = $j.request_id; error = '{}' }} }} | ConvertTo-Json -Compress -Depth 6",
                    reason.replace('\'', "''")
                ),
            };
            let script = format!(
                "while (($l = [Console]::In.ReadLine()) -ne $null) {{ [IO.File]::AppendAllText('{log_ps}', $l + \"`n\"); try {{ $j = $l | ConvertFrom-Json }} catch {{ $j = $null }}; if ($j -and $j.type -eq 'control_request' -and $j.request.subtype -eq 'set_permission_mode') {{ $resp = ({reply_ps}); [Console]::Out.WriteLine($resp); [Console]::Out.Flush() }} }}"
            );
            (
                PathBuf::from("powershell.exe"),
                vec!["-NoProfile".to_owned(), "-Command".to_owned(), script],
            )
        }
        #[cfg(not(windows))]
        {
            let log_sh = log.replace('\'', "'\\''");
            let reply_sh = match refuse_reason {
                None => r#"printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"mode":"ok"}}}\n' "$rid""#.to_owned(),
                Some(reason) => format!(
                    "printf '{{\"type\":\"control_response\",\"response\":{{\"subtype\":\"error\",\"request_id\":\"%s\",\"error\":\"{}\"}}}}\\n' \"$rid\"",
                    reason.replace('\'', "'\\''").replace('"', "\\\"")
                ),
            };
            let script = format!(
                "while IFS= read -r l; do printf '%s\\n' \"$l\" >> '{log_sh}'; case \"$l\" in *set_permission_mode*) rid=$(printf '%s' \"$l\" | sed -n 's/.*\"request_id\":\"\\([^\"]*\\)\".*/\\1/p'); {reply_sh} ;; esac; done"
            );
            (PathBuf::from("sh"), vec!["-c".to_owned(), script])
        }
    }

    fn write_legacy_claude_wrapper(dir: &Path, log_path: &Path) -> PathBuf {
        let log = log_path.display().to_string();
        #[cfg(windows)]
        {
            let log_ps = log.replace('\'', "''");
            let ps_path = dir.join("fake-claude.ps1");
            std::fs::write(
                &ps_path,
                format!(
                    "if ($args -contains '--version') {{ Write-Output '2.1.300 (Fake Claude)'; exit 0 }}; if ($args -contains '--help') {{ Write-Output 'usage: claude --permission-mode --append-system-prompt'; exit 0 }}; [IO.File]::AppendAllText('{log_ps}', ('ARGS:' + ($args -join ' ')) + \"`n\"); while (($l = [Console]::In.ReadLine()) -ne $null) {{ [IO.File]::AppendAllText('{log_ps}', ('STDIN:' + $l) + \"`n\") }}"
                ),
            )
            .unwrap();
            let cmd_path = dir.join("fake-claude.cmd");
            std::fs::write(
                &cmd_path,
                format!(
                    "@echo off\r\npowershell.exe -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                    ps_path.display()
                ),
            )
            .unwrap();
            cmd_path
        }
        #[cfg(not(windows))]
        {
            let log_sh = log.replace('\'', "'\\''");
            let sh_path = dir.join("fake-claude.sh");
            std::fs::write(
                &sh_path,
                format!(
                    "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = \"--version\" ]; then echo '2.1.300 (Fake Claude)'; exit 0; fi\n  if [ \"$a\" = \"--help\" ]; then echo 'usage: claude --permission-mode --append-system-prompt'; exit 0; fi\ndone\nprintf 'ARGS:%s\\n' \"$*\" >> '{log_sh}'\nwhile IFS= read -r l; do printf 'STDIN:%s\\n' \"$l\" >> '{log_sh}'; done\n"
                ),
            )
            .unwrap();
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&sh_path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&sh_path, perms).unwrap();
            sh_path
        }
    }

    fn wait_for_session_state(
        agents: &Agents,
        session: &str,
        pred: impl Fn(&AgentSession) -> bool,
    ) -> AgentSession {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(shown) = agents.show(session)
                && pred(&shown)
            {
                return shown;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!(
            "timed out waiting for session state on {session}; last: {:?}",
            agents.show(session)
        );
    }

    #[test]
    fn claude_chat_mode_switch_confirms_reverts_on_refusal_and_relaunches_when_bypass_requires_resume()
     {
        let (agents, workspace_id, profile) = super::tests::service_searching(
            std::sync::Arc::new(crate::BuiltInPackages),
            crate::VendorSearch::fixed(crate::SearchEnv::default()),
        );

        // 1. Live confirmation and bidirectional switching when `allow_bypass_flag` is enabled.
        let ok_log = profile.path().join("claude-ok.log");
        let (prog_ok, args_ok) = spawn_claude_mode_responder(&ok_log, None);
        let ok_session = insert_live_chat_row(&agents, &workspace_id, "claude");
        let _ok_run = agents.spawn_test_chat_run(
            &ok_session,
            prog_ok,
            args_ok,
            profile.path().to_path_buf(),
            Box::new(crate::chat::ClaudeAdapter::for_cli(true)),
        );
        let escalated = agents
            .set_mode(&ok_session, "bypassPermissions", false)
            .expect("live escalation starts");
        assert_eq!(escalated.applied, ModeApplied::Live);
        let confirmed = wait_for_session_state(&agents, &ok_session, |s| {
            s.mode_confirmed && s.permission_mode.as_deref() == Some("bypassPermissions")
        });
        assert!(confirmed.mode_confirmed);

        let downgraded = agents
            .set_mode(&ok_session, "auto", false)
            .expect("return from bypass starts");
        assert_eq!(downgraded.applied, ModeApplied::Live);
        wait_for_session_state(&agents, &ok_session, |s| {
            s.mode_confirmed && s.permission_mode.as_deref() == Some("auto")
        });
        agents.stop(&ok_session, true).unwrap();

        // 2. Refusal from CLI emits warning notice and reverts mode_confirmed / permission_mode (never stuck Requested).
        let err_log = profile.path().join("claude-err.log");
        let (prog_err, args_err) = spawn_claude_mode_responder(
            &err_log,
            Some("Cannot set permission mode to bypassPermissions"),
        );
        let err_session = insert_live_chat_row(&agents, &workspace_id, "claude");
        let _err_run = agents.spawn_test_chat_run(
            &err_session,
            prog_err,
            args_err,
            profile.path().to_path_buf(),
            Box::new(crate::chat::ClaudeAdapter::for_cli(true)),
        );
        let initial_mode = agents.show(&err_session).unwrap().permission_mode;
        let _ = agents
            .set_mode(&err_session, "bypassPermissions", false)
            .expect("live switch sent");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut saw_warning = false;
        while Instant::now() < deadline {
            let history = agents
                .chat_history(&massorca_protocol::methods::chat::ChatHistoryParams {
                    session: err_session.clone(),
                    before: None,
                    limit: Some(50),
                })
                .unwrap();
            let has_warn = history.items.iter().any(|item| {
                matches!(
                    &item.body,
                    massorca_protocol::methods::chat::ChatItemBody::Notice {
                        level: massorca_protocol::methods::chat::NoticeLevel::Warning,
                        text,
                    } if text.contains("Cannot set permission mode")
                )
            });
            let shown = agents.show(&err_session).unwrap();
            if has_warn && shown.permission_mode == initial_mode {
                saw_warning = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            saw_warning,
            "expected refusal warning notice and mode revert"
        );
        agents.stop(&err_session, true).unwrap();

        // 3. Legacy Claude CLI lacking --allow-dangerously-skip-permissions cleanly relaunches with --resume.
        struct ProfileOnlyKinds;
        impl crate::KindPackages for ProfileOnlyKinds {
            fn kinds(&self) -> Vec<crate::PackageKind> {
                Vec::new()
            }
        }
        let (legacy_agents, legacy_workspace, legacy_profile) = super::tests::service_searching(
            std::sync::Arc::new(ProfileOnlyKinds),
            crate::VendorSearch::fixed(crate::SearchEnv::default()),
        );
        let legacy_log = legacy_profile.path().join("claude-legacy.log");
        let wrapper = write_legacy_claude_wrapper(legacy_profile.path(), &legacy_log);
        crate::chat::version::allow_test_version_probe(&wrapper);
        let kinds_dir = legacy_profile.path().join("agents").join("kinds");
        std::fs::create_dir_all(&kinds_dir).unwrap();
        let legacy_kind = serde_json::json!({
            "id": "claude",
            "name": "Claude",
            "program": [wrapper.to_string_lossy()],
            "args": [],
            "prompt": { "mode": "argv", "mention": "@{path}" },
            "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
            "resume": ["--resume", "{ref}"],
            "instructions": {
                "args": ["--append-system-prompt", "{text}"],
                "supported_when": { "args": ["--help"], "contains": "--append-system-prompt" }
            },
            "chat": { "adapter": "claude-stream-json", "min_version": "2.1.258", "max_major": 2 },
            "permission_modes": [
                { "id": "auto", "label": "Auto", "args": ["--permission-mode", "auto"] },
                { "id": "bypassPermissions", "label": "Bypass", "args": ["--permission-mode", "bypassPermissions"], "bypass": true }
            ],
            "default_permission_mode": "auto"
        });
        std::fs::write(kinds_dir.join("claude.json"), legacy_kind.to_string()).unwrap();

        let started = legacy_agents
            .start_chat_session(
                AgentStartParams {
                    workspace: Some(legacy_workspace),
                    kind: "claude".to_owned(),
                    prompt: None,
                    title: None,
                    read_only: false,
                    request_id: None,
                    cols: None,
                    rows: None,
                    args: Vec::new(),
                    env: std::collections::BTreeMap::new(),
                    permission_mode: Some("auto".to_owned()),
                    model: None,
                    effort: None,
                    fast: None,
                    account: None,
                    trust_vendor_home: None,
                    unlisted: false,
                    side_question_of: None,
                    wire_prompt: None,
                },
                SecretGrant::Withhold("test"),
            )
            .expect("legacy claude chat start");
        let epoch_before = legacy_agents
            .store()
            .chat_journal_head(&started.id)
            .unwrap()
            .expect("journal before")
            .epoch;
        let _ = wait_for_log_match(&legacy_log, "--permission-mode auto");

        let relaunched = legacy_agents
            .set_mode_with_grant(
                &started.id,
                "bypassPermissions",
                false,
                SecretGrant::Withhold("test"),
            )
            .expect("clean resume relaunch to bypassPermissions");
        assert_eq!(relaunched.applied, ModeApplied::Live);
        assert_eq!(
            relaunched.session.permission_mode.as_deref(),
            Some("bypassPermissions")
        );
        assert!(relaunched.session.mode_confirmed);
        let resume_log = wait_for_log_match(&legacy_log, "--permission-mode bypassPermissions");
        assert!(
            resume_log.contains("--resume "),
            "relaunch should use --resume: {resume_log}"
        );
        let epoch_after = legacy_agents
            .store()
            .chat_journal_head(&started.id)
            .unwrap()
            .expect("journal after")
            .epoch;
        assert_eq!(
            epoch_before, epoch_after,
            "clean mode relaunch must preserve the chat journal epoch"
        );
        legacy_agents.stop(&started.id, true).unwrap();
    }

    #[test]
    fn antigravity_chat_session_receives_delegation_instructions_on_first_prompt() {
        struct ProfileOnlyKinds;
        impl crate::KindPackages for ProfileOnlyKinds {
            fn kinds(&self) -> Vec<crate::PackageKind> {
                Vec::new()
            }
        }
        let (agents, workspace_id, profile) = super::tests::service_searching(
            std::sync::Arc::new(ProfileOnlyKinds),
            crate::VendorSearch::fixed(crate::SearchEnv::default()),
        );
        let agy_log = profile.path().join("agy-acp.log");
        let log_str = agy_log.display().to_string();
        #[cfg(windows)]
        let wrapper = {
            let ps_path = profile.path().join("fake-agy.ps1");
            let log_ps = log_str.replace('\'', "''");
            std::fs::write(
                &ps_path,
                format!(
                    "$lines = @(); if ($args -contains '--version') {{ Write-Output '1.5.30'; exit 0 }}; while (($l = [Console]::In.ReadLine()) -ne $null) {{ [IO.File]::AppendAllText('{log_ps}', $l + \"`n\"); $j = $l | ConvertFrom-Json; if ($j.method -eq 'initialize') {{ $r = @{{ jsonrpc='2.0'; id=$j.id; result=@{{ protocolVersion=1 }} }} | ConvertTo-Json -Compress; [Console]::Out.WriteLine($r); [Console]::Out.Flush() }} elseif ($j.method -eq 'session/new') {{ $r = @{{ jsonrpc='2.0'; id=$j.id; result=@{{ sessionId='agy-conv-1' }} }} | ConvertTo-Json -Compress; [Console]::Out.WriteLine($r); [Console]::Out.Flush() }} elseif ($j.method -eq 'session/prompt') {{ $r = @{{ jsonrpc='2.0'; id=$j.id; result=@{{ stopReason='end_turn' }} }} | ConvertTo-Json -Compress; [Console]::Out.WriteLine($r); [Console]::Out.Flush() }} }}"
                ),
            )
            .unwrap();
            let cmd = profile.path().join("fake-agy.cmd");
            std::fs::write(
                &cmd,
                format!(
                    "@echo off\r\npowershell.exe -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                    ps_path.display()
                ),
            )
            .unwrap();
            cmd
        };
        #[cfg(not(windows))]
        let wrapper = {
            let sh_path = profile.path().join("fake-agy.sh");
            let log_sh = log_str.replace('\'', "'\\''");
            std::fs::write(
                &sh_path,
                format!(
                    "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = \"--version\" ]; then echo '1.5.30'; exit 0; fi\ndone\nwhile IFS= read -r l; do\n  printf '%s\\n' \"$l\" >> '{log_sh}'\n  id=$(printf '%s' \"$l\" | sed -n 's/.*\"id\":\\([0-9]*\\).*/\\1/p')\n  case \"$l\" in\n    *\"initialize\"*) printf '{{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{{\"protocolVersion\":1}}}}\\n' \"$id\" ;;\n    *\"session/new\"*) printf '{{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{{\"sessionId\":\"agy-conv-1\"}}}}\\n' \"$id\" ;;\n    *\"session/prompt\"*) printf '{{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{{\"stopReason\":\"end_turn\"}}}}\\n' \"$id\" ;;\n  esac\ndone\n"
                ),
            )
            .unwrap();
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&sh_path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&sh_path, perms).unwrap();
            sh_path
        };

        let kinds_dir = profile.path().join("agents").join("kinds");
        std::fs::create_dir_all(&kinds_dir).unwrap();
        let agy_kind = serde_json::json!({
            "id": "antigravity",
            "name": "Antigravity",
            "program": [wrapper.to_string_lossy()],
            "args": ["acp"],
            "chat": { "adapter": "antigravity-acp", "min_version": "0.0.0", "max_major": 99 },
            "prompt": { "mode": "none" },
            "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "conversationId" },
            "resume": ["--resume", "{ref}"]
        });
        std::fs::write(kinds_dir.join("antigravity.json"), agy_kind.to_string()).unwrap();
        crate::chat::version::allow_test_version_probe(&wrapper);

        let started = agents
            .start_chat_session(
                AgentStartParams {
                    workspace: Some(workspace_id),
                    kind: "antigravity".to_owned(),
                    prompt: Some("en una sesion hija manda con @claude a explorar".to_owned()),
                    title: None,
                    read_only: false,
                    request_id: None,
                    cols: None,
                    rows: None,
                    args: Vec::new(),
                    env: std::collections::BTreeMap::new(),
                    permission_mode: None,
                    model: None,
                    effort: None,
                    fast: None,
                    account: None,
                    trust_vendor_home: None,
                    unlisted: false,
                    side_question_of: None,
                    wire_prompt: None,
                },
                SecretGrant::Withhold("test"),
            )
            .expect("antigravity chat starts");

        let log_text = wait_for_log_match(&agy_log, "session/prompt");
        assert!(
            log_text.contains("massorca agent delegate")
                && log_text.contains("--kind")
                && log_text.contains("en una sesion hija manda con @claude a explorar"),
            "expected delegation instructions injected into first antigravity session/prompt: {log_text}"
        );
        agents.stop(&started.id, true).unwrap();
    }

    #[test]
    fn forget_cascades_descendants_post_order_refuses_running_child_and_closes_terminals() {
        use massorca_core_terminal::CreateSpec;
        use massorca_core_terminal::pty::PtySize;
        use std::sync::{Arc, Mutex};

        let (agents, workspace_id, profile) = super::tests::service();
        let forgotten = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&forgotten);
        agents.set_listener(Box::new(move |change| {
            if let Change::Forgotten(id) = change {
                recorded.lock().unwrap().push(id);
            }
        }));

        let make_terminal = |title: &str| {
            let info = agents
                .terminals()
                .create(CreateSpec {
                    cwd: profile.path().to_path_buf(),
                    workspace_id: workspace_id.clone(),
                    shell: None,
                    env: BTreeMap::new(),
                    size: PtySize { cols: 80, rows: 24 },
                    title: Some(title.to_owned()),
                    request_id: None,
                    holds_secrets: false,
                })
                .expect("create terminal");
            info.id
        };
        let insert_row = |id: &str, parent_id: Option<&str>, terminal_id: String, exited: bool| {
            let row = AgentSessionRow {
                id: id.to_owned(),
                kind: "fake".to_owned(),
                workspace_id: workspace_id.clone(),
                parent_id: parent_id.map(str::to_owned),
                title: None,
                read_only: parent_id.is_some(),
                agent_ref: None,
                terminal_id: Some(terminal_id),
                request_id: None,
                created_at: now_ms(),
                exit: exited.then(|| RunExit {
                    code: Some(0),
                    signal: None,
                    reason: RunExitReason::Exited,
                    at: now_ms(),
                }),
                activity: None,
                result: None,
                brought_back_at: None,
                holds_secrets: false,
                mode: RunMode::default(),
                pending_permission_mode: None,
                retained: false,
                released_at: None,
                unlisted: false,
                side_question_of: None,
            };
            agents.store().insert_agent_session(&row).unwrap();
            std::fs::create_dir_all(paths::run_dir(profile.path(), id)).unwrap();
        };

        let parent_term = make_terminal("parent");
        let child_term = make_terminal("child");
        let grandchild_term = make_terminal("grandchild");
        let _ = agents.terminals().kill(&parent_term, true);
        let _ = agents.terminals().kill(&child_term, true);

        insert_row("parent-1", None, parent_term.clone(), true);
        insert_row("child-1", Some("parent-1"), child_term.clone(), true);
        insert_row(
            "grandchild-1",
            Some("child-1"),
            grandchild_term.clone(),
            false,
        );

        // Live descendant causes forget to fail with AGENT_BUSY BEFORE deleting anything.
        let busy = agents.forget("parent-1").unwrap_err();
        assert_eq!(busy.code, codes::AGENT_BUSY);
        assert!(
            agents
                .store()
                .get_agent_session("parent-1")
                .unwrap()
                .is_some()
        );
        assert!(
            agents
                .store()
                .get_agent_session("child-1")
                .unwrap()
                .is_some()
        );
        assert!(
            agents
                .store()
                .get_agent_session("grandchild-1")
                .unwrap()
                .is_some()
        );
        assert!(forgotten.lock().unwrap().is_empty());

        // Stop descendants first, then forget cascades leaves-first and closes every terminal.
        agents.stop_tree_post_order("parent-1", true).unwrap();
        let root_forgotten = agents.forget("parent-1").unwrap();
        assert_eq!(root_forgotten.id, "parent-1");
        assert!(
            agents
                .store()
                .get_agent_session("parent-1")
                .unwrap()
                .is_none()
        );
        assert!(
            agents
                .store()
                .get_agent_session("child-1")
                .unwrap()
                .is_none()
        );
        assert!(
            agents
                .store()
                .get_agent_session("grandchild-1")
                .unwrap()
                .is_none()
        );
        assert!(!paths::run_dir(profile.path(), "parent-1").exists());
        assert!(!paths::run_dir(profile.path(), "child-1").exists());
        assert!(!paths::run_dir(profile.path(), "grandchild-1").exists());
        assert!(agents.terminals().get(&parent_term).is_err());
        assert!(agents.terminals().get(&child_term).is_err());
        assert!(agents.terminals().get(&grandchild_term).is_err());
        assert_eq!(
            *forgotten.lock().unwrap(),
            vec![
                "grandchild-1".to_owned(),
                "child-1".to_owned(),
                "parent-1".to_owned(),
            ]
        );
    }

    #[test]
    fn inherited_search_env_populates_vendor_search_path_and_windows_pathext() {
        use super::tests::service_searching;
        let vendor_bin = if cfg!(windows) {
            r"C:\CustomTools;C:\Nodejs"
        } else {
            "/custom/tools:/usr/local/bin"
        };
        let search = VendorSearch::fixed(SearchEnv {
            path: Some(std::ffi::OsString::from(vendor_bin)),
            pathext: None,
        });
        let (agents, _ws, _profile) = service_searching(Arc::new(crate::BuiltInPackages), search);

        let (inherited_path, pathext) = agents.inherited_search_env();
        assert_eq!(inherited_path.as_deref(), Some(vendor_bin));
        if cfg!(windows) {
            let ext = pathext.as_ref().expect("Windows PATHEXT must be populated");
            assert!(ext.contains(".CMD"));
            assert!(ext.contains(".EXE"));
        }

        let mut plan = LaunchPlan {
            program: PathBuf::from("codex"),
            args: Vec::new(),
            env: BTreeMap::new(),
            remove_env: vec!["PATHEXT".to_owned()],
            files: Vec::new(),
            agent_ref: None,
            pending_prompt: None,
            holds_secrets: false,
            mcp_servers: Vec::new(),
            subagents: Vec::new(),
        };
        Agents::apply_launch_search_env(&mut plan, inherited_path.as_deref(), pathext.as_deref());
        assert_eq!(
            plan.env.get("PATH").map(|v| v.as_str()),
            Some(vendor_bin),
            "launch env must inherit merged VendorSearch PATH even when massorca_bin has no parent"
        );
        if cfg!(windows) {
            assert!(plan.env.contains_key("PATHEXT"));
            assert!(
                !plan
                    .remove_env
                    .iter()
                    .any(|k| k.eq_ignore_ascii_case("PATHEXT"))
            );
        }
    }

    #[test]
    fn retire_idle_session_preserves_done_outcome_success_and_exited_reason() {
        use super::tests::service;
        use massorca_protocol::methods::agents::Outcome;
        let (agents, workspace_id, _profile) = service();
        let term = agents
            .terminals()
            .create(CreateSpec {
                workspace_id: workspace_id.clone(),
                cwd: std::env::temp_dir(),
                shell: None,
                env: BTreeMap::new(),
                size: PtySize { cols: 80, rows: 24 },
                title: Some("worker".to_owned()),
                request_id: None,
                holds_secrets: false,
            })
            .expect("terminal");

        let row = AgentSessionRow {
            id: "s-retire".to_owned(),
            kind: "codex".to_owned(),
            workspace_id,
            parent_id: None,
            title: Some("worker".to_owned()),
            read_only: false,
            agent_ref: None,
            terminal_id: Some(term.id.clone()),
            request_id: None,
            created_at: now_ms(),
            exit: None,
            activity: Some(StoredActivity {
                state: "done".to_owned(),
                outcome: Some("success".to_owned()),
                source: "hook".to_owned(),
                at: 5,
                seen_at: None,
            }),
            result: Some("done ok".to_owned()),
            brought_back_at: None,
            holds_secrets: false,
            mode: RunMode::default(),
            pending_permission_mode: None,
            retained: false,
            released_at: None,
            unlisted: true,
            side_question_of: None,
        };
        agents.store().insert_agent_session(&row).unwrap();

        let retired = agents
            .retire_idle_session("s-retire")
            .expect("retire idle session");
        assert_eq!(retired.execution.state, TerminalState::Exited);
        assert_eq!(
            retired.execution.exit.as_ref().map(|e| e.reason),
            Some(ExitReason::Exited),
            "graceful retirement must record ExitReason::Exited, not Killed"
        );
        assert_eq!(
            retired.activity.as_ref().map(|a| (a.state, a.outcome)),
            Some((ActivityState::Done, Some(Outcome::Success))),
            "graceful retirement must preserve Done/Success"
        );
        let _ = agents.terminals().close(&term.id);
    }

    #[test]
    fn read_only_flat_start_defaults_to_read_only_mode_and_refuses_writing_modes_on_start_set_mode_and_resume()
     {
        struct ProfileOnlyKinds;
        impl crate::KindPackages for ProfileOnlyKinds {
            fn kinds(&self) -> Vec<crate::PackageKind> {
                Vec::new()
            }
        }
        let (agents, workspace_id, profile) = super::tests::service_searching(
            std::sync::Arc::new(ProfileOnlyKinds),
            crate::VendorSearch::fixed(crate::SearchEnv::default()),
        );

        #[cfg(windows)]
        let prog = {
            let ps_path = profile.path().join("gro-worker.ps1");
            std::fs::write(&ps_path, "Start-Sleep -Seconds 30").unwrap();
            let cmd = profile.path().join("gro-worker.cmd");
            std::fs::write(
                &cmd,
                format!(
                    "@echo off\r\npowershell.exe -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                    ps_path.display()
                ),
            )
            .unwrap();
            cmd
        };
        #[cfg(not(windows))]
        let prog = {
            let sh_path = profile.path().join("gro-worker.sh");
            std::fs::write(&sh_path, "#!/bin/sh\nsleep 30\n").unwrap();
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&sh_path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&sh_path, perms).unwrap();
            sh_path
        };

        let transcripts = profile.path().join("transcripts");
        std::fs::create_dir_all(&transcripts).unwrap();
        let kinds_dir = profile.path().join("agents").join("kinds");
        std::fs::create_dir_all(&kinds_dir).unwrap();
        std::fs::write(
            kinds_dir.join("codex.json"),
            json!({
                "id": "codex",
                "name": "Codex",
                "program": [prog.to_string_lossy()],
                "prompt": { "mode": "argv" },
                "status": { "mechanism": "none" },
                "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
                "resume": ["--resume", "{ref}"],
                "resume_transcript": {
                    "dir": transcripts.to_string_lossy(),
                    "glob": "{ref}.jsonl"
                },
                "permission_modes": [
                    { "id": "auto", "label": "Auto", "args": ["--sandbox", "workspace-write"] },
                    { "id": "read-only", "label": "Read-only", "args": ["--sandbox", "read-only"] },
                    { "id": "read-only-never", "label": "Read-only never", "args": ["--sandbox", "read-only", "--ask-for-approval", "never"] },
                    { "id": "full-access", "label": "Full access", "args": ["--dangerously-bypass-approvals-and-sandbox"], "bypass": true }
                ],
                "default_permission_mode": "auto"
            })
            .to_string(),
        )
        .unwrap();

        let make_start = |mode: Option<&str>| AgentStartParams {
            account: None,
            workspace: Some(workspace_id.clone()),
            kind: "codex".to_owned(),
            prompt: None,
            args: Vec::new(),
            env: BTreeMap::new(),
            read_only: true,
            title: None,
            cols: None,
            rows: None,
            request_id: None,
            permission_mode: mode.map(str::to_owned),
            model: None,
            effort: None,
            fast: None,
            trust_vendor_home: None,
            unlisted: false,
            side_question_of: None,
            wire_prompt: None,
        };

        // 1. Flat start with read_only: true refuses explicit writing/bypass modes.
        for writing in ["auto", "full-access"] {
            let err = agents
                .start(make_start(Some(writing)), SecretGrant::Withhold("test"))
                .unwrap_err();
            assert_eq!(err.code, codes::AGENT_MODE_UNAVAILABLE, "{writing}: {err}");
        }

        // 2. Flat start with read_only: true and permission_mode: None picks preferred_read_only_mode ("read-only").
        let started = agents
            .start(make_start(None), SecretGrant::Withhold("test"))
            .expect("read-only start chooses preferred read-only mode");
        assert!(started.read_only);
        assert_eq!(started.permission_mode.as_deref(), Some("read-only"));

        // 3. set_mode refuses switching a read-only session to writing/bypass modes, allows read-only modes.
        for writing in ["auto", "full-access"] {
            let err = agents.set_mode(&started.id, writing, false).unwrap_err();
            assert_eq!(err.code, codes::AGENT_MODE_UNAVAILABLE, "{writing}: {err}");
        }
        let switched = agents
            .set_mode(&started.id, "read-only-never", false)
            .expect("switching between read-only modes is allowed");
        assert_eq!(switched.applied, ModeApplied::NextResume);
        assert_eq!(
            switched.session.pending_permission_mode.as_deref(),
            Some("read-only-never")
        );

        // Stop session and create its transcript so resume_at can run.
        agents.stop(&started.id, true).unwrap();
        let agent_ref = started.agent_ref.clone().unwrap();
        std::fs::write(transcripts.join(format!("{agent_ref}.jsonl")), "{}\n").unwrap();

        // 4. resume_at refuses explicit writing/bypass modes on a read-only session.
        for writing in ["auto", "full-access"] {
            let err = agents
                .resume_at(
                    &started.id,
                    Some(writing),
                    SecretGrant::Withhold("test"),
                    None,
                    None,
                )
                .unwrap_err();
            assert_eq!(err.code, codes::AGENT_MODE_UNAVAILABLE, "{writing}: {err}");
        }

        // 5. resume_at with permission_mode: None forces preferred_read_only_mode even if stored/pending mode was writing/none.
        agents
            .store()
            .set_agent_session_mode(
                &started.id,
                &RunMode {
                    permission_mode: Some("auto".to_owned()),
                    source: Some(modes::SOURCE_CHOSEN.to_owned()),
                    confirmed: true,
                },
            )
            .unwrap();
        agents
            .store()
            .set_agent_session_pending_mode(&started.id, Some("full-access"))
            .unwrap();
        let resumed = agents
            .resume_at(&started.id, None, SecretGrant::Withhold("test"), None, None)
            .expect("resume forces preferred read-only mode");
        assert_eq!(resumed.permission_mode.as_deref(), Some("read-only"));
        assert_eq!(resumed.pending_permission_mode, None);
        agents.stop(&resumed.id, true).unwrap();
    }

    #[test]
    fn start_teamwork_session_is_flat_checks_caller_env_and_injects_teamwork_env() {
        struct ProfileOnlyKinds;
        impl crate::KindPackages for ProfileOnlyKinds {
            fn kinds(&self) -> Vec<crate::PackageKind> {
                Vec::new()
            }
        }
        let (agents, ws_id, profile) = super::tests::service_searching(
            std::sync::Arc::new(ProfileOnlyKinds),
            crate::VendorSearch::fixed(crate::SearchEnv::default()),
        );
        let kinds = profile.path().join("agents").join("kinds");
        std::fs::create_dir_all(&kinds).unwrap();
        let env_dump = profile.path().join("tw_env.txt");
        #[cfg(windows)]
        let prog = {
            let dump_ps = env_dump.to_string_lossy().replace('\'', "''");
            let ps_path = profile.path().join("tw_probe.ps1");
            std::fs::write(
                &ps_path,
                format!(
                    "Set-Content -NoNewline -LiteralPath '{dump_ps}' ($env:MASSORCA_RUN_ID + '|' + $env:MASSORCA_TASK_ID + '|' + $env:MASSORCA_DISPATCH_ID + '|' + $env:MASSORCA_ROLE)\r\n\
                     Start-Sleep -Seconds 30\r\n"
                ),
            )
            .unwrap();
            let cmd = profile.path().join("tw_probe.cmd");
            std::fs::write(
                &cmd,
                format!(
                    "@echo off\r\npowershell.exe -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                    ps_path.display()
                ),
            )
            .unwrap();
            cmd
        };
        #[cfg(not(windows))]
        let prog = {
            let sh_path = profile.path().join("tw_probe.sh");
            std::fs::write(
                &sh_path,
                format!(
                    "#!/bin/sh\nprintf '%s|%s|%s|%s' \"$MASSORCA_RUN_ID\" \"$MASSORCA_TASK_ID\" \"$MASSORCA_DISPATCH_ID\" \"$MASSORCA_ROLE\" > \"{}\"\nsleep 30\n",
                    env_dump.to_string_lossy()
                ),
            )
            .unwrap();
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&sh_path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&sh_path, perms).unwrap();
            sh_path
        };
        std::fs::write(
            kinds.join("tw-probe.json"),
            json!({
                "id": "tw-probe",
                "name": "TW Probe",
                "program": [prog.to_string_lossy()],
                "prompt": { "mode": "argv" },
                "status": { "mechanism": "none" },
                "permission_modes": [
                    { "id": "plan", "label": "Plan", "args": ["--mode", "plan"] },
                    { "id": "auto", "label": "Auto", "args": ["--mode", "auto"] }
                ],
                "default_permission_mode": "auto"
            })
            .to_string(),
        )
        .unwrap();

        let project_id = agents
            .store()
            .get_workspace(&ws_id)
            .unwrap()
            .unwrap()
            .project_id;
        let scoped = agents.for_caller(Some(Arc::new(crate::RunIdentity {
            session: "caller-coord".to_owned(),
            workspace: ws_id.clone(),
            project: project_id,
            workspace_only: true,
        })));

        let mut bad_caller_env = BTreeMap::new();
        bad_caller_env.insert("MASSORCA_RUN_ID".to_owned(), "spoof".to_owned());
        let bad = scoped
            .start_teamwork_session(
                AgentStartParams {
                    account: None,
                    workspace: Some(ws_id.clone()),
                    kind: "tw-probe".to_owned(),
                    prompt: None,
                    args: Vec::new(),
                    env: bad_caller_env,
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
                },
                BTreeMap::new(),
                SecretGrant::Provide,
                false,
            )
            .unwrap_err();
        assert_eq!(bad.code, codes::REQUEST_INVALID_PARAMS);

        let mut tw_env = BTreeMap::new();
        tw_env.insert("MASSORCA_RUN_ID".to_owned(), "run-tw-1".to_owned());
        tw_env.insert("MASSORCA_TASK_ID".to_owned(), "task-tw-1".to_owned());
        tw_env.insert("MASSORCA_DISPATCH_ID".to_owned(), "disp-tw-1".to_owned());
        tw_env.insert("MASSORCA_ROLE".to_owned(), "explorer".to_owned());

        let started = scoped
            .start_teamwork_session(
                AgentStartParams {
                    account: None,
                    workspace: Some(ws_id),
                    kind: "tw-probe".to_owned(),
                    prompt: Some("Read PROMPT.md".to_owned()),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                    read_only: true,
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
                },
                tw_env,
                SecretGrant::Provide,
                false,
            )
            .expect("start_teamwork_session succeeds");
        assert!(started.parent_id.is_none(), "teamwork session must be flat");
        assert!(started.read_only);
        assert_eq!(started.permission_mode.as_deref(), Some("plan"));
        assert!(started.secrets_withheld.is_some());

        let deadline = Instant::now() + Duration::from_secs(10);
        let dumped = loop {
            if let Ok(text) = std::fs::read_to_string(&env_dump)
                && text.contains("run-tw-1")
            {
                break text;
            }
            assert!(Instant::now() < deadline, "timed out waiting for tw_env");
            thread::sleep(Duration::from_millis(25));
        };
        assert_eq!(dumped, "run-tw-1|task-tw-1|disp-tw-1|explorer");
        // While the hookless (`status.mechanism: "none"`) terminal session is alive, it MUST be
        // counted by `active_working_session_kinds` / `active_working_kind_counts` so routing
        // balances load away from it; once stopped, its load drops back to zero.
        let active_kinds = agents.active_working_session_kinds();
        assert_eq!(
            active_kinds.get(&started.id).map(String::as_str),
            Some("tw-probe")
        );
        assert_eq!(
            agents.active_working_kind_counts().get("tw-probe"),
            Some(&1)
        );

        let _ = agents.stop(&started.id, true);
        let stop_deadline = Instant::now() + Duration::from_secs(5);
        while agents
            .active_working_session_kinds()
            .contains_key(&started.id)
            && Instant::now() < stop_deadline
        {
            thread::sleep(Duration::from_millis(25));
        }
        assert!(
            !agents
                .active_working_session_kinds()
                .contains_key(&started.id),
            "stopped hookless terminal session must leave active_working_session_kinds"
        );
    }

    #[test]
    fn start_teamwork_session_prefers_chat_mode_while_staying_flat_and_unlisted() {
        struct ProfileOnlyKinds;
        impl crate::KindPackages for ProfileOnlyKinds {
            fn kinds(&self) -> Vec<crate::PackageKind> {
                Vec::new()
            }
        }
        let (agents, ws_id, profile) = super::tests::service_searching(
            std::sync::Arc::new(ProfileOnlyKinds),
            crate::VendorSearch::fixed(crate::SearchEnv::default()),
        );
        let kinds = profile.path().join("agents").join("kinds");
        std::fs::create_dir_all(&kinds).unwrap();

        #[cfg(windows)]
        let prog = {
            let ps_path = profile.path().join("tw_chat_probe.ps1");
            std::fs::write(
                &ps_path,
                "if ($args -contains '--version') { Write-Output '2.0.0'; exit 0 }\r\n\
                 Start-Sleep -Seconds 30\r\n",
            )
            .unwrap();
            let cmd = profile.path().join("tw_chat_probe.cmd");
            std::fs::write(
                &cmd,
                format!(
                    "@echo off\r\npowershell.exe -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                    ps_path.display()
                ),
            )
            .unwrap();
            cmd
        };
        #[cfg(not(windows))]
        let prog = {
            let sh_path = profile.path().join("tw_chat_probe.sh");
            std::fs::write(
                &sh_path,
                "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '2.0.0'; exit 0; fi\nsleep 30\n",
            )
            .unwrap();
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&sh_path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&sh_path, perms).unwrap();
            sh_path
        };

        crate::chat::version::allow_test_version_probe(&prog);
        std::fs::write(
            kinds.join("tw-chat.json"),
            json!({
                "id": "tw-chat",
                "name": "TW Chat",
                "program": [prog.to_string_lossy()],
                "args": [],
                "prompt": { "mode": "argv" },
                "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
                "resume": ["--resume", "{ref}"],
                "chat": { "adapter": "claude-stream-json", "min_version": "0.0.0", "max_major": 99 }
            })
            .to_string(),
        )
        .unwrap();

        let mut tw_env = BTreeMap::new();
        tw_env.insert("MASSORCA_RUN_ID".to_owned(), "run-tw-chat".to_owned());
        tw_env.insert("MASSORCA_ROLE".to_owned(), "worker".to_owned());

        let started = agents
            .start_teamwork_session(
                AgentStartParams {
                    account: None,
                    workspace: Some(ws_id),
                    kind: "tw-chat".to_owned(),
                    prompt: Some("Read PROMPT.md".to_owned()),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                    read_only: false,
                    title: Some("[worker] Chat test".to_owned()),
                    cols: None,
                    rows: None,
                    request_id: None,
                    permission_mode: None,
                    model: None,
                    effort: None,
                    fast: None,
                    trust_vendor_home: None,
                    unlisted: true,
                    side_question_of: None,
                    wire_prompt: None,
                },
                tw_env,
                SecretGrant::Withhold("test"),
                false,
            )
            .expect("chat-capable teamwork session starts");

        assert_eq!(started.run, massorca_protocol::methods::chat::RunType::Chat);
        assert!(started.terminal_id.is_none());
        assert!(
            started.parent_id.is_none(),
            "teamwork session must stay flat"
        );
        assert!(
            started.unlisted,
            "teamwork worker session must stay unlisted"
        );
        assert!(
            agents.chat_last_output_at_ms(&started.id).is_some(),
            "live chat teamwork session must expose last_output_at_ms for stall watchdogs"
        );

        let _ = agents.stop(&started.id, true);
    }

    #[test]
    fn start_teamwork_session_read_only_bypass_and_resume_rules() {
        struct ProfileOnlyKinds;
        impl crate::KindPackages for ProfileOnlyKinds {
            fn kinds(&self) -> Vec<crate::PackageKind> {
                Vec::new()
            }
        }
        let (agents, ws_id, profile) = super::tests::service_searching(
            std::sync::Arc::new(ProfileOnlyKinds),
            crate::VendorSearch::fixed(crate::SearchEnv::default()),
        );
        let kinds = profile.path().join("agents").join("kinds");
        std::fs::create_dir_all(&kinds).unwrap();
        #[cfg(windows)]
        let prog = {
            let ps_path = profile.path().join("tw_ro_bypass.ps1");
            std::fs::write(&ps_path, "Start-Sleep -Seconds 30\r\n").unwrap();
            let cmd = profile.path().join("tw_ro_bypass.cmd");
            std::fs::write(
                &cmd,
                format!(
                    "@echo off\r\npowershell.exe -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                    ps_path.display()
                ),
            )
            .unwrap();
            cmd
        };
        #[cfg(not(windows))]
        let prog = {
            let sh_path = profile.path().join("tw_ro_bypass.sh");
            std::fs::write(&sh_path, "#!/bin/sh\nsleep 30\n").unwrap();
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&sh_path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&sh_path, perms).unwrap();
            sh_path
        };
        std::fs::write(
            kinds.join("tw-ro-bypass.json"),
            json!({
                "id": "tw-ro-bypass",
                "name": "TW Read-Only Bypass",
                "program": [prog.to_string_lossy()],
                "prompt": { "mode": "argv" },
                "session_ref": { "assign": ["--session-id", "{ref}"], "learn": "session_id" },
                "resume": ["--resume", "{ref}"],
                "status": { "mechanism": "none" },
                "permission_modes": [
                    { "id": "plan", "label": "Plan", "args": ["--mode", "plan"] },
                    { "id": "auto", "label": "Auto", "args": ["--mode", "auto"] },
                    { "id": "always-proceed", "label": "Always Proceed", "args": ["--dangerously-skip-permissions"], "bypass": true }
                ],
                "default_permission_mode": "auto"
            })
            .to_string(),
        )
        .unwrap();

        let make_params = |mode: &str| AgentStartParams {
            account: None,
            workspace: Some(ws_id.clone()),
            kind: "tw-ro-bypass".to_owned(),
            prompt: Some("Read PROMPT.md".to_owned()),
            args: Vec::new(),
            env: BTreeMap::new(),
            read_only: true,
            title: None,
            cols: None,
            rows: None,
            request_id: None,
            permission_mode: Some(mode.to_owned()),
            model: None,
            effort: None,
            fast: None,
            trust_vendor_home: None,
            unlisted: true,
            side_question_of: None,
            wire_prompt: None,
        };

        let disallowed = agents
            .start_teamwork_session(
                make_params("always-proceed"),
                BTreeMap::new(),
                SecretGrant::Withhold("test"),
                false,
            )
            .unwrap_err();
        assert_eq!(disallowed.code, codes::AGENT_MODE_UNAVAILABLE);

        let non_bypass_write = agents
            .start_teamwork_session(
                make_params("auto"),
                BTreeMap::new(),
                SecretGrant::Withhold("test"),
                true,
            )
            .unwrap_err();
        assert_eq!(non_bypass_write.code, codes::AGENT_MODE_UNAVAILABLE);

        let started = agents
            .start_teamwork_session(
                make_params("always-proceed"),
                BTreeMap::new(),
                SecretGrant::Withhold("test"),
                true,
            )
            .expect("read-only bypass teamwork session starts when explicitly allowed");
        assert!(started.read_only);
        assert_eq!(started.permission_mode.as_deref(), Some("always-proceed"));

        let switch_err = agents
            .set_mode_with_grant(&started.id, "auto", true, SecretGrant::Withhold("test"))
            .unwrap_err();
        assert_eq!(switch_err.code, codes::AGENT_MODE_UNAVAILABLE);

        agents.stop(&started.id, true).expect("stop ro bypass");
        let explicit_write_resume = agents
            .resume_at(
                &started.id,
                Some("auto"),
                SecretGrant::Withhold("test"),
                None,
                None,
            )
            .unwrap_err();
        assert_eq!(explicit_write_resume.code, codes::AGENT_MODE_UNAVAILABLE);

        // Decision 0083: implicit resume never keeps a bypass mode silently, so read-only falls back to `plan`.
        let resumed = agents
            .resume_at(&started.id, None, SecretGrant::Withhold("test"), None, None)
            .expect("implicit resume drops bypass and falls back to plan");
        assert!(resumed.read_only);
        assert_eq!(resumed.permission_mode.as_deref(), Some("plan"));
        let _ = agents.stop(&resumed.id, true);
    }
}
