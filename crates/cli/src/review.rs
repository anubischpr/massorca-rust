//! `massorca review ...`: the pull or merge request of a workspace's branch, its checks, and creating one (decision 0186),
//! the sign-in status of the host's provider tools (decision 0188), the host's `gh` request budget (decision 0189), and
//! the paced refresh of a workspace's review (decision 0200).

use std::io::Read;
use std::path::PathBuf;

use clap::{Args, Subcommand};
use massorca_client::Client;
use massorca_protocol::methods::git::remotes::Provider;
use massorca_protocol::methods::hosted_review::{
    HostedReview, HostedReviewBlockedReason, HostedReviewBucketName, HostedReviewChecks,
    HostedReviewCreateParams, HostedReviewCreated, HostedReviewCreationEligibility,
    HostedReviewForBranch, HostedReviewLookup, HostedReviewProgram, HostedReviewProviderStatusList,
    HostedReviewProviderStatusParams, HostedReviewRateLimit, HostedReviewRateLimitParams,
    HostedReviewRefreshParams, HostedReviewSignedIn, HostedReviewStale, HostedReviewStaleReason,
    HostedReviewState, HostedReviewWorkspaceParams,
};

use crate::connect::connect;
use crate::cwd_path;
use crate::error::CliError;
use crate::output::Output;
use crate::target::Target;

#[derive(Debug, Subcommand)]
pub enum ReviewCommand {
    /// Shows the pull or merge request of the workspace's branch, with its state and checks.
    Show(WorkspaceArgs),
    /// Creates the pull or merge request of the workspace's branch into `--base`.
    Create(CreateArgs),
    /// Shows whether a pull or merge request can be created from the workspace's branch, and what blocks it.
    CanCreate(WorkspaceArgs),
    /// Shows whether this host's gh and glab are installed and signed in, one line per provider. Read-only: it never
    /// signs in. With --workspace, that workspace's provider comes first. Works with --host.
    Providers(ProvidersArgs),
    /// Shows this host's gh request budget (core, search and GraphQL: remaining of limit, and the reset time) and
    /// whether branch lookups are paused after a rate-limit refusal. Kept for 30 seconds; --force reads it again. Works
    /// with --host.
    Budget(BudgetArgs),
    /// Queues a background refresh of the workspace's pull or merge request; the host refreshes at most 20 in five
    /// minutes, 10 seconds apart, and --active ones first. Prints whether it was queued and how many wait.
    Refresh(RefreshArgs),
    /// Asks the provider for the workspace's pull or merge request now instead of the kept answer; past three in 30
    /// seconds it prints the kept answer.
    RefreshNow(WorkspaceArgs),
}

#[derive(Debug, Args)]
pub struct RefreshArgs {
    /// Workspace id, name or path; defaults to the current directory.
    #[arg(short = 'w', long = "workspace")]
    pub workspace: Option<String>,
    /// The workspace is on screen: refresh it before the others.
    #[arg(long)]
    pub active: bool,
}

#[derive(Debug, Args)]
pub struct BudgetArgs {
    /// Reads the budget again instead of the kept one.
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct ProvidersArgs {
    /// Workspace id, name or path whose provider is listed first.
    #[arg(short = 'w', long = "workspace")]
    pub workspace: Option<String>,
}

#[derive(Debug, Args)]
pub struct WorkspaceArgs {
    /// Workspace id, name or path; defaults to the current directory.
    #[arg(short = 'w', long = "workspace")]
    pub workspace: Option<String>,
}

#[derive(Debug, Args)]
pub struct CreateArgs {
    /// Workspace id, name or path; defaults to the current directory.
    #[arg(short = 'w', long = "workspace")]
    pub workspace: Option<String>,
    /// The branch the review merges into, such as `main`.
    #[arg(long)]
    pub base: String,
    /// The review's one-line title.
    #[arg(long)]
    pub title: String,
    /// The Markdown body, read from this file; `-` reads standard input. Not with --body.
    #[arg(long, value_name = "FILE", conflicts_with = "body")]
    pub body_file: Option<PathBuf>,
    /// The Markdown body. Not with --body-file.
    #[arg(long, conflicts_with = "body_file")]
    pub body: Option<String>,
    /// Opens the review as a draft.
    #[arg(long)]
    pub draft: bool,
}

/// Runs one `review` subcommand against the service `target` names.
pub async fn execute(
    target: &Target,
    autostart: bool,
    command: ReviewCommand,
    output: Output,
) -> Result<(), CliError> {
    let client = connect(target, autostart).await?;
    match command {
        ReviewCommand::Show(args) => show(&client, args, output).await,
        ReviewCommand::Create(args) => create(&client, args, output).await,
        ReviewCommand::CanCreate(args) => can_create(&client, args, output).await,
        ReviewCommand::Providers(args) => providers(&client, args, output).await,
        ReviewCommand::Budget(args) => budget(&client, args, output).await,
        ReviewCommand::Refresh(args) => refresh(&client, args, output).await,
        ReviewCommand::RefreshNow(args) => refresh_now(&client, args, output).await,
    }
}

async fn refresh(client: &Client, args: RefreshArgs, output: Output) -> Result<(), CliError> {
    let params = HostedReviewRefreshParams {
        workspace: workspace_params(args.workspace)?.workspace,
        active: args.active,
    };
    let queued = client.hosted_review_enqueue_refresh(&params).await?;
    let line = if queued.queued {
        format!("refresh queued; {} waiting", queued.waiting)
    } else {
        format!(
            "not queued: {} active workspaces already wait",
            queued.waiting
        )
    };
    output.success(&queued, &[line]);
    Ok(())
}

async fn refresh_now(client: &Client, args: WorkspaceArgs, output: Output) -> Result<(), CliError> {
    let answer = client
        .hosted_review_refresh_now(&workspace_params(args.workspace)?)
        .await?;
    output.success(&answer, &show_lines(&answer));
    Ok(())
}

async fn budget(client: &Client, args: BudgetArgs, output: Output) -> Result<(), CliError> {
    let params = HostedReviewRateLimitParams { force: args.force };
    let budget = client.hosted_review_rate_limit(&params).await?;
    output.success(&budget, &budget_lines(&budget));
    Ok(())
}

/// One line per bucket (`core 4999/5000 resets at unix time ...`), then the pause, then the diagnostic.
fn budget_lines(budget: &HostedReviewRateLimit) -> Vec<String> {
    let mut lines: Vec<String> = budget
        .buckets
        .iter()
        .map(|bucket| {
            let name = match bucket.name {
                HostedReviewBucketName::Core => "core",
                HostedReviewBucketName::Search => "search",
                HostedReviewBucketName::Graphql => "graphql",
                HostedReviewBucketName::Unknown => "unknown",
            };
            format!(
                "{name} {}/{}  resets at unix time {}",
                bucket.remaining, bucket.limit, bucket.reset_at
            )
        })
        .collect();
    if let Some(until) = budget.paused_until {
        lines.push(format!(
            "branch lookups paused until unix time {until}; the last known answers are shown"
        ));
    }
    lines.push(budget.diagnostic.clone());
    lines
}

async fn providers(client: &Client, args: ProvidersArgs, output: Output) -> Result<(), CliError> {
    let params = HostedReviewProviderStatusParams {
        workspace: args
            .workspace
            .as_deref()
            .map(cwd_path::selector)
            .transpose()?,
    };
    let list = client.hosted_review_provider_status(&params).await?;
    output.success(&list, &provider_lines(&list));
    Ok(())
}

/// One line per provider: its name, whether it is signed in, the tool and its version, the accounts, the diagnostic.
fn provider_lines(list: &HostedReviewProviderStatusList) -> Vec<String> {
    list.providers
        .iter()
        .map(|row| {
            let tool = match row.provider {
                Provider::Gitlab => "glab",
                _ => "gh",
            };
            let program = match (row.program, &row.version) {
                (HostedReviewProgram::Found, Some(version)) => format!("{tool} {version}"),
                (HostedReviewProgram::Found, None) => format!("{tool} found"),
                (HostedReviewProgram::Missing, _) => format!("{tool} missing"),
                (HostedReviewProgram::Unknown, _) => format!("{tool} unknown"),
            };
            let signed_in = match row.signed_in {
                HostedReviewSignedIn::Yes => "signed in",
                HostedReviewSignedIn::No => "not signed in",
                HostedReviewSignedIn::Unknown => "sign-in unknown",
            };
            let accounts: Vec<String> = row
                .accounts
                .iter()
                .map(|account| match &account.account {
                    Some(name) => format!("{name}@{}", account.host),
                    None => account.host.clone(),
                })
                .collect();
            let mut line = format!("{}  {signed_in}  {program}", provider_name(row.provider));
            if !accounts.is_empty() {
                line.push_str(&format!("  {}", accounts.join(", ")));
            }
            line.push_str(&format!("  - {}", row.diagnostic));
            line
        })
        .collect()
}

async fn show(client: &Client, args: WorkspaceArgs, output: Output) -> Result<(), CliError> {
    let answer = client
        .hosted_review_for_branch(&workspace_params(args.workspace)?)
        .await?;
    output.success(&answer, &show_lines(&answer));
    Ok(())
}

async fn create(client: &Client, args: CreateArgs, output: Output) -> Result<(), CliError> {
    let params = HostedReviewCreateParams {
        workspace: cwd_path::selector(args.workspace.as_deref().unwrap_or("."))?,
        base: args.base,
        title: args.title,
        body: body_text(args.body, args.body_file)?,
        draft: args.draft,
    };
    let created = client.hosted_review_create(&params).await?;
    output.success(&created, &create_lines(&created));
    Ok(())
}

async fn can_create(client: &Client, args: WorkspaceArgs, output: Output) -> Result<(), CliError> {
    let eligibility = client
        .hosted_review_creation_eligibility(&workspace_params(args.workspace)?)
        .await?;
    output.success(&eligibility, &eligibility_lines(&eligibility));
    Ok(())
}

fn workspace_params(workspace: Option<String>) -> Result<HostedReviewWorkspaceParams, CliError> {
    Ok(HostedReviewWorkspaceParams {
        workspace: cwd_path::selector(workspace.as_deref().unwrap_or("."))?,
    })
}

/// The body from `--body`, from `--body-file`, or empty; a file named `-` is read from standard input.
fn body_text(body: Option<String>, body_file: Option<PathBuf>) -> Result<String, CliError> {
    match (body, body_file) {
        (Some(body), _) => Ok(body),
        (None, Some(path)) if path.as_os_str() == "-" => {
            let mut text = String::new();
            std::io::stdin().read_to_string(&mut text)?;
            Ok(text)
        }
        (None, Some(path)) => Ok(std::fs::read_to_string(path)?),
        (None, None) => Ok(String::new()),
    }
}

/// Text form of a branch's review: the provider's name, then the review or the reason there is none.
fn show_lines(answer: &HostedReviewForBranch) -> Vec<String> {
    match answer {
        HostedReviewForBranch::Review {
            provider,
            review,
            stale,
        } => {
            let mut lines = vec![format!("{}  {}", review_label(review), review.title)];
            lines.push(format!(
                "state {}  checks {}",
                state_name(review.state),
                checks_name(review.checks)
            ));
            lines.push(review.url.clone());
            lines.push(format!("provider {}", provider_name(*provider)));
            lines.extend(stale.as_ref().map(stale_line));
            lines
        }
        HostedReviewForBranch::NoReview { provider, stale } => {
            let mut lines = vec![format!(
                "no pull or merge request for this branch on {}",
                provider_name(*provider)
            )];
            lines.extend(stale.as_ref().map(stale_line));
            lines
        }
        HostedReviewForBranch::Unsupported { provider } => vec![format!(
            "the {} provider is not supported yet",
            provider_name(*provider)
        )],
    }
}

/// The line under a last known answer: why the provider was not asked, and when it is asked again (decision 0189).
fn stale_line(stale: &HostedReviewStale) -> String {
    let reason = match stale.reason {
        HostedReviewStaleReason::RateLimited => "the provider's rate limit is reached",
        HostedReviewStaleReason::Unavailable => "the provider could not answer",
        HostedReviewStaleReason::Unknown => "the provider was not asked",
    };
    match stale.retry_at {
        Some(retry_at) => format!(
            "last known answer (unix time {}): {reason}; asking again after unix time {retry_at}",
            stale.answered_at
        ),
        None => format!(
            "last known answer (unix time {}): {reason}",
            stale.answered_at
        ),
    }
}

fn create_lines(created: &HostedReviewCreated) -> Vec<String> {
    match created {
        HostedReviewCreated::Created { review } => {
            vec![
                format!("created {}", review_label(review)),
                review.url.clone(),
            ]
        }
        HostedReviewCreated::Refused { reason, review } => {
            let mut lines = vec![format!("not created: {}", blocked_text(*reason))];
            if let Some(review) = review {
                lines.push(format!("existing {}", review_label(review)));
                lines.push(review.url.clone());
            }
            lines
        }
    }
}

fn eligibility_lines(eligibility: &HostedReviewCreationEligibility) -> Vec<String> {
    let mut lines = vec![match (eligibility.can_create, eligibility.blocked_reason) {
        (true, _) => "can create".to_owned(),
        (false, Some(reason)) => format!("cannot create: {}", blocked_text(reason)),
        (false, None) => "cannot create yet: the provider could not confirm".to_owned(),
    }];
    if let Some(head) = &eligibility.head {
        lines.push(format!("branch {head}"));
    }
    if let Some(base) = &eligibility.default_base {
        lines.push(format!("base {base}"));
    }
    lines.push(format!("provider {}", provider_name(eligibility.provider)));
    if eligibility.lookup == HostedReviewLookup::Unavailable {
        lines.push("the provider could not be asked whether a review exists".to_owned());
    }
    lines
}

fn review_label(review: &HostedReview) -> String {
    format!("#{}", review.number)
}

fn state_name(state: HostedReviewState) -> &'static str {
    match state {
        HostedReviewState::Open => "open",
        HostedReviewState::Draft => "draft",
        HostedReviewState::Merged => "merged",
        HostedReviewState::Closed => "closed",
        HostedReviewState::Unknown => "unknown",
    }
}

fn checks_name(checks: HostedReviewChecks) -> &'static str {
    match checks {
        HostedReviewChecks::Failing => "failing",
        HostedReviewChecks::Pending => "pending",
        HostedReviewChecks::Passing => "passing",
        HostedReviewChecks::None => "none",
        HostedReviewChecks::Unknown => "unknown",
    }
}

fn blocked_text(reason: HostedReviewBlockedReason) -> &'static str {
    match reason {
        HostedReviewBlockedReason::DetachedHead => {
            "the branch is detached; check out a branch first"
        }
        HostedReviewBlockedReason::DefaultBranch => {
            "this is the base branch; choose a feature branch"
        }
        HostedReviewBlockedReason::Dirty => "commit or discard local changes first",
        HostedReviewBlockedReason::NoUpstream => "publish the branch first",
        HostedReviewBlockedReason::NeedsSync => "sync the branch with its upstream first",
        HostedReviewBlockedReason::NeedsPush => "push the branch first",
        HostedReviewBlockedReason::BaseNotOnRemote => "the base branch is not on a remote",
        HostedReviewBlockedReason::ExistingReview => "a review for this branch already exists",
        HostedReviewBlockedReason::UnsupportedProvider => {
            "this remote's provider is not supported yet"
        }
        HostedReviewBlockedReason::AuthRequired => {
            "the provider's tool is not logged in on this host; log it in there"
        }
        HostedReviewBlockedReason::ProviderCliMissing => {
            "the provider's tool is not installed on this host"
        }
        HostedReviewBlockedReason::Unknown => "a reason this version does not know",
    }
}

fn provider_name(provider: Provider) -> &'static str {
    match provider {
        Provider::Github => "github",
        Provider::Gitlab => "gitlab",
        Provider::Bitbucket => "bitbucket",
        Provider::AzureDevops => "azure_devops",
        Provider::Gitea => "gitea",
        Provider::Unknown => "unknown",
    }
}
