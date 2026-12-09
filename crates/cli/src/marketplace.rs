//! `massorca marketplace services ...` (SKL-35): the hosted services of a host. A token comes from stdin, a hidden
//! prompt or the environment variable `--token-env` names, never an argument; nothing here prints one.
//! `massorca marketplace audit` (SKL-43) lists every catalogue row of the host and writes nothing.

use clap::{Args, Subcommand};
use massorca_protocol::methods::hosted_services::{
    GhAccountsParams, GhAccountsStatus, GhSwitchParams, ServiceConnect, ServiceList, ServiceName,
    ServiceState, ServiceStatus, ServiceStatusParams,
};
use massorca_protocol::methods::marketplace_audit::{
    CatalogAuditPage, CatalogAuditRow, CatalogAuditSource,
};

use crate::connect::connect;
use crate::error::{CliError, exit};
use crate::output::Output;
use crate::secret_input;
use crate::target::Target;

#[derive(Debug, Subcommand)]
pub enum MarketplaceCommand {
    /// Lists, connects and disconnects GitLab, Bitbucket, Azure DevOps and Gitea; shows Linear and Jira.
    Services {
        #[command(subcommand)]
        command: ServicesCommand,
    },
    /// Lists every catalogue row on the host: whether its page opens and why not, which page parts apply, and what it
    /// depends on outside MassOrca. Reads only.
    Audit(AuditArgs),
}

#[derive(Debug, Args)]
pub struct AuditArgs {
    /// Exits 1 when any row's page does not open.
    #[arg(long)]
    pub strict: bool,
}

#[derive(Debug, Subcommand)]
pub enum ServicesCommand {
    /// Lists each service and its connection state on the host.
    List(ListArgs),
    /// Connects a service with a token read from stdin, a hidden prompt, or `--token-env`.
    Connect(ConnectArgs),
    /// Deletes what MassOrca stored for a service on the host.
    Disconnect {
        /// gitlab, bitbucket, azure-devops or gitea.
        service: String,
    },
}

#[derive(Debug, Default, Args)]
pub struct ListArgs {
    /// Also list authenticated GitHub CLI accounts (`gh auth status`).
    #[arg(long)]
    pub gh: bool,
    /// Bypass the status cache and re-read `gh auth status`.
    #[arg(long)]
    pub refresh: bool,
    /// Switch the active `gh` CLI account login (use with `--gh-host` or defaults to github.com).
    #[arg(long, value_name = "LOGIN")]
    pub switch_gh: Option<String>,
    /// GitHub host for `--switch-gh`.
    #[arg(long, value_name = "HOST", default_value = "github.com")]
    pub gh_host: String,
}

#[derive(Debug, Args)]
pub struct ConnectArgs {
    /// gitlab, bitbucket, azure-devops or gitea.
    pub service: String,
    /// The server address of a self-hosted service, such as https://gitlab.example.com.
    #[arg(long, value_name = "URL")]
    pub base_url: Option<String>,
    /// Bitbucket only: the account email, for an Atlassian API token.
    #[arg(long)]
    pub email: Option<String>,
    /// Reads the token from this environment variable instead of stdin.
    #[arg(long, value_name = "NAME")]
    pub token_env: Option<String>,
}

/// Runs one `marketplace` subcommand against the service `target` names.
pub async fn execute(
    target: &Target,
    autostart: bool,
    command: MarketplaceCommand,
    output: Output,
) -> Result<(), CliError> {
    let command = match command {
        MarketplaceCommand::Services { command } => command,
        MarketplaceCommand::Audit(args) => return audit(target, autostart, &args, output).await,
    };
    // Read before connecting, so a missing token fails without starting the service.
    let token = match &command {
        ServicesCommand::Connect(args) => Some(read_token(args)?),
        _ => None,
    };
    let client = connect(target, autostart).await?;
    let row = match command {
        ServicesCommand::List(args) => {
            if let Some(login) = args.switch_gh {
                let gh = client
                    .hosted_service_gh_switch(&GhSwitchParams {
                        host: args.gh_host,
                        login,
                    })
                    .await?;
                output.success(&gh, &gh_lines(&gh));
                return Ok(());
            }
            if args.gh {
                let gh = client
                    .hosted_service_gh_accounts(&GhAccountsParams {
                        refresh: args.refresh,
                    })
                    .await?;
                output.success(&gh, &gh_lines(&gh));
                return Ok(());
            }
            let list = client
                .hosted_service_status(&ServiceStatusParams::default())
                .await?;
            let lines: Vec<String> = list.services.iter().map(line).collect();
            output.success(&list, &lines);
            return Ok(());
        }
        ServicesCommand::Connect(args) => {
            let params = ServiceConnect {
                service: args.service,
                token: token.unwrap_or_default(),
                base_url: args.base_url,
                email: args.email,
            };
            client.hosted_service_connect(&params).await?
        }
        ServicesCommand::Disconnect { service } => {
            client
                .hosted_service_disconnect(&ServiceName { service })
                .await?
        }
    };
    let lines = vec![line(&row)];
    output.success(
        &ServiceList {
            services: vec![row],
        },
        &lines,
    );
    Ok(())
}

/// Prints every row of the host. With `--strict`, a blocked row fails the command after the rows are shown.
async fn audit(
    target: &Target,
    autostart: bool,
    args: &AuditArgs,
    output: Output,
) -> Result<(), CliError> {
    let client = connect(target, autostart).await?;
    let report = client.marketplace_catalog_audit().await?;
    let lines: Vec<String> = report.rows.iter().flat_map(audit_lines).collect();
    let blocked = report.blocked();
    if args.strict && blocked > 0 {
        if !output.is_json() {
            output.text_lines(&lines);
        }
        let mut error = CliError::new(
            "marketplace.audit_blocked",
            format!("{blocked} catalogue page(s) do not open"),
            exit::ERROR,
        );
        error.data = serde_json::to_value(&report).ok().map(Box::new);
        return Err(error);
    }
    output.success(&report, &lines);
    Ok(())
}

/// The row's head line, then what the page leaves out and where the row's state is recorded.
fn audit_lines(row: &CatalogAuditRow) -> Vec<String> {
    let head = match &row.page {
        CatalogAuditPage::Blocked { code, reason } => {
            format!("{}  page blocked ({code}): {reason}", row.id)
        }
        CatalogAuditPage::Opens => {
            let kind = row.kind.as_deref().unwrap_or("-");
            let source = match row.source {
                Some(CatalogAuditSource::Native) => "native".to_owned(),
                Some(CatalogAuditSource::External) => {
                    format!("external ({})", row.external_dependencies.join(", "))
                }
                None => "unknown".to_owned(),
            };
            format!("{}  {kind}  page opens  {source}", row.id)
        }
    };
    let mut lines = vec![head];
    let left_out: Vec<String> = row
        .sections
        .iter()
        .filter(|section| !section.applies)
        .map(|section| {
            let reason = section.reason.as_deref().unwrap_or_default();
            format!("{} ({reason})", section.part)
        })
        .collect();
    if !left_out.is_empty() {
        lines.push(format!("    left out: {}", left_out.join("; ")));
    }
    lines.push(format!("    from: {}", row.provenance));
    lines
}

fn read_token(args: &ConnectArgs) -> Result<String, CliError> {
    let token = match &args.token_env {
        Some(name) => std::env::var(name).unwrap_or_default(),
        None => secret_input::read_hidden_or_stdin(&format!("Token for {}: ", args.service))?,
    };
    let token = token.trim().to_owned();
    if token.is_empty() {
        return Err(CliError::new(
            "marketplace.empty_token",
            "no token was given; pipe it on stdin or name a variable with --token-env",
            exit::ERROR,
        ));
    }
    Ok(token)
}

fn line(row: &ServiceStatus) -> String {
    let state = match row.state {
        ServiceState::Connected => "connected",
        ServiceState::NotConnected => "not connected",
        ServiceState::Unknown => "unknown",
    };
    let account = row
        .account
        .as_ref()
        .map_or_else(String::new, |account| format!(" as {account}"));
    let detail = row
        .detail
        .as_ref()
        .or(row.base_url.as_ref())
        .map_or_else(String::new, |detail| format!(" ({detail})"));
    format!("{}: {state}{account}{detail}", row.name)
}

fn gh_lines(status: &GhAccountsStatus) -> Vec<String> {
    if status.accounts.is_empty() {
        return vec![status.diagnostic.clone()];
    }
    status
        .accounts
        .iter()
        .map(|account| {
            let active = if account.active { " (active)" } else { "" };
            let proto = account
                .protocol
                .as_deref()
                .map_or_else(String::new, |p| format!(" [{p}]"));
            format!("{}@{}{proto}{active}", account.login, account.host)
        })
        .collect()
}
