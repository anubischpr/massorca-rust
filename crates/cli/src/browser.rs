//! `massorca browser tabs|navigate|eval|inspect`: inspect and live-control MassOrca Desktop's
//! embedded browser tabs from agents and scripts (capability `browser/1`).

use clap::{Args, Subcommand};
use massorca_client::Client;
use massorca_protocol::capabilities::BROWSER;
use massorca_protocol::codes;
use massorca_protocol::methods::browser::{
    self, BrowserEvalParams, BrowserEvalResult, BrowserInspectParams, BrowserInspectResult,
    BrowserNavigateParams, BrowserNavigateResult, BrowserTabsParams, BrowserTabsResult,
};

use crate::connect::connect;
use crate::error::{CliError, exit};
use crate::output::Output;
use crate::target::Target;

/// Inspect and control live embedded browser tabs hosted in MassOrca Desktop.
#[derive(Debug, Subcommand)]
pub enum BrowserCommand {
    /// Lists open embedded browser tabs in MassOrca Desktop.
    Tabs(BrowserTabsArgs),
    /// Navigates an embedded browser tab to a URL (defaults to the active tab).
    Navigate(BrowserNavigateArgs),
    /// Evaluates JavaScript in a live embedded browser tab and prints the JSON result.
    Eval(BrowserEvalArgs),
    /// Inspects the current page or matching DOM elements in an embedded browser tab.
    Inspect(BrowserInspectArgs),
}

#[derive(Debug, Args)]
pub struct BrowserTabsArgs {
    /// Restrict results to tabs belonging to a single workspace id.
    #[arg(long, value_name = "WORKSPACE")]
    pub workspace: Option<String>,
}

#[derive(Debug, Args)]
pub struct BrowserNavigateArgs {
    /// Target URL (`http://`, `https://`, or `about:blank`).
    pub url: String,
    /// Tab id from `massorca browser tabs`; defaults to the active embedded browser tab.
    #[arg(long, value_name = "ID")]
    pub tab: Option<String>,
}

#[derive(Debug, Args)]
pub struct BrowserEvalArgs {
    /// JavaScript expression or statements to run in the live page.
    pub script: String,
    /// Tab id from `massorca browser tabs`; defaults to the active embedded browser tab.
    #[arg(long, value_name = "ID")]
    pub tab: Option<String>,
}

#[derive(Debug, Args)]
pub struct BrowserInspectArgs {
    /// Optional CSS selector to inspect specific DOM elements on the page.
    #[arg(long, value_name = "CSS")]
    pub selector: Option<String>,
    /// Tab id from `massorca browser tabs`; defaults to the active embedded browser tab.
    #[arg(long, value_name = "ID")]
    pub tab: Option<String>,
}

/// Refuses a service whose welcome does not offer `browser/1`.
pub fn require_capability(offered: &[String]) -> Result<(), CliError> {
    if offered.iter().any(|name| name == BROWSER) {
        return Ok(());
    }
    Err(CliError::new(
        codes::SERVICE_CAPABILITY_MISSING,
        format!(
            "the service does not offer {BROWSER}; restart the MassOrca service to enable live embedded browser control"
        ),
        exit::ERROR,
    ))
}

/// Runs one `massorca browser` subcommand against the service `target` names.
pub async fn execute(
    target: &Target,
    autostart: bool,
    command: BrowserCommand,
    output: Output,
) -> Result<(), CliError> {
    let client = connect(target, autostart).await?;
    require_capability(&client.welcome().capabilities)?;
    match command {
        BrowserCommand::Tabs(args) => run_tabs(&client, args, output).await,
        BrowserCommand::Navigate(args) => run_navigate(&client, args, output).await,
        BrowserCommand::Eval(args) => run_eval(&client, args, output).await,
        BrowserCommand::Inspect(args) => run_inspect(&client, args, output).await,
    }
}

async fn run_tabs(client: &Client, args: BrowserTabsArgs, output: Output) -> Result<(), CliError> {
    let result: BrowserTabsResult = client
        .call(
            browser::TABS,
            &BrowserTabsParams {
                workspace_id: args.workspace,
            },
        )
        .await?;
    output.success(&result, &tabs_lines(&result));
    Ok(())
}

async fn run_navigate(
    client: &Client,
    args: BrowserNavigateArgs,
    output: Output,
) -> Result<(), CliError> {
    let result: BrowserNavigateResult = client
        .call(
            browser::NAVIGATE,
            &BrowserNavigateParams {
                tab_id: args.tab,
                url: args.url,
            },
        )
        .await?;
    let lines = vec![format!("Navigated {} to {}", result.tab_id, result.url)];
    output.success(&result, &lines);
    Ok(())
}

async fn run_eval(client: &Client, args: BrowserEvalArgs, output: Output) -> Result<(), CliError> {
    let result: BrowserEvalResult = client
        .call(
            browser::EVAL,
            &BrowserEvalParams {
                tab_id: args.tab,
                script: args.script,
            },
        )
        .await?;
    let rendered = match &result.value {
        serde_json::Value::String(text) => text.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string()),
    };
    let lines: Vec<String> = rendered.lines().map(str::to_owned).collect();
    output.success(&result, &lines);
    Ok(())
}

async fn run_inspect(
    client: &Client,
    args: BrowserInspectArgs,
    output: Output,
) -> Result<(), CliError> {
    let result: BrowserInspectResult = client
        .call(
            browser::INSPECT,
            &BrowserInspectParams {
                tab_id: args.tab,
                selector: args.selector,
            },
        )
        .await?;
    output.success(&result, &inspect_lines(&result));
    Ok(())
}

pub fn tabs_lines(result: &BrowserTabsResult) -> Vec<String> {
    if !result.host_connected {
        return vec!["No MassOrca Desktop browser host is currently connected.".to_owned()];
    }
    if result.tabs.is_empty() {
        return vec!["No embedded browser tabs are open.".to_owned()];
    }
    let mut lines = Vec::with_capacity(result.tabs.len());
    for tab in &result.tabs {
        let marker = if tab.active { "*" } else { " " };
        let title = if tab.title.trim().is_empty() {
            "(untitled)"
        } else {
            tab.title.trim()
        };
        let url = if tab.url.trim().is_empty() {
            "about:blank"
        } else {
            tab.url.trim()
        };
        let ws = tab
            .workspace_id
            .as_deref()
            .map(|id| format!(" [workspace={id}]"))
            .unwrap_or_default();
        lines.push(format!("{marker} {}  {}  {}{}", tab.tab_id, title, url, ws));
    }
    lines
}

pub fn inspect_lines(result: &BrowserInspectResult) -> Vec<String> {
    let mut lines = vec![
        format!("Tab: {}", result.tab_id),
        format!("Title: {}", result.title),
        format!("URL: {}", result.url),
    ];
    if let Some(selector) = &result.selector {
        lines.push(format!(
            "Selector: {} ({} match{})",
            selector,
            result.match_count,
            if result.match_count == 1 { "" } else { "es" }
        ));
    }
    for (index, el) in result.elements.iter().enumerate() {
        lines.push(format!(
            "{}. <{}> ({}) {}x{} at ({},{})",
            index + 1,
            el.tag,
            el.selector,
            el.width,
            el.height,
            el.x,
            el.y
        ));
        if !el.text.trim().is_empty() {
            lines.push(format!("   Text: {}", el.text.trim()));
        }
        if !el.outer_html.trim().is_empty() {
            lines.push(format!("   HTML: {}", el.outer_html.trim()));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use massorca_protocol::methods::browser::{BrowserElementSnapshot, BrowserTabInfo};
    use std::collections::BTreeMap;

    use crate::args::{Cli, Commands};

    #[test]
    fn cli_parses_all_browser_subcommands() {
        let tabs = Cli::try_parse_from(["massorca", "browser", "tabs", "--workspace", "w1"])
            .expect("parses browser tabs");
        assert!(matches!(
            tabs.command,
            Commands::Browser {
                command: BrowserCommand::Tabs(BrowserTabsArgs { workspace: Some(ref ws) })
            } if ws == "w1"
        ));

        let nav = Cli::try_parse_from([
            "massorca",
            "browser",
            "navigate",
            "https://www.google.com/",
            "--tab",
            "browser-1",
        ])
        .expect("parses browser navigate");
        assert!(matches!(
            nav.command,
            Commands::Browser {
                command: BrowserCommand::Navigate(BrowserNavigateArgs {
                    ref url,
                    tab: Some(ref tab)
                })
            } if url == "https://www.google.com/" && tab == "browser-1"
        ));

        let eval = Cli::try_parse_from([
            "massorca",
            "browser",
            "eval",
            "document.title",
            "--tab",
            "browser-1",
        ])
        .expect("parses browser eval");
        assert!(matches!(
            eval.command,
            Commands::Browser {
                command: BrowserCommand::Eval(BrowserEvalArgs {
                    ref script,
                    tab: Some(ref tab)
                })
            } if script == "document.title" && tab == "browser-1"
        ));

        let inspect = Cli::try_parse_from([
            "massorca",
            "browser",
            "inspect",
            "--selector",
            "svg.logo",
            "--tab",
            "browser-2",
        ])
        .expect("parses browser inspect");
        assert!(matches!(
            inspect.command,
            Commands::Browser {
                command: BrowserCommand::Inspect(BrowserInspectArgs {
                    selector: Some(ref sel),
                    tab: Some(ref tab)
                })
            } if sel == "svg.logo" && tab == "browser-2"
        ));
    }

    #[test]
    fn tabs_and_inspect_formatters_render_readable_summaries() {
        let tabs = tabs_lines(&BrowserTabsResult {
            host_connected: true,
            tabs: vec![BrowserTabInfo {
                tab_id: "browser-1".to_owned(),
                url: "https://www.google.com/".to_owned(),
                title: "Google".to_owned(),
                active: true,
                workspace_id: Some("w1".to_owned()),
                session_id: None,
            }],
        });
        assert_eq!(tabs.len(), 1);
        assert!(tabs[0].starts_with("* browser-1"));
        assert!(tabs[0].contains("https://www.google.com/"));

        let inspected = inspect_lines(&BrowserInspectResult {
            tab_id: "browser-1".to_owned(),
            url: "https://www.google.com/".to_owned(),
            title: "Google".to_owned(),
            selector: Some("svg".to_owned()),
            match_count: 1,
            elements: vec![BrowserElementSnapshot {
                tag: "svg".to_owned(),
                selector: "svg".to_owned(),
                id: None,
                classes: vec![],
                text: "Google".to_owned(),
                outer_html: "<svg></svg>".to_owned(),
                attributes: BTreeMap::new(),
                x: 10,
                y: 20,
                width: 272,
                height: 92,
            }],
        });
        assert!(
            inspected
                .iter()
                .any(|l| l.contains("Selector: svg (1 match)"))
        );
        assert!(inspected.iter().any(|l| l.contains("Text: Google")));
    }

    #[test]
    fn require_capability_checks_browser_1() {
        assert!(require_capability(&["browser/1".to_owned()]).is_ok());
        let err = require_capability(&["service/1".to_owned()]).expect_err("missing capability");
        assert_eq!(err.code, codes::SERVICE_CAPABILITY_MISSING);
    }
}
