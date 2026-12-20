//! `massorca git commit` and `massorca git commit-message`.

use clap::Args;
use massorca_client::Client;
use massorca_protocol::methods::git::commit::{GitCommitMessageParams, GitCommitParams};

use super::WorkspaceArg;
use crate::error::CliError;
use crate::output::Output;

#[derive(Debug, Args)]
pub struct CommitArgs {
    /// The commit message; required unless `--amend` keeps HEAD's.
    #[arg(short = 'm', long)]
    pub message: Option<String>,
    /// Replace HEAD with a commit that also holds the staged changes.
    #[arg(long)]
    pub amend: bool,
    /// Amend even when HEAD is already on a remote-tracking branch.
    #[arg(long, requires = "amend")]
    pub allow_published: bool,
    #[command(flatten)]
    pub workspace: WorkspaceArg,
}

pub(super) async fn run(client: &Client, args: CommitArgs, output: Output) -> Result<(), CliError> {
    let committed = client
        .git_commit(&GitCommitParams {
            workspace: args.workspace.selector()?,
            message: args.message,
            amend: args.amend,
            allow_published: args.allow_published,
        })
        .await?;
    let short = &committed.id[..committed.id.len().min(12)];
    let line = match &committed.branch {
        Some(branch) => format!("[{branch} {short}] {}", committed.subject),
        None => format!("[detached {short}] {}", committed.subject),
    };
    output.success(&committed, &[line]);
    Ok(())
}

#[derive(Debug, Args)]
pub struct CommitMessageArgs {
    /// The session whose agent writes the message; defaults to the workspace's newest top-level session.
    #[arg(long)]
    pub session: Option<String>,
    #[command(flatten)]
    pub workspace: WorkspaceArg,
}

pub(super) async fn run_message(
    client: &Client,
    args: CommitMessageArgs,
    output: Output,
) -> Result<(), CliError> {
    let generated = client
        .git_commit_message(&GitCommitMessageParams {
            workspace: args.workspace.selector()?,
            session: args.session,
        })
        .await?;
    let line = generated.message.clone();
    output.success(&generated, &[line]);
    Ok(())
}
