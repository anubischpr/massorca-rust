//! What the Sidebar shows for the agent sessions the service reported: each session's status, read from
//! its run and from the activity its agent reported last, and where it is listed. A child sits under its
//! parent run, wherever it runs (A83). Plain functions over the store, so tests call them without GPUI
//! (decision 0028).

use std::collections::{BTreeMap, HashMap, HashSet};

use massorca_protocol::codes;
use massorca_protocol::methods::agents::{ActivityState, AgentKind, AgentSession, Outcome};
use massorca_protocol::methods::chat as wire;
use massorca_protocol::methods::orchestration::{DispatchStatus, GateStatus, RunPhase};
use massorca_protocol::methods::terminals::TerminalState;
use massorca_protocol::methods::workspace_swarm::{
    WorkspaceSwarmSnapshot, WorkspaceSwarmTask, WorkspaceSwarmTaskStatus,
};
use massorca_protocol::methods::workspaces::Workspace;
use massorca_ui::components::task_list::{TaskItem, TaskListData, TaskStatus};

use super::agent_models::declared_models;
use super::chat_transcript::ChatTranscript;
use super::shell::{Agent, AgentState, SessionRow};
use crate::service::{Refusal, StoreState, TeamworkSnapshot};

/// The title of a session the service has no title for and whose workspace is not known.
const UNTITLED: &str = "Untitled session";
/// Where a child runs when it shares its parent's worktree.
const CURRENT_WORKTREE: &str = "Current worktree";
/// Where a child runs in its own worktree whose branch is not known.
const OWN_WORKTREE: &str = "Own worktree";

/// The sessions of each workspace as rows, oldest first. A top session is listed under its own workspace; a
/// child hangs under its parent's row. A session whose parent is not listed is a top session of its own
/// workspace, and sessions that name each other as parents hang from nothing, so they are not listed.
pub fn sessions_by_workspace(state: &StoreState) -> BTreeMap<String, Vec<SessionRow>> {
    let mut by_workspace: BTreeMap<String, Vec<SessionRow>> = BTreeMap::new();
    for row in top_session_rows(state, |_| true) {
        by_workspace
            .entry(row.workspace_id.clone())
            .or_default()
            .push(row);
    }
    by_workspace
}

/// The top sessions of the workspaces `keep` accepts, oldest first, each with its children below it (A97).
/// Sessions are listed by launch time, so a row never jumps while its agent works.
pub fn top_session_rows(state: &StoreState, keep: impl Fn(&str) -> bool) -> Vec<SessionRow> {
    let kinds = state.listed_kinds();
    rows_of(
        &state.agents,
        Listed {
            workspaces: &state.workspaces,
            seen_offered: state.agent_seen,
            kinds: &kinds,
            workspace_swarms: Some(&state.workspace_swarms),
            teamwork_runs: Some(&state.teamwork_runs),
            chat: Some(&state.chat),
        },
        keep,
    )
}

/// The sessions a paired host reported as rows: the same tree as This PC's, with no unread dots (the host's
/// seen state is not read over a check) and each session's workspace from the host's own list.
pub fn host_session_rows(sessions: &[AgentSession], workspaces: &[Workspace]) -> Vec<SessionRow> {
    rows_of(
        sessions,
        Listed {
            workspaces,
            seen_offered: false,
            kinds: &[],
            workspace_swarms: None,
            teamwork_runs: None,
            chat: None,
        },
        |_| true,
    )
}

/// The sessions the rows are built from, and the workspaces they run in.
#[derive(Clone, Copy)]
struct Listed<'a> {
    workspaces: &'a [Workspace],
    seen_offered: bool,
    /// The agent kinds the store lists, with their models, for the names and model labels a row shows.
    kinds: &'a [AgentKind],
    workspace_swarms: Option<&'a BTreeMap<String, WorkspaceSwarmSnapshot>>,
    teamwork_runs: Option<&'a BTreeMap<String, TeamworkSnapshot>>,
    chat: Option<&'a BTreeMap<String, ChatTranscript>>,
}

impl Listed<'_> {
    fn workspace(&self, id: &str) -> Option<&Workspace> {
        self.workspaces.iter().find(|workspace| workspace.id == id)
    }
}

pub(crate) fn is_teamwork_dispatch_session(
    teamwork_runs: Option<&BTreeMap<String, TeamworkSnapshot>>,
    session_id: &str,
) -> bool {
    teamwork_runs.is_some_and(|runs| {
        runs.values().any(|snapshot| {
            snapshot
                .dispatches
                .iter()
                .any(|d| d.session_id.as_deref() == Some(session_id))
        })
    })
}

fn rows_of(
    sessions: &[AgentSession],
    listed: Listed<'_>,
    keep: impl Fn(&str) -> bool,
) -> Vec<SessionRow> {
    let mut ordered: Vec<&AgentSession> = sessions
        .iter()
        .filter(|session| {
            !session.unlisted && !is_teamwork_dispatch_session(listed.teamwork_runs, &session.id)
        })
        .collect();
    ordered.sort_by_key(|session| session.created_at_ms);
    let known: HashSet<&str> = ordered.iter().map(|s| s.id.as_str()).collect();
    let mut children: HashMap<&str, Vec<&AgentSession>> = HashMap::new();
    let mut tops: Vec<&AgentSession> = Vec::new();
    for session in ordered {
        match session.parent_id.as_deref() {
            Some(parent) if known.contains(parent) => {
                children.entry(parent).or_default().push(session);
            }
            _ => tops.push(session),
        }
    }
    tops.into_iter()
        .filter(|session| keep(&session.workspace_id))
        .map(|session| session_row(session, None, &children, listed))
        .collect()
}

/// A session as a row, with its place when `parent` is given and its children below it, oldest first. Each
/// session hangs from exactly one parent, so the recursion ends at the top sessions' descendants.
fn session_row(
    session: &AgentSession,
    parent: Option<&AgentSession>,
    children: &HashMap<&str, Vec<&AgentSession>>,
    listed: Listed<'_>,
) -> SessionRow {
    let teamwork = listed.teamwork_runs.and_then(|runs| {
        runs.values()
            .filter(|snapshot| {
                snapshot.run.origin_session_id.as_deref() == Some(session.id.as_str())
            })
            .max_by_key(|snapshot| (snapshot.run.created_at_ms, &snapshot.run.id))
    });
    let swarm = listed
        .workspace_swarms
        .and_then(|swarms| swarms.get(&session.id));
    let chat_items = listed
        .chat
        .and_then(|chats| chats.get(&session.id))
        .map(ChatTranscript::items);
    let status = session_state_with_context(
        session,
        SessionStateContext {
            teamwork,
            chat_items,
            swarm,
            question_sending: false,
        },
    );
    let workspace = listed.workspace(&session.workspace_id);
    SessionRow {
        id: session.id.clone(),
        title: title_of(session, workspace),
        archived: session.archived,
        last_activity_ms: session.activity.as_ref().map(|activity| activity.at_ms),
        agent_name: agent_name(session, listed.kinds),
        model_label: model_label(session, listed.kinds),
        preview: session.meta.preview.clone(),
        agent: agent_of_kind(&session.kind),
        state: status,
        workspace_id: session.workspace_id.clone(),
        terminal_id: session.terminal_id.clone(),
        branch: workspace.and_then(|workspace| workspace.branch.clone()),
        path: workspace.map(|workspace| workspace.path.clone()),
        place: parent.map(|parent| place_of(session, parent, listed)),
        own_worktree: parent.is_some_and(|parent| parent.workspace_id != session.workspace_id),
        // Only a finished child under a parent it can merge into, and only until it is brought back.
        can_bring_back: parent.is_some()
            && session.brought_back_at_ms.is_none()
            && matches!(status, AgentState::Done | AgentState::Error),
        unread: is_unread(session, listed.seen_offered),
        children: children
            .get(session.id.as_str())
            .into_iter()
            .flatten()
            .map(|child| session_row(child, Some(session), children, listed))
            .collect(),
    }
}

/// Whether a session is unread: the service offers seen state (`agent-seen/1`) and the agent's latest `waiting` or
/// `done` has no `seen_at_ms`. The service clears `seen_at_ms` when a newer activity arrives, so a fresh report is
/// unread again. Without the capability nothing is unread.
pub fn is_unread(session: &AgentSession, seen_offered: bool) -> bool {
    seen_offered
        && session.activity.as_ref().is_some_and(|activity| {
            matches!(activity.state, ActivityState::Waiting | ActivityState::Done)
                && activity.seen_at_ms.is_none()
        })
}

/// The name an agent has when no kind lists it; empty for `Agent::Unknown`.
pub fn built_in_agent_name(agent: &Agent) -> &'static str {
    match agent {
        Agent::Claude => "Claude",
        Agent::Codex => "Codex",
        Agent::Antigravity => "Antigravity",
        Agent::GentleShell => "Gentle Shell",
        Agent::Gemini => "Gemini",
        Agent::OpenCode => "OpenCode",
        Agent::Cursor => "Cursor",
        Agent::Unknown => "",
    }
}

/// The agent's name as its kind lists it ("Claude"); a kind the store does not list is named by its built-in name, and
/// an unknown kind by its id.
fn agent_name(session: &AgentSession, kinds: &[AgentKind]) -> String {
    if let Some(kind) = kinds.iter().find(|kind| kind.id == session.kind) {
        return kind.name.clone();
    }
    match agent_of_kind(&session.kind) {
        Agent::Unknown => session.kind.clone(),
        agent => built_in_agent_name(&agent).to_owned(),
    }
}

/// The label of the model the session ran, as its kind's picker lists it; the id the service sent when the kind does
/// not list it, and None when the service sent none.
fn model_label(session: &AgentSession, kinds: &[AgentKind]) -> Option<String> {
    let model = session.meta.model.as_deref()?;
    let listed = kinds
        .iter()
        .find(|kind| kind.id == session.kind)
        .and_then(|kind| {
            declared_models(kind)
                .into_iter()
                .find(|declared| declared.id == model)
                .map(|declared| declared.label)
        });
    Some(listed.unwrap_or_else(|| model.to_owned()))
}

/// The title a row shows: the service's, else the branch of its worktree, else the folder's name (A97).
fn title_of(session: &AgentSession, workspace: Option<&Workspace>) -> String {
    session
        .title
        .clone()
        .or_else(|| workspace.map(workspace_title))
        .unwrap_or_else(|| UNTITLED.to_owned())
}

/// A workspace's name in a row until its agent sets a title: its branch, or the folder's name for a plain folder (A97).
pub fn workspace_title(workspace: &Workspace) -> String {
    workspace
        .branch
        .clone()
        .unwrap_or_else(|| workspace.name.clone())
}

/// Where a child runs: its parent's worktree, or its own worktree by the branch it is on (DelegationTree).
fn place_of(child: &AgentSession, parent: &AgentSession, listed: Listed<'_>) -> String {
    if child.workspace_id == parent.workspace_id {
        return CURRENT_WORKTREE.to_owned();
    }
    listed
        .workspace(&child.workspace_id)
        .and_then(|workspace| workspace.branch.clone())
        .unwrap_or_else(|| OWN_WORKTREE.to_owned())
}

/// Context for resolving a session's effective [`AgentState`] consistently across the session
/// view, sidebar, status bar, and close confirmation.
#[derive(Clone, Copy, Debug, Default)]
pub struct SessionStateContext<'a> {
    pub teamwork: Option<&'a TeamworkSnapshot>,
    pub chat_items: Option<&'a [wire::ChatItem]>,
    pub swarm: Option<&'a WorkspaceSwarmSnapshot>,
    pub question_sending: bool,
}

/// Returns `true` when `snapshot` has at least one starting or running dispatch.
pub fn teamwork_has_active_dispatches(snapshot: &TeamworkSnapshot) -> bool {
    snapshot.dispatches.iter().any(|dispatch| {
        matches!(
            dispatch.status,
            DispatchStatus::Starting | DispatchStatus::Running
        )
    })
}

/// Returns `true` when `snapshot` has a resolved Teamwork gate and no remaining pending gates.
fn teamwork_has_resolved_gate_only(snapshot: &TeamworkSnapshot) -> bool {
    snapshot.pending_gates_count() == 0
        && snapshot
            .gates
            .iter()
            .any(|gate| gate.status != GateStatus::Pending)
}

/// Resolves a session's effective [`AgentState`] using its newest Teamwork Run (if any), chat
/// transcript, Workspace Swarm checklist, and in-flight question submission state.
pub fn session_state_with_context(
    session: &AgentSession,
    ctx: SessionStateContext<'_>,
) -> AgentState {
    if matches!(
        session.execution.state,
        TerminalState::Unverifiable | TerminalState::Unknown
    ) {
        return AgentState::Unreachable;
    }

    if let Some(snapshot) = ctx.teamwork {
        let phase = snapshot.run.phase.unwrap_or_default();
        if snapshot.pending_gates_count() > 0 || phase == RunPhase::AwaitingPlanApproval {
            return AgentState::Waiting;
        }
        if matches!(phase, RunPhase::Planning | RunPhase::Running)
            || teamwork_has_active_dispatches(snapshot)
        {
            return AgentState::Running;
        }
        if phase == RunPhase::Completed {
            return match session.execution.state {
                TerminalState::Live => match session
                    .activity
                    .as_ref()
                    .map(|activity| (activity.state, activity.outcome))
                {
                    Some((ActivityState::Working, _)) => AgentState::Running,
                    Some((ActivityState::Waiting, _)) => AgentState::Waiting,
                    Some((ActivityState::Done, outcome)) => done_state(outcome),
                    Some((ActivityState::Idle | ActivityState::Unknown, _)) | None => {
                        AgentState::Idle
                    }
                },
                TerminalState::Exited => match session
                    .activity
                    .as_ref()
                    .map(|activity| (activity.state, activity.outcome))
                {
                    Some((ActivityState::Done, outcome)) => done_state(outcome),
                    _ => AgentState::Done,
                },
                TerminalState::Unverifiable | TerminalState::Unknown => AgentState::Unreachable,
            };
        }
    }

    let mut status = match session.execution.state {
        TerminalState::Live => {
            let activity = session.activity.as_ref();
            match activity.map(|activity| (activity.state, activity.outcome)) {
                Some((ActivityState::Working, _)) => AgentState::Running,
                Some((ActivityState::Waiting, _)) => AgentState::Waiting,
                Some((ActivityState::Done, outcome)) => {
                    if outcome != Some(Outcome::Failure)
                        && (has_pending_question_in_context(
                            session.result.as_deref(),
                            ctx.chat_items,
                            ctx.teamwork,
                            ctx.question_sending,
                        ) || has_incomplete_checklist(session.result.as_deref()))
                    {
                        AgentState::Waiting
                    } else {
                        done_state(outcome)
                    }
                }
                Some((ActivityState::Idle | ActivityState::Unknown, _)) | None => AgentState::Idle,
            }
        }
        TerminalState::Exited => ended_state(session),
        TerminalState::Unverifiable | TerminalState::Unknown => AgentState::Unreachable,
    };

    if status == AgentState::Done && (ctx.swarm.is_some() || ctx.chat_items.is_some()) {
        let items = ctx.chat_items.unwrap_or(&[]);
        if resolve_session_checklist(ctx.swarm, items)
            .is_some_and(|list| checklist_has_incomplete(&list))
        {
            status = AgentState::Waiting;
        }
    }

    status
}

/// Resolves `session`'s effective [`AgentState`] from `StoreState`, incorporating any active or
/// completed Teamwork Run, chat transcript answers, and session checklists.
pub fn resolved_session_state(state: &StoreState, session: &AgentSession) -> AgentState {
    session_state_with_context(
        session,
        SessionStateContext {
            teamwork: state.newest_teamwork_for_session(&session.id),
            chat_items: state.chat.get(&session.id).map(ChatTranscript::items),
            swarm: state.workspace_swarms.get(&session.id),
            question_sending: false,
        },
    )
}

/// The status a session shows: how its run stands, and what its agent reported last (DelegationTree).
pub fn session_state(session: &AgentSession) -> AgentState {
    session_state_with_context(session, SessionStateContext::default())
}

fn is_internal_user_prompt_text(text: &str) -> bool {
    text.starts_with("MassOrca: child session ")
        || text.starts_with("[Swarm ")
        || text.starts_with("[Teamwork ")
        || text.starts_with("[MassOrca ")
}

/// Returns `true` when the latest assistant message in `chat_items` (or `result` when no chat
/// transcript is loaded) contains an unanswered `massorca-question` block, accounting for
/// subsequent `UserMessage` items, resolved Teamwork gates, and in-flight `question_sending`.
pub fn has_pending_question_in_context(
    result: Option<&str>,
    chat_items: Option<&[wire::ChatItem]>,
    teamwork: Option<&TeamworkSnapshot>,
    question_sending: bool,
) -> bool {
    if question_sending {
        return false;
    }
    if let Some(items) = chat_items
        && !items.is_empty()
    {
        for item in items.iter().rev() {
            match &item.body {
                wire::ChatItemBody::UserMessage { text, .. } => {
                    if !is_internal_user_prompt_text(text) {
                        return false;
                    }
                }
                wire::ChatItemBody::AssistantMessage { text, .. } => {
                    if !has_pending_question(Some(text)) {
                        return false;
                    }
                    if teamwork.is_some_and(teamwork_has_resolved_gate_only) {
                        return false;
                    }
                    return true;
                }
                _ => {}
            }
        }
        return false;
    }
    if !has_pending_question(result) {
        return false;
    }
    if teamwork.is_some_and(teamwork_has_resolved_gate_only) {
        return false;
    }
    true
}

/// Whether a live session is actively executing a turn or blocked on a mid-turn backend approval,
/// as opposed to resting after a completed turn (even when that turn asked a `massorca-question`).
pub fn session_turn_busy(session: &AgentSession) -> bool {
    session.execution.state == TerminalState::Live
        && session.activity.as_ref().is_some_and(|activity| {
            matches!(
                activity.state,
                ActivityState::Working | ActivityState::Waiting
            )
        })
}

/// Detects an interactive `massorca-question` fenced block in the latest turn result while ignoring
/// examples nested inside outer markdown/code fences.
fn has_pending_question(result: Option<&str>) -> bool {
    let Some(text) = result else {
        return false;
    };
    let mut open_fence_len: Option<usize> = None;
    let mut has_question_content = false;
    let mut outer_fence: Option<(u8, usize)> = None;

    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if let Some(fence_len) = open_fence_len {
            let closing_ticks = trimmed.bytes().take_while(|&b| b == b'`').count();
            if closing_ticks >= fence_len && trimmed[closing_ticks..].trim().is_empty() {
                if has_question_content {
                    return true;
                }
                open_fence_len = None;
                has_question_content = false;
                continue;
            }
            if is_question_content_line(trimmed) {
                has_question_content = true;
            }
            continue;
        }

        if let Some((fence_char, fence_len)) = outer_fence {
            let closing = trimmed.bytes().take_while(|&b| b == fence_char).count();
            if closing >= fence_len && trimmed[closing..].trim().is_empty() {
                outer_fence = None;
            }
            continue;
        }

        let ticks = trimmed.bytes().take_while(|&b| b == b'`').count();
        if ticks >= 3 {
            let info = trimmed[ticks..].trim();
            let first_token = info.split_whitespace().next().unwrap_or_default();
            if first_token.eq_ignore_ascii_case("massorca-question") {
                open_fence_len = Some(ticks);
                has_question_content = false;
                continue;
            }
            if !info.contains('`') {
                outer_fence = Some((b'`', ticks));
            }
            continue;
        }

        let tildes = trimmed.bytes().take_while(|&b| b == b'~').count();
        if tildes >= 3 {
            outer_fence = Some((b'~', tildes));
        }
    }

    open_fence_len.is_some() && has_question_content
}

fn is_question_content_line(trimmed: &str) -> bool {
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("question:")
        || lower.starts_with("pregunta:")
        || trimmed.starts_with("- ")
        || trimmed.starts_with("* ")
    {
        return true;
    }
    if let Some((prefix, rest)) = trimmed.split_once(". ")
        && !prefix.is_empty()
        && !rest.trim().is_empty()
        && prefix.chars().all(|ch| ch.is_ascii_alphanumeric())
    {
        return true;
    }
    !lower.starts_with("context:")
        && !lower.starts_with("contexto:")
        && !lower.starts_with("multi:")
        && !lower.starts_with("multiple:")
        && !lower.starts_with("options:")
        && !lower.starts_with("opciones:")
}

/// Returns `true` when `list` contains at least one task that is not `Completed`.
pub fn checklist_has_incomplete(list: &TaskListData) -> bool {
    !list.tasks.is_empty()
        && list
            .tasks
            .iter()
            .any(|task| task.status != TaskStatus::Completed)
}

/// Returns `true` when the latest `massorca-checklist` fenced block in `result` contains unchecked items.
pub fn has_incomplete_checklist(result: Option<&str>) -> bool {
    result
        .and_then(latest_massorca_checklist)
        .is_some_and(|list| checklist_has_incomplete(&list))
}

/// Parses the body of a `massorca-checklist` fenced block into [`TaskListData`].
pub fn parse_massorca_checklist_body(body: &str) -> Option<TaskListData> {
    let mut tasks = Vec::new();
    for raw_line in body.lines() {
        let trimmed = raw_line.trim();
        if let Some((status, text)) = parse_checklist_checkbox_line(trimmed) {
            let clean_text = strip_checklist_explicit_id(text);
            tasks.push(TaskItem::new(clean_text, status));
        }
    }
    (!tasks.is_empty()).then(|| TaskListData::new(tasks))
}

/// Extracts the latest valid `massorca-checklist` fenced block from `markdown`, ignoring nested examples.
pub fn latest_massorca_checklist(markdown: &str) -> Option<TaskListData> {
    let mut latest: Option<TaskListData> = None;
    let mut open_fence_len: Option<usize> = None;
    let mut outer_fence: Option<(u8, usize)> = None;
    let mut body_lines: Vec<&str> = Vec::new();

    for raw_line in markdown.lines() {
        let trimmed = raw_line.trim();
        if let Some(fence_len) = open_fence_len {
            let closing_ticks = trimmed.bytes().take_while(|&b| b == b'`').count();
            if closing_ticks >= fence_len && trimmed[closing_ticks..].trim().is_empty() {
                if let Some(parsed) = parse_massorca_checklist_body(&body_lines.join("\n")) {
                    latest = Some(parsed);
                }
                body_lines.clear();
                open_fence_len = None;
                continue;
            }
            body_lines.push(raw_line);
            continue;
        }

        if let Some((fence_char, fence_len)) = outer_fence {
            let closing = trimmed.bytes().take_while(|&b| b == fence_char).count();
            if closing >= fence_len && trimmed[closing..].trim().is_empty() {
                outer_fence = None;
            }
            continue;
        }

        let ticks = trimmed.bytes().take_while(|&b| b == b'`').count();
        if ticks >= 3 {
            let info = trimmed[ticks..].trim();
            let first_token = info.split_whitespace().next().unwrap_or_default();
            if first_token.eq_ignore_ascii_case("massorca-checklist") {
                open_fence_len = Some(ticks);
                body_lines.clear();
                continue;
            }
            if !info.contains('`') {
                outer_fence = Some((b'`', ticks));
            }
            continue;
        }

        let tildes = trimmed.bytes().take_while(|&b| b == b'~').count();
        if tildes >= 3 {
            outer_fence = Some((b'~', tildes));
        }
    }

    if open_fence_len.is_some()
        && let Some(parsed) = parse_massorca_checklist_body(&body_lines.join("\n"))
    {
        latest = Some(parsed);
    }

    latest
}

fn parse_checklist_checkbox_line(trimmed: &str) -> Option<(TaskStatus, &str)> {
    let after_bullet = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))?
        .trim_start();
    if let Some(rest) = after_bullet
        .strip_prefix("[ ]")
        .or_else(|| after_bullet.strip_prefix("[]"))
    {
        let text = rest.trim();
        return (!text.is_empty()).then_some((TaskStatus::Pending, text));
    }
    if let Some(rest) = after_bullet
        .strip_prefix("[~]")
        .or_else(|| after_bullet.strip_prefix("[-]"))
    {
        let text = rest.trim();
        return (!text.is_empty()).then_some((TaskStatus::InProgress, text));
    }
    if let Some(rest) = after_bullet
        .strip_prefix("[x]")
        .or_else(|| after_bullet.strip_prefix("[X]"))
    {
        let text = rest.trim();
        return (!text.is_empty()).then_some((TaskStatus::Completed, text));
    }
    None
}

fn strip_checklist_explicit_id(text: &str) -> String {
    if let Some(after_open) = text.strip_prefix('[')
        && let Some((raw_id, rest)) = after_open.split_once(']')
    {
        let candidate = raw_id.trim();
        let remainder = rest.trim();
        if !candidate.is_empty() && !remainder.is_empty() && !candidate.contains(' ') {
            return remainder.to_owned();
        }
    }
    text.to_owned()
}

/// Native task-list tool kind recognized from `ToolUse` calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TaskListToolKind {
    TodoWrite,
    UpdatePlan,
}

/// Normalizes a `TodoWrite` or `update_plan` tool call input into [`TaskListData`], matching
/// Electron's `normalizeNativeChatTaskList`.
pub fn normalize_task_list_tool(
    name: &str,
    input: &str,
) -> Option<(TaskListToolKind, TaskListData)> {
    let tool = match name.trim().to_ascii_lowercase().as_str() {
        "todowrite" => TaskListToolKind::TodoWrite,
        "update_plan" => TaskListToolKind::UpdatePlan,
        _ => return None,
    };

    let mut value = serde_json::from_str::<serde_json::Value>(input.trim()).ok()?;
    if let Some(inner) = value.as_str() {
        value = serde_json::from_str::<serde_json::Value>(inner.trim()).ok()?;
    }
    let obj = value.as_object()?;
    let entries_key = match tool {
        TaskListToolKind::TodoWrite => "todos",
        TaskListToolKind::UpdatePlan => "plan",
    };
    let entries = obj.get(entries_key)?.as_array()?;

    let mut tasks = Vec::new();
    for entry in entries {
        let Some(item) = entry.as_object() else {
            continue;
        };
        let content_key = match tool {
            TaskListToolKind::TodoWrite => "content",
            TaskListToolKind::UpdatePlan => "step",
        };
        let Some(content) = item
            .get(content_key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let status = match item.get("status").and_then(serde_json::Value::as_str) {
            Some("in_progress") => TaskStatus::InProgress,
            Some("inProgress") if tool == TaskListToolKind::UpdatePlan => TaskStatus::InProgress,
            Some("completed") => TaskStatus::Completed,
            _ => TaskStatus::Pending,
        };
        let mut task = TaskItem::new(content, status);
        if tool == TaskListToolKind::TodoWrite
            && let Some(active) = item
                .get("activeForm")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            task = task.with_active_form(active);
        }
        tasks.push(task);
    }

    if !entries.is_empty() && tasks.is_empty() {
        return None;
    }

    let explanation = (tool == TaskListToolKind::UpdatePlan)
        .then(|| {
            obj.get("explanation")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .flatten();

    Some((tool, TaskListData { tasks, explanation }))
}

fn swarm_snapshot_task_list(snapshot: &WorkspaceSwarmSnapshot) -> Option<TaskListData> {
    let mut ordered: Vec<&WorkspaceSwarmTask> = snapshot
        .tasks
        .iter()
        .filter(|task| task.status != WorkspaceSwarmTaskStatus::Cancelled)
        .collect();
    ordered.sort_by(|a, b| {
        a.ordinal
            .cmp(&b.ordinal)
            .then_with(|| a.created_at_ms.cmp(&b.created_at_ms))
            .then_with(|| a.id.cmp(&b.id))
    });
    let tasks: Vec<TaskItem> = ordered
        .into_iter()
        .filter_map(|task| {
            let title = task.title.trim();
            if title.is_empty() {
                return None;
            }
            let status = match task.status {
                WorkspaceSwarmTaskStatus::Done => TaskStatus::Completed,
                WorkspaceSwarmTaskStatus::Running => TaskStatus::InProgress,
                WorkspaceSwarmTaskStatus::Pending
                | WorkspaceSwarmTaskStatus::Failed
                | WorkspaceSwarmTaskStatus::Cancelled
                | WorkspaceSwarmTaskStatus::Unknown => TaskStatus::Pending,
            };
            Some(TaskItem::new(title, status))
        })
        .collect();
    (!tasks.is_empty()).then(|| TaskListData::new(tasks))
}

fn latest_chat_checklist(items: &[wire::ChatItem]) -> Option<TaskListData> {
    let mut latest: Option<TaskListData> = None;
    for item in items {
        match &item.body {
            wire::ChatItemBody::AssistantMessage { text, .. } => {
                if let Some(parsed) = latest_massorca_checklist(text) {
                    latest = Some(parsed);
                }
            }
            wire::ChatItemBody::ToolUse(tool) if tool.status != wire::ToolStatus::Failed => {
                if let Some((_, parsed)) = normalize_task_list_tool(&tool.name, &tool.input_summary)
                {
                    latest = Some(parsed);
                }
            }
            _ => {}
        }
    }
    latest.filter(|list| !list.tasks.is_empty())
}

/// Single source of truth resolving the active checklist for a session by combining structured
/// Swarm tasks (`0251` snapshot), `massorca-checklist` fenced blocks, and native
/// `TodoWrite`/`update_plan` tool updates.
pub fn resolve_session_checklist(
    swarm_snapshot: Option<&WorkspaceSwarmSnapshot>,
    chat_items: &[wire::ChatItem],
) -> Option<TaskListData> {
    // The session's own list comes first: the Swarm tab already shows a mission's tasks, so repeating them here
    // would hide what the session itself is tracking. They stand in only while the session has no list.
    latest_chat_checklist(chat_items).or_else(|| swarm_snapshot.and_then(swarm_snapshot_task_list))
}

/// An ended run keeps how its last turn ended. A turn the end of the run cut short is done, not running.
/// When the session still has an incomplete checklist, keep it in `Waiting` instead of green `Done`.
fn ended_state(session: &AgentSession) -> AgentState {
    let base = match session
        .activity
        .as_ref()
        .map(|activity| (activity.state, activity.outcome))
    {
        Some((ActivityState::Done, outcome)) => done_state(outcome),
        _ => AgentState::Done,
    };
    if base == AgentState::Done && has_incomplete_checklist(session.result.as_deref()) {
        AgentState::Waiting
    } else {
        base
    }
}

fn done_state(outcome: Option<Outcome>) -> AgentState {
    if outcome == Some(Outcome::Failure) {
        AgentState::Error
    } else {
        AgentState::Done
    }
}

/// The confirm before a bring-back, in the words of the bring-back card (X-CH-08).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BringBackPrompt {
    /// The child session to bring back.
    pub child: String,
    pub title: String,
    pub body: String,
}

/// The confirm for bringing `child` back, or None when the store does not hold it under a parent it holds.
pub fn bring_back_prompt(state: &StoreState, child: &str) -> Option<BringBackPrompt> {
    let session = state.agents.iter().find(|session| session.id == child)?;
    let parent_id = session.parent_id.as_deref()?;
    let parent = state
        .agents
        .iter()
        .find(|session| session.id == parent_id)?;
    let title = match &session.title {
        Some(title) => format!("Bring back {title}?"),
        None => "Bring back this session?".to_owned(),
    };
    let body = if session.workspace_id == parent.workspace_id {
        "It ran in this worktree, so there is nothing to merge. Nothing is pushed.".to_owned()
    } else {
        let into = state.workspace(&parent.workspace_id).map_or_else(
            || "the parent workspace".to_owned(),
            |workspace| {
                workspace
                    .branch
                    .clone()
                    .unwrap_or_else(|| workspace.name.clone())
            },
        );
        format!("Merges into {into} without fast-forward. Nothing is pushed.")
    };
    Some(BringBackPrompt {
        child: child.to_owned(),
        title,
        body,
    })
}

/// What a refused bring-back says, in plain words. A code this build does not know keeps the service's text.
pub fn bring_back_refusal(refusal: &Refusal) -> String {
    let sentence = match refusal.code() {
        Some(codes::AGENT_NOT_FOUND) => "This session no longer exists.",
        Some(codes::AGENT_ALREADY_BROUGHT_BACK) => "This session was already brought back.",
        Some(codes::AGENT_DELEGATE_NEEDS_GIT) => "The child's workspace has no branch to merge.",
        Some(codes::AGENT_PARENT_BUSY) => {
            "The parent session is working. Bring the child back once it is not."
        }
        Some(codes::AGENT_PARENT_DIRTY) => {
            "The parent workspace has uncommitted changes, or a git operation in progress. Commit, discard or finish them first."
        }
        Some(codes::AGENT_MERGE_CONFLICT) => {
            "The merge stopped on conflicts, so it was aborted and nothing changed."
        }
        Some(codes::AGENT_WORKSPACE_BUSY) => {
            "The parent workspace is being written by another session. Bring the child back once that session has stopped."
        }
        Some(codes::AGENT_BUSY) => {
            "Another bring-back is merging into this workspace. Try again once it ends."
        }
        Some(codes::AGENT_DEPTH_EXCEEDED) => "A delegated session cannot delegate.",
        _ => return refusal.message(),
    };
    sentence.to_owned()
}

/// The mark of a session's agent. A kind the desktop has no mark for is `Agent::Unknown`.
pub fn agent_of_kind(kind: &str) -> Agent {
    match kind {
        "claude" => Agent::Claude,
        "codex" => Agent::Codex,
        "antigravity" => Agent::Antigravity,
        "gentle-shell" => Agent::GentleShell,
        "gemini" => Agent::Gemini,
        "opencode" => Agent::OpenCode,
        "cursor" => Agent::Cursor,
        _ => Agent::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use massorca_protocol::methods::agents::{Activity, ActivityState, Outcome};
    use massorca_protocol::methods::terminals::TerminalState;

    use super::*;
    use crate::service::StoreUpdate;
    use crate::service::fixtures::{agent, project, workspace};

    fn session_with(activity: Activity) -> AgentSession {
        let mut session = agent("s", "w1", 1);
        session.activity = Some(activity);
        session
    }

    #[test]
    fn a_waiting_or_done_report_without_a_seen_time_is_unread_only_when_the_service_offers_seen_state()
     {
        for state in [ActivityState::Waiting, ActivityState::Done] {
            let session = session_with(reporting(state, None));
            assert!(is_unread(&session, true), "{state:?}");
            assert!(
                !is_unread(&session, false),
                "{state:?} without agent-seen/1"
            );
        }
    }

    #[test]
    fn a_seen_report_and_the_other_states_are_not_unread() {
        let mut seen = reporting(ActivityState::Done, Some(Outcome::Success));
        seen.seen_at_ms = Some(9);
        assert!(!is_unread(&session_with(seen), true));
        for state in [
            ActivityState::Working,
            ActivityState::Idle,
            ActivityState::Unknown,
        ] {
            assert!(
                !is_unread(&session_with(reporting(state, None)), true),
                "{state:?}"
            );
        }
        assert!(!is_unread(&agent("s", "w1", 1), true), "no report yet");
    }

    #[test]
    fn the_store_marks_a_row_unread_only_with_the_capability() {
        let now = Instant::now();
        let mut state = StoreState::default();
        state.apply(
            StoreUpdate::AgentsResync(vec![session_with(reporting(ActivityState::Done, None))]),
            now,
        );
        let unread = |state: &StoreState| sessions_by_workspace(state)["w1"][0].unread;
        assert!(!unread(&state), "capability unknown");
        state.apply(StoreUpdate::AgentSeenOffered(true), now);
        assert!(unread(&state));
        state.apply(StoreUpdate::AgentSeenOffered(false), now);
        assert!(!unread(&state));
    }

    fn reporting(state: ActivityState, outcome: Option<Outcome>) -> Activity {
        Activity {
            state,
            outcome,
            ..crate::service::fixtures::base_activity()
        }
    }

    /// The status of a session whose run is `execution` and whose last report is `activity`.
    fn state_of(execution: TerminalState, activity: Option<Activity>) -> AgentState {
        let mut session = agent("s", "w1", 1);
        session.execution.state = execution;
        session.activity = activity;
        session_state(&session)
    }

    #[test]
    fn a_live_run_shows_the_state_its_agent_reported() {
        let live = |activity| state_of(TerminalState::Live, activity);
        assert_eq!(live(None), AgentState::Idle, "no report yet: not started");
        assert_eq!(
            live(Some(reporting(ActivityState::Idle, None))),
            AgentState::Idle
        );
        assert_eq!(
            live(Some(reporting(ActivityState::Working, None))),
            AgentState::Running
        );
        assert_eq!(
            live(Some(reporting(ActivityState::Waiting, None))),
            AgentState::Waiting
        );
        assert_eq!(
            live(Some(reporting(ActivityState::Done, Some(Outcome::Success)))),
            AgentState::Done
        );
        assert_eq!(
            live(Some(reporting(ActivityState::Done, Some(Outcome::Failure)))),
            AgentState::Error
        );
    }

    #[test]
    fn an_ended_run_shows_how_its_last_turn_ended() {
        let ended = |activity| state_of(TerminalState::Exited, activity);
        assert_eq!(
            ended(Some(reporting(ActivityState::Done, Some(Outcome::Success)))),
            AgentState::Done
        );
        assert_eq!(
            ended(Some(reporting(ActivityState::Done, Some(Outcome::Failure)))),
            AgentState::Error
        );
        assert_eq!(
            ended(Some(reporting(ActivityState::Working, None))),
            AgentState::Done,
            "a turn cut short by the end of the run is not still running"
        );
        assert_eq!(ended(None), AgentState::Done);
    }

    #[test]
    fn a_run_the_host_cannot_verify_is_unreachable_and_never_done() {
        for activity in [
            None,
            Some(reporting(ActivityState::Working, None)),
            Some(reporting(ActivityState::Done, Some(Outcome::Failure))),
        ] {
            assert_eq!(
                state_of(TerminalState::Unverifiable, activity),
                AgentState::Unreachable
            );
        }
    }

    #[test]
    fn each_built_in_kind_has_its_mark_and_another_kind_is_unknown() {
        assert_eq!(agent_of_kind("claude"), Agent::Claude);
        assert_eq!(agent_of_kind("codex"), Agent::Codex);
        assert_eq!(agent_of_kind("antigravity"), Agent::Antigravity);
        assert_eq!(agent_of_kind("gentle-shell"), Agent::GentleShell);
        assert_eq!(agent_of_kind("gemini"), Agent::Gemini);
        assert_eq!(agent_of_kind("opencode"), Agent::OpenCode);
        assert_eq!(agent_of_kind("cursor"), Agent::Cursor);
        assert_eq!(agent_of_kind("my-own-kind"), Agent::Unknown);
    }

    #[test]
    fn each_session_is_listed_under_its_own_workspace_oldest_first() {
        let mut second = agent("s2", "w1", 20);
        second.title = Some("Second".into());
        let mut first = agent("s1", "w1", 10);
        first.title = Some("First".into());
        let mut state = StoreState::default();
        state.apply(
            StoreUpdate::AgentsResync(vec![second, first, agent("s3", "w2", 5)]),
            Instant::now(),
        );
        let by_workspace = sessions_by_workspace(&state);
        let titles = |workspace: &str| {
            by_workspace[workspace]
                .iter()
                .map(|row| row.title.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(titles("w1"), vec!["First", "Second"]);
        assert_eq!(titles("w2"), vec![UNTITLED]);
    }

    /// A session that `parent` started, in workspace `workspace_id`.
    fn child_of(parent: &str, id: &str, workspace_id: &str, created: i64) -> AgentSession {
        let mut session = agent(id, workspace_id, created);
        session.parent_id = Some(parent.into());
        session
    }

    /// A store with two workspaces: `w1` ("one", on `feat/one`) and `w2` ("two", on `feat/two`).
    fn store_with(sessions: Vec<AgentSession>) -> StoreState {
        let now = Instant::now();
        let mut state = StoreState::default();
        state.apply(
            StoreUpdate::Resync {
                projects: vec![project("p1", "alpha")],
                workspaces: vec![
                    workspace("w1", "p1", "one", 1),
                    workspace("w2", "p1", "two", 2),
                ],
            },
            now,
        );
        state.apply(StoreUpdate::AgentsResync(sessions), now);
        state
    }

    #[test]
    fn a_child_nests_under_its_parent_run_in_creation_order_and_names_where_it_runs() {
        let mut parent = agent("p", "w1", 10);
        parent.title = Some("Plan".into());
        let state = store_with(vec![
            child_of("p", "c2", "w1", 30),
            child_of("p", "c1", "w2", 20),
            parent,
        ]);
        let by_workspace = sessions_by_workspace(&state);
        let top = &by_workspace["w1"];
        assert_eq!(top.len(), 1, "a child is nested, not listed on its own");
        assert_eq!(top[0].place, None, "a top session names no place");
        let children: Vec<(&str, Option<&str>)> = top[0]
            .children
            .iter()
            .map(|child| (child.id.as_str(), child.place.as_deref()))
            .collect();
        assert_eq!(
            children,
            vec![("c1", Some("feat/two")), ("c2", Some("Current worktree"))]
        );
        assert!(
            !by_workspace.contains_key("w2"),
            "the child's own workspace lists no top session"
        );
    }

    #[test]
    fn a_grandchild_nests_one_level_deeper_and_an_untitled_child_takes_its_branch() {
        let mut parent = agent("p", "w1", 10);
        parent.title = Some("Plan".into());
        let state = store_with(vec![
            parent,
            child_of("p", "c", "w2", 20),
            child_of("c", "g", "w2", 30),
        ]);
        let by_workspace = sessions_by_workspace(&state);
        let child = &by_workspace["w1"][0].children[0];
        assert_eq!(child.title, "feat/two");
        let grandchild = &child.children[0];
        assert_eq!(grandchild.id, "g");
        assert_eq!(grandchild.title, "feat/two");
        assert_eq!(
            grandchild.place.as_deref(),
            Some("Current worktree"),
            "the grandchild runs in its parent's worktree"
        );
    }

    #[test]
    fn a_child_whose_parent_is_gone_is_listed_as_a_top_session_of_its_own_workspace() {
        let state = store_with(vec![child_of("forgotten", "c", "w2", 20)]);
        let by_workspace = sessions_by_workspace(&state);
        let rows = &by_workspace["w2"];
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "c");
        assert_eq!(rows[0].place, None);
        assert_eq!(rows[0].title, "feat/two");
    }

    #[test]
    fn sessions_that_name_each_other_as_parents_are_not_listed_and_folding_ends() {
        let state = store_with(vec![
            child_of("b", "a", "w1", 10),
            child_of("a", "b", "w1", 20),
            agent("root", "w1", 30),
        ]);
        let by_workspace = sessions_by_workspace(&state);
        let ids: Vec<&str> = by_workspace["w1"]
            .iter()
            .map(|row| row.id.as_str())
            .collect();
        assert_eq!(ids, vec!["root"], "a loop has no top session to hang from");
    }

    /// Whether the child `child` (under `p` in `w1`, or as given) offers a bring-back.
    fn offers_bring_back(child: AgentSession) -> bool {
        let state = store_with(vec![agent("p", "w1", 5), child]);
        sessions_by_workspace(&state)["w1"][0].children[0].can_bring_back
    }

    #[test]
    fn a_finished_child_can_be_brought_back_until_it_has_been() {
        let child = |activity: Option<Activity>, brought_back_at_ms: Option<i64>| {
            let mut child = child_of("p", "c", "w2", 20);
            child.activity = activity;
            child.brought_back_at_ms = brought_back_at_ms;
            child
        };
        let done = Some(reporting(ActivityState::Done, Some(Outcome::Success)));
        let failed = Some(reporting(ActivityState::Done, Some(Outcome::Failure)));
        assert!(offers_bring_back(child(done.clone(), None)), "finished");
        assert!(
            offers_bring_back(child(failed, None)),
            "failed turns can be merged too"
        );
        assert!(
            !offers_bring_back(child(Some(reporting(ActivityState::Working, None)), None)),
            "still working: not finished yet"
        );
        assert!(
            !offers_bring_back(child(done, Some(30))),
            "already brought back"
        );
    }

    #[test]
    fn a_top_session_or_a_child_whose_parent_is_gone_is_never_offered_a_bring_back() {
        let mut top = agent("p", "w1", 5);
        top.activity = Some(reporting(ActivityState::Done, Some(Outcome::Success)));
        let state = store_with(vec![top]);
        assert!(
            !sessions_by_workspace(&state)["w1"][0].can_bring_back,
            "a top session has no parent to merge into"
        );
        let mut orphan = child_of("gone", "c", "w2", 20);
        orphan.activity = Some(reporting(ActivityState::Done, Some(Outcome::Success)));
        let state = store_with(vec![orphan]);
        assert!(
            !sessions_by_workspace(&state)["w2"][0].can_bring_back,
            "its parent is gone"
        );
    }

    #[test]
    fn the_bring_back_confirm_names_the_branch_it_merges_into() {
        let mut child = child_of("p", "c", "w2", 20);
        child.title = Some("Feed endpoints".into());
        let state = store_with(vec![agent("p", "w1", 5), child]);
        let prompt = bring_back_prompt(&state, "c").expect("a child under a held parent");
        assert_eq!(prompt.child, "c");
        assert_eq!(prompt.title, "Bring back Feed endpoints?");
        assert_eq!(
            prompt.body,
            "Merges into feat/one without fast-forward. Nothing is pushed."
        );
    }

    #[test]
    fn a_child_in_its_parents_worktree_says_there_is_nothing_to_merge() {
        let state = store_with(vec![agent("p", "w1", 5), child_of("p", "c", "w1", 20)]);
        let prompt = bring_back_prompt(&state, "c").expect("a child under a held parent");
        assert_eq!(prompt.title, "Bring back this session?");
        assert_eq!(
            prompt.body,
            "It ran in this worktree, so there is nothing to merge. Nothing is pushed."
        );
    }

    #[test]
    fn there_is_no_bring_back_confirm_without_a_parent_in_the_store() {
        let state = store_with(vec![agent("p", "w1", 5), child_of("p", "c", "w2", 20)]);
        assert_eq!(bring_back_prompt(&state, "missing"), None);
        assert_eq!(
            bring_back_prompt(&state, "p"),
            None,
            "a top session has nothing to merge into"
        );
        let orphans = store_with(vec![child_of("gone", "o", "w2", 20)]);
        assert_eq!(bring_back_prompt(&orphans, "o"), None);
    }

    #[test]
    fn each_bring_back_refusal_says_why_in_plain_words() {
        let refused = |code: &str| Refusal::Failed {
            code: code.to_owned(),
            message: "the service's own text".to_owned(),
        };
        let cases = [
            (codes::AGENT_NOT_FOUND, "This session no longer exists."),
            (
                codes::AGENT_ALREADY_BROUGHT_BACK,
                "This session was already brought back.",
            ),
            (
                codes::AGENT_DELEGATE_NEEDS_GIT,
                "The child's workspace has no branch to merge.",
            ),
            (
                codes::AGENT_PARENT_BUSY,
                "The parent session is working. Bring the child back once it is not.",
            ),
            (
                codes::AGENT_PARENT_DIRTY,
                "The parent workspace has uncommitted changes, or a git operation in progress. Commit, discard or finish them first.",
            ),
            (
                codes::AGENT_MERGE_CONFLICT,
                "The merge stopped on conflicts, so it was aborted and nothing changed.",
            ),
            (
                codes::AGENT_WORKSPACE_BUSY,
                "The parent workspace is being written by another session. Bring the child back once that session has stopped.",
            ),
            (
                codes::AGENT_BUSY,
                "Another bring-back is merging into this workspace. Try again once it ends.",
            ),
            (
                codes::AGENT_DEPTH_EXCEEDED,
                "A delegated session cannot delegate.",
            ),
        ];
        for (code, sentence) in cases {
            assert_eq!(bring_back_refusal(&refused(code)), sentence, "{code}");
        }
    }

    #[test]
    fn a_refusal_without_a_plain_sentence_keeps_the_service_text() {
        let unknown = Refusal::Failed {
            code: "git.failed".to_owned(),
            message: "git said no".to_owned(),
        };
        assert_eq!(bring_back_refusal(&unknown), "git said no");
        assert_eq!(
            bring_back_refusal(&Refusal::Dirty),
            "This workspace has uncommitted changes."
        );
    }

    #[test]
    fn a_child_in_a_workspace_the_store_does_not_know_says_it_has_its_own_worktree() {
        let state = store_with(vec![agent("p", "w1", 10), child_of("p", "c", "w9", 20)]);
        let by_workspace = sessions_by_workspace(&state);
        assert_eq!(
            by_workspace["w1"][0].children[0].place.as_deref(),
            Some("Own worktree")
        );
    }

    #[test]
    fn unlisted_sessions_and_unlisted_children_are_excluded_from_sidebar_rows() {
        let listed_parent = agent("p1", "w1", 10);
        let mut unlisted_top = agent("sq-top", "w1", 15);
        unlisted_top.unlisted = true;
        unlisted_top.side_question_of = Some("p1".into());
        let listed_child = child_of("p1", "c1", "w1", 20);
        let mut unlisted_child = child_of("p1", "sq-child", "w1", 25);
        unlisted_child.unlisted = true;
        unlisted_child.side_question_of = Some("p1".into());

        let state = store_with(vec![
            listed_parent.clone(),
            unlisted_top.clone(),
            listed_child.clone(),
            unlisted_child.clone(),
        ]);
        let by_workspace = sessions_by_workspace(&state);
        let top = &by_workspace["w1"];
        assert_eq!(top.len(), 1);
        assert_eq!(top[0].id, "p1");
        let child_ids: Vec<&str> = top[0]
            .children
            .iter()
            .map(|child| child.id.as_str())
            .collect();
        assert_eq!(child_ids, vec!["c1"]);

        // Paired-host session rows exclude unlisted sessions as well.
        let remote_rows = host_session_rows(
            &[listed_parent, unlisted_top, listed_child, unlisted_child],
            &state.workspaces,
        );
        assert_eq!(remote_rows.len(), 1);
        assert_eq!(remote_rows[0].id, "p1");
        assert_eq!(remote_rows[0].children.len(), 1);
        assert_eq!(remote_rows[0].children[0].id, "c1");
    }

    #[test]
    fn hidden_workers_kept_across_a_resync_stay_out_of_sidebar_rows() {
        let parent = agent("p1", "w1", 10);
        let listed_child = child_of("p1", "c1", "w1", 20);
        let mut worker = child_of("p1", "worker", "w2", 30);
        worker.unlisted = true;
        let mut nested_worker = child_of("c1", "nested", "w1", 40);
        nested_worker.unlisted = true;
        let mut state = store_with(vec![]);
        state.apply(
            crate::service::StoreUpdate::AgentsResync(vec![
                parent,
                listed_child,
                worker,
                nested_worker,
            ]),
            std::time::Instant::now(),
        );
        assert_eq!(state.agents.len(), 4, "the store holds the workers");

        let rows = top_session_rows(&state, |_| true);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "p1");
        assert_eq!(rows[0].children.len(), 1);
        assert_eq!(rows[0].children[0].id, "c1");
        assert!(rows[0].children[0].children.is_empty());
        let by_workspace = sessions_by_workspace(&state);
        assert!(!by_workspace.contains_key("w2"));
    }

    #[test]
    fn live_done_session_with_pending_massorca_question_shows_waiting_and_is_not_turn_busy() {
        let mut asking = session_with(reporting(ActivityState::Done, Some(Outcome::Success)));
        asking.result = Some(
            "```massorca-question\n\
             question: ¿Qué nivel de integración queremos?\n\
             multi: false\n\
             - (Recommended) Opción A — Más directa\n\
             - Opción B — Intermediada\n\
             ```"
            .to_owned(),
        );
        assert_eq!(session_state(&asking), AgentState::Waiting);
        assert!(!session_turn_busy(&asking));

        // Nested example inside a markdown documentation fence does not mark Waiting.
        let mut doc_example = session_with(reporting(ActivityState::Done, Some(Outcome::Success)));
        doc_example.result = Some(
            "````markdown\n\
             ```massorca-question\n\
             question: Example only\n\
             - One\n\
             ```\n\
             ````"
                .to_owned(),
        );
        assert_eq!(session_state(&doc_example), AgentState::Done);

        // Failure outcome keeps Error even if text had a question block.
        let mut failed = asking.clone();
        failed.activity = Some(reporting(ActivityState::Done, Some(Outcome::Failure)));
        assert_eq!(session_state(&failed), AgentState::Error);

        // Exited run stays Done.
        let mut exited_q = asking;
        exited_q.execution.state = TerminalState::Exited;
        assert_eq!(session_state(&exited_q), AgentState::Done);
        assert!(!session_turn_busy(&exited_q));

        // Mid-turn Working and backend Waiting still report session_turn_busy.
        let working = session_with(reporting(ActivityState::Working, None));
        assert!(session_turn_busy(&working));
        let backend_waiting = session_with(reporting(ActivityState::Waiting, None));
        assert!(session_turn_busy(&backend_waiting));
    }

    #[test]
    fn incomplete_checklist_marks_live_and_ended_sessions_as_waiting_until_all_completed() {
        let incomplete_md =
            "```massorca-checklist\n- [x] Implement parser\n- [ ] Verify staging\n```";
        let complete_md =
            "```massorca-checklist\n- [x] Implement parser\n- [x] Verify staging\n```";

        let mut live = session_with(reporting(ActivityState::Done, Some(Outcome::Success)));
        live.result = Some(incomplete_md.to_owned());
        assert_eq!(session_state(&live), AgentState::Waiting);

        let mut ended = live.clone();
        ended.execution.state = TerminalState::Exited;
        assert_eq!(session_state(&ended), AgentState::Waiting);

        let mut ended_no_activity = agent("s", "w1", 1);
        ended_no_activity.execution.state = TerminalState::Exited;
        ended_no_activity.result = Some(incomplete_md.to_owned());
        assert_eq!(session_state(&ended_no_activity), AgentState::Waiting);

        // Failure outcome keeps Error even when checklist is incomplete.
        let mut failed = ended.clone();
        failed.activity = Some(reporting(ActivityState::Done, Some(Outcome::Failure)));
        assert_eq!(session_state(&failed), AgentState::Error);

        // Once all items are checked, both live and ended sessions show Done.
        live.result = Some(complete_md.to_owned());
        assert_eq!(session_state(&live), AgentState::Done);
        ended.result = Some(complete_md.to_owned());
        assert_eq!(session_state(&ended), AgentState::Done);

        // Nested markdown example must not mark session Waiting.
        let mut doc_example = session_with(reporting(ActivityState::Done, Some(Outcome::Success)));
        doc_example.result =
            Some("````markdown\n```massorca-checklist\n- [ ] Example only\n```\n````".to_owned());
        assert_eq!(session_state(&doc_example), AgentState::Done);
    }

    #[test]
    fn top_session_rows_marks_done_session_with_incomplete_swarm_or_chat_checklist_as_waiting() {
        use massorca_protocol::methods::chat::{
            ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatSnapshot,
        };
        use massorca_protocol::methods::workspace_swarm::{
            WorkspaceSwarmMission, WorkspaceSwarmMissionStatus, WorkspaceSwarmSnapshot,
            WorkspaceSwarmTask, WorkspaceSwarmTaskStatus,
        };

        let mut s_swarm = agent("s-swarm", "w1", 10);
        s_swarm.activity = Some(reporting(ActivityState::Done, Some(Outcome::Success)));

        let mut s_todo = agent("s-todo", "w1", 20);
        s_todo.execution.state = TerminalState::Exited;
        s_todo.activity = Some(reporting(ActivityState::Done, Some(Outcome::Success)));

        let mut state = store_with(vec![s_swarm, s_todo]);
        state.workspace_swarms.insert(
            "s-swarm".to_owned(),
            WorkspaceSwarmSnapshot {
                mission: WorkspaceSwarmMission {
                    id: "m1".to_owned(),
                    workspace_id: "w1".to_owned(),
                    coordinator_session_id: "s-swarm".to_owned(),
                    title: "Mission".to_owned(),
                    goal: "Goal".to_owned(),
                    status: WorkspaceSwarmMissionStatus::Active,
                    created_at_ms: 1,
                    updated_at_ms: 2,
                    closed_at_ms: None,
                },
                members: Vec::new(),
                messages: Vec::new(),
                head_seq: 0,
                threads: Vec::new(),
                tasks: vec![
                    WorkspaceSwarmTask {
                        id: "t1".to_owned(),
                        mission_id: "m1".to_owned(),
                        thread_id: None,
                        member_name: None,
                        title: "Done task".to_owned(),
                        status: WorkspaceSwarmTaskStatus::Done,
                        ordinal: 0,
                        created_at_ms: 1,
                        updated_at_ms: 2,
                    },
                    WorkspaceSwarmTask {
                        id: "t2".to_owned(),
                        mission_id: "m1".to_owned(),
                        thread_id: None,
                        member_name: None,
                        title: "Open task".to_owned(),
                        status: WorkspaceSwarmTaskStatus::Pending,
                        ordinal: 1,
                        created_at_ms: 1,
                        updated_at_ms: 2,
                    },
                ],
            },
        );

        let mut chat = ChatTranscript::default();
        chat.apply(ChatEvent::Snapshot(Box::new(ChatSnapshot {
            cursor: ChatCursor {
                ..crate::service::fixtures::base_chat_cursor()
            },
            items: vec![ChatItem {
                id: "todo-1".to_owned(),
                position: 1,
                seq: 1,
                body: ChatItemBody::ToolUse(massorca_protocol::methods::chat::ToolUse {
                    tool_use_id: "tu-1".to_owned(),
                    name: "TodoWrite".to_owned(),
                    input_summary: r#"{"todos":[{"content":"Ship","status":"in_progress"}]}"#
                        .to_owned(),
                    status: massorca_protocol::methods::chat::ToolStatus::Completed,
                    output_summary: None,
                    truncated: false,
                    background: false,
                }),
                ..crate::service::fixtures::base_chat_item()
            }],
            ..crate::service::fixtures::base_chat_snapshot()
        })));
        state.chat.insert("s-todo".to_owned(), chat);

        let rows = &sessions_by_workspace(&state)["w1"];
        assert_eq!(rows[0].id, "s-swarm");
        assert_eq!(rows[0].state, AgentState::Waiting);
        assert_eq!(rows[1].id, "s-todo");
        assert_eq!(rows[1].state, AgentState::Waiting);
    }

    #[test]
    fn teamwork_state_resolver_handles_active_gate_completed_and_answered_questions() {
        use massorca_protocol::methods::chat::{
            ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatSnapshot, MessageState,
        };
        use massorca_protocol::methods::orchestration::{
            DispatchStatus, GateStatus, GateType, OrchestrationMode, OrchestrationRole,
            OrchestrationRun, RunDispatch, RunGate, RunPhase,
        };

        let mut orchestrator = agent("s-orch", "w1", 10);
        orchestrator.activity = Some(reporting(ActivityState::Done, Some(Outcome::Success)));
        orchestrator.result = Some(
            "```massorca-checklist\n- [x] Plan\n- [~] Implement\n- [ ] Verify\n```\n\n```massorca-question\nquestion: Ready?\n- Yes\n```"
                .to_owned(),
        );

        let base_snapshot = |phase: RunPhase| TeamworkSnapshot {
            run: OrchestrationRun {
                id: "run-1".to_owned(),
                title: "Teamwork Run".to_owned(),
                origin_session_id: Some("s-orch".to_owned()),
                base_workspace_id: Some("w1".to_owned()),
                mode: Some(OrchestrationMode::Teamwork),
                phase: Some(phase),
                created_at_ms: 100,
                ..Default::default()
            },
            ..Default::default()
        };

        // 1. Active Teamwork run with 0 pending gates reports Running even when orchestrator
        //    is Done and carries an incomplete Phase 1 checklist/question.
        let mut active = base_snapshot(RunPhase::Running);
        active.dispatches.push(RunDispatch {
            id: "d1".to_owned(),
            run_id: "run-1".to_owned(),
            task_id: None,
            role: OrchestrationRole::Worker,
            session_id: Some("s-w1".to_owned()),
            workspace_id: Some("w-worker".to_owned()),
            kind: "claude".to_owned(),
            model: None,
            effort: None,
            branch: None,
            status: DispatchStatus::Running,
            attempt: 1,
            prompt_path: "PROMPT.md".to_owned(),
            summary: None,
            error: None,
            last_activity_at_ms: Some(10),
            started_at_ms: 10,
            finished_at_ms: None,
        });
        assert_eq!(
            session_state_with_context(
                &orchestrator,
                SessionStateContext {
                    teamwork: Some(&active),
                    ..Default::default()
                },
            ),
            AgentState::Running
        );

        // 2. Pending gate overrides active phase -> Waiting.
        let mut gated = active.clone();
        gated.gates.push(RunGate {
            id: "g1".to_owned(),
            run_id: "run-1".to_owned(),
            milestone_id: None,
            task_id: None,
            gate_type: GateType::PlanApproval,
            title: "Approve plan".to_owned(),
            body: "Review plan".to_owned(),
            options: Vec::new(),
            status: GateStatus::Pending,
            decision: None,
            resolved_by: None,
            created_at_ms: 100,
            resolved_at_ms: None,
        });
        assert_eq!(
            session_state_with_context(
                &orchestrator,
                SessionStateContext {
                    teamwork: Some(&gated),
                    ..Default::default()
                },
            ),
            AgentState::Waiting
        );

        // 3. Completed run clears stale Phase 1 checklist/question waiting state -> Done.
        let completed = base_snapshot(RunPhase::Completed);
        assert_eq!(
            session_state_with_context(
                &orchestrator,
                SessionStateContext {
                    teamwork: Some(&completed),
                    ..Default::default()
                },
            ),
            AgentState::Done
        );

        // 4. Answered massorca-question via subsequent UserMessage or in-flight question_sending
        //    is no longer treated as pending.
        let mut asking = agent("s-ask", "w1", 20);
        asking.activity = Some(reporting(ActivityState::Done, Some(Outcome::Success)));
        asking.result =
            Some("```massorca-question\nquestion: Which mode?\n- Fast\n- Safe\n```".to_owned());

        let question_item = ChatItem {
            id: "a1".to_owned(),
            position: 1,
            seq: 1,
            body: ChatItemBody::AssistantMessage {
                text: asking.result.clone().unwrap(),
                state: MessageState::Completed,
            },
            ..crate::service::fixtures::base_chat_item()
        };
        let internal_wakeup = ChatItem {
            id: "u-internal".to_owned(),
            position: 2,
            seq: 2,
            body: ChatItemBody::UserMessage {
                text: "[Teamwork run-1] worker finished".to_owned(),
                reply_to: None,
                annotations: Vec::new(),
            },
            ..crate::service::fixtures::base_chat_item()
        };
        let user_answer = ChatItem {
            id: "u1".to_owned(),
            position: 3,
            seq: 3,
            body: ChatItemBody::UserMessage {
                text: "Fast".to_owned(),
                reply_to: None,
                annotations: Vec::new(),
            },
            ..crate::service::fixtures::base_chat_item()
        };

        // Unanswered question (even with an internal wakeup) stays Waiting.
        let items_unanswered = [question_item.clone(), internal_wakeup.clone()];
        assert_eq!(
            session_state_with_context(
                &asking,
                SessionStateContext {
                    chat_items: Some(&items_unanswered),
                    ..Default::default()
                },
            ),
            AgentState::Waiting
        );

        // In-flight question_sending clears pending question.
        assert_eq!(
            session_state_with_context(
                &asking,
                SessionStateContext {
                    chat_items: Some(&items_unanswered),
                    question_sending: true,
                    ..Default::default()
                },
            ),
            AgentState::Done
        );

        // Answered by subsequent real UserMessage clears Waiting.
        let mut chat = ChatTranscript::default();
        chat.apply(ChatEvent::Snapshot(Box::new(ChatSnapshot {
            cursor: ChatCursor {
                ..crate::service::fixtures::base_chat_cursor()
            },
            items: vec![question_item, internal_wakeup, user_answer],
            ..crate::service::fixtures::base_chat_snapshot()
        })));
        let mut state = store_with(vec![asking.clone()]);
        state.chat.insert("s-ask".to_owned(), chat);
        assert_eq!(resolved_session_state(&state, &asking), AgentState::Done);
    }
}
