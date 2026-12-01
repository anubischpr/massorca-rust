//! Remote hosts of MassOrca: Tailscale status, SSH bootstrap and the systemd user unit.
//!
//! Decisions 0043 to 0045. Everything is synchronous: the CLI calls it from `spawn_blocking`.

pub mod bootstrap;
pub mod self_update;
pub mod ssh;
pub mod ssh_askpass;
pub mod ssh_failure;
pub mod ssh_program;
pub mod ssh_prompt;
pub mod ssh_prompt_broker;
pub mod ssh_version;
pub mod tailscale;

mod process;

/// The owner-only endpoint of one run's prompts (decision 0139): a socket on Unix, a named pipe on Windows.
#[cfg(unix)]
mod ssh_endpoint;
#[cfg(windows)]
#[path = "ssh_pipe_windows.rs"]
mod ssh_endpoint;

/// The suspended spawn into a kill-on-close job, shared by core-git and the service (decision 0062).
#[cfg(windows)]
pub mod windows_job;
