//! `massorca browser open|list|switch|close`: per-workspace browser tabs and localhost worktree preview URLs
//! (CLI-15, BRW-07, decision 0254).

use std::path::Path;

use clap::{Args, Subcommand};
use massorca_client::Client;
use massorca_protocol::methods::browser::{
    BrowserCloseParams, BrowserClosed, BrowserList, BrowserListParams, BrowserOpenParams,
    BrowserSwitchParams, BrowserTab,
};
use massorca_protocol::methods::workspaces::WorkspaceCurrentParams;

use crate::connect::connect;
use crate::cwd_path::{self, PathRules};
use crate::error::{CliError, exit};
use crate::output::Output;
use crate::target::Target;
use crate::workspace_text;

#[derive(Debug, Subcommand)]
pub enum BrowserCommand {
    /// Opens a browser tab in a workspace, or a worktree localhost preview with `--preview`.
    Open(BrowserOpenArgs),
    /// Lists open browser tabs for a workspace, or across workspaces.
    List(BrowserListArgs),
    /// Switches the active browser tab in its workspace.
    Switch(BrowserSwitchArgs),
    /// Closes a browser tab in its workspace.
    Close(BrowserCloseArgs),
}

#[derive(Debug, Args)]
pub struct BrowserOpenArgs {
    /// Target URL (`http://`, `https://`, or `about:blank`). Defaults to `about:blank` unless `--port` is given.
    pub url: Option<String>,
    /// Workspace id, name or path; defaults to the workspace containing the current directory on local runs.
    #[arg(short = 'w', long = "workspace")]
    pub workspace: Option<String>,
    /// Localhost port to open (for example `5173`); with `--preview` maps to `<label>.orca.localhost:<port>/`.
    #[arg(long, value_name = "PORT")]
    pub port: Option<u16>,
    /// Map a localhost URL or `--port` to a stable `<label>.orca.localhost` preview URL for the worktree.
    #[arg(long)]
    pub preview: bool,
    /// Optional tab title.
    #[arg(long, value_name = "TITLE")]
    pub title: Option<String>,
    /// Open the tab without activating it.
    #[arg(long = "no-focus")]
    pub no_focus: bool,
}

#[derive(Debug, Args)]
pub struct BrowserListArgs {
    /// Filter to one workspace (id, name or path).
    #[arg(short = 'w', long = "workspace")]
    pub workspace: Option<String>,
}

#[derive(Debug, Args)]
pub struct BrowserSwitchArgs {
    /// Browser tab id.
    pub tab: String,
    /// Optional workspace id, name or path to assert ownership.
    #[arg(short = 'w', long = "workspace")]
    pub workspace: Option<String>,
}

#[derive(Debug, Args)]
pub struct BrowserCloseArgs {
    /// Browser tab id.
    pub tab: String,
    /// Optional workspace id, name or path to assert ownership.
    #[arg(short = 'w', long = "workspace")]
    pub workspace: Option<String>,
}

/// Resolves `--workspace`, or the containing workspace of the current directory when omitted on a local run.
pub(crate) async fn resolve_workspace_selector(
    client: &Client,
    rules: PathRules,
    workspace: Option<&str>,
) -> Result<String, CliError> {
    if let Some(ws) = workspace {
        return rules.selector(ws);
    }
    if rules.is_remote() {
        return Err(CliError::new(
            "usage.invalid_arguments",
            "--workspace is required when addressing a remote host",
            exit::USAGE,
        ));
    }
    let cwd = cwd_path::absolute(Path::new("."))?;
    let current = client
        .workspace_current(&WorkspaceCurrentParams { path: cwd })
        .await?;
    Ok(current.id)
}

/// Runs one `browser` subcommand against the service `target` names.
pub async fn execute(
    target: &Target,
    autostart: bool,
    command: BrowserCommand,
    output: Output,
) -> Result<(), CliError> {
    let rules = PathRules::for_target(target);
    let client = connect(target, autostart).await?;
    match command {
        BrowserCommand::Open(args) => {
            let workspace =
                resolve_workspace_selector(&client, rules, args.workspace.as_deref()).await?;
            let tab = client
                .browser_open(&BrowserOpenParams {
                    workspace,
                    url: args.url,
                    title: args.title,
                    preview: args.preview,
                    port: args.port,
                    activate: !args.no_focus,
                })
                .await?;
            output.success(&tab, &tab_lines("opened", &tab));
        }
        BrowserCommand::List(args) => {
            let workspace = args
                .workspace
                .as_deref()
                .map(|ws| rules.selector(ws))
                .transpose()?;
            let listed = client
                .browser_list(&BrowserListParams { workspace })
                .await?;
            output.success(&listed, &list_lines(&listed));
        }
        BrowserCommand::Switch(args) => {
            let workspace = args
                .workspace
                .as_deref()
                .map(|ws| rules.selector(ws))
                .transpose()?;
            let tab = client
                .browser_switch(&BrowserSwitchParams {
                    tab: args.tab,
                    workspace,
                })
                .await?;
            output.success(&tab, &tab_lines("switched", &tab));
        }
        BrowserCommand::Close(args) => {
            let workspace = args
                .workspace
                .as_deref()
                .map(|ws| rules.selector(ws))
                .transpose()?;
            let closed = client
                .browser_close(&BrowserCloseParams {
                    tab: args.tab,
                    workspace,
                })
                .await?;
            output.success(&closed, &closed_lines(&closed));
        }
    }
    Ok(())
}

fn tab_lines(verb: &str, tab: &BrowserTab) -> Vec<String> {
    let mut lines = vec![format!("{verb} browser tab {}: {}", tab.id, tab.url)];
    lines.push(format!("workspace: {}", tab.workspace_id));
    lines.push(format!("active: {}", if tab.active { "yes" } else { "no" }));
    if tab.preview {
        lines.push("preview: yes".to_owned());
    }
    if let Some(host) = &tab.preview_host {
        lines.push(format!("preview host: {host}"));
    }
    if let Some(target) = &tab.target_url {
        lines.push(format!("target url: {target}"));
    }
    if let Some(title) = &tab.title {
        lines.push(format!("title: {title}"));
    }
    lines
}

fn closed_lines(closed: &BrowserClosed) -> Vec<String> {
    let mut lines = vec![format!(
        "closed browser tab {} (workspace {})",
        closed.tab_id, closed.workspace_id
    )];
    if let Some(active) = &closed.active_tab_id {
        lines.push(format!("active tab: {active}"));
    }
    lines
}

fn list_lines(list: &BrowserList) -> Vec<String> {
    if list.tabs.is_empty() {
        return vec!["(no browser tabs)".to_owned()];
    }
    let rows = list
        .tabs
        .iter()
        .map(|tab| {
            vec![
                tab.id.clone(),
                tab.workspace_id.clone(),
                if tab.active { "yes" } else { "-" }.to_owned(),
                if tab.preview { "yes" } else { "-" }.to_owned(),
                tab.url.clone(),
                tab.title.clone().unwrap_or_else(|| "-".to_owned()),
            ]
        })
        .collect();
    workspace_text::table(
        &["ID", "WORKSPACE", "ACTIVE", "PREVIEW", "URL", "TITLE"],
        rows,
    )
}
