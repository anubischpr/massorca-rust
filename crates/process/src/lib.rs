//! The one way MassOrca starts a child process.
//!
//! On Windows a console program started by a process with no console of its own (the service runs detached) gets a new
//! console, and the default terminal application shows it as a window, one per start. Every [`Command`] made here
//! carries `CREATE_NO_WINDOW`, and [`creation_flags`] keeps it when a caller adds flags of its own, because
//! `CommandExt::creation_flags` replaces the flags instead of adding to them. With the flag the child gets a hidden
//! console of its own. The one exception is [`command_sharing_console`], for a child that must prompt the user.
//!
//! Nothing else in the workspace calls `Command::new` or `creation_flags` (see `tests/one_spawn_path.rs`).

use std::ffi::OsStr;
use std::io;
use std::process::{Child, Command, Stdio};

#[cfg(windows)]
mod standard_handles;

/// Writes the executables tests run; enabled by the `test-support` feature in dev-dependencies only.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_executable;

/// The console program runs with a console but no window.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// The new process has no console at all.
pub const DETACHED_PROCESS: u32 = 0x0000_0008;
/// The new process is the root of a new process group.
pub const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
/// The new process starts with its main thread suspended.
pub const CREATE_SUSPENDED: u32 = 0x0000_0004;
/// Breaks out of the parent's job object when the job allows `JOB_OBJECT_LIMIT_BREAKAWAY_OK`.
pub const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

/// Win32 `ERROR_ACCESS_DENIED`, returned when `CREATE_BREAKAWAY_FROM_JOB` is refused by the parent job.
#[cfg(windows)]
const ERROR_ACCESS_DENIED: i32 = 5;

/// Which console a Windows child gets.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConsoleUse {
    /// `CREATE_NO_WINDOW`: the default for every child.
    Hidden,
    /// No flag, so the child shares this process's console, and its prompts reach the user.
    Shared,
}

/// The Windows creation flags for `flags` and a console use.
#[cfg_attr(not(windows), allow(dead_code))]
const fn windows_flags(flags: u32, console: ConsoleUse) -> u32 {
    match console {
        ConsoleUse::Hidden => flags | CREATE_NO_WINDOW,
        ConsoleUse::Shared => flags,
    }
}

/// A command for `program` that never opens a console window on Windows.
#[must_use]
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut command = Command::new(program);
    #[cfg(windows)]
    creation_flags(&mut command, 0);
    command
}

/// A command for `program` that shares this process's console on Windows instead of getting a hidden one, so a prompt
/// it reads from the console reaches the user's terminal. Only for a child that must ask the user, such as an
/// interactive ssh (decision 0137); every other child uses `command`. No shell is involved. Elsewhere it is `command`.
#[must_use]
pub fn command_sharing_console(program: impl AsRef<OsStr>) -> Command {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_flags(0, ConsoleUse::Shared));
    }
    command
}

/// Sets `flags` on `command` and keeps `CREATE_NO_WINDOW` with them. Flags only exist on Windows; elsewhere this does
/// nothing.
#[cfg_attr(not(windows), allow(unused_variables))]
pub fn creation_flags(command: &mut Command, flags: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_flags(flags, ConsoleUse::Hidden));
    }
}

/// How a detached child is isolated from its parent session/job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetachMode {
    /// New process group (Unix) or detached/new-group without job breakaway (Windows).
    ProcessGroup,
    /// Windows job breakaway (with `ERROR_ACCESS_DENIED` fallback); process group on Unix.
    Breakaway,
    /// Unix `setsid()` in `pre_exec` for a new session with no controlling terminal;
    /// delegates to [`DetachMode::Breakaway`] on Windows.
    Setsid,
}

impl DetachMode {
    #[cfg_attr(not(windows), allow(dead_code))]
    const fn requests_windows_breakaway(self) -> bool {
        matches!(self, Self::Breakaway | Self::Setsid)
    }
}

/// Starts `command` as a process of its own that outlives this one, with no streams and no console. Returns at once.
pub fn spawn_detached(command: &mut Command) -> io::Result<Child> {
    spawn_detached_inner(command, DetachMode::ProcessGroup)
}

/// Like [`spawn_detached`], but on Windows also requests `CREATE_BREAKAWAY_FROM_JOB` so an
/// independent host process escapes any supervisor job that permits breakaway, falling back cleanly
/// without the flag when an outer job denies breakaway (`ERROR_ACCESS_DENIED`).
pub fn spawn_detached_breakaway(command: &mut Command) -> io::Result<Child> {
    spawn_detached_inner(command, DetachMode::Breakaway)
}

/// Like [`spawn_detached`], but on Unix starts a new session via `libc::setsid()` in `pre_exec`
/// so the child detaches from the parent's controlling terminal, process group, and session; on
/// Windows, delegates to the same behavior as [`spawn_detached_breakaway`].
pub fn spawn_detached_setsid(command: &mut Command) -> io::Result<Child> {
    spawn_detached_inner(command, DetachMode::Setsid)
}

fn spawn_detached_inner(command: &mut Command, mode: DetachMode) -> io::Result<Child> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        let base_flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
        // Otherwise the child inherits this process's pipes and holds them open for its whole life.
        standard_handles::stop_inheriting();
        if mode.requests_windows_breakaway() {
            creation_flags(command, base_flags | CREATE_BREAKAWAY_FROM_JOB);
            match command.spawn() {
                Ok(child) => return Ok(child),
                Err(error) if error.raw_os_error() == Some(ERROR_ACCESS_DENIED) => {}
                Err(error) => return Err(error),
            }
        }
        creation_flags(command, base_flags);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        match mode {
            DetachMode::ProcessGroup | DetachMode::Breakaway => {
                command.process_group(0);
            }
            DetachMode::Setsid => {
                // SAFETY: `libc::setsid()` is async-signal-safe and takes no arguments. We avoid
                // calling `process_group(0)` beforehand because `setpgid(0, 0)` would make the
                // child a process-group leader and cause `setsid()` to fail with `EPERM`.
                #[allow(unsafe_code)]
                unsafe {
                    command.pre_exec(|| {
                        if libc::setsid() == -1 {
                            return Err(io::Error::last_os_error());
                        }
                        Ok(())
                    });
                }
            }
        }
    }
    #[cfg(not(any(windows, unix)))]
    let _ = mode;
    command.spawn()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_child_but_a_console_sharing_one_gets_create_no_window() {
        assert_eq!(windows_flags(0, ConsoleUse::Hidden), CREATE_NO_WINDOW);
        assert_eq!(
            windows_flags(DETACHED_PROCESS, ConsoleUse::Hidden),
            DETACHED_PROCESS | CREATE_NO_WINDOW
        );
        assert_eq!(
            windows_flags(
                DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB,
                ConsoleUse::Hidden
            ),
            DETACHED_PROCESS
                | CREATE_NEW_PROCESS_GROUP
                | CREATE_BREAKAWAY_FROM_JOB
                | CREATE_NO_WINDOW
        );
        assert_eq!(windows_flags(0, ConsoleUse::Shared), 0);
    }

    #[test]
    fn detach_modes_map_breakaway_consistently() {
        assert!(!DetachMode::ProcessGroup.requests_windows_breakaway());
        assert!(DetachMode::Breakaway.requests_windows_breakaway());
        assert!(DetachMode::Setsid.requests_windows_breakaway());
    }

    #[test]
    fn spawn_detached_setsid_runs_child_with_null_stdio() {
        let exe = std::env::current_exe().expect("test executable");
        let mut cmd = command(exe);
        cmd.arg("--help");
        let mut child = spawn_detached_setsid(&mut cmd).expect("spawn_detached_setsid");
        let status = child.wait().expect("wait child");
        assert!(status.success(), "child failed: {status}");
    }

    #[cfg(unix)]
    #[test]
    fn spawn_detached_setsid_creates_new_session() {
        const ROLE: &str = "MASSORCA_SETSID_TEST_ROLE";
        const TEST: &str = "spawn_detached_setsid_creates_new_session";
        if let Ok(parent_sid) = std::env::var(ROLE) {
            let parent_sid: libc::pid_t = parent_sid.parse().expect("parent sid");
            // SAFETY: `getsid(0)` and `getpid()` only read this process's identifiers.
            #[allow(unsafe_code)]
            let (pid, sid) = unsafe { (libc::getpid(), libc::getsid(0)) };
            assert_eq!(sid, pid, "setsid child must be its own session leader");
            assert_ne!(sid, parent_sid, "setsid child must leave parent session");
            return;
        }
        // SAFETY: `getsid(0)` only reads the current process's session id.
        #[allow(unsafe_code)]
        let sid = unsafe { libc::getsid(0) };
        let exe = std::env::current_exe().expect("test executable");
        let mut cmd = command(exe);
        cmd.args([TEST, "--exact", "--test-threads=1"])
            .env(ROLE, sid.to_string());
        let mut child = spawn_detached_setsid(&mut cmd).expect("spawn_detached_setsid");
        let status = child.wait().expect("wait child");
        assert!(status.success(), "setsid child check failed: {status}");
    }
}
