//! Coding agents in workspaces (`docs/architecture/agents.md`, decisions 0050 to 0057).
//!
//! Kinds are data: JSON declarations, built in or in the profile, naming mechanisms from a closed set. No protocol IO;
//! the service maps requests onto this crate.

mod access_token;
pub mod account_check;
pub mod account_credential;
pub mod accounts;
pub mod antigravity_identity;
pub mod antigravity_usage;
mod attachments;
pub mod catalog;
pub mod chat;
mod check_retry;
#[cfg(all(test, windows))]
mod console_window;
pub mod credentials;
pub mod electron_import;
pub mod event;
pub mod extensions;
pub mod fast_mode;
mod folder_trust;
pub mod history;
pub mod instructions;
pub mod kind;
pub mod kind_settings;
pub mod launch;
mod log_files;
mod model_catalog;
mod modes;
pub mod oneshot;
pub mod packages;
pub mod paths;
mod probe;
mod process_tree;
pub mod prompt;
pub mod provided_env;
pub mod resolve;
pub mod resume_state;
mod run_notes;
pub mod run_scope;
mod screen_ready;
mod session_options;
pub mod sessions;
pub mod sign_in;
pub mod sources;
mod state_file;
pub mod status;
pub mod title;
pub mod usage;
pub mod usage_refresh;
pub mod usual_key;
pub mod vendor_endpoint;

pub use account_credential::{Credential, CredentialAccessError, Secret};
pub use catalog::{Catalog, CatalogEntry, OWNER_CORE, OWNER_USER, built_ins};
pub use event::{DoneOutcome, EventTarget};
pub use extensions::{
    AgentLaunchExtensions, ExtensionHookEvent, ExtensionInstruction, ExtensionMcpServer,
    ExtensionOutputStyle, ExtensionRuntime, ExtensionSubagent, HookContext,
};
pub use folder_trust::TRUST_VENDOR_HOMES_SETTING;
pub use kind::KindDecl;
pub use kind_settings::{KindSettingsStore, RunEnv, SettingsVault, StandingSettings};
pub use packages::{BuiltInPackages, KindPackages, PackageKind, PackageState, used_kinds};
pub use provided_env::{EnvProvider, PROVIDER_TIMEOUT, ProvidedEnv, ProviderError, SecretGrant};
pub use resolve::{SearchEnv, VendorSearch};
pub use resume_state::VendorEnv;
pub use run_scope::RunIdentity;
pub use sessions::{
    AgentError, Agents, AgentsConfig, ArchivedOutput, AutoBringBackOutcome, Change, ChatOpened,
    DELEGATION_DEPTH_DEFAULT, DELEGATION_DEPTH_MAX, DELEGATION_DEPTH_MIN, DELEGATION_DEPTH_SETTING,
    DelegableKind, DelegationPool, Listener, MergeCheckResult, MergeResult, PromptDelivered,
    PromptListener, RepoOps,
};
pub use vendor_endpoint::{CheckedUrl, EndpointRefused};
