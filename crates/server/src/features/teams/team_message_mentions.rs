//! Group mention parsing and expansion for `team.message_send` (AUTO-18, decisions 0129 and 0257).
//!
//! Group addresses (`@all`, `@idle`, `@<provider>`, `@worktree[:<name|id>]`) expand exclusively over the sender
//! task's live, unsettled delegated children in deterministic delegation order (`created_at, id`), deduplicated by
//! recipient task id.

use std::collections::HashSet;

use massorca_core_store::{Store, TaskRow, WorkspaceKind, WorkspaceRow};
use massorca_protocol::ErrorBody;
use massorca_protocol::methods::agents::ActivityState;

use crate::features::teams::task_state::{self, Session};
use crate::features::teams::{invalid, non_blank, store_error};

use super::{no_edge, recipient};

/// One parsed target in `TeamMessageSendParams::to`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TargetToken {
    /// `parent` or a single task id.
    Direct(String),
    /// `@all`: all live, unsettled delegated children of the sender.
    All,
    /// `@idle`: live, unsettled delegated children currently idle or between turns.
    Idle,
    /// `@<provider>`: live, unsettled delegated children running that agent kind.
    Provider(String),
    /// `@worktree` (sender's own worktree) or `@worktree:<selector>` (id, name, or branch).
    Worktree(Option<String>),
}

impl TargetToken {
    fn is_group(&self) -> bool {
        !matches!(self, Self::Direct(_))
    }
}

/// Parses `raw` into one direct target or a list of direct/group targets.
pub(super) fn parse_targets(raw: &str) -> Result<Vec<TargetToken>, ErrorBody> {
    let trimmed = non_blank(raw, "the recipient")?;
    if !trimmed.contains(',') && !trimmed.starts_with('@') {
        return Ok(vec![TargetToken::Direct(trimmed)]);
    }
    let mut tokens = Vec::new();
    for part in trimmed.split(',') {
        let token = part.trim();
        if token.is_empty() {
            return Err(invalid("recipient list contains an empty target"));
        }
        if let Some(after_at) = token.strip_prefix('@') {
            tokens.push(parse_group_token(token, after_at)?);
        } else {
            tokens.push(TargetToken::Direct(token.to_owned()));
        }
    }
    Ok(tokens)
}

fn parse_group_token(written: &str, after_at: &str) -> Result<TargetToken, ErrorBody> {
    if after_at.is_empty() || after_at.chars().any(char::is_whitespace) {
        return Err(invalid(format!(
            "invalid group mention {written}; use @all, @idle, @<provider>, or @worktree:<name>"
        )));
    }
    if after_at.eq_ignore_ascii_case("all") {
        return Ok(TargetToken::All);
    }
    if after_at.eq_ignore_ascii_case("idle") {
        return Ok(TargetToken::Idle);
    }
    if after_at.eq_ignore_ascii_case("worktree") {
        return Ok(TargetToken::Worktree(None));
    }
    if let Some(selector) = strip_prefix_ignore_case(after_at, "worktree:") {
        let selector = selector.trim();
        if selector.is_empty() {
            return Err(invalid(
                "@worktree: must name a worktree id, name, or branch",
            ));
        }
        return Ok(TargetToken::Worktree(Some(selector.to_owned())));
    }
    if after_at.contains(':') {
        return Err(invalid(format!(
            "unknown group mention {written}; use @all, @idle, @<provider>, or @worktree:<name>"
        )));
    }
    Ok(TargetToken::Provider(after_at.to_owned()))
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

struct Candidate {
    task: TaskRow,
    session: Session,
    provider: Option<String>,
    workspace: Option<WorkspaceRow>,
}

/// Resolves group mentions and multi-target lists into deduplicated `(recipient, upward)` pairs.
pub(super) fn resolve_group_or_multi(
    store: &Store,
    sender: &TaskRow,
    tokens: &[TargetToken],
    raw: &str,
    session_of: &dyn Fn(&TaskRow) -> Result<Session, ErrorBody>,
) -> Result<Vec<(TaskRow, bool)>, ErrorBody> {
    let has_groups = tokens.iter().any(TargetToken::is_group);
    let sender_worktree = if tokens.contains(&TargetToken::Worktree(None)) {
        let sender_session = session_of(sender)?;
        Some(
            sender_worktree_id(store, sender, &sender_session)?.ok_or_else(|| {
                invalid(
                    "@worktree needs a worktree name or id (@worktree:<name>) when the sender is not in a worktree",
                )
            })?,
        )
    } else {
        None
    };

    let candidates = if has_groups {
        load_candidates(store, sender, session_of)?
    } else {
        Vec::new()
    };

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut groups_expanded = false;

    for token in tokens {
        match token {
            TargetToken::Direct(to) => {
                let (row, upward) = recipient(store, sender, to)?;
                if seen.insert(row.id.clone()) {
                    out.push((row, upward));
                }
            }
            _ if !groups_expanded => {
                groups_expanded = true;
                for candidate in &candidates {
                    if matches_any_group(tokens, candidate, sender_worktree.as_deref())
                        && seen.insert(candidate.task.id.clone())
                    {
                        out.push((candidate.task.clone(), false));
                    }
                }
            }
            _ => {}
        }
    }

    if out.is_empty() {
        return Err(no_edge(&format!(
            "no live delegated child matches {}",
            raw.trim()
        )));
    }
    Ok(out)
}

fn load_candidates(
    store: &Store,
    sender: &TaskRow,
    session_of: &dyn Fn(&TaskRow) -> Result<Session, ErrorBody>,
) -> Result<Vec<Candidate>, ErrorBody> {
    let child_ids = store
        .task_delegation_children(&sender.id)
        .map_err(store_error)?;
    let mut candidates = Vec::new();
    for id in child_ids {
        let Some(task) = store.get_task(&id).map_err(store_error)? else {
            continue;
        };
        if task.outcome.is_some() {
            continue;
        }
        let session = session_of(&task)?;
        if !task_state::is_running(&session) {
            continue;
        }
        let provider = provider_of(store, &task, &session)?;
        let workspace = workspace_of(store, &task, &session)?;
        candidates.push(Candidate {
            task,
            session,
            provider,
            workspace,
        });
    }
    Ok(candidates)
}

fn matches_any_group(
    tokens: &[TargetToken],
    candidate: &Candidate,
    sender_worktree: Option<&str>,
) -> bool {
    tokens.iter().any(|token| match token {
        TargetToken::Direct(_) => false,
        TargetToken::All => true,
        TargetToken::Idle => is_idle(&candidate.session),
        TargetToken::Provider(kind) => candidate
            .provider
            .as_deref()
            .is_some_and(|provider| provider.eq_ignore_ascii_case(kind)),
        TargetToken::Worktree(Some(selector)) => worktree_matches(candidate, selector),
        TargetToken::Worktree(None) => {
            sender_worktree.is_some_and(|ws_id| worktree_matches(candidate, ws_id))
        }
    })
}

fn is_idle(session: &Session) -> bool {
    matches!(
        session,
        Session::Known(known)
            if task_state::is_running(session)
                && known
                    .activity
                    .as_ref()
                    .is_some_and(|activity| matches!(activity.state, ActivityState::Idle | ActivityState::Done))
    )
}

fn provider_of(
    store: &Store,
    task: &TaskRow,
    session: &Session,
) -> Result<Option<String>, ErrorBody> {
    if let Some(bot_id) = task.bot_id.as_deref()
        && let Some(bot) = store.get_bot(bot_id).map_err(store_error)?
    {
        return Ok(Some(bot.kind));
    }
    if let Session::Known(known) = session
        && !known.kind.is_empty()
    {
        return Ok(Some(known.kind.clone()));
    }
    Ok(None)
}

fn task_workspace_id<'a>(task: &'a TaskRow, session: &'a Session) -> Option<&'a str> {
    task.workspace_id.as_deref().or(match session {
        Session::Known(known) if !known.workspace_id.is_empty() => {
            Some(known.workspace_id.as_str())
        }
        _ => None,
    })
}

fn workspace_of(
    store: &Store,
    task: &TaskRow,
    session: &Session,
) -> Result<Option<WorkspaceRow>, ErrorBody> {
    let Some(ws_id) = task_workspace_id(task, session) else {
        return Ok(None);
    };
    store.get_workspace(ws_id).map_err(store_error)
}

fn worktree_matches(candidate: &Candidate, selector: &str) -> bool {
    if let Some(ws) = candidate.workspace.as_ref() {
        if ws.kind != WorkspaceKind::Worktree {
            return false;
        }
        return ws.id == selector
            || ws.name.eq_ignore_ascii_case(selector)
            || ws.branch.as_deref() == Some(selector)
            || candidate.task.branch.as_deref() == Some(selector);
    }
    let matches_ws_id = task_workspace_id(&candidate.task, &candidate.session) == Some(selector);
    let matches_branch = candidate.task.branch.as_deref() == Some(selector);
    matches_ws_id || matches_branch
}

fn sender_worktree_id(
    store: &Store,
    sender: &TaskRow,
    session: &Session,
) -> Result<Option<String>, ErrorBody> {
    let Some(ws_id) = task_workspace_id(sender, session) else {
        return Ok(None);
    };
    if let Some(ws) = store.get_workspace(ws_id).map_err(store_error)? {
        return Ok((ws.kind == WorkspaceKind::Worktree).then_some(ws.id));
    }
    if sender.workspace_id.is_some() || sender.branch.is_some() {
        return Ok(Some(ws_id.to_owned()));
    }
    Ok(None)
}
