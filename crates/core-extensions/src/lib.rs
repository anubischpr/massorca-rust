//! Installed extensions per profile (decision 0062): the lockfile, install sources, the built-in catalogue, the review
//! and consent, the vendor CLI installer, enable, disable and remove.
//!
//! No protocol I/O and no dependency on `core-agents`: program resolution and process running come in as traits.

pub mod agents;
pub mod catalogue;
pub mod catalogue_audit;
pub mod contributions;
mod error;
pub mod git_source;
pub mod hooks;
pub mod host;
mod install_log_tail;
pub mod item;
pub mod layout;
pub mod lockfile;
#[cfg(test)]
mod logo_check;
pub mod package_settings;
pub mod program_reinstall;
pub mod program_update;
pub mod removal;
pub mod review;
mod rollback;
pub mod run_log;
pub mod service;
pub mod skills;
pub mod source;
mod sweep;
pub mod views;

pub use agents::{
    CatalogueAgentKind, InstalledAgentKind, PackageAgentKind, PackageKindsCache,
    catalogue_agent_kinds, installed_agent_kinds, package_agent_kinds,
};
pub use error::{Diagnosis, Error, HookError, codes};
pub use layout::Layout;
pub use lockfile::Lockfile;
pub use service::Extensions;
