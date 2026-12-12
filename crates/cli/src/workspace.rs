//! `massorca workspace create|list|show|current|rm|update|rename|check` (alias `ws`): creating and removing workspaces through the service.

use std::path::Path;

use massorca_protocol::codes;
use massorca_protocol::methods::agents::{AgentListParams, AgentSession};
use massorca_protocol::methods::terminals::Terminal;
use massorca_protocol::methods::workspaces::{
    BaseRefresh, StartupAgentOutcome, Workspace, WorkspaceCreateParams, WorkspaceCurrentParams,
    WorkspaceListParams, WorkspaceRef, WorkspaceRemoveParams, WorkspaceRenameParams,
    WorkspaceRunsStopped, WorkspaceSetParentParams, WorkspaceSetup, WorkspaceStartupAgent,
    WorkspaceUpdateParams,
};
use serde_json::json;

use crate::agent_text;
use crate::args::{WorkspaceCommand, WorkspaceCreateArgs, WorkspaceParentCommand};
use crate::connect::connect;
use crate::cwd_path::PathRules;
use crate::error::{CliError, exit};
use crate::output::Output;
use crate::target::Target;
use crate::terminal;
use crate::workspace_text;

/// Runs one `workspace` subcommand against the service `target` names.
pub async fn execute(
    target: &Target,
    autostart: bool,
    command: WorkspaceCommand,
    output: Output,
) -> Result<(), CliError> {
    let client = connect(target, autostart).await?;
    let paths = PathRules::for_target(target);
    match command {
        WorkspaceCommand::Create(args) => {
            let params = create_params(*args, paths)?;
            let created = client.workspace_create(&params).await?;
            let mut lines = vec![workspace_text::workspace_line(&created, "created")];
            if let Some(BaseRefresh::Failed { reason }) = &created.base_refresh {
                lines.push(format!(
                    "base not refreshed, started from the local copy: {reason}"
                ));
            }
            lines.extend(setup_lines(created.setup.as_ref()));
            lines.extend(startup_agent_lines(created.startup_agent.as_ref()));
            output.success(&created, &lines);
        }
        WorkspaceCommand::List(args) => {
            let list = client
                .workspace_list(&WorkspaceListParams {
                    project: args
                        .project
                        .as_deref()
                        .map(|text| paths.selector(text))
                        .transpose()?,
                    include_archived: args.archived,
                    parent: args
                        .parent
                        .as_deref()
                        .map(|text| paths.selector(text))
                        .transpose()?,
                })
                .await?;
            let mut lines = if list.workspaces.is_empty() {
                vec!["no workspaces".to_owned()]
            } else {
                workspace_text::workspace_table(&list.workspaces)
            };
            lines.extend(
                list.unregistered
                    .iter()
                    .map(workspace_text::unregistered_line),
            );
            output.success(&list, &lines);
        }
        WorkspaceCommand::Archive { workspace } => {
            let archived = client
                .workspace_archive(&WorkspaceRef {
                    workspace: paths.selector(&workspace)?,
                })
                .await?;
            let line = workspace_text::workspace_line(&archived, "archived");
            output.success(&archived, &[line]);
        }
        WorkspaceCommand::Unarchive { workspace } => {
            let unarchived = client
                .workspace_unarchive(&WorkspaceRef {
                    workspace: paths.selector(&workspace)?,
                })
                .await?;
            let line = workspace_text::workspace_line(&unarchived, "unarchived");
            output.success(&unarchived, &[line]);
        }
        WorkspaceCommand::Pin { workspace } => {
            let pinned = client
                .workspace_pin(&WorkspaceRef {
                    workspace: paths.selector(&workspace)?,
                })
                .await?;
            let line = workspace_text::workspace_line(&pinned, "pinned");
            output.success(&pinned, &[line]);
        }
        WorkspaceCommand::Unpin { workspace } => {
            let unpinned = client
                .workspace_unpin(&WorkspaceRef {
                    workspace: paths.selector(&workspace)?,
                })
                .await?;
            let line = workspace_text::workspace_line(&unpinned, "unpinned");
            output.success(&unpinned, &[line]);
        }
        WorkspaceCommand::Parent { command } => match command {
            WorkspaceParentCommand::Set { workspace, parent } => {
                let linked = client
                    .workspace_set_parent(&WorkspaceSetParentParams {
                        workspace: paths.selector(&workspace)?,
                        parent: Some(paths.selector(&parent)?),
                        no_parent: false,
                    })
                    .await?;
                let line = workspace_text::workspace_line(&linked, "linked");
                output.success(&linked, &[line]);
            }
            WorkspaceParentCommand::Clear { workspace } => {
                let cleared = client
                    .workspace_set_parent(&WorkspaceSetParentParams {
                        workspace: paths.selector(&workspace)?,
                        parent: None,
                        no_parent: true,
                    })
                    .await?;
                let line = workspace_text::workspace_line(&cleared, "unlinked");
                output.success(&cleared, &[line]);
            }
        },
        WorkspaceCommand::Show { workspace } => {
            let workspace = paths.selector(&workspace)?;
            let shown: Workspace = client.workspace_show(&WorkspaceRef { workspace }).await?;
            output.success(&shown, &workspace_text::workspace_details(&shown));
        }
        WorkspaceCommand::Current(args) => {
            let path = current_path(args.path.as_deref(), paths)?;
            let found: Workspace = client
                .workspace_current(&WorkspaceCurrentParams { path })
                .await?;
            output.success(&found, &workspace_text::workspace_details(&found));
        }
        WorkspaceCommand::Rm {
            workspace,
            force,
            discard_ignored,
            forget_orphan,
            with_children,
            allow_failed_archive,
        } => {
            let removed = client
                .workspace_remove(&WorkspaceRemoveParams {
                    workspace: paths.selector(&workspace)?,
                    force,
                    discard_ignored,
                    forget_orphan,
                    with_children,
                    allow_failed_archive,
                })
                .await
                .map_err(|error| with_children_hint(CliError::from(error), &workspace))?;
            output.success(&removed, &workspace_text::removal_lines(&removed));
        }
        WorkspaceCommand::Update {
            workspace,
            name,
            comment,
            row_name,
        } => {
            let updated = client
                .workspace_update(&WorkspaceUpdateParams {
                    workspace: paths.selector(&workspace)?,
                    name,
                    comment,
                    row_name,
                })
                .await?;
            let mut lines = vec![workspace_text::workspace_line(&updated, "updated")];
            if let Some(row_name) = &updated.row_name {
                lines.push(format!("row name: {row_name}"));
            }
            output.success(&updated, &lines);
        }
        WorkspaceCommand::Rename {
            workspace,
            new_name,
            from_generated,
            expected_branch,
        } => {
            let renamed = client
                .workspace_rename(&WorkspaceRenameParams {
                    workspace: paths.selector(&workspace)?,
                    name: new_name,
                    from_generated,
                    expected_branch,
                })
                .await?;
            let line = workspace_text::workspace_line(&renamed, "renamed");
            output.success(&renamed, &[line]);
        }
        WorkspaceCommand::Check { workspace } => {
            let check = client
                .workspace_check(&WorkspaceRef {
                    workspace: paths.selector(&workspace)?,
                })
                .await?;
            output.success(&check, &[workspace_text::check_line(&check)]);
        }
        WorkspaceCommand::Sessions(args) => {
            let workspace = paths.selector(&args.workspace)?;
            if args.stop {
                let stopped = client
                    .workspace_stop_runs(&WorkspaceRef {
                        workspace: workspace.clone(),
                    })
                    .await?;
                output.success(&stopped, &stopped_lines(&stopped));
            } else {
                let sessions = client
                    .agent_list_with(&AgentListParams {
                        workspace: Some(workspace.clone()),
                        include_archived: false,
                        include_unlisted: false,
                    })
                    .await?;
                let terminals = client.terminal_list(Some(&workspace)).await?;
                let lines = sessions_lines(&sessions.sessions, &terminals.terminals);
                let listed = json!({
                    "sessions": sessions.sessions,
                    "terminals": terminals.terminals,
                });
                output.success(&listed, &lines);
            }
        }
    }
    Ok(())
}

/// The agent sessions, then the terminals, of one workspace, each as its list command prints them.
fn sessions_lines(sessions: &[AgentSession], terminals: &[Terminal]) -> Vec<String> {
    let mut lines = agent_text::sessions_lines(sessions);
    if terminals.is_empty() {
        lines.push("no terminals".to_owned());
    } else {
        lines.extend(terminal::terminal_table(terminals));
    }
    lines
}

/// What `workspace sessions --stop` asked to stop, one line each, or that nothing was running.
fn stopped_lines(stopped: &WorkspaceRunsStopped) -> Vec<String> {
    if stopped.agents.is_empty() && stopped.terminals.is_empty() {
        return vec!["nothing was running".to_owned()];
    }
    stopped
        .agents
        .iter()
        .map(|id| format!("stopped agent {id}"))
        .chain(
            stopped
                .terminals
                .iter()
                .map(|id| format!("stopped terminal {id}")),
        )
        .collect()
}

/// The protocol params for `workspace create`, with a worktree path made absolute against the working directory.
fn create_params(
    args: WorkspaceCreateArgs,
    paths: PathRules,
) -> Result<WorkspaceCreateParams, CliError> {
    let path = args
        .path
        .as_deref()
        .map(|path| paths.path(path))
        .transpose()?;
    let startup_agent = args.agent.map(|kind| WorkspaceStartupAgent {
        kind,
        prompt: args.prompt,
        chat: args.chat,
        account: args.account,
        model: args.model,
        permission_mode: args.mode,
        effort: args.effort,
        fast: args.fast.then_some(true),
    });
    Ok(WorkspaceCreateParams {
        in_place: args.in_place,
        project: paths.selector(&args.project)?,
        name: args.name.unwrap_or_default(),
        branch: args.branch,
        base: args.base,
        existing_branch: args.existing_branch,
        refresh_base: args.refresh_base,
        path,
        request_id: args.request_id,
        no_setup: args.no_setup,
        unique_name: args.unique,
        name_generated: args.name_generated,
        startup_agent,
    })
}

/// What the create did with its startup agent: the session it started and how to watch it, or why it did not start.
/// The workspace exists either way, so the create still succeeds.
fn startup_agent_lines(outcome: Option<&StartupAgentOutcome>) -> Vec<String> {
    match outcome {
        None => Vec::new(),
        Some(StartupAgentOutcome::Started { session }) => {
            let mut lines = vec![format!(
                "agent started: session {} ({})",
                session.id, session.kind
            )];
            if let Some(terminal) = &session.terminal_id {
                lines.push(format!("watch it: massorca terminal attach {terminal}"));
            }
            lines
        }
        Some(StartupAgentOutcome::NotStarted { code, message }) => {
            vec![format!("agent did not start ({code}): {message}")]
        }
        Some(StartupAgentOutcome::Unknown) => {
            vec!["agent: an outcome this client does not know".to_owned()]
        }
    }
}

/// What the create did with the setup script, and how to watch it run.
fn setup_lines(setup: Option<&WorkspaceSetup>) -> Vec<String> {
    match setup {
        None => Vec::new(),
        Some(WorkspaceSetup::Started { terminal }) => vec![
            format!("setup running in terminal {terminal}"),
            format!("watch it: massorca terminal attach {terminal}"),
        ],
        Some(WorkspaceSetup::Skipped) => vec!["setup skipped (--no-setup)".to_owned()],
        Some(WorkspaceSetup::Untrusted { reason, hash }) => vec![
            format!("setup skipped: {reason}"),
            format!("script hash: {hash}"),
        ],
        Some(WorkspaceSetup::Failed { reason }) => vec![format!("setup not started: {reason}")],
        Some(WorkspaceSetup::Unknown) => {
            vec!["setup: an outcome this client does not know".to_owned()]
        }
    }
}

/// The directory `workspace current` looks up. A remote host cannot see this computer's current directory, so
/// it needs `--path`, sent as typed.
fn current_path(path: Option<&Path>, paths: PathRules) -> Result<String, CliError> {
    match path {
        Some(path) => paths.path(path),
        None if paths.is_remote() => Err(CliError::new(
            "usage.invalid_path",
            "workspace current with --host needs --path; the current directory is on this computer",
            exit::USAGE,
        )),
        None => {
            let current = std::env::current_dir().map_err(|error| {
                CliError::new(
                    "usage.invalid_path",
                    format!("cannot read the current directory: {error}"),
                    exit::USAGE,
                )
            })?;
            paths.path(&current)
        }
    }
}

/// Rewords a `workspace.has_children` refusal for the command line: the service names the protocol field, the CLI
/// names the flag.
fn with_children_hint(mut error: CliError, workspace: &str) -> CliError {
    if error.code != codes::WORKSPACE_HAS_CHILDREN {
        return error;
    }
    let children: Vec<&str> = error
        .data
        .as_deref()
        .and_then(|data| data.get("children"))
        .and_then(|children| children.as_array())
        .map(|children| children.iter().filter_map(|child| child.as_str()).collect())
        .unwrap_or_default();
    let selector = if workspace.chars().any(char::is_whitespace) {
        format!("\"{workspace}\"")
    } else {
        workspace.to_owned()
    };
    error.message = format!(
        "{workspace} has workspaces of delegated children: {}; run `massorca workspace rm {selector} --with-children` to remove them first",
        children.join(", ")
    );
    error
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn refusal() -> CliError {
        CliError {
            data: Some(Box::new(json!({ "children": ["a-1", "a"] }))),
            ..CliError::new(codes::WORKSPACE_HAS_CHILDREN, "service text", exit::ERROR)
        }
    }

    #[test]
    fn the_hint_names_the_children_and_quotes_a_selector_with_spaces() {
        assert_eq!(
            with_children_hint(refusal(), "my ws").message,
            "my ws has workspaces of delegated children: a-1, a; run `massorca workspace rm \"my ws\" --with-children` to remove them first"
        );
        let other = CliError::new(codes::WORKSPACE_DIRTY, "service text", exit::ERROR);
        assert_eq!(with_children_hint(other, "w").message, "service text");
    }
}
