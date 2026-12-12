//! Startup diagnostics for `massorca-desktop`: routes startup errors and panics into the
//! daily redacted profile log, optionally attaches to a parent console when run from a shell,
//! and shows a native Windows error dialog on fatal pre-window failures in GUI release builds.

use std::backtrace::Backtrace;
use std::io::Write;
use std::panic::PanicHookInfo;
use std::path::Path;

/// Attaches to the parent console in Windows GUI (`windows_subsystem = "windows"`) release builds
/// when launched from a terminal, ignoring errors when started from Explorer.
pub fn attach_parent_console() {
    #[cfg(all(windows, not(debug_assertions)))]
    attach_parent_console_win32();
}

#[cfg(all(windows, not(debug_assertions)))]
#[expect(
    unsafe_code,
    reason = "Win32 AttachConsole attaches stderr when a release GUI binary is invoked from a terminal"
)]
fn attach_parent_console_win32() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};

    // SAFETY: `ATTACH_PARENT_PROCESS` is a constant sentinel value requiring no pointers.
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

/// Wraps the existing panic hook so panics are written to `desktop.YYYY-MM-DD.log` (redacted via
/// `local_log`) even when no console window is attached.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let report = format_panic_report(info);
        tracing::error!(target: "massorca_desktop::panic", "{report}");
        previous(info);
    }));
}

fn format_panic_report(info: &PanicHookInfo<'_>) -> String {
    let thread = std::thread::current()
        .name()
        .unwrap_or("unnamed")
        .to_owned();
    let payload = panic_payload_message(info);
    let location = info
        .location()
        .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
        .unwrap_or_else(|| "unknown location".to_owned());
    let backtrace = Backtrace::force_capture();
    format_panic_fields(&thread, payload, &location, &backtrace.to_string())
}

fn panic_payload_message<'a>(info: &'a PanicHookInfo<'_>) -> &'a str {
    if let Some(msg) = info.payload().downcast_ref::<&str>() {
        msg
    } else if let Some(msg) = info.payload().downcast_ref::<String>() {
        msg.as_str()
    } else {
        "non-string panic payload"
    }
}

fn format_panic_fields(thread: &str, payload: &str, location: &str, backtrace: &str) -> String {
    format!("thread '{thread}' panicked at {location}: {payload}\nbacktrace:\n{backtrace}")
}

/// Logs `message` through tracing (captured in `desktop.YYYY-MM-DD.log`) and writes to stderr.
pub fn report_error(message: &str) {
    tracing::error!(target: "massorca_desktop::startup", "{message}");
    let _ = writeln!(std::io::stderr(), "massorca-desktop: {message}");
}

/// Formats the body for a fatal pre-window error dialog, appending the logs path when available.
pub fn fatal_dialog_body(message: &str, logs_dir: Option<&Path>) -> String {
    let trimmed = message.trim();
    match logs_dir {
        Some(dir) if !dir.as_os_str().is_empty() => {
            format!("{trimmed}\n\nLogs: {}", dir.display())
        }
        _ => trimmed.to_owned(),
    }
}

/// Logs a fatal startup failure and, on Windows when running interactively without an attached
/// console window, shows a native error dialog so double-click launches never fail silently.
pub fn report_fatal(message: &str, interactive: bool, logs_dir: Option<&Path>) {
    report_error(message);
    #[cfg(windows)]
    if interactive && !has_console_window() {
        let body = fatal_dialog_body(message, logs_dir);
        show_error_dialog("MassOrca could not start", &body);
    }
    #[cfg(not(windows))]
    {
        let _ = (interactive, logs_dir);
    }
}

#[cfg(any(windows, test))]
fn utf16_null_terminated(text: &str) -> Vec<u16> {
    let sanitized: String = text
        .chars()
        .map(|c| if c == '\0' { ' ' } else { c })
        .collect();
    sanitized.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Win32 GetConsoleWindow checks whether a console is already visible or attached"
)]
fn has_console_window() -> bool {
    use windows_sys::Win32::System::Console::GetConsoleWindow;

    // SAFETY: `GetConsoleWindow` takes no arguments and returns a handle or null.
    unsafe { !GetConsoleWindow().is_null() }
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Win32 MessageBoxW displays fatal pre-window startup errors in GUI release builds"
)]
fn show_error_dialog(title: &str, body: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

    let title_wide = utf16_null_terminated(title);
    let body_wide = utf16_null_terminated(body);
    // SAFETY: Both pointers reference NUL-terminated UTF-16 buffers valid for the call duration.
    unsafe {
        let _ = MessageBoxW(
            std::ptr::null_mut(),
            body_wide.as_ptr(),
            title_wide.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{fatal_dialog_body, format_panic_fields, utf16_null_terminated};

    #[test]
    fn fatal_dialog_body_appends_logs_dir_only_when_present_and_non_empty() {
        assert_eq!(
            fatal_dialog_body("profile folder check failed\n", None),
            "profile folder check failed"
        );
        assert_eq!(fatal_dialog_body("error", Some(Path::new(""))), "error");
        let with_logs = fatal_dialog_body("cannot start", Some(Path::new("/tmp/massorca/logs")));
        assert!(with_logs.starts_with("cannot start\n\nLogs: "));
        assert!(with_logs.ends_with("logs"));
    }

    #[test]
    fn utf16_null_terminated_sanitizes_embedded_nuls_and_terminates() {
        let wide = utf16_null_terminated("a\0b");
        assert_eq!(wide, vec![b'a' as u16, b' ' as u16, b'b' as u16, 0]);
    }

    #[test]
    fn format_panic_fields_includes_thread_location_message_and_backtrace() {
        let formatted = format_panic_fields(
            "main",
            "unexpected None",
            "crates/desktop/src/main.rs:42:9",
            "frame 0",
        );
        assert!(formatted.contains(
            "thread 'main' panicked at crates/desktop/src/main.rs:42:9: unexpected None"
        ));
        assert!(formatted.contains("backtrace:\nframe 0"));
    }
}
