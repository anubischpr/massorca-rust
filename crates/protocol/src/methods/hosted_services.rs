//! Hosted-service connections from the Marketplace (capability `services/1`, SKL-35, decision 0097): GitLab, Bitbucket,
//! Azure DevOps and Gitea connect and disconnect; Linear and Jira are status-only rows. A token travels inward once,
//! in `connect`, and no result carries it.

use std::fmt;

use serde::{Deserialize, Serialize};

use super::hosted_review::{HostedReviewProgram, HostedReviewSignedIn};

/// Params: [`ServiceStatusParams`]. Result: [`ServiceList`].
pub const STATUS: &str = "marketplace.service.status";
/// Params: [`ServiceConnect`]. Result: [`ServiceStatus`].
pub const CONNECT: &str = "marketplace.service.connect";
/// Params: [`ServiceName`]. Result: [`ServiceStatus`].
pub const DISCONNECT: &str = "marketplace.service.disconnect";
/// Params: [`GhAccountsParams`]. Result: [`GhAccountsStatus`].
pub const GH_ACCOUNTS: &str = "marketplace.service.gh_accounts";
/// Params: [`GhSwitchParams`]. Result: [`GhAccountsStatus`].
pub const GH_SWITCH: &str = "marketplace.service.gh_switch";

/// Params: [`GhReposParams`]. Result: [`GhRepoList`]. Capability `gh-repos/1` (decision 0262): the repositories one
/// host `gh` account can reach, without switching the active account.
pub const GH_REPOS: &str = "marketplace.service.gh_repos";

/// Every service id, in the order `status` lists them.
pub const SERVICE_IDS: [&str; 6] = [
    "gitlab",
    "bitbucket",
    "azure-devops",
    "gitea",
    "linear",
    "jira",
];

/// Params of `status`: one service, or every one when `service` is left out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceStatusParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
}

/// Params of `connect`. `Debug` never prints the token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceConnect {
    pub service: String,
    pub token: String,
    /// The server address when the service is self-hosted: a GitLab host, a Gitea server, an Azure DevOps API.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Bitbucket only: with an email the token is an Atlassian API token, without one an access token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

impl fmt::Debug for ServiceConnect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceConnect")
            .field("service", &self.service)
            .field("token", &"[redacted]")
            .field("base_url", &self.base_url)
            .field("email", &self.email)
            .finish()
    }
}

/// Params of `disconnect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceName {
    pub service: String,
}

/// Result of `status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceList {
    pub services: Vec<ServiceStatus>,
}

/// One service as the host reports it: never a token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceStatus {
    pub service: String,
    pub name: String,
    pub state: ServiceState,
    pub source: ServiceSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// When MassOrca last stored the connection; only for a `stored` source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at_ms: Option<i64>,
    /// GitLab only: whether `glab` is on the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_installed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ServiceState {
    Connected,
    NotConnected,
    /// Also what a state from a newer peer decodes as.
    #[serde(other)]
    Unknown,
}

/// Where the connection comes from: saved by MassOrca, set up outside it, or nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ServiceSource {
    Stored,
    External,
    None,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

/// Params of `marketplace.service.gh_accounts`. `refresh` bypasses the short status cache.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GhAccountsParams {
    #[serde(default)]
    pub refresh: bool,
}

/// Params of `marketplace.service.gh_switch`: switches the active `gh` CLI account for `host`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GhSwitchParams {
    pub host: String,
    pub login: String,
}

/// One authenticated (or failed) GitHub CLI account reported by `gh auth status`. Never holds a token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GhAccount {
    pub host: String,
    pub login: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    pub active: bool,
    pub signed_in: HostedReviewSignedIn,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
}

/// Multi-account status of the host's `gh` CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GhAccountsStatus {
    pub program: HostedReviewProgram,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub signed_in: HostedReviewSignedIn,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<GhAccount>,
    pub diagnostic: String,
}

/// Params of `marketplace.service.gh_repos`: one account's repositories, newest push first. With `query`, only those whose
/// `owner/name` or description holds it, case-insensitively. `limit` is at most 100 per page; `page` starts at 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GhReposParams {
    pub host: String,
    pub login: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
}

/// One repository an account can reach. Never a token or a URL with credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GhRepo {
    /// `owner/name`.
    pub full_name: String,
    pub owner: String,
    pub name: String,
    #[serde(default)]
    pub private: bool,
    #[serde(default)]
    pub fork: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
    /// The https clone URL.
    pub clone_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_url: Option<String>,
    /// When the repository was last pushed to, as the provider writes it (RFC 3339).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pushed_at: Option<String>,
}

/// Result of `marketplace.service.gh_repos`. `next_page` is set when the provider may have more.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GhRepoList {
    pub repos: Vec<GhRepo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_page: Option<u32>,
}
