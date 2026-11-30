//! The delegated usage refresh (decision 0056, amendment of 2026-11-30): an account whose access token expired, or was
//! refused, has its own vendor CLI rotate it, as a session of the account would.
//!
//! MassOrca never refreshes a token itself: the refresh token never leaves this crate, and is never sent by MassOrca
//! (decision 0176). Instead the kind's declared program ([`UsageRefreshDecl`]) starts hidden, in the account's own
//! MassOrca home with the kind's home variable set to it, never the person's own vendor folders, and is handed the
//! vendor's usage command, which a signed-in CLI answers after refreshing its sign-in. It is stopped, its whole process
//! tree, as soon as the credential file changes, when it exits, or at its declared time limit; a guard stops it on every
//! path out, a panic included. It is never a login: it writes nothing a login would ask for, and its output is read only
//! to answer the terminal's cursor query, never kept or logged.
//!
//! The caller decides when this runs (the usage service: at most once per token, under its backoff) and reads the
//! credential again afterwards.

use std::io::{self, Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use massorca_core_terminal::EnvValue;
use massorca_core_terminal::process_tree::ProcessTree;
use massorca_core_terminal::pty::{self, PtyMaster, PtySize, SpawnSpec};
use massorca_protocol::codes;

use crate::account_check::{account_command, account_strip_names};
use crate::account_credential::Fingerprint;
use crate::credentials;
use crate::kind::UsageRefreshDecl;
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

/// What a delegated refresh that ran did to the account's credential file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refreshed {
    /// The file changed while the CLI ran: read the credential again.
    Rotated,
    /// The CLI ran and stopped, and the file is as it was.
    Unchanged,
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
}

/// Why a delegated refresh did not run. No variant holds anything read from a file or printed by the CLI.
#[derive(Debug, thiserror::Error)]
pub enum UsageRefreshError {
    /// The kind declares no usage refresh, or no credentials for it.
    #[error("agent kind {kind} declares no usage refresh")]
    Unsupported { kind: String },
    /// The kind, its program or the account was refused, or the account is signing in or being removed.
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

impl Agents {
    /// Whether a live run of a session uses `account`: its CLI rotates the account's credential itself, so usage waits for
    /// it instead of starting another (decision 0056, amendment of 2026-11-30). The same live runs an account's removal
    /// and its sign-in again refuse (decision 0059).
    pub fn account_in_live_session(&self, account: &str) -> bool {
        self.live_runs()
            .values()
            .any(|run| run.account.as_deref() == Some(account))
    }

    /// Runs the delegated usage refresh of `account` of `kind` (see the module): the kind's declared program, hidden, in
    /// the account's own home, handed its usage command, and stopped by the time limit at the latest. Blocking, for up to
    /// the declared `timeout_ms` and a little over.
    ///
    /// Refused before anything starts: for a kind without `usage_refresh` or `credentials`, a kind or program that cannot
    /// run, an account that is not one of `kind`'s or whose home is not usable, and an account that is signing in or
    /// being removed (`agent.busy`), whose files a login or a removal is rewriting.
    pub fn refresh_usage_credential(
        &self,
        kind: &str,
        account: &str,
    ) -> Result<Refreshed, UsageRefreshError> {
        let (decl, program) = self.runnable_kind(kind)?;
        let unsupported = || UsageRefreshError::Unsupported {
            kind: kind.to_owned(),
        };
        let refresh = decl.usage_refresh.clone().ok_or_else(unsupported)?;
        let credential_decl = decl.credentials.clone().ok_or_else(unsupported)?;
        self.account_of(kind, account)?;
        {
            let busy = self.account_busy();
            if busy.pending.contains_key(account) || busy.removing.contains(account) {
                return Err(AgentError::new(
                    codes::AGENT_BUSY,
                    format!("account {account} is signing in or being removed"),
                )
                .into());
            }
        }
        let (home, before) = {
            let _gate = credentials::lock_homes();
            let home = credentials::usable_account_home(self.profile_dir(), kind, account)?
                .ok_or_else(|| {
                    AgentError::new(
                        codes::AGENT_CREDENTIALS_INVALID,
                        format!("account {account} of agent kind {kind} has no home"),
                    )
                })?;
            (home, self.credential_fingerprint(kind, account))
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
        let strip = account_strip_names(&decl);
        let plan = Plan {
            input: &refresh.input,
            start_delay: Duration::from_millis(refresh.start_delay_ms),
            timeout: Duration::from_millis(refresh.timeout_ms),
        };
        let ended = if refresh.terminal {
            let env = terminal_env(&credential_decl.home_env, &home, &strip);
            run_in_terminal(&program, &refresh, &home, env, &plan, &changed)
        } else {
            run_piped(
                &program,
                &refresh,
                &home,
                &credential_decl.home_env,
                &strip,
                &plan,
                &changed,
            )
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
        let refreshed = if after.is_some() && after != before {
            Refreshed::Rotated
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

/// The hidden terminal's whole environment: the service's own, without the names the account commands strip (decision
/// 0059), with the account's home variable and a terminal type. Names compare without case on Windows.
fn terminal_env(home_env: &str, home: &Path, strip: &[String]) -> Vec<(String, EnvValue)> {
    let same = |a: &str, b: &str| {
        if cfg!(windows) {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    let set = [
        (home_env.to_owned(), home.display().to_string()),
        ("TERM".to_owned(), "xterm-256color".to_owned()),
    ];
    let mut env: Vec<(String, EnvValue)> = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(name, _)| {
            !strip.iter().any(|stripped| same(stripped, name))
                && !set.iter().any(|(own, _)| same(own, name))
        })
        .map(|(name, value)| (name, EnvValue::new(value)))
        .collect();
    env.extend(
        set.into_iter()
            .map(|(name, value)| (name, EnvValue::new(value))),
    );
    env
}

/// Hands the CLI its input once the start delay passed, and waits for the credential file to change, the CLI to exit or
/// the time limit, whichever comes first. Stopping the CLI is the caller's guard's.
fn drive(
    plan: &Plan<'_>,
    write: &mut dyn FnMut(&[u8]) -> io::Result<()>,
    exited: &mut dyn FnMut() -> bool,
    changed: &dyn Fn() -> bool,
) -> Ended {
    let started = Instant::now();
    let mut sent = false;
    loop {
        if changed() {
            thread::sleep(SETTLE);
            return Ended::Changed;
        }
        if exited() {
            return Ended::Exited;
        }
        let elapsed = started.elapsed();
        if elapsed >= plan.timeout {
            return Ended::TimedOut;
        }
        if !sent && elapsed >= plan.start_delay {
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
    home: &Path,
    env: Vec<(String, EnvValue)>,
    plan: &Plan<'_>,
    changed: &dyn Fn() -> bool,
) -> Result<Ended, ()> {
    let spawned = pty::spawn(&SpawnSpec {
        program: program.to_path_buf(),
        args: refresh.args.clone(),
        cwd: home.to_path_buf(),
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
    let answering = Arc::clone(&master);
    let mut reader = spawned.reader;
    thread::spawn(move || answer_cursor_queries(&mut reader, &answering));
    let ended = drive(
        plan,
        &mut |bytes| master.write_all(bytes),
        &mut || exited.load(Ordering::SeqCst),
        changed,
    );
    Ok(ended)
}

/// Reads the terminal's output until it closes, keeping none of it, and answers each cursor position query, which a CLI
/// may wait on before it reads its input.
fn answer_cursor_queries(reader: &mut impl Read, master: &PtyMaster) {
    let mut buffer = [0_u8; 4096];
    let mut window: Vec<u8> = Vec::with_capacity(buffer.len() + CURSOR_QUERY.len());
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(read) => read,
        };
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

/// Runs the CLI with its standard input a pipe, for a CLI whose usage command needs no terminal. Its output goes
/// nowhere. `Err` when it cannot start.
fn run_piped(
    program: &Path,
    refresh: &UsageRefreshDecl,
    home: &Path,
    home_env: &str,
    strip: &[String],
    plan: &Plan<'_>,
    changed: &dyn Fn() -> bool,
) -> Result<Ended, ()> {
    let mut command = account_command(program, &refresh.args, home, home_env, strip);
    command
        .current_dir(home)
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
        changed,
    );
    drop(stdin);
    drop(stop);
    let _ = child.kill();
    let _ = child.wait();
    Ok(ended)
}

#[cfg(test)]
mod tests;
