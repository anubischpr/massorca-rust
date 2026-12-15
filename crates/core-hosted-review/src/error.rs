//! Why the hosted review service could not answer. Messages name a cause, never a provider's output or a title.

use massorca_core_git::GitError;

#[derive(Debug, thiserror::Error)]
pub enum ReviewError {
    /// The provider's command-line tool is not installed on the host the service runs on.
    #[error("the provider's command-line tool is not installed on this host")]
    CliMissing,
    /// The provider's command-line tool is not logged in on the host.
    #[error("the provider's command-line tool is not logged in on this host")]
    NotAuthenticated,
    /// The provider could not answer: a timeout, a network or rate-limit failure, or an unreadable answer.
    #[error("the provider could not answer: {0}")]
    Unavailable(String),
    /// The provider refused the request for its rate limit, or the service is waiting for that limit to reset
    /// (decision 0189).
    #[error("the provider's rate limit is reached; try again after it resets")]
    RateLimited,
    /// The provider refused to create the review for a reason this build does not name.
    #[error("the provider refused to create the review")]
    CreateFailed,
    /// The provider says a review for the branch already exists.
    #[error("a review for this branch already exists")]
    AlreadyExists,
    /// The host's `gh` holds no usable sign-in for this account (decision 0262). Names the account, never a token.
    #[error("gh on this host has no usable sign-in for {login} on {host}")]
    AccountUnavailable { host: String, login: String },
    #[error(transparent)]
    Git(#[from] GitError),
}
