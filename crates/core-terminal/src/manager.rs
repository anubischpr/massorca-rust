//! `TerminalManager`: the service's terminals, their output and their attachments (decision 0033).
//!
//! Per terminal, a reader thread feeds the screen, the ring and the attachments under the
//! terminal's lock, and a waiter thread records the exit. Lock order: registry and terminal
//! locks are never held together; a terminal lock may be held while taking an attachment
//! queue lock, never the reverse. Nothing that can block (PTY writes, resize, close) runs
//! under a terminal lock.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::io::{self, Read};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::attach::{
    AttachItem, AttachMode, AttachShared, Attachment, MAX_ATTACHMENTS, QueryAnswers,
};
use crate::long_path::{self, DirCheckError};
use crate::process_tree::ProcessTree;
use crate::pty::{self, ExitInfo, PtyChild, PtyError, PtyMaster, PtyReader, PtySize, SpawnSpec};
pub use crate::queries::TerminalTheme;
use crate::queries::{Query, QueryScanner, ThemeCell, capability_reply, colour_reply};
use crate::readiness::{
    DEFAULT_READINESS_TIMEOUT, ReadinessScanner, ReadinessState, ReadyWait, StartupBarrier,
    StartupSpec,
};
use crate::ring::{ByteRing, RING_CAPACITY};
use crate::screen::{FrozenScreen, SCROLLBACK_ROWS, Screen};
use crate::shell::{
    EnvSnapshot, ShellKind, TerminalEnv, build_environment, default_shell, resolve_program,
};
use crate::terminal_path::{PathSource, start_environment};
use massorca_host_stats::{MemorySample, ProcessTable};

/// Largest input accepted per call (0033).
pub const MAX_INPUT_BYTES: usize = 1024 * 1024;
const READ_CHUNK: usize = 64 * 1024;
/// How long the exit waits for the reader to reach end of output once the terminal is
/// closed (0030). Windows ends the output only when the pseudoconsole closes, so it
/// waits for the close to flush; on Unix end of output comes when the last holder of the
/// terminal goes, and a background process may hold it for good.
#[cfg(windows)]
const DRAIN_LIMIT: Duration = Duration::from_secs(5);
#[cfg(not(windows))]
const DRAIN_LIMIT: Duration = Duration::from_millis(500);
/// How long a kill waits for the exit after the tree is killed: the reap plus the drain,
/// so a kill returns the recorded exit.
const KILL_EXIT_MARGIN: Duration = Duration::from_secs(2).saturating_add(DRAIN_LIMIT);
/// The same wait during `shutdown`, short so it fits the service's shutdown budget; an exit
/// that takes longer is recorded after `shutdown` returns.
const SHUTDOWN_EXIT_MARGIN: Duration = Duration::from_secs(2);
/// After a failed wait the waiter tries again, first after this long, then doubling up to
/// `WAIT_RETRY_MAX`; a kill wakes it at once.
const WAIT_RETRY_FIRST: Duration = Duration::from_millis(250);
const WAIT_RETRY_MAX: Duration = Duration::from_secs(5);

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

#[derive(Debug, Clone)]
pub struct ManagerConfig {
    /// The environment terminals inherit (0032).
    pub base_env: EnvSnapshot,
    pub service_version: String,
    pub massorca_home: Option<String>,
    pub massorca_profile: Option<String>,
    pub max_live: usize,
    pub max_exited: usize,
    /// Calls of `wait_for_exit` in progress at once; each holds a thread of the caller's blocking pool.
    pub max_waits: usize,
    /// How long a graceful kill waits before killing the tree (0031).
    pub kill_grace: Duration,
    /// The same wait during `shutdown`, shorter so it fits the service's 5 s shutdown budget (0033).
    pub shutdown_grace: Duration,
}

impl ManagerConfig {
    pub fn new(base_env: EnvSnapshot, service_version: impl Into<String>) -> Self {
        Self {
            base_env,
            service_version: service_version.into(),
            massorca_home: None,
            massorca_profile: None,
            max_live: 256,
            max_exited: 64,
            max_waits: 64,
            kill_grace: Duration::from_secs(5),
            shutdown_grace: Duration::from_secs(2),
        }
    }
}

/// The program a terminal is (0032). A bare name is searched in `PATH`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellChoice {
    pub program: String,
    pub args: Vec<String>,
}

#[derive(Clone)]
pub struct CreateSpec {
    pub workspace_id: String,
    pub cwd: PathBuf,
    /// `None` starts the default shell.
    pub shell: Option<ShellChoice>,
    /// Added to the environment last; may override anything.
    pub env: BTreeMap<String, crate::EnvValue>,
    pub size: PtySize,
    pub title: Option<String>,
    /// A repeated id returns the first terminal instead of starting another.
    pub request_id: Option<String>,
    /// The program got vault secrets (decision 0071). Kept for the terminal's whole life in the registry, exited
    /// included: its scrollback may hold what was printed.
    pub holds_secrets: bool,
}

// Environment values can be secrets, so `Debug` shows the names only.
impl fmt::Debug for CreateSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreateSpec")
            .field("workspace_id", &self.workspace_id)
            .field("cwd", &self.cwd)
            .field("shell", &self.shell)
            .field("env_names", &self.env.keys().collect::<Vec<_>>())
            .field("size", &self.size)
            .field("title", &self.title)
            .field("request_id", &self.request_id)
            .field("holds_secrets", &self.holds_secrets)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TerminalState {
    Live,
    /// The wait for the process failed, so whether it runs is unknown. Never treated as
    /// death: it stays listed, counted as live, attachable, and accepts input, resize and
    /// kill. Only a later successful wait (a confirmed reap) makes it `Exited`; if the
    /// process can never be reaped it stays `Unverifiable` until closed.
    Unverifiable,
    Exited,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExitReason {
    /// It ended on its own.
    Exited,
    Killed,
    ServiceStopped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitRecord {
    pub code: Option<i64>,
    pub signal: Option<String>,
    pub reason: ExitReason,
    pub at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalInfo {
    /// UUID v7.
    pub id: String,
    pub workspace_id: String,
    pub state: TerminalState,
    /// The explicit title, else the one the program set (OSC 0/2).
    pub title: Option<String>,
    pub cols: u16,
    pub rows: u16,
    pub pid: Option<u32>,
    /// The program's path.
    pub shell: String,
    pub cwd: String,
    pub created_at_ms: i64,
    pub exit: Option<ExitRecord>,
    /// Set at creation for a run that got vault secrets, and never cleared.
    pub holds_secrets: bool,
    /// Set at creation for an agent run: git inside it never waits for a credential prompt (TERM-24).
    pub git_credential_guard: bool,
    /// Where the PATH the program started with came from (TERM-17).
    pub path_source: PathSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalOffsets {
    pub start: u64,
    pub end: u64,
}

/// Live terminal inventory entry for service reattach (decision 0240).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalInventoryItem {
    pub info: TerminalInfo,
    pub request_id: Option<String>,
    pub offsets: TerminalOffsets,
}

/// One terminal's process memory (`TerminalManager::memory`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalSample {
    pub terminal_id: String,
    pub workspace_id: String,
    /// The shell and what it started. `None` when the terminal's processes cannot be known; see
    /// `ProcessTree::memory`.
    pub sample: Option<MemorySample>,
}

/// One live terminal's member pids, for listening ports (decision 0081). `pids` is `None` when they cannot be listed:
/// the terminal's ports are then unknown, not none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalMembers {
    pub terminal_id: String,
    pub workspace_id: String,
    pub pids: Option<Vec<u32>>,
}

/// What a wait for a terminal's exit found when it returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitWait {
    /// The exit is recorded, now or before the wait began.
    Exited(TerminalInfo),
    /// The timeout passed first; the terminal is still live or unverifiable.
    TimedOut(TerminalInfo),
    /// `close` started on the terminal, so it is being forgotten.
    Gone,
    /// The `max_waits` waits already in progress leave no room, so this one did not start.
    TooManyWaits,
}

#[derive(Debug, thiserror::Error)]
pub enum TerminalError {
    #[error("no such terminal")]
    NotFound,
    #[error("the terminal has exited")]
    Exited,
    #[error("the size must be 2 to 1000 columns and 1 to 500 rows")]
    InvalidSize,
    #[error("the working directory does not exist: {}", .0.display())]
    CwdNotFound(PathBuf),
    #[error("the working directory is not a directory: {}", .0.display())]
    CwdNotDirectory(PathBuf),
    #[error("no such shell: {0}")]
    ShellNotFound(String),
    #[error("too many live terminals")]
    LimitReached,
    #[error("too many clients attached to the terminal")]
    TooManyAttachments,
    #[error("the input is larger than {MAX_INPUT_BYTES} bytes")]
    InputTooLarge,
    #[error("cannot start the terminal: {0}")]
    Spawn(String),
    #[error(transparent)]
    Io(#[from] io::Error),
}

pub type Result<T, E = TerminalError> = std::result::Result<T, E>;

/// The service's terminals. Cheap to clone; every clone is the same manager.
#[derive(Clone)]
pub struct TerminalManager {
    inner: Arc<Inner>,
}

impl fmt::Debug for TerminalManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TerminalManager")
            .field("live", &self.live_count())
            .finish_non_exhaustive()
    }
}

struct Inner {
    config: ManagerConfig,
    registry: Mutex<Registry>,
    /// Serializes creates that carry a request id, so a retry racing the first finds it.
    request_gate: Mutex<()>,
    waits: AtomicUsize,
    /// The palette colour queries are answered from.
    theme: Arc<ThemeCell>,
}

#[derive(Default)]
struct Registry {
    terminals: HashMap<String, Arc<Terminal>>,
    requests: HashMap<String, String>,
    /// Exited terminals, oldest first.
    exited: VecDeque<String>,
    /// Exited terminals kept from eviction (`pin`, decision 0090). They do not count toward `max_exited`.
    pinned: HashSet<String>,
    /// Live terminals plus creates in progress.
    live: usize,
    next_seq: u64,
}

impl Registry {
    fn forget(&mut self, id: &str) -> Option<Arc<Terminal>> {
        let terminal = self.terminals.remove(id)?;
        if let Some(request) = &terminal.request_id
            && self.requests.get(request).is_some_and(|owner| owner == id)
        {
            self.requests.remove(request);
        }
        self.exited.retain(|exited| exited != id);
        self.pinned.remove(id);
        Some(terminal)
    }
}

impl Inner {
    fn find(&self, id: &str) -> Result<Arc<Terminal>> {
        lock(&self.registry)
            .terminals
            .get(id)
            .cloned()
            .ok_or(TerminalError::NotFound)
    }

    /// Called by the waiter once the shell is reaped, just before the exit is recorded.
    fn retire(&self, id: &str) {
        let forgotten = {
            let mut registry = lock(&self.registry);
            registry.live = registry.live.saturating_sub(1);
            if registry.terminals.contains_key(id) {
                registry.exited.push_back(id.to_owned());
            }
            self.evict_excess(&mut registry)
        };
        // Terminals drop outside the registry lock.
        drop(forgotten);
    }

    /// Forgets the oldest unpinned exited terminals beyond `max_exited`; the caller drops them outside the lock.
    fn evict_excess(&self, registry: &mut Registry) -> Vec<Arc<Terminal>> {
        let evicted = excess_exited(
            &mut registry.exited,
            &registry.pinned,
            self.config.max_exited,
        );
        evicted
            .iter()
            .filter_map(|id| registry.forget(id))
            .collect()
    }
}

/// Removes from `exited` the oldest terminals that are not pinned, while more than `max` unpinned ones remain, and
/// returns them oldest first. A pinned terminal is never removed and does not count toward `max` (decision 0090).
fn excess_exited(
    exited: &mut VecDeque<String>,
    pinned: &HashSet<String>,
    max: usize,
) -> Vec<String> {
    let mut unpinned = exited.iter().filter(|id| !pinned.contains(*id)).count();
    let mut evicted = Vec::new();
    let mut index = 0;
    while unpinned > max && index < exited.len() {
        if pinned.contains(&exited[index]) {
            index += 1;
            continue;
        }
        if let Some(id) = exited.remove(index) {
            evicted.push(id);
        }
        unpinned -= 1;
    }
    evicted
}

impl TerminalManager {
    pub fn new(config: ManagerConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                registry: Mutex::new(Registry::default()),
                request_gate: Mutex::new(()),
                waits: AtomicUsize::new(0),
                theme: Arc::default(),
            }),
        }
    }

    /// The palette the service answers colour queries with when no emulator is attached.
    pub fn theme(&self) -> TerminalTheme {
        self.inner.theme.get()
    }

    /// Changes the palette of every terminal's later colour answers.
    pub fn set_theme(&self, theme: TerminalTheme) {
        self.inner.theme.set(theme);
    }

    /// Starts a terminal. Blocks while the program is spawned.
    pub fn create(&self, spec: CreateSpec) -> Result<TerminalInfo> {
        self.create_with_startup(spec, None)
    }

    /// Starts a terminal and delivers `startup` once its shell readiness barrier opens (TERM-11).
    pub fn create_with_startup(
        &self,
        spec: CreateSpec,
        startup: Option<StartupSpec>,
    ) -> Result<TerminalInfo> {
        if startup
            .as_ref()
            .is_some_and(|cmd| cmd.bytes.len() > MAX_INPUT_BYTES)
        {
            return Err(TerminalError::InputTooLarge);
        }
        let _gate = spec
            .request_id
            .as_ref()
            .map(|_| lock(&self.inner.request_gate));
        if let Some(request) = &spec.request_id {
            let existing = lock(&self.inner.registry).requests.get(request).cloned();
            if let Some(terminal) = existing.and_then(|id| self.inner.find(&id).ok()) {
                return Ok(terminal.info());
            }
        }
        validate_size(spec.size)?;
        check_cwd(&spec.cwd)?;
        let (env, path_source) = start_environment(&self.inner.config.base_env);
        let (program, args) = Self::resolve_shell(spec.shell.as_ref(), &env)?;
        let seq = {
            let mut registry = lock(&self.inner.registry);
            if registry.live >= self.inner.config.max_live {
                return Err(TerminalError::LimitReached);
            }
            registry.live += 1;
            registry.next_seq += 1;
            registry.next_seq
        };
        self.start(spec, program, args, seq, &env, path_source, startup)
            .inspect_err(|_| {
                let mut registry = lock(&self.inner.registry);
                registry.live = registry.live.saturating_sub(1);
            })
    }

    /// The program a terminal starts: the named one, found on the terminal's PATH, or the default shell.
    fn resolve_shell(
        shell: Option<&ShellChoice>,
        env: &EnvSnapshot,
    ) -> Result<(PathBuf, Vec<String>)> {
        match shell {
            Some(choice) => resolve_program(&choice.program, env)
                .map(|program| (program, choice.args.clone()))
                .ok_or_else(|| TerminalError::ShellNotFound(choice.program.clone())),
            None => default_shell(env)
                .map(|program| (program, Vec::new()))
                .map_err(|error| TerminalError::ShellNotFound(error.to_string())),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start(
        &self,
        spec: CreateSpec,
        program: PathBuf,
        args: Vec<String>,
        seq: u64,
        base: &EnvSnapshot,
        path_source: PathSource,
        startup: Option<StartupSpec>,
    ) -> Result<TerminalInfo> {
        let config = &self.inner.config;
        let id = uuid::Uuid::now_v7().to_string();
        let git_credential_guard = crate::credential_guard::requested(&spec.env);
        let env = build_environment(
            base,
            &TerminalEnv {
                terminal_id: &id,
                workspace_id: &spec.workspace_id,
                service_version: &config.service_version,
                massorca_home: config.massorca_home.as_deref(),
                massorca_profile: config.massorca_profile.as_deref(),
                extra: &spec.env,
            },
        );
        let initial_readiness = initial_readiness_state(&program, &args, startup.as_ref());
        let spawned = pty::spawn(&SpawnSpec {
            program: program.clone(),
            args,
            cwd: spec.cwd.clone(),
            env,
            size: spec.size,
        })
        .map_err(spawn_error)?;

        let mut core = Core::with_readiness(spec.size, initial_readiness);
        let mut immediate_startup: Option<Vec<u8>> = None;
        let mut deadline_timeout: Option<Duration> = None;
        if let Some(cmd) = startup
            && !cmd.bytes.is_empty()
        {
            if initial_readiness == ReadinessState::Pending {
                core.pending_startup = cmd.bytes;
                core.hold_input_until_ready = true;
                deadline_timeout = Some(cmd.timeout.unwrap_or(DEFAULT_READINESS_TIMEOUT));
            } else {
                immediate_startup = Some(cmd.bytes);
            }
        }

        let terminal = Arc::new(Terminal {
            id: id.clone(),
            workspace_id: spec.workspace_id,
            shell: program.display().to_string(),
            cwd: spec.cwd.display().to_string(),
            created_at_ms: now_ms(),
            seq,
            title: spec.title,
            request_id: spec.request_id.clone(),
            holds_secrets: spec.holds_secrets,
            git_credential_guard,
            path_source,
            pid: spawned.master.pid(),
            master: Arc::new(spawned.master),
            tree: spawned.tree,
            core: Mutex::new(core),
            changed: Condvar::new(),
            resize_gate: Mutex::new(()),
            theme: Arc::clone(&self.inner.theme),
        });
        {
            // Registered before the waiter starts, so its `retire` finds the terminal.
            let mut registry = lock(&self.inner.registry);
            registry.terminals.insert(id.clone(), Arc::clone(&terminal));
            if let Some(request) = spec.request_id {
                registry.requests.insert(request, id.clone());
            }
        }

        let (reader_done, drained) = mpsc::channel::<()>();
        let reader = spawned.reader;
        let reading = Arc::clone(&terminal);
        let started = spawn_thread("terminal-reader", move || {
            read_output(&reading, reader, reader_done);
        })
        .and_then(|()| {
            let waiting = Arc::clone(&terminal);
            let manager = Arc::downgrade(&self.inner);
            let child = spawned.child;
            spawn_thread("terminal-waiter", move || {
                wait_for_exit(&waiting, child, &drained, &manager);
            })
        });
        if let Err(error) = started {
            terminal.tree.kill(None);
            close_off_thread(&terminal.master);
            drop(lock(&self.inner.registry).forget(&id));
            return Err(TerminalError::Spawn(error.to_string()));
        }
        if let Some(timeout) = deadline_timeout {
            let waiting = Arc::clone(&terminal);
            if spawn_thread("terminal-ready", move || {
                wait_for_readiness_deadline(&waiting, timeout);
            })
            .is_err()
            {
                let flushed = {
                    let mut core = lock(&terminal.core);
                    if core.readiness == ReadinessState::Pending {
                        core.readiness = ReadinessState::TimedOut;
                        core.take_pending_writes()
                    } else {
                        Vec::new()
                    }
                };
                terminal.changed.notify_all();
                if !flushed.is_empty() {
                    let _ = terminal.master.write_all(&flushed);
                }
            }
        } else if let Some(bytes) = immediate_startup {
            let _ = terminal.master.write_all(&bytes);
        }
        Ok(terminal.info())
    }

    fn sorted_terminals(&self, workspace_id: Option<&str>) -> Vec<Arc<Terminal>> {
        let mut terminals: Vec<Arc<Terminal>> = lock(&self.inner.registry)
            .terminals
            .values()
            .filter(|terminal| workspace_id.is_none_or(|id| terminal.workspace_id == id))
            .cloned()
            .collect();
        terminals.sort_by_key(|terminal| terminal.seq);
        terminals
    }

    /// Every terminal, or a workspace's, by creation time.
    pub fn list(&self, workspace_id: Option<&str>) -> Vec<TerminalInfo> {
        self.sorted_terminals(workspace_id)
            .iter()
            .map(|terminal| terminal.info())
            .collect()
    }

    /// Full live/exited inventory with `request_id` and ring offsets for service reattach.
    pub fn inventory(&self, workspace_id: Option<&str>) -> Vec<TerminalInventoryItem> {
        self.sorted_terminals(workspace_id)
            .iter()
            .map(|terminal| terminal.inventory_item())
            .collect()
    }

    pub fn get(&self, id: &str) -> Result<TerminalInfo> {
        Ok(self.inner.find(id)?.info())
    }

    /// Writes `bytes` to the terminal's input, in call order. If a startup readiness barrier is
    /// still holding a startup command, user input is queued behind it until readiness opens, while
    /// cursor-position query replies (`ESC [ row ; col R`) still pass through immediately so
    /// ConPTY and startup probes cannot deadlock.
    pub fn input(&self, id: &str, bytes: &[u8]) -> Result<()> {
        if bytes.len() > MAX_INPUT_BYTES {
            return Err(TerminalError::InputTooLarge);
        }
        let terminal = self.inner.find(id)?;
        let reports = cursor_reports(bytes);
        let (immediate, held_rest) = {
            let mut core = lock(&terminal.core);
            if matches!(core.status, Status::Exited(_)) {
                return Err(TerminalError::Exited);
            }
            let hold = core.hold_input_until_ready && core.readiness == ReadinessState::Pending;
            if reports.is_empty() && !hold {
                (Some(bytes), None)
            } else {
                let mut immediate = Vec::with_capacity(bytes.len());
                let mut queued = Vec::new();
                let mut from = 0;
                for report in reports {
                    let prefix = &bytes[from..report.start];
                    if hold {
                        queued.extend_from_slice(prefix);
                    } else {
                        immediate.extend_from_slice(prefix);
                    }
                    let Some(query) = core.held.pop_front() else {
                        if hold {
                            queued.extend_from_slice(&bytes[report.start..report.end]);
                        } else {
                            immediate.extend_from_slice(&bytes[report.start..report.end]);
                        }
                        from = report.end;
                        continue;
                    };
                    if !query.answered {
                        immediate.extend_from_slice(&bytes[report.start..report.end]);
                    }
                    from = report.end;
                }
                let tail = &bytes[from..];
                if hold {
                    queued.extend_from_slice(tail);
                    if !queued.is_empty() {
                        if core.pending_input.len() + queued.len() > MAX_INPUT_BYTES {
                            return Err(TerminalError::InputTooLarge);
                        }
                        core.pending_input.extend_from_slice(&queued);
                    }
                } else {
                    immediate.extend_from_slice(tail);
                }
                (None, Some(immediate))
            }
        };
        let to_write = immediate.unwrap_or_else(|| held_rest.as_deref().unwrap_or(&[]));
        if to_write.is_empty() {
            return Ok(());
        }
        terminal.master.write_all(to_write).map_err(|error| {
            if error.kind() == io::ErrorKind::BrokenPipe || terminal.is_exited() {
                TerminalError::Exited
            } else {
                TerminalError::Io(error)
            }
        })
    }

    /// Sets the terminal's one size; every attachment hears `Resized`. The model and the
    /// attachments change first, then the PTY: output the program draws at the new size is
    /// parsed at it, and `Resized` is queued ahead of it (0034).
    pub fn resize(&self, id: &str, size: PtySize) -> Result<TerminalInfo> {
        validate_size(size)?;
        let terminal = self.inner.find(id)?;
        let _gate = lock(&terminal.resize_gate);
        let previous = {
            let mut core = lock(&terminal.core);
            if matches!(core.status, Status::Exited(_)) {
                return Err(TerminalError::Exited);
            }
            let previous = core.size;
            core.set_size(size);
            previous
        };
        // Outside the terminal lock: a closing pseudoconsole holds the master until the
        // reader, which needs that lock, drains it.
        if let Err(error) = terminal.master.resize(size) {
            let mut core = lock(&terminal.core);
            if matches!(core.status, Status::Exited(_)) {
                return Err(TerminalError::Exited);
            }
            // The PTY kept its old size, so the model goes back to it.
            core.set_size(previous);
            return Err(TerminalError::Io(io::Error::other(error.to_string())));
        }
        let core = lock(&terminal.core);
        Ok(terminal.info_locked(&core))
    }

    /// Ends the terminal's process tree (0031). Blocks until the exit is recorded or the
    /// grace and a short margin have passed.
    pub fn kill(&self, id: &str, force: bool) -> Result<TerminalInfo> {
        let terminal = self.inner.find(id)?;
        Ok(terminal.kill(
            force,
            ExitReason::Killed,
            self.inner.config.kill_grace,
            KILL_EXIT_MARGIN,
        ))
    }

    /// Keeps an exited terminal from eviction (`pinned`), or lets it be evicted again. Unpinning applies the `max_exited`
    /// cap at once (decision 0090). Fails with `NotFound` when the terminal is gone.
    pub fn pin(&self, id: &str, pinned: bool) -> Result<()> {
        self.inner.find(id)?;
        let forgotten = {
            let mut registry = lock(&self.inner.registry);
            if pinned {
                registry.pinned.insert(id.to_owned());
                Vec::new()
            } else {
                registry.pinned.remove(id);
                self.inner.evict_excess(&mut registry)
            }
        };
        drop(forgotten);
        Ok(())
    }

    /// The plain text of a terminal's screen: its scrollback, oldest first, then its visible rows, without escape codes.
    pub fn text(&self, id: &str) -> Result<String> {
        Ok(self.inner.find(id)?.screen_text())
    }

    /// The plain text of a terminal's visible rows only, without escape codes: what scrolled off the top of the screen is
    /// not in it (decision 0083, amended), so a marker that scrolled away never reads as shown.
    pub fn visible_text(&self, id: &str) -> Result<String> {
        Ok(self.inner.find(id)?.visible_text())
    }

    /// Kills the terminal if it is live, then forgets it.
    pub fn close(&self, id: &str) -> Result<TerminalInfo> {
        let terminal = self.inner.find(id)?;
        terminal.mark_closing();
        let info = terminal.kill(
            false,
            ExitReason::Killed,
            self.inner.config.kill_grace,
            KILL_EXIT_MARGIN,
        );
        let forgotten = lock(&self.inner.registry).forget(id);
        drop(forgotten);
        Ok(info)
    }

    /// Waits up to `timeout` for the terminal's exit. Answers at once when the exit is recorded or the terminal is being
    /// closed. Blocks the calling thread, so the caller bounds `timeout`.
    pub fn wait_for_exit(&self, id: &str, timeout: Duration) -> Result<ExitWait> {
        let terminal = self.inner.find(id)?;
        let Some(_slot) = take_wait_slot(&self.inner.waits, self.inner.config.max_waits) else {
            return Ok(ExitWait::TooManyWaits);
        };
        Ok(terminal.wait_for_exit_or_close(Instant::now() + timeout))
    }

    /// Current shell startup readiness state of `id` (TERM-11).
    pub fn readiness(&self, id: &str) -> Result<ReadinessState> {
        let terminal = self.inner.find(id)?;
        let state = lock(&terminal.core).readiness;
        Ok(state)
    }

    /// Waits up to `timeout` for the terminal's shell readiness barrier to settle (TERM-11).
    pub fn wait_for_ready(&self, id: &str, timeout: Duration) -> Result<ReadyWait> {
        let terminal = self.inner.find(id)?;
        let Some(_slot) = take_wait_slot(&self.inner.waits, self.inner.config.max_waits) else {
            return Ok(ReadyWait::TooManyWaits);
        };
        Ok(terminal.wait_for_ready_or_close(Instant::now() + timeout))
    }

    /// Starts following the terminal's output: from `since` when the ring still holds it,
    /// else from a snapshot. Works on exited terminals: the snapshot, then `Exited`.
    /// At most `MAX_ATTACHMENTS` follow a terminal at once. `answers` says whether the client
    /// answers the cursor queries itself; only a client that does can hold one (0036).
    pub fn attach(
        &self,
        id: &str,
        since: Option<u64>,
        answers: QueryAnswers,
    ) -> Result<Attachment> {
        let terminal = self.inner.find(id)?;
        let shared = Arc::new(AttachShared::new(answers));
        let mut replies = Vec::new();
        // Under the lock: the copy, its offset, and the registration, so no chunk falls between.
        let frozen = {
            let mut core = lock(&terminal.core);
            let exited = matches!(core.status, Status::Exited(_));
            if !exited && core.attachments.len() >= MAX_ATTACHMENTS {
                return Err(TerminalError::TooManyAttachments);
            }
            let info = terminal.info_locked(&core);
            let resume = since.and_then(|since| Some((since, core.ring.read_from(since)?)));
            let mut queue = lock(&shared.queue);
            let frozen = match resume {
                Some((offset, bytes)) => {
                    queue.push_back(AttachItem::Attached {
                        info: info.clone(),
                        mode: AttachMode::Resume,
                        offset,
                    });
                    if !bytes.is_empty() {
                        queue.push_back(AttachItem::Output { offset, bytes });
                    }
                    None
                }
                None => {
                    let frozen = core.freeze_snapshot();
                    queue.push_back(AttachItem::Attached {
                        info: info.clone(),
                        mode: AttachMode::Snapshot,
                        offset: frozen.offset,
                    });
                    queue.snapshot_at = Some(Instant::now());
                    Some(frozen)
                }
            };
            if !exited {
                core.attachments.push(Arc::clone(&shared));
                answer_held(&mut core.held, &mut replies);
            } else {
                queue.push_back(AttachItem::Exited { info });
                queue.ended = true;
            }
            frozen
        };
        if !replies.is_empty() {
            // A failed reply means the terminal is closing; the waiter records that.
            let _ = terminal.master.write_all(&replies);
        }
        if let Some(frozen) = frozen {
            // Outside the lock. Output queued meanwhile follows the `Attached` item, so the
            // snapshot is inserted right after it.
            #[cfg(test)]
            note_lock_state(&terminal);
            let snapshot = frozen.into_item();
            lock(&shared.queue).insert_snapshot(snapshot);
        }
        Ok(Attachment::new(terminal, shared))
    }

    /// Kills every terminal not yet exited at once (reason `ServiceStopped`), bounded by the
    /// shutdown grace plus a short margin.
    pub fn shutdown(&self) {
        let terminals: Vec<Arc<Terminal>> = lock(&self.inner.registry)
            .terminals
            .values()
            .filter(|terminal| !terminal.is_exited())
            .cloned()
            .collect();
        let grace = self.inner.config.shutdown_grace;
        thread::scope(|scope| {
            for terminal in &terminals {
                let kill = move || {
                    terminal.kill(
                        false,
                        ExitReason::ServiceStopped,
                        grace,
                        SHUTDOWN_EXIT_MARGIN,
                    );
                };
                if thread::Builder::new()
                    .name("terminal-shutdown".to_owned())
                    .spawn_scoped(scope, kill)
                    .is_err()
                {
                    terminal.kill(
                        true,
                        ExitReason::ServiceStopped,
                        grace,
                        SHUTDOWN_EXIT_MARGIN,
                    );
                }
            }
        });
    }

    /// Test-only seam, not part of the API: the terminal's waiter behaves as if its wait
    /// had failed, while the real wait goes on, so a later reap still records the exit.
    #[doc(hidden)]
    pub fn simulate_failed_wait(&self, id: &str) -> Result<()> {
        let terminal = self.inner.find(id)?;
        terminal.mark_unverifiable(&io::Error::other("simulated wait failure"));
        Ok(())
    }

    /// Live terminals, counting creates in progress.
    pub fn live_count(&self) -> usize {
        lock(&self.inner.registry).live
    }

    /// The process memory of every terminal not yet exited, by creation time, for host memory (decision 0081). A
    /// terminal whose wait failed (`Unverifiable`) is included. `table` is the process table the caller took once for
    /// this sample; see `ProcessTree::memory` for what each platform reads. Blocking: it makes system calls.
    pub fn memory(&self, table: &ProcessTable) -> Vec<TerminalSample> {
        self.live_terminals()
            .iter()
            .map(|terminal| TerminalSample {
                terminal_id: terminal.id.clone(),
                workspace_id: terminal.workspace_id.clone(),
                sample: terminal.tree.memory(&table.processes),
            })
            .collect()
    }

    /// The member pids of every live terminal, by creation time, from `table` (decision 0081); see
    /// `ProcessTree::member_pids`. A terminal's `pids` is `None` where they cannot be listed. Blocking: system calls.
    pub fn member_pids(&self, table: &ProcessTable) -> Vec<TerminalMembers> {
        self.live_terminals()
            .iter()
            .map(|terminal| TerminalMembers {
                terminal_id: terminal.id.clone(),
                workspace_id: terminal.workspace_id.clone(),
                pids: terminal.tree.member_pids(&table.processes),
            })
            .collect()
    }

    /// The pids of `pids` that still belong to the terminal `terminal_id` (see `ProcessTree::still_members`). A terminal
    /// that has ended keeps none.
    pub fn still_members(&self, terminal_id: &str, pids: &[u32]) -> Vec<u32> {
        match self.inner.find(terminal_id) {
            Ok(terminal) => terminal.tree.still_members(pids),
            Err(_) => Vec::new(),
        }
    }

    /// The terminals not yet exited, by creation time.
    fn live_terminals(&self) -> Vec<Arc<Terminal>> {
        let mut terminals: Vec<Arc<Terminal>> = lock(&self.inner.registry)
            .terminals
            .values()
            .cloned()
            .collect();
        terminals.sort_by_key(|terminal| terminal.seq);
        terminals.retain(|terminal| !terminal.is_exited());
        terminals
    }
}

fn validate_size(size: PtySize) -> Result<()> {
    if (2..=1000).contains(&size.cols) && (1..=500).contains(&size.rows) {
        Ok(())
    } else {
        Err(TerminalError::InvalidSize)
    }
}

fn check_cwd(cwd: &Path) -> Result<()> {
    match long_path::check_dir(cwd) {
        Ok(()) => Ok(()),
        Err(DirCheckError::NotFound) => Err(TerminalError::CwdNotFound(cwd.to_path_buf())),
        Err(DirCheckError::NotDirectory) => Err(TerminalError::CwdNotDirectory(cwd.to_path_buf())),
        Err(DirCheckError::Io(error)) => Err(TerminalError::Io(error)),
    }
}

fn initial_readiness_state(
    program: &Path,
    args: &[String],
    startup: Option<&StartupSpec>,
) -> ReadinessState {
    let barrier = startup.map_or(StartupBarrier::Auto, |cmd| cmd.barrier);
    match barrier {
        StartupBarrier::Immediate => ReadinessState::Unsupported,
        StartupBarrier::WaitForSignal => ReadinessState::Pending,
        StartupBarrier::Auto => {
            let kind = ShellKind::from_program(program);
            if kind.supports_readiness_barrier() && kind.is_interactive_invocation(args) {
                ReadinessState::Pending
            } else {
                ReadinessState::Unsupported
            }
        }
    }
}

fn spawn_error(error: PtyError) -> TerminalError {
    match error {
        PtyError::ProgramNotAbsolute(program) => {
            TerminalError::ShellNotFound(program.display().to_string())
        }
        PtyError::CwdNotFound(cwd) => TerminalError::CwdNotFound(cwd),
        PtyError::Io(error) => TerminalError::Io(error),
        PtyError::Open(message) | PtyError::Spawn(message) | PtyError::Resize(message) => {
            TerminalError::Spawn(message)
        }
    }
}

fn spawn_thread(name: &str, run: impl FnOnce() + Send + 'static) -> io::Result<()> {
    thread::Builder::new()
        .name(name.to_owned())
        .spawn(run)
        .map(drop)
}

/// `ClosePseudoConsole` can block until the output is drained (before Windows 11 24H2),
/// so it never runs on the reader thread or under a lock.
fn close_off_thread(master: &Arc<PtyMaster>) {
    let closing = Arc::clone(master);
    if spawn_thread("terminal-close", move || closing.close()).is_err() {
        master.close();
    }
}

/// One wait in progress; dropping it frees its slot for the next wait.
struct WaitSlot<'a>(&'a AtomicUsize);

impl Drop for WaitSlot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A slot among `limit` waits, or `None` while they are all taken.
fn take_wait_slot(waits: &AtomicUsize, limit: usize) -> Option<WaitSlot<'_>> {
    if waits.fetch_add(1, Ordering::SeqCst) < limit {
        return Some(WaitSlot(waits));
    }
    waits.fetch_sub(1, Ordering::SeqCst);
    None
}

#[derive(Debug)]
enum Status {
    Live,
    Exited(ExitRecord),
    Unverifiable,
}

struct Core {
    screen: Screen,
    ring: ByteRing,
    size: PtySize,
    status: Status,
    /// Set by the first kill, read when the exit is recorded.
    kill_reason: Option<ExitReason>,
    attachments: Vec<Arc<AttachShared>>,
    /// Finds queries, including one split across reads.
    queries: QueryScanner,
    /// Cursor queries that arrived while an emulator was attached, oldest first. A client's
    /// reply takes the oldest off. The service answers them itself when a client attaches
    /// (its snapshot cannot show the query) and when every emulator that received one has
    /// detached, so a stalled emulator cannot hold the shell past either. A query no attached
    /// emulator can answer is answered at once (0036).
    held: VecDeque<HeldQuery>,
    /// Set by `close` before the kill, so a waiter reports the terminal gone rather than exited.
    closing: bool,
    /// Startup readiness barrier state (TERM-11).
    readiness: ReadinessState,
    readiness_scanner: ReadinessScanner,
    pending_startup: Vec<u8>,
    pending_input: Vec<u8>,
    hold_input_until_ready: bool,
}

#[derive(Default)]
struct IngestOutcome {
    replies: Vec<u8>,
    startup_flush: Vec<u8>,
    notify_ready: bool,
}

/// A cursor query an attached client may still answer.
struct HeldQuery {
    reply: Vec<u8>,
    /// The service already wrote `reply`; a client's late reply to it is dropped.
    answered: bool,
    /// The emulators attached when the query arrived: the only clients that can reply to it.
    witnesses: Vec<usize>,
}

impl Core {
    #[cfg(test)]
    fn new(size: PtySize) -> Self {
        Self::with_readiness(size, ReadinessState::Unsupported)
    }

    fn with_readiness(size: PtySize, readiness: ReadinessState) -> Self {
        Self {
            screen: Screen::new(size.cols, size.rows),
            ring: ByteRing::new(RING_CAPACITY),
            size,
            status: Status::Live,
            kill_reason: None,
            attachments: Vec::new(),
            queries: QueryScanner::default(),
            held: VecDeque::new(),
            closing: false,
            readiness,
            readiness_scanner: ReadinessScanner::default(),
            pending_startup: Vec::new(),
            pending_input: Vec::new(),
            hold_input_until_ready: false,
        }
    }

    fn take_pending_writes(&mut self) -> Vec<u8> {
        self.hold_input_until_ready = false;
        let mut out = std::mem::take(&mut self.pending_startup);
        out.extend(std::mem::take(&mut self.pending_input));
        out
    }

    /// Whether an attached emulator answers queries, so the service must not (0036).
    fn emulator_attached(&self) -> bool {
        self.attachments
            .iter()
            .any(|attachment| attachment.answers == QueryAnswers::Client)
    }

    /// Sets the model's size and tells every attachment. Never blocks.
    fn set_size(&mut self, size: PtySize) {
        self.screen.resize(size.cols, size.rows);
        self.size = size;
        for attachment in &self.attachments {
            attachment.push(AttachItem::Resized {
                cols: size.cols,
                rows: size.rows,
            });
        }
    }

    /// Copies what a snapshot needs, under the lock; serialize it after the lock is released.
    fn freeze_snapshot(&self) -> FrozenSnapshot {
        FrozenSnapshot {
            offset: self.ring.end_offset(),
            cols: self.size.cols,
            rows: self.size.rows,
            screen: self.screen.freeze(),
        }
    }

    /// Applies one PTY read to the screen, the ring and the attachments. Returns the
    /// replies to queries no attached emulator can answer, colours from `theme`, and any held
    /// startup input released by a readiness signal; they are written after the lock is released.
    fn ingest(&mut self, chunk: &[u8], theme: TerminalTheme) -> IngestOutcome {
        let mut outcome = IngestOutcome::default();
        let mut fed = 0;
        for (index, &byte) in chunk.iter().enumerate() {
            if let Some(signal) = self.readiness_scanner.feed(byte)
                && self.readiness == ReadinessState::Pending
            {
                self.readiness = ReadinessState::Ready(signal);
                outcome.notify_ready = true;
                let flushed = self.take_pending_writes();
                outcome.startup_flush.extend_from_slice(&flushed);
            }
            let Some(query) = self.queries.feed(byte) else {
                continue;
            };
            if let Query::Colour { slot, st } = query {
                // Never held: the desktop emulator does not answer colours, and the program
                // must not wait on it. An attached emulator answers, or the program guesses.
                if !self.emulator_attached() {
                    outcome
                        .replies
                        .extend_from_slice(&colour_reply(slot, st, theme));
                }
                continue;
            }
            // The answer is the cursor as of the query, not as of the end of the read.
            self.screen.process(&chunk[fed..=index]);
            fed = index + 1;
            if let Some(reply) = capability_reply(query, &self.screen) {
                // Never held, as colours are: an attached emulator answers these itself (0036).
                if !self.emulator_attached() {
                    outcome.replies.extend_from_slice(&reply);
                }
                continue;
            }
            let (row, col) = self.screen.cursor_position();
            let reply = format!("\x1b[{};{}R", u32::from(row) + 1, u32::from(col) + 1);
            // Only an emulator attached now can reply, so only it is a witness (0036).
            let witnesses: Vec<usize> = self
                .attachments
                .iter()
                .filter(|attachment| attachment.answers == QueryAnswers::Client)
                .map(attachment_key)
                .collect();
            if witnesses.is_empty() {
                outcome.replies.extend_from_slice(reply.as_bytes());
            } else {
                self.held.push_back(HeldQuery {
                    reply: reply.into_bytes(),
                    answered: false,
                    witnesses,
                });
            }
        }
        self.screen.process(&chunk[fed..]);
        let offset = self.ring.end_offset();
        self.ring.push(chunk);
        for attachment in &self.attachments {
            attachment.push(AttachItem::Output {
                offset,
                bytes: chunk.to_vec(),
            });
        }
        outcome
    }
}

/// A snapshot's state, copied under the terminal lock and serialized after it is released.
struct FrozenSnapshot {
    offset: u64,
    cols: u16,
    rows: u16,
    screen: FrozenScreen,
}

#[cfg(test)]
thread_local! {
    /// Test seam: whether the terminal lock was free when a snapshot started to serialize.
    static LOCK_FREE_AT_SERIALIZE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

impl FrozenSnapshot {
    /// Serializes the copy. The caller must not hold the terminal lock.
    fn into_item(self) -> AttachItem {
        AttachItem::Snapshot {
            offset: self.offset,
            cols: self.cols,
            rows: self.rows,
            bytes: self.screen.serialize(),
        }
    }
}

/// Records whether the terminal lock is free where a snapshot starts to serialize.
#[cfg(test)]
fn note_lock_state(terminal: &Terminal) {
    LOCK_FREE_AT_SERIALIZE.with(|free| free.set(Some(terminal.core.try_lock().is_ok())));
}

pub(crate) struct Terminal {
    id: String,
    workspace_id: String,
    shell: String,
    cwd: String,
    created_at_ms: i64,
    /// Creation order, for `list`.
    seq: u64,
    title: Option<String>,
    request_id: Option<String>,
    holds_secrets: bool,
    git_credential_guard: bool,
    path_source: PathSource,
    pid: Option<u32>,
    master: Arc<PtyMaster>,
    tree: ProcessTree,
    core: Mutex<Core>,
    /// Signalled when the exit is recorded, and by a kill to wake a waiter retrying its wait.
    changed: Condvar,
    /// Keeps the PTY and the screen sizes in the same order.
    resize_gate: Mutex<()>,
    /// The manager's palette for colour answers.
    theme: Arc<ThemeCell>,
}

impl Terminal {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    /// Only a confirmed reap counts: `Unverifiable` is not exited.
    fn is_exited(&self) -> bool {
        matches!(lock(&self.core).status, Status::Exited(_))
    }

    /// The plain text of the screen, rendered from a copy taken under the lock (see [`TerminalManager::text`]).
    fn screen_text(&self) -> String {
        self.rendered_text(true)
    }

    /// The plain text of the visible rows, as [`Terminal::screen_text`] renders them without the scrollback.
    fn visible_text(&self) -> String {
        self.rendered_text(false)
    }

    fn rendered_text(&self, with_scrollback: bool) -> String {
        let (cols, rows, frozen) = {
            let core = lock(&self.core);
            (core.size.cols, core.size.rows, core.screen.freeze())
        };
        plain_text(frozen, cols, rows, with_scrollback)
    }

    fn info(&self) -> TerminalInfo {
        self.info_locked(&lock(&self.core))
    }

    fn inventory_item(&self) -> TerminalInventoryItem {
        let core = lock(&self.core);
        TerminalInventoryItem {
            info: self.info_locked(&core),
            request_id: self.request_id.clone(),
            offsets: TerminalOffsets {
                start: core.ring.start_offset(),
                end: core.ring.end_offset(),
            },
        }
    }

    fn info_locked(&self, core: &Core) -> TerminalInfo {
        let (state, exit) = match &core.status {
            Status::Live => (TerminalState::Live, None),
            Status::Exited(exit) => (TerminalState::Exited, Some(exit.clone())),
            Status::Unverifiable => (TerminalState::Unverifiable, None),
        };
        TerminalInfo {
            id: self.id.clone(),
            workspace_id: self.workspace_id.clone(),
            state,
            title: self
                .title
                .clone()
                .or_else(|| core.screen.title().map(str::to_owned)),
            cols: core.size.cols,
            rows: core.size.rows,
            pid: self.pid,
            shell: self.shell.clone(),
            cwd: core
                .screen
                .cwd()
                .map(str::to_owned)
                .unwrap_or_else(|| self.cwd.clone()),
            created_at_ms: self.created_at_ms,
            exit,
            holds_secrets: self.holds_secrets,
            git_credential_guard: self.git_credential_guard,
            path_source: self.path_source,
        }
    }

    /// Graceful: hang up and close the terminal, wait up to `grace`, then kill the tree.
    /// Force: kill the tree at once. Either way, what is left of the tree is killed.
    /// An exited terminal still gets the tree kill: it only reaches what was recorded.
    fn kill(
        &self,
        force: bool,
        reason: ExitReason,
        grace: Duration,
        margin: Duration,
    ) -> TerminalInfo {
        let exited = {
            let mut core = lock(&self.core);
            let exited = matches!(core.status, Status::Exited(_));
            if !exited {
                core.kill_reason.get_or_insert(reason);
            }
            exited
        };
        if exited {
            self.tree.kill(self.master.foreground_process_group());
            return self.info();
        }
        if !force {
            self.tree.hangup(self.master.foreground_process_group());
            close_off_thread(&self.master);
            self.wait_for_exit(grace);
        }
        self.tree.kill(self.master.foreground_process_group());
        // A waiter retrying a failed wait tries again now.
        self.changed.notify_all();
        self.wait_for_exit(margin)
    }

    /// Reaps the shell once it has exited, through the tree (0031).
    fn reap(&self, child: &mut PtyChild) -> io::Result<ExitInfo> {
        self.tree
            .reap_shell(|| self.master.foreground_process_group(), || child.wait())
    }

    /// Set before `close` kills the terminal, so a waiter answers `Gone` rather than the kill's exit.
    fn mark_closing(&self) {
        let mut core = lock(&self.core);
        core.closing = true;
        core.pending_startup.clear();
        core.pending_input.clear();
        core.hold_input_until_ready = false;
        drop(core);
        self.changed.notify_all();
    }

    /// Blocks until shell readiness settles, `close` starts, the terminal exits, or `deadline` passes.
    fn wait_for_ready_or_close(&self, deadline: Instant) -> ReadyWait {
        let mut core = lock(&self.core);
        loop {
            if core.closing {
                return ReadyWait::Gone;
            }
            if matches!(core.status, Status::Exited(_)) {
                return ReadyWait::Exited;
            }
            match core.readiness {
                ReadinessState::Ready(signal) => return ReadyWait::Ready(signal),
                ReadinessState::Unsupported => return ReadyWait::Unsupported,
                ReadinessState::TimedOut => return ReadyWait::TimedOut,
                ReadinessState::Exited => return ReadyWait::Exited,
                ReadinessState::Pending => {}
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return ReadyWait::TimedOut;
            }
            core = self
                .changed
                .wait_timeout(core, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Blocks until the exit is recorded, `close` starts, or `deadline` passes, whichever comes first.
    fn wait_for_exit_or_close(&self, deadline: Instant) -> ExitWait {
        let mut core = lock(&self.core);
        loop {
            if matches!(core.status, Status::Exited(_)) {
                return ExitWait::Exited(self.info_locked(&core));
            }
            if core.closing {
                return ExitWait::Gone;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return ExitWait::TimedOut(self.info_locked(&core));
            }
            core = self
                .changed
                .wait_timeout(core, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn wait_for_exit(&self, timeout: Duration) -> TerminalInfo {
        let deadline = Instant::now() + timeout;
        let mut core = lock(&self.core);
        while !matches!(core.status, Status::Exited(_)) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            core = self
                .changed
                .wait_timeout(core, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        self.info_locked(&core)
    }

    /// A failed wait: the process may still run, so attachments stay open.
    fn mark_unverifiable(&self, error: &io::Error) {
        tracing::warn!(terminal = %self.id, error = %error, "a terminal's exit could not be read");
        let mut core = lock(&self.core);
        if matches!(core.status, Status::Live) {
            core.status = Status::Unverifiable;
        }
    }

    /// Waits up to `pause` before the waiter retries a failed wait; a kill cuts it short.
    fn pause_before_retry(&self, pause: Duration) {
        let core = lock(&self.core);
        drop(
            self.changed
                .wait_timeout(core, pause)
                .unwrap_or_else(PoisonError::into_inner),
        );
    }

    /// The confirmed reap: the only way a terminal becomes `Exited`.
    fn record_exit(&self, exit: ExitInfo) {
        let mut core = lock(&self.core);
        core.status = Status::Exited(ExitRecord {
            code: exit.code,
            signal: exit.signal,
            reason: core.kill_reason.unwrap_or(ExitReason::Exited),
            at_ms: now_ms(),
        });
        if core.readiness == ReadinessState::Pending {
            core.readiness = ReadinessState::Exited;
        }
        core.pending_startup.clear();
        core.pending_input.clear();
        core.hold_input_until_ready = false;
        let info = self.info_locked(&core);
        for attachment in core.attachments.drain(..) {
            attachment.push(AttachItem::Exited { info: info.clone() });
        }
        self.changed.notify_all();
    }

    /// The recovery of a lagging attachment: a fresh snapshot, atomically with its queue.
    pub(crate) fn resnapshot(&self, shared: &AttachShared) -> AttachItem {
        let frozen = {
            let core = lock(&self.core);
            let frozen = core.freeze_snapshot();
            let mut queue = lock(&shared.queue);
            queue.clear();
            queue.lagging = false;
            queue.snapshot_at = Some(Instant::now());
            if matches!(core.status, Status::Exited(_)) {
                queue.push_back(AttachItem::Exited {
                    info: self.info_locked(&core),
                });
                queue.ended = true;
            }
            frozen
        };
        #[cfg(test)]
        note_lock_state(self);
        // Returned straight to the reader of this attachment, so nothing queues ahead of it.
        frozen.into_item()
    }

    pub(crate) fn detach(&self, shared: &Arc<AttachShared>) {
        let mut replies = Vec::new();
        {
            let mut core = lock(&self.core);
            core.attachments
                .retain(|attachment| !Arc::ptr_eq(attachment, shared));
            let leaving = attachment_key(shared);
            // A query no attached client received can only be answered by the service, and
            // once answered, no late reply to it can come.
            core.held.retain_mut(|query| {
                query.witnesses.retain(|witness| *witness != leaving);
                if !query.witnesses.is_empty() {
                    return true;
                }
                if !query.answered {
                    replies.extend_from_slice(&query.reply);
                }
                false
            });
        }
        if !replies.is_empty() {
            // A failed reply means the terminal is closing; the waiter records that.
            let _ = self.master.write_all(&replies);
        }
    }
}

/// Identity of an attachment while it is registered.
fn attachment_key(attachment: &Arc<AttachShared>) -> usize {
    Arc::as_ptr(attachment).addr()
}

/// Writes the reply of every held query not yet answered into `replies`, marking it answered.
fn answer_held(held: &mut VecDeque<HeldQuery>, replies: &mut Vec<u8>) {
    for query in held.iter_mut().filter(|query| !query.answered) {
        replies.extend_from_slice(&query.reply);
        query.answered = true;
    }
}

/// Byte ranges of the cursor position reports (`ESC [ row ; col R`) in a client's input.
fn cursor_reports(bytes: &[u8]) -> Vec<std::ops::Range<usize>> {
    let mut reports = Vec::new();
    let mut at = 0;
    while let Some(found) = bytes[at..].windows(2).position(|pair| pair == b"\x1b[") {
        let start = at + found;
        let body_start = start + 2;
        let body = bytes[body_start..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit() || **byte == b';')
            .count();
        let body_end = body_start + body;
        let separators = bytes[body_start..body_end]
            .iter()
            .filter(|byte| **byte == b';')
            .count();
        if bytes.get(body_end) == Some(&b'R') && separators == 1 {
            reports.push(start..body_end + 1);
        }
        at = body_start;
    }
    reports
}

fn read_output(terminal: &Terminal, mut reader: PtyReader, _done: mpsc::Sender<()>) {
    let mut buffer = vec![0_u8; READ_CHUNK];
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            // On Windows a read fails once the pseudoconsole is closed: end of output.
            Err(_) => break,
        };
        let theme = terminal.theme.get();
        let outcome = lock(&terminal.core).ingest(&buffer[..read], theme);
        if outcome.notify_ready {
            terminal.changed.notify_all();
        }
        if !outcome.replies.is_empty() {
            // A failed reply means the terminal is closing; the waiter records that.
            let _ = terminal.master.write_all(&outcome.replies);
        }
        if !outcome.startup_flush.is_empty() {
            let _ = terminal.master.write_all(&outcome.startup_flush);
        }
    }
}

fn wait_for_readiness_deadline(terminal: &Terminal, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let flushed = {
        let mut core = lock(&terminal.core);
        loop {
            if core.closing
                || matches!(core.status, Status::Exited(_))
                || core.readiness != ReadinessState::Pending
            {
                return;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                core.readiness = ReadinessState::TimedOut;
                break core.take_pending_writes();
            }
            core = terminal
                .changed
                .wait_timeout(core, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    };
    terminal.changed.notify_all();
    if !flushed.is_empty() {
        let _ = terminal.master.write_all(&flushed);
    }
}

fn wait_for_exit(
    terminal: &Terminal,
    mut child: PtyChild,
    drained: &mpsc::Receiver<()>,
    manager: &Weak<Inner>,
) {
    let mut pause = WAIT_RETRY_FIRST;
    let exit = loop {
        match terminal.reap(&mut child) {
            Ok(exit) => break exit,
            Err(error) => {
                terminal.mark_unverifiable(&error);
                terminal.pause_before_retry(pause);
                pause = (pause * 2).min(WAIT_RETRY_MAX);
            }
        }
    };
    // Close first: on Windows that is what ends the output. The channel disconnects when
    // the reader ends, so every attachment has all the output before `Exited`.
    close_off_thread(&terminal.master);
    let _ = drained.recv_timeout(DRAIN_LIMIT);
    // Retired first: whoever `record_exit` wakes (a kill) already sees the live count lowered.
    if let Some(manager) = manager.upgrade() {
        manager.retire(&terminal.id);
    }
    terminal.record_exit(exit);
}

/// Renders a frozen screen as plain text. Its snapshot is replayed into a fresh emulator of the same size, which yields the
/// scrollback, oldest first, and then the visible rows; without `with_scrollback` only the visible rows are kept. Each line
/// loses its trailing blanks, and so do the blank lines at the end.
fn plain_text(frozen: FrozenScreen, cols: u16, rows: u16, with_scrollback: bool) -> String {
    let (Some(rows_nz), Some(cols_nz)) = (NonZeroU16::new(rows), NonZeroU16::new(cols)) else {
        return String::new();
    };
    let mut replay = vt100::Parser::new(rows_nz, cols_nz, SCROLLBACK_ROWS);
    replay.process(&frozen.serialize());
    let screen = replay.screen_mut();
    let scrollback = screen.scrollback_len();
    let first = if with_scrollback { 0 } else { scrollback };
    let mut lines: Vec<String> = Vec::with_capacity(scrollback + usize::from(rows));
    for index in first..scrollback + usize::from(rows) {
        let (view_row, offset) = if index < scrollback {
            // With the view at `len - index`, its first row is scrollback row `index`.
            (0, scrollback - index)
        } else {
            (index - scrollback, 0)
        };
        screen.set_scrollback(offset);
        let row = screen.rows(0, cols).nth(view_row).unwrap_or_default();
        lines.push(row.trim_end().to_owned());
    }
    screen.set_scrollback(0);
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::TerminalManager;
    use crate::attach::Attachment;

    #[test]
    fn visible_text_leaves_out_what_scrolled_off_the_screen() {
        let mut screen = crate::screen::Screen::new(20, 3);
        screen.process(b"old line\r\nline two\r\nline three\r\nline four\r\nprompt>");
        let all = super::plain_text(screen.freeze(), 20, 3, true);
        let visible = super::plain_text(screen.freeze(), 20, 3, false);
        assert!(
            all.contains("old line") && all.contains("line two"),
            "{all:?}"
        );
        assert!(
            !visible.contains("old line") && !visible.contains("line two"),
            "{visible:?}"
        );
        assert_eq!(
            visible, "line three\nline four\nprompt>",
            "the visible rows only"
        );
    }

    fn is_send<T: Send>() {}
    fn is_send_sync<T: Send + Sync>() {}

    #[test]
    fn finds_only_cursor_position_reports() {
        use super::cursor_reports;
        assert_eq!(cursor_reports(b"\x1b[12;40R"), vec![0..8]);
        assert_eq!(cursor_reports(b"a\x1b[1;1Rb\x1b[3;4R"), vec![1..7, 8..14]);
        // Arrow keys, a bare `R` and a report without a column are not answers.
        assert!(cursor_reports(b"\x1b[A\x1b[1;5A R \x1b[5R").is_empty());
    }

    fn core_with(answers: &[super::QueryAnswers]) -> super::Core {
        let mut core = super::Core::new(crate::pty::PtySize { cols: 80, rows: 24 });
        for answer in answers {
            core.attachments
                .push(std::sync::Arc::new(crate::attach::AttachShared::new(
                    *answer,
                )));
        }
        core
    }

    #[test]
    fn the_service_answers_colour_queries_when_no_emulator_is_attached() {
        use super::{QueryAnswers, TerminalTheme};
        let mut core = core_with(&[]);
        assert_eq!(
            core.ingest(b"\x1b]11;?\x07", TerminalTheme::Dark).replies,
            b"\x1b]11;rgb:1010/1010/1212\x07"
        );
        assert_eq!(
            core.ingest(b"x\x1b]10;?\x1b\\", TerminalTheme::Light)
                .replies,
            b"\x1b]10;rgb:1f1f/1f1f/2626\x1b\\"
        );
        // Split across reads, the reply follows the read that completes the query.
        assert!(
            core.ingest(b"\x1b]12;", TerminalTheme::Dark)
                .replies
                .is_empty()
        );
        assert_eq!(
            core.ingest(b"?\x07", TerminalTheme::Dark).replies,
            b"\x1b]12;rgb:e8e8/e8e8/ecec\x07"
        );
        // A log tail answers nothing, so the service still does.
        let mut core = core_with(&[QueryAnswers::Service]);
        assert_eq!(
            core.ingest(b"\x1b]11;?\x1b\\", TerminalTheme::Dark).replies,
            b"\x1b]11;rgb:1010/1010/1212\x1b\\"
        );
        assert!(core.held.is_empty());
    }

    #[test]
    fn an_attached_emulator_answers_colour_queries_itself() {
        use super::{QueryAnswers, TerminalTheme};
        let mut core = core_with(&[QueryAnswers::Client]);
        assert!(
            core.ingest(b"\x1b]11;?\x07", TerminalTheme::Dark)
                .replies
                .is_empty()
        );
        assert!(
            core.ingest(b"\x1b]10;?\x1b\\", TerminalTheme::Dark)
                .replies
                .is_empty()
        );
        // Not held: an emulator that ignores colour queries must not stall the program.
        assert!(core.held.is_empty());
        // The cursor query is still held for it.
        assert!(
            core.ingest(b"\x1b[6n", TerminalTheme::Dark)
                .replies
                .is_empty()
        );
        assert_eq!(core.held.len(), 1);
    }

    #[test]
    fn the_service_answers_capability_queries_when_no_emulator_is_attached() {
        use super::TerminalTheme;
        let mut core = core_with(&[]);
        // Version 0.1.0 packs to 100; bump this literal with the workspace version.
        assert_eq!(
            core.ingest(b"\x1b[c", TerminalTheme::Dark).replies,
            b"\x1b[?62;22c"
        );
        assert_eq!(
            core.ingest(b"\x1b[0c", TerminalTheme::Dark).replies,
            b"\x1b[?62;22c"
        );
        assert_eq!(
            core.ingest(b"\x1b[>c", TerminalTheme::Dark).replies,
            b"\x1b[>0;100;0c"
        );
        assert_eq!(
            core.ingest(b"\x1b[>0c", TerminalTheme::Dark).replies,
            b"\x1b[>0;100;0c"
        );
        let xtversion = format!("\x1bP>|MassOrca {}\x1b\\", env!("CARGO_PKG_VERSION"));
        assert_eq!(
            core.ingest(b"\x1b[>q", TerminalTheme::Dark).replies,
            xtversion.as_bytes()
        );
        assert_eq!(
            core.ingest(b"\x1b[>0q", TerminalTheme::Dark).replies,
            xtversion.as_bytes()
        );
        assert_eq!(
            core.ingest(b"\x1b[5n", TerminalTheme::Dark).replies,
            b"\x1b[0n"
        );
        // Split across reads, the reply follows the read that completes the query.
        assert!(
            core.ingest(b"\x1b[", TerminalTheme::Dark)
                .replies
                .is_empty()
        );
        assert_eq!(
            core.ingest(b"c", TerminalTheme::Dark).replies,
            b"\x1b[?62;22c"
        );
        assert!(core.held.is_empty());
    }

    #[test]
    fn an_attached_emulator_answers_capability_queries_and_the_service_repeats_none() {
        use super::{QueryAnswers, TerminalTheme};
        let mut core = core_with(&[QueryAnswers::Client]);
        assert!(
            core.ingest(b"\x1b[c\x1b[>q\x1b[5n", TerminalTheme::Dark)
                .replies
                .is_empty()
        );
        // Not held: an emulator that ignores these must not stall the program.
        assert!(core.held.is_empty());
        // A log tail answers nothing, so the service answers each query once.
        let mut core = core_with(&[QueryAnswers::Service]);
        assert_eq!(
            core.ingest(b"\x1b[c", TerminalTheme::Dark).replies,
            b"\x1b[?62;22c"
        );
    }

    #[test]
    fn the_service_reports_the_private_modes_it_follows_and_no_others() {
        use super::{QueryAnswers, TerminalTheme};
        let mut core = core_with(&[]);
        // Autowrap and the cursor start set; the rest start reset.
        assert_eq!(
            core.ingest(b"\x1b[?7$p", TerminalTheme::Dark).replies,
            b"\x1b[?7;1$y"
        );
        assert_eq!(
            core.ingest(b"\x1b[?25$p", TerminalTheme::Dark).replies,
            b"\x1b[?25;1$y"
        );
        assert_eq!(
            core.ingest(b"\x1b[?1$p", TerminalTheme::Dark).replies,
            b"\x1b[?1;2$y"
        );
        assert_eq!(
            core.ingest(b"\x1b[?6$p", TerminalTheme::Dark).replies,
            b"\x1b[?6;2$y"
        );
        assert_eq!(
            core.ingest(b"\x1b[?1049$p", TerminalTheme::Dark).replies,
            b"\x1b[?1049;2$y"
        );
        assert_eq!(
            core.ingest(b"\x1b[?2004$p", TerminalTheme::Dark).replies,
            b"\x1b[?2004;2$y"
        );
        // Split across reads, the reply follows the read that completes the query.
        assert!(
            core.ingest(b"\x1b[?20", TerminalTheme::Dark)
                .replies
                .is_empty()
        );
        assert_eq!(
            core.ingest(b"04$p", TerminalTheme::Dark).replies,
            b"\x1b[?2004;2$y"
        );
        // Set and reset change the answer.
        core.ingest(
            b"\x1b[?1h\x1b[?6h\x1b[?25l\x1b[?7l\x1b[?2004h",
            TerminalTheme::Dark,
        );
        assert_eq!(
            core.ingest(b"\x1b[?1$p", TerminalTheme::Dark).replies,
            b"\x1b[?1;1$y"
        );
        assert_eq!(
            core.ingest(b"\x1b[?6$p", TerminalTheme::Dark).replies,
            b"\x1b[?6;1$y"
        );
        assert_eq!(
            core.ingest(b"\x1b[?25$p", TerminalTheme::Dark).replies,
            b"\x1b[?25;2$y"
        );
        assert_eq!(
            core.ingest(b"\x1b[?7$p", TerminalTheme::Dark).replies,
            b"\x1b[?7;2$y"
        );
        assert_eq!(
            core.ingest(b"\x1b[?2004$p", TerminalTheme::Dark).replies,
            b"\x1b[?2004;1$y"
        );
        core.ingest(b"\x1b[?1049h", TerminalTheme::Dark);
        assert_eq!(
            core.ingest(b"\x1b[?1049$p", TerminalTheme::Dark).replies,
            b"\x1b[?1049;1$y"
        );
        // A mode the screen does not follow is not recognised, mouse reporting included.
        assert_eq!(
            core.ingest(b"\x1b[?1000$p", TerminalTheme::Dark).replies,
            b"\x1b[?1000;0$y"
        );
        assert_eq!(
            core.ingest(b"\x1b[?99999$p", TerminalTheme::Dark).replies,
            b"\x1b[?99999;0$y"
        );
        assert!(core.held.is_empty());
        // An attached emulator answers the mode query itself.
        let mut emulator = core_with(&[QueryAnswers::Client]);
        assert!(
            emulator
                .ingest(b"\x1b[?7$p", TerminalTheme::Dark)
                .replies
                .is_empty()
        );
    }

    #[test]
    fn the_manager_theme_picks_the_palette() {
        let manager = TerminalManager::new(super::ManagerConfig::new(
            crate::shell::EnvSnapshot::current(),
            "test",
        ));
        assert_eq!(manager.theme(), super::TerminalTheme::Dark);
        manager.set_theme(super::TerminalTheme::Light);
        assert_eq!(manager.theme(), super::TerminalTheme::Light);
    }

    #[test]
    fn pinned_exited_terminals_are_not_evicted_and_do_not_count_toward_the_cap() {
        use super::excess_exited;
        use std::collections::{HashSet, VecDeque};
        let ids = |names: &[&str]| -> VecDeque<String> {
            names.iter().map(|name| (*name).to_owned()).collect()
        };
        let mut exited = ids(&["a", "b", "c", "d"]);
        let pinned: HashSet<String> = HashSet::from(["a".to_owned()]);
        assert_eq!(excess_exited(&mut exited, &pinned, 2), ["b"]);
        assert_eq!(exited, ids(&["a", "c", "d"]));

        let mut exited = ids(&["a", "b"]);
        let pinned: HashSet<String> = HashSet::from(["a".to_owned()]);
        assert!(excess_exited(&mut exited, &pinned, 1).is_empty());
        assert_eq!(exited, ids(&["a", "b"]));
    }

    #[test]
    fn handles_cross_threads_and_tasks() {
        is_send_sync::<TerminalManager>();
        is_send::<Attachment>();
    }

    #[tokio::test]
    async fn the_next_future_is_send() {
        fn send_future<F: std::future::Future + Send>(_: &F) {}
        let manager = TerminalManager::new(super::ManagerConfig::new(
            crate::shell::EnvSnapshot::default(),
            "0.0.0-test",
        ));
        if let Ok(mut attachment) = manager.attach("missing", None, super::QueryAnswers::Service) {
            send_future(&attachment.next());
        }
    }

    #[test]
    fn a_resize_sets_the_screen_model_to_the_new_size() {
        use std::collections::BTreeMap;

        use super::{CreateSpec, ShellChoice};
        use crate::pty::PtySize;

        let manager = TerminalManager::new(super::ManagerConfig::new(
            crate::shell::EnvSnapshot::current(),
            "0.0.0-test",
        ));
        // A program that prints nothing, so the output reader rarely holds the lock when the probe looks.
        let shell = if cfg!(windows) {
            ShellChoice {
                program: "cmd.exe".to_owned(),
                args: ["/d", "/c", "pause >nul"].map(str::to_owned).to_vec(),
            }
        } else {
            ShellChoice {
                program: "sleep".to_owned(),
                args: vec!["30".to_owned()],
            }
        };
        let info = manager
            .create(CreateSpec {
                workspace_id: "ws".to_owned(),
                cwd: std::env::temp_dir(),
                shell: Some(shell),
                env: BTreeMap::new(),
                size: PtySize { cols: 80, rows: 24 },
                title: None,
                request_id: None,
                holds_secrets: false,
            })
            .expect("create the terminal");
        let size = PtySize {
            cols: 100,
            rows: 30,
        };

        manager.resize(&info.id, size).expect("resize");

        let terminal = super::lock(&manager.inner.registry)
            .terminals
            .get(&info.id)
            .cloned()
            .expect("the terminal is registered");
        let core = super::lock(&terminal.core);
        assert_eq!(core.size, size);
        assert_eq!(core.screen.size(), (100, 30));
        drop(core);
        manager.kill(&info.id, true).expect("kill");
    }

    /// A snapshot is serialized only once the terminal lock is free, so the PTY reader is never
    /// held up by building it (decision 0034). The seam records the lock state at that point.
    #[test]
    fn a_snapshot_is_serialized_after_the_terminal_lock_is_released() {
        use std::cell::Cell;
        use std::collections::BTreeMap;

        use super::{CreateSpec, LOCK_FREE_AT_SERIALIZE, ShellChoice};
        use crate::pty::PtySize;

        let manager = TerminalManager::new(super::ManagerConfig::new(
            crate::shell::EnvSnapshot::current(),
            "0.0.0-test",
        ));
        let shell = if cfg!(windows) {
            ShellChoice {
                program: "cmd.exe".to_owned(),
                args: vec!["/d".to_owned()],
            }
        } else {
            ShellChoice {
                program: "sh".to_owned(),
                args: Vec::new(),
            }
        };
        let info = manager
            .create(CreateSpec {
                workspace_id: "ws".to_owned(),
                cwd: std::env::temp_dir(),
                shell: Some(shell),
                env: BTreeMap::new(),
                size: PtySize { cols: 80, rows: 24 },
                title: None,
                request_id: None,
                holds_secrets: false,
            })
            .expect("create the terminal");

        // The reader thread may hold the lock for a moment; attach holding it itself would fail every attempt.
        let mut seen = Vec::new();
        for _ in 0..20 {
            LOCK_FREE_AT_SERIALIZE.with(|free| free.set(None));
            let attachment = manager
                .attach(&info.id, None, super::QueryAnswers::Service)
                .expect("attach");
            drop(attachment);
            let free = LOCK_FREE_AT_SERIALIZE.with(Cell::get);
            seen.push(free);
            if free == Some(true) {
                break;
            }
        }
        assert_eq!(seen.last().copied().flatten(), Some(true), "{seen:?}");
        manager.kill(&info.id, true).expect("kill");
    }

    /// A shell that exits while a background process still holds its terminal: the reader
    /// and the waiter must end, which releases the terminal's buffers (decision 0034).
    #[test]
    fn a_shell_that_exits_releases_its_reader_and_waiter() {
        use std::collections::BTreeMap;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        use super::{CreateSpec, ShellChoice, TerminalState};
        use crate::pty::PtySize;

        let manager = TerminalManager::new(super::ManagerConfig::new(
            crate::shell::EnvSnapshot::current(),
            "0.0.0-test",
        ));
        let (program, args): (&str, Vec<&str>) = if cfg!(windows) {
            (
                "cmd.exe",
                vec!["/d", "/c", "start /b ping -n 120 127.0.0.1 >nul & exit 0"],
            )
        } else {
            ("bash", vec!["-c", "set -m; sleep 120 & exit 0"])
        };
        let info = manager
            .create(CreateSpec {
                workspace_id: "ws".to_owned(),
                cwd: std::env::temp_dir(),
                shell: Some(ShellChoice {
                    program: program.to_owned(),
                    args: args.into_iter().map(str::to_owned).collect(),
                }),
                env: BTreeMap::new(),
                size: PtySize { cols: 80, rows: 24 },
                title: None,
                request_id: None,
                holds_secrets: false,
            })
            .expect("create the terminal");
        let terminal = super::lock(&manager.inner.registry)
            .terminals
            .get(&info.id)
            .cloned()
            .expect("the terminal is registered");

        let deadline = Instant::now() + Duration::from_secs(10);
        while manager.get(&info.id).expect("listed").state != TerminalState::Exited {
            assert!(Instant::now() < deadline, "the shell did not exit");
            std::thread::sleep(Duration::from_millis(20));
        }
        // Only the registry and this test hold the terminal once the reader and waiter end.
        while Arc::strong_count(&terminal) != 2 {
            assert!(
                Instant::now() < deadline,
                "the reader or the waiter still holds the terminal"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn core_ingest_releases_startup_and_queued_input_on_readiness_signal_and_tracks_osc7() {
        use super::{Core, ReadinessState, TerminalTheme};
        use crate::pty::PtySize;
        use crate::readiness::ReadySignal;

        let mut core =
            Core::with_readiness(PtySize { cols: 80, rows: 24 }, ReadinessState::Pending);
        core.pending_startup = b"echo startup\n".to_vec();
        core.hold_input_until_ready = true;
        core.pending_input = b"echo typed\n".to_vec();

        // Unrelated output + OSC 7 updates cwd but keeps the readiness barrier closed.
        let before = core.ingest(
            b"welcome\r\n\x1b]7;file://localhost/tmp/work\x07",
            TerminalTheme::Dark,
        );
        assert_eq!(core.readiness, ReadinessState::Pending);
        assert!(!before.notify_ready);
        assert!(before.startup_flush.is_empty());
        assert_eq!(core.screen.cwd(), Some("/tmp/work"));

        // Split readiness marker releases startup command followed by queued user input.
        let half = core.ingest(b"\x1b]133;", TerminalTheme::Dark);
        assert_eq!(core.readiness, ReadinessState::Pending);
        assert!(half.startup_flush.is_empty());

        let ready = core.ingest(b"A\x07", TerminalTheme::Dark);
        assert_eq!(
            core.readiness,
            ReadinessState::Ready(ReadySignal::PromptMarker)
        );
        assert!(ready.notify_ready);
        assert_eq!(ready.startup_flush, b"echo startup\necho typed\n");
        assert!(!core.hold_input_until_ready);
    }
}
