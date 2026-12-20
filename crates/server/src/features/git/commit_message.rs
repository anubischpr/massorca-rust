//! `git.commit_message` (capability `git-commit-message/1`): a commit message for a workspace's changes, written by a
//! one-shot run of the agent kind of the workspace's session. Read-only: it takes no lock and commits nothing.

use std::path::Path;

use massorca_core_agents::commit_text::{CHANGES_BUDGET, COMMIT_MESSAGE_TIMEOUT, RECENT_SUBJECTS};
use massorca_core_agents::oneshot::CommitMessageRequest;
use massorca_core_git::{Git, GitError, LogCursor};
use massorca_protocol::methods::git::ChangeKind;
use massorca_protocol::methods::git::commit::{self, GitCommitMessage, GitCommitMessageParams};
use massorca_protocol::methods::git::diff::DiffTarget;
use massorca_protocol::{ErrorBody, capabilities, codes};

use super::{blocking, git_error, repository};
use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::owner::Owner;
use crate::permission::Permission;
use crate::registry::RegistrationHandle;

/// The most files the change summary lists.
const LISTED_FILES: usize = 200;
/// The most files whose patch the change text quotes.
const PATCHED_FILES: usize = 40;

pub(super) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    Ok(vec![
        registries
            .capabilities
            .register(capabilities::GIT_COMMIT_MESSAGE, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            commit::COMMIT_MESSAGE,
            capabilities::GIT_COMMIT_MESSAGE,
            Permission::Workspace,
            handle,
        )?,
    ])
}

async fn handle(
    ctx: RequestCtx,
    params: GitCommitMessageParams,
) -> Result<GitCommitMessage, ErrorBody> {
    let repository = repository(&ctx, params.workspace).await?;
    let workspace_id = repository.workspace_id.clone();
    let (changes, recent_subjects) =
        blocking(move || changes_of(&repository.git, &repository.dir).map_err(git_error)).await?;
    if changes.trim().is_empty() {
        return Err(ErrorBody::new(
            codes::GIT_NOTHING_TO_COMMIT,
            "there are no changes to describe",
        ));
    }
    let agents = ctx.state.agents.clone();
    let session = params.session;
    blocking(move || {
        let (kind, model) = writer_of(&agents, &workspace_id, session.as_deref())?;
        let request = CommitMessageRequest {
            kind,
            account: None,
            model,
            changes,
            recent_subjects,
        };
        agents
            .generate_commit_message(request, COMMIT_MESSAGE_TIMEOUT)
            .map(|generated| GitCommitMessage {
                message: generated.message,
                kind: generated.kind,
            })
            .map_err(ErrorBody::from)
    })
    .await
}

/// The kind and model of the session that writes the message: the one named, which must belong to the workspace, else
/// the workspace's newest top-level session. Neither when the workspace has none.
fn writer_of(
    agents: &massorca_core_agents::sessions::Agents,
    workspace_id: &str,
    session: Option<&str>,
) -> Result<(Option<String>, Option<String>), ErrorBody> {
    if let Some(selector) = session {
        let session = agents.show(selector).map_err(ErrorBody::from)?;
        if session.workspace_id != workspace_id {
            return Err(ErrorBody::new(
                codes::REQUEST_INVALID_PARAMS,
                format!("session `{selector}` does not belong to the workspace"),
            ));
        }
        return Ok((Some(session.kind), session.meta.model));
    }
    let sessions = agents.list(Some(workspace_id)).map_err(ErrorBody::from)?;
    Ok(sessions
        .into_iter()
        .find(|session| {
            session.parent_id.is_none()
                && !session.unlisted
                && !session.archived
                && session.side_question_of.is_none()
        })
        .map_or((None, None), |session| {
            (Some(session.kind), session.meta.model)
        }))
}

/// The change text a message is written from, with the recent commit subjects. The staged changes when there are any,
/// else every uncommitted change with the untracked files named. Each file's line counts come first, then the patches
/// until [`CHANGES_BUDGET`] is spent.
fn changes_of(git: &Git, dir: &Path) -> Result<(String, Vec<String>), GitError> {
    let status = git.status(dir, LISTED_FILES)?;
    let target = if status.totals.staged > 0 {
        DiffTarget::Staged
    } else {
        DiffTarget::Head
    };
    let diff = if status.branch.oid.is_some() || matches!(target, DiffTarget::Staged) {
        Some(git.diff(dir, &target, LISTED_FILES)?)
    } else {
        None
    };
    let mut text = String::new();
    if let Some(diff) = &diff {
        for file in &diff.files {
            let path = match &file.original_path {
                Some(original) => format!("{original} -> {}", file.path),
                None => file.path.clone(),
            };
            text.push_str(&format!(
                "{} {path} (+{} -{})\n",
                change_word(file.change),
                file.lines.added,
                file.lines.removed
            ));
        }
        if diff.truncated {
            text.push_str(&format!("and more: {} files in all\n", diff.totals.files));
        }
    }
    if matches!(target, DiffTarget::Head) {
        for entry in status.entries.iter().filter(|entry| entry.untracked) {
            text.push_str(&format!("new file {}\n", entry.path));
        }
    }
    if let Some(diff) = &diff {
        for file in diff.files.iter().take(PATCHED_FILES) {
            let room = CHANGES_BUDGET.saturating_sub(text.len());
            if room < 256 {
                break;
            }
            let patch = git.diff_file(
                dir,
                &target,
                &file.path,
                file.original_path.as_deref(),
                room,
            )?;
            if let Some(patch) = patch.patch.filter(|patch| !patch.trim().is_empty()) {
                text.push('\n');
                text.push_str(&patch);
            }
        }
    }
    let recent_subjects = match &status.branch.oid {
        Some(head) => {
            let cursor = LogCursor {
                start: head.clone(),
                skip: 0,
            };
            git.log(dir, &cursor, RECENT_SUBJECTS)
                .map(|log| {
                    log.commits
                        .into_iter()
                        .map(|commit| commit.subject)
                        .collect()
                })
                .unwrap_or_default()
        }
        None => Vec::new(),
    };
    Ok((text, recent_subjects))
}

fn change_word(change: ChangeKind) -> &'static str {
    match change {
        ChangeKind::Added => "added",
        ChangeKind::Modified => "modified",
        ChangeKind::Deleted => "deleted",
        ChangeKind::Renamed => "renamed",
        ChangeKind::Copied => "copied",
        ChangeKind::TypeChanged => "type changed",
        ChangeKind::Unknown => "changed",
    }
}
