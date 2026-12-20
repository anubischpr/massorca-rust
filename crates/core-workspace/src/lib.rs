//! Projects and workspaces over the store and git (ADR 0008).
//!
//! The service's handlers call [`Workspaces`] synchronously, inside `spawn_blocking`.
//! Methods return protocol types or a [`DomainError`] carrying a stable protocol code.
//! Nothing here publishes events: the handler publishes `workspace.removing` between
//! [`Workspaces::begin_remove`] and [`Workspaces::finish_remove`].

mod branch_prefix;
mod check;
mod conversations;
mod create;
mod error;
mod generated_names;
mod in_place;
mod layout;
mod lineage;
mod names;
mod path_limit;
mod paths;
mod project_icon_detection;
mod project_icon_refresh;
mod projects;
mod rebase;
mod remove;
mod rename;
mod selectors;
pub mod setup;
pub mod setup_runner;
mod unique_names;
mod unregistered;
mod update;
mod views;
mod workspaces;
mod worktree_state;

pub use branch_prefix::BranchPrefix;
pub use create::{Created, TokenResolver};
pub use error::DomainError;
pub use layout::WorkspaceLayout;
pub use paths::{ContainedFile, FileRefusal, regular_file_inside};
pub use projects::RemovedProject;
pub use remove::{DelegatedChildren, RemovalPreview, RemovalWaivers};
pub use workspaces::Workspaces;
