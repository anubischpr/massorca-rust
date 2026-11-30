//! The hosted review service: a branch's pull or merge request, creating one, and whether one can be created (decision
//! 0186). A provider answers through its own command-line tool, run through `massorca_process` on the host the service
//! runs on; the service never reads, stores or passes a provider token.

mod cache;
mod command;
mod error;
mod github;
mod provider;
mod service;

pub use error::ReviewError;
pub use service::HostedReviews;
