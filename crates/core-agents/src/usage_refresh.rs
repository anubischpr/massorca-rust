//! The delegated usage refresh (decision 0056, amendment of 2026-11-30): an account whose access token expired, or was
//! refused, has its own vendor CLI rotate it, as a session of the account would.
//!
//! MassOrca never refreshes a token itself: the refresh token never leaves this crate, and is never sent by MassOrca
//! (decision 0176). Instead the kind's declared program ([`UsageRefreshDecl`]) starts hidden, with the kind's home
//! variable set to the account's own MassOrca home, never the person's own vendor folders, and is handed the vendor's
//! usage command, which a signed-in CLI answers after refreshing its sign-in. Only a built-in kind's declaration is
//! used: a package or profile cannot make the service start a program unattended.
//!
//! - Its working folder is a fixed empty folder inside the account home ([`WORK_DIR`]), recorded as trusted in the
//!   account home's own trust store first (decision 0099's `folder_trust`), so the CLI does not ask to trust it.
//! - In a terminal, nothing is written until the screen shows what the declaration names as the CLI's input prompt
//!   (`ready`): keys are never typed into a screen this module does not know, such as a trust or login dialog. When the
//!   prompt never shows, nothing is sent and the run ends at its time limit.
//! - Its environment is the account commands' (decision 0059), without the base-URL and loader overrides of
//!   [`RUN_STRIP`], so the unattended CLI talks to its vendor only, as the person's own CLI would.
//! - It is stopped, its whole process tree, as soon as the credential file changes, when it exits, or at its declared time
//!   limit; a guard stops it on every path out, a panic included. While it runs the account is busy
//!   ([`crate::accounts::RefreshMark`]): no removal, sign-in again, decision or session launch takes it.
//! - It is never a login. Besides the credential it may write the CLI's own state in the account home, as any start of
//!   it does: Claude Code's `.claude.json` (start counters, the trusted folder) and its history and project folders
//!   under that home. Its output is read only to find the prompt and answer the terminal's cursor query, never kept or
//!   logged.
//!
//! The caller decides when this runs (the usage service: at most once per token, under its backoff) and reads the
//! credential again afterwards. A run that did not rotate the credential leaves the old token, which the caller already
//! knows the endpoint refused: it reads the account signed out from that, without asking the endpoint again.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use massorca_core_terminal::EnvValue;
use massorca_core_terminal::process_tree::ProcessTree;
use massorca_core_terminal::pty::{self, PtyMaster, PtySize, SpawnSpec};
use massorca_protocol::codes;

use crate::account_check::{account_command, account_strip_names};
use crate::account_credential::Fingerprint;
use crate::credentials;
use crate::kind::{KindDecl, UsageRefreshDecl};
use crate::process_tree;
use crate::sessions::{AgentError, Agents};

/// How often the credential file is looked at while the CLI runs.
const POLL: Duration = Duration::from_millis(200);
/// How long the CLI may go on after the file changed, so it finishes writing before it is stopped.
const SETTLE: Duration = Duration::from_millis(300);
/// The hidden terminal's size.
const SIZE: PtySize = PtySize {
    cols: 120,
    rows: 40,
};
/// The cursor position query a CLI may wait on before it draws (ConPTY sends one at start), and the reply given.
const CURSOR_QUERY: &[u8] = b"\x1b[6n";
const CURSOR_REPLY: &[u8] = b"\x1b[1;1R";
/// The newest screen text kept to look for the prompt in, in bytes.
const SCREEN_TAIL: usize = 16 * 1024;
/// The refresh's working folder, inside the account home: a fixed empty folder, so one trust entry serves every run.
pub(crate) const WORK_DIR: &str = ".massorca-usage-refresh";
/// Variables the unattended run never sees, beyond the account commands' own list: base-URL overrides that would send
/// the CLI, and its tokens, to another host, and a loader override that would run other code in it.
pub(crate) const RUN_STRIP: &[&str] = &["ANTHROPIC_BASE_URL", "OPENAI_BASE_URL", "NODE_OPTIONS"];

/// What a delegated refresh that ran did to the account's credential file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refreshed {
    /// The file changed while the CLI ran: read the credential again.
    Rotated,
    /// The CLI ran, was handed its usage command, and stopped, and the file is as it was: the vendor refused to refresh.
    Unchanged,
    /// The CLI ran in a terminal that never showed its input prompt, so it was handed nothing, and the file is as it
    /// was. Not a refusal: the run could not ask.
    PromptNotFound,
    /// A session launch on the account stopped the CLI before it rotated the file (decision 0056, amendment of
    /// 2026-11-30): the launched session refreshes the credential itself.
    Stopped,
}

/// How a delegated refresh's CLI ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ended {
    /// The credential file changed; the CLI was stopped after [`SETTLE`].
    Changed,
    /// The CLI exited on its own.
    Exited,
    /// The CLI was still running at its time limit, and was stopped.
    TimedOut,
    /// A session launch asked for the account: the CLI was stopped.
    Stopped,
}

/// Why a delegated refresh did not run. No variant holds anything read from a file or printed by the CLI.
#[derive(Debug, thiserror::Error)]
pub enum UsageRefreshError {
    /// The kind is not a built-in one that declares a usage refresh, or it declares no credentials.
    #[error("agent kind {kind} declares no usage refresh")]
    Unsupported { kind: String },
    /// The kind, its program or the account was refused, or the account is busy.
    #[error("{}", .0.message)]
    Refused(AgentError),
    /// The CLI could not be started.
    #[error("the usage refresh of agent kind {kind} could not start its program")]
    NotStarted { kind: String },
}

impl From<AgentError> for UsageRefreshError {
    fn from(error: AgentError) -> Self {
        Self::Refused(error)
    }
}

/// What the CLI is handed and how long it may run.
struct Plan<'a> {
    input: &'a [String],
    start_delay: Duration,
    timeout: Duration,
}

/// The usage refresh a kind may run: its built-in declaration's, and only when `decl` declares that same one. A package
/// or a profile can declare a kind, but never a program the service starts unattended.
pub(crate) fn built_in_refresh(decl: &KindDecl) -> Option<UsageRefreshDecl> {
    let declared = decl.usage_refresh.as_ref()?;
    crate::catalog::built_ins()
        .into_iter()
        .find(|built_in| built_in.id == decl.id)
        .and_then(|built_in| built_in.usage_refresh)
        .filter(|built_in| built_in == declared)
}

impl Agents {
    /// Whether a live run of a session uses `account`: its CLI rotates the account's credential itself, so usage waits for
    /// it instead of starting another (decision 0056, amendment of 2026-11-30). The same live runs an account's removal
    /// and its sign-in again refuse (decision 0059).
    pub fn account_in_live_session(&self, account: &str) -> bool {
        self.live_runs()
            .values()
            .any(|run| run.account.as_deref() == Some(account))
    }

    /// Runs the delegated usage refresh of `account` of `kind` (see the module): the built-in kind's declared program,
    /// hidden, in the account's own home, handed its usage command once its prompt shows, and stopped by the time limit
    /// at the latest. Blocking, for up to the declared `timeout_ms` and a little over.
    ///
    /// Refused before anything starts: for a kind that is not built in or declares no `usage_refresh` or `credentials`
    /// (`Unsupported`), a kind or program that cannot run, an account that is not one of `kind`'s or whose home is not
    /// usable, and an account that is being removed, signing in or decided, already refreshing, or used by a live run
    /// (`agent.busy`).
    pub fn refresh_usage_credential(
        &self,
        kind: &str,
        account: &str,
    ) -> Result<Refreshed, UsageRefreshError> {
        let (decl, program) = self.runnable_kind(kind)?;
        let refresh = built_in_refresh(&decl).ok_or_else(|| UsageRefreshError::Unsupported {
            kind: kind.to_owned(),
        })?;
        self.refresh_with(&decl, &program, &refresh, account)
    }

    /// [`Agents::refresh_usage_credential`] with `refresh`, which the caller vouched for.
    pub(crate) fn refresh_with(
        &self,
        decl: &KindDecl,
        program: &Path,
        refresh: &UsageRefreshDecl,
        account: &str,
    ) -> Result<Refreshed, UsageRefreshError> {
        let kind = decl.id.as_str();
        let unsupported = || UsageRefreshError::Unsupported {
            kind: kind.to_owned(),
        };
        let credential_decl = decl.credentials.clone().ok_or_else(unsupported)?;
        self.account_of(kind, account)?;
        // Taken under the homes gate, which a launch holds until its run is registered, so a launch either shows as a
        // live run here or sees the mark; held until this returns, whatever happens: the account is busy for the whole run.
        let (mark, home, work_dir, before) = {
            let _gate = credentials::lock_homes();
            let mark =
                self.begin_usage_refresh(account, Duration::from_millis(refresh.timeout_ms))?;
            let home = credentials::usable_account_home(self.profile_dir(), kind, account)?
                .ok_or_else(|| {
                    AgentError::new(
                        codes::AGENT_CREDENTIALS_INVALID,
                        format!("account {account} of agent kind {kind} has no home"),
                    )
                })?;
            let work_dir = prepare_work_dir(decl, &home)?;
            let before = self.credential_fingerprint(kind, account);
            (mark, home, work_dir, before)
        };
        // While the CLI runs, only the file's size and time are looked at: opening it to read could make the CLI's own
        // write fail on Windows. The file is read, through the usual checks, once the CLI is stopped.
        let file = credential_decl
            .files
            .iter()
            .find(|name| credential_decl.required(name))
            .map(|name| home.join(name))
            .ok_or_else(unsupported)?;
        let stamp = |path: &Path| {
            std::fs::symlink_metadata(path)
                .ok()
                .map(|meta| (meta.len(), meta.modified().ok()))
        };
        let started = stamp(&file);
        let changed = || stamp(&file) != started;
        let stopped = || mark.run().stop_requested();
        let strip = run_strip_names(decl);
        let plan = Plan {
            input: &refresh.input,
            start_delay: Duration::from_millis(refresh.start_delay_ms),
            timeout: Duration::from_millis(refresh.timeout_ms),
        };
        let ended = if refresh.terminal {
            let base = std::env::vars_os().filter_map(|(name, value)| {
                Some((name.into_string().ok()?, value.into_string().ok()?))
            });
            let env = terminal_env(base, &credential_decl.home_env, &home, &strip);
            run_in_terminal(program, refresh, &work_dir, env, &plan, &changed, &stopped)
        } else {
            let mut command = account_command(
                program,
                &refresh.args,
                &home,
                &credential_decl.home_env,
                &strip,
            );
            command.current_dir(&work_dir);
            run_piped(command, &plan, &changed, &stopped)
        }
        .map_err(|()| UsageRefreshError::NotStarted {
            kind: kind.to_owned(),
        })?;
        // Read a few times: one read that fails says nothing, as the CLI's tree may still be letting go of the file.
        let after = (0..5).find_map(|attempt| {
            if attempt > 0 {
                thread::sleep(POLL);
            }
            self.locked_fingerprint(kind, account)
        });
        let (ended, sent) = ended;
        let refreshed = if after.is_some() && after != before {
            Refreshed::Rotated
        } else if ended == Ended::Stopped {
            Refreshed::Stopped
        } else if refresh.terminal && !sent {
            Refreshed::PromptNotFound
        } else {
            Refreshed::Unchanged
        };
        tracing::debug!(kind, ?ended, ?refreshed, "a delegated usage refresh ran");
        Ok(refreshed)
    }

    /// Which credential file the account has now, as a [`Fingerprint`] of its bytes; `None` when it cannot be read. The
    /// caller holds [`credentials::lock_homes`].
    fn credential_fingerprint(&self, kind: &str, account: &str) -> Option<Fingerprint> {
        credentials::read_account_credential(
            self.profile_dir(),
            self.kind_packages(),
            kind,
            account,
        )
        .ok()
        .map(|bytes| Fingerprint::of(&bytes))
    }

    /// [`Agents::credential_fingerprint`], taking the homes lock for the read only.
    fn locked_fingerprint(&self, kind: &str, account: &str) -> Option<Fingerprint> {
        let _gate = credentials::lock_homes();
        self.credential_fingerprint(kind, account)
    }
}

/// The refresh's working folder, [`WORK_DIR`] in the account `home`: created when missing, refused when it is anything
/// but a plain folder, and recorded as trusted in the home's own trust store, for a kind that has one. The trust is
/// best effort: without it, the prompt never shows and nothing is sent. The caller holds the homes gate.
fn prepare_work_dir(decl: &KindDecl, home: &Path) -> Result<PathBuf, AgentError> {
    let work_dir = home.join(WORK_DIR);
    let refused = || {
        AgentError::new(
            codes::AGENT_CREDENTIALS_INVALID,
            format!(
                "the usage refresh folder of an account of agent kind {} is not a plain folder",
                decl.id
            ),
        )
    };
    if std::fs::symlink_metadata(&work_dir).is_err() {
        std::fs::create_dir(&work_dir).map_err(|_| refused())?;
    }
    match std::fs::symlink_metadata(&work_dir) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
        _ => return Err(refused()),
    }
    let _note = crate::folder_trust::trust_folder(
        decl,
        Some(home),
        &work_dir,
        crate::sources::service_home().as_deref(),
    );
    Ok(work_dir)
}

/// The variables the run removes: the account commands' ([`account_strip_names`]), then [`RUN_STRIP`].
pub(crate) fn run_strip_names(decl: &KindDecl) -> Vec<String> {
    let mut names = account_strip_names(decl);
    for name in RUN_STRIP {
        if !names.iter().any(|listed| same_name(listed, name)) {
            names.push((*name).to_owned());
        }
    }
    names
}

/// Whether two variable names are one: without case on Windows.
fn same_name(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// The hidden terminal's whole environment: `base` (the service's own), without the names in `strip`, with the account's
/// home variable and a terminal type.
fn terminal_env(
    base: impl Iterator<Item = (String, String)>,
    home_env: &str,
    home: &Path,
    strip: &[String],
) -> Vec<(String, EnvValue)> {
    let set = [
        (home_env.to_owned(), home.display().to_string()),
        ("TERM".to_owned(), "xterm-256color".to_owned()),
    ];
    let mut env: Vec<(String, EnvValue)> = base
        .filter(|(name, _)| {
            !strip.iter().any(|stripped| same_name(stripped, name))
                && !set.iter().any(|(own, _)| same_name(own, name))
        })
        .map(|(name, value)| (name, EnvValue::new(value)))
        .collect();
    env.extend(
        set.into_iter()
            .map(|(name, value)| (name, EnvValue::new(value))),
    );
    env
}

/// Hands the CLI its input once the start delay passed and `ready` says it waits for it, and waits for the credential
/// file to change, the CLI to exit, a launch to ask for the account, or the time limit, whichever comes first. Input
/// that was never ready is never sent; the answer says whether it was. Stopping the CLI is the caller's guard's.
fn drive(
    plan: &Plan<'_>,
    write: &mut dyn FnMut(&[u8]) -> io::Result<()>,
    exited: &mut dyn FnMut() -> bool,
    ready: &dyn Fn() -> bool,
    changed: &dyn Fn() -> bool,
    stopped: &dyn Fn() -> bool,
) -> (Ended, bool) {
    let started = Instant::now();
    let mut sent = false;
    loop {
        if changed() {
            thread::sleep(SETTLE);
            return (Ended::Changed, sent);
        }
        if stopped() {
            return (Ended::Stopped, sent);
        }
        if exited() {
            return (Ended::Exited, sent);
        }
        let elapsed = started.elapsed();
        if elapsed >= plan.timeout {
            return (Ended::TimedOut, sent);
        }
        if !sent && elapsed >= plan.start_delay && ready() {
            for input in plan.input {
                // A CLI that stopped reading is stopped at the time limit like any other.
                let _ = write(input.as_bytes());
            }
            sent = true;
        }
        thread::sleep(POLL.min(plan.timeout.saturating_sub(elapsed)));
    }
}

/// Stops a hidden terminal's CLI, its whole tree, and closes the terminal when dropped.
struct TerminalStop {
    tree: ProcessTree,
    master: Arc<PtyMaster>,
}

impl Drop for TerminalStop {
    fn drop(&mut self) {
        self.tree.kill(self.master.foreground_process_group());
        self.master.close();
    }
}

/// Runs the CLI in a hidden pseudo-terminal: nothing shows it and no client lists it, since it is not one of the
/// service's terminals. `Err` when it cannot start.
fn run_in_terminal(
    program: &Path,
    refresh: &UsageRefreshDecl,
    work_dir: &Path,
    env: Vec<(String, EnvValue)>,
    plan: &Plan<'_>,
    changed: &dyn Fn() -> bool,
    stopped: &dyn Fn() -> bool,
) -> Result<(Ended, bool), ()> {
    let spawned = pty::spawn(&SpawnSpec {
        program: program.to_path_buf(),
        args: refresh.args.clone(),
        cwd: work_dir.to_path_buf(),
        env,
        size: SIZE,
    })
    .map_err(|_| ())?;
    let master = Arc::new(spawned.master);
    let _stop = TerminalStop {
        tree: spawned.tree,
        master: Arc::clone(&master),
    };
    let exited = Arc::new(AtomicBool::new(false));
    let mut child = spawned.child;
    let waiter = Arc::clone(&exited);
    thread::spawn(move || {
        let _ = child.wait();
        waiter.store(true, Ordering::SeqCst);
    });
    let screen = Arc::new(Screen::new(&refresh.ready));
    let answering = Arc::clone(&master);
    let watching = Arc::clone(&screen);
    let mut reader = spawned.reader;
    thread::spawn(move || watch_screen(&mut reader, &answering, &watching));
    let ended = drive(
        plan,
        &mut |bytes| master.write_all(bytes),
        &mut || exited.load(Ordering::SeqCst),
        &|| screen.ready(),
        changed,
        stopped,
    );
    Ok(ended)
}

/// What the hidden terminal shows, as far as finding the CLI's input prompt goes: the newest text, with escape sequences
/// and whitespace removed (a terminal may draw a space as a cursor move), and whether a `ready` text was seen in it.
struct Screen {
    patterns: Vec<Vec<u8>>,
    state: Mutex<ScreenState>,
    ready: AtomicBool,
}

#[derive(Default)]
struct ScreenState {
    text: Vec<u8>,
    escape: Escape,
}

/// Where the reader is in an escape sequence.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Escape {
    #[default]
    None,
    Started,
    Csi,
    Osc,
    OscEnding,
}

impl Screen {
    fn new(ready: &[String]) -> Self {
        Self {
            patterns: ready.iter().map(|text| compact(text.as_bytes())).collect(),
            state: Mutex::new(ScreenState::default()),
            ready: AtomicBool::new(false),
        }
    }

    fn ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }

    /// Takes in output as it arrives, and marks the screen ready once a pattern shows. Never ready without a pattern.
    fn feed(&self, bytes: &[u8]) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        for &byte in bytes {
            state.escape = match (state.escape, byte) {
                (Escape::None, 0x1b) => Escape::Started,
                (Escape::None, byte) => {
                    if !byte.is_ascii_whitespace() && !byte.is_ascii_control() {
                        state.text.push(byte);
                    }
                    Escape::None
                }
                (Escape::Started, b'[') => Escape::Csi,
                (Escape::Started, b']') => Escape::Osc,
                (Escape::Csi, 0x40..=0x7e) | (Escape::Started | Escape::OscEnding, _) => {
                    Escape::None
                }
                (Escape::Osc, 0x07) => Escape::None,
                (Escape::Osc, 0x1b) => Escape::OscEnding,
                (escape, _) => escape,
            };
        }
        if state.text.len() > SCREEN_TAIL {
            let cut = state.text.len() - SCREEN_TAIL;
            state.text.drain(..cut);
        }
        let seen = self.patterns.iter().any(|pattern| {
            !pattern.is_empty()
                && state
                    .text
                    .windows(pattern.len())
                    .any(|window| window == pattern.as_slice())
        });
        if seen {
            self.ready.store(true, Ordering::SeqCst);
        }
    }
}

/// `text` without whitespace, as [`Screen`] keeps what it reads.
fn compact(text: &[u8]) -> Vec<u8> {
    text.iter()
        .copied()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect()
}

/// Reads the terminal's output until it closes, keeping only what [`Screen`] keeps, and answers each cursor position
/// query, which a CLI may wait on before it draws.
fn watch_screen(reader: &mut impl Read, master: &PtyMaster, screen: &Screen) {
    let mut buffer = [0_u8; 4096];
    let mut window: Vec<u8> = Vec::with_capacity(buffer.len() + CURSOR_QUERY.len());
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(read) => read,
        };
        screen.feed(&buffer[..read]);
        window.extend_from_slice(&buffer[..read]);
        let queries = window
            .windows(CURSOR_QUERY.len())
            .filter(|candidate| *candidate == CURSOR_QUERY)
            .count();
        for _ in 0..queries {
            let _ = master.write_all(CURSOR_REPLY);
        }
        // Only the bytes that may start a query split across reads are kept; they hold no whole query, so none is
        // answered twice.
        let keep = window.len().min(CURSOR_QUERY.len() - 1);
        window = window.split_off(window.len() - keep);
    }
}

/// Stops a piped CLI's whole tree when dropped.
struct TreeStop(process_tree::Tree);

impl Drop for TreeStop {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// Runs `command` with its standard input a pipe, for a CLI whose usage command needs no terminal and so shows no
/// screen: its input is a protocol's, never a prompt, and is sent after the start delay. Its output goes nowhere. `Err`
/// when it cannot start.
fn run_piped(
    mut command: std::process::Command,
    plan: &Plan<'_>,
    changed: &dyn Fn() -> bool,
    stopped: &dyn Fn() -> bool,
) -> Result<(Ended, bool), ()> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let (mut child, tree) = process_tree::spawn(&mut command).map_err(|_| ())?;
    let stop = TreeStop(tree);
    let mut stdin = child.stdin.take();
    let ended = drive(
        plan,
        &mut |bytes| match stdin.as_mut() {
            Some(pipe) => pipe.write_all(bytes).and_then(|()| pipe.flush()),
            None => Ok(()),
        },
        &mut || matches!(child.try_wait(), Ok(Some(_)) | Err(_)),
        &|| true,
        changed,
        stopped,
    );
    drop(stdin);
    drop(stop);
    let _ = child.kill();
    let _ = child.wait();
    Ok(ended)
}

#[cfg(test)]
mod tests;
