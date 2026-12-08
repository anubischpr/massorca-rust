//! `massorca usage`: each agent account's usage and limits, read by the host that runs the agents (decision 0154),
//! plus `massorca usage codex-reset-credit` to spend one Codex rate-limit reset credit (decision 0253). With `--host`
//! it addresses that paired host; `--refresh` reads the accounts again first.

use clap::{Args, Subcommand};
use massorca_protocol::methods::usage::{
    AccountUsage, CodexResetCreditParams, CodexResetCreditResult, Collection, UsageList,
    UsageParams, UsageState, UsageWindow, WindowKind,
};

use crate::connect::connect;
use crate::error::{CliError, exit};
use crate::output::Output;
use crate::target::Target;
use crate::time_text::utc_minute;
use crate::workspace_text;

/// The state of a row whose API key the vendor's gateway refused (Gentle Shell, decision 0158).
const KEY_REFUSED: &str = "the gateway refused the API key, so usage can't be read";

/// What `no data` means for a row read with an agent's own API key, and where that key is read.
const NOT_REPORTED_HELP: &str = "A row in state `no data` has nothing reported: the agent's folder \
holds no usage records, or, for Gentle Shell, no usable Nan API key was found. That key is read on the host that runs \
the agent, from that host's Gentle Shell `auth.json` or else its NAN_API_KEY. A remote host's service may run without \
the NAN_API_KEY your own shell has.";

/// Options of `massorca usage`.
#[derive(Debug, Args)]
#[command(
    after_long_help = NOT_REPORTED_HELP,
    args_conflicts_with_subcommands = true
)]
pub struct UsageArgs {
    #[command(subcommand)]
    pub command: Option<UsageCommand>,
    /// Only accounts of this agent kind, such as claude or codex.
    #[arg(long, value_name = "KIND")]
    pub kind: Option<String>,
    /// Only this account, by id.
    #[arg(long, value_name = "ID")]
    pub account: Option<String>,
    /// Reads the accounts' logs again instead of answering from the service's cache.
    #[arg(long)]
    pub refresh: bool,
}

#[derive(Debug, Subcommand)]
pub enum UsageCommand {
    /// Spends one Codex rate-limit reset credit on the selected or active Codex account.
    /// Requires `--confirm` to spend; without it, refuses without spending.
    CodexResetCredit(CodexResetCreditArgs),
}

#[derive(Debug, Args)]
pub struct CodexResetCreditArgs {
    /// Codex account id; defaults to the active Codex account on this host.
    #[arg(long, value_name = "ID")]
    pub account: Option<String>,
    /// Confirms spending one irreversible Codex rate-limit reset credit.
    #[arg(long)]
    pub confirm: bool,
    /// Previews the target Codex account and remaining credits without spending.
    #[arg(long, alias = "preview")]
    pub dry_run: bool,
}

/// Runs `usage` against the service `target` names.
pub async fn execute(
    target: &Target,
    autostart: bool,
    args: UsageArgs,
    output: Output,
) -> Result<(), CliError> {
    if let Some(command) = args.command {
        return match command {
            UsageCommand::CodexResetCredit(spend_args) => {
                spend_codex_reset_credit(target, autostart, spend_args, output).await
            }
        };
    }
    let client = connect(target, autostart).await?;
    let params = UsageParams {
        kind: args.kind,
        account: args.account,
    };
    let list = if args.refresh {
        client.usage_refresh(&params).await?
    } else {
        client.usage_list(&params).await?
    };
    output.success(&list, &lines(&list));
    Ok(())
}

async fn spend_codex_reset_credit(
    target: &Target,
    autostart: bool,
    args: CodexResetCreditArgs,
    output: Output,
) -> Result<(), CliError> {
    if !args.dry_run && !args.confirm {
        return Err(CliError::new(
            "usage.confirmation_required",
            "spending a Codex reset credit is irreversible and requires --confirm; nothing was spent (pass --dry-run to preview)",
            exit::ERROR,
        ));
    }
    let client = connect(target, autostart).await?;
    let result = client
        .usage_codex_reset_credit(&CodexResetCreditParams {
            account: args.account,
            confirm: args.confirm,
            dry_run: args.dry_run,
        })
        .await?;
    output.success(&result, &codex_reset_credit_lines(&result));
    Ok(())
}

fn codex_reset_credit_lines(result: &CodexResetCreditResult) -> Vec<String> {
    let credits = result
        .reset_credits_available
        .map_or_else(|| "unknown".to_owned(), |count| count.to_string());
    if result.dry_run {
        let mut lines = vec![
            "dry-run: no Codex reset credit was spent".to_owned(),
            format!("account: {} ({})", result.label, result.account),
            format!("reset credits available: {credits}"),
        ];
        if result.reset_credits_available == Some(0) {
            lines
                .push("spending would be refused because 0 reset credits are available".to_owned());
        } else {
            lines.push(
                "re-run with --confirm (and without --dry-run) to spend 1 reset credit".to_owned(),
            );
        }
        return lines;
    }
    vec![
        "spent 1 Codex reset credit".to_owned(),
        format!("account: {} ({})", result.label, result.account),
        format!("reset credits remaining: {credits}"),
    ]
}

/// The text answer: a line for an older host whose collection is off, otherwise one row per account.
pub fn lines(list: &UsageList) -> Vec<String> {
    match list.collection {
        Collection::On => {}
        Collection::Off => {
            return vec![
                "usage collection is off on this host; it runs an older MassOrca that has a usage switch"
                    .to_owned(),
            ];
        }
        Collection::Unknown => return vec!["usage collection: unknown state".to_owned()],
    }
    if list.accounts.is_empty() {
        return vec!["no agent accounts with usage on this host".to_owned()];
    }
    let rows = list.accounts.iter().map(row).collect();
    workspace_text::table(
        &["KIND", "ACCOUNT", "STATE", "SESSION", "WEEKLY", "READ"],
        rows,
    )
}

fn row(usage: &AccountUsage) -> Vec<String> {
    let state = match usage.state {
        UsageState::Pending => "pending".to_owned(),
        UsageState::Ok => "ok".to_owned(),
        UsageState::NoData => "no data".to_owned(),
        UsageState::Error => format!("error: {}", usage.error.as_deref().unwrap_or("unknown")),
        UsageState::SignedOut => "signed out".to_owned(),
        UsageState::Refreshing => "waiting for the agent to refresh its sign-in".to_owned(),
        UsageState::UpdateRequired => "update the agent to read usage".to_owned(),
        UsageState::KeyRefused => KEY_REFUSED.to_owned(),
        UsageState::Unknown => "unknown".to_owned(),
    };
    let cell = |kind: WindowKind| {
        usage
            .windows
            .iter()
            .find(|window| window.window == kind)
            .map_or_else(|| "-".to_owned(), window_text)
    };
    vec![
        kind_text(usage),
        usage.label.clone(),
        state,
        cell(WindowKind::Session),
        cell(WindowKind::Weekly),
        usage
            .fetched_at_ms
            .map_or_else(|| "-".to_owned(), utc_minute),
    ]
}

/// The kind, then its plan in brackets when the account has one, as the popover's corner shows it: `codex (Plus)`.
fn kind_text(usage: &AccountUsage) -> String {
    match usage.plan.as_deref().filter(|plan| !plan.is_empty()) {
        Some(plan) => format!("{} ({})", usage.kind, plan_text(plan)),
        None => usage.kind.clone(),
    }
}

/// The plan with its first letter capital, as the popover writes it: `plus` reads `Plus`.
fn plan_text(plan: &str) -> String {
    let mut chars = plan.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// `42%`, `150 tokens` or `limit reached`, then the reset when known.
fn window_text(window: &UsageWindow) -> String {
    let amount = if window.limited {
        "limit reached".to_owned()
    } else if let Some(percent) = window.used_percent {
        format!("{percent:.0}%")
    } else if let Some(tokens) = window.tokens {
        format!("{tokens} tokens")
    } else {
        "unknown".to_owned()
    };
    match window.resets_at_ms {
        Some(reset) => format!("{amount}, resets {}", utc_minute(reset)),
        None => amount,
    }
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::usage::{
        AccountUsage, UsageList, UsageState, UsageWindow, WindowKind,
    };

    use super::lines;

    #[test]
    fn an_older_host_with_usage_off_says_so_and_names_no_setting() {
        let text = lines(&UsageList::off());
        assert_eq!(text.len(), 1);
        assert!(text[0].contains("usage collection is off"), "{}", text[0]);
        assert!(!text[0].contains("settings set"), "{}", text[0]);
    }

    #[test]
    fn a_signed_out_account_says_so() {
        let usage = AccountUsage {
            state: UsageState::SignedOut,
            ..AccountUsage::pending("claude", "a-2", "home")
        };
        let text = lines(&UsageList::on(vec![usage]));
        assert!(text[1].contains("signed out"), "{text:?}");
    }

    #[test]
    fn a_refreshing_account_says_it_waits_for_the_agent() {
        let usage = AccountUsage {
            state: UsageState::Refreshing,
            ..AccountUsage::pending("claude", "a-3", "home")
        };
        let text = lines(&UsageList::on(vec![usage]));
        assert!(
            text[1].contains("waiting for the agent to refresh its sign-in"),
            "{text:?}"
        );
    }

    #[test]
    fn a_plan_is_printed_after_its_kind_and_only_for_a_row_that_has_one() {
        let mut codex = AccountUsage::pending("codex", "a-4", "work");
        codex.state = UsageState::Ok;
        codex.plan = Some("plus".to_owned());
        let mut gateway = AccountUsage::pending("gentle-shell", "host", "Gentle Shell");
        gateway.state = UsageState::Ok;
        gateway.plan = Some("Nan".to_owned());
        let mut claude = AccountUsage::pending("claude", "a-5", "home");
        claude.state = UsageState::Ok;
        let text = lines(&UsageList::on(vec![codex, gateway, claude]));
        assert!(text[1].starts_with("codex (Plus)"), "{text:?}");
        assert!(text[2].starts_with("gentle-shell (Nan)"), "{text:?}");
        assert!(text[3].starts_with("claude "), "{text:?}");
        assert!(!text[3].contains('('), "{text:?}");
    }

    #[test]
    fn a_refused_api_key_says_the_gateway_refused_it() {
        let usage = AccountUsage {
            state: UsageState::KeyRefused,
            ..AccountUsage::pending("gentle-shell", "host", "Gentle Shell")
        };
        let text = lines(&UsageList::on(vec![usage]));
        assert!(
            text[1].contains("the gateway refused the API key, so usage can't be read"),
            "{text:?}"
        );
    }

    #[test]
    fn the_long_help_says_where_a_host_reads_an_api_key_from() {
        use clap::{Args, Command as Cli};
        let help = super::UsageArgs::augment_args(Cli::new("usage"))
            .render_long_help()
            .to_string();
        assert!(help.contains("no data"), "{help}");
        assert!(help.contains("NAN_API_KEY"), "{help}");
        assert!(help.contains("host that runs the agent"), "{help}");
    }

    #[test]
    fn rows_show_percent_tokens_and_reset() {
        let mut usage = AccountUsage::pending("codex", "a-1", "work");
        usage.state = UsageState::Ok;
        usage.windows = vec![
            UsageWindow {
                used_percent: Some(42.4),
                resets_at_ms: Some(0),
                ..UsageWindow::new(WindowKind::Session)
            },
            UsageWindow {
                tokens: Some(150),
                ..UsageWindow::new(WindowKind::Weekly)
            },
        ];
        let list = UsageList::on(vec![usage]);
        let text = lines(&list).join("\n");
        assert!(text.contains("42%, resets 1970-01-01 00:00 UTC"), "{text}");
        assert!(text.contains("150 tokens"), "{text}");
        assert!(text.contains("work"), "{text}");
    }
}
