//! The no-console rule of the agy probes, checked on Windows. A child process of this test binary, started the way a probe
//! starts its program, reports its console state. A process with no console that starts a console program gets a new
//! console, which the default terminal app shows as a window; a child that inherits its parent's console shares it with
//! that parent. `massorca_process` gives every probe `CREATE_NO_WINDOW`, so the child must have no window and a console
//! of its own.

use std::io::Write;
use std::path::PathBuf;

/// The child test's name in this test binary.
const CHILD_TEST: &str = "console_window::console_window_probe_child";
/// What the child prints when it has no console window and no console shared with another process.
const NO_WINDOW: &str = "console-window: none";
/// What the child prints when it has a console window.
const WINDOW: &str = "console-window: window";
/// What the child prints when it has no window and shares its console with another process.
const SHARED: &str = "console-window: shared";

/// The arguments that run only the child test, in a child process of this test binary.
pub(crate) const CHILD_ARGS: [&str; 5] = [
    CHILD_TEST,
    "--exact",
    "--ignored",
    "--nocapture",
    "--test-threads=1",
];

/// This test binary, the program each check starts as its child.
pub(crate) fn test_binary() -> PathBuf {
    std::env::current_exe().expect("the test binary")
}

/// Whether a child's output says it has no console window of its own. The marker is matched as text: with `--nocapture`
/// libtest writes the child's test line, its name and a dot leader before the child prints, so the marker shares that line.
pub(crate) fn reports_no_window(output: &str) -> bool {
    output.contains(NO_WINDOW)
}

/// The child. Not a test to run by itself: it runs only when a parent names it with `--ignored`. It prints its console
/// state and passes either way, so a run by hand only prints.
#[test]
#[ignore = "a child process of the console-window checks, run by name with --ignored"]
fn console_window_probe_child() {
    let state = if console_window_is_null() {
        if console_process_count() > 1 {
            SHARED
        } else {
            NO_WINDOW
        }
    } else {
        WINDOW
    };
    let _ = writeln!(std::io::stdout(), "{state}");
}

#[allow(unsafe_code)]
fn console_window_is_null() -> bool {
    // SAFETY: GetConsoleWindow takes no arguments and only reads this process's console state.
    unsafe { windows_sys::Win32::System::Console::GetConsoleWindow() }.is_null()
}

/// How many processes are attached to this process's console: one for a console of its own, more when it is inherited.
/// Counts the console even when it has no window, which a window check cannot see.
#[allow(unsafe_code)]
fn console_process_count() -> u32 {
    const SLOTS: usize = 8;
    let mut processes = [0_u32; SLOTS];
    // SAFETY: the call writes at most `SLOTS` entries into `processes`, and the length it is given is `SLOTS`. It returns
    // the number of attached processes even when there are more than fit.
    unsafe {
        windows_sys::Win32::System::Console::GetConsoleProcessList(
            processes.as_mut_ptr(),
            SLOTS as u32,
        )
    }
}
