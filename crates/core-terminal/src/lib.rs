//! Shells in pseudo-terminals that keep running while clients come and go (docs/architecture/terminals.md).
//!
//! No protocol and no async runtime: the service maps requests onto this crate.

pub mod attach;
pub mod backend;
pub mod credential_guard;
pub mod host;
mod long_path;
pub mod manager;
mod osc7;
pub mod process_tree;
pub mod pty;
pub mod queries;
pub mod readiness;
pub mod ring;
pub mod screen;
pub mod shell;
pub mod terminal_path;
#[cfg(windows)]
mod windows_registry;

/// An environment value of a run: zeroed when dropped, because it may be a vault secret (decision 0071).
pub type EnvValue = zeroize::Zeroizing<String>;

pub use attach::{AttachItem, AttachMode, Attachment, QueryAnswers};
pub use backend::{BackendAttachment, LazyHostBackend, TerminalBackend};
pub use manager::{
    CreateSpec, ExitReason, ExitRecord, ExitWait, ManagerConfig, ShellChoice, TerminalError,
    TerminalInfo, TerminalInventoryItem, TerminalManager, TerminalMembers, TerminalOffsets,
    TerminalSample, TerminalState, TerminalTheme,
};
pub use readiness::{
    DEFAULT_READINESS_TIMEOUT, ReadinessState, ReadySignal, ReadyWait, StartupBarrier, StartupSpec,
};
pub use shell::ShellKind;
