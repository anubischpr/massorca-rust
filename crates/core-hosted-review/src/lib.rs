//! The hosted review service: a branch's pull or merge request, creating one, and whether one can be created (decision
//! 0186). A provider answers through its own command-line tool, run through `massorca_process` on the host the service
//! runs on; the service never stores a provider token, and reads one only for a project's own `gh` account, per
//! invocation, into one child's environment (decision 0262). It also reports, read-only, whether the host's
//! `gh` and `glab` are installed and signed in (decision 0188), and paces branch lookups against the provider's rate limit,
//! keeping the last known answer while it waits (decision 0189); a queue paces background refreshes (decision 0200).

mod account;
mod cache;
mod command;
mod error;
mod github;
mod pacing;
mod provider;
pub mod refresh_queue;
mod repos;
mod service;
mod sign_in;

pub use account::{GhAccountToken, checked_account};
pub use error::ReviewError;
pub use refresh_queue::RefreshQueue;
pub use service::HostedReviews;
